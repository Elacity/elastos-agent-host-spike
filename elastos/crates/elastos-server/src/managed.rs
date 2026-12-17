//! Startup messages on the private Home–Runtime channel. The handoff
//! supplies the expected peer at each end.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

#[cfg(unix)]
pub mod credentials;
pub mod services;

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

/// The launcher fixes the profile. Home can confirm it but cannot name a binary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LocalhostProfile {
    NoHelper,
    CheckedHelper,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckLocalhost {
    pub home: Peer,
    pub profile: LocalhostProfile,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalhostChecking {
    pub runtime: Peer,
    pub did: String,
    pub helper_cid: Option<String>,
}

impl LocalhostChecking {
    pub fn verify(
        self,
        expected: Peer,
        profile: LocalhostProfile,
    ) -> Result<(AdmittedIdentity, Option<String>)> {
        let identity = StartupResult::Identity {
            runtime: self.runtime,
            did: self.did,
        }
        .admitted_identity(expected)?;
        match (profile, self.helper_cid.as_deref()) {
            (LocalhostProfile::NoHelper, None) => {}
            (LocalhostProfile::CheckedHelper, Some(cid))
                if cid
                    .strip_prefix("sha256:")
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())) => {
            }
            _ => anyhow::bail!("wrong localhost selection"),
        }
        Ok((identity, self.helper_cid))
    }
}

/// Only the decision crosses to Home. The migration error and configuration
/// can contain private paths and stay with Runtime.
#[derive(Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(deny_unknown_fields)]
pub enum LocalhostEvent {
    Ready,
    Pending,
    Withdraw,
    Refused,
}

/// The only operations accepted on a published localhost channel. Init and
/// executable selection belong to Runtime. Close ends this one connection.
#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum LocalhostCall {
    Read {
        path: String,
        token: Option<String>,
        encoding: Option<String>,
        offset: Option<u64>,
        length: Option<u64>,
        #[serde(default)]
        check_revision: bool,
        #[serde(default)]
        ranged: bool,
        if_revision: Option<String>,
    },
    Write {
        path: String,
        token: Option<String>,
        content: Vec<u8>,
        append: bool,
    },
    List {
        path: String,
        token: Option<String>,
    },
    Delete {
        path: String,
        token: Option<String>,
        recursive: bool,
    },
    Stat {
        path: String,
        token: Option<String>,
    },
    Mkdir {
        path: String,
        token: Option<String>,
        parents: bool,
    },
    Exists {
        path: String,
        token: Option<String>,
    },
    Shutdown {},
}

/// The installed Runtime selects both the decrypt helper and its public verifier.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum DecryptRequest {
    Trust { home: Peer },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecryptTrust {
    pub runtime: Peer,
    pub issuer: [u8; 32],
    pub helper_cid: String,
}

/// Home can attach to the selected Chain, but only Runtime can configure it.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ChainOpen {
    Chain { home: Peer },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChainCall {
    Networks {},
    Status(ChainNetwork),
    BlockNumber(ChainNetwork),
    SyncHealth(ChainNetwork),
    GasPrice(ChainNetwork),
    Balance {
        network: String,
        address: String,
        block: Option<String>,
    },
    Transaction(ChainTransaction),
    Receipt(ChainTransaction),
    ProtectedContentRightsEvidence {
        signed_runtime_release_operation: String,
    },
    DescribeProtectedContentCreatorMintSource {},
    DescribeProtectedContentMarketSource(ChainNetwork),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainNetwork {
    network: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChainTransaction {
    network: String,
    hash: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum DidOpen {
    Did { home: Peer },
}

/// DID capsule operations. Runtime owns Init and shutdown.
#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum DidCall {
    GetDid {},
    Resolve {
        did: String,
    },
    SignChatMessage {
        sender_id: String,
        ts: u64,
        content: String,
    },
    Verify {
        did: String,
        data: String,
        signature: String,
    },
    VerifyDidRecovery {
        did: String,
        principal_id: String,
        localhost_root: String,
        protector_id: String,
        data_key_id: String,
        nonce: String,
        issued_at: u64,
        expires_at: u64,
        signature: String,
    },
    GetNickname {},
    SetNickname {
        nickname: String,
    },
    GetPersonaDid {
        name: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum CarrierOpen {
    Carrier { home: Peer },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CarrierEvent {
    pub runtime: Peer,
    pub status: CarrierStatus,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum CarrierStatus {
    Online {
        did: String,
    },
    Community {
        did: String,
        joined: bool,
        browser_exit: bool,
    },
    Unavailable,
    Failed,
}

/// Only changes to the configured Community follow the startup snapshot.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MembershipEvent {
    pub runtime: Peer,
    pub joined: bool,
}

impl crate::collaboration_startup::CollaborationRuntimeService {
    pub fn membership_updates(&self) -> tokio::sync::watch::Receiver<bool> {
        self.chat_product_port().community_membership().subscribe()
    }
}

// The binary test links the library without cfg(test). Keep this stimulus
// out of release builds and use the same durable operation as System.
#[cfg(all(unix, debug_assertions))]
pub fn change_fixture_membership(
    service: &crate::collaboration_startup::CollaborationRuntimeService,
    joined: bool,
) -> Result<String> {
    let port = service.chat_product_port();
    port.set_community_joined(joined)?;
    Ok(port.local_device_did())
}

#[cfg(test)]
thread_local! {
    // Every Services signer open on this thread, and the subset that opens
    // the Home signer (a signing call with no admitted Runtime identity).
    pub(crate) static SERVICE_OPENS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static HOME_SERVICE_OPENS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static DENY_SERVICE_KEY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(all(test, unix))]
thread_local! {
    pub(crate) static RESTORE_SERVICE: std::cell::RefCell<Option<ServiceFault>> = const {std::cell::RefCell::new(None)};
}

#[cfg(all(test, unix))]
type ServiceFault = Box<dyn Fn(&mut serde_json::Value) -> Option<anyhow::Result<()>>>;
