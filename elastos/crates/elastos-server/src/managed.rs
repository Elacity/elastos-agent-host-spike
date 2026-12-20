//! Startup messages on the private Home–Runtime channel. The handoff
//! supplies the expected peer at each end.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Home,
    Runtime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    pub install: NonZeroU64,
    pub generation: NonZeroU64,
    pub role: Role,
}

impl Peer {
    pub fn check_pair(runtime: Self, home: Self) -> Result<()> {
        ensure!(runtime.role == Role::Runtime, "expected Runtime");
        ensure!(
            home == Self {
                role: Role::Home,
                ..runtime
            },
            "wrong Home peer"
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum StartupRequest {
    Identity { home: Peer },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum StartupResult {
    Identity { runtime: Peer, did: String },
}

/// Public identity from the checked Runtime response for this startup.
pub struct AdmittedIdentity(String);

impl AdmittedIdentity {
    pub fn did(&self) -> &str {
        &self.0
    }
}

impl StartupRequest {
    pub fn verify(self, expected: Peer) -> Result<()> {
        let Self::Identity { home } = self;
        ensure!(
            home.role == Role::Home && home == expected,
            "wrong identity request"
        );
        Ok(())
    }
}

impl StartupResult {
    pub fn admitted_identity(self, expected: Peer) -> Result<AdmittedIdentity> {
        self.public_did(expected).map(AdmittedIdentity)
    }

    pub fn public_did(self, expected: Peer) -> Result<String> {
        let Self::Identity { runtime, did } = self;
        ensure!(
            runtime.role == Role::Runtime && runtime == expected,
            "wrong identity result"
        );
        elastos_identity::decode_did_key(&did)?;
        Ok(did)
    }
}
