//! Private managed startup. The installer owns the install record and the
//! inherited socket pair. Home can ask only for the public identity.
use anyhow::{ensure, Result};
use elastos_server::managed::{Peer, Role, StartupRequest, StartupResult};
use serde::{de::DeserializeOwned, Serialize};
use std::io::{Read, Write};
use std::net::Shutdown;
use std::num::NonZeroU64;
use std::os::unix::net::UnixStream;
use std::path::Path;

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

    pub(super) fn request_identity(self, home: Peer) -> Result<String> {
        Peer::check_pair(self.peer, home)?;
        self.send(StartupRequest::Identity { home })?;
        self.receive::<StartupResult>()?.public_did(self.peer)
    }
}

pub(super) struct ManagedStartup {
    endpoint: Endpoint,
    runtime: Peer,
    did: String,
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
            did,
        })
    }

    pub(super) fn serve_identity(self) -> Result<()> {
        self.endpoint
            .receive::<StartupRequest>()?
            .verify(self.endpoint.peer)?;
        self.endpoint.send(StartupResult::Identity {
            runtime: self.runtime,
            did: self.did,
        })
    }
}
