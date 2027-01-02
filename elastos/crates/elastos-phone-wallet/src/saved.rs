//! The state as bytes, for its owner to keep under the lock of Home. The bytes
//! hold the keys of the connection: whoever reads them can ask the phone.

use crate::relay::{Line, Parcel, MAX_UNSENT};
use crate::seal::Key;
use crate::talk::{Deadline, Link, Talk, MAX_NUMBER};
use crate::{Now, Refusal};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const FORMAT: &str = "elastos.phone-wallet.talk/v1";
/// More than a talk at all its limits takes.
const MAX_SAVED: usize = 1024 * 1024;

#[derive(Serialize)]
struct Kept<'a> {
    format: &'a str,
    caller: &'a Key,
    last_id: u64,
    link: &'a Link,
    unsent: &'a [Parcel],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    format: String,
    caller: Key,
    last_id: u64,
    link: Link,
    unsent: Vec<Parcel>,
}

/// Counts first, so that the keys are written once into a buffer that never
/// moves and is wiped.
struct Count(usize);

impl std::io::Write for Count {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Talk {
    /// Everything that a later start needs. Keep it before the frames go out.
    pub fn save(&self) -> Result<Zeroizing<Vec<u8>>, Refusal> {
        let kept = Kept {
            format: FORMAT,
            caller: &self.caller,
            last_id: self.last_id,
            link: &self.link,
            unsent: &self.line.unsent,
        };
        let mut length = Count(0);
        serde_json::to_writer(&mut length, &kept).map_err(|_| Refusal::SavedUnreadable)?;
        let mut bytes = Zeroizing::new(Vec::with_capacity(length.0));
        serde_json::to_writer(&mut *bytes, &kept).map_err(|_| Refusal::SavedUnreadable)?;
        Ok(bytes)
    }

    /// Goes on where [`Talk::save`] was. The line is closed at first. Bytes that
    /// cannot be read are refused; that does not mean that nothing was kept.
    pub fn restore(saved: &[u8], chains: Vec<u64>, now: Now) -> Result<Self, Refusal> {
        let mut talk = Self::new(chains)?;
        if saved.len() > MAX_SAVED {
            return Err(Refusal::SavedUnreadable);
        }
        let mut read: Read = serde_json::from_slice(saved).map_err(|_| Refusal::SavedUnreadable)?;
        let sound = read.format == FORMAT
            && read.last_id <= MAX_NUMBER
            && read.unsent.len() <= MAX_UNSENT
            && read.unsent.iter().all(Parcel::is_sound)
            && read.link.is_sound(read.last_id);
        let mut times: Vec<&mut Deadline> = Vec::new();
        for parcel in &mut read.unsent {
            times.push(&mut parcel.until);
        }
        match &mut read.link {
            Link::None => {}
            Link::Shown(shown) => times.push(&mut shown.until),
            Link::Settling(settling) => times.push(&mut settling.until),
            Link::Stands(stands) => {
                // A chain that this Home no longer has is not asked any more.
                stands
                    .accounts
                    .retain(|account| talk.chains.contains(&account.chain));
                times.push(&mut stands.until);
                times.extend(stands.questions.iter_mut().map(|known| &mut known.until));
            }
        }
        if !sound || !times.into_iter().all(|time| time.resume(now)) {
            return Err(Refusal::SavedUnreadable);
        }
        talk.caller = read.caller;
        talk.last_id = read.last_id;
        talk.link = read.link;
        talk.line = Line::with_unsent(read.unsent);
        Ok(talk)
    }
}
