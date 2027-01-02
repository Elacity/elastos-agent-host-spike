//! Home's side of the key keeper: starts it, asks it, and starts it again when it
//! ends.

use std::ffi::OsString;
use std::os::fd::AsRawFd as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure, Context, Result};
use elastos_identity::{DidSigner, KeyHolder, KeyRef, Person, Sealing, Signable};
use elastos_runtime::auth::{
    PrincipalRootProtectionV1, PrincipalRootRecoveryArchiveV1, RecoveryKitV1,
};
use elastos_runtime::capability::manager::TokenSigner;
use elastos_runtime::capability::{CapabilityManager, CapabilityStore, CapabilityToken};
use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
use elastos_runtime::provider::ProviderBridge;
use serde_json::Value;
use zeroize::Zeroizing;

use elastos_wallet_contract::WipingJson;

use super::helpers::{self, Helper};
use super::token::{self, Kind};
use super::wire::{self, Refusal};
use super::{
    Answer, BroughtBack, FileName, HandedOver, Hello, How, KeyFile, KeyFiles, KeyStoreStep,
    LocalAppsStep, NewPassphrase, Opened, Question, Seals, WalletFrom, Way, What,
};
use crate::auth::{NewAgentKey, RootDataKey, SeedOf};
use crate::home_key_custody::HomeKeyVault;

/// Lanes for questions that never wait for a file of Home, so they are answered
/// also while the others wait: signatures, names, and the end of a lock.
const QUICK_LANES: usize = 4;
/// Lanes for everything else.
const OTHER_LANES: usize = 6;
/// A keeper starts in well under a second; a busy computer may take longer.
const READY: Duration = Duration::from_secs(30);
/// How long the keeper may be silent before Home takes it for lost.
const SILENT_QUICK: Duration = Duration::from_secs(30);
const SILENT: Duration = Duration::from_secs(180);
/// How long Home waits for the keeper's end when it stops.
const LEAVE: Duration = Duration::from_secs(10);
/// A keeper that ends sooner than this did not work at all.
const SHORT_LIFE: Duration = Duration::from_secs(10);
const SHORT_LIVES: u32 = 3;
/// After so many of them Home waits before it tries once more.
const REST: Duration = Duration::from_secs(30);

type Keepers = RwLock<Vec<(PathBuf, Arc<Keeper>)>>;
static KEEPERS: OnceLock<Keepers> = OnceLock::new();

fn keepers() -> &'static Keepers {
    KEEPERS.get_or_init(RwLock::default)
}

/// The keeper of the Home in this folder, when it has one.
pub(crate) fn kept(data_dir: &Path) -> Option<Arc<Keeper>> {
    let keepers = keepers().read().unwrap_or_else(|error| error.into_inner());
    if keepers.is_empty() {
        return None;
    }
    let find = |folder: &Path| {
        keepers
            .iter()
            .find(|(known, _)| known == folder)
            .map(|(_, keeper)| Arc::clone(keeper))
    };
    find(data_dir).or_else(|| find(&data_dir.canonicalize().ok()?))
}

/// The keeper that made this token.
fn by_token(token: &str) -> Result<Arc<Keeper>> {
    let tag = token::tag_of(token).context("this is no key of Home")?;
    keepers()
        .read()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .find(|(_, keeper)| keeper.running().tag == tag)
        .map(|(_, keeper)| Arc::clone(keeper))
        .context(token::STALE)
}

/// The keeper that has the phrase of this Kit, when the Kit only names it.
pub(crate) fn keeper_of_kit(kit: &RecoveryKitV1) -> Result<Option<Arc<Keeper>>> {
    token::from_phrase(&kit.recovery_phrase)
        .map(|token| by_token(&token))
        .transpose()
}

/// What signs with the key behind this token. `None`: the text is no token.
pub(crate) fn signer_of_token(text: &str) -> Result<Option<DidSigner>> {
    if !token::is_kind(text, Kind::Seed) {
        return Ok(None);
    }
    let name = token::name_of(text).unwrap_or_default().to_string();
    let holder = by_token(text)?;
    DidSigner::kept(name, KeyRef::Kept(text.to_string()), holder).map(Some)
}

/// The keeper of the Home whose own custody pool key this file is.
pub(crate) fn keeper_of_pool_key(path: &Path) -> Option<Arc<Keeper>> {
    let keepers = keepers().read().unwrap_or_else(|error| error.into_inner());
    let folders: Vec<PathBuf> = keepers.iter().map(|(folder, _)| folder.clone()).collect();
    drop(keepers);
    folders.into_iter().find_map(|folder| {
        let own = crate::custody_pool_setup::policy_authority_key_path(&folder);
        let same = own == path || path.canonicalize().is_ok_and(|path| path == own);
        // A key that is not made yet has no place of its own.
        let same = same
            || path.file_name() == own.file_name()
                && path.parent().and_then(|folder| folder.canonicalize().ok())
                    == own.parent().map(Path::to_path_buf);
        same.then(|| kept(&folder)).flatten()
    })
}

/// The program that becomes the keeper, and what it is told: the numbers of its
/// lanes.
#[derive(Clone)]
pub struct Program {
    pub path: PathBuf,
    pub tell: fn(&mut std::process::Command, &[OsString]),
}

impl Program {
    /// This same program, once more.
    pub fn this() -> Result<Self> {
        Ok(Self::elastos(crate::api::browser_front::this_program()?))
    }

    pub fn elastos(path: PathBuf) -> Self {
        Self {
            path,
            tell: |command, lanes| {
                command.arg(super::KEEPER).args(lanes);
            },
        }
    }
}

/// Starts the keeper of this Home. From here on nothing in this process opens a key
/// of it.
pub fn start(program: Program, data_dir: &Path) -> Result<()> {
    let keeper = Keeper::start(program, data_dir)?;
    // This process serves one Home, and it never needs the key of any other.
    elastos_identity::hold_no_keys();
    keeper.take_up();
    Ok(())
}

/// Ends the keeper of this Home, after everything that Home had to sign.
pub fn stop(data_dir: &Path) {
    if let Some(keeper) = kept(data_dir) {
        keeper.stop();
    }
}

/// A bridge to this helper, when a keeper starts the helpers of this Home.
pub fn helper_of(data_dir: &Path, helper: Helper) -> Option<Result<Arc<ProviderBridge>>> {
    kept(data_dir).map(|keeper| keeper.helper(helper))
}

/// What gives apps their permissions in a Home whose keeper has the key for that.
/// `None`: this Home has no keeper.
pub fn permissions(
    data_dir: &Path,
    store: Arc<CapabilityStore>,
    audit: Arc<AuditLog>,
    metrics: Arc<MetricsManager>,
) -> Option<Result<CapabilityManager>> {
    let keeper = kept(data_dir)?;
    let manager = || {
        let (public, made) = keeper.permission_key(true)?;
        if made {
            CapabilityManager::note_new_key(&audit);
        }
        let public = ed25519_dalek::VerifyingKey::from_bytes(&public)?;
        let signer: Arc<dyn TokenSigner> = keeper.clone();
        Ok(CapabilityManager::with_signer(
            public, signer, store, audit, metrics,
        ))
    };
    Some(manager())
}

/// The steps for local app files, when a keeper does them. `None`: this process does
/// them itself.
pub struct LocalApps(Arc<Keeper>);

impl LocalApps {
    pub fn of(data_dir: &Path) -> Option<Self> {
        kept(data_dir).map(Self)
    }

    /// The sentence that keeps local apps off, if there is one.
    pub fn get_ready(&self) -> Result<Option<String>> {
        Ok(self.step(LocalAppsStep::Prepare)?.1)
    }

    pub fn other_marker(&self) -> bool {
        self.step(LocalAppsStep::OtherMarker)
            .is_ok_and(|(yes, _)| yes)
    }

    /// The error is the sentence for people.
    pub fn bring_up(&self) -> std::result::Result<(), String> {
        match self.step(LocalAppsStep::BringUp) {
            Ok((true, _)) => Ok(()),
            Ok((false, sentence)) => Err(sentence.unwrap_or_default()),
            Err(error) => Err(error.to_string()),
        }
    }

    fn step(&self, step: LocalAppsStep) -> Result<(bool, Option<String>)> {
        match self.0.ask(Person::Home, What::LocalApps { step }, &[])? {
            (Answer::Local { yes, refusal }, _) => Ok((yes, refusal)),
            _ => bail!(OTHER_ANSWER),
        }
    }
}

const OTHER_ANSWER: &str = "the key keeper gave another answer";
const GONE: &str = say!("server.homes_key_keeper_has_ended_try_again");

pub(crate) struct Keeper {
    program: Program,
    data_dir: PathBuf,
    /// The public name of this Home. It does not change while Home runs.
    name: String,
    running: Mutex<Running>,
    /// The number of the running keeper, or zero while there is none. Read without
    /// the lock above.
    now: AtomicU64,
    started: AtomicU64,
    me: Weak<Self>,
    quick: Lanes,
    other: Lanes,
    stopping: AtomicBool,
    /// The keys of an open Home went with a keeper, and its apps still run.
    lost_open: AtomicBool,
}

struct Running {
    child: Option<Child>,
    /// The keeper ends when this closes, however Home ends.
    lifeline: Option<UnixStream>,
    tag: String,
    helpers: Vec<Option<UnixStream>>,
    since: Instant,
    short_lives: u32,
}

#[derive(Default)]
struct Lanes {
    free: Mutex<Vec<(u64, UnixStream)>>,
    returned: Condvar,
}

/// What a start gives.
struct Started {
    child: Child,
    lifeline: UnixStream,
    tag: String,
    name: String,
    quick: Vec<UnixStream>,
    other: Vec<UnixStream>,
    helpers: Vec<UnixStream>,
}

impl Started {
    fn begin(program: &Program, data_dir: &Path) -> Result<Self> {
        let pairs = |count: usize| -> Result<(Vec<UnixStream>, Vec<UnixStream>)> {
            Ok((0..count)
                .map(|_| UnixStream::pair())
                .collect::<std::io::Result<Vec<_>>>()?
                .into_iter()
                .unzip())
        };
        let (mut lanes, mut theirs) = pairs(QUICK_LANES + OTHER_LANES)?;
        let (helpers, their_helpers) = pairs(Helper::ALL.len())?;
        theirs.extend(their_helpers);
        let (mut lifeline, their_lifeline) = UnixStream::pair()?;

        let mut command = std::process::Command::new(&program.path);
        let arguments: Vec<OsString> = theirs
            .iter()
            .map(|lane| lane.as_raw_fd().to_string().into())
            .collect();
        (program.tell)(&mut command, &arguments);
        command
            .stdin(Stdio::from(std::os::fd::OwnedFd::from(their_lifeline)))
            .stdout(Stdio::null());
        let numbers: Vec<_> = theirs.iter().map(|lane| lane.as_raw_fd()).collect();
        // SAFETY: fcntl is safe between fork and exec, and the closure owns the
        // numbers. Every other descriptor of Home closes on exec.
        unsafe {
            use std::os::unix::process::CommandExt as _;
            command.pre_exec(move || {
                for lane in &numbers {
                    if libc::fcntl(*lane, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        let mut child = Reaped(Some(command.spawn()?));
        // Without these drops no end of the child would ever show here.
        drop(command);
        drop(theirs);
        lifeline.set_read_timeout(Some(READY))?;
        let hello = Hello {
            data_dir: data_dir.to_path_buf(),
        };
        wire::send(&mut lifeline, &hello, &[])?;
        let (answer, _) = wire::receive(&mut lifeline, None)
            .context("it did not get ready in time")?
            .context("it ended before it was ready")?;
        let (tag, name) = match answer {
            Answer::Key { token, name } => (token, name),
            Answer::Refused(refusal) => return Err(refusal.into()),
            _ => bail!(OTHER_ANSWER),
        };
        lifeline.set_read_timeout(None)?;
        let other = lanes.split_off(QUICK_LANES);
        for (lanes, silent) in [(&lanes, SILENT_QUICK), (&other, SILENT)] {
            for lane in lanes {
                lane.set_read_timeout(Some(silent))?;
                lane.set_write_timeout(Some(silent))?;
            }
        }
        Ok(Self {
            child: child.0.take().expect("the child is here until now"),
            lifeline,
            tag,
            name,
            quick: lanes,
            other,
            helpers,
        })
    }
}

/// A keeper that never got ready does not stay behind.
struct Reaped(Option<Child>);

impl Drop for Reaped {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Lanes {
    fn free(&self) -> MutexGuard<'_, Vec<(u64, UnixStream)>> {
        self.free.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn fill(&self, keeper: u64, lanes: Vec<UnixStream>) {
        let mut free = self.free();
        *free = lanes.into_iter().map(|lane| (keeper, lane)).collect();
        self.returned.notify_all();
    }

    /// Waits for a lane to this keeper. `None`: it is not the running one any more.
    fn take(&self, keeper: u64, now: &AtomicU64) -> Option<UnixStream> {
        let mut free = self.free();
        loop {
            if keeper == 0 || now.load(Ordering::SeqCst) != keeper {
                return None;
            }
            if let Some(at) = free.iter().position(|(of, _)| *of == keeper) {
                return Some(free.swap_remove(at).1);
            }
            free = self
                .returned
                .wait_timeout(free, Duration::from_secs(1))
                .unwrap_or_else(|error| error.into_inner())
                .0;
        }
    }

    fn give_back(&self, keeper: u64, lane: UnixStream) {
        self.free().push((keeper, lane));
        self.returned.notify_one();
    }
}

impl What {
    /// It waits for no file that another part of Home can hold.
    fn is_quick(&self) -> bool {
        matches!(
            self,
            Self::Name
                | Self::Nickname
                | Self::MarketSubject
                | Self::Sign { .. }
                | Self::Seal { .. }
                | Self::SignPermission
                | Self::OpenSignIns
                | Self::SealSignIns
                | Self::Publish { .. }
                | Self::Drop { .. }
                | Self::Lock
        )
    }

    /// Moving files and starting a helper take as long as they take.
    fn may_take_long(&self) -> bool {
        matches!(
            self,
            Self::LocalApps { .. } | Self::Start { .. } | Self::OpenRuntime { .. }
        )
    }

    /// Asking a second time changes nothing that the first time did not.
    fn can_be_asked_again(&self) -> bool {
        !matches!(
            self,
            Self::Unlock { .. }
                | Self::UnlockBy { .. }
                | Self::ChangePassphrase
                | Self::KeyStore {
                    step: KeyStoreStep::TurnOn
                }
                | Self::Publish { .. }
                | Self::WalletTook { .. }
                | Self::PoolKey { create: true }
                | Self::OpenRuntime { .. }
        )
    }
}

impl Keeper {
    pub(super) fn start(program: Program, data_dir: &Path) -> Result<Arc<Self>> {
        // A new Home has no folder yet, and its name must stay the same.
        std::fs::create_dir_all(data_dir)?;
        let data_dir = data_dir.canonicalize()?;
        let started = Started::begin(&program, &data_dir)
            .context("Home could not start the part that keeps its keys")?;
        let keeper = Arc::new_cyclic(|me| Self {
            me: me.clone(),
            started: AtomicU64::new(0),
            program,
            name: started.name.clone(),
            data_dir,
            running: Mutex::new(Running {
                child: None,
                lifeline: None,
                tag: String::new(),
                helpers: Vec::new(),
                since: Instant::now(),
                short_lives: 0,
            }),
            now: AtomicU64::new(0),
            quick: Lanes::default(),
            other: Lanes::default(),
            stopping: AtomicBool::new(false),
            lost_open: AtomicBool::new(false),
        });
        keeper.run(&mut keeper.running(), started)?;
        Ok(keeper)
    }

    fn me(&self) -> Arc<Self> {
        self.me.upgrade().expect("whoever asks holds the keeper")
    }

    pub(super) fn take_up(&self) {
        let mut keepers = keepers().write().unwrap_or_else(|error| error.into_inner());
        keepers.retain(|(folder, _)| *folder != self.data_dir);
        keepers.push((self.data_dir.clone(), self.me()));
        drop(keepers);
        let holder: Arc<dyn KeyHolder> = self.me();
        elastos_identity::set_key_holder(&self.data_dir, Some(holder));
    }

    fn running(&self) -> MutexGuard<'_, Running> {
        self.running
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Uses a keeper that has just started, and watches for its end.
    fn run(&self, running: &mut Running, started: Started) -> Result<()> {
        ensure!(
            started.name == self.name,
            "identity device.key changed or is corrupt"
        );
        let number = self.started.fetch_add(1, Ordering::SeqCst) + 1;
        let mut ended = started.lifeline.try_clone()?;
        running.child = Some(started.child);
        running.lifeline = Some(started.lifeline);
        running.tag = started.tag;
        running.helpers = started.helpers.into_iter().map(Some).collect();
        running.since = Instant::now();
        self.now.store(number, Ordering::SeqCst);
        self.quick.fill(number, started.quick);
        self.other.fill(number, started.other);
        let keeper = self.me.clone();
        std::thread::Builder::new()
            .name("key keeper watch".into())
            .spawn(move || {
                let _ = wire::receive::<_, ()>(&mut ended, None);
                if let Some(keeper) = keeper.upgrade() {
                    keeper.lost(number);
                }
            })?;
        Ok(())
    }

    /// This keeper does not answer any more. Starts the next one, unless somebody
    /// has done so already. Zero: there is none, so start one.
    fn lost(&self, number: u64) {
        let mut running = self.running();
        if !self.is_now(number) || self.stopping.load(Ordering::SeqCst) {
            return;
        }
        self.end(&mut running);
        // One that keeps ending is not started without end. Home stays up and says
        // what is missing.
        if running.short_lives >= SHORT_LIVES && running.since.elapsed() < REST {
            return;
        }
        let started = Started::begin(&self.program, &self.data_dir)
            .and_then(|started| self.run(&mut running, started));
        if let Err(error) = started {
            running.since = Instant::now();
            running.short_lives = running.short_lives.max(SHORT_LIVES);
            tracing::error!("Home could not start the part that keeps its keys: {error:#}");
        }
    }

    /// The same for whoever only has to know that this keeper has ended. The next one
    /// starts meanwhile.
    pub(super) fn gone(&self, number: u64) {
        {
            let mut running = self.running();
            if !self.is_now(number) || self.stopping.load(Ordering::SeqCst) {
                return;
            }
            self.end(&mut running);
        }
        let keeper = self.me();
        std::thread::spawn(move || keeper.lost(0));
    }

    /// Whether this is the keeper that runs now.
    pub(super) fn is_now(&self, number: u64) -> bool {
        self.now.load(Ordering::SeqCst) == number
    }

    /// Ends the running keeper, if there is one, and waits until it has.
    fn end(&self, running: &mut Running) {
        if let Some(mut child) = running.child.take() {
            let number = self.now.swap(0, Ordering::SeqCst);
            let _ = child.kill();
            let ended = child.wait();
            eprintln!(
                "[gateway] the part that keeps the keys ended ({}); starting it again",
                ended.map_or_else(|error| error.to_string(), |status| status.to_string())
            );
            running.short_lives = if running.since.elapsed() < SHORT_LIFE {
                running.short_lives + 1
            } else {
                0
            };
            running.since = Instant::now();
            running.lifeline = None;
            running.tag.clear();
            running.helpers.clear();
            // An open Home had its keys there. This thread can be in the middle of
            // something that holds a lock of Home, so another one closes it.
            let keeper = self.me();
            std::thread::spawn(move || {
                HomeKeyVault::lost(&keeper.data_dir, number);
            });
        }
    }

    /// The public half of the key that signs what apps may do. True: it was made now.
    fn permission_key(&self, make: bool) -> Result<([u8; 32], bool)> {
        let (answer, public) = self.ask(Person::Home, What::PermissionKey { make }, &[])?;
        let Answer::Permission { made } = answer else {
            bail!(OTHER_ANSWER);
        };
        let public = public.as_slice().try_into().context(OTHER_ANSWER)?;
        Ok((public, made))
    }

    pub(crate) fn note_lost_open(&self) {
        self.lost_open.store(true, Ordering::SeqCst);
    }

    /// A look only. Whoever locks or opens Home meanwhile decides what becomes of it.
    pub(crate) fn is_lost_open(&self) -> bool {
        self.lost_open.load(Ordering::SeqCst)
    }

    /// True once after the keys of an open Home went with a keeper: its wallet and
    /// apps are to be stopped as after any other lock.
    pub(crate) fn take_lost_open(&self) -> bool {
        self.lost_open.swap(false, Ordering::SeqCst)
    }

    fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let mut running = self.running();
        // The watching thread has this socket too, so closing it here is not enough.
        if let Some(lifeline) = running.lifeline.take() {
            let _ = lifeline.shutdown(std::net::Shutdown::Both);
        }
        let Some(mut child) = running.child.take() else {
            return;
        };
        let until = Instant::now() + LEAVE;
        while Instant::now() < until {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(all(test, feature = "passphrase-unlock"))]
    pub(super) fn process(&self) -> Option<u32> {
        self.running().child.as_ref().map(Child::id)
    }

    /// A question is on its way.
    #[cfg(all(test, feature = "passphrase-unlock"))]
    pub(super) fn busy(&self) -> bool {
        self.quick.free().len() < QUICK_LANES
    }

    #[cfg(all(test, feature = "passphrase-unlock"))]
    pub(super) fn ask_for_test(&self, person: Person, what: What) -> Result<()> {
        self.ask(person, what, &[]).map(drop)
    }

    #[cfg(all(test, feature = "passphrase-unlock"))]
    pub(super) fn ask_with_bytes(&self, what: What, bytes: &[u8]) -> Result<()> {
        self.ask(Person::Home, what, bytes).map(drop)
    }

    #[cfg(test)]
    pub(super) fn lay_down(&self) {
        elastos_identity::set_key_holder(&self.data_dir, None);
        keepers()
            .write()
            .unwrap_or_else(|error| error.into_inner())
            .retain(|(folder, _)| *folder != self.data_dir);
        self.stop();
    }

    /// Asks one question. A keeper that ends in the meantime has a successor, and
    /// a question that can be asked again goes to it.
    fn ask(&self, person: Person, what: What, bytes: &[u8]) -> Asked {
        self.ask_with(person, what, bytes, &|_| Ok(()))
    }

    /// An answer can take a moment, or longer when the keeper stands still. Other
    /// tasks of Home go on meanwhile.
    fn ask_with(
        &self,
        person: Person,
        what: What,
        bytes: &[u8],
        reply: &dyn Fn(&Answer) -> Result<()>,
    ) -> Asked {
        use tokio::runtime::{Handle, RuntimeFlavor};
        let ask = || self.ask_now(person, what, bytes, reply);
        match Handle::try_current() {
            Ok(home) if home.runtime_flavor() == RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(ask)
            }
            _ => ask(),
        }
    }

    fn ask_now(
        &self,
        person: Person,
        what: What,
        bytes: &[u8],
        reply: &dyn Fn(&Answer) -> Result<()>,
    ) -> Asked {
        let lanes = if what.is_quick() {
            &self.quick
        } else {
            &self.other
        };
        let long = what.may_take_long();
        let again = what.can_be_asked_again();
        let question = Question { person, what };
        for _ in 0..2 {
            if self.now.load(Ordering::SeqCst) == 0 {
                self.lost(0);
            }
            let number = self.now.load(Ordering::SeqCst);
            // Another one has started while this one waited: it asks that one.
            let Some(mut lane) = lanes.take(number, &self.now) else {
                continue;
            };
            // A lane whose other end has gone takes no settings. The question tells.
            if long {
                let _ = lane.set_read_timeout(None);
            }
            let told = exchange(&mut lane, &question, bytes, reply);
            if long {
                let _ = lane.set_read_timeout(Some(SILENT));
            }
            match told {
                Ok((answer, content)) => {
                    lanes.give_back(number, lane);
                    return match answer {
                        Answer::Refused(refusal) => Err(refusal.into()),
                        answer => Ok((answer, content)),
                    };
                }
                // It was too large to ask, so the lane is as it was.
                Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                    lanes.give_back(number, lane);
                    return Err(error.into());
                }
                Err(error) => {
                    tracing::warn!(%error, "the key keeper gave no answer");
                    self.lost(number);
                    if !again {
                        break;
                    }
                }
            }
        }
        bail!(GONE)
    }

    fn done(&self, person: Person, what: What, bytes: &[u8]) -> Result<()> {
        match self.ask(person, what, bytes)?.0 {
            Answer::Done => Ok(()),
            _ => bail!(OTHER_ANSWER),
        }
    }

    fn content(&self, person: Person, what: What, bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        match self.ask(person, what, bytes)? {
            (Answer::Done, content) => Ok(content),
            _ => bail!(OTHER_ANSWER),
        }
    }

    fn key(&self, person: Person, what: What) -> Result<(String, String)> {
        match self.ask(person, what, &[])?.0 {
            Answer::Key { token, name } => Ok((token, name)),
            _ => bail!(OTHER_ANSWER),
        }
    }

    fn kit(&self, person: Person, what: What) -> Result<RecoveryKitV1> {
        match self.ask(person, what, &[])?.0 {
            Answer::Kit(kit) => Ok(*kit),
            _ => bail!(OTHER_ANSWER),
        }
    }

    // -- the Home's lock ----------------------------------------------------

    pub(crate) fn key_files(&self) -> Result<KeyFiles> {
        let vault = HomeKeyVault::kept_candidate(&self.data_dir);
        match self.ask(Person::Home, What::KeyFiles { vault }, &[])?.0 {
            Answer::KeyFiles(files) => Ok(files),
            _ => bail!(OTHER_ANSWER),
        }
    }

    /// Opens this Home with its passphrase, or sets the passphrase. The keeper asks
    /// back before each step that changes a file.
    pub(crate) fn unlock(
        &self,
        phrase: &str,
        set: bool,
        (protections, had_passphrase): (bool, bool),
        allowed: Option<&dyn Fn() -> Result<()>>,
        still_wanted: &dyn Fn() -> Result<()>,
    ) -> Result<Arc<KeptVault>> {
        let what = What::Unlock {
            set,
            protections,
            had_passphrase,
        };
        self.opened(what, phrase.as_bytes(), allowed, still_wanted)
    }

    /// The same with a key that the keeper gets itself.
    pub(crate) fn unlock_by(
        &self,
        way: Way,
        (protections, had_passphrase): (bool, bool),
        allowed: Option<&dyn Fn() -> Result<()>>,
        still_wanted: &dyn Fn() -> Result<()>,
    ) -> Result<Arc<KeptVault>> {
        let what = What::UnlockBy {
            way,
            protections,
            had_passphrase,
        };
        self.opened(what, &[], allowed, still_wanted)
    }

    fn opened(
        &self,
        what: What,
        bytes: &[u8],
        allowed: Option<&dyn Fn() -> Result<()>>,
        still_wanted: &dyn Fn() -> Result<()>,
    ) -> Result<Arc<KeptVault>> {
        let reply = |question: &Answer| match question {
            Answer::StillWanted => still_wanted(),
            Answer::Allowed => allowed.map_or(Ok(()), |allowed| allowed()),
            _ => bail!(OTHER_ANSWER),
        };
        match self.ask_with(Person::Home, what, bytes, &reply)?.0 {
            // Another keeper that has started by now does not know this number, so
            // nobody can publish it there.
            Answer::Vault(id) => Ok(Arc::new(KeptVault {
                keeper: self.me(),
                kept_by: self.now.load(Ordering::SeqCst),
                id,
                published: AtomicBool::new(false),
            })),
            _ => bail!(OTHER_ANSWER),
        }
    }

    /// One step that the keeper takes only when `allowed` says so.
    fn step_if_allowed(
        &self,
        what: What,
        bytes: &[u8],
        allowed: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        let reply = |question: &Answer| match question {
            Answer::Allowed => allowed(),
            _ => bail!(OTHER_ANSWER),
        };
        match self.ask_with(Person::Home, what, bytes, &reply)?.0 {
            Answer::Done => Ok(()),
            _ => bail!(OTHER_ANSWER),
        }
    }

    pub(crate) fn change_passphrase(
        &self,
        current: Option<Zeroizing<String>>,
        next: Zeroizing<String>,
        allowed: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        let asked = NewPassphrase {
            current: current.map(|current| current.to_string()),
            next: next.to_string(),
        };
        let bytes = Zeroizing::new(serde_json::to_vec(&asked)?);
        self.step_if_allowed(What::ChangePassphrase, &bytes, allowed)
            .map_err(|error| match error.to_string() == GONE {
                // It ended in the middle, before or after it wrote the new one.
                true => anyhow!(crate::auth::archive_custody::CHANGE_UNSURE),
                false => error,
            })
    }

    pub(crate) fn key_store_state(&self) -> Result<crate::home_key_slot::State> {
        let step = KeyStoreStep::State;
        match self.ask(Person::Home, What::KeyStore { step }, &[])?.0 {
            Answer::KeyStore(state) => Ok(state),
            _ => bail!(OTHER_ANSWER),
        }
    }

    pub(crate) fn check_passphrase(&self, phrase: &str) -> Result<()> {
        let step = KeyStoreStep::Check;
        self.done(Person::Home, What::KeyStore { step }, phrase.as_bytes())
    }

    pub(crate) fn turn_key_store_on(
        &self,
        phrase: &str,
        allowed: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        let step = KeyStoreStep::TurnOn;
        self.step_if_allowed(What::KeyStore { step }, phrase.as_bytes(), allowed)
    }

    /// Whether the store still has an entry that opens nothing any more.
    pub(crate) fn turn_key_store_off(&self) -> Result<bool> {
        let step = KeyStoreStep::TurnOff;
        match self.ask(Person::Home, What::KeyStore { step }, &[])?.0 {
            Answer::LeftBehind(left) => Ok(left),
            _ => bail!(OTHER_ANSWER),
        }
    }

    pub(crate) fn renew_key_store(&self) -> Result<()> {
        let step = KeyStoreStep::Renew;
        self.done(Person::Home, What::KeyStore { step }, &[])
    }

    // -- what the lock covers beside files and the wallet ---------------------

    pub(crate) fn make_halves(&self) -> Result<()> {
        self.done(Person::Home, What::MakeHalves, &[])
    }

    pub(crate) fn renew_halves(&self) -> Result<()> {
        self.done(Person::Home, What::RenewHalves, &[])
    }

    pub(crate) fn seal_ai_key(&self, name: &str, key: &[u8]) -> Result<Vec<u8>> {
        let name = name.to_string();
        let mut sealed = self.content(Person::Home, What::SealAiKey { name }, key)?;
        Ok(std::mem::take(&mut *sealed))
    }

    pub(crate) fn open_ai_key(&self, name: &str, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let name = name.to_string();
        self.content(Person::Home, What::OpenAiKey { name }, sealed)
    }

    /// The key of the one Browser disk with this salt, and its check value.
    pub(crate) fn disk_key(&self, salt: [u8; 32]) -> Result<Zeroizing<Vec<u8>>> {
        self.content(Person::Home, What::DiskKey { salt }, &[])
    }

    pub(crate) fn seal_key_file(&self, of: KeyFile) -> Result<()> {
        self.done(Person::Home, What::SealKeyFile { of }, &[])
    }

    /// What a command in a terminal asks about a signing key, and the answer.
    pub(crate) fn signing_key_for_command(&self, asked: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        self.content(Person::Home, What::SigningKeyForCommand, asked)
    }

    /// Forgets the keys of the open Home. A keeper that has gone has none.
    pub(crate) fn lock(&self) {
        if let Err(error) = self.done(Person::Home, What::Lock, &[]) {
            tracing::warn!(%error, "the key keeper did not confirm the lock");
        }
    }

    pub(crate) fn open_runtime(
        &self,
        coords: &crate::runtime_control::RuntimeCoords,
    ) -> Result<()> {
        let coords = Box::new(coords.clone());
        self.done(Person::Home, What::OpenRuntime { coords }, &[])
    }

    // -- people's files -----------------------------------------------------

    fn files(&self, person: &str, what: What) -> Result<RootDataKey> {
        let (token, _) = self.key(Person::Named(person.to_string()), what)?;
        Ok(RootDataKey::Kept {
            keeper: self.me(),
            token,
        })
    }

    pub(crate) fn files_key(&self, protection: &PrincipalRootProtectionV1) -> Result<RootDataKey> {
        let what = What::FilesKey {
            protection: Box::new(protection.clone()),
            vault: HomeKeyVault::kept_candidate(&self.data_dir),
        };
        self.files(&protection.principal_id, what)
    }

    pub(crate) fn open_file(
        &self,
        key: &str,
        file: FileName,
        moving: bool,
        sealed: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>> {
        let person = Person::Named(file.principal_id.clone());
        let key = key.to_string();
        self.content(person, What::OpenFile { key, file, moving }, sealed)
    }

    pub(crate) fn seal_file(&self, key: &str, file: FileName, plain: &[u8]) -> Result<Vec<u8>> {
        let person = Person::Named(file.principal_id.clone());
        let key = key.to_string();
        let mut sealed = self.content(person, What::SealFile { key, file }, plain)?;
        Ok(std::mem::take(&mut *sealed))
    }

    pub(crate) fn new_agent_key(
        &self,
        owner: &PrincipalRootProtectionV1,
        agent: &PrincipalRootProtectionV1,
    ) -> Result<NewAgentKey> {
        let person = Person::Named(owner.principal_id.clone());
        let what = What::AgentKey {
            owner: Box::new(owner.clone()),
            agent: Box::new(agent.clone()),
        };
        match self.ask(person, what, &[])?.0 {
            Answer::Wrapped {
                nonce,
                wrapped,
                token,
                name: _,
            } => Ok(NewAgentKey {
                key: RootDataKey::Kept {
                    keeper: self.me(),
                    token,
                },
                nonce,
                wrapped,
            }),
            _ => bail!(OTHER_ANSWER),
        }
    }

    pub(crate) fn open_agent_key(
        &self,
        owner: &PrincipalRootProtectionV1,
        agent: &PrincipalRootProtectionV1,
        nonce: &[u8],
        wrapped: &[u8],
    ) -> Result<RootDataKey> {
        let what = What::OpenAgentKey {
            owner: Box::new(owner.clone()),
            agent: Box::new(agent.clone()),
            nonce: nonce.to_vec(),
            wrapped: wrapped.to_vec(),
        };
        self.files(&agent.principal_id, what)
    }

    /// A new signing key, as the text that a protected file holds.
    pub(crate) fn new_seed(&self, of: SeedOf) -> Result<String> {
        Ok(self.key(Person::Home, What::NewSeed { of })?.0)
    }

    // -- Recovery Kits ------------------------------------------------------

    pub(crate) fn take_kit(&self, kit: RecoveryKitV1) -> Result<RecoveryKitV1> {
        let person = Person::Named(kit.principal_id.clone());
        let kit = Box::new(kit);
        self.kit(person, What::TakeKit { kit })
    }

    pub(crate) fn kit_key(&self, kit: &RecoveryKitV1) -> Result<RootDataKey> {
        let boxed = Box::new(kit.clone());
        self.files(&kit.principal_id, What::KitKey { kit: boxed })
    }

    pub(crate) fn new_kit(
        &self,
        principal_id: &str,
        localhost_root: &str,
        created_at: u64,
    ) -> Result<RecoveryKitV1> {
        let person = Person::Named(principal_id.to_string());
        let what = What::NewKit {
            principal_id: principal_id.to_string(),
            localhost_root: localhost_root.to_string(),
            created_at,
        };
        self.kit(person, what)
    }

    pub(crate) fn store_kit(&self, kit: &RecoveryKitV1) -> Result<PrincipalRootRecoveryArchiveV1> {
        let person = Person::Named(kit.principal_id.clone());
        let kit = Box::new(kit.clone());
        match self.ask(person, What::StoreKit { kit }, &[])?.0 {
            Answer::Stored(archive) => Ok(*archive),
            _ => bail!(OTHER_ANSWER),
        }
    }

    pub(crate) fn stored_kit(
        &self,
        principal_id: &str,
        archive: &PrincipalRootRecoveryArchiveV1,
    ) -> Result<RecoveryKitV1> {
        let what = What::StoredKit {
            archive: Box::new(archive.clone()),
            vault: HomeKeyVault::kept_candidate(&self.data_dir),
        };
        self.kit(Person::Named(principal_id.to_string()), what)
    }

    /// The record that this person takes with them: its secrets are in place, or it
    /// is sealed under their password.
    pub(crate) fn hand_over(
        &self,
        person: &str,
        record: &Value,
        password: Option<&str>,
    ) -> Result<WipingJson> {
        let taken = HandedOver {
            record: record.clone(),
            password: password.map(str::to_string),
        };
        self.record(person, What::HandOver, &taken)
    }

    /// The record that a person brought back, with the word for each secret in it.
    pub(crate) fn take_back(&self, person: &str, brought: &BroughtBack) -> Result<Opened> {
        self.record(person, What::TakeBack, brought)
    }

    fn record<T: serde::de::DeserializeOwned>(
        &self,
        person: &str,
        what: What,
        record: &impl serde::Serialize,
    ) -> Result<T> {
        let bytes = Zeroizing::new(serde_json::to_vec(record)?);
        let person = Person::Named(person.to_string());
        let answer = self.content(person, what, &bytes)?;
        Ok(serde_json::from_slice(&answer)?)
    }

    // -- what this person published -----------------------------------------

    pub(crate) fn creator_public_key<const N: usize>(
        &self,
        key: &str,
        person: &str,
        localhost_root: &str,
    ) -> Result<[u8; N]> {
        let what = What::CreatorKey {
            key: key.to_string(),
            localhost_root: localhost_root.to_string(),
        };
        self.public(person, what, &[])
    }

    pub(crate) fn opens_creator_wrap(
        &self,
        key: &str,
        person: &str,
        localhost_root: &str,
        commitment: [u8; 32],
        wrap: &[u8],
    ) -> Result<bool> {
        let what = What::OpensCreatorWrap {
            key: key.to_string(),
            localhost_root: localhost_root.to_string(),
            commitment,
        };
        match self.ask(Person::Named(person.to_string()), what, wrap)?.0 {
            Answer::Opens(opens) => Ok(opens),
            _ => bail!(OTHER_ANSWER),
        }
    }

    pub(crate) fn creator_wrap_mark(
        &self,
        key: &str,
        person: &str,
        localhost_root: &str,
        mint_id: [u8; 32],
        wrap: &[u8],
    ) -> Result<[u8; 32]> {
        let what = What::CreatorWrapMark {
            key: key.to_string(),
            localhost_root: localhost_root.to_string(),
            mint_id,
        };
        self.public(person, what, wrap)
    }

    /// An answer of a fixed length that is no secret.
    fn public<const N: usize>(&self, person: &str, what: What, bytes: &[u8]) -> Result<[u8; N]> {
        self.content(Person::Named(person.to_string()), what, bytes)?
            .as_slice()
            .try_into()
            .map_err(|_| anyhow!(OTHER_ANSWER))
    }

    // -- the Wallet, the pool, the helpers ----------------------------------

    fn wallet(&self, from: WalletFrom) -> Result<(Option<String>, bool)> {
        match self.ask(Person::Home, What::WalletKey { from }, &[])?.0 {
            Answer::Wallet { token, pending } => Ok((token, pending)),
            _ => bail!(OTHER_ANSWER),
        }
    }

    pub(crate) fn existing_wallet_key(&self) -> Result<Option<String>> {
        Ok(self.wallet(WalletFrom::Existing)?.0)
    }

    /// The key for a Wallet that had it when it ended: of a Home without a passphrase,
    /// or of an open one. An error, or none: this Home is closed.
    pub(super) fn wallet_key_now(&self) -> Result<Option<String>> {
        match self.existing_wallet_key()? {
            Some(key) => Ok(Some(key)),
            None => Ok(self.wallet(WalletFrom::Vault { vault: None })?.0),
        }
    }

    pub(crate) fn wallet_took(&self, key: &str) -> Result<()> {
        let key = key.to_string();
        self.done(Person::Home, What::WalletTook { key }, &[])
    }

    /// What signs for the owner's custody pool.
    pub(crate) fn pool_key(&self, create: bool) -> Result<DidSigner> {
        let (token, name) = self.key(Person::Home, What::PoolKey { create })?;
        let holder: Arc<dyn KeyHolder> = self.me();
        DidSigner::kept(name, KeyRef::Kept(token), holder)
    }

    /// What signs the apps this Home offers.
    pub(crate) fn publisher_key(&self) -> Result<DidSigner> {
        let (token, name) = self.key(Person::Home, What::PublisherKey)?;
        let holder: Arc<dyn KeyHolder> = self.me();
        DidSigner::kept(name, KeyRef::Kept(token), holder)
    }

    fn helper(&self, helper: Helper) -> Result<Arc<ProviderBridge>> {
        let lane = self
            .start_helper(helper, None)?
            .context("the helper has no lane")?;
        helpers::bridge(&self.me(), helper, lane)
    }

    /// Starts a helper. The answer is its lane, or nothing when the lane to the
    /// keeper in `known` is still the right one.
    pub(super) fn start_helper(
        &self,
        helper: Helper,
        known: Option<u64>,
    ) -> Result<Option<(u64, UnixStream)>> {
        for _ in 0..3 {
            let asked = self.now.load(Ordering::SeqCst);
            self.done(Person::Home, What::Start { helper }, &[])?;
            let mut running = self.running();
            let number = self.now.load(Ordering::SeqCst);
            // Another keeper took over meanwhile. Its lane leads to no helper yet.
            if number != asked {
                continue;
            }
            if known == Some(number) {
                return Ok(None);
            }
            let lane = running
                .helpers
                .get_mut(helper.place())
                .and_then(Option::take)
                .context("this helper has its lane already")?;
            return Ok(Some((number, lane)));
        }
        bail!(GONE)
    }
}

type Asked = Result<(Answer, Zeroizing<Vec<u8>>)>;

/// One question on one lane. The keeper may ask back in the middle.
fn exchange(
    lane: &mut UnixStream,
    question: &Question,
    bytes: &[u8],
    reply: &dyn Fn(&Answer) -> Result<()>,
) -> std::io::Result<(Answer, Zeroizing<Vec<u8>>)> {
    wire::send(lane, question, bytes)?;
    loop {
        let (answer, content) = wire::receive(lane, None)?
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::UnexpectedEof))?;
        if !matches!(answer, Answer::StillWanted | Answer::Allowed) {
            return Ok((answer, content.into_content()));
        }
        let refusal = reply(&answer).err().map(|error| Refusal::from(&error));
        wire::send(lane, &refusal, &[])?;
    }
}

impl TokenSigner for Keeper {
    fn sign_token(&self, token: &CapabilityToken) -> std::io::Result<[u8; 64]> {
        let signed = || {
            let bytes = token.to_bytes().map_err(anyhow::Error::msg)?;
            let signature = self.content(Person::Home, What::SignPermission, &bytes)?;
            let signature = signature.as_slice().try_into();
            signature.map_err(|_| anyhow!(OTHER_ANSWER))
        };
        signed().map_err(|error| std::io::Error::other(format!("{error:#}")))
    }

    fn public_key(&self) -> std::io::Result<[u8; 32]> {
        let known = self.permission_key(false);
        let known = known.map_err(|error| std::io::Error::other(format!("{error:#}")))?;
        Ok(known.0)
    }
}

impl KeyHolder for Keeper {
    fn did(&self) -> Result<String> {
        Ok(self.name.clone())
    }

    fn sign(&self, who: &Person, key: &KeyRef, what: Signable<'_>) -> Result<[u8; 64]> {
        let (how, bytes) = match what {
            Signable::Domain { domain, payload } => {
                let domain = domain.to_string();
                (How::Domain { domain }, payload)
            }
            Signable::Envelope { domain, payload } => {
                let domain = domain.to_string();
                (How::Envelope { domain }, payload)
            }
            Signable::Statement(bytes) => (How::Statement, bytes),
            Signable::Carrier(bytes) => (How::Carrier, bytes),
            Signable::RelayChallenge(challenge) => (How::RelayChallenge, challenge.as_slice()),
        };
        let key = key.clone();
        let signature = self.content(who.clone(), What::Sign { key, how }, bytes)?;
        signature
            .as_slice()
            .try_into()
            .map_err(|_| anyhow!(OTHER_ANSWER))
    }

    fn seal_keys(
        &self,
        who: &Person,
        key: &KeyRef,
        what: Sealing<'_>,
    ) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let mut shared = Zeroizing::new(Vec::with_capacity(64));
        let how = match what {
            Sealing::Call {
                other,
                once,
                shared: first,
            } => {
                shared.extend_from_slice(first);
                Seals::Call {
                    other: *other,
                    once: *once,
                }
            }
            Sealing::Answered {
                other,
                once,
                shared: first,
                answer,
                both,
            } => {
                shared.extend_from_slice(first);
                shared.extend_from_slice(both);
                Seals::Answered {
                    other: *other,
                    once: *once,
                    answer: *answer,
                }
            }
            Sealing::Called {
                other,
                once,
                answer,
                both,
            } => {
                shared.extend_from_slice(both);
                Seals::Called {
                    other: *other,
                    once: *once,
                    answer: *answer,
                }
            }
            Sealing::Letter { purpose, once } => Seals::Letter {
                purpose: purpose.to_string(),
                once: *once,
            },
        };
        let key = key.clone();
        match self.ask(who.clone(), What::Seal { key, how }, &shared)? {
            (Answer::Done, keys) => Ok(Some(keys)),
            (Answer::NoSeal, _) => Ok(None),
            _ => bail!(OTHER_ANSWER),
        }
    }

    fn open_credentials(&self, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        self.content(Person::Home, What::OpenSignIns, sealed)
    }

    fn seal_credentials(&self, plain: &[u8]) -> Result<Vec<u8>> {
        let mut sealed = self.content(Person::Home, What::SealSignIns, plain)?;
        Ok(std::mem::take(&mut *sealed))
    }

    fn nickname(&self) -> Result<Option<String>> {
        match self.ask(Person::Home, What::Nickname, &[])?.0 {
            Answer::Nickname(nickname) => Ok(nickname),
            _ => bail!(OTHER_ANSWER),
        }
    }

    fn market_subject_key(&self) -> Result<[u8; 32]> {
        self.content(Person::Home, What::MarketSubject, &[])?
            .as_slice()
            .try_into()
            .map_err(|_| anyhow!(OTHER_ANSWER))
    }
}

/// An opened Home whose keys the keeper has. When nobody uses it, the keeper
/// forgets them.
pub(crate) struct KeptVault {
    keeper: Arc<Keeper>,
    /// Which start of it has the keys.
    kept_by: u64,
    id: u64,
    published: AtomicBool,
}

/// The word for the Wallet's key, and whether its old file is still there.
pub(crate) struct WalletAnswer {
    pub(crate) key: String,
    pub(crate) pending: bool,
}

impl KeptVault {
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    pub(crate) fn keeper(&self) -> Arc<Keeper> {
        Arc::clone(&self.keeper)
    }

    pub(crate) fn kept_by(&self) -> u64 {
        self.kept_by
    }

    pub(crate) fn publish(&self) -> Result<()> {
        let what = What::Publish { vault: self.id };
        self.keeper.done(Person::Home, what, &[])?;
        self.published.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub(crate) fn wallet_key(&self) -> Result<WalletAnswer> {
        let vault = Some(self.id);
        let (key, pending) = self.keeper.wallet(WalletFrom::Vault { vault })?;
        let key = key.context(OTHER_ANSWER)?;
        Ok(WalletAnswer { key, pending })
    }
}

impl Drop for KeptVault {
    fn drop(&mut self) {
        if !self.published.load(Ordering::SeqCst) {
            let what = What::Drop { vault: self.id };
            let _ = self.keeper.done(Person::Home, what, &[]);
        }
    }
}
