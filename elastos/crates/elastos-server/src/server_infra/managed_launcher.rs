//! Runtime prepares the install. Home receives only the public identity.
//! The installer is the only source of checked peers and inherited endpoints.
use super::managed::{
    self, localhost::InitialCheck, Endpoint, LocalRoots, ManagedStartup, VerifiedInstall,
};
use crate::localhost_file_migration::MarkerPlan;
use anyhow::{Context, Result};
use elastos_runtime::{
    primitives::audit::AuditLog,
    provider::{CapsuleProvider, ProviderRegistry},
    session::SessionRegistry,
};
use elastos_server::{
    binaries,
    host_lock::FileLock,
    local_apps,
    managed::{AdmittedIdentity, LocalhostProfile, Peer, Role},
    protected_content_runtime::protected_content_enabled,
    sources::default_data_dir,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::task::spawn_blocking;

#[derive(Debug)]
struct MissingInstallerIdentity;

impl std::fmt::Display for MissingInstallerIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Managed Home cannot start because the installer did not provide a trusted identity. Ask your administrator to complete setup.")
    }
}

impl std::error::Error for MissingInstallerIdentity {}

// The installer does not yet supply a verified identity or endpoint.
// A source record, controller flag or local key cannot stand in for them.
pub(crate) async fn enter_managed_home() -> Result<()> {
    let addr = format!(
        "localhost:{}",
        elastos_server::update_controller::BROWSER_HOME_PORT
    );
    let root = default_data_dir();
    // Keep this future small inside the command dispatcher.
    let prepared = Box::pin(prepare(None, None, &root, &addr, CHECK_WAIT)).await?;
    let _guard = Box::pin(prepared.run()).await?;
    Ok(())
}

/// How long Home waits for a Runtime that is alive but still checking files.
const CHECK_WAIT: Duration = Duration::from_secs(120);

/// One inherited stream per claim. Each operation consumes its own stream,
/// so none can be reused for another request or generation.
pub(super) struct Links {
    pub check: Endpoint,
    pub localhost: Endpoint,
    pub decrypt: Endpoint,
}

pub(super) struct HomeStart {
    local: Peer,
    root: PathBuf,
    registry: Arc<ProviderRegistry>,
    // The gateway takes these sessions once the installer hand-over exists.
    _sessions: Arc<SessionRegistry>,
    localhost: Endpoint,
}

pub(super) enum Prepared {
    Runtime {
        check: Box<InitialCheck>,
        localhost: Endpoint,
    },
    Home(HomeStart),
}

/// Runtime admits the identity, prepares the files and selects the helpers.
/// Home opens no key file. It waits for the checked answer on each stream.
pub(super) async fn prepare(
    channel: Option<(Peer, Links)>,
    install: Option<VerifiedInstall<'_>>,
    home_root: &Path,
    addr: &str,
    wait: Duration,
) -> Result<Prepared> {
    let (local, links) = channel.context(MissingInstallerIdentity)?;
    // Bound each socket operation on both ends before starting the exchange.
    let limit = Some(Duration::from_secs(5));
    for endpoint in [&links.check, &links.localhost, &links.decrypt] {
        endpoint.stream.set_read_timeout(limit)?;
        endpoint.stream.set_write_timeout(limit)?;
    }
    match local.role {
        Role::Runtime => prepare_runtime(local, links, install, addr).await,
        Role::Home => prepare_home(local, links, home_root, wait).await,
    }
}

async fn prepare_runtime(
    local: Peer,
    links: Links,
    install: Option<VerifiedInstall<'_>>,
    addr: &str,
) -> Result<Prepared> {
    let VerifiedInstall { id, root, did } = install.context(MissingInstallerIdentity)?;
    for endpoint in [&links.check, &links.localhost, &links.decrypt] {
        Peer::check_pair(local, endpoint.peer)?;
    }
    let (root, did) = (root.to_owned(), did.to_owned());
    let (check, decrypt) = spawn_blocking(move || {
        let admit = |endpoint| {
            let install = VerifiedInstall {
                id,
                root: &root,
                did: &did,
            };
            ManagedStartup::admit(install, local.generation, local.role, endpoint)
        };
        let check = admit(links.check)?;
        let decrypt = protected_content_enabled(&root)
            .then(|| admit(links.decrypt))
            .transpose()?;
        Ok::<_, anyhow::Error>((check, decrypt))
    })
    .await??;
    let check = check
        .start_check(addr, LocalhostProfile::CheckedHelper)
        .await?;
    match &check.roots {
        LocalRoots::Ready(MarkerPlan::Write) => tracing::info!("Local app folders created."),
        LocalRoots::Ready(_) => tracing::info!("Local app folders verified."),
        LocalRoots::Deferred => tracing::info!("Local app folders wait for the update to finish."),
    }
    if let Some(decrypt) = decrypt {
        // Protected reads stay off without this answer. Home still starts.
        if let Err(error) = spawn_blocking(move || decrypt.serve_decrypt()).await? {
            tracing::warn!("protected content stays off: {error:#}");
        }
    }
    Ok(Prepared::Runtime {
        check: Box::new(check),
        localhost: links.localhost,
    })
}

async fn prepare_home(local: Peer, links: Links, root: &Path, wait: Duration) -> Result<Prepared> {
    let (identity, registry, _) = links
        .check
        .request_check_within(local, LocalhostProfile::CheckedHelper, root, wait)
        .await?;
    let sessions = managed::session_registry(&identity, Arc::new(AuditLog::new())).await;
    if protected_content_enabled(root) {
        if let Err(error) = links
            .decrypt
            .register_decrypt_provider(local, &registry)
            .await
        {
            tracing::warn!("protected content stays off: {error:#}");
        }
    }
    // Runtime leaves ElastOS unmade while the first check is deferred.
    if !local_apps::refusal_leaves_elastos_unmade(root) {
        start_object(root, &identity, &registry).await;
    }
    Ok(Prepared::Home(HomeStart {
        local,
        root: root.to_owned(),
        registry,
        _sessions: sessions,
        localhost: links.localhost,
    }))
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

impl Prepared {
    /// Serve or follow local files until the peer closes. Runtime gets its
    /// host guard back and keeps it while Home is up, also after a refusal.
    pub(super) async fn run(self) -> Result<Option<FileLock>> {
        match self {
            Self::Runtime { check, localhost } => {
                let (host, outcome) = check.serve_localhost(localhost).await?;
                if let Err(error) = outcome {
                    tracing::warn!("local apps stay off: {error:#}");
                }
                Ok(Some(host))
            }
            Self::Home(home) => {
                home.localhost
                    .follow_profile(
                        home.local,
                        &home.root,
                        &home.registry,
                        LocalhostProfile::CheckedHelper,
                    )
                    .await?;
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_infra::managed_tests::{start_install, HOME, RUNTIME};
    use elastos_runtime::session::SessionType;
    use elastos_server::host_lock::active_host_process;
    use std::{num::NonZeroU64, os::unix::net::UnixStream};

    const WAIT: Duration = Duration::from_secs(10);

    fn pair() -> (Links, Links) {
        let link = || {
            let (runtime, home) = UnixStream::pair().unwrap();
            // Keep a stalled test finite even if the production read limit is removed.
            let endpoint = |peer, stream: UnixStream| {
                stream
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                Endpoint { peer, stream }
            };
            (endpoint(HOME, runtime), endpoint(RUNTIME, home))
        };
        let (check, localhost, decrypt) = (link(), link(), link());
        let links = |check, localhost, decrypt| Links {
            check,
            localhost,
            decrypt,
        };
        (
            links(check.0, localhost.0, decrypt.0),
            links(check.1, localhost.1, decrypt.1),
        )
    }

    #[tokio::test]
    async fn stalled_home_request_has_bounded_socket_io() {
        let root = tempfile::tempdir().unwrap();
        let (_runtime, home) = pair();
        let sockets = [&home.check, &home.localhost, &home.decrypt]
            .map(|link| link.stream.try_clone().unwrap());
        // The blocking read must leave this one-thread executor free.
        let mut request = std::pin::pin!(prepare(
            Some((HOME, home)),
            None,
            root.path(),
            "fixture",
            Duration::ZERO
        ));
        assert!(futures_util::poll!(&mut request).is_pending());
        let error = request.await.err().unwrap();
        use std::io::ErrorKind::{TimedOut, WouldBlock};
        assert!(matches!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            TimedOut | WouldBlock
        ));
        let limit = Some(Duration::from_secs(5));
        for socket in sockets {
            assert_eq!(socket.read_timeout().unwrap(), limit);
            assert_eq!(socket.write_timeout().unwrap(), limit);
        }
    }

    #[tokio::test]
    async fn runtime_requires_identity_and_matching_peers_before_prepare() {
        let root = tempfile::tempdir().unwrap();
        let (runtime, _home) = pair();
        let err = prepare(Some((RUNTIME, runtime)), None, root.path(), "fixture", WAIT)
            .await
            .err()
            .unwrap();
        assert!(err.is::<MissingInstallerIdentity>());
        // A wrong peer on any one stream stops Runtime before it reads the key.
        for wrong in 0..3 {
            let install = VerifiedInstall {
                id: RUNTIME.install,
                root: root.path(),
                did: "",
            };
            let (mut runtime, _home) = pair();
            let link = [
                &mut runtime.check,
                &mut runtime.localhost,
                &mut runtime.decrypt,
            ]
            .into_iter()
            .nth(wrong)
            .unwrap();
            link.peer.install = NonZeroU64::new(2).unwrap();
            let err = prepare(
                Some((RUNTIME, runtime)),
                Some(install),
                root.path(),
                "fixture",
                WAIT,
            )
            .await
            .err()
            .unwrap();
            assert_eq!(err.to_string(), "wrong Home peer");
            assert_eq!(root.path().read_dir().unwrap().count(), 0);
        }
    }

    #[tokio::test]
    async fn runtime_without_custody_refuses_and_home_does_not_start() {
        let runtime_root = tempfile::tempdir().unwrap();
        let home_root = tempfile::tempdir().unwrap();
        let root = runtime_root.path();
        let did = start_install(root);
        std::fs::remove_file(root.join("identity/device.key")).unwrap();
        let install = VerifiedInstall {
            id: RUNTIME.install,
            root,
            did: &did,
        };
        let (runtime, home) = pair();
        let (authority, peer) = tokio::join!(
            prepare(
                Some((RUNTIME, runtime)),
                Some(install),
                root,
                "fixture",
                WAIT
            ),
            prepare(Some((HOME, home)), None, home_root.path(), "fixture", WAIT)
        );
        assert!(authority.is_err());
        assert!(peer.is_err());
        assert!(active_host_process(root).unwrap().is_none());
        assert!(!root.join("identity/device.key").exists());
        assert!(!home_root.path().join("identity").exists());
    }

    #[tokio::test]
    async fn launcher_keeps_runtime_guard_and_sets_home_owner() {
        let temp = tempfile::tempdir().unwrap();
        let home_root = tempfile::tempdir().unwrap();
        let root = temp.path();
        let did = start_install(root);
        let install = VerifiedInstall {
            id: RUNTIME.install,
            root,
            did: &did,
        };
        let (runtime, home) = pair();
        let (authority, peer) = tokio::join!(
            prepare(
                Some((RUNTIME, runtime)),
                Some(install),
                root,
                "fixture",
                WAIT
            ),
            prepare(Some((HOME, home)), None, home_root.path(), "fixture", WAIT)
        );
        let authority = authority.unwrap();
        let Prepared::Runtime { check, .. } = &authority else {
            panic!("expected Runtime");
        };
        assert!(matches!(check.roots, LocalRoots::Ready(MarkerPlan::Write)));
        let peer = peer.unwrap();
        let Prepared::Home(home) = &peer else {
            panic!("expected Home");
        };
        let shell = home
            ._sessions
            .create_session(SessionType::Shell, None)
            .await;
        let session = home._sessions.validate_token(&shell.token).await.unwrap();
        assert_eq!(session.owner.as_deref(), Some(did.as_str()));
        assert!(active_host_process(root).unwrap().is_some());
        // Home has no key file. Its local files come from the Runtime's helper.
        assert!(!home_root.path().join("identity").exists());
        let registry = home.registry.clone();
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
        let (guard, followed, ()) =
            tokio::time::timeout(crate::server_infra::managed_tests::LIMIT, async {
                tokio::join!(authority.run(), peer.run(), session)
            })
            .await
            .unwrap();
        assert!(followed.unwrap().is_none());
        let guard = guard.unwrap().unwrap();
        assert!(active_host_process(root).unwrap().is_some());
        drop(guard);
        assert!(active_host_process(root).unwrap().is_none());
    }
}
