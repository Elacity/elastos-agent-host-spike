//! Private managed startup. The installer owns the install record and the
//! inherited socket pair. Home receives the public identity and helper selection.
use crate::localhost_file_migration::StartupMarker;
use anyhow::{ensure, Result};
use elastos_runtime::{primitives::audit::AuditLog, session::SessionRegistry};
use elastos_server::host_lock::{acquire_host_process_lock, FileLock};
use elastos_server::managed::{AdmittedIdentity, Peer, Role, StartupRequest, StartupResult};
pub(super) use localhost::LocalRoots;
use serde::{de::DeserializeOwned, Serialize};
use std::io::{Read, Write};
use std::net::Shutdown;
use std::num::NonZeroU64;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod localhost;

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

    /// Verify the peer before taking the host lock.
    pub(super) fn prepare(self, addr: &str) -> Result<PreparedStartup> {
        self.verify_request()?;
        self.prepare_guarded("gateway", addr)
    }

    fn prepare_guarded(self, role: &str, addr: &str) -> Result<PreparedStartup> {
        let host = acquire_host_process_lock(&self.root, role, addr)?;
        let (marker, _) = self.checked_marker(None)?;
        Ok(PreparedStartup {
            startup: self,
            host,
            marker,
        })
    }
}

impl PreparedStartup {
    fn recheck(&self) -> Result<(LocalRoots, bool, zeroize::Zeroizing<[u8; 32]>)> {
        let (marker, key) = self.startup.checked_marker(Some(&self.marker))?;
        let completed_marker = marker.completed();
        let roots = self.startup.verify_roots(marker)?;
        // Spend recovery opens the Auth audit lock and can create its parent.
        if matches!(roots, LocalRoots::Ready(_)) {
            self.host.recover_agent_spend();
        }
        Ok((roots, completed_marker, key))
    }

    /// Repeat the infrastructure check under the original guard. Only the
    /// public DID crosses the channel. The host keeps the guard for its lifetime.
    pub(super) fn serve_identity(self) -> Result<(FileLock, LocalRoots)> {
        let (roots, ..) = self.recheck()?;
        self.startup.reply()?;
        Ok((self.host, roots))
    }
}
