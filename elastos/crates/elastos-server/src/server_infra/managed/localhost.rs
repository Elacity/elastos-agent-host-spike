use super::{Endpoint, ManagedStartup};
use crate::localhost_file_migration::{
    migrated_localhost_config, prepare_managed_localhost_files, MarkerPlan, StartupMarker,
    LOCALHOST_ENCRYPTED_ROOTS, LOCALHOST_FILES_PENDING_UPDATE,
};
use anyhow::{ensure, Context, Result};
use elastos_runtime::provider::{BridgeProviderConfig, CheckedExecutable, ProviderRegistry};
use elastos_server::managed::{
    AdmittedIdentity, CheckLocalhost, LocalhostChecking, LocalhostEvent, LocalhostProfile, Peer,
};
use elastos_server::{binaries, gateway_cmd, host_lock::FileLock, local_apps, provider_claims};
use std::{io::Write, path::Path, sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use zeroize::Zeroizing;

/// Only Ready admits object and Library after both gateway checks.
pub(in crate::server_infra) enum LocalRoots {
    Ready(MarkerPlan),
    Deferred,
}

impl ManagedStartup {
    pub(super) fn checked_marker(
        &self,
        first: Option<&StartupMarker>,
    ) -> Result<(StartupMarker, Zeroizing<[u8; 32]>)> {
        // The host lock protects both checks. Only the first starts a new
        // generation. The recheck can still need this generation's refusal.
        if first.is_none() {
            local_apps::set_local_apps_refusal(&self.root, None);
        }
        self.prepare_localhost(first).inspect_err(|err| {
            local_apps::set_local_apps_refusal(&self.root, Some(err.to_string()));
        })
    }

    fn prepare_localhost(
        &self,
        first: Option<&StartupMarker>,
    ) -> Result<(StartupMarker, Zeroizing<[u8; 32]>)> {
        let key = elastos_identity::load_existing_device_key(&self.root)
            .context("Runtime cannot read the installed identity. Restore it and restart.")?;
        ensure!(
            elastos_identity::derive_did(&key).1 == self.did,
            "installed identity changed"
        );
        let marker =
            prepare_managed_localhost_files(&self.root, &key, first, || self.ensure_roots())?;
        if matches!(marker, StartupMarker::Checked(MarkerPlan::Keep)) {
            // A matching read confirms our own write but cannot grant a new one.
            self.require_roots()?;
            if matches!(first, Some(StartupMarker::Published)) {
                return Ok((StartupMarker::Published, key));
            }
        }
        Ok((marker, key))
    }

    fn require_roots(&self) -> Result<()> {
        for name in LOCALHOST_ENCRYPTED_ROOTS {
            ensure!(
                self.root
                    .join(name)
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir()),
                "{name} is unavailable. Restore the folder and restart."
            );
        }
        Ok(())
    }

    fn ensure_roots(&self) -> Result<()> {
        elastos_common::localhost::ensure_file_backed_roots(&self.root)
            .context("Runtime cannot prepare local app folders. Check permissions and restart.")?;
        self.require_roots()
    }

    pub(super) fn verify_roots(&self, marker: StartupMarker) -> Result<LocalRoots> {
        use StartupMarker::{Checked, Deferred, Published};
        let plan = match marker {
            Published => {
                self.require_roots()?;
                MarkerPlan::Write
            }
            Checked(MarkerPlan::Write) | Deferred(MarkerPlan::Write) => {
                self.ensure_roots().inspect_err(|err| {
                    local_apps::set_local_apps_refusal(&self.root, Some(err.to_string()))
                })?;
                MarkerPlan::Write
            }
            Checked(MarkerPlan::Keep) => {
                self.require_roots()?;
                MarkerPlan::Keep
            }
            Deferred(MarkerPlan::Mismatch) => return Ok(LocalRoots::Deferred),
            Checked(MarkerPlan::Mismatch) | Deferred(MarkerPlan::Keep) => {
                anyhow::bail!("Local app files changed during startup. Restart Home.")
            }
        };
        gateway_cmd::verify_ready_after_prepare(&self.root)?;
        if matches!(plan, MarkerPlan::Keep) {
            local_apps::set_local_apps_refusal(&self.root, None);
        }
        Ok(LocalRoots::Ready(plan))
    }
}

async fn checking_registry(root: &Path) -> Result<Arc<ProviderRegistry>> {
    #[cfg(test)]
    if let Some(registry) = super::super::managed_tests::restore_check().await {
        return Ok(registry);
    }
    let registry = Arc::new(ProviderRegistry::new());
    let checking = crate::localhost_file_migration::LOCALHOST_FILES_CHECKING;
    local_apps::set_local_apps_refusal(root, Some(checking.into()));
    provider_claims::register_builtin(
        &registry,
        "localhost",
        Arc::new(local_apps::RefusingLocalhostProvider::new(checking.into())),
    )
    .await?;
    Ok(registry)
}

impl Endpoint {
    #[cfg(test)]
    pub(in crate::server_infra) async fn request_check(
        self,
        home: Peer,
        profile: LocalhostProfile,
        root: &Path,
    ) -> Result<(AdmittedIdentity, Arc<ProviderRegistry>, Option<String>)> {
        self.request_check_within(home, profile, root, Duration::ZERO)
            .await
    }

    /// The first check can wait for another process that is moving files.
    pub(in crate::server_infra) async fn request_check_within(
        self,
        home: Peer,
        profile: LocalhostProfile,
        root: &Path,
        wait: Duration,
    ) -> Result<(AdmittedIdentity, Arc<ProviderRegistry>, Option<String>)> {
        Peer::check_pair(self.peer, home)?;
        // Refuse local requests before Runtime can begin the check.
        let registry = checking_registry(root).await?;
        let (identity, cid) = tokio::task::spawn_blocking(move || {
            self.send(CheckLocalhost { home, profile })?;
            self.receive_within::<LocalhostChecking>(wait)?
                .verify(self.peer, profile)
        })
        .await??;
        Ok((identity, registry, cid))
    }
}

/// Runtime owns the first check's inputs and guard. Only the public
/// selection crosses the socket. Starting a tick is a separate operation.
pub(in crate::server_infra) struct InitialCheck {
    startup: Arc<ManagedStartup>,
    pub host: FileLock,
    pub roots: LocalRoots,
    completed_marker: bool,
    key: Zeroizing<[u8; 32]>,
    pub helper: Option<CheckedExecutable>,
    cid: Option<String>,
    /// The folders and the recovery key are ready for Library's helper.
    pub library: bool,
}

#[cfg(test)]
impl InitialCheck {
    pub(in crate::server_infra) fn owner_did(&self) -> String {
        elastos_identity::derive_did(&self.key).1
    }
}

enum Tick {
    Pending,
    Ready(Option<BridgeProviderConfig>),
}

impl ManagedStartup {
    pub(in crate::server_infra) async fn start_check(
        self,
        addr: &str,
        expected: LocalhostProfile,
    ) -> Result<InitialCheck> {
        let addr = addr.to_owned();
        tokio::task::spawn_blocking(move || self.initial_check(&addr, expected)).await?
    }

    fn initial_check(self, addr: &str, expected: LocalhostProfile) -> Result<InitialCheck> {
        let request = self.endpoint.receive::<CheckLocalhost>()?;
        ensure!(
            request.home == self.endpoint.peer && request.profile == expected,
            "wrong localhost request"
        );
        let role = match expected {
            LocalhostProfile::NoHelper => "gateway",
            LocalhostProfile::CheckedHelper => "serve",
        };
        let prepared = self.prepare_guarded(role, addr)?;
        let (roots, completed_marker, key) = prepared.recheck()?;
        let startup = Arc::new(prepared.startup);
        // Library's helper reads an existing recovery key, so check it first.
        // A deferred check leaves the folders unmade, so Library waits too.
        let library = matches!(expected, LocalhostProfile::CheckedHelper)
            && matches!(roots, LocalRoots::Ready(_))
            && elastos_server::library::prepare_object_helper(&startup.root)
                .inspect_err(|error| tracing::warn!("Library stays off: {error:#}"))
                .is_ok();
        let (helper, helper_cid) = match expected {
            LocalhostProfile::NoHelper => (None, None),
            LocalhostProfile::CheckedHelper => {
                let (path, cid) =
                    binaries::resolve_installed_localhost(&startup.root)?.context(concat!(
                        "Home does not start without localhost-provider. ",
                        "Run `elastos setup --with localhost-provider`."
                    ))?;
                ensure!(
                    path == startup.root.join("bin/localhost-provider"),
                    "unexpected localhost helper"
                );
                let binary = binaries::checked_native_provider_with_data_dir(&startup.root, &path);
                (Some(binary), Some(cid))
            }
        };
        let check = InitialCheck {
            startup: startup.clone(),
            host: prepared.host,
            roots,
            completed_marker,
            key,
            helper,
            cid: helper_cid.clone(),
            library,
        };
        startup.endpoint.send(LocalhostChecking {
            runtime: startup.runtime,
            did: startup.did.clone(),
            helper_cid,
        })?;
        Ok(check)
    }

    fn reload(&self) -> Result<Zeroizing<[u8; 32]>> {
        #[cfg(test)]
        if std::env::var_os("ELASTOS_TEST_RESTORE_CREATING_RELOAD").is_some() {
            return elastos_identity::load_or_create_device_key(&self.root);
        }
        elastos_identity::load_existing_device_key(&self.root)
    }

    fn tick(
        &self,
        first: Option<Zeroizing<[u8; 32]>>,
        completed_marker: bool,
        needs_helper: bool,
    ) -> Result<Tick> {
        let key = match first {
            Some(key) => key,
            None => self.reload()?,
        };
        ensure!(
            elastos_identity::derive_did(&key).1 == self.did,
            "installed identity changed"
        );
        let prepare = || self.ensure_roots();
        let prepare_roots: Option<&dyn Fn() -> Result<()>> = if completed_marker {
            None
        } else {
            Some(&prepare)
        };
        let result = migrated_localhost_config(&self.root, &key, prepare_roots, needs_helper);
        drop(key);
        // The configuration wipes its key on drop, also when the roots fail.
        let (plan, config) = match result {
            Err(err) if err.to_string() == LOCALHOST_FILES_PENDING_UPDATE => {
                return Ok(Tick::Pending)
            }
            other => other?,
        };
        self.verify_roots(StartupMarker::after_migration(plan))?;
        Ok(Tick::Ready(config))
    }
}

const VERIFY_FAILED: &str = "Runtime could not verify local app files. Restore the installed identity and folders, then restart Home.";

// None means local apps are on. After shutdown the claim is gone.
fn record_stop(root: &Path, result: Result<()>) -> Result<()> {
    let status = if result.is_ok() {
        "The local file service stopped normally."
    } else {
        VERIFY_FAILED
    };
    local_apps::set_local_apps_refusal(root, Some(status.into()));
    result
}

impl Endpoint {
    fn events(self) -> Result<UnixStream> {
        self.stream.set_nonblocking(true)?;
        Ok(UnixStream::from_std(self.stream)?)
    }

    #[cfg(test)]
    pub(in crate::server_infra) async fn follow_check(
        self,
        home: Peer,
        root: &Path,
        registry: &ProviderRegistry,
    ) -> Result<()> {
        self.follow_profile(home, root, registry, LocalhostProfile::NoHelper)
            .await
    }

    pub(in crate::server_infra) async fn follow_profile(
        self,
        home: Peer,
        root: &Path,
        registry: &ProviderRegistry,
        profile: LocalhostProfile,
    ) -> Result<()> {
        Peer::check_pair(self.peer, home)?;
        let expected = self.peer;
        let mut events = self.events()?;
        let mut pending = false;
        loop {
            let next = async {
                let len = events.read_u8().await?;
                let mut data = vec![0; len as usize];
                events.read_exact(&mut data).await?;
                let (runtime, event): (Peer, LocalhostEvent) = serde_json::from_slice(&data)?;
                ensure!(runtime == expected, "wrong localhost event");
                Ok::<_, anyhow::Error>(event)
            }
            .await;
            let sentence = match &next {
                Ok(LocalhostEvent::Pending) if !pending => LOCALHOST_FILES_PENDING_UPDATE,
                Ok(LocalhostEvent::Ready) if profile == LocalhostProfile::CheckedHelper => {
                    let result =
                        super::proxy::publish(events, home, expected, root, registry).await;
                    return record_stop(root, result);
                }
                Ok(LocalhostEvent::Withdraw) if profile == LocalhostProfile::NoHelper => {
                    let owner = provider_claims::ClaimOwner::Builtin("localhost");
                    provider_claims::unregister(registry, &owner, "localhost").await?;
                    local_apps::set_local_apps_refusal(root, None);
                    return Ok(());
                }
                _ => VERIFY_FAILED,
            };
            provider_claims::replace_builtin(
                registry,
                "localhost",
                Arc::new(local_apps::RefusingLocalhostProvider::new(sentence.into())),
            )
            .await?;
            local_apps::set_local_apps_refusal(root, Some(sentence.into()));
            let mut stdout = std::io::stdout();
            let _ = writeln!(stdout, "{}", local_apps::local_apps_health_line(sentence));
            let _ = stdout.flush();
            match next? {
                LocalhostEvent::Pending if !pending => pending = true,
                LocalhostEvent::Refused => return Ok(()),
                _ => anyhow::bail!("unexpected localhost event"),
            }
        }
    }
}

// Runtime keeps the channel open while the selected helper awaits admission.
type HelperInput = (BridgeProviderConfig, UnixStream);
// A delivered refusal leaves Home running. Runtime keeps the guard for
// both outcomes. Only a channel failure ends this generation.
type TickOutcome = Result<Option<HelperInput>>;

impl InitialCheck {
    pub(in crate::server_infra) async fn run_ticks(
        self,
        channel: Endpoint,
    ) -> Result<(FileLock, TickOutcome)> {
        let startup = self.startup;
        Peer::check_pair(startup.runtime, channel.peer)?;
        let mut events = channel.events()?;
        let needs_helper = self.helper.is_some();
        let mut first = Some(self.key);
        loop {
            let owner = startup.clone();
            let initial = first.is_some();
            let input = first.take();
            let result = tokio::task::spawn_blocking(move || {
                owner.tick(input, self.completed_marker, needs_helper)
            })
            .await
            .context("localhost check stopped")
            .and_then(|r| r);
            match result {
                Ok(Tick::Ready(Some(config))) => {
                    return Ok((self.host, Ok(Some((config, events)))))
                }
                Ok(Tick::Ready(None)) => {
                    send_event(&mut events, startup.runtime, LocalhostEvent::Withdraw).await?;
                    local_apps::set_local_apps_refusal(&startup.root, None);
                    return Ok((self.host, Ok(None)));
                }
                Err(err) => {
                    local_apps::set_local_apps_refusal(&startup.root, Some(VERIFY_FAILED.into()));
                    if send_event(&mut events, startup.runtime, LocalhostEvent::Refused)
                        .await
                        .is_err()
                    {
                        // Preserve the original check failure on disconnect.
                        return Err(err);
                    }
                    return Ok((self.host, Err(err)));
                }
                Ok(Tick::Pending) if initial => {
                    send_event(&mut events, startup.runtime, LocalhostEvent::Pending).await?
                }
                Ok(Tick::Pending) => {}
            }
            tokio::select! {
                _ = events.read_u8() => anyhow::bail!("localhost channel closed or unexpected input"),
                _ = tokio::time::sleep(super::super::LOCALHOST_UPDATE_TICK) => {}
            }
        }
    }
}

async fn send_event(events: &mut UnixStream, runtime: Peer, event: LocalhostEvent) -> Result<()> {
    let data = serde_json::to_vec(&(runtime, event))?;
    events.write_u8(data.len().try_into()?).await?;
    Ok(events.write_all(&data).await?)
}

use super::proxy::FRAME;
use elastos_runtime::provider::ProviderBridge;

impl InitialCheck {
    pub(in crate::server_infra) async fn serve_localhost(
        self,
        channel: Endpoint,
    ) -> Result<(FileLock, Result<()>)> {
        let startup = self.startup.clone();
        let cid = self
            .cid
            .clone()
            .context("localhost helper was not selected")?;
        let (host, input) = self.run_ticks(channel).await?;
        // Home already has a delivered refusal. Keep the guard with it.
        let (config, mut events) = match input {
            Ok(input) => input.context("missing localhost configuration")?,
            Err(err) => return Ok((host, Err(err))),
        };
        #[cfg(test)]
        if std::env::var_os("ELASTOS_TEST_RESTORE_HOME_SPAWN").is_some() {
            drop(config);
            events.write_u8(0).await?;
            return Ok((host, Ok(())));
        }
        let root = &startup.root;
        local_apps::set_local_apps_refusal(root, Some(local_apps::LOCAL_APPS_CHECKING.into()));
        let start = async {
            // Re-admit after rollback clears, pinning the bytes Home was
            // told to expect. Keep the signed release read off the executor.
            let dir = root.clone();
            let helper = tokio::task::spawn_blocking(move || {
                let path = dir.join("bin/localhost-provider");
                let fresh = elastos_server::setup::verify_installed_component_start(
                    &dir,
                    "localhost-provider",
                    &path,
                )?;
                // The row can name SHA-512 or use capitals, so compare the bytes.
                fresh.signed_checksum()?;
                ensure!(
                    format!("sha256:{}", fresh.held_content_sha256()) == cid,
                    "localhost selection changed"
                );
                let pin = CheckedExecutable::pinned(&path, &cid).map_err(anyhow::Error::msg)?;
                Ok::<_, anyhow::Error>(pin.with_home_data_dir(&dir))
            })
            .await??;
            spawn_localhost(&helper, root, config).await
        }
        .await;
        let bridge = match start {
            Ok(bridge) => bridge,
            Err(err) => {
                local_apps::set_local_apps_refusal(root, Some(VERIFY_FAILED.into()));
                if send_event(&mut events, startup.runtime, LocalhostEvent::Refused)
                    .await
                    .is_err()
                {
                    return Err(err);
                }
                return Ok((host, Err(err)));
            }
        };
        serve_helper(
            events,
            startup.endpoint.peer,
            startup.runtime,
            root,
            &bridge,
            FRAME,
        )
        .await?;
        Ok((host, Ok(())))
    }
}

async fn spawn_localhost(
    helper: &CheckedExecutable,
    root: &Path,
    mut config: BridgeProviderConfig,
) -> Result<Arc<ProviderBridge>> {
    // The helper and its fence both take this list, so no link inside a
    // served folder leads to another one.
    config.allowed_paths = super::proxy::HOME_ROOTS.map(String::from).to_vec();
    ensure!(
        config.encryption_key.len() == 64
            && config.encryption_key.bytes().all(|b| b.is_ascii_hexdigit()),
        "localhost file encryption key must contain exactly 64 hexadecimal characters"
    );
    super::super::spawn_allow_listed_provider("localhost-provider", helper, root, config)
        .await
        .map_err(anyhow::Error::from)
}

async fn serve_helper(
    mut events: UnixStream,
    home: Peer,
    runtime: Peer,
    root: &Path,
    bridge: &ProviderBridge,
    frame_limit: u64,
) -> Result<()> {
    let serving = async {
        send_event(&mut events, runtime, LocalhostEvent::Ready).await?;
        super::proxy::serve(events, home, runtime, root, bridge, frame_limit).await
    };
    let result = tokio::select! {
        result = serving => result,
        Some(_) = bridge.exited() => Err(anyhow::anyhow!("localhost helper exited")),
    };
    // Stop and reap even on channel loss. The exit watcher no longer
    // competes with shutdown for the child's status.
    let shutdown = bridge.shutdown().await.map_err(anyhow::Error::from);
    let stopped = match result {
        Ok(output) => super::proxy::reply_shutdown(output, runtime, shutdown).await,
        Err(error) => Err(error),
    };
    record_stop(root, stopped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_infra::managed_tests::{typed_localhost_calls, HOME, LIMIT, RUNTIME};
    use tokio::io::{self, AsyncBufReadExt, BufReader};

    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering::SeqCst};

    // Observe only the fixture's original allocation, before System frees it.
    struct KeyProbe;
    #[global_allocator]
    static ALLOCATOR: KeyProbe = KeyProbe;
    static WATCHED: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
    static WIPED: AtomicBool = AtomicBool::new(false);

    // SAFETY: System owns all allocations. The probe neither allocates nor
    // panics, and only the test below registers a live, initialized 64-byte key.
    unsafe impl GlobalAlloc for KeyProbe {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            if layout.size() >= 64 && WATCHED.load(SeqCst) == ptr {
                WATCHED.store(std::ptr::null_mut(), SeqCst);
                let bytes = unsafe { std::slice::from_raw_parts(ptr, 64) };
                WIPED.store(bytes == [0; 64], SeqCst);
            }
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    // Another process holds the file lock for longer than one socket wait.
    // Home must outlast that while Runtime is alive and working.
    #[tokio::test]
    async fn home_waits_for_a_runtime_that_waits_for_the_file_lock() {
        for wait in [Duration::ZERO, LIMIT] {
            let runtime = tempfile::tempdir().unwrap();
            let home = tempfile::tempdir().unwrap();
            let root = runtime.path();
            let did = crate::server_infra::managed_tests::start_install(root);
            // Only a fresh install moves files inside the first check. With app
            // folders present that work waits, and no lock would be taken.
            for name in LOCALHOST_ENCRYPTED_ROOTS {
                let folder = root.join(name);
                if folder.exists() {
                    std::fs::remove_dir_all(folder).unwrap();
                }
            }
            let lock =
                std::fs::File::create(root.join("identity/localhost-file-key.lock")).unwrap();
            lock.try_lock().unwrap();
            let (stream, peer) = std::os::unix::net::UnixStream::pair().unwrap();
            peer.set_read_timeout(Some(Duration::from_millis(50)))
                .unwrap();
            let startup = crate::server_infra::managed_tests::admit(root, &did, stream).unwrap();
            let client = Endpoint {
                peer: RUNTIME,
                stream: peer,
            };
            let release = async {
                tokio::time::sleep(Duration::from_millis(400)).await;
                lock.unlock().unwrap();
            };
            let profile = LocalhostProfile::CheckedHelper;
            let (check, answer, ()) = tokio::time::timeout(LIMIT, async {
                tokio::join!(
                    startup.start_check("fixture", profile),
                    client.request_check_within(HOME, profile, home.path(), wait),
                    release
                )
            })
            .await
            .unwrap();
            // The first case is the old behaviour: one socket wait ends Home.
            assert_eq!(answer.is_err(), wait.is_zero());
            if let Ok((identity, ..)) = answer {
                assert_eq!(identity.did(), did);
                check.unwrap();
            }
        }
    }

    // A lock that is never released must not keep the next start out as well.
    #[tokio::test]
    async fn runtime_gives_back_the_host_lock_when_the_file_lock_stays_taken() {
        let runtime = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let root = runtime.path();
        let did = crate::server_infra::managed_tests::start_install(root);
        for name in LOCALHOST_ENCRYPTED_ROOTS {
            let folder = root.join(name);
            if folder.exists() {
                std::fs::remove_dir_all(folder).unwrap();
            }
        }
        let lock = std::fs::File::create(root.join("identity/localhost-file-key.lock")).unwrap();
        lock.try_lock().unwrap();
        let (stream, peer) = std::os::unix::net::UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let startup = crate::server_infra::managed_tests::admit(root, &did, stream).unwrap();
        let client = Endpoint {
            peer: RUNTIME,
            stream: peer,
        };
        let profile = LocalhostProfile::CheckedHelper;
        let (check, answer) = tokio::time::timeout(LIMIT, async {
            tokio::join!(
                startup.start_check("fixture", profile),
                client.request_check_within(HOME, profile, home.path(), LIMIT)
            )
        })
        .await
        .expect("Runtime still waits for the file lock");
        assert!(check.is_err());
        assert!(answer.is_err());
        assert!(elastos_server::host_lock::active_host_process(root)
            .unwrap()
            .is_none());
        drop(lock);
    }

    #[test]
    fn a_trickled_answer_ends_at_the_deadline() {
        use std::io::Write;
        let (stream, mut sender) = std::os::unix::net::UnixStream::pair().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let writer = std::thread::spawn(move || {
            // Each byte arrives well inside one socket limit.
            while sender.write_all(b" ").is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let started = std::time::Instant::now();
        let endpoint = Endpoint {
            peer: RUNTIME,
            stream,
        };
        let error = endpoint
            .receive_within::<LocalhostChecking>(Duration::from_millis(300))
            .err()
            .unwrap();
        assert!(error.to_string().contains("in time"), "{error:#}");
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(endpoint);
        writer.join().unwrap();
    }

    async fn failed_spawn(root: &Path, config: BridgeProviderConfig) -> String {
        let helper = CheckedExecutable::refused(
            &root.join("bin/localhost-provider"),
            "fixture refusal".into(),
        );
        let Err(err) = spawn_localhost(&helper, root, config).await else {
            panic!("unexpected localhost start")
        };
        err.to_string()
    }

    #[tokio::test]
    async fn localhost_spawn_rejects_wrong_file_key_lengths_before_admission() {
        let root = tempfile::tempdir().unwrap();
        for key in [
            String::new(),
            "a".repeat(63),
            "a".repeat(65),
            "é".repeat(32),
            "g".repeat(64),
        ] {
            let mut config = BridgeProviderConfig::default();
            config.encryption_key.push_str(&key);
            assert_eq!(
                failed_spawn(root.path(), config).await,
                "localhost file encryption key must contain exactly 64 hexadecimal characters"
            );
        }
    }

    #[tokio::test]
    async fn localhost_spawn_wipes_the_moved_key_on_failure() {
        let root = tempfile::tempdir().unwrap();
        crate::server_infra::managed_tests::start_install(root.path());
        let key = elastos_identity::load_existing_device_key(root.path()).unwrap();
        let prepare = || {
            elastos_common::localhost::ensure_file_backed_roots(root.path())?;
            Ok(())
        };
        let (_, config) =
            migrated_localhost_config(root.path(), &key, Some(&prepare), true).unwrap();
        let config = config.unwrap();
        assert_eq!(config.encryption_key.len(), 64);
        WATCHED.store(config.encryption_key.as_ptr().cast_mut(), SeqCst);
        // The signed release passes admission. Executable preparation fails
        // inside the bridge, after ownership has crossed both spawn calls.
        assert_eq!(failed_spawn(root.path(), config).await, "fixture refusal");
        assert!(WATCHED.load(SeqCst).is_null(), "key allocation still held");
        assert!(WIPED.load(SeqCst), "file key released without wiping");
    }

    #[derive(PartialEq)]
    enum Session {
        Clean,
        Conflict,
        FileErrors,
        SchemaMismatch,
        Replaced,
        ShutdownError,
    }

    async fn check_file_errors(registry: &ProviderRegistry) {
        use elastos_runtime::provider::{ProviderError, ResourceAction, ResourceRequest};

        let claim = registry.get("localhost").await.unwrap();
        let read = ResourceRequest {
            uri: "localhost://Public/missing".into(),
            _scheme: "localhost".into(),
            path: "Public/missing".into(),
            _capsule_id: "fixture".into(),
            action: ResourceAction::Read,
            content: None,
            recursive: false,
        };
        let missing = claim.handle(read.clone()).await.unwrap_err();
        assert!(
            matches!(missing, ProviderError::NotFound(ref s) if s == "not found"),
            "{missing:?}"
        );
        let denied = claim.handle(read.clone()).await.unwrap_err();
        assert!(
            matches!(denied, ProviderError::PermissionDenied(ref s) if s == "Permission denied"),
            "{denied:?}"
        );
        let other = claim.handle(read).await.unwrap_err();
        assert!(
            matches!(other, ProviderError::Provider(ref s) if s == "[read_failed] Local file operation failed."),
            "{other:?}"
        );
    }

    async fn session(case: Session) -> (String, String) {
        let conflict = case == Session::Conflict;
        let failed = conflict || case == Session::ShutdownError;
        let home = tempfile::tempdir().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        let registry = checking_registry(home.path()).await.unwrap();
        if conflict {
            let held = registry.get("localhost").await.unwrap();
            let owner = provider_claims::ClaimOwner::Builtin("localhost");
            provider_claims::unregister(&registry, &owner, "localhost")
                .await
                .unwrap();
            provider_claims::register_builtin(&registry, "other", held)
                .await
                .unwrap();
        }
        let (stream, peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let channel = Endpoint {
            peer: RUNTIME,
            stream,
        };
        let events = Endpoint {
            peer: HOME,
            stream: peer,
        }
        .events()
        .unwrap();
        let (transport, mut helper) = io::duplex(1024);
        let (reader, writer) = io::split(transport);
        let bridge = ProviderBridge::from_io(BufReader::new(reader), writer);
        if case == Session::FileErrors {
            for message in [
                "No such file or directory",
                "Permission denied",
                "I/O error",
            ] {
                let reply = serde_json::json!({
                    "status": "error", "code": "read_failed", "message": format!("{message}: /private/root")
                });
                helper
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
        }
        if case == Session::SchemaMismatch {
            let reply = serde_json::json!({"status":"ok", "data":{"content":b"original bytes"}});
            helper
                .write_all(format!("{reply}\n").as_bytes())
                .await
                .unwrap();
        }
        if case != Session::ShutdownError {
            helper.write_all(b"{\"status\":\"ok\"}\n").await.unwrap();
        }
        let follow = channel.follow_profile(
            HOME,
            home.path(),
            &registry,
            LocalhostProfile::CheckedHelper,
        );
        let serve = serve_helper(events, HOME, RUNTIME, runtime.path(), &bridge, FRAME);
        let close = async {
            if !conflict {
                assert_eq!(
                    local_apps::await_local_apps_decision(home.path()).await,
                    None
                );
                if case == Session::FileErrors {
                    check_file_errors(&registry).await;
                }
                if case == Session::SchemaMismatch {
                    typed_localhost_calls(&registry).await;
                }
                let claim = registry.get("localhost").await.unwrap();
                if case == Session::Replaced {
                    let owner = provider_claims::ClaimOwner::Builtin("localhost");
                    provider_claims::unregister(&registry, &owner, "localhost")
                        .await
                        .unwrap();
                    provider_claims::register_builtin(&registry, "other", claim.clone())
                        .await
                        .unwrap();
                }
                let stop = claim.shutdown();
                tokio::pin!(stop);
                if case == Session::ShutdownError {
                    let mut requests = BufReader::new(&mut helper).lines();
                    let request = tokio::select! {
                        result = &mut stop => panic!("Home finished before the helper replied: {result:?}"),
                        line = requests.next_line() => line.unwrap().unwrap(),
                    };
                    assert_eq!(request, r#"{"op":"shutdown"}"#);
                    let reply =
                        b"{\"status\":\"error\",\"code\":\"stop\",\"message\":\"/private/root\"}\n";
                    helper.write_all(reply).await.unwrap();
                    let error = stop.await.unwrap_err().to_string();
                    assert!(error.contains("shutdown_failed"), "{error}");
                    assert!(!error.contains("/private/root"));
                } else {
                    stop.await.unwrap();
                }
            }
        };
        let (published, served, ()) =
            tokio::time::timeout(LIMIT, async { tokio::join!(follow, serve, close) })
                .await
                .unwrap();
        assert_eq!(published.is_err(), failed, "{published:?}");
        assert_eq!(served.is_err(), failed, "{served:?}");
        assert_eq!(
            registry.get("localhost").await.is_some(),
            conflict || case == Session::Replaced
        );
        (
            local_apps::local_apps_refusal(home.path()).unwrap(),
            local_apps::local_apps_refusal(runtime.path()).unwrap(),
        )
    }

    #[tokio::test]
    async fn localhost_schema_mismatch_is_logged_and_recoverable() {
        let warning = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_writer(std::sync::Mutex::new(warning.reopen().unwrap()))
            .finish();
        let _guard = crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);
        session(Session::SchemaMismatch).await;
        let log = std::fs::read_to_string(warning.path()).unwrap();
        assert!(log.contains("LocalhostCall schema mismatch"), "{log}");
        assert!(!log.contains("private-fixture") && !log.contains("new_field"));
    }

    async fn acknowledge(home: &mut UnixStream) {
        let mut ready = vec![0; home.read_u8().await.unwrap() as usize];
        home.read_exact(&mut ready).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<(Peer, LocalhostEvent)>(&ready).unwrap(),
            (RUNTIME, LocalhostEvent::Ready)
        );
        let ack = serde_json::to_vec(&HOME).unwrap();
        home.write_u8(ack.len() as u8).await.unwrap();
        home.write_all(&ack).await.unwrap();
    }

    async fn expect_shutdown(mut helper: BufReader<io::DuplexStream>) {
        let mut line = String::new();
        helper.read_line(&mut line).await.unwrap();
        assert_eq!(line.trim(), r#"{"op":"shutdown"}"#);
        helper
            .get_mut()
            .write_all(b"{\"status\":\"ok\"}\n")
            .await
            .unwrap();
    }

    async fn frame_failure(reply: Option<serde_json::Value>) -> String {
        use serde_json::json;

        let root = tempfile::tempdir().unwrap();
        let (mut home, events) = UnixStream::pair().unwrap();
        let (transport, helper) = io::duplex(1024);
        let (reader, writer) = io::split(transport);
        let bridge = ProviderBridge::from_io(BufReader::new(reader), writer);
        let write = json!({
            "op":"write", "path":"Public/file", "token":"fixture",
            "content":[0, 127, 255], "append":true
        });
        let mut request = serde_json::to_vec(&(HOME, &write)).unwrap();
        // The newline puts the selected frame exactly one byte over the limit.
        let limit = match &reply {
            None => request.len(),
            Some(value) => {
                let size = serde_json::to_vec(&(RUNTIME, value)).unwrap().len();
                assert!(request.len() < size);
                request.resize(size - 1, b' ');
                size
            }
        };
        request.push(b'\n');
        let serve = serve_helper(events, HOME, RUNTIME, root.path(), &bridge, limit as u64);
        let client = async {
            acknowledge(&mut home).await;
            home.write_all(&request).await.unwrap();
            assert_eq!(
                home.read(&mut [0]).await.unwrap(),
                0,
                "expected EOF before any reply"
            );
        };
        let provider = async {
            let mut helper = BufReader::new(helper);
            if let Some(reply) = reply {
                let mut line = String::new();
                helper.read_line(&mut line).await.unwrap();
                assert_eq!(
                    serde_json::from_str::<serde_json::Value>(&line).unwrap(),
                    write
                );
                helper
                    .get_mut()
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
            }
            expect_shutdown(helper).await;
        };
        let (result, (), ()) =
            tokio::time::timeout(LIMIT, async { tokio::join!(serve, client, provider) })
                .await
                .unwrap();
        result.unwrap_err().to_string()
    }

    #[tokio::test]
    async fn localhost_oversized_request_closes_channel_and_stops_helper() {
        assert_eq!(frame_failure(None).await, "incomplete localhost frame");
    }

    #[tokio::test]
    async fn localhost_oversized_reply_closes_channel_before_writing() {
        let reply = serde_json::json!({"status":"ok", "data":"x".repeat(128)});
        assert_eq!(
            frame_failure(Some(reply)).await,
            "oversized localhost frame"
        );
    }

    async fn malformed_call_then_close(wrong_peer: bool) -> String {
        let root = tempfile::tempdir().unwrap();
        let (mut home, events) = UnixStream::pair().unwrap();
        let (transport, helper) = io::duplex(1024);
        let (reader, writer) = io::split(transport);
        let bridge = ProviderBridge::from_io(BufReader::new(reader), writer);
        let serve = serve_helper(events, HOME, RUNTIME, root.path(), &bridge, FRAME);
        let client = async {
            acknowledge(&mut home).await;
            let mut home = BufReader::new(home);
            let bad = serde_json::json!({"op":"read", "path":false});
            let request = serde_json::json!([HOME, bad]);
            home.get_mut()
                .write_all(format!("{request}\n").as_bytes())
                .await
                .unwrap();
            let mut line = String::new();
            home.read_line(&mut line).await.unwrap();
            let (peer, error): (Peer, serde_json::Value) = serde_json::from_str(&line).unwrap();
            assert_eq!(peer, RUNTIME);
            assert_eq!(error["code"], "localhost_schema_mismatch");
            if wrong_peer {
                let request = serde_json::json!([RUNTIME, bad]);
                home.get_mut()
                    .write_all(format!("{request}\n").as_bytes())
                    .await
                    .unwrap();
            }
            drop(home);
            // Neither request reaches the helper. Runtime owns its final stop.
            expect_shutdown(BufReader::new(helper)).await;
        };
        let (result, ()) = tokio::time::timeout(LIMIT, async { tokio::join!(serve, client) })
            .await
            .unwrap();
        result.unwrap_err().to_string()
    }

    #[tokio::test]
    async fn localhost_runtime_refuses_schema_drift_only_for_the_bound_home() {
        assert_eq!(
            malformed_call_then_close(true).await,
            "wrong localhost request"
        );
    }

    #[tokio::test]
    async fn localhost_disconnect_after_schema_refusal_stops_the_helper() {
        assert_eq!(
            malformed_call_then_close(false).await,
            "incomplete localhost frame"
        );
    }

    #[tokio::test]
    async fn localhost_withdrawal_conflict_preserves_the_serving_result() {
        let (home, runtime) = session(Session::Replaced).await;
        assert_eq!(home, "The local file service stopped normally.");
        assert_eq!(runtime, home);
    }

    #[tokio::test]
    async fn localhost_handle_preserves_path_free_file_errors() {
        session(Session::FileErrors).await;
    }

    #[tokio::test]
    async fn localhost_shutdown_waits_for_helper_and_reports_failure() {
        let (home, runtime) = session(Session::ShutdownError).await;
        assert_eq!(home, VERIFY_FAILED);
        assert_eq!(runtime, home);
    }

    #[tokio::test]
    async fn localhost_shutdown_records_a_clean_stop() {
        let (home, runtime) = session(Session::Clean).await;
        assert_eq!(home, "The local file service stopped normally.");
        assert_eq!(runtime, home);
    }

    #[tokio::test]
    async fn localhost_failed_publication_keeps_the_verification_failure() {
        let (home, runtime) = session(Session::Conflict).await;
        assert_eq!(home, VERIFY_FAILED);
        assert_eq!(runtime, home);
    }
}
