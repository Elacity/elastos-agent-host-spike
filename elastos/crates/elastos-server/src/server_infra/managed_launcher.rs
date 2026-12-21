//! Runtime prepares the install. Home receives only the public identity.
//! The installer is the only source of checked peers and inherited endpoints.
use super::managed::{self, Endpoint, LocalRoots, ManagedStartup, VerifiedInstall};
use crate::localhost_file_migration::MarkerPlan;
use anyhow::{Context, Result};
use elastos_runtime::{primitives::audit::AuditLog, session::SessionRegistry};
use elastos_server::{
    host_lock::FileLock,
    managed::{Peer, Role},
};
use std::sync::Arc;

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
    let _prepared = prepare(None, None, &addr).await?;
    Ok(())
}

pub(super) enum Prepared {
    Runtime {
        _host: FileLock,
        _roots: Option<MarkerPlan>,
    },
    Home {
        _sessions: Arc<SessionRegistry>,
    },
}

pub(super) async fn prepare(
    channel: Option<(Peer, Endpoint)>,
    install: Option<VerifiedInstall<'_>>,
    addr: &str,
) -> Result<Prepared> {
    let (local, endpoint) = channel.context(MissingInstallerIdentity)?;
    match local.role {
        Role::Runtime => {
            let install = install.context(MissingInstallerIdentity)?;
            Peer::check_pair(local, endpoint.peer)?;
            let startup = ManagedStartup::admit(install, local.generation, local.role, endpoint)?;
            let (host, roots) = startup.prepare(addr)?.serve_identity()?;
            let plan = match roots {
                LocalRoots::Ready(plan) => Some(plan),
                LocalRoots::Deferred => None,
            };
            Ok(Prepared::Runtime {
                _host: host,
                _roots: plan,
            })
        }
        Role::Home => {
            let identity = endpoint.request_identity(local)?;
            let sessions = managed::session_registry(&identity, Arc::new(AuditLog::new())).await;
            Ok(Prepared::Home {
                _sessions: sessions,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_runtime::session::SessionType;
    use std::{num::NonZeroU64, os::unix::net::UnixStream, time::Duration};

    const RUNTIME: Peer = Peer {
        install: NonZeroU64::MIN,
        generation: NonZeroU64::MIN,
        role: Role::Runtime,
    };
    const HOME: Peer = Peer {
        role: Role::Home,
        ..RUNTIME
    };

    fn pair() -> (Endpoint, Endpoint) {
        let (runtime, home) = UnixStream::pair().unwrap();
        for socket in [&runtime, &home] {
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
        }
        (
            Endpoint {
                peer: HOME,
                stream: runtime,
            },
            Endpoint {
                peer: RUNTIME,
                stream: home,
            },
        )
    }

    #[tokio::test]
    async fn runtime_requires_identity_and_matching_peers_before_prepare() {
        let (runtime, _home) = pair();
        let err = prepare(Some((RUNTIME, runtime)), None, "fixture")
            .await
            .err()
            .unwrap();
        assert!(err.is::<MissingInstallerIdentity>());
        let root = tempfile::tempdir().unwrap();
        let install = VerifiedInstall {
            id: RUNTIME.install,
            root: root.path(),
            did: "",
        };
        let (runtime, _home) = pair();
        let wrong = Peer {
            install: NonZeroU64::new(2).unwrap(),
            ..RUNTIME
        };
        let err = prepare(Some((wrong, runtime)), Some(install), "fixture")
            .await
            .err()
            .unwrap();
        assert_eq!(err.to_string(), "wrong Home peer");
        assert_eq!(root.path().read_dir().unwrap().count(), 0);
    }

    #[tokio::test]
    async fn launcher_keeps_runtime_guard_and_sets_home_owner() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        let install = VerifiedInstall {
            id: RUNTIME.install,
            root,
            did: &did,
        };
        let (runtime, home) = pair();
        let peer = tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(prepare(Some((HOME, home)), None, "fixture"))
        });
        let authority = prepare(Some((RUNTIME, runtime)), Some(install), "fixture")
            .await
            .unwrap();
        assert!(matches!(
            authority,
            Prepared::Runtime {
                _roots: Some(MarkerPlan::Write),
                ..
            }
        ));
        let Prepared::Home {
            _sessions: sessions,
        } = peer.await.unwrap().unwrap()
        else {
            panic!("expected Home");
        };
        let shell = sessions.create_session(SessionType::Shell, None).await;
        assert_eq!(
            sessions
                .validate_token(&shell.token)
                .await
                .unwrap()
                .owner
                .as_deref(),
            Some(did.as_str())
        );
        assert!(elastos_server::host_lock::active_host_process(root)
            .unwrap()
            .is_some());
        drop(authority);
        assert!(elastos_server::host_lock::active_host_process(root)
            .unwrap()
            .is_none());
    }
}
