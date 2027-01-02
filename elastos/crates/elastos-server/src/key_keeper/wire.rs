//! What travels between Home and its key keeper: one record, and the bytes that
//! belong to it.

use std::io::{self, Read, Write};
use std::sync::{Condvar, Mutex};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::api::recovery_note::KitOfALaterVersion;

/// A record names things; content travels beside it.
const MAX_RECORD: usize = 4 * 1024 * 1024;
/// Bytes are taken in as they arrive, so a length alone costs nothing.
const STEP: usize = 1024 * 1024;

pub(super) fn send<W: Write>(
    lane: &mut W,
    record: &impl Serialize,
    bytes: &[u8],
) -> io::Result<()> {
    let record = Zeroizing::new(serde_json::to_vec(record)?);
    if record.len() > MAX_RECORD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the record is too large",
        ));
    }
    let mut head = Zeroizing::new(Vec::with_capacity(12 + record.len()));
    head.extend_from_slice(&(record.len() as u32).to_be_bytes());
    head.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    head.extend_from_slice(&record);
    lane.write_all(&head)?;
    lane.write_all(bytes)?;
    lane.flush()
}

/// `None`: the other side has gone, between two records.
pub(super) fn receive<R: Read, T: DeserializeOwned>(
    lane: &mut R,
    room: Option<&Room>,
) -> io::Result<Option<(T, Taken)>> {
    let mut sizes = [0u8; 12];
    loop {
        match lane.read(&mut sizes) {
            Ok(0) => return Ok(None),
            Ok(got) => break lane.read_exact(&mut sizes[got..])?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let (record, bytes) = sizes.split_at(4);
    let record = u32::from_be_bytes(record.try_into().expect("four bytes")) as usize;
    let bytes = u64::from_be_bytes(bytes.try_into().expect("eight bytes"));
    if record > MAX_RECORD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the record is too large",
        ));
    }
    let mut head = Zeroizing::new(vec![0; record]);
    lane.read_exact(&mut head)?;
    let record = serde_json::from_slice(&head)?;
    let held = room.map(|room| room.take(bytes));
    let mut content = Zeroizing::new(Vec::new());
    let mut left = usize::try_from(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "too many bytes"))?;
    while left > 0 {
        let step = left.min(STEP);
        grow(&mut content, step);
        let at = content.len() - step;
        lane.read_exact(&mut content[at..])?;
        left -= step;
    }
    Ok(Some((
        record,
        Taken {
            content,
            _held: held,
        },
    )))
}

/// A vector that grows in place can leave a copy behind.
fn grow(content: &mut Zeroizing<Vec<u8>>, by: usize) {
    let wanted = content.len() + by;
    if wanted > content.capacity() {
        let mut larger = Zeroizing::new(Vec::with_capacity(wanted.max(2 * content.capacity())));
        larger.extend_from_slice(content);
        *content = larger;
    }
    content.resize(wanted, 0);
}

/// The bytes beside a record, and their place in the [`Room`].
pub(super) struct Taken {
    content: Zeroizing<Vec<u8>>,
    _held: Option<Held>,
}

impl std::ops::Deref for Taken {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.content
    }
}

impl Taken {
    pub(super) fn into_content(mut self) -> Zeroizing<Vec<u8>> {
        std::mem::take(&mut self.content)
    }
}

/// How much content the keeper holds at a time. What does not fit waits. A piece
/// that is larger than the whole room is taken in when it is the only one, so a
/// large file opens too.
#[derive(Clone)]
pub(super) struct Room(std::sync::Arc<(Mutex<u64>, Condvar)>, u64);

struct Held(Room, u64);

impl Room {
    pub(super) fn new(size: u64) -> Self {
        Self(std::sync::Arc::default(), size)
    }

    fn take(&self, bytes: u64) -> Held {
        let (used, freed) = &*self.0;
        let used = used.lock().unwrap_or_else(|error| error.into_inner());
        let mut used = freed
            .wait_while(used, |used| {
                *used > 0 && used.saturating_add(bytes) > self.1
            })
            .unwrap_or_else(|error| error.into_inner());
        *used = used.saturating_add(bytes);
        Held(self.clone(), bytes)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let (used, freed) = &*(self.0).0;
        let mut used = used.lock().unwrap_or_else(|error| error.into_inner());
        *used = used.saturating_sub(self.1);
        freed.notify_all();
    }
}

/// An error as it crosses to the other side. Home decides by the kind of some of
/// them, so those stay what they are; of all others the words stay.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Refusal {
    kind: Kind,
    /// The words, outermost first.
    words: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Plain,
    Locked,
    WrongPassphrase,
    OtherPassphraseSettings,
    Custody,
    KeyStore(crate::home_key_slot::Problem),
    NotFound,
    /// The keeper had no room for what it had to write.
    NoRoom,
    KitOfALaterVersion,
    #[cfg(not(feature = "passphrase-unlock"))]
    NoPassphrases,
}

impl From<&anyhow::Error> for Refusal {
    fn from(error: &anyhow::Error) -> Self {
        use crate::home_key_custody as custody;
        let missing = error
            .downcast_ref::<io::Error>()
            .is_some_and(|error| error.kind() == io::ErrorKind::NotFound);
        let root = error.root_cause().downcast_ref::<io::Error>();
        let no_room = root.is_some_and(|error| {
            use io::ErrorKind::{QuotaExceeded, StorageFull};
            matches!(error.kind(), QuotaExceeded | StorageFull)
        });
        let kind = if error.is::<custody::HomeLockedError>() {
            Kind::Locked
        } else if error.is::<custody::HomePassphraseMismatch>() {
            Kind::WrongPassphrase
        } else if error.is::<custody::UnsupportedHomePassphraseSettings>() {
            Kind::OtherPassphraseSettings
        } else if error.is::<custody::CustodyError>() {
            Kind::Custody
        } else if let Some(problem) = error.downcast_ref() {
            Kind::KeyStore(*problem)
        } else if error.is::<KitOfALaterVersion>() {
            Kind::KitOfALaterVersion
        } else if no_room {
            Kind::NoRoom
        } else if missing {
            Kind::NotFound
        } else {
            Kind::Plain
        };
        #[cfg(not(feature = "passphrase-unlock"))]
        let kind = if error.is::<custody::PassphraseUnlockDisabled>() {
            Kind::NoPassphrases
        } else {
            kind
        };
        Self {
            kind,
            words: error.chain().map(ToString::to_string).collect(),
        }
    }
}

impl From<Refusal> for anyhow::Error {
    fn from(refusal: Refusal) -> Self {
        use crate::home_key_custody as custody;
        let mut words = refusal.words.into_iter().rev();
        let last = words.next().unwrap_or_default();
        let mut error = match refusal.kind {
            Kind::Plain => anyhow::Error::msg(last),
            Kind::Locked => custody::HomeLockedError.into(),
            Kind::WrongPassphrase => custody::HomePassphraseMismatch.into(),
            Kind::OtherPassphraseSettings => custody::UnsupportedHomePassphraseSettings.into(),
            Kind::Custody => custody::CustodyError(last).into(),
            Kind::KeyStore(problem) => problem.into(),
            Kind::NotFound => io::Error::new(io::ErrorKind::NotFound, last).into(),
            Kind::NoRoom => io::Error::new(io::ErrorKind::StorageFull, last).into(),
            Kind::KitOfALaterVersion => KitOfALaterVersion.into(),
            #[cfg(not(feature = "passphrase-unlock"))]
            Kind::NoPassphrases => custody::PassphraseUnlockDisabled.into(),
        };
        for word in words {
            error = error.context(word);
        }
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::sync::mpsc;

    #[test]
    fn a_record_and_its_bytes_arrive_together() {
        let (mut here, mut there) = UnixStream::pair().unwrap();
        let bytes: Vec<u8> = (0..3 * STEP + 7).map(|n| n as u8).collect();
        let sent = bytes.clone();
        let sender = std::thread::spawn(move || {
            send(&mut here, &"first", &sent).unwrap();
            send(&mut here, &"second", &[]).unwrap();
        });
        let room = Room::new(1024);
        let (word, taken) = receive::<_, String>(&mut there, Some(&room))
            .unwrap()
            .unwrap();
        assert_eq!(word, "first");
        assert!(taken[..] == bytes[..]);
        drop(taken);
        let (word, taken) = receive::<_, String>(&mut there, Some(&room))
            .unwrap()
            .unwrap();
        assert!(word == "second" && taken.is_empty());
        sender.join().unwrap();
        assert!(receive::<_, String>(&mut there, None).unwrap().is_none());
    }

    #[test]
    fn half_a_record_is_an_error_and_a_length_alone_costs_nothing() {
        let (mut here, mut there) = UnixStream::pair().unwrap();
        here.write_all(&4u32.to_be_bytes()).unwrap();
        here.write_all(&(u64::MAX / 2).to_be_bytes()).unwrap();
        here.write_all(b"null").unwrap();
        drop(here);
        assert!(receive::<_, ()>(&mut there, Some(&Room::new(8))).is_err());
        let (mut here, mut there) = UnixStream::pair().unwrap();
        here.write_all(&u32::MAX.to_be_bytes()).unwrap();
        here.write_all(&[0; 8]).unwrap();
        assert!(receive::<_, ()>(&mut there, None).is_err());
    }

    #[test]
    fn what_does_not_fit_waits_and_the_largest_goes_alone() {
        let room = Room::new(10);
        let first = room.take(6);
        let second = room.take(4);
        let (tell, told) = mpsc::channel();
        let waiting = {
            let room = room.clone();
            std::thread::spawn(move || {
                // Larger than the room: it goes when nothing else is there.
                let alone = room.take(1000);
                tell.send(()).unwrap();
                drop(alone);
            })
        };
        drop(first);
        assert!(told.try_recv().is_err(), "the second piece is still there");
        drop(second);
        told.recv().unwrap();
        waiting.join().unwrap();
        assert_eq!(*room.0 .0.lock().unwrap(), 0);
    }

    #[test]
    fn a_refusal_stays_what_it_is() {
        use crate::home_key_custody::{CustodyError, HomeLockedError, HomePassphraseMismatch};
        let cross = |error: anyhow::Error| -> anyhow::Error {
            let text = serde_json::to_vec(&Refusal::from(&error)).unwrap();
            serde_json::from_slice::<Refusal>(&text).unwrap().into()
        };
        assert!(cross(HomeLockedError.into()).is::<HomeLockedError>());
        assert!(cross(HomePassphraseMismatch.into()).is::<HomePassphraseMismatch>());
        let custody = cross(CustodyError("a file is gone".into()).into());
        assert!(custody.is::<CustodyError>() && custody.to_string() == "a file is gone");
        assert!(cross(KitOfALaterVersion.into()).is::<KitOfALaterVersion>());
        let full = || anyhow::Error::from(io::Error::from(io::ErrorKind::StorageFull));
        for error in [full(), full().context("the key file was not written")] {
            let (words, crossed) = (format!("{error:#}"), cross(error));
            let cause = crossed.root_cause().downcast_ref::<io::Error>().unwrap();
            assert_eq!(cause.kind(), io::ErrorKind::StorageFull);
            assert_eq!(format!("{crossed:#}"), words);
        }
        let told = cross(anyhow::Error::from(HomeLockedError).context("the check stopped"));
        assert!(told.is::<HomeLockedError>());
        assert_eq!(format!("{told:#}"), "the check stopped: home_locked");
        let plain = cross(anyhow::anyhow!("a").context("b").context("c"));
        assert_eq!(format!("{plain:#}"), "c: b: a");
    }
}
