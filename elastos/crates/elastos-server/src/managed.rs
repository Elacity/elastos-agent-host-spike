//! Startup messages on the private Home–Runtime channel. The handoff
//! supplies the expected peer at each end.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

#[cfg(unix)]
pub mod credentials;
#[cfg(unix)]
pub mod enrollment;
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
                if cid.strip_prefix("sha256:").is_some_and(|s| {
                    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                }) => {}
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

/// The provider validates the invocation metadata against the operation and
/// local JSON ABI. Preserve it as a separate object, including required nulls.
#[derive(Serialize, Deserialize)]
pub struct ChainCall {
    #[serde(flatten)]
    operation: ChainOperation,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "invocation"
    )]
    _runtime_invocation: Option<serde_json::Map<String, serde_json::Value>>,
}

fn invocation<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>, D::Error> {
    serde_json::Map::deserialize(d).map(Some)
}

// Mirrors chain-provider's Request, except for Runtime-owned Init and Shutdown.
#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum ChainOperation {
    Networks {},
    Status(ChainNetwork),
    BlockNumber(ChainNetwork),
    SyncHealth(ChainNetwork),
    Balance(ChainAddress),
    ContractCall {
        network: String,
        to: String,
        data: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        block: Option<String>,
    },
    EstimateGas {
        network: String,
        from: String,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<String>,
    },
    TransactionCount(ChainAddress),
    GasPrice(ChainNetwork),
    FeeHistory {
        network: String,
        block_count: String,
        newest_block: String,
        #[serde(default)]
        reward_percentiles: Vec<f64>,
    },
    Code(ChainAddress),
    Logs {
        network: String,
        filter: serde_json::Value,
    },
    Transaction(ChainTransaction),
    Receipt(ChainTransaction),
    ProtectedContentRightsEvidence {
        signed_runtime_release_operation: String,
    },
    ResolveProtectedContentPolicy {
        encrypted_content: String,
        content_access_id: String,
        action: ChainPolicyAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expected_item: Option<ChainExpectedItem>,
    },
    DescribeProtectedContentCreatorMintSource {},
    DescribeProtectedContentMarketSource(ChainNetwork),
    ResolveProtectedContentCreatorMint {
        creator: String,
        token_uri: String,
        content_access_id: String,
        copies: String,
        price: String,
        #[serde(default)]
        royalties: Vec<ChainRoyaltyShare>,
        #[serde(default = "buy_once")]
        op_type_code: u16,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reseller_cut: Option<u16>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ledger: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pay_token: Option<String>,
    },
    ResolveProtectedContentMintReceipt {
        network: String,
        hash: String,
        creator: String,
        ledger: String,
        token_uri: String,
        op_type_code: u16,
    },
    ResolveProtectedContentVerifiedListing {
        network: String,
        seller: String,
        ledger: String,
        token_id: String,
    },
    ResolveProtectedContentItem(ChainItem),
    ResolveProtectedContentKidBinding {
        network: String,
        content_access_id: String,
    },
    ResolveProtectedContentItemOffers(ChainItem),
    ClassifyProtectedContentItemFinality {
        network: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ledger: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content_access_id: Option<String>,
    },
    ResolveProtectedContentPaymentProcessor {
        network: String,
        operative: String,
    },
    ResolveProtectedContentChannelAccess {
        network: String,
        account: String,
        channels: Vec<String>,
    },
    ResolveProtectedContentPurchase {
        seller: String,
        chain_namespace: String,
        network: String,
        ledger: String,
        token_id: String,
    },
    ResolveProtectedContentPurchaseAccess {
        request_id: String,
        network: String,
        wallet: String,
        content_access_id: String,
        #[serde(default)]
        block: ChainAccessBlock,
    },
    ResolveProtectedContentItemAccess {
        request_id: String,
        network: String,
        wallet: String,
        ledger: String,
        token_id: String,
        block: ChainAccessBlock,
    },
    Proof {
        network: String,
        proof_kind: ChainProofKind,
        subject: String,
    },
    Erc1271IsValidSignature {
        network: String,
        contract: String,
        message_hash: String,
        signature: String,
    },
    PrepareTransaction {
        network: String,
        from: String,
        to: String,
        value: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<String>,
    },
    BroadcastTransaction {
        network: String,
        signed_transaction: String,
    },
    NodeLifecycle {
        network: String,
        action: NodeLifecycleAction,
    },
}

fn buy_once() -> u16 {
    1
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChainAddress {
    network: String,
    address: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    block: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChainItem {
    network: String,
    ledger: String,
    token_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChainExpectedItem {
    channel: String,
    token_id: String,
    creator: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChainRoyaltyShare {
    address: String,
    units: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ChainPolicyAction {
    View,
    Stream,
    Download,
    Execute,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ChainAccessBlock {
    Finalized,
    #[default]
    Latest,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ChainProofKind {
    Status,
    SyncHealth,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum NodeLifecycleAction {
    Status,
    Start,
    Stop,
    Restart,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChainNetwork {
    network: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChainTransaction {
    network: String,
    hash: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum ObjectOpen {
    Object { home: Peer },
}

/// One request to Library's helper. Runtime owns its start and its end, so
/// only the helper's own operations pass. The helper checks every field.
#[derive(Serialize, Deserialize)]
#[serde(try_from = "serde_json::Value")]
pub struct ObjectCall(serde_json::Value);

impl TryFrom<serde_json::Value> for ObjectCall {
    type Error = &'static str;

    fn try_from(request: serde_json::Value) -> Result<Self, Self::Error> {
        let op = request.get("op").and_then(serde_json::Value::as_str);
        if op.is_some_and(|op| crate::library::OBJECT_HELPER_OPERATIONS.contains(&op)) {
            Ok(Self(request))
        } else {
            Err("not an operation of Library")
        }
    }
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

// Exercise the same durable operation as System in both test targets.
#[cfg(unix)]
#[cfg(any(test, feature = "test-hooks"))]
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
