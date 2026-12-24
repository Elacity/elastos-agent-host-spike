//! A Mac engine's compiled graphics code: one kept result, one fresh copy for each start.
//!
//! Every start gets its own folder and may write only there, so nothing passes from one
//! start to the next. The kept result is made by the boxed engine itself, without a
//! model, a socket or a prompt, after an engine was released: nobody waits for it.
//! Whatever goes wrong here costs time, never an answer.
use super::{
    checked_executable::{create_ipc_liveness_lock, empty_folder},
    engine_owner,
    engine_plan::{Graphics, Netns},
    local_model_broker,
};
use elastos_common::{
    local_engine::{
        graphics::{key, Kept},
        EngineHost, MemoryPressure, Offer,
    },
    ProviderAuthority,
};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

/// The next start of Home removes a folder with this name that a crash left.
pub(super) const PREFIX: &str = "elastos-engine-";
const MAKING_LIMIT: Duration = Duration::from_secs(120);
const ENDING_LIMIT: Duration = Duration::from_secs(30);

/// Tests let a making that was ended live on for a moment.
#[cfg(test)]
pub(super) static LINGER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(test)]
async fn linger() {
    tokio::time::sleep(Duration::from_millis(LINGER.load(Ordering::Relaxed))).await;
}
#[cfg(not(test))]
async fn linger() {}

/// One start's folder in the owner's cache folder. It goes away with the engine.
pub(super) struct Folder {
    dir: tempfile::TempDir,
    _lock: fs::File,
}

impl Folder {
    fn new(cache: &Path) -> Result<Self, String> {
        let dir = tempfile::Builder::new()
            .prefix(PREFIX)
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(cache)
            .map_err(|error| error.to_string())?;
        let folder = Self {
            _lock: create_ipc_liveness_lock(dir.path())?,
            dir,
        };
        fs::DirBuilder::new()
            .mode(0o700)
            .create(folder.code())
            .map_err(|error| error.to_string())?;
        Ok(folder)
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn for_test(cache: &Path) -> Result<Self, String> {
        Self::new(cache)
    }

    fn code(&self) -> PathBuf {
        self.dir.path().join(Graphics::FOLDER)
    }

    pub(super) fn plan(&self, making: bool) -> Graphics {
        let dir = self.dir.path().to_path_buf();
        Graphics { dir, making }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        empty_folder(&self.code());
    }
}

/// Forget a kept result that an engine ended or hung on. It is made again another time.
pub(super) fn forget(offer: &Offer, host: EngineHost) {
    if let Some(mac) = (host.graphics)() {
        Kept::forget(&offer.base, &key(offer, &mac));
    }
}

/// A fresh copy of the kept result for one start. `None` starts the engine without one.
pub(super) fn for_start(offer: &Offer, host: EngineHost) -> Option<Folder> {
    let mac = (host.graphics)()?;
    let kept = Kept::load(&offer.base, &key(offer, &mac))?;
    let copied = Folder::new(&mac.cache).and_then(|folder| {
        let placed = kept.place(&folder.code());
        placed.map(|()| folder).map_err(|error| error.to_string())
    });
    copied
        .inspect_err(|reason| tracing::warn!(reason, "the engine starts without its graphics code"))
        .ok()
}

/// The one start that makes the kept result. Dropping this ends it.
pub(super) struct Making {
    pub(super) offer: Arc<Offer>,
    cancelled: Arc<AtomicBool>,
    /// The task holds the other side until the engine and its folder are gone.
    ended: tokio::sync::watch::Receiver<()>,
}

impl Making {
    /// `failures` counts the tries that failed. One that a prompt ended is no failure.
    pub(super) fn start(
        offer: Arc<Offer>,
        authority: ProviderAuthority,
        host: EngineHost,
        failures: Arc<AtomicUsize>,
    ) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        let (running, ended) = tokio::sync::watch::channel(());
        let (stop, made_for) = (cancelled.clone(), offer.clone());
        tokio::spawn(async move {
            let _running = running;
            let made = make(offer, authority, host, &stop).await;
            if let Err(reason) = made {
                if stop.load(Ordering::Acquire) {
                    return;
                }
                failures.fetch_add(1, Ordering::AcqRel);
                tracing::warn!(reason, "the engine's graphics code was not kept");
            }
        });
        Self {
            offer: made_for,
            cancelled,
            ended,
        }
    }

    /// A making whose task never ends, as when the system cannot end its engine.
    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn stuck(offer: Arc<Offer>) -> (Self, tokio::sync::watch::Sender<()>) {
        let (running, ended) = tokio::sync::watch::channel(());
        let cancelled = Arc::default();
        let making = Self {
            offer,
            cancelled,
            ended,
        };
        (making, running)
    }

    /// Tell it to end. `stop` waits until it has.
    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    pub(super) fn has_ended(&self) -> bool {
        self.ended.has_changed().is_err()
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn asked_to_end(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    /// End it and wait until its process and its folder are gone. An error says that they
    /// are not: Home must neither wait for ever nor call an engine gone that is not.
    pub(super) async fn stop(&self) -> Result<(), String> {
        self.cancel();
        let mut ended = self.ended.clone();
        // Nothing is ever sent. The wait is over when the task lets go of its side.
        let waited = tokio::time::timeout(ENDING_LIMIT, ended.changed()).await;
        waited.map(|_| ()).map_err(|_| {
            "engine refused: the start that makes its graphics code has not ended".into()
        })
    }
}

impl Drop for Making {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Wait for the real end of a process. It loses its birth as soon as it begins to end and
/// holds its memory for a while longer; a signal still finds it then. Another birth means
/// that its number has a new owner.
pub(super) async fn until_gone((pid, birth): (u32, u64)) {
    let there = || match local_model_broker::process_birth(pid) {
        Some(seen) => seen == birth,
        // SAFETY: signal 0 only asks whether the process is there.
        None => unsafe { libc::kill(pid as i32, 0) == 0 },
    };
    while there() {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

async fn make(
    offer: Arc<Offer>,
    authority: ProviderAuthority,
    host: EngineHost,
    cancelled: &Arc<AtomicBool>,
) -> Result<(), String> {
    let Some(mac) = (host.graphics)() else {
        return Ok(());
    };
    let key = key(&offer, &mac);
    if Kept::load(&offer.base, &key).is_some()
        || !(host.memory)().is_ok_and(|memory| memory.pressure != MemoryPressure::Critical)
    {
        return Ok(());
    }
    let (engine, stop) = (offer.clone(), cancelled.clone());
    let started = tokio::task::spawn_blocking(move || {
        let folder = Folder::new(&mac.cache)?;
        let staged = engine_owner::staged_libraries(&engine, &stop)?;
        let sockets = engine_owner::engine_bind_dir()?;
        let making = Some(folder.plan(true));
        let inputs = engine_owner::engine_inputs(&engine, &sockets.2, Netns::default(), making);
        let receipt = engine.receipt.held()?;
        let args = vec![c"--list-devices".into()];
        if stop.load(Ordering::Acquire) {
            return Err("the making was ended".into());
        }
        let child =
            engine_owner::start_engine(&engine, &authority, &inputs, &staged, &receipt, args)?;
        Ok::<_, elastos_common::local_engine::StartRefusal>((folder, sockets, child))
    });
    let (folder, _sockets, mut child) = started
        .await
        .map_err(|_| "the start worker failed")?
        .map_err(|refusal| refusal.to_string())?;
    let limit = tokio::time::Instant::now() + MAKING_LIMIT;
    let mut asked = None;
    let status = loop {
        tokio::select! {
            status = child.process.status_mut() => break status.ok(),
            _ = tokio::time::sleep(Duration::from_millis(25)) => {}
        }
        let now = tokio::time::Instant::now();
        match asked {
            None if cancelled.load(Ordering::Acquire) || now >= limit => {
                linger().await;
                child.request_stop();
                asked = Some(tokio::time::Instant::now() + Duration::from_secs(2));
            }
            // The watcher hangs. Once it is ended, its guard ends the engine.
            Some(patience) if now >= patience => child.process.signal_kill(),
            _ => {}
        }
    };
    if status.is_some() {
        child.process.mark_reaped();
    }
    // Its watcher can be gone before it. Nobody may go on while it still ends.
    until_gone(child.payload_generation).await;
    match status {
        _ if asked.is_some() && cancelled.load(Ordering::Acquire) => return Ok(()),
        _ if asked.is_some() => return Err("the engine did not end in time".into()),
        Some(0) => {}
        _ => return Err(format!("the engine ended with status {status:?}")),
    }
    tokio::task::spawn_blocking(move || {
        Kept::collect(&folder.code()).and_then(|kept| kept.store(&offer.base, &key))
    })
    .await
    .map_err(|_| "the keeping worker failed")?
    .map_err(|error| error.to_string())
}
