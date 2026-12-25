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

const SCHEMA: &str = "elastos.connection-module.choice/v1";
const MAX_BYTES: u64 = 4 * 1024;
const ENTRY: &str = "elastos_carrier_library_v1";
const VERSION: u32 = 1;
const QUEUE: usize = 1024;
/// How long a module may take to start or to stop.
const PATIENCE: Duration = Duration::from_secs(10);
/// A Home that ran this long with its module is not one the module ends.
const SETTLED: Duration = Duration::from_secs(600);
const UNFINISHED_LIMIT: u8 = 2;

/// The released Linux program is one static file, and such a program cannot
/// load a library.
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
    bundle_cid: Option<String>,
    problem: Option<String>,
    /// What this process started with, whatever became of it.
    started_with: Option<String>,
    running: Option<Running>,
}

#[derive(Clone)]
pub(crate) struct Running {
    stopping: Arc<AtomicBool>,
    wake: SyncSender<Packet>,
    stopped: Arc<Mutex<Receiver<()>>>,
}

#[derive(Serialize)]
pub(crate) struct ApprovedModule {
    bundle_cid: String,
    name: String,
    publisher_did: String,
}

#[derive(Serialize)]
pub(crate) struct View {
    /// Whether the program of this Home can load a module at all.
    pub supported: bool,
    /// The module in use now; none means the built-in connection, or no
    /// connection when there is a problem.
    pub in_use: Option<String>,
    pub chosen: Option<String>,
    /// The choice is not what this process started with.
    pub restart_needed: bool,
    pub problem: Option<String>,
    pub modules: Vec<ApprovedModule>,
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

/// The link for this start. Call it only when a module [is chosen](is_chosen).
pub async fn open_chosen(
    runtime: anyhow::Result<&Runtime>,
    data: &Path,
    own: PeerKey,
) -> Arc<ModuleLink> {
    let key = crate::auth_state_files::home_key;
    if key(&home_of(data)) != key(data) {
        tracing::info!("this helper opens no connection: its Home uses the module the owner chose");
        return ModuleLink::unconnected();
    }
    let choice = read_choice(data);
    let bundle_cid = choice.as_ref().ok().and_then(|c| c.bundle_cid.clone());
    let opened = async {
        let choice = choice.context("The saved choice cannot be read.")?;
        let cid = choice.bundle_cid.context("No module is chosen.")?;
        ensure!(SUPPORTED, UNSUPPORTED);
        ensure!(
            choice.unfinished_starts < UNFINISHED_LIMIT,
            "Home ended unexpectedly with this module {UNFINISHED_LIMIT} times in a row, so this start left it out."
        );
        let runtime = runtime?;
        let checked = crate::provider_install::approved_carrier_library(runtime, data, &cid)
            .await
            .context("Home did not accept the files or the approval of this module.")?;
        write_choice(data, Some(cid), choice.unfinished_starts + 1)
            .context("Home cannot save that it starts this module.")?;
        let loaded = tokio::task::spawn_blocking(move || load(checked, own)).await?;
        if loaded.is_err() {
            settle(data);
        }
        loaded
    }
    .await;
    let (link, running, problem) = match opened {
        Ok((link, running)) => {
            let home = data.to_path_buf();
            tokio::spawn(async move {
                tokio::time::sleep(SETTLED).await;
                settle(&home);
            });
            tracing::info!("the connection module the owner chose is in use");
            (link, Some(running), None)
        }
        Err(error) => {
            tracing::warn!("the chosen connection module is not in use: {error:#}");
            (ModuleLink::unconnected(), None, Some(format!("{error}")))
        }
    };
    with_home(data, |home| {
        *home = InUse {
            bundle_cid: bundle_cid.clone().filter(|_| running.is_some()),
            started_with: bundle_cid,
            problem,
            running,
        }
    });
    link
}

const UNSUPPORTED: &str =
    "The ElastOS program on this computer cannot load connection modules. Use the built-in connection.";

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
    if let Some(running) = with_home(data, |home| home.running.take()) {
        let _ = tokio::task::spawn_blocking(move || running.stop()).await;
    }
    settle(data);
}

impl Running {
    fn stop(&self) {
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
    stop_running(data, |cid| cids.iter().any(|gone| gone == cid)).await;
}

/// A publisher called a bundle back. The next start refuses it by itself. The
/// choice stays: only the owner decides that Home connects in another way.
pub(crate) async fn stop_if_revoked(data: &Path) {
    let Ok(revoked) = crate::bundle_revocation::load_revocations(data) else {
        return;
    };
    let publishers = crate::provider_install::carrier_library_grants(data).unwrap_or_default();
    stop_running(data, |cid| {
        publishers.iter().any(|(known, publisher)| {
            known == cid
                && crate::bundle_admission::check_bundle_not_revoked(&revoked, known, publisher)
                    .is_err()
        })
    })
    .await;
}

async fn stop_running(data: &Path, gone: impl Fn(&str) -> bool) {
    let running = with_home(data, |home| {
        if !home.bundle_cid.as_deref().is_some_and(gone) {
            return None;
        }
        home.bundle_cid = None;
        home.problem = Some("The module was withdrawn, so Home stopped it.".into());
        home.running.take()
    });
    if let Some(running) = running {
        let _ = tokio::task::spawn_blocking(move || running.stop()).await;
        settle(data);
    }
}

pub(crate) fn view(data: &Path) -> anyhow::Result<View> {
    let modules = crate::provider_install::carrier_library_grants(data)?
        .into_iter()
        .map(|(bundle_cid, publisher_did)| ApprovedModule {
            name: crate::provider_install::stored_bundle_name(data, &bundle_cid)
                .unwrap_or_else(|| "Unreadable module".into()),
            bundle_cid,
            publisher_did,
        })
        .collect();
    let (chosen, unread) = match read_choice(data) {
        Ok(choice) => (choice.bundle_cid, None),
        Err(_) => (None, Some("The saved choice cannot be read.".to_string())),
    };
    let (in_use, started_with, problem) = with_home(data, |home| {
        let in_use = home.bundle_cid.clone();
        (in_use, home.started_with.clone(), home.problem.clone())
    });
    Ok(View {
        supported: SUPPORTED,
        restart_needed: unread.is_none()
            && (chosen != started_with || (chosen.is_none() && problem.is_some())),
        in_use,
        chosen,
        problem: problem.or(unread),
        modules,
    })
}

#[derive(Debug)]
pub(crate) enum ChoiceRefusal {
    Unsupported,
    NotApproved,
    NotConfirmed,
}

impl std::fmt::Display for ChoiceRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unsupported => UNSUPPORTED,
            Self::NotApproved => "Approve this module in Inbox first.",
            Self::NotConfirmed => "Confirm the module with your passkey.",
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
        let approved = crate::provider_install::carrier_library_grants(data)?;
        ensure!(
            approved.iter().any(|(known, _)| known == cid),
            ChoiceRefusal::NotApproved
        );
    }
    ensure!(confirmed(), ChoiceRefusal::NotConfirmed);
    write_choice(data, cid.map(str::to_owned), 0)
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

/// Load the checked file and start the module on a thread of its own. All of
/// Home's calls into the module come from that thread, so a slow module holds
/// up its own packets and nothing else.
pub(crate) fn load(
    checked: elastos_runtime::provider::CheckedExecutable,
    own: PeerKey,
) -> anyhow::Result<(Arc<ModuleLink>, Running)> {
    let copy = checked
        .verify_at_spawn()
        .map_err(anyhow::Error::msg)
        .context("The file of this module differs from the one that was approved.")?;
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
    std::thread::Builder::new()
        .name("connection-module".into())
        .spawn(move || {
            let (module, handle) = match start(copy, own, inbound) {
                Ok(started) => started,
                Err(error) => {
                    let _ = tell.send(Err(error));
                    return;
                }
            };
            // Nobody waits any more: this start went on without the module.
            let mut wanted = tell.send(Ok(())).is_ok();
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
            }
            open.store(false, Ordering::Release);
            // SAFETY: the last call with this handle.
            unsafe { (module.stop)(handle) };
            let _ = ended.send(());
        })?;
    match started.recv_timeout(PATIENCE) {
        Ok(result) => result?,
        Err(_) => anyhow::bail!("The module did not start in time, or ended while it started."),
    }
    let running = Running {
        stopping,
        wake: outgoing.clone(),
        stopped: Arc::new(Mutex::new(stopped)),
    };
    Ok((ModuleLink::new(outgoing, incoming), running))
}

struct Calls {
    send: unsafe extern "C" fn(*mut c_void, *const u8, *const u8, usize),
    stop: unsafe extern "C" fn(*mut c_void),
}

fn start(
    copy: elastos_runtime::provider::PreparedExecutable,
    own: PeerKey,
    inbound: Inbound,
) -> anyhow::Result<(Calls, *mut c_void)> {
    const NOT_HERE: &str = "This module was not made for this computer.";
    const NOT_THIS: &str = "This module does not follow the form that Home understands.";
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
        "The module could not start and gave the number {status}."
    );
    Ok((Calls { send, stop }, handle))
}
