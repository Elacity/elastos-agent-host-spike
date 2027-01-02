//! The one signed module that connects this Home to other Homes, when its
//! owner chose one instead of the built-in connection.
//!
//! The owner approves a module in Inbox with a passkey and chooses it in
//! System with a passkey. The next start loads it into Home's own process:
//! the bundle passes the same admission as every signed bundle, the signed
//! approval is read again, and the file that is loaded is a private copy of
//! exactly the checked bytes. A module that cannot be used leaves Home running
//! without a connection and with a reason in System. Home does not go back to
//! the built-in connection by itself: the owner does, at any time.
//!
//! A module that ends Home takes its owner's Home away. So a start with one
//! counts until it ends in order or has run for ten minutes, and while two
//! count the module is left out. Its contract: `docs/CONNECTION_MODULE.md`.
use crate::carrier::module_link::{ModuleLink, Packet, PeerKey};
use crate::connection_addresses::{self as addresses, Addresses, Asked, Notes, Question, Refusal};
use crate::runtime::Runtime;
use anyhow::{ensure, Context};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

#[path = "connection_module_file.rs"]
mod file;
#[path = "connection_module_home.rs"]
mod home;
pub(crate) use home::Introduction;

const SCHEMA: &str = "elastos.connection-module.choice/v1";
const MAX_BYTES: u64 = 4 * 1024;
const ENTRY: &str = "elastos_carrier_library_v1";
const VERSION: u32 = 1;
/// The second function, which only a module with a book of Elastos Numbers has.
const NUMBERS_ENTRY: &str = "elastos_carrier_numbers_v1";
const NUMBERS_VERSION: u32 = 1;
const NUMBERS_ANSWER_MAX: usize = 512 * 1024;
const NUMBER_QUESTIONS: usize = 16;
const QUEUE: usize = 1024;
/// How long a module may take to start or to stop.
const PATIENCE: Duration = Duration::from_secs(10);
/// A Home that ran this long with its module is not one the module ends.
const SETTLED: Duration = Duration::from_secs(600);
const UNFINISHED_LIMIT: u8 = 2;
/// The module that a release of ElastOS brings inside its program, and what the
/// saved choice calls it. The signature of the program covers it, so it has no
/// bundle and no approval of its own. The choice needs the passkey as ever.
/// Its notes and a book of numbers are saved under this name, so it stays.
/// It is empty in a program that was built without it.
static OWN_LIBRARY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/direct-line"));
pub(crate) const OWN: &str = "release:direct-line";
pub(crate) const OWN_NAME: &str = "Direct line";
const OWN_FILE: &str = "direct-line";

/// A static program cannot load a library. A Linux release has such a program
/// for every system, and one for systems with a new enough C library, which can
/// (`docs/VERSIONING.md`, Two Linux Runtimes). The installer chooses.
pub(crate) const SUPPORTED: bool = cfg!(any(
    target_os = "macos",
    all(target_os = "linux", not(target_feature = "crt-static"))
));

/// What Home gives a module. It stays valid until the process ends.
#[repr(C)]
struct HostV1 {
    size: u32,
    version: u32,
    context: *mut c_void,
    own_key: *const u8,
    deliver: unsafe extern "C" fn(*mut c_void, *const u8, *const u8, usize),
}

/// What a module gives Home.
#[repr(C)]
#[derive(Clone, Copy)]
struct ModuleV1 {
    size: u32,
    version: u32,
    start: Option<unsafe extern "C" fn(*const HostV1, *mut *mut c_void) -> i32>,
    send: Option<unsafe extern "C" fn(*mut c_void, *const u8, *const u8, usize)>,
    stop: Option<unsafe extern "C" fn(*mut c_void)>,
}

type Entry = unsafe extern "C" fn() -> *const ModuleV1;

type Answered = unsafe extern "C" fn(*mut c_void, *const u8, usize);
type AskNumbers = unsafe extern "C" fn(*mut c_void, *const u8, usize, *mut c_void, Answered) -> i32;

/// What a module with a book of Elastos Numbers gives beside [`ModuleV1`].
#[repr(C)]
#[derive(Clone, Copy)]
struct NumbersV1 {
    size: u32,
    version: u32,
    ask: Option<AskNumbers>,
}

type NumbersEntry = unsafe extern "C" fn() -> *const NumbersV1;

/// A question for the module's book, and who waits for the answer.
type NumberQuestion = (Vec<u8>, tokio::sync::oneshot::Sender<Vec<u8>>);

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Choice {
    schema: String,
    pub bundle_cid: Option<String>,
    /// Starts with this module that have not ended in order yet.
    #[serde(default)]
    pub unfinished_starts: u8,
}

/// The module this process uses, or why it uses none.
#[derive(Default)]
struct InUse {
    /// Replacing this drops the cached book selection for this Home.
    #[cfg(unix)]
    number_book: Arc<()>,
    bundle_cid: Option<String>,
    problem: Option<String>,
    /// What this process started with, whatever became of it.
    started_with: Option<String>,
    /// The problem is that the owner's wallet does not hold the module's pass.
    without_pass: bool,
    retry: bool,
    running: Option<Running>,
    /// The module of a second connection (`connection_lines`).
    beside: Option<Running>,
}

#[derive(Clone)]
pub(crate) struct Running {
    stopping: Arc<AtomicBool>,
    wake: SyncSender<Packet>,
    /// Only a module that has addresses is asked about them.
    questions: Option<SyncSender<Asked>>,
    stopped: Arc<Mutex<Receiver<()>>>,
    /// Present when the module keeps a book of Elastos Numbers.
    numbers: Option<SyncSender<NumberQuestion>>,
}

/// The connection in use, by a name that a new version of its module keeps.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InUseNow {
    BuiltIn,
    Module {
        name: String,
        publisher_did: String,
    },
    /// Home runs without a connection.
    Nothing,
}

#[derive(Serialize)]
pub(crate) struct ApprovedModule {
    bundle_cid: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    /// Empty for the module that comes with ElastOS.
    publisher_did: String,
    /// What Home knows about the pass that the module came with. Left out for
    /// one without a pass.
    #[serde(skip_serializing_if = "Option::is_none")]
    pass: Option<PassNow>,
}

#[derive(Serialize)]
struct PassNow {
    /// `null`: Home does not know.
    held: Option<bool>,
    /// The newest block in which the owner held it.
    block: Option<u64>,
}

fn pass_now(data: &Path, cid: &str) -> Option<PassNow> {
    let pass = crate::provider_install::stored_pass(data, cid).ok()??;
    let seen = crate::connection_pass::kept(data, cid, &pass)
        .ok()
        .flatten();
    Some(PassNow {
        held: seen.as_ref().map(|seen| seen.held),
        block: seen.map(|seen| seen.block),
    })
}

#[derive(Serialize)]
pub(crate) struct View {
    /// Whether the program of this Home can load a module at all.
    pub supported: bool,
    /// Why it cannot, and what the owner can do.
    pub unsupported: Option<&'static str>,
    /// The module in use now; none means the built-in connection, or no
    /// connection when there is a problem.
    pub in_use: Option<String>,
    pub chosen: Option<String>,
    /// The owner changed the choice or asked to retry a failed start.
    pub restart_needed: bool,
    pub problem: Option<String>,
    pub modules: Vec<ApprovedModule>,
    /// A module in use needs addresses that two owners swap.
    pub addresses: bool,
    /// The chosen module is not in use because its addresses cannot be read.
    pub addresses_unread: bool,
    /// Said only while the owner has two connections switched on.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub several: bool,
}

impl InUse {
    fn addresses_unread(&self, chosen: Option<&str>) -> bool {
        chosen.is_some()
            && self.problem.as_deref() == Some(addresses::NOTES_UNREAD)
            && self.started_with.as_deref() == chosen
    }

    /// The module whose addresses the owner sees and changes. Should both
    /// connections have some, it is the first one.
    fn with_addresses(&self) -> Option<&Running> {
        let has = |running: &&Running| running.questions.is_some();
        let each = self.running.iter().chain(&self.beside);
        each.into_iter().find(has)
    }
}

static HOMES: LazyLock<Mutex<BTreeMap<PathBuf, InUse>>> = LazyLock::new(Mutex::default);
static CHOICE: Mutex<()> = Mutex::new(());

fn with_home<T>(data: &Path, act: impl FnOnce(&mut InUse) -> T) -> T {
    let mut homes = HOMES.lock().unwrap_or_else(|e| e.into_inner());
    act(homes
        .entry(crate::auth_state_files::home_key(data))
        .or_default())
}

fn choice_path(data: &Path) -> PathBuf {
    data.join("ElastOS/System/Auth/connection-module.json")
}

pub(crate) fn read_choice(data: &Path) -> anyhow::Result<Choice> {
    let path = choice_path(data);
    match std::fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Choice::default()),
        found => {
            let found = found?;
            ensure!(
                found.is_file() && found.len() <= MAX_BYTES,
                "the saved choice is not a small regular file"
            );
        }
    }
    let choice: Choice = serde_json::from_slice(&std::fs::read(&path)?)?;
    ensure!(choice.schema == SCHEMA, "the saved choice has another form");
    Ok(choice)
}

pub(crate) fn write_choice(
    data: &Path,
    bundle_cid: Option<String>,
    unfinished_starts: u8,
) -> anyhow::Result<()> {
    let path = choice_path(data);
    let parent = path.parent().context("the choice has no folder")?;
    crate::auth_state_files::ensure_regular_auth_parent(data, parent)?;
    let schema = SCHEMA.into();
    crate::auth_state_files::write_secret_json_atomic(
        &path,
        &Choice {
            schema,
            bundle_cid,
            unfinished_starts,
        },
    )
}

/// Whether the owner has anything other than the built-in connection. A
/// choice that cannot be read is not the built-in one. A helper Runtime of a
/// Home, which has a data folder of its own, follows that Home.
pub fn is_chosen(data: &Path) -> bool {
    read_choice(&home_of(data)).map_or(true, |choice| choice.bundle_cid.is_some())
}

fn home_of(data: &Path) -> PathBuf {
    crate::runtime::shared_home_bundle_and_trust_dir(data)
}

/// Module-only tests take the link itself as the result of opening the connection.
#[cfg(test)]
pub(crate) async fn open_chosen(
    runtime: anyhow::Result<&Runtime>,
    data: &Path,
    own: PeerKey,
) -> Arc<ModuleLink> {
    connect_chosen(runtime, data, own, |link| std::future::ready(Ok(link)))
        .await
        .unwrap()
}

/// The module is in use only once Home has opened its connection over the link.
pub async fn connect_chosen<T, F: std::future::Future<Output = anyhow::Result<T>>>(
    runtime: anyhow::Result<&Runtime>,
    data: &Path,
    own: PeerKey,
    connect: impl FnOnce(Arc<ModuleLink>) -> F,
) -> anyhow::Result<T> {
    let key = crate::auth_state_files::home_key;
    if key(&home_of(data)) != key(data) {
        tracing::info!("this helper opens no connection: its Home uses the module the owner chose");
        return connect(ModuleLink::unconnected()).await;
    }
    let choice = read_choice(data);
    let bundle_cid = choice.as_ref().ok().and_then(|c| c.bundle_cid.clone());
    let opened = async {
        let choice = choice.context(say!("server.the_saved_choice_cannot_be_read"))?;
        let cid = choice
            .bundle_cid
            .context(say!("server.no_module_is_chosen"))?;
        ensure!(SUPPORTED, UNSUPPORTED);
        ensure!(
            choice.unfinished_starts < UNFINISHED_LIMIT,
            say!("server.home_ended_unexpectedly_with_this_module"),
            UNFINISHED_LIMIT = UNFINISHED_LIMIT
        );
        let prepared = prepare(runtime, data, &cid).await?;
        write_choice(data, Some(cid), choice.unfinished_starts + 1)
            .context(say!("server.home_cannot_save_that_it_starts_this_module"))?;
        let loaded = tokio::task::spawn_blocking(move || prepared.load(own)).await?;
        if loaded.is_err() {
            settle(data);
        }
        loaded
    }
    .await;
    connect_loaded(data, bundle_cid, opened, connect).await
}

async fn connect_loaded<T, F: std::future::Future<Output = anyhow::Result<T>>>(
    data: &Path,
    bundle_cid: Option<String>,
    opened: anyhow::Result<(Arc<ModuleLink>, Running)>,
    connect: impl FnOnce(Arc<ModuleLink>) -> F,
) -> anyhow::Result<T> {
    let mut without_pass = false;
    let (result, running, problem) = match opened {
        Ok((link, running)) => match connect(link).await {
            Ok(node) => {
                let home = data.to_path_buf();
                tokio::spawn(async move {
                    tokio::time::sleep(SETTLED).await;
                    settle(&home);
                });
                tracing::info!("the connection module the owner chose is in use");
                (Ok(node), Some(running), None)
            }
            Err(error) => {
                let _ = tokio::task::spawn_blocking(move || running.stop()).await;
                settle(data);
                (
                    Err(error),
                    None,
                    Some(say!("server.home_could_not_open_the_connection").into()),
                )
            }
        },
        Err(error) => {
            tracing::warn!("the chosen connection module is not in use: {error:#}");
            without_pass = error.is::<crate::connection_pass::PassRefusal>();
            (
                connect(ModuleLink::unconnected()).await,
                None,
                Some(format!("{error}")),
            )
        }
    };
    with_home(data, |home| {
        *home = InUse {
            #[cfg(unix)]
            number_book: Arc::default(),
            bundle_cid: bundle_cid.clone().filter(|_| running.is_some()),
            started_with: bundle_cid,
            without_pass,
            retry: false,
            problem,
            running,
            beside: home.beside.take(),
        }
    });
    result
}

/// A module that passed every look which needs no code of it to run.
pub(crate) struct Prepared {
    checked: elastos_runtime::provider::CheckedExecutable,
    who: Introduction,
    notes: Notes,
}

impl Prepared {
    pub(crate) fn load(self, own: PeerKey) -> anyhow::Result<(Arc<ModuleLink>, Running)> {
        load(self.checked, own, self.who, Some(self.notes))
    }
}

/// The module that the owner chose, for the first connection or a second one.
pub(crate) async fn prepare(
    runtime: anyhow::Result<&Runtime>,
    data: &Path,
    cid: &str,
) -> anyhow::Result<Prepared> {
    let (checked, who) = if cid == OWN {
        let checked =
            own_library(data).context(say!("server.home_cannot_prepare_the_module_that_comes"))?;
        let who = Introduction {
            data: data.to_path_buf(),
            publisher_did: String::new(),
            module: OWN_FILE.into(),
        };
        (checked, who)
    } else {
        crate::provider_install::approved_carrier_library(runtime?, data, cid)
            .await
            .map_err(not_accepted)?
    };
    let notes = notes_of(data, cid).context(addresses::NOTES_UNREAD)?;
    Ok(Prepared {
        checked,
        who,
        notes,
    })
}

/// Whether the owner may choose this module: it is approved, or this program
/// brings it.
pub(crate) fn may_be_chosen(data: &Path, cid: &str) -> anyhow::Result<bool> {
    let approved = crate::provider_install::carrier_library_grants(data)?;
    let own = cid == OWN && brings_own(data);
    Ok(own || approved.iter().any(|(known, _)| known == cid))
}

/// The module of a second connection, so that its addresses are found too.
/// `None` when it ended.
pub(crate) fn runs_beside(data: &Path, running: Option<Running>) {
    with_home(data, |home| home.beside = running);
}

/// The library that this program brings. A test names one of its own.
fn own_bytes(_data: &Path) -> std::borrow::Cow<'static, [u8]> {
    #[cfg(test)]
    if let Ok(bytes) = std::fs::read(_data.join("direct-line-of-a-test")) {
        return bytes.into();
    }
    OWN_LIBRARY.into()
}

fn brings_own(data: &Path) -> bool {
    SUPPORTED && !own_bytes(data).is_empty()
}

/// The own module as a file, because the system loads a library from one. The
/// file is written anew at each start and pinned to the bytes in this program.
fn own_library(data: &Path) -> anyhow::Result<elastos_runtime::provider::CheckedExecutable> {
    use sha2::{Digest, Sha256};
    let bytes = own_bytes(data);
    ensure!(!bytes.is_empty(), "this program brings no module");
    let path = data
        .join("ElastOS/System/Auth/connection-module")
        .join(OWN_FILE);
    let parent = path.parent().context("the module has no folder")?;
    crate::auth_state_files::ensure_regular_auth_parent(data, parent)?;
    crate::auth_state_files::write_secret_bytes_atomic(&path, &bytes)?;
    let pin = format!("sha256:{}", hex::encode(Sha256::digest(&bytes)));
    let checked = elastos_runtime::provider::CheckedExecutable::pinned(&path, &pin)
        .map_err(anyhow::Error::msg)?
        .with_home_data_dir(data);
    #[cfg(unix)]
    let checked = checked.require_private_copy();
    Ok(checked)
}

fn notes_of(data: &Path, cid: &str) -> anyhow::Result<Notes> {
    let (publisher, name) = owner_of(data, cid)?;
    Notes::of(data, &publisher, &name)
}

/// The owner begins with an empty list of addresses at the next start. Only
/// notes that kept the chosen module out of use are set aside.
pub(crate) fn set_notes_aside(data: &Path) -> anyhow::Result<()> {
    let _guard = CHOICE.lock().unwrap_or_else(|e| e.into_inner());
    let chosen = read_choice(data)?.bundle_cid;
    let kept_out = with_home(data, |home| home.addresses_unread(chosen.as_deref()));
    ensure!(kept_out, ChoiceRefusal::NothingToSetAside);
    let (publisher, name) = owner_of(data, &chosen.context("no module is chosen")?)?;
    Notes::set_aside(data, &publisher, &name)?;
    with_home(data, |home| {
        home.problem = Some(say!("server.the_list_of_addresses_is_empty_now").into());
        home.started_with = None;
    });
    Ok(())
}

/// The publisher and the name of a module, which a newer version of it keeps.
/// Its notes belong to them.
fn owner_of(data: &Path, cid: &str) -> anyhow::Result<(String, String)> {
    if cid == OWN {
        return Ok((String::new(), OWN.into()));
    }
    let known = crate::provider_install::carrier_library_grants(data)?;
    let known = known.into_iter().find(|(known, _)| known == cid);
    let (_, publisher) = known.context("the module is not approved")?;
    let name = crate::provider_install::stored_bundle_name(data, cid);
    Ok((publisher, name.context("the module has no name")?))
}

/// Ask the module in use about its addresses, or change them.
pub(crate) fn ask(data: &Path, question: &Question) -> Result<Addresses, Refusal> {
    let running = with_home(data, |home| home.with_addresses().cloned());
    let running = running.ok_or(Refusal::NotInUse)?;
    let questions = running.questions.as_ref().ok_or(Refusal::NotInUse)?;
    let (tell, answer) = sync_channel(1);
    let question = serde_json::to_string(question).map_err(|_| Refusal::NoAnswer)?;
    questions
        .try_send((question, tell))
        .map_err(|_| Refusal::NoAnswer)?;
    // A full queue has work, and the questions are read after each packet.
    let _ = running.wake.try_send(([0; 32], Vec::new()));
    let answer = answer.recv_timeout(PATIENCE).ok().flatten();
    addresses::understand(&answer.ok_or(Refusal::NoAnswer)?)
}

/// What the owner reads when the checks before a start refuse a module. A pass
/// has words of its own, because the owner can do something about it.
pub(crate) fn not_accepted(error: anyhow::Error) -> anyhow::Error {
    if error.is::<crate::connection_pass::PassRefusal>() {
        return error;
    }
    error.context(say!("server.home_did_not_accept_the_files_or_the_approval"))
}

/// What an owner reads when this program cannot load a module.
pub(crate) const UNSUPPORTED: &str = if cfg!(target_os = "linux") {
    say!("server.the_elastos_program_on_this_computer_cannot_3")
} else {
    say!("server.the_elastos_program_on_this_computer_cannot_4")
};

/// This start did not end Home.
fn settle(data: &Path) {
    let _guard = CHOICE.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(choice) = read_choice(data) {
        if choice.unfinished_starts > 0 {
            if let Err(error) = write_choice(data, choice.bundle_cid, 0) {
                tracing::warn!("cannot save that the connection module ran in order: {error:#}");
            }
        }
    }
}

/// Home stops in order, and so does its module.
pub(crate) async fn finish(data: &Path) {
    let running = with_home(data, |home| {
        #[cfg(unix)]
        {
            home.number_book = Arc::default();
        }
        home.running.take()
    });
    if let Some(running) = running {
        let _ = tokio::task::spawn_blocking(move || running.stop()).await;
    }
    settle(data);
}

impl Running {
    pub(crate) fn stop(&self) {
        self.stopping.store(true, Ordering::Release);
        // A full queue has work, and the flag is read before each packet.
        let _ = self.wake.try_send(([0; 32], Vec::new()));
        let stopped = self.stopped.lock().unwrap_or_else(|e| e.into_inner());
        if stopped.recv_timeout(PATIENCE).is_err() {
            tracing::warn!("the connection module did not stop in time");
        }
    }
}

/// The owner removed these modules or withdrew their publisher. The built-in
/// connection is the choice again, and a running module stops at once.
pub(crate) async fn withdraw(data: &Path, cids: &[String]) {
    {
        let _guard = CHOICE.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(choice) = read_choice(data) {
            if choice.bundle_cid.is_some_and(|cid| cids.contains(&cid)) {
                if let Err(error) = write_choice(data, None, 0) {
                    tracing::warn!("cannot save the built-in connection: {error:#}");
                }
            }
        }
    }
    let why = say!("server.the_module_was_withdrawn_so_home_stopped_it");
    stop_running(data, |cid| cids.iter().any(|gone| gone == cid), why).await;
    crate::connection_lines::withdraw(data, cids).await;
    crate::connection_pass::forget(data, cids);
}

/// The owner's wallet does not hold the pass of this module any more. It stops
/// as the first and as the second connection. The choice stays: when the pass
/// comes back, a restart is enough.
pub(crate) async fn stop_without_pass(data: &Path, cid: &str) {
    let why = say!("server.the_pass_of_this_module_is_not_in_your_wallet");
    crate::connection_lines::stop_without_pass(data, cid, why).await;
    stop_running(data, |running| running == cid, why).await;
    with_home(data, |home| {
        home.without_pass |= home.started_with.as_deref() == Some(cid) && home.running.is_none();
    });
}

/// The pass of a module that Home left out for it is there again. The words
/// about the missing pass go, and a restart uses the module.
pub(crate) fn pass_is_there(data: &Path, cid: &str) {
    with_home(data, |home| {
        if home.without_pass && home.started_with.as_deref() == Some(cid) {
            home.problem = Some(say!("server.the_pass_of_this_module_is_in_your_wallet").into());
            home.started_with = None;
            home.without_pass = false;
        }
    });
}

/// A publisher called a bundle back. The next start refuses it by itself. The
/// choice stays: only the owner decides that Home connects in another way.
pub(crate) async fn stop_if_revoked(data: &Path) {
    crate::connection_lines::stop_if_revoked(data).await;
    let Ok(revoked) = crate::bundle_revocation::load_revocations(data) else {
        return;
    };
    let publishers = crate::provider_install::carrier_library_grants(data).unwrap_or_default();
    let gone = |cid: &str| {
        publishers.iter().any(|(known, publisher)| {
            known == cid
                && crate::bundle_admission::check_bundle_not_revoked(&revoked, known, publisher)
                    .is_err()
        })
    };
    let why = say!("server.the_module_was_withdrawn_so_home_stopped_it");
    stop_running(data, gone, why).await;
}

async fn stop_running(data: &Path, gone: impl Fn(&str) -> bool, why: &str) {
    let running = with_home(data, |home| {
        if !home.bundle_cid.as_deref().is_some_and(gone) {
            return None;
        }
        home.bundle_cid = None;
        #[cfg(unix)]
        {
            home.number_book = Arc::default();
        }
        home.problem = Some(why.into());
        home.running.take()
    });
    if let Some(running) = running {
        let _ = tokio::task::spawn_blocking(move || running.stop()).await;
        settle(data);
    }
}

pub(crate) fn view(data: &Path) -> anyhow::Result<View> {
    let own = brings_own(data).then(|| ApprovedModule {
        bundle_cid: OWN.into(),
        name: OWN_NAME.into(),
        version: None,
        publisher_did: String::new(),
        pass: None,
    });
    let approved = crate::provider_install::carrier_library_grants(data)?
        .into_iter()
        .map(|(bundle_cid, publisher_did)| {
            let manifest = crate::provider_install::stored_bundle_manifest(data, &bundle_cid)
                .unwrap_or_default();
            ApprovedModule {
                name: manifest["name"]
                    .as_str()
                    .unwrap_or(say!("server.unreadable_module"))
                    .into(),
                version: manifest["version"].as_str().map(str::to_owned),
                pass: pass_now(data, &bundle_cid),
                bundle_cid,
                publisher_did,
            }
        });
    let modules = own.into_iter().chain(approved).collect();
    let (chosen, unread) = match read_choice(data) {
        Ok(choice) => (choice.bundle_cid, None),
        Err(_) => (
            None,
            Some(say!("server.the_saved_choice_cannot_be_read").to_string()),
        ),
    };
    let (in_use, restart, problem, addresses, addresses_unread) = with_home(data, |home| {
        (
            home.bundle_cid.clone(),
            home.retry
                || chosen != home.started_with
                || (chosen.is_none() && home.problem.is_some()),
            home.problem.clone(),
            home.with_addresses().is_some(),
            home.addresses_unread(chosen.as_deref()),
        )
    });
    Ok(View {
        supported: SUPPORTED,
        unsupported: (!SUPPORTED).then_some(UNSUPPORTED),
        restart_needed: unread.is_none() && restart,
        in_use,
        chosen,
        addresses_unread,
        problem: problem.or(unread),
        modules,
        addresses,
        several: crate::connection_lines::running(data).is_some(),
    })
}

/// A book depends on both the connection in use and the owner's setting.
#[cfg(unix)]
pub(crate) fn number_book_version(data: &Path) -> std::sync::Weak<()> {
    with_home(data, |home| Arc::downgrade(&home.number_book))
}

#[cfg(unix)]
pub(crate) fn forget_number_book(data: &Path) {
    with_home(data, |home| home.number_book = Arc::default());
}

pub(crate) fn in_use_now(data: &Path) -> InUseNow {
    let (cid, problem) = with_home(data, |home| {
        (home.bundle_cid.clone(), home.problem.is_some())
    });
    let Some(cid) = cid else {
        return match problem {
            true => InUseNow::Nothing,
            false => InUseNow::BuiltIn,
        };
    };
    match owner_of(data, &cid) {
        Ok((publisher_did, name)) => InUseNow::Module {
            name,
            publisher_did,
        },
        Err(_) => InUseNow::Nothing,
    }
}

pub(crate) fn keeps_numbers(data: &Path) -> bool {
    let keeps = |running: &Running| running.numbers.is_some();
    with_home(data, |home| home.running.as_ref().is_some_and(keeps))
}

/// Asks the book of Elastos Numbers that the module in use keeps. `None`: it
/// keeps none, or gave no answer. Who signed the answer is the caller's to check.
pub(crate) async fn ask_numbers(data: &Path, question: Vec<u8>) -> Option<Vec<u8>> {
    let numbers = with_home(data, |home| home.running.as_ref()?.numbers.clone())?;
    let (tell, answer) = tokio::sync::oneshot::channel();
    numbers.try_send((question, tell)).ok()?;
    answer.await.ok()
}

#[derive(Debug)]
pub(crate) enum ChoiceRefusal {
    Unsupported,
    NotApproved,
    Pass(crate::connection_pass::PassRefusal),
    NotConfirmed,
    NothingToSetAside,
}

impl std::fmt::Display for ChoiceRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unsupported => UNSUPPORTED,
            Self::NotApproved => say!("server.approve_this_module_in_inbox_first"),
            Self::Pass(why) => return why.fmt(f),
            Self::NotConfirmed => say!("server.confirm_the_module_with_your_passkey"),
            Self::NothingToSetAside => say!("server.the_addresses_can_be_read_so_nothing"),
        })
    }
}
impl std::error::Error for ChoiceRefusal {}

/// Save the connection of the next start. `None` is the built-in one, which
/// needs no module, no approval and no readable earlier choice.
pub(crate) fn choose(
    data: &Path,
    cid: Option<&str>,
    confirmed: impl FnOnce() -> bool,
) -> anyhow::Result<()> {
    let _guard = CHOICE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(cid) = cid {
        ensure!(SUPPORTED, ChoiceRefusal::Unsupported);
        ensure!(may_be_chosen(data, cid)?, ChoiceRefusal::NotApproved);
        let pass = crate::provider_install::stored_pass(data, cid);
        if let Ok(Some(pass)) = pass {
            // A module with a pass is chosen only while Home keeps a yes.
            crate::connection_pass::admit(data, cid, Some(&pass)).map_err(ChoiceRefusal::Pass)?;
        }
    }
    ensure!(confirmed(), ChoiceRefusal::NotConfirmed);
    write_choice(data, cid.map(str::to_owned), 0)?;
    with_home(data, |home| {
        home.retry = cid.is_some() && cid == home.started_with.as_deref() && home.problem.is_some();
    });
    Ok(())
}

/// Where a module's own threads bring packets for Home.
struct Inbound {
    open: Arc<AtomicBool>,
    packets: tokio::sync::mpsc::Sender<Packet>,
}

unsafe extern "C" fn deliver(context: *mut c_void, peer: *const u8, packet: *const u8, len: usize) {
    if context.is_null() || peer.is_null() || packet.is_null() || len == 0 || len > 65_535 {
        return;
    }
    // SAFETY: `context` is the leaked `Inbound` of `load`, and the contract
    // gives 32 readable bytes at `peer` and `len` at `packet` for this call.
    let (inbound, peer, packet) = unsafe {
        (
            &*context.cast::<Inbound>(),
            *peer.cast::<PeerKey>(),
            std::slice::from_raw_parts(packet, len),
        )
    };
    if inbound.open.load(Ordering::Acquire) {
        // A full queue loses the packet. The sender sends it again.
        let _ = inbound.packets.try_send((peer, packet.to_vec()));
    }
}

unsafe extern "C" fn answered(context: *mut c_void, text: *const u8, len: usize) {
    if context.is_null() || text.is_null() || len == 0 || len > NUMBERS_ANSWER_MAX {
        return;
    }
    // SAFETY: `context` is the answer that `answer_questions` lends for this
    // one call of `ask`, and the contract gives `len` readable bytes at `text`.
    unsafe {
        let answer = &mut *context.cast::<Vec<u8>>();
        answer.clear();
        answer.extend_from_slice(std::slice::from_raw_parts(text, len));
    }
}

/// The handle that `start` of a module gave.
struct Handle(*mut c_void);
// SAFETY: the contract lets Home call `ask` from another thread than `send`,
// and `answer_questions` never calls it once `stop` may have begun.
unsafe impl Send for Handle {}

/// Brings one question after another to the module, until it stops. `ended` is
/// held during a call, so that `stop` never meets one.
fn answer_questions(
    ask: AskNumbers,
    handle: Handle,
    questions: &Receiver<NumberQuestion>,
    ended: &Mutex<bool>,
) {
    while let Ok((question, tell)) = questions.recv() {
        let mut answer = Vec::<u8>::new();
        let ended = ended.lock().unwrap_or_else(|e| e.into_inner());
        if *ended {
            return;
        }
        // SAFETY: the module runs, `question` and `answer` live through the
        // call, and the contract ends every use of them with it.
        let status = unsafe {
            let context = std::ptr::from_mut(&mut answer).cast();
            ask(
                handle.0,
                question.as_ptr(),
                question.len(),
                context,
                answered,
            )
        };
        drop(ended);
        if status == 0 && !answer.is_empty() {
            let _ = tell.send(answer);
        }
    }
}

/// Load the checked file and start the module on a thread of its own. All of
/// Home's calls into the module come from that thread, so a slow module holds
/// up its own packets and nothing else.
pub(crate) fn load(
    checked: elastos_runtime::provider::CheckedExecutable,
    own: PeerKey,
    who: Introduction,
    notes: Option<Notes>,
) -> anyhow::Result<(Arc<ModuleLink>, Running)> {
    let copy = checked
        .verify_at_spawn()
        .map_err(anyhow::Error::msg)
        .context(say!("server.the_file_of_this_module_differs_from_the_one"))?;
    let (outgoing, orders) = sync_channel::<Packet>(QUEUE);
    let incoming = tokio::sync::mpsc::channel(QUEUE);
    let stopping = Arc::new(AtomicBool::new(false));
    let (tell, started) = sync_channel(1);
    let (ended, stopped) = sync_channel(1);
    let inbound = Inbound {
        open: Arc::new(AtomicBool::new(true)),
        packets: incoming.0.clone(),
    };
    let open = inbound.open.clone();
    let stop = stopping.clone();
    let (numbers, numbers_asked) = sync_channel::<NumberQuestion>(NUMBER_QUESTIONS);
    let (questions, asked) = sync_channel::<Asked>(8);
    std::thread::Builder::new()
        .name("connection-module".into())
        .spawn(move || {
            let (module, handle) = match start(copy, own, inbound, &who, notes) {
                Ok(started) => started,
                Err(error) => {
                    let _ = tell.send(Err(error));
                    return;
                }
            };
            let ended_for_numbers = Arc::new(Mutex::new(false));
            let keeps_numbers = module.ask.is_some_and(|ask| {
                let (handle, ended) = (Handle(handle), ended_for_numbers.clone());
                let run = move || answer_questions(ask, handle, &numbers_asked, &ended);
                let thread = std::thread::Builder::new().name("connection-numbers".into());
                thread.spawn(run).is_ok()
            });
            // Nobody waits any more: this start went on without the module.
            let has_addresses = module.lines.is_some();
            let mut wanted = tell.send(Ok((keeps_numbers, has_addresses))).is_ok();
            while wanted && !stop.load(Ordering::Acquire) {
                match orders.recv() {
                    Ok((_, packet)) if packet.is_empty() => {}
                    // SAFETY: `start` checked the module and gave this handle;
                    // both buffers live through the call.
                    Ok((peer, packet)) => unsafe {
                        (module.send)(handle, peer.as_ptr(), packet.as_ptr(), packet.len())
                    },
                    Err(_) => wanted = false,
                }
                while let (Some(lines), Ok((question, answer))) = (module.lines, asked.try_recv()) {
                    // SAFETY: `start` opened the addresses of this handle.
                    let _ = answer.try_send(unsafe { lines.ask(handle, &question) });
                }
            }
            open.store(false, Ordering::Release);
            *ended_for_numbers.lock().unwrap_or_else(|e| e.into_inner()) = true;
            // SAFETY: the last call with this handle.
            unsafe { (module.stop)(handle) };
            let _ = ended.send(());
        })?;
    let (keeps_numbers, has_addresses) = match started.recv_timeout(PATIENCE) {
        Ok(result) => result?,
        Err(_) => anyhow::bail!(say!("server.the_module_did_not_start_in_time_or_ended")),
    };
    let running = Running {
        stopping,
        wake: outgoing.clone(),
        questions: has_addresses.then_some(questions),
        stopped: Arc::new(Mutex::new(stopped)),
        numbers: keeps_numbers.then_some(numbers),
    };
    Ok((ModuleLink::new(outgoing, incoming), running))
}

struct Calls {
    send: unsafe extern "C" fn(*mut c_void, *const u8, *const u8, usize),
    stop: unsafe extern "C" fn(*mut c_void),
    ask: Option<AskNumbers>,
    /// Present once the module has opened its addresses.
    lines: Option<addresses::Table>,
}

/// The module's `ask`, when it has one in the form that this Home knows.
fn numbers_of(library: &dlopen2::raw::Library) -> Option<AskNumbers> {
    // SAFETY: the contract fixes the type of this symbol.
    let entry: NumbersEntry = unsafe { library.symbol(NUMBERS_ENTRY) }.ok()?;
    // SAFETY: as above; the table is only read when it says it is this one.
    unsafe {
        let table = entry();
        let size = std::mem::size_of::<NumbersV1>() as u32;
        let known = !table.is_null()
            && table.is_aligned()
            && table.cast::<[u32; 2]>().read() == [size, NUMBERS_VERSION];
        known.then(|| table.read().ask).flatten()
    }
}

fn start(
    copy: elastos_runtime::provider::PreparedExecutable,
    own: PeerKey,
    inbound: Inbound,
    who: &Introduction,
    notes: Option<Notes>,
) -> anyhow::Result<(Calls, *mut c_void)> {
    const NOT_HERE: &str = say!("server.this_module_was_not_made_for_this_computer");
    const NOT_THIS: &str = say!("server.this_module_does_not_follow_the_form_that");
    file::before_loading(copy.exec_path(), NOT_HERE)?;
    let library = dlopen2::raw::Library::open(copy.exec_path()).context(NOT_HERE)?;
    // Threads of the module can outlive its stop, so nothing it may touch is
    // ever taken away: the library stays loaded, the copy stays locked.
    let library = Box::leak(Box::new(library));
    std::mem::forget(copy);
    // SAFETY: the contract fixes the type of this symbol.
    let entry: Entry = unsafe { library.symbol(ENTRY) }.context(NOT_THIS)?;
    // SAFETY: as above; the table is only read when it says it is this one.
    let module = unsafe {
        let table = entry();
        ensure!(!table.is_null() && table.is_aligned(), NOT_THIS);
        let head = table.cast::<[u32; 2]>().read();
        let size = std::mem::size_of::<ModuleV1>() as u32;
        ensure!(head == [size, VERSION], NOT_THIS);
        table.read()
    };
    let (Some(start), Some(send), Some(stop)) = (module.start, module.send, module.stop) else {
        anyhow::bail!(NOT_THIS);
    };
    home::introduce(library, &own, who, NOT_THIS)?;
    // SAFETY: the contract fixes the type of this symbol too, which a module need not have.
    let lines = unsafe { library.symbol::<addresses::Entry>(addresses::ENTRY) }.ok();
    let lines = match lines {
        // SAFETY: what the module's own function returned.
        Some(entry) => Some(unsafe { addresses::Table::read(entry()) }.context(NOT_THIS)?),
        None => None,
    };
    let running = inbound.open.clone();
    let host = Box::leak(Box::new(HostV1 {
        size: std::mem::size_of::<HostV1>() as u32,
        version: VERSION,
        context: std::ptr::from_ref(Box::leak(Box::new(inbound)))
            .cast_mut()
            .cast(),
        own_key: Box::leak(Box::new(own)).as_ptr(),
        deliver,
    }));
    let mut handle = std::ptr::null_mut();
    // SAFETY: `host` and all it points to are leaked, so they stay valid.
    let status = unsafe { start(host, &mut handle) };
    ensure!(
        status == 0,
        say!("server.the_module_could_not_start_and_gave_the"),
        status = status
    );
    let lines = lines.filter(|_| notes.is_some());
    if let (Some(lines), Some(notes)) = (lines, notes) {
        // SAFETY: the handle of this module, on the thread that makes Home's calls.
        if let Err(why) = unsafe { lines.open(handle, notes, running.clone()) } {
            running.store(false, Ordering::Release);
            // SAFETY: the last call with this handle.
            unsafe { stop(handle) };
            return Err(why);
        }
    }
    let calls = Calls {
        send,
        stop,
        ask: numbers_of(library),
        lines,
    };
    Ok((calls, handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unread_addresses_follow_the_saved_choice() {
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path();
        write_choice(data, Some(OWN.into()), 0).unwrap();
        with_home(data, |home| {
            home.started_with = Some(OWN.into());
            home.problem = Some(addresses::NOTES_UNREAD.into());
        });
        assert!(view(data).unwrap().addresses_unread);
        for next in [Some("another-module".into()), None] {
            write_choice(data, next, 0).unwrap();
            let shown = view(data).unwrap();
            assert!(shown.restart_needed);
            assert!(!shown.addresses_unread);
            assert_eq!(shown.problem.as_deref(), Some(addresses::NOTES_UNREAD));
            assert!(set_notes_aside(data).unwrap_err().is::<ChoiceRefusal>());
        }
    }

    fn test_running() -> Running {
        let (done, stopped) = sync_channel(1);
        done.send(()).unwrap();
        Running {
            stopping: Arc::new(AtomicBool::new(false)),
            wake: sync_channel(1).0,
            questions: None,
            stopped: Arc::new(Mutex::new(stopped)),
            numbers: None,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn starting_and_stopping_a_module_invalidate_the_number_book() {
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path();
        let built_in = number_book_version(data);
        let loaded = Ok((ModuleLink::unconnected(), test_running()));
        connect_loaded(data, Some(OWN.into()), loaded, |_| async { Ok(()) })
            .await
            .unwrap();
        assert!(built_in.upgrade().is_none());

        let active = number_book_version(data);
        stop_running(data, |cid| cid != OWN, "another module").await;
        assert!(active.upgrade().is_some());
        stop_running(data, |cid| cid == OWN, "withdrawn").await;
        assert!(active.upgrade().is_none());
    }

    #[tokio::test]
    async fn a_connection_that_fails_to_open_stops_the_module_and_can_be_retried() {
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path();
        std::fs::write(data.join("direct-line-of-a-test"), b"module").unwrap();
        write_choice(data, Some(OWN.into()), 1).unwrap();
        let running = test_running();
        let stopping = running.stopping.clone();
        let loaded = Ok((ModuleLink::unconnected(), running));
        let result: anyhow::Result<()> =
            connect_loaded(data, Some(OWN.into()), loaded, |_| async {
                assert!(view(data).unwrap().in_use.is_none());
                anyhow::bail!("could not open")
            })
            .await;
        assert!(result.is_err());
        assert!(stopping.load(Ordering::Acquire));
        let failed = view(data).unwrap();
        assert_eq!(failed.chosen.as_deref(), Some(OWN));
        assert_eq!(in_use_now(data), InUseNow::Nothing);
        assert!(failed.in_use.is_none() && failed.problem.is_some() && !failed.restart_needed);
        assert_eq!(read_choice(data).unwrap().unfinished_starts, 0);
        if SUPPORTED {
            choose(data, Some(OWN), || true).unwrap();
            let retry = view(data).unwrap();
            assert!(retry.restart_needed && retry.in_use.is_none());
            assert_eq!(retry.problem, failed.problem);
        }
    }

    unsafe extern "C" fn repeats(
        handle: *mut c_void,
        question: *const u8,
        length: usize,
        context: *mut c_void,
        answer: Answered,
    ) -> i32 {
        // SAFETY: the test lends its lock as the handle, and the question.
        unsafe {
            let ended = &*handle.cast::<Mutex<bool>>();
            assert!(ended.try_lock().is_err(), "a module can stop during `ask`");
            match std::slice::from_raw_parts(question, length) {
                b"no answer" => return 0,
                b"failed" => {
                    answer(context, question, length);
                    return 1;
                }
                b"too long" => answer(context, question, NUMBERS_ANSWER_MAX + 1),
                _ => answer(context, question, length),
            }
        }
        0
    }

    /// Falsifiers: let go of `ended` before the call in `answer_questions`; ask
    /// although the module has ended; take an answer of any length.
    #[test]
    fn a_module_answers_until_it_stops_and_never_while_it_stops() {
        let ended = Mutex::new(false);
        let ask = |text: &[u8]| {
            let (questions, asked) = sync_channel::<NumberQuestion>(1);
            let (tell, mut answer) = tokio::sync::oneshot::channel();
            questions.send((text.to_vec(), tell)).unwrap();
            drop(questions);
            let handle = Handle(std::ptr::from_ref(&ended).cast_mut().cast());
            answer_questions(repeats, handle, &asked, &ended);
            answer.try_recv().ok()
        };
        assert_eq!(ask(b"who").as_deref(), Some(&b"who"[..]));
        for silent in [&b"no answer"[..], b"failed", b"too long"] {
            assert_eq!(ask(silent), None);
        }
        *ended.lock().unwrap() = true;
        assert_eq!(ask(b"who"), None);
    }
}
