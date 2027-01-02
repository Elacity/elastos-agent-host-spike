//! Runtime owns each engine generation from admission through the single reap.
use super::{
    bridge::ProviderConfig, checked_executable::digest_of, child, engine_graphics, engine_plan,
    helper_plan::pipe, local_model_broker, os_entry, rights, rights_table::RuntimeProviderId,
    CheckedExecutable,
};
use elastos_common::{
    local_engine::{admit_file, engine_args, EngineHost, LocalLlamaFault, Offer, StartRefusal},
    ProviderAuthority,
};
use std::ffi::CString;
use std::{
    collections::BTreeMap,
    fs,
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::fs::{MetadataExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::{atomic::AtomicUsize, Arc},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    sync::{mpsc, oneshot, RwLock},
    time::Instant,
};

type Generation = (u32, u64);
type EnsureReply = oneshot::Sender<Result<(PathBuf, Generation), StartRefusal>>;
type Launch = (
    Arc<Offer>,
    tokio::task::JoinHandle<Result<Running, StartRefusal>>,
    Arc<std::sync::atomic::AtomicBool>,
);

#[derive(Clone)]
pub(super) struct EngineOwner {
    slots: Arc<RwLock<BTreeMap<String, Arc<Offer>>>>,
    requests: mpsc::Sender<Request>,
    active: Arc<std::sync::atomic::AtomicUsize>,
}
enum Request {
    Ensure(Arc<Offer>, EnsureReply),
    Release(Option<String>, oneshot::Sender<Result<(), String>>),
    Reconcile(Vec<(String, String)>, oneshot::Sender<Result<(), String>>),
    MayRest(String, oneshot::Sender<bool>),
    ProviderExited,
    Isolation(oneshot::Sender<Option<engine_plan::NetworkIsolation>>),
}
struct Running {
    offer: Arc<Offer>,
    child: child::Child,
    graphics: Option<engine_graphics::Folder>,
    _bind: tempfile::TempDir,
    _bind_lock: fs::File,
    socket: PathBuf,
    ready: bool,
    closing: bool,
    retry_unhealthy: bool,
    timed_out: bool,
    reaped: bool,
    reaper_lost: bool,
    retry_at: Option<Instant>,
    retry_delay: Duration,
    deadline: Instant,
    /// Set while a begun stop may still wait for the reap.
    stop_deadline: Option<Instant>,
    escalate_at: Option<Instant>,
}
fn remove_engine_socket(socket: &std::path::Path) -> Result<(), String> {
    let removal = match fs::symlink_metadata(socket) {
        Ok(meta) if meta.is_dir() => fs::remove_dir(socket).or_else(|_| {
            fs::set_permissions(socket, fs::Permissions::from_mode(0o700))
                .and_then(|()| fs::remove_dir_all(socket))
        }),
        _ => fs::remove_file(socket),
    };
    removal.or_else(|error| match error.kind() {
        std::io::ErrorKind::NotFound => Ok(()),
        _ => Err(format!("engine release refused: socket cleanup: {error}")),
    })
}

impl Running {
    fn payload_gone(&self) -> bool {
        let (pid, birth) = self.child.payload_generation;
        match local_model_broker::process_birth(pid) {
            Some(current) => current != birth,
            // macOS can hide the birth while the engine still releases its memory.
            None => elastos_common::process_identity::process_is_absent(pid),
        }
    }

    fn defer_stop_check(&mut self) {
        self.retry_at = Some(Instant::now() + self.retry_delay);
        self.retry_delay = (self.retry_delay * 2).min(Duration::from_secs(5));
    }
    fn try_finish_stop(&mut self) -> Result<bool, String> {
        if self.reaper_lost {
            return Ok(false);
        }
        self.defer_stop_check();
        if !self.reaped {
            match self.child.process.status_mut().try_recv() {
                Ok(_) => {
                    self.child.process.mark_reaped();
                    self.reaped = true;
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.reaper_lost = true;
                    return Err("engine release refused: reaper lost".into());
                }
                Err(oneshot::error::TryRecvError::Empty) => return Ok(false),
            }
        }
        if !self.payload_gone() {
            return Ok(false);
        }
        remove_engine_socket(&self.socket)?;
        Ok(true)
    }
    /// Request the stop once and fix its two deadlines. A generation that is
    /// already closing keeps what its first stop recorded.
    fn begin_stop(&mut self) {
        if self.closing || self.reaper_lost {
            return;
        }
        self.closing = true;
        self.defer_stop_check();
        self.child.request_stop();
        let budget = Duration::from_millis(self.offer.settings.shutdown_timeout_ms);
        let now = Instant::now();
        self.stop_deadline = Some(now + budget);
        self.escalate_at = Some(now + (budget / 2).min(Duration::from_secs(1)));
    }
    /// Wait for the begun stop. Every step is recorded on `self`, so the owner
    /// may drop this future to serve a request and poll a new one afterwards.
    /// Once the deadline has passed, a later call checks once and returns.
    async fn drive_stop(&mut self) -> Result<(), String> {
        if self.reaper_lost {
            return Err("engine release refused: reaper lost".into());
        }
        let Some(deadline) = self.stop_deadline else {
            return self
                .try_finish_stop()?
                .then_some(())
                .ok_or_else(|| "engine release refused: cleanup pending".into());
        };
        // Watcher completion and payload death are separate events. Record the
        // successful reap before later cleanup can fail, then wait for both.
        loop {
            if self.reaped && self.payload_gone() {
                self.stop_deadline = None;
                remove_engine_socket(&self.socket)?;
                return Ok(());
            }
            let escalate = self.escalate_at;
            tokio::select! {
                status = self.child.process.status_mut(), if !self.reaped => {
                    if status.is_err() {
                        self.reaper_lost = true;
                        self.stop_deadline = None;
                        return Err("engine release refused: reaper lost".into());
                    }
                    self.reaped = true;
                    self.child.process.mark_reaped();
                }
                _ = tokio::time::sleep_until(escalate.unwrap_or(deadline)), if escalate.is_some() => { self.child.process.signal_kill(); self.escalate_at = None; }
                _ = tokio::time::sleep_until(deadline) => { self.stop_deadline = None; return Err("engine release refused: reap timeout".into()); }
                _ = tokio::time::sleep(Duration::from_millis(2)) => {}
            }
        }
    }
    /// Shutdown and direct callers wait here; the owner's loop polls `drive_stop`.
    async fn stop(&mut self) -> Result<(), String> {
        self.begin_stop();
        self.drive_stop().await
    }
}
pub(super) struct EngineActivity(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for EngineActivity {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}
impl EngineOwner {
    pub(super) fn activity(&self) -> EngineActivity {
        self.active
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        EngineActivity(self.active.clone())
    }
    #[cfg(test)]
    pub(super) fn release_barrier_for_test() -> (Self, oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (requests, mut receiver) = mpsc::channel(1);
        let (entered, receive) = oneshot::channel();
        let (resume, gate) = oneshot::channel();
        tokio::spawn(async move {
            if let Some(Request::Release(None, reply)) = receiver.recv().await {
                let _ = entered.send(());
                let _ = gate.await;
                let _ = reply.send(Ok(()));
            }
        });
        (
            Self {
                slots: Arc::new(RwLock::new(BTreeMap::new())),
                requests,
                active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            },
            receive,
            resume,
        )
    }
    #[cfg(test)]
    pub(super) fn release_sequence_for_test(
        responses: Vec<Result<(), String>>,
    ) -> (Self, Arc<std::sync::atomic::AtomicUsize>) {
        let (requests, mut receiver) = mpsc::channel(1);
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = calls.clone();
        tokio::spawn(async move {
            for response in responses {
                if let Some(Request::Release(None, reply)) = receiver.recv().await {
                    observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let _ = reply.send(response);
                }
            }
        });
        (
            Self {
                slots: Arc::new(RwLock::new(BTreeMap::new())),
                requests,
                active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            },
            calls,
        )
    }
    pub(super) fn new(authority: ProviderAuthority) -> Self {
        let slots = Arc::new(RwLock::new(BTreeMap::new()));
        let (requests, receiver) = mpsc::channel(128);
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        tokio::spawn(actor(
            receiver,
            authority,
            EngineHost::THIS_MACHINE,
            active.clone(),
            engine_plan::Netns::default(),
        ));
        Self {
            slots,
            requests,
            active,
        }
    }
    pub(super) async fn refresh(&self, config: &mut ProviderConfig) -> Result<(), String> {
        let slots = self.prepare_refresh(config, false).await?;
        self.commit_refresh(slots).await
    }
    pub(super) async fn commit_refresh(
        &self,
        slots: BTreeMap<String, Arc<Offer>>,
    ) -> Result<(), String> {
        let identities = slots
            .values()
            .map(|offer| (offer.id.clone(), offer.alias.clone()))
            .collect();
        let mut current = self.slots.write().await;
        *current = slots;
        let (reply, done) = oneshot::channel();
        self.requests
            .send(Request::Reconcile(identities, reply))
            .await
            .map_err(|_| "engine reconcile refused: owner stopped")?;
        drop(current);
        done.await
            .map_err(|_| "engine reconcile refused: owner stopped")?
    }
    pub(super) async fn prepare_refresh(
        &self,
        config: &mut ProviderConfig,
        retiring: bool,
    ) -> Result<BTreeMap<String, Arc<Offer>>, String> {
        let base = PathBuf::from(&config.base_path);
        let offers = config.extra["offers"]
            .as_array()
            .ok_or("engine admission refused: offers unavailable")?;
        let mut sockets: BTreeMap<String, String> =
            serde_json::from_value(config.extra["runtime_local_sockets"].clone())
                .map_err(|_| "engine admission refused: slots unavailable")?;
        let previous = self.slots.read().await;
        let mut admission_error = None;
        let mut local_count = 0;
        let mut slots = BTreeMap::new();
        let mut aliases = BTreeMap::new();
        for value in offers
            .iter()
            .filter(|value| value["adapter"]["kind"] == "local_llama_cpp_text")
        {
            local_count += 1;
            let id = value["id"]
                .as_str()
                .ok_or("engine admission refused: offer unavailable")?;
            let path = sockets
                .get(id)
                .ok_or("engine admission refused: vacant slot")?;
            let alias = previous
                .get(path)
                .filter(|old| {
                    old.id == id
                        && value["adapter"]["engine"]["sha256"].as_str()
                            == Some(old.engine.digest.as_str())
                        && value["adapter"]["model"]["sha256"].as_str()
                            == Some(old.weight.digest.as_str())
                        && serde_json::to_value(&old.settings).ok().as_ref()
                            == Some(&value["adapter"]["settings"])
                        && config.extra["runtime_engine_receipts"][id].as_str()
                            == Some(old.receipt.digest.as_str())
                })
                .map(|old| old.alias.clone())
                .unwrap_or_else(|| format!("engine-{}", uuid::Uuid::new_v4()));
            let receipt_digest = config.extra["runtime_engine_receipts"][id]
                .as_str()
                .ok_or("engine admission refused: receipt pin unavailable")?;
            let (value, receipt_digest, base) =
                (value.clone(), receipt_digest.to_string(), base.clone());
            let admitted_alias = alias.clone();
            let admitted = tokio::task::spawn_blocking(move || {
                Offer::admit(&value, &receipt_digest, &base, admitted_alias)
            })
            .await
            .map_err(|_| "engine admission worker failed")?;
            match admitted {
                Ok(offer) => {
                    aliases.insert(id.to_string(), alias);
                    slots.insert(path.clone(), Arc::new(offer));
                }
                Err(reason) => admission_error = Some(reason),
            }
        }
        if !retiring && local_count > 0 && slots.is_empty() && offers.len() == local_count {
            return Err(admission_error.unwrap_or_else(|| "engine admission refused".into()));
        }
        let mut pruned: std::collections::BTreeSet<String> = config
            .extra
            .get("runtime_pruned_offers")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| "engine admission refused: invalid withdrawals")?
            .unwrap_or_default();
        pruned.extend(
            offers
                .iter()
                .filter(|value| {
                    value["adapter"]["kind"] == "local_llama_cpp_text"
                        && value["id"]
                            .as_str()
                            .is_some_and(|id| !aliases.contains_key(id))
                })
                .filter_map(|value| value["id"].as_str().map(str::to_owned)),
        );
        if !pruned.is_empty() {
            config.extra["runtime_pruned_offers"] = serde_json::json!(pruned);
        }
        if let Some(offers) = config.extra["offers"].as_array_mut() {
            offers.retain(|value| {
                value["adapter"]["kind"] != "local_llama_cpp_text"
                    || value["id"]
                        .as_str()
                        .is_some_and(|id| aliases.contains_key(id))
            });
        }
        sockets.retain(|id, _| aliases.contains_key(id));
        config.extra["runtime_local_sockets"] = serde_json::json!(sockets);
        if let Some(admitted) = config
            .extra
            .get_mut("runtime_admitted_offers")
            .and_then(serde_json::Value::as_array_mut)
        {
            admitted.retain(|entry| {
                entry["offer_id"]
                    .as_str()
                    .is_some_and(|id| aliases.contains_key(id))
            });
        }
        config.extra["runtime_local_aliases"] = serde_json::json!(aliases);
        config
            .extra
            .as_object_mut()
            .ok_or("engine admission refused: invalid config")?
            .remove("runtime_engine_receipts");
        Ok(slots)
    }
    pub(super) async fn assigned(&self, socket: &str) -> Result<Arc<Offer>, String> {
        self.slots
            .read()
            .await
            .get(socket)
            .cloned()
            .ok_or("engine request refused: vacant slot".into())
    }
    pub(super) async fn ensure(&self, socket: &str) -> Result<(PathBuf, Generation), StartRefusal> {
        let offer = self.assigned(socket).await?;
        let (reply, receive) = oneshot::channel();
        self.requests
            .send(Request::Ensure(offer, reply))
            .await
            .map_err(|_| "engine ensure refused: owner stopped")?;
        receive
            .await
            .map_err(|_| "engine ensure refused: owner stopped")?
    }
    pub(super) fn watch_provider(&self, mut exit: tokio::sync::watch::Receiver<Option<i32>>) {
        let owner = self.clone();
        tokio::spawn(async move {
            while exit.borrow_and_update().is_none() {
                if exit.changed().await.is_err() {
                    break;
                }
            }
            owner.provider_exited().await;
        });
    }
    /// Engine status: the running generation's network isolation, if one runs.
    pub(super) async fn network_isolation(&self) -> Option<engine_plan::NetworkIsolation> {
        let (reply, receive) = oneshot::channel();
        self.requests.send(Request::Isolation(reply)).await.ok()?;
        receive.await.ok()?
    }
    pub(super) async fn provider_exited(&self) {
        let _ = self.requests.send(Request::ProviderExited).await;
    }
    #[cfg(all(test, target_os = "macos"))]
    pub(super) async fn hold_making_for_test(&self, making: Arc<engine_graphics::Making>) {
        *HELD_MAKING.lock().expect("held making") =
            Some((Arc::as_ptr(&self.active) as usize, making));
        // Isolation is handled after the actor takes the held making.
        let _ = self.network_isolation().await;
    }
    pub(super) async fn may_rest(&self, id: String) -> bool {
        let (reply, receive) = oneshot::channel();
        let sent = self.requests.send(Request::MayRest(id, reply)).await;
        sent.is_ok() && receive.await == Ok(true)
    }

    pub(super) async fn release(&self, socket: Option<&str>) -> Result<(), String> {
        let id = match socket {
            Some(socket) => Some(self.assigned(socket).await?.id.clone()),
            None => None,
        };
        let (reply, receive) = oneshot::channel();
        self.requests
            .send(Request::Release(id, reply))
            .await
            .map_err(|_| "engine release refused: owner stopped")?;
        receive
            .await
            .map_err(|_| "engine release refused: owner stopped")?
    }
}

fn classify_start_refusal(refusal: String) -> StartRefusal {
    #[cfg(all(target_os = "linux", not(elastos_unsupported_os_check)))]
    for (prefix, apparmor) in [
        (engine_plan::APPARMOR_USERNS_REFUSAL, true),
        (engine_plan::USERNS_REFUSAL, false),
    ] {
        if refusal.starts_with(prefix) {
            return StartRefusal {
                refusal,
                fault: Some(LocalLlamaFault::UserNamespacesRestricted { apparmor }),
            };
        }
    }
    refusal.into()
}

pub(super) fn engine_bind_dir() -> Result<(tempfile::TempDir, fs::File, PathBuf), StartRefusal> {
    let bind = tempfile::Builder::new()
        .prefix("engine-bind-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(fs::canonicalize("/tmp").map_err(|error| error.to_string())?)
        .map_err(|error| error.to_string())?;
    let bind_lock = super::checked_executable::create_ipc_liveness_lock(bind.path())
        .map_err(|error| format!("engine start refused: {error}"))?;
    // Landlock grants ENGINE_BIND access to the whole subtree. Runtime keeps
    // the marker in the parent while the engine owns only the socket directory.
    let sockets = bind.path().join("s");
    engine_plan::ensure_bind_dir(&sockets)?;
    Ok((bind, bind_lock, sockets))
}

/// The verified libraries, each held open once however many names it has.
pub(super) fn staged_libraries(
    offer: &Offer,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Result<engine_plan::StagedLibraries, StartRefusal> {
    let mut staged = engine_plan::StagedLibraries {
        files: Vec::new(),
        entries: Vec::new(),
    };
    let mut unique = BTreeMap::new();
    for (name, artifact) in &offer.libraries {
        if cancelled.load(std::sync::atomic::Ordering::Acquire) {
            return Err("engine ensure refused: launch cancelled".into());
        }
        let key = (&artifact.path, &artifact.digest);
        let index = match unique.get(&key) {
            Some(index) => *index,
            None => {
                let index = staged.files.len();
                staged.files.push((
                    artifact.held_cancellable(cancelled)?,
                    artifact.digest.clone(),
                ));
                unique.insert(key, index);
                index
            }
        };
        // Checked like every library, and then kept from an engine that could not run it.
        if elastos_common::local_engine::processor::runs_here(name) {
            staged.entries.push((name.clone(), index));
        }
    }
    Ok(staged)
}

/// The start copies the engine and its libraries; the copies' paths replace these.
pub(super) fn engine_inputs(
    offer: &Offer,
    bind_dir: &Path,
    netns: engine_plan::Netns,
    graphics: Option<engine_plan::Graphics>,
) -> engine_plan::EngineInputs {
    engine_plan::EngineInputs {
        copy: offer.engine.path.clone(),
        lib_dir: PathBuf::new(),
        weight: offer.weight.path.clone(),
        bind_dir: bind_dir.to_path_buf(),
        netns,
        graphics,
    }
}

pub(super) fn start_engine(
    offer: &Offer,
    authority: &ProviderAuthority,
    inputs: &engine_plan::EngineInputs,
    staged: &engine_plan::StagedLibraries,
    weight: &fs::File,
    args: Vec<CString>,
) -> Result<child::Child, StartRefusal> {
    let meta = fs::metadata(&inputs.bind_dir).map_err(|error| error.to_string())?;
    let (stdin, to_child) = pipe()?;
    let (from_child, stdout) = pipe()?;
    let spec = child::ChildSpec {
        model: None,
        engine: Some((authority, inputs, staged, weight.as_fd())),
        root: Some(os_entry::CheckedDirectory {
            path: &inputs.bind_dir,
            dev: meta.dev(),
            ino: meta.ino(),
        }),
        provider: RuntimeProviderId::Model,
        admitted: rights::admit_engine(authority)?,
        executable: CheckedExecutable::pinned(&offer.engine.path, &offer.engine.digest)?
            .with_home_data_dir(&offer.base),
        args,
        stdio: os_entry::ChildStdio {
            stdin,
            stdout,
            to_child,
            from_child,
        },
        helper: None,
    };
    let child = child::start(spec).map_err(classify_start_refusal)?;
    let from_child = child
        .from_child
        .try_clone()
        .map_err(|error| error.to_string())?;
    drain_output(from_child)?;
    Ok(child)
}

fn launch(
    offer: Arc<Offer>,
    authority: &ProviderAuthority,
    host: EngineHost,
    cancelled: &std::sync::atomic::AtomicBool,
    netns: engine_plan::Netns,
) -> Result<Running, StartRefusal> {
    rights::admit_engine(authority)?;
    let _engine = offer.engine.held_cancellable(cancelled)?;
    let mut weight = (offer.weight).held_cancellable_by(cancelled, digest_of)?;
    let _receipt = offer.receipt.held_cancellable(cancelled)?;
    let staged = staged_libraries(&offer, cancelled)?;
    let virtual_mac = (host.virtual_mac)();
    admit_file(&mut weight, &offer.settings, virtual_mac, host.memory)?;
    let bind_owner = engine_bind_dir()?;
    let socket = engine_plan::socket_path(&bind_owner.2)?;
    let args = engine_args(&offer, &socket, virtual_mac)?;
    let mut graphics = engine_graphics::for_start(&offer, host);
    if cancelled.load(std::sync::atomic::Ordering::Acquire) {
        return Err("engine ensure refused: launch cancelled".into());
    }
    let start = |graphics| {
        let inputs = engine_inputs(&offer, &bind_owner.2, netns, graphics);
        start_engine(&offer, authority, &inputs, &staged, &weight, args.clone())
    };
    let child = match start(graphics.as_ref().map(|folder| folder.plan(false))) {
        Err(reason) if graphics.take().is_some() => {
            tracing::warn!(refusal = %reason.refusal, "the engine starts again without its graphics code");
            start(None)?
        }
        started => started?,
    };
    let deadline = Instant::now() + Duration::from_millis(offer.settings.health_timeout_ms);
    Ok(Running {
        offer,
        child,
        graphics,
        _bind: bind_owner.0,
        _bind_lock: bind_owner.1,
        socket,
        ready: false,
        closing: false,
        retry_unhealthy: false,
        timed_out: false,
        reaped: false,
        reaper_lost: false,
        retry_at: None,
        retry_delay: Duration::from_millis(25),
        deadline,
        stop_deadline: None,
        escalate_at: None,
    })
}
fn drain_output(fd: OwnedFd) -> Result<(), String> {
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } != 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let fd = tokio::io::unix::AsyncFd::new(fd).map_err(|error| error.to_string())?;
    tokio::spawn(async move {
        let mut bytes = [0u8; 8192];
        while let Ok(mut ready) = fd.readable().await {
            match ready.try_io(|fd| {
                let count = unsafe {
                    libc::read(
                        fd.get_ref().as_raw_fd(),
                        bytes.as_mut_ptr().cast(),
                        bytes.len(),
                    )
                };
                if count < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(count)
                }
            }) {
                Ok(Ok(0)) | Ok(Err(_)) => break,
                _ => {}
            }
        }
    });
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum Probe {
    Ready,
    NoSocket,
    BusyTimeout,
    Unhealthy,
}

async fn ready(socket: PathBuf, generation: Generation, alias: String) -> Probe {
    let Ok(mut stream) = UnixStream::connect(socket).await else {
        return Probe::NoSocket;
    };
    if !local_model_broker::matches_generation(&stream, generation) {
        return Probe::Unhealthy;
    }
    let request = b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    if stream.write_all(request).await.is_err() {
        return Probe::Unhealthy;
    }
    let mut bytes = Vec::new();
    if stream.take(16385).read_to_end(&mut bytes).await.is_err() || bytes.len() > 16384 {
        return Probe::Unhealthy;
    }
    if elastos_common::local_engine::ready_response(&bytes, &alias) {
        Probe::Ready
    } else {
        Probe::Unhealthy
    }
}
const HEALTH_PROBE_TIMEOUT: Duration = Duration::from_millis(250);
async fn health_check(check: impl std::future::Future<Output = Probe>) -> Probe {
    tokio::time::timeout(HEALTH_PROBE_TIMEOUT, check)
        .await
        .unwrap_or(Probe::BusyTimeout)
}

const MAX_DEFERRED_ENSURES: usize = 68;
/// A start and its bounded retries share one place in this window.
const LAUNCHES: (usize, Duration) = (3, Duration::from_secs(10));
const UNUSED_BEFORE_MAKING: Duration = Duration::from_secs(2);

#[cfg(all(test, target_os = "macos"))]
use tests::{observe_start, observe_window};

#[cfg(not(all(test, target_os = "macos")))]
fn observe_start(_: &Running) {}

#[cfg(not(all(test, target_os = "macos")))]
fn observe_window(_: &std::collections::VecDeque<Instant>) {}

#[cfg(all(test, target_os = "macos"))]
static HELD_MAKING: std::sync::Mutex<Option<(usize, Arc<engine_graphics::Making>)>> =
    std::sync::Mutex::new(None);

#[cfg(not(all(test, target_os = "macos")))]
fn plant_held_making(_: &mut Option<Arc<engine_graphics::Making>>, _: &Arc<AtomicUsize>) {}

#[cfg(all(test, target_os = "macos"))]
fn plant_held_making(making: &mut Option<Arc<engine_graphics::Making>>, active: &Arc<AtomicUsize>) {
    let slot = Arc::as_ptr(active) as usize;
    if let Ok(mut held) = HELD_MAKING.lock() {
        if held
            .as_ref()
            .is_some_and(|(held_slot, _)| *held_slot == slot)
        {
            *making = Some(held.take().unwrap().1);
        }
    }
}

fn answer_making(
    reply: oneshot::Sender<Result<(), String>>,
    ended: Result<(), String>,
    waiting: &mut Vec<oneshot::Sender<Result<(), String>>>,
) {
    if ended.is_err() {
        let _ = reply.send(ended);
    } else {
        waiting.push(reply);
    }
}

fn refuse_queued(
    deferred: &mut std::collections::VecDeque<(Arc<Offer>, EnsureReply)>,
    switching: &mut Option<(Arc<Offer>, EnsureReply)>,
    reason: &str,
    drop_if: impl Fn(&Offer) -> bool,
) {
    let mut retained = std::collections::VecDeque::new();
    while let Some((offer, reply)) = deferred.pop_front() {
        if drop_if(&offer) {
            let _ = reply.send(Err(reason.into()));
        } else {
            retained.push_back((offer, reply));
        }
    }
    *deferred = retained;
    if let Some((_, reply)) = switching.take_if(|(offer, _)| drop_if(offer)) {
        let _ = reply.send(Err(reason.into()));
    }
}

/// Whether this Home still offers the model. Before the first list everything counts.
fn offered(committed: &Option<Vec<(String, String)>>, offer: &Offer) -> bool {
    let named = |(id, alias): &(String, String)| *id == offer.id && *alias == offer.alias;
    committed.as_ref().is_none_or(|ids| ids.iter().any(named))
}

async fn actor(
    mut requests: mpsc::Receiver<Request>,
    authority: ProviderAuthority,
    mut host: EngineHost,
    active: Arc<std::sync::atomic::AtomicUsize>,
    netns: engine_plan::Netns,
) {
    let mut running: Option<Running> = None;
    let mut waiters: Vec<EnsureReply> = Vec::new();
    let mut revoked = false;
    let mut committed: Option<Vec<(String, String)>> = None;
    let mut launches: std::collections::VecDeque<Instant> = std::collections::VecDeque::new();
    // The last start came to nothing by itself. Nobody stopped it.
    let mut broken = false;
    let mut pressure_check = Instant::now();
    let mut launching: Option<Launch> = None;
    let mut releases: Vec<oneshot::Sender<Result<(), String>>> = Vec::new();
    let mut deferred = std::collections::VecDeque::<(Arc<Offer>, EnsureReply)>::new();
    let mut ticks = tokio::time::interval(Duration::from_millis(25));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut health: Option<std::pin::Pin<Box<dyn std::future::Future<Output = Probe> + Send>>> =
        None;
    // One stop runs at a time and the loop below polls it, so a slow stop
    // holds no other request. Its outcome settles these when it ends.
    let mut stop_active = false;
    let mut stop_replies: Vec<oneshot::Sender<Result<(), String>>> = Vec::new();
    let mut requeue: Option<Arc<Offer>> = None;
    let mut switching: Option<(Arc<Offer>, EnsureReply)> = None;
    // Graphics code is made once an engine was released. Two failures end the trying.
    let mut unmade: Option<(Arc<Offer>, Instant)> = None;
    let mut making: Option<Arc<engine_graphics::Making>> = None;
    // After the release of everything, or the provider's end, nothing starts by itself.
    let mut resting = false;
    let mut retry_by: Option<(Arc<Offer>, Instant)> = None;
    let mut startup = elastos_common::local_engine::Startup::default();
    // A Mac still compiles graphics code after a bad copy disables the cache.
    let compiles = (host.graphics)().is_some();
    let failures = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    loop {
        // Only the offer that owns the original deadline can use its remaining time.
        let retry_index = retry_by
            .as_ref()
            .and_then(|(old, _)| deferred.iter().position(|(o, _)| Arc::ptr_eq(old, o)));
        retry_by.take_if(|_| !stop_active && launching.is_none() && retry_index.is_none());
        if stop_active {
            health = None;
        }
        if health.is_none() {
            if let Some(r) = running.as_ref().filter(|r| !r.ready && !r.closing) {
                let generation = r.child.payload_generation;
                let check = ready(r.socket.clone(), generation, r.offer.alias.clone());
                health = Some(Box::pin(health_check(check)));
            }
        }
        let too_soon =
            running.is_none() && launches.len() >= LAUNCHES.0 && launches[0].elapsed() < LAUNCHES.1;
        let launch_pending = launching.is_some() || (too_soon && retry_index.is_none());
        tokio::select! {
            result = async {
                match running.as_mut().filter(|_| stop_active) {
                    Some(r) => r.drive_stop().await,
                    None => std::future::pending().await,
                }
            } => {
                stop_active = false;
                let timed_out = running.as_mut().is_some_and(|r| std::mem::take(&mut r.timed_out));
                if result.is_ok() {
                    unmade = running.take().filter(|r| r.ready && r.graphics.is_none() && !resting && offered(&committed, &r.offer)).map(|r| (r.offer.clone(), Instant::now() + UNUSED_BEFORE_MAKING));
                    health = None;
                }
                for reply in stop_replies.drain(..) { let _ = reply.send(result.clone()); }
                // The next question could not use the slot because the old stop failed.
                let result = result.map_err(|refusal| StartRefusal {
                    refusal,
                    fault: Some(LocalLlamaFault::StopUnconfirmed),
                });
                waiters.retain(|reply| !reply.is_closed());
                deferred.retain(|(_, reply)| !reply.is_closed());
                let switched = switching.take();
                if result.is_err() || waiters.is_empty() { retry_by = None; }
                match (&result, requeue.take()) {
                    (Ok(()), Some(offer)) => {
                        for reply in waiters.drain(..) {
                            if deferred.len() < MAX_DEFERRED_ENSURES { deferred.push_back((offer.clone(), reply)); }
                            else { let _ = reply.send(Err("engine ensure refused: deferred queue full".into())); }
                        }
                    }
                    _ => {
                        let refusal = match &result {
                            Err(reason) => reason.clone(),
                            Ok(()) if timed_out => StartRefusal::from(LocalLlamaFault::Timeout),
                            Ok(()) if switched.is_some() => StartRefusal::from("engine ensure refused: switched generation"),
                            Ok(()) => StartRefusal::from("engine ensure refused: engine stopped"),
                        };
                        for reply in waiters.drain(..) { let _ = reply.send(Err(refusal.clone())); }
                    }
                }
                match (switched, result) {
                    // The Ensure that asked for the switch is next in line.
                    (Some(next), Ok(())) => deferred.push_front(next),
                    (Some((_, reply)), Err(reason)) => { let _ = reply.send(Err(reason)); }
                    _ => {}
                }
            }
            result = async {
                match launching.as_mut() {
                    Some((_, task, _)) => task.await,
                    None => std::future::pending().await,
                }
            } => {
                let (offer, _, cancelled) = launching.take().unwrap();
                let retry = retry_by.take_if(|(old, _)| Arc::ptr_eq(old, &offer));
                let result = result.unwrap_or_else(|_| Err("engine ensure refused: launch worker failed".into()));
                if cancelled.load(std::sync::atomic::Ordering::Acquire) || revoked || waiters.iter().all(|r| r.is_closed()) {
                    match result {
                        Ok(mut child) => {
                            child.begin_stop();
                            running = Some(child);
                            stop_active = true;
                            stop_replies.append(&mut releases);
                        }
                        Err(_) => { for reply in releases.drain(..) { let _ = reply.send(Ok(())); } }
                    }
                    for reply in waiters.drain(..) { let _ = reply.send(Err("engine ensure refused: launch cancelled".into())); }
                } else {
                    match result {
                        Ok(mut child) => {
                            // The retry shares the original start deadline.
                            let retry_with_copy = retry.is_some() && child.graphics.is_some();
                            if let Some((_, by)) = retry { child.deadline = by; }
                            let limit = compiles.then(|| child.deadline.saturating_duration_since(Instant::now()));
                            startup.begin(limit, retry_with_copy);
                            observe_start(&child);
                            running = Some(child);
                        }
                        Err(reason) => {
                            broken = true;
                            tracing::warn!(refusal = %reason.refusal, "local model engine start refused");
                            for reply in waiters.drain(..) { let _ = reply.send(Err(reason.clone())); }
                        }
                    }
                }
            }
            healthy = async {
                match health.as_mut() {
                    Some(check) => check.await,
                    None => std::future::pending().await,
                }
            } => {
                health = None;
                let stalled = running.as_ref().is_some_and(|r| {
                    startup.retry(r.deadline.saturating_duration_since(Instant::now()), healthy != Probe::NoSocket)
                });
                if healthy == Probe::Ready || (healthy == Probe::BusyTimeout && running.as_ref().is_some_and(|r| r.retry_unhealthy && r.child.process.exit_watch().borrow().is_none() && local_model_broker::process_birth(r.child.payload_generation.0) == Some(r.child.payload_generation.1))) {
                    if let Some(r) = running.as_mut() {
                        let warm = r.retry_unhealthy;
                        r.ready = true;
                        r.retry_unhealthy = false;
                        pressure_check = Instant::now() + Duration::from_secs(1);
                        let mut delivered = false;
                        for reply in waiters.drain(..) { delivered |= reply.send(Ok((r.socket.clone(), r.child.payload_generation))).is_ok(); }
                        if !delivered && !warm { r.begin_stop(); stop_active = true; }
                    }
                } else if let Some(r) = running.as_mut().filter(|r| r.retry_unhealthy || stalled) {
                    // Reuse the same waiters only after the previous engine has stopped.
                    if stalled { retry_by = Some((r.offer.clone(), r.deadline)); }
                    requeue = Some(r.offer.clone());
                    r.begin_stop();
                    stop_active = true;
                } else {
                    // A cold engine can refuse connections or report loading until its deadline.
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }

            request = async {
                if !launch_pending && !stop_active {
                    if let Some((offer, reply)) = deferred.remove(retry_index.unwrap_or(0)) { return Some(Request::Ensure(offer, reply)); }
                }
                requests.recv().await
            } => match request {
                Some(Request::Reconcile(identities, reply)) => {
                    let valid = |offer: &Offer| identities.iter().any(|(id, alias)| *id == offer.id && *alias == offer.alias);
                    refuse_queued(&mut deferred, &mut switching, "engine ensure refused: retired", |offer| !valid(offer));
                    requeue.take_if(|offer| !valid(offer));
                    let retire_running = running.as_ref().is_some_and(|r| !valid(&r.offer));
                    let retire_launch = launching.as_ref().is_some_and(|(offer, _, _)| !valid(offer));
                    committed = Some(identities);
                    unmade.take_if(|(offer, _)| !offered(&committed, offer));
                    let ended = match making.as_ref().filter(|making| !offered(&committed, &making.offer)) {
                        Some(retired) => retired.stop().await,
                        None => Ok(()),
                    };
                    if retire_launch {
                        launching.as_ref().unwrap().2.store(true, std::sync::atomic::Ordering::Release);
                        answer_making(reply, ended, &mut releases);
                    } else if retire_running {
                        running.as_mut().unwrap().begin_stop();
                        stop_active = true;
                        answer_making(reply, ended, &mut stop_replies);
                    } else {
                        let _ = reply.send(ended);
                    }
                    if retire_running || retire_launch { for waiter in waiters.drain(..) { let _ = waiter.send(Err("engine ensure refused: retired".into())); } }
                }
                Some(Request::ProviderExited) => {
                    revoked = true;
                    // The release that follows waits until the making has ended.
                    (unmade, resting) = (None, true);
                    if let Some(making) = &making { making.cancel(); }
                    if let Some((_, _, cancelled)) = &launching { cancelled.store(true, std::sync::atomic::Ordering::Release); }
                    if let Some(r) = running.as_mut() { r.begin_stop(); stop_active = true; }
                    refuse_queued(&mut deferred, &mut switching, "engine ensure refused: provider exited", |_| true);
                    for reply in waiters.drain(..) { let _ = reply.send(Err("engine ensure refused: provider exited".into())); }
                }
                Some(Request::Ensure(offer, reply)) => {
                    if reply.is_closed() { continue; }
                    if committed.as_ref().is_some_and(|ids| !ids.iter().any(|(id, alias)| *id == offer.id && *alias == offer.alias)) { let _ = reply.send(Err("engine ensure refused: retired".into())); continue; }
                    if revoked { let _ = reply.send(Err("engine ensure refused: provider exited".into())); continue; }
                    if let Some((active, _, cancelled)) = &launching {
                        if active.id == offer.id && active.alias == offer.alias && !cancelled.load(std::sync::atomic::Ordering::Acquire) {
                            waiters.push(reply);
                        } else {
                            deferred.retain(|(_, reply)| !reply.is_closed());
                            if deferred.len() >= MAX_DEFERRED_ENSURES {
                                let _ = reply.send(Err("engine ensure refused: deferred queue full".into()));
                                continue;
                            }
                            cancelled.store(true, std::sync::atomic::Ordering::Release);
                            deferred.push_back((offer, reply));
                        }
                        continue;
                    }
                    if stop_active {
                        // The engine slot is busy stopping: wait behind it, bounded.
                        deferred.retain(|(_, reply)| !reply.is_closed());
                        if deferred.len() >= MAX_DEFERRED_ENSURES { let _ = reply.send(Err("engine ensure refused: deferred queue full".into())); }
                        else { deferred.push_back((offer, reply)); }
                        continue;
                    }
                    if running.as_ref().is_some_and(|r| r.closing || r.offer.id != offer.id || r.offer.alias != offer.alias || r.child.process.exit_watch().borrow().is_some() || local_model_broker::process_birth(r.child.payload_generation.0) != Some(r.child.payload_generation.1)) {
                        if let Some(r) = running.as_mut() { r.begin_stop(); }
                        stop_active = true;
                        switching = Some((offer, reply));
                        continue;
                    }
                    if running.is_none() {
                        (unmade, resting) = (None, false);
                        if retry_index.is_none() {
                            let now = Instant::now();
                            while launches.front().is_some_and(|at| now.duration_since(*at) >= LAUNCHES.1) { launches.pop_front(); }
                            if launches.len() >= LAUNCHES.0 {
                                // An engine that fails is not tried without end. After quick stops the next start only waits for its turn.
                                if broken || deferred.len() >= MAX_DEFERRED_ENSURES { let _ = reply.send(Err("engine ensure refused: launch rate exceeded".into())); }
                                else { deferred.push_back((offer, reply)); }
                                observe_window(&launches);
                                continue;
                            }
                            launches.push_back(now);
                        }
                        // Stop can end this attempt before readiness. Only its own failure counts.
                        broken = false;
                        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
                        let worker_cancelled = cancelled.clone();
                        let worker_offer = offer.clone();
                        let worker_authority = authority.clone();
                        let ending = making.clone();
                        launching = Some((offer, tokio::spawn(async move {
                            // Never two engines at once: the one that makes graphics code ends first.
                            if let Some(ending) = ending { ending.stop().await?; }
                            tokio::task::spawn_blocking(move || launch(worker_offer, &worker_authority, host, &worker_cancelled, netns)).await
                                .unwrap_or_else(|_| Err("engine ensure refused: launch worker failed".into()))
                        }), cancelled));
                        waiters.push(reply);
                        continue;
                    }
                    let r = running.as_mut().unwrap();
                    if r.ready {
                        r.ready = false;
                        r.retry_unhealthy = true;
                        // A warm probe timeout leaves the live generation and its streams intact.
                    }
                    waiters.push(reply);
                }
                Some(Request::Release(id, reply)) => {
                    unmade = None;
                    resting |= id.is_none();
                    let ended = match &making { Some(making) => making.stop().await, None => Ok(()) };
                    refuse_queued(&mut deferred, &mut switching, "engine ensure refused: released", |offer| id.as_ref().is_none_or(|id| *id == offer.id));
                    if let Some((offer, _, cancelled)) = &launching {
                        if id.as_ref().is_none_or(|id| *id == offer.id) {
                            cancelled.store(true, std::sync::atomic::Ordering::Release);
                            answer_making(reply, ended, &mut releases);
                        } else { let _ = reply.send(ended); }
                        continue;
                    }
                    let matched = running.as_ref().is_some_and(|r| id.as_ref().is_none_or(|id| *id == r.offer.id));
                    if matched {
                        for waiter in waiters.drain(..) { let _ = waiter.send(Err("engine ensure refused: released".into())); }
                        running.as_mut().unwrap().begin_stop();
                        stop_active = true;
                        answer_making(reply, ended, &mut stop_replies);
                    } else { let _ = reply.send(ended); }
                }
                Some(Request::MayRest(id, reply)) => {
                    let keep = running.as_ref().is_some_and(|r| {
                        r.ready && !r.closing && r.offer.id == id
                            && elastos_common::local_engine::may_keep_model(&r.offer.base, (host.memory)())
                    });
                    let _ = reply.send(keep);
                }
                Some(Request::Isolation(reply)) => {
                    plant_held_making(&mut making, &active);
                    let _ = reply.send(running.as_ref().map(|r| r.child.network));
                }
                None => {
                    if let Some(making) = &making { let _ = making.stop().await; }
                    if let Some((_, task, cancelled)) = launching.take() {
                        cancelled.store(true, std::sync::atomic::Ordering::Release);
                        if let Ok(Ok(mut child)) = task.await { let _ = child.stop().await; }
                    }
                    if let Some(r) = running.as_mut() { let _ = r.stop().await; }
                    break;
                }
            },
            // Only an engine, a start, a waiter or graphics code still to be made needs the tick. Without them the owner sleeps.
            _ = ticks.tick(), if running.as_ref().map_or(launching.is_some() || !waiters.is_empty() || !deferred.is_empty() || unmade.is_some() && failures.load(std::sync::atomic::Ordering::Acquire) < 2, |r| !r.reaper_lost) => {
                waiters.retain(|reply| !reply.is_closed());
                deferred.retain(|(_, reply)| !reply.is_closed());
                if waiters.is_empty() {
                    if let Some((_, _, cancelled)) = &launching { cancelled.store(true, std::sync::atomic::Ordering::Release); }
                }
                if running.is_none() && launching.is_none() && making.as_ref().is_none_or(|making| making.has_ended()) && failures.load(std::sync::atomic::Ordering::Acquire) < 2 {
                    if let Some((offer, _)) = unmade.take_if(|(_, at)| Instant::now() >= *at) {
                        making = Some(Arc::new(engine_graphics::Making::start(offer, authority.clone(), host, failures.clone())));
                    }
                }
                if let Some(r) = running.as_mut() {
                    if r.reaper_lost { continue; }
                    if r.closing {
                        if !stop_active && r.retry_at.is_none_or(|at| Instant::now() >= at) && r.try_finish_stop() == Ok(true) { running = None; health = None; }
                        continue;
                    }
                    let failed = r.child.process.exit_watch().borrow().is_some();
                    let abandoned = !r.ready && !r.retry_unhealthy && waiters.is_empty();
                    let expired = !r.ready && !r.retry_unhealthy && Instant::now() >= r.deadline;
                    let hung = !abandoned && startup.hung(r.deadline.saturating_duration_since(Instant::now()));
                    let pressure = !failed && !r.closing && r.ready && waiters.is_empty() && active.load(std::sync::atomic::Ordering::Acquire) == 0 && Instant::now() >= pressure_check && { pressure_check = Instant::now() + Duration::from_secs(1); (host.memory)().is_ok_and(|memory| memory.pressure == elastos_common::local_engine::MemoryPressure::Critical) };
                    if failed || abandoned || expired || pressure || hung {
                        broken |= (failed || expired) && !r.ready && !r.retry_unhealthy;
                        // An engine that ends or hangs while it starts with kept graphics code starts again without.
                        let spoiled = (failed || expired || hung) && !r.ready && !r.retry_unhealthy && r.graphics.is_some();
                        if spoiled { engine_graphics::forget(&r.offer, host); host.graphics = || None; }
                        let retry = (failed && r.retry_unhealthy || spoiled) && !expired && !abandoned && !r.closing && !waiters.is_empty();
                        if retry && spoiled { retry_by = Some((r.offer.clone(), r.deadline)); }
                        requeue = retry.then(|| r.offer.clone());
                        if expired && !failed && !abandoned { r.timed_out = true; }
                        r.begin_stop();
                        stop_active = true;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/engine_owner.rs"]
pub(super) mod tests;
