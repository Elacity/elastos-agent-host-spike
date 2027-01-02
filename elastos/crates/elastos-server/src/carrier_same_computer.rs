//! The line between two Homes on one computer: a named pipe of the operating
//! system, in place of a connection.
//!
//! Every Home opens a pipe of its own, unless its owner switched that off
//! (`same_computer_pipe` in config.toml). So does the second process of an
//! installed Home, which runs the apps and has a key of its own. The name comes
//! from the public key, so a call for a peer finds the peer's pipe, or finds none
//! and takes the usual connection. The app, the permission checks and the records
//! are above this choice and never see it.
//!
//! What goes through the pipe are the same sealed packets that the usual
//! connection sends, from an endpoint that has no socket and no relay. One
//! opened pipe is one way with two directions. Nobody says in it who they are:
//! a packet belongs to the way it came by, and the handshake inside the packets
//! proves at both ends who is at the other one. So a program that takes the
//! name of a pipe learns neither what is said nor who calls.
//!
//! Each account of the computer has one folder for the pipes of its Homes. Others
//! can enter it, and neither list nor change it. A peer whose pipe is in the
//! caller's own folder is called through it or not at all. Another account can
//! use any name in a folder of its own, so a name there says nothing: every pipe
//! with the name is asked, and only the one that proves the key is the peer's.
//!
//! The pipe is a Unix socket: it says whose account the other end runs in, and
//! when that end is gone. A FIFO says neither, and on macOS it can mix two
//! packets of more than 512 bytes.

use super::module_link::{self, ModuleLink, Outgoing, Packet, PeerKey};
use super::*;
use nix::unistd::geteuid;
use std::collections::VecDeque;
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
use std::sync::{Mutex as StdMutex, MutexGuard, OnceLock};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

const SWITCH: &str = "same_computer_pipe";
/// Packets that wait for one way, and those that wait for this Home.
const QUEUE: usize = 1024;
/// Ways into this Home's pipe at the same time, for its own account and as many
/// again for all others. So nobody else can take the places of the own Homes.
const CALLERS: u16 = 128;
/// As many waiting packets as go out in one write.
const ONE_WRITE: usize = 64 * 1024;
/// A program that opens the pipe sends its first packet at once.
const FIRST_PACKET_WAIT: Duration = Duration::from_secs(5);
/// How long a pipe of another account may take to prove its key. Then the usual
/// connection is tried, because anybody there can use the name.
const OTHERS_WAIT_SECS: u64 = 2;
/// The folder of an account is named by this and the account's number.
const FOLDER: &str = "elastos-pipes-";

/// Where the Homes of this computer meet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Place {
    /// Every account has a folder in here.
    Common(PathBuf),
    /// The one folder that the owner named, for this account alone.
    Named(PathBuf),
}

impl Place {
    /// Where a Home meets the others when its owner set nothing. The folder does
    /// not depend on HOME, which two Homes of one account can have different.
    pub(super) fn usual() -> Self {
        Self::Common("/tmp".into())
    }

    fn own_folder(&self) -> PathBuf {
        match self {
            Self::Common(place) => place.join(folder_of(geteuid().as_raw())),
            Self::Named(folder) => folder.clone(),
        }
    }
}

/// What the owner chose, or else `usual`. None: switched off.
fn chosen_place(data_dir: &Path, usual: Option<Place>) -> Result<Option<Place>> {
    match crate::config_file::read(data_dir)?.get(SWITCH) {
        None => Ok(usual),
        Some(toml::Value::Boolean(false)) => Ok(None),
        Some(toml::Value::Boolean(true)) => Ok(Some(Place::usual())),
        Some(toml::Value::String(folder)) if Path::new(folder).is_absolute() => {
            Ok(Some(Place::Named(folder.into())))
        }
        Some(_) => anyhow::bail!("{SWITCH} is true, false or the full path of a folder"),
    }
}

/// Makes this account's folder. Others can enter it in a common place, and
/// neither list nor change it. A folder that the owner named must be one that no
/// other account can use.
fn make_folder(place: &Place) -> Result<PathBuf> {
    let folder = place.own_folder();
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    let found = std::fs::symlink_metadata(&folder)?;
    let own = found.is_dir() && found.uid() == geteuid().as_raw();
    match place {
        Place::Named(_) => anyhow::ensure!(
            own && found.mode() & 0o077 == 0,
            "{} must be a folder that only this account can use",
            folder.display()
        ),
        Place::Common(_) => {
            anyhow::ensure!(own, "{} is not this account's folder", folder.display());
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o711))?;
        }
    }
    Ok(folder)
}

fn folder_of(account: u32) -> String {
    format!("{FOLDER}{account}")
}

/// The account in the name of a folder, when the folder is that account's and
/// nobody else can put a pipe into it.
fn account_of(folder: &Path) -> Option<u32> {
    let name = folder.file_name()?.to_str()?;
    let account = name.strip_prefix(FOLDER)?.parse().ok()?;
    let found = std::fs::symlink_metadata(folder).ok()?;
    let theirs = found.is_dir() && found.uid() == account && found.mode() & 0o022 == 0;
    // One account has one folder, however else its number can be written.
    (theirs && name == folder_of(account)).then_some(account)
}

/// Where every other account would have the pipe with this name.
fn pipes_of_others(place: &Path, name: &str, own: u32) -> io::Result<Vec<(PathBuf, u32)>> {
    let folders = std::fs::read_dir(place)?
        .flatten()
        .map(|entry| entry.path());
    let theirs = folders.filter_map(|folder| Some((folder.join(name), account_of(&folder)?)));
    Ok(theirs.filter(|(_, account)| *account != own).collect())
}

/// Half of a SHA-256 names a pipe. A socket's path has room for 103 bytes. The
/// number counts the kinds of pipe: Homes of two kinds do not find each other
/// here and take the usual connection.
fn pipe_name(key: &PeerKey) -> String {
    let hash = Sha256::new()
        .chain_update(b"elastos.same-computer-pipe.v2")
        .chain_update(key)
        .finalize();
    hex::encode(&hash[..16])
}

/// The address of a way inside this Home's endpoint. It names no peer.
type Label = PeerKey;

fn label(kind: &[u8], which: &[u8]) -> Label {
    Sha256::new()
        .chain_update(b"elastos.same-computer-way.v1")
        .chain_update([kind.len() as u8])
        .chain_update(kind)
        .chain_update(which)
        .finalize()
        .into()
}

/// This Home's pipe. It is gone when this is dropped.
struct OwnPipe {
    path: PathBuf,
    accepting: tokio::task::JoinHandle<()>,
}

impl OwnPipe {
    fn open(place: &Place, own: &PeerKey, ways: &Arc<Ways>) -> Result<Self> {
        let path = make_folder(place)?.join(pipe_name(own));
        // A Home that ended without cleaning up left its pipe, where nobody
        // answers. One that answers has an owner, who keeps it.
        match std::os::unix::net::UnixStream::connect(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if nobody_there(&error) => std::fs::remove_file(&path)?,
            Err(error) => return Err(error.into()),
            Ok(_) => anyhow::bail!("another program of this Home already has its pipe"),
        }
        let listener = UnixListener::bind(&path)
            .with_context(|| format!("the pipe {} cannot be made", path.display()))?;
        let pipe = Self {
            path,
            accepting: tokio::spawn(accept(listener, ways.clone())),
        };
        // The folder says who can come as far as this.
        std::fs::set_permissions(&pipe.path, std::fs::Permissions::from_mode(0o666))?;
        Ok(pipe)
    }
}

impl Drop for OwnPipe {
    fn drop(&mut self) {
        self.accepting.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The system says whose account the program at the other end runs in.
fn runs_in(pipe: &UnixStream, account: u32) -> io::Result<()> {
    match pipe.peer_cred()?.uid() == account {
        true => Ok(()),
        false => Err(io::ErrorKind::PermissionDenied.into()),
    }
}

async fn accept(listener: UnixListener, ways: Arc<Ways>) {
    // The places of the own account and those of the others. One is used again
    // only when its last caller is gone.
    let mut places: [VecDeque<u16>; 2] = [(0..CALLERS).collect(), (0..CALLERS).collect()];
    let mut callers = JoinSet::new();
    loop {
        tokio::select! {
            Some(ended) = callers.join_next() => {
                if let Ok((whose, place)) = ended {
                    let whose: usize = whose;
                    places[whose].push_back(place);
                }
            }
            opened = listener.accept() => match opened {
                Ok((pipe, _)) => {
                    let whose = usize::from(runs_in(&pipe, geteuid().as_raw()).is_err());
                    let Some(place) = places[whose].pop_front() else {
                        debug!("carrier: too many callers at this Home's pipe");
                        continue;
                    };
                    let ways = ways.clone();
                    callers.spawn(async move {
                        let label = label(&[whose as u8], &place.to_be_bytes());
                        let (way, packets) = Way::new(0);
                        ways.open().insert(label, way);
                        ways.carry(label, pipe, packets, Some(FIRST_PACKET_WAIT)).await;
                        (whose, place)
                    });
                }
                Err(error) => {
                    // For example no free file handle. The next try can succeed.
                    warn!("carrier: this Home's pipe cannot be opened now: {error}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            },
        }
    }
}

#[derive(Debug)]
struct Way {
    packets: mpsc::Sender<Vec<u8>>,
    /// A peer proved its key over this way.
    proven: bool,
    /// The calls that ask at this moment who is at the other end.
    asking: usize,
}

impl Way {
    fn new(asking: usize) -> (Self, mpsc::Receiver<Vec<u8>>) {
        let (sender, packets) = mpsc::channel(QUEUE);
        let way = Self {
            packets: sender,
            proven: false,
            asking,
        };
        (way, packets)
    }
}

/// A way that one call asks. The last call that asks it closes it when no peer
/// proved a key over it, also a call that is given up while it waits.
struct Asked {
    ways: Arc<Ways>,
    label: Label,
    packets: mpsc::Sender<Vec<u8>>,
}

impl Drop for Asked {
    fn drop(&mut self) {
        let mut open = self.ways.open();
        let Some(way) = open.get_mut(&self.label) else {
            return;
        };
        // A pipe that ended can have a new one in its place.
        if way.packets.same_channel(&self.packets) {
            way.asking -= 1;
            if way.asking == 0 && !way.proven {
                open.remove(&self.label);
            }
        }
    }
}

/// The open ways of one endpoint.
#[derive(Debug)]
struct Ways {
    open: StdMutex<BTreeMap<Label, Way>>,
    incoming: mpsc::Sender<Packet>,
}

impl Ways {
    fn open(&self) -> MutexGuard<'_, BTreeMap<Label, Way>> {
        self.open.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// The way into this pipe: the one that is open, or a new one.
    async fn way_to(self: &Arc<Self>, path: &Path, account: u32) -> io::Result<Asked> {
        use std::os::unix::ffi::OsStrExt as _;
        let label = label(b"to", path.as_os_str().as_bytes());
        let asked = |packets| Asked {
            ways: self.clone(),
            label,
            packets,
        };
        let kept = |open: &mut BTreeMap<Label, Way>| {
            let way = open.get_mut(&label)?;
            (!way.packets.is_closed()).then(|| {
                way.asking += 1;
                asked(way.packets.clone())
            })
        };
        if let Some(way) = kept(&mut self.open()) {
            return Ok(way);
        }
        let pipe = UnixStream::connect(path).await?;
        runs_in(&pipe, account)?;
        // Another call may have been quicker. One pipe is one way.
        let mut open = self.open();
        if let Some(way) = kept(&mut open) {
            return Ok(way);
        }
        let (way, packets) = Way::new(1);
        let asked = asked(way.packets.clone());
        open.insert(label, way);
        let ways = self.clone();
        tokio::spawn(async move { ways.carry(label, pipe, packets, None).await });
        Ok(asked)
    }

    /// Carries packets both ways until one of the two Homes ends.
    async fn carry(
        &self,
        label: Label,
        pipe: UnixStream,
        packets: mpsc::Receiver<Vec<u8>>,
        first_within: Option<Duration>,
    ) {
        let (from, to) = pipe.into_split();
        let ended = tokio::select! {
            ended = read_from(from, label, first_within, &self.incoming) => ended,
            ended = write_into(to, packets) => ended,
        };
        if let Err(error) = ended {
            debug!("carrier: a pipe on this computer ended: {error}");
        }
        self.open().retain(|_, way| !way.packets.is_closed());
    }

    /// The way over which this peer proved its key. It stays open. It can be one
    /// that was open before the call.
    fn proven_by(&self, peer: &iroh::endpoint::Connection) -> Option<mpsc::Sender<Vec<u8>>> {
        let mut open = self.open();
        let paths = peer.paths();
        let mut used = paths.iter();
        used.find_map(|path| {
            let label = module_link::link_address(path.remote_addr())?;
            let way = open.get_mut(&label)?;
            way.proven = true;
            Some(way.packets.clone())
        })
    }
}

impl Outgoing for Arc<Ways> {
    fn send(&self, way: Label, packet: Vec<u8>) {
        if let Some(way) = self.open().get(&way) {
            let _ = way.packets.try_send(packet);
        }
    }
}

/// Packets, each after its length. Who sends them is not said here and not
/// believed: the seal of a packet proves it or not.
async fn read_from(
    pipe: OwnedReadHalf,
    way: Label,
    mut first_within: Option<Duration>,
    packets: &mpsc::Sender<Packet>,
) -> io::Result<()> {
    let mut pipe = BufReader::with_capacity(ONE_WRITE, pipe);
    loop {
        let next = async {
            let mut packet = vec![0; pipe.read_u16().await?.into()];
            pipe.read_exact(&mut packet).await?;
            io::Result::Ok(packet)
        };
        let packet = match first_within.take() {
            Some(wait) => tokio::time::timeout(wait, next).await??,
            None => next.await?,
        };
        // A full queue holds up this writer, and no packet is lost here.
        if packets.send((way, packet)).await.is_err() {
            return Ok(());
        }
    }
}

async fn write_into(
    mut pipe: OwnedWriteHalf,
    mut packets: mpsc::Receiver<Vec<u8>>,
) -> io::Result<()> {
    let mut bytes = Vec::new();
    while let Some(packet) = packets.recv().await {
        let mut next = Some(packet);
        while let Some(packet) = next {
            if let Ok(length) = u16::try_from(packet.len()) {
                bytes.extend_from_slice(&length.to_be_bytes());
                bytes.extend_from_slice(&packet);
            }
            next = match bytes.len() < ONE_WRITE {
                true => packets.try_recv().ok(),
                false => None,
            };
        }
        pipe.write_all(&bytes).await?;
        bytes.clear();
    }
    Ok(())
}

/// No Home has this pipe open: it was never there, or its Home ended.
fn nobody_there(error: &io::Error) -> bool {
    use io::ErrorKind::{ConnectionRefused, NotFound};
    matches!(error.kind(), NotFound | ConnectionRefused)
}

/// This Home's end of the line.
pub(super) struct Line {
    /// The one that calls and the one that answers. Both have the same key as the
    /// usual endpoint, and no other way out than the pipes. An endpoint sends all
    /// that it has for a peer over one path. With a single one, a call to a peer
    /// could go to the pipe by which that peer called before its Home was killed.
    calls: Endpoint,
    answers: Endpoint,
    place: Place,
    ways: Arc<Ways>,
    own: StdMutex<Option<OwnPipe>>,
    door: OnceLock<PeerDoor>,
}

impl Line {
    /// Opens this Home's pipe, unless its owner switched it off. `usual` is for
    /// an owner who set nothing. A Home whose pipe cannot be opened runs with
    /// its usual connection, and its log says why.
    pub(super) async fn open(
        data_dir: &Path,
        secret_key: &SecretKey,
        usual: Option<Place>,
    ) -> Option<Arc<Self>> {
        let opened = async {
            // The process that runs apps has another folder, without the
            // owner's config.toml.
            let owners = crate::runtime::shared_home_bundle_and_trust_dir(data_dir);
            match chosen_place(&owners, usual)? {
                Some(place) => Self::open_in(place, secret_key).await.map(Some),
                None => Ok(None),
            }
        };
        match opened.await {
            Ok(line) => line.map(Arc::new),
            Err(error) => {
                warn!("carrier: no pipe for the other Homes on this computer: {error:#}");
                None
            }
        }
    }

    async fn open_in(place: Place, secret_key: &SecretKey) -> Result<Self> {
        let own = *secret_key.public().as_bytes();
        let (answers, callers) = Self::bind(secret_key).await?;
        let (calls, ways) = Self::bind(secret_key).await?;
        let pipe = OwnPipe::open(&place, &own, &callers)?;
        info!("carrier: this Home's pipe is {}", pipe.path.display());
        Ok(Self {
            calls,
            answers,
            place,
            ways,
            own: StdMutex::new(Some(pipe)),
            door: OnceLock::new(),
        })
    }

    /// An endpoint and its ways, of which none is open yet.
    async fn bind(secret_key: &SecretKey) -> Result<(Endpoint, Arc<Ways>)> {
        let incoming = mpsc::channel(QUEUE);
        let ways = Arc::new(Ways {
            open: StdMutex::default(),
            incoming: incoming.0.clone(),
        });
        let link = ModuleLink::new(ways.clone(), incoming);
        let endpoint = bind_module_endpoint(secret_key.clone(), link).await?;
        Ok((endpoint, ways))
    }

    /// Answers the calls that come through the pipe, with the same handler as
    /// the usual connection, and counts them with the others in `keeper`. A call
    /// that came earlier has waited.
    pub(super) fn answer_with(&self, keeper: Arc<peer_door::Keeper>, calls: FileHandler) {
        let handlers = vec![(CARRIER_ALPN, calls.into())];
        self.door
            .get_or_init(|| PeerDoor::kept_by(keeper, &self.answers, handlers));
    }

    /// A connection to a peer on this computer. None: its Home has no pipe open
    /// here, so the usual connection looks for it.
    pub(super) async fn dial(
        &self,
        peer: iroh::PublicKey,
        timeout_secs: u64,
    ) -> Option<Result<CarrierClient>> {
        let name = pipe_name(peer.as_bytes());
        let account = geteuid().as_raw();
        let own = self.place.own_folder().join(&name);
        match self.ways.way_to(&own, account).await {
            Ok(way) => {
                let client = self.ask(peer, vec![way], timeout_secs).await;
                return Some(
                    client.context("the Home on this computer did not answer through its pipe"),
                );
            }
            Err(error) if nobody_there(&error) => {}
            Err(error) => {
                return Some(Err(error).context("the pipe on this computer cannot be opened"))
            }
        }
        let Place::Common(place) = self.place.clone() else {
            return None;
        };
        let others = tokio::task::spawn_blocking(move || pipes_of_others(&place, &name, account));
        self.dial_others(peer, others.await.ok()?.ok()?, timeout_secs)
            .await
            .map(Ok)
    }

    /// Asks these pipes of other accounts, all at once. None: nobody there
    /// proves the peer's key.
    async fn dial_others(
        &self,
        peer: iroh::PublicKey,
        pipes: Vec<(PathBuf, u32)>,
        timeout_secs: u64,
    ) -> Option<CarrierClient> {
        let mut ways = Vec::new();
        for (path, account) in pipes {
            ways.extend(self.ways.way_to(&path, account).await);
        }
        if ways.is_empty() {
            return None;
        }
        self.ask(peer, ways, timeout_secs.min(OTHERS_WAIT_SECS))
            .await
            .inspect_err(|error| {
                info!(
                    "carrier: a pipe of another account is not the Home that was called: {error:#}"
                )
            })
            .ok()
    }

    /// Asks these ways at once. Those that prove nothing are closed at its end.
    async fn ask(
        &self,
        peer: iroh::PublicKey,
        ways: Vec<Asked>,
        timeout_secs: u64,
    ) -> Result<CarrierClient> {
        let address = module_link::endpoint_address(peer, ways.iter().map(|way| way.label));
        let client =
            CarrierClient::connect_known_endpoint(&self.calls, address, timeout_secs).await?;
        let packets = self.ways.proven_by(&client.conn);
        let packets = packets.context("the pipe ended")?;
        // The pipe knows at once that the other Home ended. Without this a call
        // would wait for the answer of a Home that is gone.
        let conn = client.conn.weak_handle();
        tokio::spawn(async move {
            tokio::select! {
                _ = conn.closed() => {}
                () = packets.closed() => {
                    if let Some(conn) = conn.upgrade() {
                        conn.close(0u32.into(), b"the Home on this computer ended");
                    }
                }
            }
        });
        Ok(client)
    }

    /// Called after the usual connection has ended, so that a peer never finds
    /// this Home there and not here.
    pub(super) async fn close(&self) {
        tokio::join!(self.calls.close(), self.answers.close());
        // With its pipe and its endpoint the ways of the callers end too.
        self.own
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        self.ways.open().clear();
    }
}

#[cfg(test)]
#[path = "carrier_same_computer_tests.rs"]
mod tests;
