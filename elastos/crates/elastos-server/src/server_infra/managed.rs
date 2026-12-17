//! Private managed startup. The installer owns the install record and the
//! inherited socket pair. Home receives the public identity and helper selection.
use crate::localhost_file_migration::StartupMarker;
use anyhow::{ensure, Context, Result};
use elastos_runtime::{primitives::audit::AuditLog, session::SessionRegistry};
use elastos_server::host_lock::{start_host_for_agents, FileLock};
use elastos_server::managed::{AdmittedIdentity, Peer, Role, StartupRequest, StartupResult};
pub(super) use localhost::LocalRoots;
use serde::{de::DeserializeOwned, Serialize};
use std::io::{Read, Write};
use std::net::Shutdown;
use std::num::NonZeroU64;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod carrier;
mod chain;
mod did;
mod events;
mod issuer;
mod localhost;
mod proxy;

pub(super) struct VerifiedInstall<'a> {
    pub id: NonZeroU64,
    pub root: &'a Path,
    pub did: &'a str,
}

pub(super) struct Endpoint {
    pub peer: Peer,
    pub stream: UnixStream,
}

// One bounded message in each direction. Consume the endpoint on success
// or failure so a dropped channel cannot be reused for another generation.
impl Endpoint {
    fn receive<T: DeserializeOwned>(&self) -> Result<T> {
        let mut bytes = Vec::new();
        (&self.stream).take(513).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 512, "oversized startup message");
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn send(&self, message: impl Serialize) -> Result<()> {
        (&self.stream).write_all(&serde_json::to_vec(&message)?)?;
        self.stream.shutdown(Shutdown::Write)?;
        Ok(())
    }

    pub(super) fn request_identity(self, home: Peer) -> Result<AdmittedIdentity> {
        Peer::check_pair(self.peer, home)?;
        self.send(StartupRequest::Identity { home })?;
        self.receive::<StartupResult>()?
            .admitted_identity(self.peer)
    }
}

pub(super) async fn session_registry(
    identity: &AdmittedIdentity,
    audit: Arc<AuditLog>,
) -> Arc<SessionRegistry> {
    let registry = Arc::new(SessionRegistry::new(audit));
    registry.set_default_owner(identity.did().to_owned()).await;
    registry
}

pub(super) fn object_config(
    root: &Path,
    identity: &AdmittedIdentity,
) -> Result<super::provider::BridgeProviderConfig> {
    super::object_config_for_did(root, identity.did())
}

pub(super) struct ManagedStartup {
    endpoint: Endpoint,
    runtime: Peer,
    root: PathBuf,
    did: String,
}

pub(super) struct PreparedStartup {
    startup: ManagedStartup,
    host: FileLock,
    marker: StartupMarker,
}

impl ManagedStartup {
    pub(super) fn serve_credentials(self) -> Result<()> {
        elastos_server::managed::credentials::serve(
            &self.root,
            &self.did,
            self.runtime,
            self.endpoint.peer,
            self.endpoint.stream,
        )
    }

    /// Complete the first read before the launcher can start a child.
    pub(super) fn admit(
        install: VerifiedInstall<'_>,
        generation: NonZeroU64,
        role: Role,
        endpoint: Endpoint,
    ) -> Result<Self> {
        let runtime = Peer {
            install: install.id,
            generation,
            role,
        };
        Peer::check_pair(runtime, endpoint.peer)?;
        let key = elastos_identity::load_existing_device_key(install.root)?;
        let did = elastos_identity::derive_did(&key).1;
        ensure!(did == install.did, "installed identity changed");
        Ok(Self {
            endpoint,
            runtime,
            root: install.root.to_owned(),
            did,
        })
    }

    fn verify_request(&self) -> Result<()> {
        self.endpoint
            .receive::<StartupRequest>()?
            .verify(self.endpoint.peer)
    }

    fn reply(self) -> Result<()> {
        self.endpoint.send(StartupResult::Identity {
            runtime: self.runtime,
            did: self.did,
        })
    }

    // The identity-only probes stop before file preparation.
    #[cfg(test)]
    pub(super) fn serve_identity(self) -> Result<()> {
        self.verify_request()?;
        self.reply()
    }

    /// Verify the peer before taking the host lock. Its callback runs before
    /// agent recovery or Auth can create ElastOS.
    pub(super) fn prepare(self, addr: &str) -> Result<PreparedStartup> {
        self.verify_request()?;
        self.prepare_guarded("gateway", addr)
    }

    fn prepare_guarded(self, role: &str, addr: &str) -> Result<PreparedStartup> {
        let mut marker = None;
        let host = start_host_for_agents(&self.root, role, addr, |_| {
            marker = Some(self.checked_marker(None)?.0);
            Ok(())
        })?;
        Ok(PreparedStartup {
            startup: self,
            host,
            marker: marker.context("missing startup marker decision")?,
        })
    }
}

#[cfg(test)]
#[test]
fn credential_startup_rechecks_the_admitted_identity() {
    let root = tempfile::tempdir().unwrap();
    let (_, did) = elastos_identity::load_or_create_did(root.path()).unwrap();
    let (server, client) = UnixStream::pair().unwrap();
    let startup = super::managed_tests::admit(root.path(), &did, server).unwrap();
    drop(client);
    let key = root.path().join("identity/device.key");
    std::fs::remove_file(&key).unwrap();
    assert!(startup.serve_credentials().is_err());
    assert!(!key.exists());
}

impl PreparedStartup {
    /// Repeat the infrastructure check under the original guard. Only the
    /// public DID crosses the channel. The host keeps the guard for its lifetime.
    pub(super) fn serve_identity(self) -> Result<(FileLock, LocalRoots)> {
        let (marker, _) = self.startup.checked_marker(Some(&self.marker))?;
        let roots = self.startup.verify_roots(marker)?;
        self.startup.reply()?;
        Ok((self.host, roots))
    }
}

// Bind the portable full-server fixture to the managed operation. S06
// uses the fixture's LegacyStart implementation on the same channel.
#[cfg(test)]
impl Endpoint {
    pub(super) async fn start_full(self, startup: ManagedStartup) -> Result<FileLock> {
        startup
            .start_check(
                "fixture",
                elastos_server::managed::LocalhostProfile::CheckedHelper,
            )
            .await?
            .serve_localhost(self)
            .await
    }

    pub(super) async fn follow_full(
        self,
        root: &Path,
        registry: Arc<elastos_runtime::provider::ProviderRegistry>,
    ) {
        use super::managed_tests::{observe_full, profile, HOME};
        let follow = self.follow_profile(HOME, root, &registry, profile(true));
        observe_full(root, &registry, follow).await;
    }
}

#[cfg(test)]
#[tokio::test]
async fn localhost_rechecks_the_selected_release_before_spawn() {
    use super::managed_tests::{
        admit, observe_tick, profile, provider_digest, sign_probe, start_install, HOME, LIMIT,
        RUNTIME,
    };
    use std::fs;
    let runtime = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let root = runtime.path();
    let did = start_install(root);
    let (stream, peer) = UnixStream::pair().unwrap();
    let startup = admit(root, &did, stream).unwrap();
    let client = Endpoint {
        peer: RUNTIME,
        stream: peer,
    };
    let (check, response) = tokio::join!(
        startup.start_check("fixture", profile(true)),
        client.request_check(HOME, profile(true), home.path())
    );
    let (_, registry, cid) = response.unwrap();
    let binary = root.join("bin/localhost-provider");
    assert_eq!(cid, Some(provider_digest(&fs::read(&binary).unwrap())));
    // Both manifests now admit a different executable. The selection
    // reported to Home still binds this check.
    let mut bytes = fs::read(&binary).unwrap();
    bytes.push(0);
    fs::write(&binary, &bytes).unwrap();
    sign_probe(root, &binary);
    let (stream, peer) = UnixStream::pair().unwrap();
    let channel = Endpoint {
        peer: RUNTIME,
        stream: peer,
    };
    let (result, followed) = tokio::time::timeout(LIMIT, async {
        tokio::join!(
            check
                .unwrap()
                .serve_localhost(Endpoint { peer: HOME, stream }),
            channel.follow_profile(HOME, home.path(), &registry, profile(true))
        )
    })
    .await
    .unwrap();
    followed.unwrap();
    let err = result.expect_err("a changed selection must stop");
    assert!(err.to_string().contains("selection changed"), "{err:#}");
    assert!(!root.join("Public/spawn").exists());
    assert!(observe_tick(home.path(), &registry, false).await);
}
