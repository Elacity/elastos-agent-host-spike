//! Runtime holds the keys and starts first. It admits the installed identity,
//! then starts the browser-facing Home process with one inherited stream per
//! operation. Home receives only the public identity and opens no key file.
use super::managed::{
    self, localhost::InitialCheck, Endpoint, LocalRoots, ManagedStartup, VerifiedInstall,
};
use crate::localhost_file_migration::MarkerPlan;
use anyhow::{Context, Result};
use elastos_runtime::{
    capability::CapabilityManager,
    primitives::{audit::AuditLog, metrics::MetricsManager},
    provider::{CapsuleProvider, ProviderRegistry},
};
use elastos_server::{
    api::gateway::GatewayCollaborationContext,
    binaries,
    collaboration_startup::load_and_accept_collaboration_startup_configuration,
    documents::DocumentsProvider,
    gateway_cmd::{serve_managed_home, GatewayControlPlane},
    host_lock::{authorize_host_process_start, FileLock},
    managed::{credentials, AdmittedIdentity, LocalhostProfile, Peer},
    protected_content_runtime::protected_content_enabled,
    provider_claims,
    sources::default_data_dir,
    update_controller::{managed_home_binary, refuse_browser_home_port_in_use, BROWSER_HOME_PORT},
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::oneshot,
    task::{spawn_blocking, JoinSet},
};

mod channel;
pub(crate) mod record;

use channel::Links;

#[derive(Debug)]
struct MissingInstallerIdentity;

impl std::fmt::Display for MissingInstallerIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Managed Home cannot start because the installer did not provide a trusted identity. Ask your administrator to complete setup.")
    }
}

impl std::error::Error for MissingInstallerIdentity {}

/// The launching process becomes the Runtime. The process it starts finds its
/// inherited streams and becomes Home. Neither can resume a legacy start.
pub(crate) async fn enter_managed_home(on_ready: fn(&str), no_open: bool) -> Result<()> {
    let root = default_data_dir();
    if let Some((local, links)) = channel::inherited()? {
        end(Box::pin(run_home(local, links, &root, on_ready)).await);
    }
    Box::pin(run_runtime(&root, no_open)).await
}

/// How long Home waits for a Runtime that is alive but still checking files.
const CHECK_WAIT: Duration = Duration::from_secs(120);

/// Runtime's own limit for the whole first check. It ends before Home's wait.
const CHECK_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 110 });

const SLOW_CHECK: &str = "Runtime could not finish checking local files in time. Close other ElastOS programs, then open Home again.";

/// End the process here, not through `main`. A step can still wait for a lock
/// that another program keeps, and `main` would wait for that step. The end of
/// the process frees every lock it holds, so the next start is not blocked.
fn end(result: Result<()>) -> ! {
    if let Err(error) = &result {
        eprintln!("Error: {error:?}");
    }
    std::process::exit(result.is_err().into())
}

fn home_addr() -> String {
    format!("localhost:{BROWSER_HOME_PORT}")
}

async fn run_runtime(root: &Path, no_open: bool) -> Result<()> {
    let record = record::load(root)?.context(MissingInstallerIdentity)?;
    managed_home_binary(root)?;
    authorize_host_process_start(root)?;
    refuse_browser_home_port_in_use(root, BROWSER_HOME_PORT)?;
    // Take the signals before Home exists, so a stop always reaches it.
    let mut stop = StopSignals::new()?;
    let (runtime, home) = channel::generation(record.install)?;
    let (links, inherited) = channel::pairs(runtime, home)?;
    let install = VerifiedInstall {
        id: record.install,
        root,
        did: &record.did,
    };
    // Custody comes first. Without the installed key no Home process starts.
    // This read can also meet a lock that another program keeps.
    let data = root.to_owned();
    let starting = async {
        let admitted = admit(runtime, links, install).await?;
        // Checking and copying the program blocks, so it gets its own thread.
        let started =
            spawn_blocking(move || channel::spawn_home(&data, no_open, home, inherited)).await??;
        Ok::<_, anyhow::Error>((admitted, started))
    };
    let starting = tokio::time::timeout(CHECK_LIMIT, starting);
    let (admitted, (child, program)) = tokio::select! {
        started = starting => match started {
            Ok(started) => started?,
            Err(_) => end(Err(anyhow::anyhow!(SLOW_CHECK))),
        },
        () = stop.next() => end(Ok(())),
    };
    let result = supervise(admitted, child, &mut stop, root).await;
    // macOS runs Home from a checked private copy. Remove it before the end.
    drop(program);
    end(result)
}

async fn supervise(
    admitted: Admitted,
    mut child: tokio::process::Child,
    stop: &mut StopSignals,
    root: &Path,
) -> Result<()> {
    // A task of its own, so nothing in it can delay a stop.
    let mut serving = JoinSet::new();
    let root = root.to_owned();
    serving.spawn(async move { serve_home(admitted, &root).await });
    let result = tokio::select! {
        served = serving.join_next() => {
            stop_home(&mut child).await?;
            match served {
                Some(served) => served?.and_then(|()| anyhow::bail!("Runtime stopped serving Home")),
                None => Ok(()),
            }
        }
        status = child.wait() => home_result(status?),
        // Keep serving while Home closes its open requests.
        () = stop.next() => stop_home(&mut child).await,
    };
    // Give the helpers this task started a moment to end with it.
    let _ = tokio::time::timeout(Duration::from_secs(5), serving.shutdown()).await;
    result
}

fn home_result(status: std::process::ExitStatus) -> Result<()> {
    anyhow::ensure!(status.success(), "Home stopped: {status}");
    Ok(())
}

async fn stop_home(child: &mut tokio::process::Child) -> Result<()> {
    if let Some(pid) = child.id() {
        let pid = nix::unistd::Pid::from_raw(pid.try_into()?);
        let _ = nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM);
    }
    if tokio::time::timeout(Duration::from_secs(20), child.wait())
        .await
        .is_err()
    {
        child.kill().await?;
    }
    Ok(())
}

struct StopSignals(tokio::signal::unix::Signal, tokio::signal::unix::Signal);

impl StopSignals {
    fn new() -> Result<Self> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Self(
            signal(SignalKind::interrupt())?,
            signal(SignalKind::terminate())?,
        ))
    }

    async fn next(&mut self) {
        tokio::select! {
            _ = self.0.recv() => (),
            _ = self.1.recv() => (),
        }
    }
}

/// Everything the admitted Runtime serves to this one Home.
struct Admitted {
    check: ManagedStartup,
    decrypt: Option<ManagedStartup>,
    chain: ManagedStartup,
    did: ManagedStartup,
    carrier: ManagedStartup,
    localhost: Endpoint,
    credentials: ManagedStartup,
    // Home reads this stream only to notice that Runtime is gone.
    life: Endpoint,
}

/// Open the installed key and compare it with the installer's record.
async fn admit(local: Peer, links: Links, install: VerifiedInstall<'_>) -> Result<Admitted> {
    links.check_peers(local)?;
    // Runtime waits on this stream between requests. Home's exit ends the wait.
    links.credentials.stream.set_read_timeout(None)?;
    let VerifiedInstall { id, root, did } = install;
    let (root, did) = (root.to_owned(), did.to_owned());
    spawn_blocking(move || {
        let admit = |endpoint| {
            let install = VerifiedInstall {
                id,
                root: &root,
                did: &did,
            };
            ManagedStartup::admit(install, local.generation, local.role, endpoint)
        };
        Ok(Admitted {
            check: admit(links.check)?,
            decrypt: protected_content_enabled(&root)
                .then(|| admit(links.decrypt))
                .transpose()?,
            chain: admit(links.chain)?,
            did: admit(links.did)?,
            carrier: admit(links.carrier)?,
            localhost: links.localhost,
            credentials: admit(links.credentials)?,
            life: links.life,
        })
    })
    .await?
}

/// The checked part of the start. Home can serve pages from here on.
struct Checked {
    check: InitialCheck,
    decrypt: Option<ManagedStartup>,
    localhost: Endpoint,
}

/// Prepare the files under the host guard, answer Home and start the helpers.
async fn check_home(
    check: ManagedStartup,
    decrypt: Option<ManagedStartup>,
    localhost: Endpoint,
    addr: &str,
) -> Result<Checked> {
    let started = check.start_check(addr, LocalhostProfile::CheckedHelper);
    let check = tokio::time::timeout(CHECK_LIMIT, started)
        .await
        .context(SLOW_CHECK)??;
    match &check.roots {
        LocalRoots::Ready(MarkerPlan::Write) => tracing::info!("Local app folders created."),
        LocalRoots::Ready(_) => tracing::info!("Local app folders verified."),
        LocalRoots::Deferred => tracing::info!("Local app folders wait for the update to finish."),
    }
    Ok(Checked {
        check,
        decrypt,
        localhost,
    })
}

impl Checked {
    /// Serve local files until Home closes the stream. Keep the host guard
    /// after a delivered refusal, because Home is still up.
    async fn run(self) -> Result<FileLock> {
        if let Some(decrypt) = self.decrypt {
            // Protected reads stay off without this answer.
            spawn_blocking(move || {
                if let Err(error) = decrypt.serve_decrypt() {
                    tracing::warn!("protected content stays off: {error:#}");
                }
            });
        }
        let (host, outcome) = self.check.serve_localhost(self.localhost).await?;
        if let Err(error) = outcome {
            tracing::warn!("local apps stay off: {error:#}");
        }
        Ok(host)
    }
}

async fn serve_home(admitted: Admitted, root: &Path) -> Result<()> {
    let Admitted {
        check,
        decrypt,
        chain,
        did,
        carrier,
        localhost,
        credentials,
        life,
    } = admitted;
    let checked = check_home(check, decrypt, localhost, &home_addr()).await?;
    let registry = Arc::new(ProviderRegistry::new());
    let audit = Arc::new(AuditLog::new());
    let store = super::serve_capability_store(root).await?;
    let manager = Arc::new(CapabilityManager::load_or_generate(
        root,
        store,
        audit,
        Arc::new(MetricsManager::new()),
    ));
    std::thread::Builder::new()
        .name("passkey-store".into())
        .spawn(move || {
            if let Err(error) = credentials.serve_credentials() {
                tracing::warn!("passkeys stay off: {error:#}");
            }
        })?;
    let optional = |name: &'static str, result: Result<()>| {
        if let Err(error) = result {
            tracing::warn!("{name} stays off: {error:#}");
        }
    };
    let helpers = async {
        tokio::join!(
            async { optional("chain", chain.serve_chain(&registry).await) },
            async { optional("identity helper", did.serve_did(&registry).await) },
            async {
                optional(
                    "messaging",
                    carrier.serve_carrier(registry.clone(), None, manager).await,
                )
            },
        );
    };
    let files = async {
        let _guard = checked.run().await?;
        // The guard lasts as long as this Home does.
        std::future::pending::<Result<()>>().await
    };
    let result = tokio::select! {
        result = files => result,
        () = async { helpers.await; std::future::pending().await } => Ok(()),
    };
    drop(life);
    result
}

/// Hold the stream for this Home's lifetime. Runtime owns the listener, the
/// identity and every message. Home learns only the public state.
async fn follow_messaging(channel: Endpoint, local: Peer, root: &Path) -> Result<()> {
    let data = root.to_owned();
    let config = spawn_blocking(move || load_and_accept_collaboration_startup_configuration(&data))
        .await??;
    if config.community_bootstrap_node_ids().is_empty() {
        let Some(session) = channel.follow_carrier(local).await? else {
            tracing::info!("messaging is unavailable");
            return Ok(());
        };
        tracing::info!(did = ?session.did(), "messaging is up");
        return std::future::pending().await;
    }
    let mut community = channel.follow_collaboration(local).await?;
    let (did, mut joined, _) = community.snapshot().await?;
    loop {
        tracing::info!(did, joined, "Community messaging is up");
        joined = community.next().await?;
    }
}

struct HomeStart {
    local: Peer,
    root: PathBuf,
    registry: Arc<ProviderRegistry>,
    localhost: Endpoint,
    decrypt: Endpoint,
}

/// Wait for the checked answer, then claim only what Runtime serves.
async fn prepare_home(
    local: Peer,
    check: Endpoint,
    decrypt: Endpoint,
    localhost: Endpoint,
    root: &Path,
    wait: Duration,
) -> Result<(HomeStart, AdmittedIdentity)> {
    let (identity, registry, _) = check
        .request_check_within(local, LocalhostProfile::CheckedHelper, root, wait)
        .await?;
    let home = HomeStart {
        local,
        root: root.to_owned(),
        registry,
        localhost,
        decrypt,
    };
    Ok((home, identity))
}

impl HomeStart {
    /// Runtime waits only briefly for Home to take the local files, so a slow
    /// optional helper must not delay that answer. `ready` tells when the
    /// optional helpers are up or have failed.
    async fn follow(self, identity: AdmittedIdentity, ready: oneshot::Sender<()>) -> Result<()> {
        let (local, root, registry) = (self.local, self.root, self.registry);
        let (home, claims, decrypt) = (root.clone(), registry.clone(), self.decrypt);
        let helpers = async move {
            start_helpers(decrypt, local, &home, &identity, &claims).await;
            let _ = ready.send(());
        };
        let files =
            self.localhost
                .follow_profile(local, &root, &registry, LocalhostProfile::CheckedHelper);
        beside(files, helpers).await
    }
}

/// Run `work` on a thread of its own. Checking and copying a helper program
/// never yields, and a task that shares its thread would answer too late.
async fn beside(
    files: impl std::future::Future<Output = Result<()>>,
    work: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<()> {
    let runtime = tokio::runtime::Handle::current();
    let work = spawn_blocking(move || runtime.block_on(work));
    let (files, work) = tokio::join!(files, work);
    work?;
    files
}

/// Home starts without these. Without one, its requests stay refused.
async fn start_helpers(
    decrypt: Endpoint,
    local: Peer,
    root: &Path,
    identity: &AdmittedIdentity,
    registry: &Arc<ProviderRegistry>,
) {
    if protected_content_enabled(root) {
        if let Err(error) = decrypt.register_decrypt_provider(local, registry).await {
            tracing::warn!("protected content stays off: {error:#}");
        }
    }
    // Only Runtime knows whether the folders and the recovery key are ready.
    if identity.library() {
        start_object(root, identity, registry).await;
    }
}

async fn run_home(local: Peer, links: Links, root: &Path, on_ready: fn(&str)) -> Result<()> {
    // This process refuses every key file before opening it.
    elastos_identity::enter_managed_home();
    links.check_peers(local)?;
    let (home, identity) = prepare_home(
        local,
        links.check,
        links.decrypt,
        links.localhost,
        root,
        CHECK_WAIT,
    )
    .await?;
    elastos_identity::install_managed_home_did(identity.did())?;
    let registry = home.registry.clone();
    let runtime = links.credentials.peer;
    let client = credentials::Client::connect(runtime, local, links.credentials.stream)?;
    let plane = GatewayControlPlane {
        provider_registry: registry.clone(),
        approved_provider_runtime: None,
        host_helpers: Vec::new(),
        carrier_service: None,
        collaboration_context: GatewayCollaborationContext {
            credentials: Some(client),
            ..Default::default()
        },
        collaboration_service: None,
    };
    let addr = home_addr();
    let (ready, helpers) = oneshot::channel();
    // One task each: every one of them answers Runtime within a time limit.
    let mut followers = JoinSet::new();
    fn keep(name: &'static str, result: Result<()>) {
        if let Err(error) = result {
            tracing::warn!("{name} stopped: {error:#}");
        }
    }
    followers.spawn(async move { keep("local files", home.follow(identity, ready).await) });
    let claims = registry.clone();
    followers.spawn(async move { keep("chain", links.chain.follow_chain(local, &claims).await) });
    let claims = registry.clone();
    followers.spawn(async move {
        keep(
            "identity helper",
            links.did.follow_did(local, &claims).await,
        )
    });
    let data = root.to_owned();
    followers.spawn(async move {
        keep(
            "messaging",
            follow_messaging(links.carrier, local, &data).await,
        )
    });
    let serve = async {
        let _ = helpers.await;
        super::register_content_plane(&registry, root).await?;
        provider_claims::register_builtin(
            &registry,
            "documents",
            Arc::new(DocumentsProvider::new(
                root.to_owned(),
                Arc::downgrade(&registry),
            )),
        )
        .await?;
        serve_managed_home(&addr, plane, on_ready).await
    };
    let runtime_gone = watch_runtime(links.life, Duration::from_secs(5))?;
    tokio::select! {
        result = serve => result,
        _ = runtime_gone => anyhow::bail!(RUNTIME_GONE),
    }
}

const RUNTIME_GONE: &str = "Runtime stopped, so Home stopped too. Open Home again.";

/// Home must not outlive the process that holds its keys, whatever Home waits
/// for. A thread of its own watches Runtime. After `grace` it ends the process.
fn watch_runtime(life: Endpoint, grace: Duration) -> Result<oneshot::Receiver<()>> {
    let (gone, notice) = oneshot::channel();
    life.stream.set_read_timeout(None)?;
    std::thread::Builder::new()
        .name("runtime-watch".into())
        .spawn(move || {
            // Runtime never writes here. Any end of this read means it is gone.
            let _ = std::io::Read::read(&mut &life.stream, &mut [0]);
            let _ = gone.send(());
            std::thread::sleep(grace);
            end(Err(anyhow::anyhow!(RUNTIME_GONE)));
        })?;
    Ok(notice)
}

/// Home starts the object helper from the admitted public DID. Without the
/// helper, Library requests stay refused and the rest of Home starts.
async fn start_object(root: &Path, identity: &AdmittedIdentity, registry: &ProviderRegistry) {
    const NAME: &str = "object-provider";
    let start = async {
        let Some(path) =
            binaries::resolve_verified_native_provider_binary_with_data_dir(root, NAME)?
        else {
            anyhow::bail!("{NAME} is not installed");
        };
        let helper = binaries::checked_native_provider_with_data_dir(root, &path);
        let bridge = super::spawn_allow_listed_provider(
            NAME,
            &helper,
            root,
            managed::object_config(root, identity)?,
        )
        .await?;
        let claim = CapsuleProvider::with_scheme(bridge.clone(), "object");
        if let Err(error) = registry
            .register_sub_provider("object", Arc::new(claim))
            .await
        {
            bridge.shutdown().await?;
            return Err(error.into());
        }
        Ok::<_, anyhow::Error>(())
    };
    if let Err(error) = start.await {
        tracing::warn!("Library stays off: {error:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_infra::managed_tests::{sign_probe_as, start_install, HOME, LIMIT, RUNTIME};
    use elastos_server::{host_lock::active_host_process, local_apps};
    use std::num::NonZeroU64;

    fn pair() -> (Links, Links) {
        let (runtime, home) = channel::pairs(RUNTIME, HOME).unwrap();
        // A stalled test should not wait for the full production limit.
        for end in runtime.each().into_iter().chain(home.each()) {
            end.stream
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
        }
        (runtime, home)
    }

    fn install<'a>(root: &'a Path, did: &'a str) -> VerifiedInstall<'a> {
        VerifiedInstall {
            id: RUNTIME.install,
            root,
            did,
        }
    }

    // The Runtime and Home halves of a real start, without the gateway.
    async fn runtime(links: Links, install: VerifiedInstall<'_>) -> Result<Checked> {
        let admitted = admit(RUNTIME, links, install).await?;
        check_home(
            admitted.check,
            admitted.decrypt,
            admitted.localhost,
            "fixture",
        )
        .await
    }

    async fn home(
        links: Links,
        root: &Path,
        wait: Duration,
    ) -> Result<(HomeStart, AdmittedIdentity)> {
        links.check_peers(HOME)?;
        prepare_home(
            HOME,
            links.check,
            links.decrypt,
            links.localhost,
            root,
            wait,
        )
        .await
    }

    #[tokio::test]
    async fn stalled_home_request_has_bounded_socket_io() {
        let limit = Some(Duration::from_secs(5));
        let (runtime, theirs) = channel::pairs(RUNTIME, HOME).unwrap();
        for end in runtime.each().into_iter().chain(theirs.each()) {
            assert_eq!(end.stream.read_timeout().unwrap(), limit);
            assert_eq!(end.stream.write_timeout().unwrap(), limit);
        }
        let root = tempfile::tempdir().unwrap();
        let (_runtime, links) = pair();
        // The blocking read must leave this one-thread executor free.
        let mut request = std::pin::pin!(home(links, root.path(), Duration::ZERO));
        assert!(futures_util::poll!(&mut request).is_pending());
        let error = request.await.err().unwrap();
        use std::io::ErrorKind::{TimedOut, WouldBlock};
        assert!(matches!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            TimedOut | WouldBlock
        ));
    }

    #[tokio::test]
    async fn runtime_requires_matching_peers_before_it_reads_the_key() {
        let root = tempfile::tempdir().unwrap();
        // A wrong peer on any one stream stops Runtime before it reads the key.
        for wrong in 0..pair().0.each().len() {
            let (mut links, _home) = pair();
            links.each_mut()[wrong].peer.install = NonZeroU64::new(2).unwrap();
            let error = admit(RUNTIME, links, install(root.path(), ""))
                .await
                .err()
                .unwrap();
            assert_eq!(error.to_string(), "wrong Home peer");
            assert_eq!(root.path().read_dir().unwrap().count(), 0);
        }
    }

    #[tokio::test]
    async fn runtime_without_custody_refuses_before_home_is_answered() {
        let runtime_root = tempfile::tempdir().unwrap();
        let home_root = tempfile::tempdir().unwrap();
        let root = runtime_root.path();
        let did = start_install(root);
        std::fs::remove_file(root.join("identity/device.key")).unwrap();
        let (ours, theirs) = pair();
        let (authority, peer) = tokio::join!(
            runtime(ours, install(root, &did)),
            home(theirs, home_root.path(), LIMIT)
        );
        assert!(authority.is_err());
        assert!(peer.is_err());
        assert!(active_host_process(root).unwrap().is_none());
        assert!(!root.join("identity/device.key").exists());
        assert!(!home_root.path().join("identity").exists());
    }

    #[tokio::test]
    async fn launcher_keeps_runtime_guard_and_names_home_owner() {
        let temp = tempfile::tempdir().unwrap();
        let home_root = tempfile::tempdir().unwrap();
        let root = temp.path();
        let did = start_install(root);
        let (ours, theirs) = pair();
        let (authority, peer) = tokio::join!(
            runtime(ours, install(root, &did)),
            home(theirs, home_root.path(), LIMIT)
        );
        let authority = authority.unwrap();
        assert!(matches!(
            authority.check.roots,
            LocalRoots::Ready(MarkerPlan::Write)
        ));
        let (peer, identity) = peer.unwrap();
        assert_eq!(identity.did(), did);
        assert!(active_host_process(root).unwrap().is_some());
        // Home has no key file. Its local files come from the Runtime's helper.
        assert!(!home_root.path().join("identity").exists());
        let registry = peer.registry.clone();
        let session = async {
            #[cfg(target_os = "linux")]
            crate::server_infra::managed_tests::record_parent(root).await;
            assert_eq!(
                local_apps::await_local_apps_decision(home_root.path()).await,
                None
            );
            // The bytes exist only below the Runtime's root.
            let claim = registry.get("localhost").await.unwrap();
            let read = serde_json::json!({"op":"read", "path":"localhost://Public/original"});
            let answer = claim.send_raw(&read).await.unwrap();
            assert_eq!(
                answer["data"]["content"],
                serde_json::json!(b"original bytes")
            );
            claim.shutdown().await.unwrap();
        };
        let (guard, followed, ()) = tokio::time::timeout(LIMIT, async {
            tokio::join!(
                authority.run(),
                peer.follow(identity, oneshot::channel().0),
                session
            )
        })
        .await
        .unwrap();
        followed.unwrap();
        let guard = guard.unwrap();
        assert!(active_host_process(root).unwrap().is_some());
        drop(guard);
        assert!(active_host_process(root).unwrap().is_none());
    }

    /// Start both halves, read the Runtime's file through Home and stop. The
    /// change runs on Home's streams and on its data folder before the start.
    async fn read_through_home(
        sign: impl Fn(&Path, &Path),
        change: impl FnOnce(&mut Links, &Path),
        ready: impl FnOnce(),
    ) {
        let temp = tempfile::tempdir().unwrap();
        let home_root = tempfile::tempdir().unwrap();
        let root = temp.path();
        let did = start_install(root);
        sign(root, &root.join("bin/localhost-provider"));
        let (ours, mut theirs) = pair();
        change(&mut theirs, home_root.path());
        let (authority, peer) = tokio::join!(
            runtime(ours, install(root, &did)),
            home(theirs, home_root.path(), LIMIT)
        );
        let (peer, identity) = peer.unwrap();
        let registry = peer.registry.clone();
        let read = async {
            #[cfg(target_os = "linux")]
            crate::server_infra::managed_tests::record_parent(root).await;
            assert_eq!(
                local_apps::await_local_apps_decision(home_root.path()).await,
                None
            );
            let claim = registry.get("localhost").await.unwrap();
            let request = serde_json::json!({"op":"read", "path":"localhost://Public/original"});
            let answer = claim.send_raw(&request).await.unwrap();
            assert_eq!(
                answer["data"]["content"],
                serde_json::json!(b"original bytes")
            );
            ready();
            claim.shutdown().await.unwrap();
        };
        let (guard, followed, ()) = tokio::time::timeout(LIMIT, async {
            tokio::join!(
                authority.unwrap().run(),
                peer.follow(identity, oneshot::channel().0),
                read
            )
        })
        .await
        .unwrap();
        guard.unwrap();
        followed.unwrap();
    }

    #[tokio::test]
    async fn launcher_accepts_every_form_of_a_signed_helper_digest() {
        use sha2::Digest;
        let capitals = |root: &Path, helper: &Path| {
            let digest = sha2::Sha256::digest(std::fs::read(helper).unwrap());
            sign_probe_as(root, helper, format!("sha256:{digest:X}"));
        };
        let sha512 = |root: &Path, helper: &Path| {
            let digest = sha2::Sha512::digest(std::fs::read(helper).unwrap());
            sign_probe_as(root, helper, format!("sha512:{digest:x}"));
        };
        read_through_home(capitals, |_, _| (), || ()).await;
        read_through_home(sha512, |_, _| (), || ()).await;
    }

    // The override is a process-wide variable, so give it a process of its own.
    #[tokio::test]
    async fn launcher_starts_the_installed_helper_despite_a_folder_override() {
        const OVERRIDE: &str = "ELASTOS_CAPSULE_BIN_DIR";
        const CHILD: &str = "ELASTOS_TEST_LAUNCHER_OVERRIDE";
        if std::env::var_os(CHILD).is_some() {
            assert!(std::env::var_os(OVERRIDE).is_some());
            return read_through_home(|_, _| (), |_, _| (), || ()).await;
        }
        let empty = tempfile::tempdir().unwrap();
        let output = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "server_infra::managed_launcher::tests::launcher_starts_the_installed_helper_despite_a_folder_override",
                "--nocapture",
            ])
            .env(OVERRIDE, empty.path())
            .env(CHILD, "1")
            .output()
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && text.contains("1 passed"),
            "{text}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    // Hold Home's optional request open. Local files must be ready meanwhile.
    #[tokio::test]
    async fn slow_optional_helpers_do_not_delay_local_files() {
        let (held, stream) = std::os::unix::net::UnixStream::pair().unwrap();
        held.set_read_timeout(Some(LIMIT)).unwrap();
        // Runtime's end keeps its own partner, which it would miss at once.
        let mut partner = None;
        let change = |home: &mut Links, root: &Path| {
            std::fs::write(root.join("config.toml"), "protected_content = true\n").unwrap();
            partner = Some(std::mem::replace(&mut home.decrypt.stream, stream));
        };
        let ready = move || {
            use std::io::Read;
            let mut request = Vec::new();
            // Home has sent its request and shut that side, but still waits.
            (&held).read_to_end(&mut request).unwrap();
            assert!(!request.is_empty());
            let answer = b"{}";
            assert_eq!(
                std::io::Write::write(&mut &held, answer).unwrap(),
                answer.len(),
                "Home gave up on its optional helper before local files were ready"
            );
        };
        read_through_home(|_, _| (), change, ready).await;
        drop(partner);
    }

    // Any lock another program keeps must end the first check on time.
    #[tokio::test]
    async fn runtime_gives_up_when_another_program_keeps_the_audit_lock() {
        let temp = tempfile::tempdir().unwrap();
        let home_root = tempfile::tempdir().unwrap();
        let root = temp.path();
        let did = start_install(root);
        // A complete first check creates the folders.
        let (ours, theirs) = pair();
        let (authority, peer) = tokio::join!(
            runtime(ours, install(root, &did)),
            home(theirs, home_root.path(), LIMIT)
        );
        assert!(peer.unwrap().1.library());
        drop(authority.unwrap());
        let path = root.join("ElastOS/System/Auth/audit-chain-required.json.lock");
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .unwrap();
        lock.try_lock().unwrap();
        let (ours, theirs) = pair();
        let request = elastos_server::managed::CheckLocalhost {
            home: HOME,
            profile: LocalhostProfile::CheckedHelper,
        };
        let request = serde_json::to_vec(&request).unwrap();
        let mut stream = &theirs.check.stream;
        std::io::Write::write_all(&mut stream, &request).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let error = tokio::time::timeout(LIMIT, runtime(ours, install(root, &did)))
            .await
            .expect("Runtime still waits for the lock")
            .err()
            .unwrap();
        assert!(error.to_string().contains("in time"), "{error:#}");
        // The test runtime also waits for the blocked step, as `main` would.
        drop(lock);
    }

    // A recovery key that Runtime refuses keeps Library off in Home as well.
    #[tokio::test]
    async fn home_keeps_library_off_after_runtime_refuses_the_recovery_key() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let home_root = tempfile::tempdir().unwrap();
        let root = temp.path();
        let did = start_install(root);
        for (mode, expected) in [(0o600, true), (0o640, false)] {
            let key = root.join("ElastOS/System/Auth/recovery-archive.key");
            if key.parent().unwrap().is_dir() {
                std::fs::write(&key, [7; 32]).unwrap();
                std::fs::set_permissions(&key, std::fs::Permissions::from_mode(mode)).unwrap();
            }
            let (ours, theirs) = pair();
            let (authority, peer) = tokio::join!(
                runtime(ours, install(root, &did)),
                home(theirs, home_root.path(), LIMIT)
            );
            assert_eq!(peer.unwrap().1.library(), expected, "{mode:o}");
            drop(authority.unwrap());
        }
    }

    // Work that never yields, such as copying a helper program, must not
    // keep Home from answering Runtime, even with a single thread for tasks.
    #[tokio::test]
    async fn blocking_helper_work_does_not_hold_up_local_files() {
        let (sent, answered) = std::sync::mpsc::channel();
        let files = async move {
            tokio::task::yield_now().await;
            sent.send(()).unwrap();
            Ok(())
        };
        let work = async move {
            answered
                .recv_timeout(LIMIT)
                .expect("local files waited for the helper work");
        };
        beside(files, work).await.unwrap();
    }

    // Home blocks its only thread here, as a kept lock would. The process
    // must still end with Runtime. It is a process of its own, because it ends.
    #[tokio::test]
    async fn home_ends_with_runtime_even_while_it_is_blocked() {
        const CHILD: &str = "ELASTOS_TEST_BLOCKED_HOME";
        if std::env::var_os(CHILD).is_some() {
            let (ours, theirs) = pair();
            let _notice = watch_runtime(theirs.life, Duration::from_millis(50)).unwrap();
            drop(ours);
            std::thread::sleep(LIMIT);
            std::process::exit(0);
        }
        let child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "server_infra::managed_launcher::tests::home_ends_with_runtime_even_while_it_is_blocked",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .kill_on_drop(true)
            .output();
        let output = tokio::time::timeout(LIMIT, child).await.unwrap().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&output.stderr).contains(RUNTIME_GONE));
    }

    // The helper of this test follows every link. A link made after the start
    // stands for one that somebody puts there after a check.
    #[tokio::test]
    async fn no_link_leads_out_of_the_served_folders() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let home_root = tempfile::tempdir().unwrap();
        let root = temp.path();
        let did = start_install(root);
        let (ours, theirs) = pair();
        let (authority, peer) = tokio::join!(
            runtime(ours, install(root, &did)),
            home(theirs, home_root.path(), LIMIT)
        );
        let (peer, identity) = peer.unwrap();
        let registry = peer.registry.clone();
        let session = async {
            #[cfg(target_os = "linux")]
            crate::server_infra::managed_tests::record_parent(root).await;
            assert_eq!(
                local_apps::await_local_apps_decision(home_root.path()).await,
                None
            );
            let auth = root.join("ElastOS/System/Auth");
            std::fs::create_dir_all(&auth).unwrap();
            let secret = auth.join("fixture.key");
            std::fs::write(&secret, b"secret").unwrap();
            std::fs::write(root.join("Local/shared"), b"shared").unwrap();
            symlink("../Local/shared", root.join("Public/inside")).unwrap();
            symlink(
                "../ElastOS/System/Auth/fixture.key",
                root.join("Public/key"),
            )
            .unwrap();
            symlink("../ElastOS/System/Auth", root.join("Public/folder")).unwrap();
            symlink("../identity/device.key", root.join("Public/device")).unwrap();
            // The links are good ones: this process follows them.
            assert_eq!(std::fs::read(root.join("Public/key")).unwrap(), b"secret");
            let claim = registry.get("localhost").await.unwrap();
            let ask = |op: &str, path: &str| {
                let mut request = serde_json::json!({"op":op, "path":path});
                if op == "write" {
                    request["content"] = serde_json::json!(b"x");
                    request["append"] = false.into();
                }
                let claim = claim.clone();
                async move { claim.send_raw(&request).await.unwrap() }
            };
            // A link between served folders works, so the helper does follow links.
            let inside = ask("read", "Public/inside").await;
            assert_eq!(inside["data"]["content"], serde_json::json!(b"shared"));
            for (op, path) in [
                ("read", "Public/key"),
                ("read", "Public/folder/fixture.key"),
                ("read", "Public/device"),
                ("list", "Public/folder"),
                ("write", "Public/key"),
                ("write", "Public/folder/new"),
            ] {
                let answer = ask(op, path).await;
                assert_eq!(answer["status"], "error", "{op} {path}: {answer}");
            }
            assert_eq!(std::fs::read(&secret).unwrap(), b"secret");
            assert!(!auth.join("new").exists());
            claim.shutdown().await.unwrap();
        };
        let (guard, followed, ()) = tokio::time::timeout(LIMIT, async {
            tokio::join!(
                authority.unwrap().run(),
                peer.follow(identity, oneshot::channel().0),
                session
            )
        })
        .await
        .unwrap();
        followed.unwrap();
        guard.unwrap();
    }
}
