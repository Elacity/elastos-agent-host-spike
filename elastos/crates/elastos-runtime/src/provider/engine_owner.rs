//! Runtime owns each engine generation from admission through the single reap.
use super::{
    bridge::ProviderConfig, child, engine_plan, local_model_broker, os_entry, rights,
    rights_table::RuntimeProviderId, CheckedExecutable,
};
use elastos_common::{
    local_engine::{Artifact, Offer},
    ProviderAuthority,
};
use std::{
    collections::BTreeMap,
    fs,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
#[cfg(any(test, not(elastos_unsupported_os_check)))]
use std::{ffi::CString, os::unix::ffi::OsStrExt};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    sync::{mpsc, oneshot, RwLock},
    time::Instant,
};

type Generation = (u32, u64);
#[derive(Clone)]
pub(super) struct EngineOwner {
    slots: Arc<RwLock<BTreeMap<String, Arc<Offer>>>>,
    requests: mpsc::Sender<Request>,
}
enum Request {
    Ensure(
        Arc<Offer>,
        oneshot::Sender<Result<(PathBuf, Generation), String>>,
    ),
    Release(Option<String>, oneshot::Sender<Result<(), String>>),
    ProviderExited,
}
struct Running {
    offer: Arc<Offer>,
    child: child::Child,
    _libraries: tempfile::TempDir,
    _bind: tempfile::TempDir,
    socket: PathBuf,
    ready: bool,
    closing: bool,
    retry_unhealthy: bool,
    reaped: bool,
    deadline: Instant,
}
fn remove_engine_socket(socket: &std::path::Path) -> Result<(), String> {
    match fs::remove_file(socket) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("engine release refused: socket cleanup: {error}")),
    }
}

impl Running {
    fn socket(&self) -> PathBuf {
        self.socket.clone()
    }
    async fn stop(&mut self) -> Result<(), String> {
        self.closing = true;
        self.child.request_stop();
        let generation = self.child.payload_generation;
        let socket = self.socket();
        // The payload's death closes the listener. The socket path is the
        // stale name, so remove it then. Waiting for the watcher process to
        // finish exiting leaves that name in place past the reap bound.
        let mut socket_gone = false;
        if !self.reaped {
            {
                let reap = self.child.process.status_mut();
                tokio::pin!(reap);
                let timeout = tokio::time::sleep(Duration::from_secs(5));
                tokio::pin!(timeout);
                let mut saw_reap = false;
                loop {
                    if !socket_gone
                        && local_model_broker::process_birth(generation.0) != Some(generation.1)
                    {
                        remove_engine_socket(&socket)?;
                        socket_gone = true;
                    }
                    if saw_reap && !socket_gone {
                        return Err("engine release refused: payload remains".into());
                    }
                    if saw_reap && socket_gone {
                        break;
                    }
                    tokio::select! {
                        status = &mut reap, if !saw_reap => {
                            status.map_err(|_| "engine release refused: reaper lost")?;
                            saw_reap = true;
                        }
                        _ = &mut timeout => {
                            return Err("engine release refused: reap timeout".into());
                        }
                        _ = tokio::time::sleep(Duration::from_millis(1)), if !socket_gone => {}
                    }
                }
            }
            self.child.process.mark_reaped();
            self.reaped = true;
        }
        if local_model_broker::process_birth(generation.0) == Some(generation.1) {
            return Err("engine release refused: payload remains".into());
        }
        if !socket_gone {
            remove_engine_socket(&socket)?;
        }
        Ok(())
    }
}
impl EngineOwner {
    pub(super) fn new(authority: ProviderAuthority) -> Self {
        let slots = Arc::new(RwLock::new(BTreeMap::new()));
        let (requests, receiver) = mpsc::channel(128);
        tokio::spawn(actor(receiver, authority));
        Self { slots, requests }
    }
    pub(super) async fn refresh(&self, config: &mut ProviderConfig) -> Result<(), String> {
        let base = PathBuf::from(&config.base_path);
        let offers = config.extra["offers"]
            .as_array()
            .ok_or("engine admission refused: offers unavailable")?;
        let sockets: BTreeMap<String, String> =
            serde_json::from_value(config.extra["runtime_local_sockets"].clone())
                .map_err(|_| "engine admission refused: slots unavailable")?;
        let mut slots = BTreeMap::new();
        let mut aliases = BTreeMap::new();
        for value in offers
            .iter()
            .filter(|value| value["adapter"]["kind"] == "local_llama_cpp_text")
        {
            let id = value["id"]
                .as_str()
                .ok_or("engine admission refused: offer unavailable")?;
            let path = sockets
                .get(id)
                .ok_or("engine admission refused: vacant slot")?;
            let alias = format!("engine-{}", uuid::Uuid::new_v4());
            aliases.insert(id.to_string(), alias.clone());
            let receipt_digest = config.extra["runtime_engine_receipts"][id]
                .as_str()
                .ok_or("engine admission refused: receipt pin unavailable")?;
            slots.insert(
                path.clone(),
                Arc::new(Offer::admit(value, receipt_digest, &base, alias)?),
            );
        }
        *self.slots.write().await = slots;
        config.extra["runtime_local_aliases"] = serde_json::json!(aliases);
        config
            .extra
            .as_object_mut()
            .ok_or("engine admission refused: invalid config")?
            .remove("runtime_engine_receipts");
        Ok(())
    }
    async fn assigned(&self, socket: &str) -> Result<Arc<Offer>, String> {
        self.slots
            .read()
            .await
            .get(socket)
            .cloned()
            .ok_or("engine request refused: vacant slot".into())
    }
    pub(super) async fn ensure(&self, socket: &str) -> Result<(PathBuf, Generation), String> {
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
    pub(super) async fn provider_exited(&self) {
        let _ = self.requests.send(Request::ProviderExited).await;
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

fn pipe() -> Result<(OwnedFd, OwnedFd), String> {
    let mut fds = [-1; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let ends = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    for fd in fds {
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
    }
    Ok(ends)
}
#[cfg(any(test, not(elastos_unsupported_os_check)))]
fn engine_args(offer: &Offer, socket: &std::path::Path) -> Result<Vec<CString>, String> {
    offer
        .settings
        .arguments(&offer.weight.path, socket, &offer.alias)
        .iter()
        .map(|arg| {
            CString::new(arg.as_bytes())
                .map_err(|_| "engine start refused: invalid argv".to_string())
        })
        .collect()
}
fn launch(offer: Arc<Offer>, authority: &ProviderAuthority) -> Result<Running, String> {
    let admitted = rights::admit_engine(authority)?;
    let _engine = offer.engine.held()?;
    let _weight = offer.weight.held()?;
    let _receipt = offer.receipt.held()?;
    elastos_common::local_engine::admit(
        &offer.weight.path,
        offer.settings.context_size,
        offer.settings.parallel,
        elastos_common::local_engine::host_memory,
    )
    .map_err(|error| format!("engine start refused: {error:?}"))?;
    let parent = offer.base.join("providers/model-provider");
    let libraries = tempfile::Builder::new()
        .prefix("engine-libs-")
        .tempdir_in(&parent)
        .map_err(|error| error.to_string())?;
    for (name, artifact) in &offer.libraries {
        use std::io::{Seek, SeekFrom};
        let mut held = artifact.held()?;
        held.seek(SeekFrom::Start(0))
            .map_err(|error| error.to_string())?;
        let target = libraries.path().join(name);
        let mut copy = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o400)
            .open(&target)
            .map_err(|error| error.to_string())?;
        std::io::copy(&mut held, &mut copy).map_err(|error| error.to_string())?;
        copy.sync_all().map_err(|error| error.to_string())?;
        Artifact {
            path: target,
            digest: artifact.digest.clone(),
        }
        .held()?;
    }
    let bind = tempfile::Builder::new()
        .prefix("engine-bind-")
        .tempdir_in(&parent)
        .map_err(|error| error.to_string())?;
    fs::set_permissions(bind.path(), fs::Permissions::from_mode(0o700))
        .map_err(|error| error.to_string())?;
    let meta = fs::metadata(bind.path()).map_err(|error| error.to_string())?;
    let inputs = engine_plan::EngineInputs {
        copy: offer.engine.path.clone(),
        lib_dir: libraries.path().to_path_buf(),
        weight: offer.weight.path.clone(),
        bind_dir: bind.path().to_path_buf(),
    };
    let socket = engine_plan::socket_path(&inputs.bind_dir)?;
    let (stdin, to_child) = pipe()?;
    let (from_child, stdout) = pipe()?;
    let spec = child::ChildSpec {
        model: None,
        engine: Some((authority, &inputs)),
        root: os_entry::CheckedDirectory {
            path: bind.path(),
            dev: meta.dev(),
            ino: meta.ino(),
        },
        provider: RuntimeProviderId::Model,
        admitted,
        executable: CheckedExecutable::pinned(&offer.engine.path, &offer.engine.digest)?
            .with_home_data_dir(&offer.base),
        #[cfg(any(test, not(elastos_unsupported_os_check)))]
        args: engine_args(&offer, &socket)?,
        stdio: os_entry::ChildStdio {
            stdin,
            stdout,
            to_child,
            from_child,
        },
    };
    let child = child::start(spec)?;
    drain_output(
        child
            .from_child
            .try_clone()
            .map_err(|error| error.to_string())?,
    )?;
    let deadline = Instant::now() + Duration::from_millis(offer.settings.health_timeout_ms);
    Ok(Running {
        offer,
        child,
        _libraries: libraries,
        _bind: bind,
        socket,
        ready: false,
        closing: false,
        retry_unhealthy: false,
        reaped: false,
        deadline,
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

async fn ready(socket: PathBuf, generation: Generation, alias: String) -> bool {
    let Ok(mut stream) = UnixStream::connect(socket).await else {
        return false;
    };
    if !local_model_broker::matches_generation(&stream, generation) {
        return false;
    }
    if stream
        .write_all(b"GET /v1/models HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .is_err()
    {
        return false;
    }
    let mut bytes = Vec::new();
    if stream.take(16385).read_to_end(&mut bytes).await.is_err() || bytes.len() > 16384 {
        return false;
    }
    elastos_common::local_engine::ready_response(&bytes, &alias)
}
async fn actor(mut requests: mpsc::Receiver<Request>, authority: ProviderAuthority) {
    let mut running: Option<Running> = None;
    let mut waiters: Vec<oneshot::Sender<Result<(PathBuf, Generation), String>>> = Vec::new();
    let mut revoked = false;
    let mut ticks = tokio::time::interval(Duration::from_millis(10));
    let mut health: Option<std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>>> =
        None;
    loop {
        if health.is_none() {
            if let Some(r) = running.as_ref().filter(|r| !r.ready && !r.closing) {
                let (socket, generation, alias) = (
                    r.socket(),
                    r.child.payload_generation,
                    r.offer.alias.clone(),
                );
                health = Some(Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    matches!(
                        tokio::time::timeout(
                            Duration::from_millis(250),
                            ready(socket, generation, alias)
                        )
                        .await,
                        Ok(true)
                    )
                }));
            }
        }
        tokio::select! {
            healthy = async {
                match health.as_mut() {
                    Some(check) => check.await,
                    None => std::future::pending().await,
                }
            } => {
                health = None;
                if healthy {
                    if let Some(r) = running.as_mut() {
                        r.ready = true;
                        let mut delivered = false;
                        for reply in waiters.drain(..) { delivered |= reply.send(Ok((r.socket(), r.child.payload_generation))).is_ok(); }
                        if !delivered && r.stop().await.is_ok() { running = None; health = None; }
                    }
                }
            }

            request = requests.recv() => match request {
                Some(Request::ProviderExited) => {
                    revoked = true;
                    requests.close();
                    if let Some(r) = running.as_mut() {
                        if r.stop().await.is_ok() { running = None; health = None; }
                    }
                    for reply in waiters.drain(..) { let _ = reply.send(Err("engine ensure refused: provider exited".into())); }
                }
                Some(Request::Ensure(offer, reply)) => {
                    if revoked { let _ = reply.send(Err("engine ensure refused: provider exited".into())); continue; }
                    if running.as_ref().is_some_and(|r| r.closing || r.offer.id != offer.id || r.offer.alias != offer.alias || r.child.process.exit_watch().borrow().is_some() || local_model_broker::process_birth(r.child.payload_generation.0) != Some(r.child.payload_generation.1)) {
                        if let Some(r) = running.as_mut() {
                            if let Err(reason) = r.stop().await { let _ = reply.send(Err(reason)); continue; }
                        }
                        running = None; health = None;
                        for reply in waiters.drain(..) { let _ = reply.send(Err("engine ensure refused: switched generation".into())); }
                    }
                    if running.is_none() {
                        match launch(offer, &authority) { Ok(child) => running = Some(child), Err(reason) => { let _ = reply.send(Err(reason)); continue; } }
                    }
                    let r = running.as_mut().unwrap();
                    if r.ready {
                        r.ready = false;
                        r.retry_unhealthy = true;
                        r.deadline = Instant::now() + Duration::from_millis(250);
                    }
                    waiters.push(reply);
                }
                Some(Request::Release(id, reply)) => {
                    let matched = running.as_ref().is_some_and(|r| id.as_ref().is_none_or(|id| *id == r.offer.id));
                    let result = if matched {
                        let result = running.as_mut().unwrap().stop().await;
                        if result.is_ok() { running = None; health = None; }
                        result
                    } else { Ok(()) };
                    if matched { for waiter in waiters.drain(..) { let _ = waiter.send(Err("engine ensure refused: released".into())); } }
                    let _ = reply.send(result);
                }
                None => { if let Some(r) = running.as_mut() { let _ = r.stop().await; } break; }
            },
            _ = ticks.tick() => {
                waiters.retain(|reply| !reply.is_closed());
                if let Some(r) = running.as_mut() {
                    let failed = r.child.process.exit_watch().borrow().is_some();
                    let abandoned = !r.ready && waiters.is_empty();
                    let expired = !r.ready && Instant::now() >= r.deadline;
                    if failed || abandoned || expired || r.closing {
                        let retry = expired && r.retry_unhealthy && !abandoned && !r.closing;
                        let offer = r.offer.clone();
                        let result = r.stop().await;
                        if result.is_ok() {
                            running = None; health = None;
                            if retry {
                                match launch(offer, &authority) {
                                    Ok(child) => { running = Some(child); continue; }
                                    Err(reason) => { for reply in waiters.drain(..) { let _ = reply.send(Err(reason.clone())); } continue; }
                                }
                            }
                        }
                        for reply in waiters.drain(..) { let _ = reply.send(Err(result.clone().err().unwrap_or_else(|| "engine ensure refused: engine stopped".into()))); }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/engine_owner.rs"]
mod tests;
