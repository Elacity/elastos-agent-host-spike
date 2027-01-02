//! The stand-in module: it joins Homes on one computer.
//!
//! Each person has two doors in one private folder, one for signals and one for
//! frames, so a long picture never holds up a hang-up. Every connection starts
//! with a proof at both ends, which Home makes and checks. The bytes then go
//! over it as they are: this module is for trying the commands out, not for
//! reaching anybody else.

use std::collections::BTreeMap;
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use elastos_common::command_set::{CommandError, Frame, Track, MAX_FRAME_BYTES};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc};
use tokio::task::{AbortHandle, JoinSet};

use crate::{Carried, Carrying, Module, People, Receiver, Signal};

/// For a whole signal, and for the proof at the start of a way for frames.
const LIMIT: Duration = Duration::from_secs(5);
/// 32 KiB of text can take six bytes a character in JSON.
const MAX_RECORD_BYTES: usize = 256 * 1024;
/// More than a stream's window, so a whole `seek` has room.
const MAX_FRAMES_IN_LINE: usize = 256;
const MAX_CONNECTIONS: usize = 64;
/// Removed contacts that a connection has not looked at yet.
const MAX_PARTINGS: usize = 16;
/// In place of a track: this way ends as it should.
const END: u8 = u8::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Signals,
    Frames,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    from: String,
    to: String,
    kind: Kind,
    once: String,
}

/// The other end shows that it is that person's Home.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    once: String,
    signature: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Said {
    signature: String,
    signal: Option<Signal>,
    session: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Verdict {
    Taken,
    Not(CommandError),
}

/// The person of this Home behind a door.
struct Seat {
    person: String,
    people: Arc<dyn People>,
    home: Weak<dyn Receiver>,
    /// Who is no contact of this person any more, for the ways that come in.
    partings: broadcast::Sender<String>,
}

struct Door {
    tasks: [AbortHandle; 2],
    files: [PathBuf; 2],
}

impl Drop for Door {
    fn drop(&mut self) {
        for (task, file) in self.tasks.iter().zip(&self.files) {
            task.abort();
            let _ = std::fs::remove_file(file);
        }
    }
}

/// From, to and the session.
type Way = (String, String, String);

#[derive(Default)]
struct Open {
    doors: BTreeMap<String, (Arc<Seat>, Door)>,
    ways: BTreeMap<Way, (mpsc::Sender<Frame>, AbortHandle)>,
}

/// See the head of this file.
pub struct SameComputer {
    folder: PathBuf,
    people: Arc<dyn People>,
    open: Arc<Mutex<Open>>,
    runtime: tokio::runtime::Handle,
}

fn locked(open: &Mutex<Open>) -> MutexGuard<'_, Open> {
    open.lock().unwrap_or_else(|error| error.into_inner())
}

/// The folder belongs to this user and nobody else can look into it.
fn private_folder(folder: &Path) -> io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let found = std::fs::symlink_metadata(folder)?;
    let private = found.is_dir()
        && found.mode() & 0o077 == 0
        && found.uid() == rustix::process::geteuid().as_raw();
    match private {
        true => Ok(()),
        false => Err(io::Error::other("the folder is not private to this user")),
    }
}

/// Short, because the path of a socket may have about 100 bytes.
fn door_of(folder: &Path, person: &str, kind: Kind) -> PathBuf {
    let name = hex::encode(&Sha256::digest(person)[..10]);
    folder.join(match kind {
        Kind::Signals => name,
        Kind::Frames => format!("{name}f"),
    })
}

/// A door left behind by a Home that is gone opens for nobody.
fn listen(file: &Path) -> io::Result<UnixListener> {
    if std::os::unix::net::UnixStream::connect(file)
        .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused)
    {
        std::fs::remove_file(file)?;
    }
    UnixListener::bind(file)
}

impl SameComputer {
    /// Homes meet when they are given the same folder. Needs a running tokio
    /// runtime, and stays in it.
    pub fn new(folder: PathBuf, people: Arc<dyn People>) -> Self {
        Self {
            folder,
            people,
            open: Arc::default(),
            runtime: tokio::runtime::Handle::current(),
        }
    }

    /// The folder where the Homes of this user meet.
    pub fn usual_folder() -> PathBuf {
        let user = rustix::process::geteuid().as_raw();
        PathBuf::from(format!("/tmp/elastos-same-computer-{user}"))
    }

    async fn say(
        &self,
        from: &str,
        to: &str,
        signal: Signal,
        left: &AtomicBool,
    ) -> io::Result<Result<(), CommandError>> {
        let file = door_of(&self.folder, to, Kind::Signals);
        let mut stream = UnixStream::connect(file).await?;
        let ends = Ends {
            from,
            to,
            kind: Kind::Signals,
        };
        let people = self.people.as_ref();
        let verdict = introduce(&mut stream, people, &ends, Some(signal), None, left).await?;
        Ok(match verdict {
            Verdict::Taken => Ok(()),
            Verdict::Not(error) => Err(error),
        })
    }
}

impl Drop for SameComputer {
    fn drop(&mut self) {
        locked(&self.open).doors.clear();
    }
}

impl Module for SameComputer {
    fn here(&self, person: &str, home: Weak<dyn Receiver>) -> Result<(), CommandError> {
        let mut open = locked(&self.open);
        if open.doors.contains_key(person) {
            return Ok(());
        }
        let files = [Kind::Signals, Kind::Frames].map(|kind| door_of(&self.folder, person, kind));
        let _inside = self.runtime.enter();
        let listeners = private_folder(&self.folder)
            .and_then(|()| Ok([listen(&files[0])?, listen(&files[1])?]))
            .map_err(|error| {
                tracing::warn!(%error, "Homes on this computer cannot reach this person");
                CommandError::CarrierOffline
            })?;
        let seat = Arc::new(Seat {
            person: person.to_string(),
            people: self.people.clone(),
            home,
            partings: broadcast::Sender::new(MAX_PARTINGS),
        });
        let [signals, frames] = listeners;
        let tasks = [
            self.runtime
                .spawn(receive(signals, seat.clone(), Kind::Signals))
                .abort_handle(),
            self.runtime
                .spawn(receive(frames, seat.clone(), Kind::Frames))
                .abort_handle(),
        ];
        let door = Door { tasks, files };
        open.doors.insert(person.to_string(), (seat, door));
        Ok(())
    }

    fn online(&self, person: &str) -> bool {
        let open = locked(&self.open);
        let door = open.doors.get(person);
        door.is_some_and(|(_, door)| {
            !door.tasks.iter().any(AbortHandle::is_finished)
                && door.files.iter().all(|file| file.exists())
        })
    }

    fn away(&self, person: &str) {
        let mut open = locked(&self.open);
        open.doors.remove(person);
        open.ways.retain(|(from, _, _), _| from != person);
    }

    fn signal<'a>(&'a self, from: &'a str, to: &'a str, signal: Signal) -> Carrying<'a> {
        Box::pin(async move {
            if !self.online(from) {
                return Err(CommandError::CarrierOffline);
            }
            let left = AtomicBool::new(false);
            let said = tokio::time::timeout(LIMIT, self.say(from, to, signal, &left)).await;
            match said {
                Ok(Ok(answer)) => answer.map(|()| Carried::Arrived),
                _ if left.load(Ordering::Acquire) => Ok(Carried::OnItsWay),
                _ => Err(CommandError::Unreachable),
            }
        })
    }

    fn open(&self, from: &str, to: &str, session: &str) {
        let way = (from.to_string(), to.to_string(), session.to_string());
        let mut open = locked(&self.open);
        if open.ways.contains_key(&way) {
            return;
        }
        let Some((seat, _)) = open.doors.get(from) else {
            return;
        };
        let (seat, all) = (seat.clone(), self.open.clone());
        let (frames, line) = mpsc::channel(MAX_FRAMES_IN_LINE);
        let file = door_of(&self.folder, to, Kind::Frames);
        let place = way.clone();
        let task = self.runtime.spawn(async move {
            if let Err(error) = carry(&file, &seat, &way, line).await {
                tracing::debug!(%error, "a way for frames broke");
                locked(&all).ways.remove(&way);
                if let Some(home) = seat.home.upgrade() {
                    home.lost(&way.0, &way.1, &way.2);
                }
            }
        });
        open.ways.insert(place, (frames, task.abort_handle()));
    }

    fn frame(&self, from: &str, to: &str, session: &str, frame: &Frame) {
        self.open(from, to, session);
        let way = (from.to_string(), to.to_string(), session.to_string());
        if let Some((line, _)) = locked(&self.open).ways.get(&way) {
            // A full line loses the frame.
            let _ = line.try_send(frame.clone());
        }
    }

    fn close(&self, from: &str, to: &str, session: &str) {
        let way = (from.to_string(), to.to_string(), session.to_string());
        // The task writes what is in line and then ends the way.
        locked(&self.open).ways.remove(&way);
    }

    fn cut(&self, me: &str, other: &str) {
        let mut open = locked(&self.open);
        // Without its last word, the other end takes the way as broken. The
        // line stays open until the task is gone, so the task cannot say it.
        let theirs = |(from, to, _): &Way, _: &mut _| from == me && to == other;
        for (_, (line, task)) in open.ways.extract_if(.., theirs) {
            task.abort();
            self.runtime.spawn(async move { line.closed().await });
        }
        if let Some((seat, _)) = open.doors.get(me) {
            // Nobody listens when no way comes in.
            let _ = seat.partings.send(other.to_string());
        }
    }
}

/// Who speaks to whom, and about what.
struct Ends<'a> {
    from: &'a str,
    to: &'a str,
    kind: Kind,
}

impl Ends<'_> {
    /// What each end signs: its part, both names, both numbers and what is said.
    fn words(&self, part: &str, first: &str, second: &str, said: &[u8]) -> Vec<u8> {
        let kind = match self.kind {
            Kind::Signals => "signals",
            Kind::Frames => "frames",
        };
        let said = hex::encode(Sha256::digest(said));
        let parts = [part, kind, self.from, self.to, first, second, &said];
        let mut words = b"elastos.command-set.same-computer.v1".to_vec();
        for part in parts {
            words.extend((part.len() as u32).to_be_bytes());
            words.extend(part.as_bytes());
        }
        words
    }
}

fn what_is_said(signal: Option<&Signal>, session: Option<&str>) -> io::Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(signal, session))?)
}

fn once() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

fn refused(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, why)
}

/// The calling end: shows who calls, checks who answers, and says its part.
/// `left` is raised before the part goes out.
async fn introduce(
    stream: &mut UnixStream,
    people: &dyn People,
    ends: &Ends<'_>,
    signal: Option<Signal>,
    session: Option<String>,
    left: &AtomicBool,
) -> io::Result<Verdict> {
    let first = once();
    let hello = Hello {
        from: ends.from.to_string(),
        to: ends.to.to_string(),
        kind: ends.kind,
        once: first.clone(),
    };
    write_record(stream, &hello).await?;
    let proof: Result<Proof, CommandError> = read_record(stream).await?;
    let proof = match proof {
        Ok(proof) => proof,
        Err(error) => return Ok(Verdict::Not(error)),
    };
    let theirs = ends.words("answers", &first, &proof.once, b"");
    if !people.signed_by(ends.from, ends.to, &theirs, &proof.signature) {
        return Err(refused("somebody else answered at this door"));
    }
    let own = what_is_said(signal.as_ref(), session.as_deref())?;
    let own = ends.words("calls", &first, &proof.once, &own);
    let signature = people
        .sign(ends.from, &own)
        .ok_or_else(|| refused("this person has no key here"))?;
    let said = Said {
        signature,
        signal,
        session,
    };
    left.store(true, Ordering::Release);
    write_record(stream, &said).await?;
    read_record(stream).await
}

/// The answering end. `None` when the caller was told no.
async fn admit(
    stream: &mut UnixStream,
    seat: &Seat,
    kind: Kind,
) -> io::Result<Option<(String, Said)>> {
    let hello: Hello = read_record(stream).await?;
    let known = hello.to == seat.person
        && hello.kind == kind
        && hello.from != hello.to
        && seat.people.know_each_other(&seat.person, &hello.from);
    let ends = Ends {
        from: &hello.from,
        to: &hello.to,
        kind,
    };
    let second = once();
    let own = ends.words("answers", &hello.once, &second, b"");
    let signature = known.then(|| seat.people.sign(&seat.person, &own));
    let Some(signature) = signature.flatten() else {
        let no: Result<Proof, _> = Err(CommandError::Rejected);
        write_record(stream, &no).await?;
        return Ok(None);
    };
    let proof: Result<_, CommandError> = Ok(Proof {
        once: second.clone(),
        signature,
    });
    write_record(stream, &proof).await?;
    let said: Said = read_record(stream).await?;
    let theirs = what_is_said(said.signal.as_ref(), said.session.as_deref())?;
    let theirs = ends.words("calls", &hello.once, &second, &theirs);
    let people = &seat.people;
    if !people.signed_by(&seat.person, &hello.from, &theirs, &said.signature) {
        write_record(stream, &Verdict::Not(CommandError::Rejected)).await?;
        return Ok(None);
    }
    Ok(Some((hello.from, said)))
}

async fn receive(listener: UnixListener, seat: Arc<Seat>, kind: Kind) {
    // Ends with this task.
    let mut open = JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) if open.len() < MAX_CONNECTIONS => {
                    let seat = seat.clone();
                    open.spawn(async move {
                        let served = match kind {
                            Kind::Signals => take_signal(stream, &seat).await,
                            Kind::Frames => take_frames(stream, &seat).await,
                        };
                        if let Err(error) = served {
                            tracing::debug!(%error, "a connection on this computer ended");
                        }
                    });
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(%error, "nobody on this computer can reach this person now");
                    return;
                }
            },
            Some(_) = open.join_next(), if !open.is_empty() => {}
        }
    }
}

fn in_time<T>(done: Result<io::Result<T>, tokio::time::error::Elapsed>) -> io::Result<T> {
    done.unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()))
}

async fn take_signal(mut stream: UnixStream, seat: &Seat) -> io::Result<()> {
    let said = async {
        let Some((from, said)) = admit(&mut stream, seat, Kind::Signals).await? else {
            return Ok(());
        };
        let taken = match (said.signal, seat.home.upgrade()) {
            (Some(signal), Some(home)) => home.signal(&from, &seat.person, signal),
            _ => Err(CommandError::Rejected),
        };
        let verdict = taken.map_or_else(Verdict::Not, |()| Verdict::Taken);
        write_record(&mut stream, &verdict).await
    };
    in_time(tokio::time::timeout(LIMIT, said).await)
}

async fn take_frames(mut stream: UnixStream, seat: &Seat) -> io::Result<()> {
    // Before the proof is checked, so no removal falls in between.
    let mut partings = seat.partings.subscribe();
    let start = async {
        let admitted = admit(&mut stream, seat, Kind::Frames).await?;
        if admitted.is_some() {
            write_record(&mut stream, &Verdict::Taken).await?;
        }
        Ok(admitted)
    };
    let Some((from, said)) = in_time(tokio::time::timeout(LIMIT, start).await)? else {
        return Ok(());
    };
    let Some(session) = said.session else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let brought = async {
        while let Some(frame) = read_frame(&mut stream).await? {
            let Some(home) = seat.home.upgrade() else {
                break;
            };
            home.frame(&from, &seat.person, &session, frame);
        }
        io::Result::Ok(())
    };
    // A way that missed a name ends as well.
    let parted = async { while partings.recv().await.is_ok_and(|other| other != from) {} };
    let ended = tokio::select! {
        ended = brought => ended,
        () = parted => Err(io::ErrorKind::ConnectionAborted.into()),
    };
    if let (Err(_), Some(home)) = (&ended, seat.home.upgrade()) {
        home.lost(&seat.person, &from, &session);
    }
    ended
}

/// Brings the frames of one way to the other Home until the line is closed.
async fn carry(
    file: &Path,
    seat: &Seat,
    (from, to, session): &Way,
    mut line: mpsc::Receiver<Frame>,
) -> io::Result<()> {
    let start = async {
        let mut stream = UnixStream::connect(file).await?;
        let kind = Kind::Frames;
        let ends = Ends { from, to, kind };
        let (people, session) = (seat.people.as_ref(), Some(session.clone()));
        let left = AtomicBool::new(false);
        match introduce(&mut stream, people, &ends, None, session, &left).await? {
            Verdict::Taken => Ok(stream),
            Verdict::Not(_) => Err(refused("the other Home takes no frames")),
        }
    };
    let mut stream = in_time(tokio::time::timeout(LIMIT, start).await)?;
    let mut nothing = [0; 1];
    loop {
        tokio::select! {
            frame = line.recv() => match frame {
                Some(frame) => stream.write_all(&packed(&frame)).await?,
                None => {
                    stream.write_all(&[END]).await?;
                    return stream.shutdown().await;
                }
            },
            // The other end says nothing here, so this is its end.
            _ = stream.read(&mut nothing) => {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
        }
    }
}

const TRACKS: [Track; 4] = [Track::Voice, Track::Picture, Track::Screen, Track::Data];

fn packed(frame: &Frame) -> Vec<u8> {
    let track = TRACKS.iter().position(|track| *track == frame.track);
    let mut packed = vec![track.expect("each track is listed") as u8];
    packed.extend(frame.position.to_be_bytes());
    packed.extend((frame.bytes.len() as u32).to_be_bytes());
    packed.extend(&frame.bytes);
    packed
}

/// `None` when the other end closed the way as it should.
async fn read_frame(stream: &mut UnixStream) -> io::Result<Option<Frame>> {
    let track = stream.read_u8().await?;
    if track == END {
        return Ok(None);
    }
    let track = TRACKS.get(usize::from(track)).copied();
    let track = track.ok_or(io::ErrorKind::InvalidData)?;
    let position = stream.read_u64().await?;
    let length = stream.read_u32().await? as usize;
    if length > MAX_FRAME_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    Ok(Some(Frame {
        track,
        position,
        bytes,
    }))
}

async fn write_record(stream: &mut UnixStream, record: &impl Serialize) -> io::Result<()> {
    let record = serde_json::to_vec(record)?;
    if record.len() > MAX_RECORD_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    stream.write_u32(record.len() as u32).await?;
    stream.write_all(&record).await
}

async fn read_record<T: DeserializeOwned>(stream: &mut UnixStream) -> io::Result<T> {
    let length = stream.read_u32().await? as usize;
    if length > MAX_RECORD_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut record = vec![0; length];
    stream.read_exact(&mut record).await?;
    Ok(serde_json::from_slice(&record)?)
}
