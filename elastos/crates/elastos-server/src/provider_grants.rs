//! Launch-identity provider method asks, Inbox decisions, revocations, and invoke checks.

use std::collections::{BTreeMap, BTreeSet};
#[cfg(unix)]
use std::io::Read;
use std::path::Path;
#[cfg(unix)]
use std::sync::OnceLock;

use anyhow::Context as _;
use elastos_common::localhost::is_system_only_backend_resource;
use elastos_common::{
    AffordanceApprovalMode, AffordanceAuditMode, AffordanceRisk, AuthorityBound,
    CapsuleAffordanceDescriptor, CapsuleInterfaceDescriptor, CapsuleManifest, CapsuleRole,
    ProviderAuthority,
};
use elastos_runtime::capability::ResourceId;
use elastos_runtime::provider::ProviderRegistry;
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[cfg(unix)]
use crate::auth_state_files as custody;
use crate::provider_claims::{self, ClaimOwner};

const ASK_OPERATION: &str = "provider.grant.ask";
pub(crate) const APPROVE_OPERATION: &str = "provider.grant.approve";
pub(crate) const APPROVE_PREFIX: &str = "provider-grant-approve:";
pub(crate) const DENY_PREFIX: &str = "provider-grant-deny:";
pub(crate) const REVOKE_PREFIX: &str = "provider-grant-revoke:";

#[cfg(unix)]
const RECORD_FILE: &str = "ElastOS/System/Auth/provider-grants.json";
const STORE_SCHEMA: &str = "elastos.provider-grants/v1";
pub(crate) const GRANT_TTL_SECS: u64 = 1800;
const MAX_STORE_BYTES: usize = 256 * 1024;
const MAX_RECORDS: usize = 128;
const MAX_REASON_CHARS: usize = 280;

#[cfg(unix)]
static STORE_LOCKS: custody::HomeMutexes = OnceLock::new();

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ProviderGrantStatus {
    Requested {
        requested_at: u64,
        expires_at: u64,
    },
    Granted {
        granted_at: u64,
        expires_at: u64,
        by_principal_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proof_binding_id: Option<String>,
    },
    Refused {
        by_principal_id: String,
        at: u64,
    },
    Revoked {
        by_principal_id: String,
        at: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProviderGrantRecord {
    pub(crate) request_id: String,
    pub(crate) principal_id: String,
    pub(crate) executable_actor: String,
    pub(crate) target_capsule: String,
    pub(crate) provider_capsule: String,
    pub(crate) claim_owner: String,
    pub(crate) provider_manifest_sha256: String,
    #[serde(default)]
    pub(crate) app_manifest_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) provider_bundle_cid: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) audit_copied: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    prior_audit: Vec<ProviderGrantRecord>,
    pub(crate) requires_install_grant: bool,
    pub(crate) scheme: String,
    pub(crate) interface: String,
    pub(crate) method: String,
    pub(crate) resource: String,
    pub(crate) operation: String,
    pub(crate) action: String,
    pub(crate) approval: AffordanceApprovalMode,
    pub(crate) reason: String,
    pub(crate) state: ProviderGrantStatus,
    // The authoritative decision travels atomically with enforcement state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) signed_decision: Option<elastos_runtime::auth::RuntimeAuditEventV1>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderGrantStore {
    schema: String,
    records: Vec<ProviderGrantRecord>,
}

impl ProviderGrantStore {
    #[cfg(unix)]
    fn empty() -> Self {
        Self {
            schema: STORE_SCHEMA.to_string(),
            records: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub(crate) enum ProviderGrantRefusal {
    ManifestDenied(serde_json::Value),
    OutOfCeiling(String),
    BadRequest(&'static str, String),
    Internal(String),
}

#[derive(Clone, Debug)]
pub(crate) struct AuthorizedProviderInvoke {
    scheme: String,
    operation: String,
    claim_owner: String,
    requires_install_grant: bool,
    provider_name: String,
    bundle_cid: Option<String>,
}

impl AuthorizedProviderInvoke {
    pub(crate) fn scheme(&self) -> &str {
        &self.scheme
    }

    pub(crate) fn operation(&self) -> &str {
        &self.operation
    }

    pub(crate) async fn matches_live_owner(
        &self,
        data: &Path,
        registry: &ProviderRegistry,
        owner: &ClaimOwner,
        provider: &std::sync::Arc<dyn elastos_runtime::provider::Provider>,
    ) -> bool {
        if let Some(expected) = &self.bundle_cid {
            if crate::provider_install::running_bundle_cid_for_provider(
                data,
                registry,
                &self.scheme,
                owner,
                provider,
            )
            .await
            .as_ref()
                != Some(expected)
            {
                return false;
            }
        }
        owner.canonical_key().ok().as_deref() == Some(self.claim_owner.as_str())
            && matches_bundle_cid(
                data,
                registry,
                &self.scheme,
                owner,
                &self.provider_name,
                self.bundle_cid.as_deref(),
            )
            .await
    }

    pub(crate) fn requires_install_grant(&self) -> bool {
        self.requires_install_grant
    }
}

#[derive(Debug)]
pub(crate) enum ProviderGrantAuthError {
    NotGranted(String),
    ProviderNotRunning(String),
}

struct InstalledProviderSurface {
    provider_name: String,
    bundle_cid: Option<String>,
    authority: ProviderAuthority,
    interfaces: Vec<CapsuleInterfaceDescriptor>,
    manifest_sha256: String,
    requires_install_grant: bool,
}

impl InstalledProviderSurface {
    async fn matches_claim_owner(
        &self,
        data: &Path,
        registry: &ProviderRegistry,
        scheme: &str,
        owner: &ClaimOwner,
    ) -> bool {
        matches_bundle_cid(
            data,
            registry,
            scheme,
            owner,
            &self.provider_name,
            self.bundle_cid.as_deref(),
        )
        .await
    }
}

async fn matches_bundle_cid(
    data: &Path,
    registry: &ProviderRegistry,
    scheme: &str,
    owner: &ClaimOwner,
    provider_name: &str,
    expected_cid: Option<&str>,
) -> bool {
    if let Some(cid) =
        crate::provider_install::running_bundle_cid(data, registry, scheme, owner).await
    {
        return expected_cid == Some(cid.as_str());
    }
    let ClaimOwner::Capsule { name, .. } = owner else {
        return false;
    };
    match expected_cid {
        Some(_) => false,
        None => name == provider_name,
    }
}

fn new_request_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    format!("pgrant-{}", hex::encode(bytes))
}

#[cfg(unix)]
fn read_store_unlocked(data_dir: &Path) -> anyhow::Result<ProviderGrantStore> {
    read_record_file(data_dir, RECORD_FILE)
}

#[cfg(unix)]
fn read_record_file(data_dir: &Path, name: &str) -> anyhow::Result<ProviderGrantStore> {
    let path = data_dir.join(name);
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = match options.open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ProviderGrantStore::empty());
        }
        Err(err) => return Err(err.into()),
    };
    anyhow::ensure!(
        file.metadata()?.is_file(),
        "provider grants state must be a regular file"
    );
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o777 == 0o600,
        "provider grants state requires owner custody and mode 0600"
    );
    let mut bytes = Vec::new();
    file.take((MAX_STORE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() <= MAX_STORE_BYTES,
        "provider grants state exceeds its byte bound"
    );
    let store: ProviderGrantStore = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(
        store.schema == STORE_SCHEMA && store.records.len() <= MAX_RECORDS,
        "provider grants state is invalid"
    );
    Ok(store)
}

#[cfg(unix)]
pub(crate) fn verify_existing_auth_parent(data_dir: &Path, parent: &Path) -> anyhow::Result<()> {
    let relative = parent.strip_prefix(data_dir)?;
    let mut current = data_dir.to_path_buf();
    for component in relative.components() {
        current.push(component);
        let metadata = match std::fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        };
        anyhow::ensure!(
            !metadata.file_type().is_symlink() && metadata.is_dir(),
            "auth state path must use regular non-symlink directories"
        );
    }
    Ok(())
}

#[cfg(unix)]
fn read_store(data_dir: &Path) -> anyhow::Result<ProviderGrantStore> {
    use std::os::unix::fs::OpenOptionsExt;
    let _guard = custody::home_mutex(&STORE_LOCKS, data_dir)
        .lock()
        .map_err(|_| anyhow::anyhow!("provider grants lock failed"))?;
    let path = data_dir.join(RECORD_FILE);
    verify_existing_auth_parent(
        data_dir,
        path.parent().context("provider grants parent missing")?,
    )?;
    match std::fs::symlink_metadata(&path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ProviderGrantStore::empty());
        }
        Err(err) => return Err(err.into()),
        Ok(_) => {}
    }
    let _file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path.with_extension("json.lock"))
    {
        Ok(file) => {
            anyhow::ensure!(
                file.metadata()?.is_file(),
                "provider grants lock must be a regular file"
            );
            Some(crate::host_lock::FileLock::exclusive(file)?)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err.into()),
    };
    // Writers atomically replace the store, including when a restored Home has no lock yet.
    read_store_unlocked(data_dir)
}

#[cfg(not(unix))]
fn read_store(_: &Path) -> anyhow::Result<ProviderGrantStore> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "provider grant custody is unsupported",
    )
    .into())
}

fn validate_store(store: &ProviderGrantStore) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(
        store.schema == STORE_SCHEMA && store.records.len() <= MAX_RECORDS,
        "provider grants store exceeds its record bound"
    );
    let bytes = serde_json::to_vec(store)?;
    anyhow::ensure!(
        bytes.len() <= MAX_STORE_BYTES,
        "provider grants store exceeds its byte bound"
    );
    Ok(bytes)
}

fn with_store<T>(
    data_dir: &Path,
    create: bool,
    mutate: impl FnOnce(&mut ProviderGrantStore) -> anyhow::Result<(T, bool)>,
) -> anyhow::Result<T> {
    with_locked_store(data_dir, create, |store| {
        let (result, changed) = mutate(store)?;
        if changed {
            write_store(data_dir, store)?;
        }
        Ok(result)
    })
}

#[cfg(unix)]
fn with_locked_store<T>(
    data_dir: &Path,
    create: bool,
    mutate: impl FnOnce(&mut ProviderGrantStore) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let _guard = custody::home_mutex(&STORE_LOCKS, data_dir)
        .lock()
        .map_err(|_| anyhow::anyhow!("provider grants lock failed"))?;
    let path = data_dir.join(RECORD_FILE);
    if !create {
        match std::fs::symlink_metadata(&path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return mutate(&mut ProviderGrantStore::empty());
            }
            Err(err) => return Err(err.into()),
            Ok(_) => {}
        }
    } else {
        std::fs::create_dir_all(data_dir)?;
    }
    custody::ensure_regular_auth_parent(
        data_dir,
        path.parent().context("provider grants parent missing")?,
    )?;
    let _file = crate::host_lock::FileLock::exclusive(custody::open_regular_lock_file(
        &path.with_extension("json.lock"),
        "provider grants",
    )?)?;
    let mut store = read_store_unlocked(data_dir)?;
    mutate(&mut store)
}

#[cfg(not(unix))]
fn with_locked_store<T>(
    _: &Path,
    _: bool,
    _: impl FnOnce(&mut ProviderGrantStore) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "provider grant custody is unsupported",
    )
    .into())
}

fn validate_approval_capacity(store: &ProviderGrantStore, now: u64) -> anyhow::Result<()> {
    let mut candidate = store.clone();
    // Reserve all pending approvals together. Runtime identity/proof fields fit
    // 512 bytes; control bytes also cover their worst-case JSON escaping.
    for record in &mut candidate.records {
        if matches!(record.state, ProviderGrantStatus::Requested { expires_at, .. } if expires_at > now)
        {
            let identity = "\0".repeat(512);
            record.state = ProviderGrantStatus::Granted {
                granted_at: u64::MAX,
                expires_at: u64::MAX,
                by_principal_id: identity.clone(),
                proof_binding_id: Some(identity.clone()),
            };
            let mut event = decision_event(record, "approve", u64::MAX)?;
            event.signer_did = Some(identity.clone());
            event.signature = Some(identity);
            record.signed_decision = Some(event);
            record.audit_copied = true;
        }
    }
    validate_store(&candidate).map(|_| ())
}

fn write_store(data: &Path, store: &ProviderGrantStore) -> anyhow::Result<()> {
    let bytes = validate_store(store)?;
    #[cfg(all(test, unix))]
    if FAIL_GRANT_WRITES
        .lock()
        .unwrap()
        .iter()
        .any(|path| path == data)
    {
        anyhow::bail!("injected provider grants write failure");
    }
    crate::auth_state_files::write_secret_bytes_atomic(
        &data.join("ElastOS/System/Auth/provider-grants.json"),
        &bytes,
    )?;
    Ok(())
}

#[cfg(all(test, unix))]
static FAIL_GRANT_WRITES: std::sync::Mutex<Vec<std::path::PathBuf>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(all(test, unix))]
pub(crate) fn fail_grant_writes_for_test(data: &Path, fail: bool) {
    let mut paths = FAIL_GRANT_WRITES.lock().unwrap();
    paths.retain(|path| path != data);
    if fail {
        paths.push(data.to_path_buf());
    }
}

fn decision_event(
    record: &ProviderGrantRecord,
    decision: &str,
    occurred_at: u64,
) -> anyhow::Result<elastos_runtime::auth::RuntimeAuditEventV1> {
    let (actor, proof) = match &record.state {
        ProviderGrantStatus::Granted {
            by_principal_id,
            proof_binding_id,
            ..
        } => (by_principal_id.clone(), proof_binding_id.clone()),
        ProviderGrantStatus::Refused {
            by_principal_id, ..
        }
        | ProviderGrantStatus::Revoked {
            by_principal_id, ..
        } => (by_principal_id.clone(), None),
        ProviderGrantStatus::Requested { .. } => (record.principal_id.clone(), None),
    };
    Ok(elastos_runtime::auth::RuntimeAuditEventV1 {
        schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.into(),
        event_id: format!("audit:{}", new_request_id()),
        event_type: format!("provider.grant.{decision}"),
        principal_id: Some(actor),
        proof_binding_id: proof,
        session_id: None,
        challenge_id: Some(record.request_id.clone()),
        capsule_id: Some(record.executable_actor.clone()),
        result: decision.into(),
        reason: serde_json::to_string(&step_up_request_value(record))?,
        occurred_at,
        signer_did: None,
        signature: None,
    })
}

fn verify_signed_ask_decision(data: &Path, record: &ProviderGrantRecord) -> anyhow::Result<()> {
    verify_signed_ask_with_did(data, record, None)?;
    ensure_no_revocation_ledger(data, record)
}

fn verify_signed_ask_with_did(
    data: &Path,
    record: &ProviderGrantRecord,
    existing_did: Option<&str>,
) -> anyhow::Result<()> {
    let invalid = |cause: &str| {
        anyhow::anyhow!(
            "provider_grant_ask_invalid: pending grant ask {cause} changed before Inbox approval"
        )
    };
    let ProviderGrantStatus::Requested {
        requested_at,
        expires_at,
    } = &record.state
    else {
        return Err(invalid("state"));
    };
    anyhow::ensure!(
        !record.requires_install_grant || record.provider_bundle_cid.is_some(),
        invalid("provider_bundle_cid")
    );
    let event = record
        .signed_decision
        .as_ref()
        .ok_or_else(|| invalid("signed_decision"))?;
    let did = match existing_did {
        Some(did) => did.to_string(),
        None => elastos_identity::store::load_optional_existing_did(data)
            .map_err(|_| invalid("Home identity"))?
            .ok_or_else(|| invalid("Home identity"))?,
    };
    for (matches, field) in [
        (
            event.schema == elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA,
            "schema",
        ),
        (
            event.signer_did.as_deref() == Some(did.as_str()),
            "signer_did",
        ),
        (event.event_type == ASK_OPERATION, "event_type"),
        (event.result == "ask", "result"),
        (event.proof_binding_id.is_none(), "proof_binding_id"),
        (event.session_id.is_none(), "session_id"),
        (
            event.principal_id.as_deref() == Some(record.principal_id.as_str()),
            "principal_id",
        ),
        (
            event.challenge_id.as_deref() == Some(record.request_id.as_str()),
            "request_id",
        ),
        (
            event.capsule_id.as_deref() == Some(record.executable_actor.as_str()),
            "app",
        ),
    ] {
        anyhow::ensure!(matches, invalid(field));
    }
    let signed_value: serde_json::Value =
        serde_json::from_str(&event.reason).map_err(|_| invalid("reason"))?;
    let expected = step_up_request_value(record);
    for field in [
        "method",
        "resource",
        "provider_manifest_sha256",
        "provider_bundle_cid",
        "claim_owner",
        "requires_install_grant",
        "provider",
        "interface",
        "operation",
        "action",
        "approval",
        "app",
        "request_id",
    ] {
        anyhow::ensure!(
            signed_value.get(field) == expected.get(field),
            invalid(field)
        );
    }
    anyhow::ensure!(
        event.reason == serde_json::to_string(&expected)?,
        invalid("reason")
    );
    anyhow::ensure!(
        record.target_capsule == record.provider_capsule,
        invalid("target_capsule")
    );
    anyhow::ensure!(
        parse_resource_scheme(&record.resource)
            .is_some_and(|(_, scheme, _)| scheme.to_ascii_lowercase() == record.scheme),
        invalid("scheme")
    );
    anyhow::ensure!(*requested_at == event.occurred_at, invalid("requested_at"));
    anyhow::ensure!(
        *requested_at <= crate::auth::now_ts().saturating_add(60)
            && *expires_at == requested_at.saturating_add(GRANT_TTL_SECS),
        invalid("expires_at")
    );
    let signature = event
        .signature
        .as_deref()
        .ok_or_else(|| invalid("signature"))?;
    let mut unsigned = event.clone();
    unsigned.signature = None;
    crate::crypto::verify_domain_separated_signature(
        &did,
        "elastos.audit.event.v1",
        &serde_json::to_vec(&unsigned)?,
        signature,
    )
    .map_err(|_| invalid("signature"))
}

fn verify_signed_grant_decision(data: &Path, record: &ProviderGrantRecord) -> anyhow::Result<()> {
    verify_signed_grant_with_did(data, record, None)?;
    ensure_unrevoked(data, record)
}

fn verify_signed_grant_with_did(
    data: &Path,
    record: &ProviderGrantRecord,
    existing_did: Option<&str>,
) -> anyhow::Result<()> {
    let ProviderGrantStatus::Granted {
        by_principal_id,
        proof_binding_id,
        granted_at,
        expires_at,
    } = &record.state
    else {
        anyhow::bail!("grant is not granted");
    };
    anyhow::ensure!(
        !record.requires_install_grant || record.provider_bundle_cid.is_some(),
        "bundle grant CID is missing"
    );
    let event = record
        .signed_decision
        .as_ref()
        .context("missing grant decision")?;
    let did = match existing_did {
        Some(did) => did.to_string(),
        None => elastos_identity::store::load_optional_existing_did(data)?
            .context("Home identity is missing")?,
    };
    anyhow::ensure!(
        event.schema == elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA
            && event.signer_did.as_deref() == Some(did.as_str())
            && *granted_at <= crate::auth::now_ts().saturating_add(60)
            && *granted_at == event.occurred_at
            && *expires_at == granted_at.saturating_add(GRANT_TTL_SECS)
            && event.event_type == APPROVE_OPERATION
            && event.result == "approve"
            && event.principal_id.as_deref() == Some(by_principal_id.as_str())
            && event.principal_id.as_deref() == Some(record.principal_id.as_str())
            && event.challenge_id.as_deref() == Some(record.request_id.as_str())
            && event.capsule_id.as_deref() == Some(record.executable_actor.as_str())
            && event.proof_binding_id == *proof_binding_id
            && event.reason == serde_json::to_string(&step_up_request_value(record))?,
        "grant decision binding"
    );
    let signature = event
        .signature
        .as_deref()
        .context("missing grant signature")?;
    let mut unsigned = event.clone();
    unsigned.signature = None;
    crate::crypto::verify_domain_separated_signature(
        &did,
        "elastos.audit.event.v1",
        &serde_json::to_vec(&unsigned)?,
        signature,
    )
}

// Unicode General_Category=Cf (format characters), including bidi controls.
fn is_format_character(c: char) -> bool {
    matches!(c as u32, 0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891
        | 0x8E2 | 0x180E | 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064
        | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD
        | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A
        | 0xE0001 | 0xE0020..=0xE007F)
}

fn effective_approval(
    declared: &AffordanceApprovalMode,
    risk: &AffordanceRisk,
    action: &str,
) -> AffordanceApprovalMode {
    if *declared == AffordanceApprovalMode::RuntimePolicy
        && *risk == AffordanceRisk::Read
        && action == "read"
    {
        AffordanceApprovalMode::RuntimePolicy
    } else {
        AffordanceApprovalMode::User
    }
}

pub(crate) fn requires_step_up(record: &ProviderGrantRecord) -> bool {
    record.approval != AffordanceApprovalMode::RuntimePolicy || record.action != "read"
}

const REVOCATIONS: &str = "ElastOS/System/Auth/provider-grant-revocations.json";

#[cfg(unix)]
fn read_revocations(data: &Path) -> anyhow::Result<ProviderGrantStore> {
    verify_existing_auth_parent(data, &data.join("ElastOS/System/Auth"))?;
    let store = read_record_file(data, REVOCATIONS)?;
    let did = elastos_identity::store::load_optional_existing_did(data)?;
    for record in &store.records {
        anyhow::ensure!(
            matches!(record.state, ProviderGrantStatus::Revoked { .. }),
            "invalid revocation state"
        );
        verify_signed_record_decision(
            data,
            record,
            did.as_deref().context("revocation identity missing")?,
        )?;
    }
    Ok(store)
}

#[cfg(not(unix))]
fn read_revocations(_: &Path) -> anyhow::Result<ProviderGrantStore> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "provider revocation custody is unsupported",
    )
    .into())
}

fn persist_revocation(data: &Path, record: &ProviderGrantRecord) -> anyhow::Result<()> {
    let mut ledger = read_revocations(data)?;
    let now = crate::auth::now_ts();
    ledger.records.retain(|r| matches!(r.state, ProviderGrantStatus::Revoked { at, .. } if at.saturating_add(GRANT_TTL_SECS) > now));
    if !ledger
        .records
        .iter()
        .any(|r| r.request_id == record.request_id)
    {
        ledger.records.push(record.clone());
    }
    crate::auth_state_files::write_secret_bytes_atomic(
        &data.join(REVOCATIONS),
        &validate_store(&ledger)?,
    )?;
    Ok(())
}

fn ensure_no_revocation_ledger(data: &Path, record: &ProviderGrantRecord) -> anyhow::Result<()> {
    anyhow::ensure!(
        !read_revocations(data)?
            .records
            .iter()
            .any(|r| r.request_id == record.request_id),
        "provider grant revoked"
    );
    Ok(())
}

fn ensure_unrevoked(data: &Path, record: &ProviderGrantRecord) -> anyhow::Result<()> {
    ensure_no_revocation_ledger(data, record)?;
    // The signed revocation ledger owns enforcement through audit outages.
    let state = match crate::auth::load_auth_state(data) {
        Ok(state) => state,
        Err(error) => {
            tracing::warn!(%error, "provider grant supplemental revocation audit unavailable");
            return Ok(());
        }
    };
    anyhow::ensure!(
        !state
            .audit
            .iter()
            .any(|event| event.event_type == "provider.grant.revoke"
                && event.challenge_id.as_deref() == Some(record.request_id.as_str())),
        "provider grant revoked"
    );
    Ok(())
}

pub(crate) fn revoke_grants_for_bundles(data: &Path, cids: &[String]) -> anyhow::Result<()> {
    if cids.is_empty() {
        return Ok(());
    }
    with_store(data, false, |store| {
        let now = crate::auth::now_ts();
        let mut changed = false;
        for record in &mut store.records {
            if !record
                .provider_bundle_cid
                .as_ref()
                .is_some_and(|cid| cids.contains(cid))
                || !matches!(record.state, ProviderGrantStatus::Granted { expires_at, .. } | ProviderGrantStatus::Requested { expires_at, .. } if expires_at > now)
            {
                continue;
            }
            let prior = record.clone();
            record.state = ProviderGrantStatus::Revoked {
                by_principal_id: record.principal_id.clone(),
                at: now,
            };
            record.audit_copied = false;
            record.signed_decision = Some(crate::provider_install::sign_decision(
                data,
                decision_event(record, "revoke", now)?,
            )?);
            persist_revocation(data, record)?;
            if let Err(error) = preserve_prior_audit(data, &prior) {
                tracing::warn!(%error, "provider bundle revoke prior audit deferred");
                record.prior_audit.push(prior);
            }
            changed = true;
        }
        if changed {
            reclaim_records(data, store, now, None);
        }
        Ok(((), changed))
    })
}

fn sanitize_reason(raw: &str) -> Result<String, ProviderGrantRefusal> {
    let trimmed = raw.trim();
    if trimmed.chars().count() > MAX_REASON_CHARS
        || trimmed
            .chars()
            .any(|c| c.is_control() || is_format_character(c))
    {
        return Err(ProviderGrantRefusal::BadRequest(
            "invalid_grant_reason",
            format!("reason must be plain text up to {MAX_REASON_CHARS} characters"),
        ));
    }
    Ok(trimmed.to_string())
}

pub(crate) fn is_reserved_or_builtin_scheme(scheme: &str) -> bool {
    matches!(
        scheme,
        "documents" | "object" | "chain" | "net" | "inspect" | "model"
    ) || elastos_runtime::provider::scheme_is_reserved(scheme)
}

fn parse_resource_scheme(resource: &str) -> Option<(&str, &str, &str)> {
    let (top, tail) = resource.split_once("://")?;
    if top.eq_ignore_ascii_case("elastos") {
        let (sub, rest) = tail.split_once('/').unwrap_or((tail, ""));
        Some(("elastos", sub, rest))
    } else {
        Some((top, top, tail))
    }
}

fn parse_provides_scheme(provides: &str) -> Option<String> {
    let rest = provides.strip_prefix("elastos://")?;
    let trimmed = rest.strip_suffix("/*").unwrap_or(rest);
    let scheme = trimmed.split('/').next()?.trim();
    if scheme.is_empty() || scheme.contains(':') {
        return None;
    }
    Some(scheme.to_ascii_lowercase())
}

fn action_rank(action: &str) -> u8 {
    match action {
        "read" => 0,
        "message" => 1,
        "write" => 2,
        "delete" => 3,
        "execute" => 4,
        "admin" => 5,
        _ => 0,
    }
}

fn strictest_action(actions: &BTreeSet<&'static str>) -> Option<&'static str> {
    actions
        .iter()
        .copied()
        .max_by_key(|action| action_rank(action))
}

fn risk_primary_action(risk: &AffordanceRisk) -> &'static str {
    match risk {
        AffordanceRisk::Read => "read",
        AffordanceRisk::Write | AffordanceRisk::Payment | AffordanceRisk::Rights => "write",
        AffordanceRisk::Launch | AffordanceRisk::Actuator => "execute",
        AffordanceRisk::Privileged => "admin",
    }
}

fn risk_min_rank(risk: &AffordanceRisk) -> u8 {
    match risk {
        AffordanceRisk::Read => action_rank("read"),
        AffordanceRisk::Write => action_rank("message"),
        AffordanceRisk::Payment | AffordanceRisk::Rights => action_rank("write"),
        AffordanceRisk::Launch | AffordanceRisk::Actuator => action_rank("execute"),
        AffordanceRisk::Privileged => action_rank("admin"),
    }
}

fn canonical_action_str(value: &str) -> Option<&'static str> {
    match value {
        "read" => Some("read"),
        "write" => Some("write"),
        "execute" => Some("execute"),
        "delete" => Some("delete"),
        "message" => Some("message"),
        "admin" => Some("admin"),
        _ => None,
    }
}

fn declared_provider_action(
    authority: &ProviderAuthority,
    resource: &str,
    operation: &str,
    risk: &AffordanceRisk,
) -> Option<&'static str> {
    if matches!(operation, "" | "init" | "shutdown") {
        return None;
    }
    let requested = ResourceId::new(resource);
    let mut actions = BTreeSet::new();
    for capability in &authority.capabilities {
        if requested.matches(&ResourceId::new(&capability.resource))
            && capability.operations.iter().any(|op| op == operation)
        {
            for action in &capability.actions {
                if let Some(word) = canonical_action_str(action) {
                    actions.insert(word);
                }
            }
        }
    }
    if actions.is_empty() {
        return None;
    }
    let preferred = risk_primary_action(risk);
    if actions.contains(preferred) {
        return Some(preferred);
    }
    strictest_action(&actions).filter(|action| action_rank(action) >= risk_min_rank(risk))
}

fn synthesize_bundle_provider_interfaces(
    scheme: &str,
    authority: &ProviderAuthority,
) -> Vec<CapsuleInterfaceDescriptor> {
    let mut operations = BTreeSet::new();
    for capability in &authority.capabilities {
        for op in &capability.operations {
            let trimmed = op.trim();
            if !trimmed.is_empty() && !matches!(trimmed, "init" | "shutdown") {
                operations.insert(trimmed.to_string());
            }
        }
    }
    let mut methods = Vec::new();
    for operation in operations {
        let resource = format!("elastos://{scheme}/{operation}");
        let requested = ResourceId::new(&resource);
        let mut actions = BTreeSet::new();
        for capability in &authority.capabilities {
            if requested.matches(&ResourceId::new(&capability.resource))
                && capability.operations.iter().any(|op| op == &operation)
            {
                for action in &capability.actions {
                    if let Some(word) = canonical_action_str(action) {
                        actions.insert(word);
                    }
                }
            }
        }
        let Some(strictest) = strictest_action(&actions) else {
            continue;
        };
        let (risk, approval, audit) = match strictest {
            "read" => (
                AffordanceRisk::Read,
                AffordanceApprovalMode::RuntimePolicy,
                AffordanceAuditMode::Summary,
            ),
            "execute" => (
                AffordanceRisk::Actuator,
                AffordanceApprovalMode::User,
                AffordanceAuditMode::Full,
            ),
            "admin" => (
                AffordanceRisk::Privileged,
                AffordanceApprovalMode::User,
                AffordanceAuditMode::Full,
            ),
            _ => (
                AffordanceRisk::Write,
                AffordanceApprovalMode::User,
                AffordanceAuditMode::Full,
            ),
        };
        if declared_provider_action(authority, &resource, &operation, &risk).is_none() {
            continue;
        }
        methods.push(CapsuleAffordanceDescriptor {
            id: operation.clone(),
            description: Some(format!("Run {operation} on {scheme} provider")),
            risk,
            approval,
            audit,
            resource: Some(resource),
            operation: Some(operation),
            input_schema: None,
            output_schema: None,
        });
    }
    if methods.is_empty() {
        return Vec::new();
    }
    vec![CapsuleInterfaceDescriptor {
        id: format!("provider.{scheme}.v1"),
        version: "0.1.0".to_string(),
        description: Some(format!("Bundle-declared {scheme} provider methods")),
        methods,
    }]
}

fn app_asks_bounds(manifest: &CapsuleManifest) -> Vec<AuthorityBound> {
    manifest
        .asks
        .iter()
        .map(|ask| AuthorityBound {
            resource: ask.resource.clone(),
            actions: Some(ask.actions.clone()),
        })
        .collect()
}

fn load_active_app_manifest(data_dir: &Path, app_name: &str) -> Option<CapsuleManifest> {
    let dir = crate::api::capsule_inventory::installed_active_capsule_dir(data_dir, app_name)?;
    let manifest = crate::api::capsule_inventory::load_capsule_manifest(&dir, app_name)?;
    (manifest.role == CapsuleRole::App).then_some(manifest)
}

fn app_manifest_hash(data: &Path, app: &str) -> anyhow::Result<Option<String>> {
    let inventory = match std::fs::read(data.join("components.json")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut value: serde_json::Value = serde_json::from_slice(&inventory)?;
    value
        .as_object_mut()
        .context("invalid component inventory")?
        .remove("model_catalog");
    let inventory: crate::setup::ComponentsManifest = serde_json::from_value(value)?;
    let Some(component) = inventory.external.get(app) else {
        return Ok(None);
    };
    let platform = crate::setup::detect_platform();
    let Some(install) = crate::setup::resolve_install_path(
        component,
        crate::setup::resolve_platform_info(component, &platform),
    ) else {
        return Ok(None);
    };
    let install = Path::new(install);
    anyhow::ensure!(
        !install.is_absolute()
            && !install
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir)),
        "invalid app install path"
    );
    match std::fs::metadata(data.join(install)) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let bytes = match elastos_common::capsule_manifest_file::read(
        &data.join("capsules").join(app).join("capsule.json"),
    ) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let manifest: CapsuleManifest = serde_json::from_slice(&bytes)?;
    manifest.validate().map_err(anyhow::Error::msg)?;
    Ok((manifest.role == CapsuleRole::App && manifest.name == app)
        .then(|| hex::encode(Sha256::digest(&bytes))))
}

fn record_matches_app(data: &Path, record: &ProviderGrantRecord) -> bool {
    !record.app_manifest_sha256.is_empty()
        && app_manifest_hash(data, &record.executable_actor)
            .is_ok_and(|hash| hash.as_deref() == Some(record.app_manifest_sha256.as_str()))
}

fn load_active_provider_surface(
    data_dir: &Path,
    provider_name: &str,
    scheme: &str,
    bundle_cid: Option<String>,
    requires_install_grant: bool,
) -> Option<InstalledProviderSurface> {
    let dir = crate::api::capsule_inventory::installed_active_capsule_dir(data_dir, provider_name)?;
    let bytes = elastos_common::capsule_manifest_file::read(&dir.join("capsule.json")).ok()?;
    let manifest: CapsuleManifest = serde_json::from_slice(&bytes).ok()?;
    if manifest.validate().is_err() || manifest.name != provider_name {
        return None;
    }
    let CapsuleManifest {
        name,
        role,
        provides,
        authority,
        interfaces,
        ..
    } = manifest;
    if role != CapsuleRole::Provider {
        return None;
    }
    let declared_scheme = parse_provides_scheme(provides.as_deref()?)?;
    if declared_scheme != scheme {
        return None;
    }
    Some(InstalledProviderSurface {
        provider_name: name,
        bundle_cid,
        authority: authority?,
        interfaces,
        manifest_sha256: hex::encode(Sha256::digest(&bytes)),
        requires_install_grant,
    })
}

fn load_bundle_provider_surface(
    data_dir: &Path,
    cid_str: &str,
    scheme: &str,
    target_provider: Option<&str>,
) -> Option<InstalledProviderSurface> {
    let (admitted, manifest_bytes) =
        crate::provider_install::stored_provider_with_manifest_bytes(data_dir, cid_str)?;
    if admitted.kind != crate::bundle_admission::BundleKind::Provider {
        return None;
    }
    if admitted.surface.provider_scheme().ok()? != scheme {
        return None;
    }
    if let Some(expected) = target_provider {
        if expected != admitted.manifest.name && expected != cid_str {
            return None;
        }
    }
    let authority = admitted.surface.authority?;
    let interfaces = if admitted.manifest.interfaces.is_empty() {
        synthesize_bundle_provider_interfaces(scheme, &authority)
    } else {
        admitted.manifest.interfaces
    };
    Some(InstalledProviderSurface {
        provider_name: admitted.manifest.name,
        bundle_cid: Some(cid_str.to_string()),
        authority,
        interfaces,
        manifest_sha256: hex::encode(Sha256::digest(&manifest_bytes)),
        requires_install_grant: true,
    })
}

pub(crate) fn resolve_approved_bundle_provider_affordance(
    data_dir: &Path,
    capsule_name: &str,
    interface_id: &str,
    method_id: &str,
) -> Option<(String, CapsuleRole, String, CapsuleAffordanceDescriptor)> {
    let approved = crate::provider_install::active_approved_bundle_cids(data_dir).ok()?;
    for (scheme, cid) in approved {
        let Some(surface) =
            load_bundle_provider_surface(data_dir, &cid, &scheme, Some(capsule_name))
        else {
            continue;
        };
        if surface.provider_name != capsule_name {
            continue;
        }
        if let Some(method) = find_method_descriptor(&surface.interfaces, interface_id, method_id) {
            return Some((
                surface.provider_name,
                CapsuleRole::Provider,
                interface_id.to_string(),
                method.clone(),
            ));
        }
    }
    None
}

fn resolve_installed_provider_surface(
    data_dir: &Path,
    principal_id: &str,
    target_provider: Option<&str>,
    scheme: &str,
) -> Result<InstalledProviderSurface, String> {
    let (install_cid, requires_install_grant) =
        match crate::provider_install::grant_for_scheme(data_dir, scheme) {
            Ok(crate::provider_install::SchemeGrantLookup::Unique(grant)) => {
                if grant.granted_by_principal_id != principal_id {
                    return Err(
                        "launch token principal does not match the provider install grant owner"
                            .to_string(),
                    );
                }
                (Some(grant.request.bundle_cid), true)
            }
            Ok(crate::provider_install::SchemeGrantLookup::None) => (None, false),
            Ok(crate::provider_install::SchemeGrantLookup::Ambiguous) => {
                return Err(format!("provider {scheme} has multiple install grants"));
            }
            Err(err) => return Err(err.to_string()),
        };

    if let Some(cid) = install_cid.as_deref() {
        if let Some(surface) = load_bundle_provider_surface(data_dir, cid, scheme, target_provider)
        {
            return Ok(surface);
        }
    }

    if let Some(provider_name) = target_provider {
        return load_active_provider_surface(
            data_dir,
            provider_name,
            scheme,
            install_cid.clone(),
            requires_install_grant,
        )
        .ok_or_else(|| format!("provider {provider_name} is not installed for {scheme}"));
    }

    let active_names = crate::api::capsule_inventory::active_capsule_names(data_dir)
        .ok_or_else(|| format!("no active provider inventory is available for {scheme}"))?;
    let mut matches = Vec::new();
    for name in active_names {
        if let Some(surface) = load_active_provider_surface(
            data_dir,
            &name,
            scheme,
            install_cid.clone(),
            requires_install_grant,
        ) {
            matches.push(surface);
        }
    }
    match matches.len() {
        1 => Ok(matches.pop().expect("single provider surface")),
        0 => Err(format!(
            "no installed provider capsule declares elastos://{scheme}/"
        )),
        _ => Err(format!(
            "multiple installed provider capsules declare elastos://{scheme}/"
        )),
    }
}

fn validate_grant_approver(data_dir: &Path, record: &ProviderGrantRecord) -> anyhow::Result<()> {
    let Some(proof_binding_id) = record.state_proof_binding_id() else {
        return Ok(());
    };
    let principal = crate::auth::load_principal_for_proof_binding(data_dir, proof_binding_id)?;
    crate::auth::ensure_proof_binding_not_revoked(&principal)?;
    anyhow::ensure!(
        principal.principal_id == record.principal_id && crate::auth::is_admin(&principal),
        "provider grant approver is no longer an active admin"
    );
    Ok(())
}

impl ProviderGrantRecord {
    fn state_proof_binding_id(&self) -> Option<&str> {
        match &self.state {
            ProviderGrantStatus::Granted {
                proof_binding_id, ..
            } => proof_binding_id.as_deref(),
            _ => None,
        }
    }
}

// A failed lookup is uncertain evidence: retain live records. Native inventory
// reads preserve I/O errors instead of using the display-oriented Option loaders.
fn reclaim_surface_identity(
    data_dir: &Path,
    record: &ProviderGrantRecord,
) -> anyhow::Result<Option<(String, bool, Option<String>)>> {
    use crate::provider_install::SchemeGrantLookup;
    let (requires_install_grant, bundle_cid) =
        match crate::provider_install::grant_for_scheme(data_dir, &record.scheme)? {
            SchemeGrantLookup::Ambiguous => anyhow::bail!("ambiguous provider install grant"),
            SchemeGrantLookup::Unique(grant) => {
                if grant.granted_by_principal_id != record.principal_id {
                    return Ok(None);
                }
                let cid = grant.request.bundle_cid.parse()?;
                match std::fs::metadata(crate::bundle_admission::bundle_slot(data_dir, &cid)) {
                    Ok(_) => {
                        // The loader collapses walk/I/O failures to None. Keep
                        // uncertain records; a successful walk can prove drift.
                        let surface = load_bundle_provider_surface(
                            data_dir,
                            &grant.request.bundle_cid,
                            &record.scheme,
                            None,
                        )
                        .context("provider bundle surface unavailable")?;
                        if surface.provider_name != record.provider_capsule {
                            return Ok(None);
                        }
                        return Ok(Some((
                            surface.manifest_sha256,
                            surface.requires_install_grant,
                            surface.bundle_cid,
                        )));
                    }
                    // Match the resolver's native inventory fallback for a
                    // confirmed absent bundle, retaining the install boundary.
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        (true, Some(grant.request.bundle_cid))
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            SchemeGrantLookup::None if record.requires_install_grant => return Ok(None),
            SchemeGrantLookup::None => (false, None),
        };
    let bytes = match std::fs::read(data_dir.join("components.json")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut value: serde_json::Value = serde_json::from_slice(&bytes)?;
    value
        .as_object_mut()
        .context("invalid component inventory")?
        .remove("model_catalog");
    let manifest: crate::setup::ComponentsManifest = serde_json::from_value(value)?;
    let Some(component) = manifest.external.get(&record.provider_capsule) else {
        return Ok(None);
    };
    let platform = crate::setup::detect_platform();
    let platform_info = crate::setup::resolve_platform_info(component, &platform);
    let Some(install_path) = crate::setup::resolve_install_path(component, platform_info) else {
        return Ok(None);
    };
    let install_path = Path::new(install_path);
    if install_path.is_absolute()
        || install_path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Ok(None);
    }
    for path in [
        data_dir.join(install_path),
        crate::api::capsule_inventory::installed_capsules_root(data_dir)
            .join(&record.provider_capsule),
    ] {
        match std::fs::metadata(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
    let path = crate::api::capsule_inventory::installed_capsules_root(data_dir)
        .join(&record.provider_capsule)
        .join("capsule.json");
    let bytes = match elastos_common::capsule_manifest_file::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let manifest: CapsuleManifest = serde_json::from_slice(&bytes)?;
    if manifest.validate().is_err()
        || manifest.name != record.provider_capsule
        || manifest.role != CapsuleRole::Provider
        || manifest
            .provides
            .as_deref()
            .and_then(parse_provides_scheme)
            .as_deref()
            != Some(record.scheme.as_str())
        || manifest.authority.is_none()
    {
        return Ok(None);
    }
    Ok(Some((
        hex::encode(Sha256::digest(&bytes)),
        requires_install_grant,
        bundle_cid,
    )))
}

// This queue holds prior decisions only; it never supplies grant authority.
#[cfg(unix)]
const AUDIT_QUEUE: &str = "ElastOS/System/Auth/provider-grant-audit.json";

fn verify_signed_record_decision<'a>(
    data: &Path,
    record: &'a ProviderGrantRecord,
    did: &str,
) -> anyhow::Result<&'a elastos_runtime::auth::RuntimeAuditEventV1> {
    match &record.state {
        ProviderGrantStatus::Requested { .. } => {
            verify_signed_ask_with_did(data, record, Some(did))?
        }
        ProviderGrantStatus::Granted { .. } => {
            verify_signed_grant_with_did(data, record, Some(did))?
        }
        ProviderGrantStatus::Refused {
            by_principal_id,
            at,
        }
        | ProviderGrantStatus::Revoked {
            by_principal_id,
            at,
        } => {
            let event = record
                .signed_decision
                .as_ref()
                .context("missing ended decision")?;
            let decision = if matches!(record.state, ProviderGrantStatus::Refused { .. }) {
                "deny"
            } else {
                "revoke"
            };
            let mut expected = decision_event(record, decision, *at)?;
            expected.event_id = event.event_id.clone();
            expected.signer_did = Some(did.to_string());
            let mut unsigned = event.clone();
            unsigned.signature = None;
            anyhow::ensure!(
                by_principal_id == &record.principal_id && unsigned == expected,
                "ended grant decision binding"
            );
            crate::crypto::verify_domain_separated_signature(
                did,
                "elastos.audit.event.v1",
                &serde_json::to_vec(&unsigned)?,
                event
                    .signature
                    .as_deref()
                    .context("missing ended signature")?,
            )?;
        }
    }
    record
        .signed_decision
        .as_ref()
        .context("missing signed decision")
}

#[derive(Default)]
struct AuditCopy {
    did: Option<Option<String>>,
    events: Option<Result<BTreeSet<String>, ()>>,
}

impl AuditCopy {
    // Invalid events can be discarded, but never passed to the audit signer.
    fn can_drop(&mut self, data: &Path, record: &ProviderGrantRecord) -> bool {
        if !record
            .prior_audit
            .iter()
            .all(|prior| self.can_drop(data, prior))
        {
            return false;
        }
        if record.audit_copied || record.signed_decision.is_none() {
            return true;
        }
        let Some(did) = self
            .did
            .get_or_insert_with(|| {
                elastos_identity::store::load_optional_existing_did(data)
                    .ok()
                    .flatten()
            })
            .as_deref()
        else {
            return false;
        };
        let Ok(event) = verify_signed_record_decision(data, record, did) else {
            tracing::warn!(request_id = %record.request_id, "discarding unverifiable provider grant audit decision");
            return true;
        };
        let Ok(events) = self.events.get_or_insert_with(|| {
            crate::auth::load_auth_state(data)
                .map(|state| {
                    state
                        .audit
                        .into_iter()
                        .map(|event| event.event_id)
                        .collect()
                })
                .map_err(|error| {
                    tracing::warn!(%error, "provider grant audit read failed");
                })
        }) else {
            return false;
        };
        if events.contains(&event.event_id) {
            return true;
        }
        match crate::auth::append_audit_event(data, event.clone()) {
            Ok(_) => {
                events.insert(event.event_id.clone());
                true
            }
            Err(error) => {
                tracing::warn!(%error, "provider grant audit copy failed");
                false
            }
        }
    }
}

#[cfg(unix)]
fn preserve_prior_audit(data: &Path, record: &ProviderGrantRecord) -> anyhow::Result<()> {
    let mut copy = AuditCopy::default();
    let mut queue = read_record_file(data, AUDIT_QUEUE)?;
    let had_records = !queue.records.is_empty();
    queue.records.retain(|row| !copy.can_drop(data, row));
    if !copy.can_drop(data, record)
        && !queue
            .records
            .iter()
            .any(|row| row.signed_decision == record.signed_decision)
    {
        queue.records.push(record.clone());
    }
    if !had_records && queue.records.is_empty() {
        return Ok(());
    }
    // Store the old signature before replacing enforcement state. A crash after
    // this write leaves a duplicate event, deduplicated by event_id on retry.
    crate::auth_state_files::write_secret_bytes_atomic(
        &data.join(AUDIT_QUEUE),
        &validate_store(&queue)?,
    )?;
    Ok(())
}

#[cfg(not(unix))]
fn preserve_prior_audit(_: &Path, _: &ProviderGrantRecord) -> anyhow::Result<()> {
    anyhow::bail!("provider grant custody is unsupported")
}

#[cfg(unix)]
fn replay_prior_audit(data: &Path) -> anyhow::Result<()> {
    let mut queue = read_record_file(data, AUDIT_QUEUE)?;
    if queue.records.is_empty() {
        return Ok(());
    }
    let mut copy = AuditCopy::default();
    queue.records.retain(|row| !copy.can_drop(data, row));
    crate::auth_state_files::write_secret_bytes_atomic(
        &data.join(AUDIT_QUEUE),
        &validate_store(&queue)?,
    )?;
    Ok(())
}

#[cfg(not(unix))]
fn replay_prior_audit(_: &Path) -> anyhow::Result<()> {
    anyhow::bail!("provider grant custody is unsupported")
}

fn reclaim_records(
    data_dir: &Path,
    store: &mut ProviderGrantStore,
    now: u64,
    preserve_request_id: Option<&str>,
) {
    let mut surfaces = BTreeMap::new();
    let mut did = None;
    let mut audit = AuditCopy::default();
    store.records.retain_mut(|record| {
        if preserve_request_id == Some(record.request_id.as_str()) {
            return true;
        }
        match record.state {
            ProviderGrantStatus::Requested { expires_at, .. }
            | ProviderGrantStatus::Granted { expires_at, .. }
                if expires_at <= now =>
            {
                return !audit.can_drop(data_dir, record)
            }
            ProviderGrantStatus::Refused { at, .. } | ProviderGrantStatus::Revoked { at, .. } => {
                if let Ok(Some(did)) = elastos_identity::store::load_optional_existing_did(data_dir) {
                    if let Err(error) = verify_signed_record_decision(data_dir, record, &did) {
                        tracing::warn!(%error, request_id = %record.request_id, "discarding unverifiable ended provider grant");
                        return false;
                    }
                }
                let copied = audit.can_drop(data_dir, record);
                record.audit_copied |= copied;
                if copied {
                    record.prior_audit.clear();
                }
                return at.saturating_add(GRANT_TTL_SECS) > now || !copied;
            }
            _ => {}
        }
        let did = did.get_or_insert_with(|| {
            elastos_identity::store::load_optional_existing_did(data_dir)
                .ok()
                .flatten()
        });
        if let Some(did) = did.as_deref() {
            let verified = match record.state {
                ProviderGrantStatus::Requested { .. } => {
                    verify_signed_ask_with_did(data_dir, record, Some(did))
                }
                _ => verify_signed_grant_with_did(data_dir, record, Some(did)),
            };
            if verified.is_err() {
                return !audit.can_drop(data_dir, record);
            }
        }
        match app_manifest_hash(data_dir, &record.executable_actor) {
            Ok(hash)
                if hash.as_deref() != Some(record.app_manifest_sha256.as_str())
                    || record.app_manifest_sha256.is_empty() =>
            {
                return !audit.can_drop(data_dir, record)
            }
            Err(_) => return true,
            _ => {}
        }
        let key = (
            record.principal_id.clone(),
            record.provider_capsule.clone(),
            record.scheme.clone(),
            record.requires_install_grant,
        );
        let keep = match surfaces
            .entry(key)
            .or_insert_with(|| reclaim_surface_identity(data_dir, record))
        {
            Ok(Some((hash, requires_install_grant, bundle_cid))) => {
                *hash == record.provider_manifest_sha256
                    && *bundle_cid == record.provider_bundle_cid
                    && *requires_install_grant == record.requires_install_grant
            }
            Ok(None) => false,
            Err(_) => true,
        };
        keep || !audit.can_drop(data_dir, record)
    });
}

pub(crate) struct AskGrantInput<'a> {
    pub(crate) data_dir: &'a Path,
    pub(crate) registry: Option<&'a ProviderRegistry>,
    pub(crate) principal_id: &'a str,
    pub(crate) executable_actor: &'a str,
    pub(crate) target_capsule: &'a str,
    pub(crate) target_role: &'a CapsuleRole,
    pub(crate) interface_id: &'a str,
    pub(crate) method: &'a CapsuleAffordanceDescriptor,
    pub(crate) reason: &'a str,
}

pub(crate) async fn request_grant(
    input: AskGrantInput<'_>,
) -> Result<ProviderGrantRecord, ProviderGrantRefusal> {
    let reason = sanitize_reason(input.reason)?;
    let app_manifest = load_active_app_manifest(input.data_dir, input.executable_actor)
        .ok_or_else(|| {
            ProviderGrantRefusal::BadRequest(
                "app_not_installed",
                format!(
                    "calling app capsule {} is not installed",
                    input.executable_actor
                ),
            )
        })?;
    if *input.target_role != CapsuleRole::Provider {
        return Err(ProviderGrantRefusal::OutOfCeiling(
            "provider grants must target a provider capsule's own declared method".to_string(),
        ));
    }
    let Some(requested_resource) = input
        .method
        .resource
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Err(ProviderGrantRefusal::OutOfCeiling(
            "method does not declare a concrete provider resource".to_string(),
        ));
    };
    let Some(requested_operation) = input
        .method
        .operation
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Err(ProviderGrantRefusal::OutOfCeiling(
            "method does not declare a provider operation".to_string(),
        ));
    };

    if is_system_only_backend_resource(requested_resource) {
        return Err(ProviderGrantRefusal::OutOfCeiling(
            "system-only backend resources are outside the provider grant ceiling".to_string(),
        ));
    }
    if requested_resource.contains('*') {
        return Err(ProviderGrantRefusal::OutOfCeiling(
            "wildcard provider resources are outside the provider grant ceiling".to_string(),
        ));
    }
    let Some(("elastos", raw_sub, rest)) = parse_resource_scheme(requested_resource) else {
        return Err(ProviderGrantRefusal::OutOfCeiling(
            "provider grants require an elastos://<scheme>/<resource> URI".to_string(),
        ));
    };
    if raw_sub.is_empty() || raw_sub.trim() != raw_sub || rest.trim_matches('/').is_empty() {
        return Err(ProviderGrantRefusal::OutOfCeiling(
            "provider grant resource must name both scheme and concrete resource path".to_string(),
        ));
    }
    let normalized_scheme = raw_sub.to_ascii_lowercase();
    if is_reserved_or_builtin_scheme(&normalized_scheme) {
        return Err(ProviderGrantRefusal::OutOfCeiling(format!(
            "scheme {normalized_scheme} is reserved and outside third-party provider grants"
        )));
    }
    if matches!(requested_operation, "init" | "shutdown") {
        return Err(ProviderGrantRefusal::OutOfCeiling(format!(
            "operation {requested_operation} is a lifecycle operation outside the provider grant ceiling"
        )));
    }

    let target_provider = Some(input.target_capsule);
    let surface = resolve_installed_provider_surface(
        input.data_dir,
        input.principal_id,
        target_provider,
        &normalized_scheme,
    )
    .map_err(ProviderGrantRefusal::OutOfCeiling)?;
    if input.target_capsule != surface.provider_name
        && surface.bundle_cid.as_deref() != Some(input.target_capsule)
    {
        return Err(ProviderGrantRefusal::OutOfCeiling(format!(
            "target capsule {} is not the installed provider {}",
            input.target_capsule, surface.provider_name
        )));
    }
    let Some(provider_method) =
        find_method_descriptor(&surface.interfaces, input.interface_id, &input.method.id)
    else {
        return Err(ProviderGrantRefusal::OutOfCeiling(format!(
            "provider {} does not declare method {}.{}",
            surface.provider_name, input.interface_id, input.method.id
        )));
    };
    let Some(resource) = provider_method
        .resource
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Err(ProviderGrantRefusal::OutOfCeiling(
            "provider method does not declare a concrete provider resource".to_string(),
        ));
    };
    let Some(operation) = provider_method
        .operation
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Err(ProviderGrantRefusal::OutOfCeiling(
            "provider method does not declare a provider operation".to_string(),
        ));
    };
    if resource != requested_resource || operation != requested_operation {
        return Err(ProviderGrantRefusal::OutOfCeiling(
            "requested method does not match the provider's declared descriptor".to_string(),
        ));
    }

    resolve_unique_provider_route_method(&surface, &normalized_scheme, operation).map_err(
        |_| {
            ProviderGrantRefusal::OutOfCeiling(
                "provider operation must map to exactly one concrete method".into(),
            )
        },
    )?;

    let Some(action) = declared_provider_action(
        &surface.authority,
        resource,
        operation,
        &provider_method.risk,
    ) else {
        return Err(ProviderGrantRefusal::OutOfCeiling(format!(
            "provider {} does not declare operation {operation} on {resource}",
            surface.provider_name
        )));
    };
    let asks_bounds = app_asks_bounds(&app_manifest);
    if !crate::resource_bridge::manifest_allows_resource(
        &asks_bounds,
        resource,
        action,
        Some(input.principal_id),
        Some(input.data_dir),
    ) {
        return Err(ProviderGrantRefusal::ManifestDenied(
            crate::resource_bridge::manifest_denied_response(&asks_bounds, resource, action),
        ));
    }

    let Some(registry) = input.registry else {
        return Err(ProviderGrantRefusal::OutOfCeiling(format!(
            "provider {normalized_scheme} is not registered"
        )));
    };
    let Some(registration) = registry.registration_for_uri(resource).await else {
        return Err(ProviderGrantRefusal::OutOfCeiling(format!(
            "no live provider registration matches {resource}"
        )));
    };
    if registration.route != normalized_scheme {
        return Err(ProviderGrantRefusal::OutOfCeiling(format!(
            "live provider route {} does not match scheme {normalized_scheme}",
            registration.route
        )));
    }
    let Some(owner) = provider_claims::claim_owner(registry, &normalized_scheme).await else {
        return Err(ProviderGrantRefusal::OutOfCeiling(format!(
            "scheme {normalized_scheme} has no live capsule claim owner"
        )));
    };
    if !surface
        .matches_claim_owner(input.data_dir, registry, &normalized_scheme, &owner)
        .await
    {
        return Err(ProviderGrantRefusal::OutOfCeiling(format!(
            "provider update is pending for {normalized_scheme}. Start the approved bundle for {} and ask again.",
            surface.provider_name
        )));
    }
    let claim_owner = owner
        .canonical_key()
        .map_err(|err| ProviderGrantRefusal::OutOfCeiling(err.to_string()))?;

    let refreshed = resolve_installed_provider_surface(
        input.data_dir,
        input.principal_id,
        target_provider,
        &normalized_scheme,
    )
    .map_err(ProviderGrantRefusal::OutOfCeiling)?;
    if refreshed.manifest_sha256 != surface.manifest_sha256
        || refreshed.bundle_cid != surface.bundle_cid
    {
        return Err(ProviderGrantRefusal::OutOfCeiling(
            "provider manifest changed while evaluating the grant request".to_string(),
        ));
    }

    let method_id = provider_method.id.clone();
    let resource_owned = resource.to_string();
    let operation_owned = operation.to_string();
    let approval = effective_approval(&provider_method.approval, &provider_method.risk, action);
    let now = crate::auth::now_ts();
    let mut record = ProviderGrantRecord {
        request_id: new_request_id(),
        principal_id: input.principal_id.to_string(),
        executable_actor: input.executable_actor.to_string(),
        target_capsule: surface.provider_name.clone(),
        provider_capsule: surface.provider_name,
        claim_owner,
        app_manifest_sha256: app_manifest_hash(input.data_dir, input.executable_actor)
            .map_err(|e| ProviderGrantRefusal::Internal(e.to_string()))?
            .ok_or_else(|| ProviderGrantRefusal::OutOfCeiling("calling app is absent".into()))?,
        provider_manifest_sha256: surface.manifest_sha256,
        provider_bundle_cid: surface.bundle_cid,
        audit_copied: false,
        prior_audit: Vec::new(),
        requires_install_grant: surface.requires_install_grant,
        scheme: normalized_scheme,
        interface: input.interface_id.to_string(),
        method: method_id,
        resource: resource_owned,
        operation: operation_owned,
        action: action.to_string(),
        approval,
        reason,
        signed_decision: None,
        state: ProviderGrantStatus::Requested {
            requested_at: now,
            expires_at: now.saturating_add(GRANT_TTL_SECS),
        },
    };

    enum RequestStoreOutcome {
        ExistingGranted(ProviderGrantRecord),
        Stored(ProviderGrantRecord),
        Full,
        PendingLimit,
        AuditPending,
    }

    let first_pass = with_store(input.data_dir, true, |store| {
        let now = crate::auth::now_ts();
        record.state = ProviderGrantStatus::Requested { requested_at: now, expires_at: now.saturating_add(GRANT_TTL_SECS) };
        record.signed_decision = Some(crate::provider_install::sign_decision(input.data_dir, decision_event(&record, "ask", now)?)?);
        if let Some(existing) = store.records.iter().find(|existing| {
            existing.principal_id == record.principal_id
                && existing.executable_actor == record.executable_actor
                && existing.target_capsule == record.target_capsule
                && existing.provider_capsule == record.provider_capsule
                && existing.claim_owner == record.claim_owner
                && existing.app_manifest_sha256 == record.app_manifest_sha256
                && existing.provider_manifest_sha256 == record.provider_manifest_sha256
                && existing.provider_bundle_cid == record.provider_bundle_cid
                && existing.requires_install_grant == record.requires_install_grant
                && existing.scheme == record.scheme
                && existing.interface == record.interface
                && existing.method == record.method
                && existing.resource == record.resource
                && existing.operation == record.operation
                && existing.action == record.action
                && existing.approval == record.approval
                && matches!(
                    existing.state,
                    ProviderGrantStatus::Granted { expires_at, .. } if expires_at > now
                )
                && !(requires_step_up(existing)
                    && existing.state_proof_binding_id().is_none())
                && verify_signed_grant_decision(input.data_dir, existing).is_ok()
                && validate_grant_approver(input.data_dir, existing).is_ok()
        }) {
            return Ok((
                RequestStoreOutcome::ExistingGranted(existing.clone()),
                false,
            ));
        }
        if let Err(error) = replay_prior_audit(input.data_dir) {
            tracing::warn!(%error, "provider grant audit replay deferred");
            return Ok((RequestStoreOutcome::AuditPending, true));
        }
        let mut audit = AuditCopy::default();
        let mut blocked_pending = false;
        store.records.retain_mut(|existing| {
            let same = existing.principal_id == record.principal_id
                && existing.executable_actor == record.executable_actor
                && existing.target_capsule == record.target_capsule
                && existing.interface == record.interface
                && existing.method == record.method;
            let copied = same && audit.can_drop(input.data_dir, existing);
            if copied { existing.audit_copied = true; existing.prior_audit.clear(); }
            let keep = same && !copied;
            blocked_pending |= keep && matches!(existing.state, ProviderGrantStatus::Requested { expires_at, .. } if expires_at > now);
            !same || keep || matches!(existing.state, ProviderGrantStatus::Revoked { at, .. } | ProviderGrantStatus::Refused { at, .. } if at.saturating_add(GRANT_TTL_SECS) > now)
        });
        if blocked_pending { return Ok((RequestStoreOutcome::AuditPending, true)); }
        reclaim_records(input.data_dir, store, now, None);
        if store.records.len() >= MAX_RECORDS {
            return Ok((RequestStoreOutcome::Full, true));
        }
        if store.records.iter().filter(|r| r.executable_actor == record.executable_actor && matches!(r.state, ProviderGrantStatus::Requested { expires_at, .. } if expires_at > now)).count() >= 4 {
            return Ok((RequestStoreOutcome::PendingLimit, true));
        }
        store.records.push(record.clone());
        if validate_approval_capacity(store, now).is_err() {
            store.records.pop();
            return Ok((RequestStoreOutcome::Full, true));
        }
        Ok((RequestStoreOutcome::Stored(record.clone()), true))
    })
    .map_err(|err| ProviderGrantRefusal::Internal(err.to_string()))?;

    match first_pass {
        RequestStoreOutcome::Stored(mut stored) => {
            copy_decision_audit(input.data_dir, &mut stored);
            Ok(stored)
        }
        RequestStoreOutcome::PendingLimit => Err(ProviderGrantRefusal::BadRequest(
            "grant_pending_limit",
            "This app has reached its pending approval limit.".into(),
        )),
        RequestStoreOutcome::AuditPending => Err(ProviderGrantRefusal::BadRequest(
            "grant_audit_pending",
            "Approval audit is pending. Try again.".into(),
        )),
        RequestStoreOutcome::Full => Err(ProviderGrantRefusal::BadRequest(
            "grant_store_full",
            "provider grant store has reached its approval capacity".to_string(),
        )),
        RequestStoreOutcome::ExistingGranted(existing) => Ok(existing),
    }
}

pub(crate) struct AuthorizeInvokeInput<'a> {
    pub(crate) data_dir: &'a Path,
    pub(crate) registry: Option<&'a ProviderRegistry>,
    pub(crate) principal_id: &'a str,
    pub(crate) executable_actor: &'a str,
    pub(crate) target_capsule: &'a str,
    pub(crate) target_role: &'a CapsuleRole,
    pub(crate) interface_id: &'a str,
    pub(crate) method: &'a CapsuleAffordanceDescriptor,
}

enum ProviderInvokeSelector<'a> {
    InterfaceMethod {
        target_capsule: &'a str,
        target_role: &'a CapsuleRole,
        interface_id: &'a str,
        method: &'a CapsuleAffordanceDescriptor,
    },
    ProviderRoute {
        scheme: &'a str,
        operation: &'a str,
    },
}

fn find_method_descriptor<'a>(
    interfaces: &'a [CapsuleInterfaceDescriptor],
    interface_id: &str,
    method_id: &str,
) -> Option<&'a CapsuleAffordanceDescriptor> {
    interfaces
        .iter()
        .find(|iface| iface.id == interface_id)
        .and_then(|iface| iface.methods.iter().find(|method| method.id == method_id))
}

struct StaticCeilingContext<'a> {
    data_dir: &'a Path,
    principal_id: &'a str,
    asks_bounds: &'a [AuthorityBound],
    surface: &'a InstalledProviderSurface,
    scheme: &'a str,
    operation: &'a str,
}

fn record_matches_static_ceiling(
    ctx: &StaticCeilingContext<'_>,
    record: &ProviderGrantRecord,
) -> bool {
    if verify_signed_grant_decision(ctx.data_dir, record).is_err() {
        return false;
    }
    if is_system_only_backend_resource(&record.resource) || record.resource.contains('*') {
        return false;
    }
    let Some(("elastos", raw_sub, rest)) = parse_resource_scheme(&record.resource) else {
        return false;
    };
    if raw_sub.is_empty()
        || raw_sub.trim() != raw_sub
        || rest.trim_matches('/').is_empty()
        || !raw_sub.eq_ignore_ascii_case(ctx.scheme)
    {
        return false;
    }
    if record.target_capsule != ctx.surface.provider_name {
        return false;
    }
    let Some(desc) =
        find_method_descriptor(&ctx.surface.interfaces, &record.interface, &record.method)
    else {
        return false;
    };
    if desc.resource.as_deref().map(str::trim) != Some(record.resource.as_str())
        || desc.operation.as_deref().map(str::trim) != Some(ctx.operation)
    {
        return false;
    }
    if declared_provider_action(
        &ctx.surface.authority,
        &record.resource,
        ctx.operation,
        &desc.risk,
    ) != Some(record.action.as_str())
    {
        return false;
    }
    if record.approval != effective_approval(&desc.approval, &desc.risk, &record.action) {
        return false;
    }
    if !crate::resource_bridge::manifest_allows_resource(
        ctx.asks_bounds,
        &record.resource,
        &record.action,
        Some(ctx.principal_id),
        Some(ctx.data_dir),
    ) {
        return false;
    }
    if requires_step_up(record) && record.state_proof_binding_id().is_none() {
        return false;
    }
    validate_grant_approver(ctx.data_dir, record).is_ok()
}

fn resolve_unique_provider_route_method<'a>(
    surface: &'a InstalledProviderSurface,
    scheme: &str,
    operation: &str,
) -> Result<(&'a str, &'a CapsuleAffordanceDescriptor, &'a str), ProviderGrantAuthError> {
    let mut matches = Vec::new();
    for iface in &surface.interfaces {
        for method in &iface.methods {
            if method.operation.as_deref().map(str::trim) != Some(operation) {
                continue;
            }
            let Some(resource) = method
                .resource
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            else {
                continue;
            };
            if is_system_only_backend_resource(resource) || resource.contains('*') {
                continue;
            }
            let Some(("elastos", raw_sub, rest)) = parse_resource_scheme(resource) else {
                continue;
            };
            if raw_sub.is_empty()
                || raw_sub.trim() != raw_sub
                || rest.trim_matches('/').is_empty()
                || !raw_sub.eq_ignore_ascii_case(scheme)
            {
                continue;
            }
            if declared_provider_action(&surface.authority, resource, operation, &method.risk)
                .is_none()
            {
                continue;
            }
            matches.push((iface.id.as_str(), method, resource));
        }
    }
    match matches.len() {
        1 => Ok(matches.pop().expect("single matching provider method")),
        0 => Err(ProviderGrantAuthError::NotGranted(format!(
            "provider {} declares no concrete method for {scheme}/{operation}",
            surface.provider_name
        ))),
        _ => Err(ProviderGrantAuthError::NotGranted(format!(
            "provider {} declares multiple methods for {scheme}/{operation}; provider operations require exactly one concrete method",
            surface.provider_name
        ))),
    }
}

async fn authorize_dispatch(
    data_dir: &Path,
    registry: Option<&ProviderRegistry>,
    principal_id: &str,
    executable_actor: &str,
    selector: ProviderInvokeSelector<'_>,
) -> Result<AuthorizedProviderInvoke, ProviderGrantAuthError> {
    let app_manifest = load_active_app_manifest(data_dir, executable_actor).ok_or_else(|| {
        ProviderGrantAuthError::NotGranted("calling app capsule is not installed".to_string())
    })?;
    let (scheme, operation, surface, expected_method, missing_label) = match selector {
        ProviderInvokeSelector::InterfaceMethod {
            target_capsule,
            target_role,
            interface_id,
            method,
        } => {
            if *target_role != CapsuleRole::Provider {
                return Err(ProviderGrantAuthError::NotGranted(
                    "third-party provider invoke must target a provider capsule method".to_string(),
                ));
            }
            let resource = method
                .resource
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    ProviderGrantAuthError::NotGranted(
                        "method has no provider resource".to_string(),
                    )
                })?;
            let operation = method
                .operation
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| {
                    ProviderGrantAuthError::NotGranted(
                        "method has no provider operation".to_string(),
                    )
                })?;
            if is_system_only_backend_resource(resource) || resource.contains('*') {
                return Err(ProviderGrantAuthError::NotGranted(
                    "resource is outside third-party provider grants".to_string(),
                ));
            }
            let Some(("elastos", raw_sub, rest)) = parse_resource_scheme(resource) else {
                return Err(ProviderGrantAuthError::NotGranted(
                    "provider grant requires an elastos:// resource".to_string(),
                ));
            };
            if raw_sub.is_empty() || raw_sub.trim() != raw_sub || rest.trim_matches('/').is_empty()
            {
                return Err(ProviderGrantAuthError::NotGranted(
                    "provider grant resource is incomplete".to_string(),
                ));
            }
            let scheme = raw_sub.to_ascii_lowercase();
            if is_reserved_or_builtin_scheme(&scheme) || matches!(operation, "init" | "shutdown") {
                return Err(ProviderGrantAuthError::NotGranted(
                    "provider scheme or operation is outside third-party grants".to_string(),
                ));
            }
            let surface = resolve_installed_provider_surface(
                data_dir,
                principal_id,
                Some(target_capsule),
                &scheme,
            )
            .map_err(ProviderGrantAuthError::NotGranted)?;
            let (unique_interface, unique_method, unique_resource) =
                resolve_unique_provider_route_method(&surface, &scheme, operation)?;
            if unique_interface != interface_id
                || unique_method.id != method.id
                || unique_resource != resource
            {
                return Err(ProviderGrantAuthError::NotGranted(
                    "provider operation must map to the approved method".into(),
                ));
            }
            let expected = (
                surface.provider_name.clone(),
                interface_id.to_string(),
                method.id.clone(),
                resource.to_string(),
            );
            (
                scheme,
                operation,
                surface,
                expected,
                format!("{interface_id}.{}", method.id),
            )
        }
        ProviderInvokeSelector::ProviderRoute {
            scheme: raw_scheme,
            operation,
        } => {
            let scheme = raw_scheme.to_ascii_lowercase();
            if scheme.is_empty()
                || scheme.trim() != scheme
                || is_reserved_or_builtin_scheme(&scheme)
                || matches!(operation, "" | "init" | "shutdown")
            {
                return Err(ProviderGrantAuthError::NotGranted(
                    "provider scheme or operation is outside third-party grants".to_string(),
                ));
            }
            let surface = resolve_installed_provider_surface(data_dir, principal_id, None, &scheme)
                .map_err(ProviderGrantAuthError::NotGranted)?;
            let (expected_iface, expected_method_id, expected_resource) = {
                let (iface_id, desc, resource) =
                    resolve_unique_provider_route_method(&surface, &scheme, operation)?;
                (iface_id.to_string(), desc.id.clone(), resource.to_string())
            };
            let expected = (
                surface.provider_name.clone(),
                expected_iface,
                expected_method_id,
                expected_resource,
            );
            (
                scheme.clone(),
                operation,
                surface,
                expected,
                format!("{scheme}/{operation}"),
            )
        }
    };

    let (expected_target, expected_iface, expected_mid, expected_res) = &expected_method;
    let snapshot =
        read_store(data_dir).map_err(|err| ProviderGrantAuthError::NotGranted(err.to_string()))?;
    let now = crate::auth::now_ts();
    let candidates = snapshot
        .records
        .iter()
        .filter(|record| {
            record.principal_id == principal_id
                && record.executable_actor == executable_actor
                && record.target_capsule == *expected_target
                && record.provider_capsule == surface.provider_name
                && record_matches_app(data_dir, record)
                && record.provider_manifest_sha256 == surface.manifest_sha256
                && record.provider_bundle_cid == surface.bundle_cid
                && record.requires_install_grant == surface.requires_install_grant
                && record.scheme == scheme
                && record.interface == *expected_iface
                && record.method == *expected_mid
                && record.resource == *expected_res
                && record.operation == operation
                && matches!(
                    record.state,
                    ProviderGrantStatus::Granted { expires_at, .. } if expires_at > now
                )
        })
        .cloned()
        .collect::<Vec<_>>();

    let asks_bounds = app_asks_bounds(&app_manifest);
    let ceiling_ctx = StaticCeilingContext {
        data_dir,
        principal_id,
        asks_bounds: &asks_bounds,
        surface: &surface,
        scheme: &scheme,
        operation,
    };
    let valid_records = candidates
        .into_iter()
        .filter(|record| record_matches_static_ceiling(&ceiling_ctx, record))
        .collect::<Vec<_>>();
    if valid_records.is_empty() {
        return Err(ProviderGrantAuthError::NotGranted(format!(
            "no active provider grant covers {missing_label} for {executable_actor}. Ask the provider again to review its current methods."
        )));
    }

    let Some(registry) = registry else {
        return Err(ProviderGrantAuthError::ProviderNotRunning(format!(
            "provider {scheme} is not running"
        )));
    };
    if !registry.has_provider(&scheme).await {
        return Err(ProviderGrantAuthError::ProviderNotRunning(format!(
            "provider {scheme} is not running"
        )));
    }
    let owner = provider_claims::claim_owner(registry, &scheme)
        .await
        .ok_or_else(|| {
            ProviderGrantAuthError::NotGranted(format!("scheme {scheme} has no live claim owner"))
        })?;
    if !surface
        .matches_claim_owner(data_dir, registry, &scheme, &owner)
        .await
    {
        return Err(ProviderGrantAuthError::NotGranted(
            "provider bundle or claim changed. Start the approved provider bundle and ask again."
                .to_string(),
        ));
    }
    let live_claim_owner = owner
        .canonical_key()
        .map_err(|err| ProviderGrantAuthError::NotGranted(err.to_string()))?;

    for record in valid_records {
        if record.claim_owner != live_claim_owner {
            continue;
        }
        let Some(registration) = registry.registration_for_uri(&record.resource).await else {
            continue;
        };
        if registration.route == scheme {
            return Ok(AuthorizedProviderInvoke {
                scheme,
                operation: operation.to_string(),
                claim_owner: live_claim_owner,
                provider_name: surface.provider_name.clone(),
                bundle_cid: surface.bundle_cid.clone(),
                requires_install_grant: record.requires_install_grant
                    || surface.requires_install_grant,
            });
        }
    }

    Err(ProviderGrantAuthError::NotGranted(
        "provider claim changed or is no longer active. Ask the provider again.".to_string(),
    ))
}

pub(crate) async fn authorize(
    input: AuthorizeInvokeInput<'_>,
) -> Result<AuthorizedProviderInvoke, ProviderGrantAuthError> {
    authorize_dispatch(
        input.data_dir,
        input.registry,
        input.principal_id,
        input.executable_actor,
        ProviderInvokeSelector::InterfaceMethod {
            target_capsule: input.target_capsule,
            target_role: input.target_role,
            interface_id: input.interface_id,
            method: input.method,
        },
    )
    .await
}

pub(crate) async fn authorize_provider_route(
    data_dir: &Path,
    registry: Option<&ProviderRegistry>,
    principal_id: &str,
    executable_actor: &str,
    scheme: &str,
    operation: &str,
) -> Result<AuthorizedProviderInvoke, ProviderGrantAuthError> {
    authorize_dispatch(
        data_dir,
        registry,
        principal_id,
        executable_actor,
        ProviderInvokeSelector::ProviderRoute { scheme, operation },
    )
    .await
}

pub(crate) fn is_third_party_provider_candidate(
    target_role: &CapsuleRole,
    method: &CapsuleAffordanceDescriptor,
) -> bool {
    if *target_role == CapsuleRole::Provider {
        return true;
    }
    let Some(resource) = method.resource.as_deref() else {
        return false;
    };
    if is_system_only_backend_resource(resource) {
        return false;
    }
    let Some(("elastos", sub, rest)) = parse_resource_scheme(resource) else {
        return false;
    };
    if sub.is_empty() || rest.is_empty() {
        return false;
    }
    !is_reserved_or_builtin_scheme(&sub.to_ascii_lowercase())
}

fn record_matches_installed_provider(
    data_dir: &Path,
    principal_id: &str,
    record: &ProviderGrantRecord,
) -> bool {
    if !record_matches_app(data_dir, record) {
        return false;
    }
    resolve_installed_provider_surface(
        data_dir,
        principal_id,
        Some(&record.provider_capsule),
        &record.scheme,
    )
    .is_ok_and(|surface| {
        surface.manifest_sha256 == record.provider_manifest_sha256
            && surface.bundle_cid == record.provider_bundle_cid
            && surface.requires_install_grant == record.requires_install_grant
    })
}

pub(crate) fn pending_cards(
    data_dir: &Path,
    principal_id: &str,
) -> anyhow::Result<Vec<ProviderGrantRecord>> {
    let now = crate::auth::now_ts();
    let pending: Vec<ProviderGrantRecord> = read_store(data_dir)?
        .records
        .iter()
        .filter(|record| {
            record.principal_id == principal_id
                && matches!(
                    record.state,
                    ProviderGrantStatus::Requested { expires_at, .. } if expires_at > now
                )
        })
        .cloned()
        .collect();
    Ok(pending
        .into_iter()
        .filter(|record| {
            verify_signed_ask_decision(data_dir, record).is_ok()
                && record_matches_installed_provider(data_dir, principal_id, record)
        })
        .collect())
}

pub(crate) async fn active_cards(
    data_dir: &Path,
    _registry: Option<&ProviderRegistry>,
    principal_id: &str,
) -> anyhow::Result<Vec<ProviderGrantRecord>> {
    let now = crate::auth::now_ts();
    let active: Vec<ProviderGrantRecord> = read_store(data_dir)?
        .records
        .iter()
        .filter(|record| {
            record.principal_id == principal_id
                && matches!(
                    record.state,
                    ProviderGrantStatus::Granted { expires_at, .. } if expires_at > now
                )
        })
        .cloned()
        .collect();
    let mut cards = Vec::new();
    for record in active {
        if verify_signed_grant_decision(data_dir, &record).is_err()
            || !record_matches_installed_provider(data_dir, principal_id, &record)
        {
            continue;
        }
        cards.push(record);
    }
    Ok(cards)
}

pub(crate) fn step_up_request_value(record: &ProviderGrantRecord) -> serde_json::Value {
    let mut value = serde_json::json!({
        "request_id": record.request_id,
        "app": record.executable_actor,
        "app_manifest_sha256": record.app_manifest_sha256,
        "reason": record.reason,
        "provider": record.provider_capsule,
        "provider_manifest_sha256": record.provider_manifest_sha256,
        "claim_owner": record.claim_owner,
        "requires_install_grant": record.requires_install_grant,
        "interface": record.interface,
        "method": record.method,
        "resource": record.resource,
        "operation": record.operation,
        "action": record.action,
        "approval": record.approval,
    });
    if let Some(cid) = &record.provider_bundle_cid {
        value["provider_bundle_cid"] = cid.clone().into();
    }
    value
}

pub(crate) fn pending_step_up_request(
    data_dir: &Path,
    principal_id: &str,
    request_id: &str,
) -> anyhow::Result<serde_json::Value> {
    let store = read_store(data_dir)?;
    let now = crate::auth::now_ts();
    let record = store
        .records
        .iter()
        .find(|record| record.request_id == request_id)
        .context("provider grant request is not pending")?;
    anyhow::ensure!(
        record.principal_id == principal_id,
        "{request_id} belongs to a different principal"
    );
    anyhow::ensure!(
        matches!(
            record.state,
            ProviderGrantStatus::Requested { expires_at, .. } if expires_at > now
        ),
        "provider grant request is not pending"
    );
    verify_signed_ask_decision(data_dir, record)?;
    anyhow::ensure!(
        record_matches_installed_provider(data_dir, principal_id, record),
        "provider grant request is not pending"
    );
    Ok(step_up_request_value(record))
}

pub(crate) fn decide_pending_grant(
    data_dir: &Path,
    principal_id: &str,
    proof_binding_id: Option<String>,
    request_id: &str,
    approve: bool,
    verify_step_up: impl FnOnce(
        &ProviderGrantRecord,
        &serde_json::Value,
        &mut dyn FnMut() -> anyhow::Result<()>,
    ) -> anyhow::Result<()>,
) -> anyhow::Result<ProviderGrantRecord> {
    let mut record = with_locked_store(data_dir, false, |store| {
        let now = crate::auth::now_ts();
        let index = store
            .records
            .iter()
            .position(|record| record.request_id == request_id)
            .context("provider grant request is not pending")?;
        let current = store.records[index].clone();
        anyhow::ensure!(
            current.principal_id == principal_id,
            "{request_id} belongs to a different principal"
        );
        anyhow::ensure!(
            matches!(
                current.state,
                ProviderGrantStatus::Requested { expires_at, .. } if expires_at > now
            ),
            "provider grant request is not pending"
        );
        verify_signed_ask_decision(data_dir, &current)?;
        anyhow::ensure!(
            record_matches_installed_provider(data_dir, principal_id, &current),
            "provider grant request is not pending"
        );
        if approve {
            if requires_step_up(&current) && proof_binding_id.is_none() {
                anyhow::bail!("fresh passkey step-up required for user-approved provider grant");
            }
            store.records[index].state = ProviderGrantStatus::Granted {
                granted_at: now,
                expires_at: now.saturating_add(GRANT_TTL_SECS),
                by_principal_id: principal_id.to_string(),
                proof_binding_id,
            };
        } else {
            store.records[index].state = ProviderGrantStatus::Refused {
                by_principal_id: principal_id.to_string(),
                at: now,
            };
        }
        let event = crate::provider_install::sign_decision(
            data_dir,
            decision_event(
                &store.records[index],
                if approve { "approve" } else { "deny" },
                now,
            )?,
        )?;
        store.records[index].audit_copied = false;
        store.records[index].signed_decision = Some(event);
        let decided = store.records[index].clone();
        // Reject a decision that cannot fit even if every unrelated row is
        // reclaimed. The commit validates total capacity after audit replay.
        let mut reserved = decided.clone();
        reserved.audit_copied = true;
        validate_store(&ProviderGrantStore {
            schema: store.schema.clone(),
            records: vec![reserved],
        })?;
        // The callback validates passkey authority, commits this complete candidate,
        // then records token use. A grant-write failure leaves the token reusable.
        if approve {
            verify_step_up(&current, &step_up_request_value(&current), &mut || {
                preserve_prior_audit(data_dir, &current)
                    .context("provider grant audit copy is pending")?;
                reclaim_records(data_dir, store, now, Some(request_id));
                write_store(data_dir, store)
            })?;
        } else {
            // Commit the refusal and its prior signed event together. The audit
            // queue can be unavailable while enforcement and retry ownership persist.
            store.records[index].prior_audit.push(current.clone());
            reclaim_records(data_dir, store, now, Some(request_id));
            write_store(data_dir, store)?;
            if let Err(error) = replay_prior_audit(data_dir) {
                tracing::warn!(%error, "provider grant prior audit deferred during deny");
            }
        }
        Ok(store
            .records
            .iter()
            .find(|r| r.request_id == request_id)
            .context("decided provider grant missing")?
            .clone())
    })?;
    copy_decision_audit(data_dir, &mut record);
    Ok(record)
}

pub(crate) fn revoke_grant(
    data_dir: &Path,
    principal_id: &str,
    request_id: &str,
) -> anyhow::Result<ProviderGrantRecord> {
    let mut record = with_store(data_dir, false, |store| {
        let now = crate::auth::now_ts();
        let index = store
            .records
            .iter()
            .position(|record| record.request_id == request_id)
            .context("provider_grant_inactive: This grant has ended. Ask the provider again.")?;
        anyhow::ensure!(
            store.records[index].principal_id == principal_id,
            "{request_id} belongs to a different principal"
        );
        anyhow::ensure!(
            matches!(
                store.records[index].state,
                ProviderGrantStatus::Granted { expires_at, .. } if expires_at > now
            ),
            "provider_grant_inactive: This grant has ended. Ask the provider again."
        );
        let prior = store.records[index].clone();
        store.records[index].audit_copied = false;
        store.records[index].state = ProviderGrantStatus::Revoked {
            by_principal_id: principal_id.to_string(),
            at: now,
        };
        store.records[index].signed_decision = Some(crate::provider_install::sign_decision(
            data_dir,
            decision_event(&store.records[index], "revoke", now)?,
        )?);
        let decided = store.records[index].clone();
        persist_revocation(data_dir, &decided)?;
        if let Err(error) = preserve_prior_audit(data_dir, &prior) {
            tracing::warn!(%error, "provider grant prior audit deferred during revoke");
            store.records[index].prior_audit.push(prior);
        }
        let decided = store.records[index].clone();
        reclaim_records(data_dir, store, now, Some(request_id));
        Ok((decided, true))
    })?;
    copy_decision_audit(data_dir, &mut record);
    Ok(record)
}

fn copy_decision_audit(data: &Path, record: &mut ProviderGrantRecord) {
    let result = with_store(data, false, |store| {
        let Some(latest) = store.records.iter().find(|r| {
            r.request_id == record.request_id && r.signed_decision == record.signed_decision
        }) else {
            return Ok((false, false));
        };
        if !AuditCopy::default().can_drop(data, latest) {
            return Ok((false, false));
        }
        let mut changed = false;
        for existing in &mut store.records {
            if existing.request_id == record.request_id
                && existing.signed_decision == record.signed_decision
                && !existing.audit_copied
            {
                existing.audit_copied = true;
                existing.prior_audit.clear();
                changed = true;
            }
        }
        Ok((true, changed))
    });
    match result {
        Ok(copied) => {
            record.audit_copied = copied;
            if copied {
                record.prior_audit.clear();
            }
        }
        Err(error) => tracing::warn!(%error, "provider grant audit marker write failed"),
    }
}

#[cfg(all(test, unix))]
pub(crate) fn read_grant(
    data_dir: &Path,
    request_id: &str,
) -> anyhow::Result<Option<ProviderGrantRecord>> {
    Ok(read_store(data_dir)?
        .records
        .into_iter()
        .find(|record| record.request_id == request_id))
}

#[cfg(all(test, not(unix)))]
#[test]
fn provider_grants_refuse_unsupported_custody_before_read_or_decision() {
    let dir = tempfile::tempdir().unwrap();
    let error = with_store::<()>(dir.path(), true, |_| {
        panic!("unsupported custody evaluated a grant decision")
    })
    .unwrap_err();
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::Unsupported
    );
    let error = read_store(dir.path()).unwrap_err();
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::Unsupported
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn settled_bundle_grant_matches_served_cid_with_predecessor_registry_owner() {
    let dir = tempfile::tempdir().unwrap();
    let registry = std::sync::Arc::new(ProviderRegistry::new());
    let owner = ClaimOwner::Capsule {
        name: "predecessor-cid".into(),
        instance: "1".into(),
    };
    let surface = InstalledProviderSurface {
        provider_name: "example-provider".into(),
        bundle_cid: Some("successor-cid".into()),
        authority: serde_json::from_value(
            serde_json::json!({"reason": "Fixture", "capabilities": [{
            "resource": "elastos://example/*", "actions": ["read"], "operations": ["get"]
        }], "audit_events": ["example.read"]}),
        )
        .unwrap(),
        interfaces: Vec::new(),
        manifest_sha256: "fixture".into(),
        requires_install_grant: true,
    };
    assert!(
        !surface
            .matches_claim_owner(dir.path(), &registry, "example", &owner)
            .await
    );
    let provider = std::sync::Arc::new(
        elastos_runtime::provider::CapsuleProvider::with_elastos_namespace(
            std::sync::Arc::new(elastos_runtime::provider::ProviderBridge::from_io(
                tokio::io::empty(),
                tokio::io::sink(),
            )),
            "example",
        ),
    );
    provider_claims::register_capsule(&registry, &owner, provider)
        .await
        .unwrap();
    let running = crate::provider_install::running_bundle_fixture(
        dir.path(),
        &registry,
        owner.clone(),
        "example",
        "successor-cid",
    )
    .await;
    assert!(
        surface
            .matches_claim_owner(dir.path(), &registry, "example", &owner)
            .await
    );
    assert!(
        !surface
            .matches_claim_owner(dir.path(), &ProviderRegistry::new(), "example", &owner)
            .await
    );
    assert!(
        !surface
            .matches_claim_owner(dir.path(), &registry, "another-scheme", &owner)
            .await
    );
    drop(running);
    assert!(
        !surface
            .matches_claim_owner(dir.path(), &registry, "example", &owner)
            .await
    );
}

#[cfg(all(test, unix))]
mod decision_capacity_tests {
    use super::*;

    pub(super) fn pending() -> ProviderGrantRecord {
        ProviderGrantRecord {
            request_id: "request".into(),
            principal_id: "owner".into(),
            executable_actor: "app".into(),
            target_capsule: "provider".into(),
            provider_capsule: "provider".into(),
            claim_owner: "owner".into(),
            app_manifest_sha256: String::new(),
            provider_manifest_sha256: "a".repeat(64),
            provider_bundle_cid: None,
            audit_copied: false,
            prior_audit: Vec::new(),
            requires_install_grant: false,
            scheme: "example".into(),
            interface: "example.v1".into(),
            method: "read".into(),
            resource: "elastos://example/read".into(),
            operation: "read".into(),
            action: "read".into(),
            approval: AffordanceApprovalMode::User,
            reason: String::new(),
            state: ProviderGrantStatus::Requested {
                requested_at: 1,
                expires_at: u64::MAX,
            },
            signed_decision: None,
        }
    }

    pub(super) fn install_provider(data: &Path, record: &mut ProviderGrantRecord) {
        let dir = data.join("capsules/provider");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = serde_json::json!({
            "schema":"elastos.capsule/v1", "name":"provider", "version":"0.1.0",
            "role":"provider", "type":"native-provider", "entrypoint":"provider-bin",
            "runtime_abi":"elastos.provider-stdio/v1", "execution":"native-provider",
            "projections":["facts", "affordances", "gates"], "provides":"elastos://example/*",
            "authority":{"reason":"Decision fixture", "capabilities":[{
                "resource":"elastos://example/*", "actions":["read"], "operations":["read"]
            }], "audit_events":["example.read"]}
        });
        let bytes = serde_json::to_vec(&manifest).unwrap();
        let parsed: CapsuleManifest = serde_json::from_slice(&bytes).unwrap();
        parsed.validate().unwrap();
        std::fs::write(dir.join("capsule.json"), &bytes).unwrap();
        std::fs::write(
            data.join("components.json"),
            serde_json::to_vec(&serde_json::json!({
                "external":{"provider":{"install_path":"capsules/provider", "platforms":{}}},
                "capsules":{}, "profiles":{}
            }))
            .unwrap(),
        )
        .unwrap();
        record.provider_manifest_sha256 = hex::encode(Sha256::digest(&bytes));
        let app_dir = data.join("capsules/app");
        std::fs::create_dir_all(&app_dir).unwrap();
        let app = serde_json::json!({"schema":"elastos.capsule/v1", "name":"app", "version":"0.1.0", "role":"app", "type":"wasm", "entrypoint":"app.wasm", "asks":[]});
        std::fs::write(
            app_dir.join("capsule.json"),
            serde_json::to_vec(&app).unwrap(),
        )
        .unwrap();
        let path = data.join("components.json");
        let mut components: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        components["external"]["app"] =
            serde_json::json!({"install_path":"capsules/app", "platforms":{}});
        std::fs::write(path, serde_json::to_vec(&components).unwrap()).unwrap();
        record.app_manifest_sha256 = app_manifest_hash(data, "app").unwrap().unwrap();
    }

    pub(super) fn sign_ask(data: &Path, record: &mut ProviderGrantRecord) {
        let ProviderGrantStatus::Requested { requested_at, .. } = record.state else {
            panic!("not an ask")
        };
        record.signed_decision = Some(
            crate::provider_install::sign_decision(
                data,
                decision_event(record, "ask", requested_at).unwrap(),
            )
            .unwrap(),
        );
    }

    #[test]
    fn provider_grants_capacity_reserves_only_live_asks() {
        let mut store = ProviderGrantStore::empty();
        for index in 0..14 {
            let mut record = pending();
            record.request_id = format!("request-{index}");
            record.state = ProviderGrantStatus::Requested {
                requested_at: 1,
                expires_at: 1801,
            };
            store.records.push(record);
        }
        assert!(validate_approval_capacity(&store, 1800).is_err());
        assert!(validate_approval_capacity(&store, 1801).is_ok());
    }

    #[test]
    fn provider_grants_decisions_reclaim_other_rows_and_preserve_target() {
        for operation in ["approve", "deny", "revoke"] {
            let home = tempfile::tempdir().unwrap();
            elastos_identity::load_or_create_did(home.path()).unwrap();
            let now = crate::auth::now_ts();
            let mut target = pending();
            install_provider(home.path(), &mut target);
            target.state = ProviderGrantStatus::Requested {
                requested_at: now,
                expires_at: now + GRANT_TTL_SECS,
            };
            sign_ask(home.path(), &mut target);
            with_store(home.path(), true, |store| {
                store.records.push(target.clone());
                Ok(((), true))
            })
            .unwrap();
            if operation == "revoke" {
                decide_pending_grant(
                    home.path(),
                    "owner",
                    Some("proof".into()),
                    "request",
                    true,
                    |_, _, commit| commit(),
                )
                .unwrap();
            }
            with_store(home.path(), false, |store| {
                for kind in ["expired", "revoked", "refused", "stale", "tampered"] {
                    let mut record = target.clone();
                    record.request_id = kind.into();
                    match kind {
                        "expired" => {
                            record.state = ProviderGrantStatus::Requested {
                                requested_at: 1,
                                expires_at: 1 + GRANT_TTL_SECS,
                            }
                        }
                        "revoked" => {
                            record.state = ProviderGrantStatus::Revoked {
                                by_principal_id: "owner".into(),
                                at: 1,
                            }
                        }
                        "refused" => {
                            record.state = ProviderGrantStatus::Refused {
                                by_principal_id: "owner".into(),
                                at: 1,
                            }
                        }
                        "stale" => record.provider_manifest_sha256 = "b".repeat(64),
                        _ => {}
                    }
                    if matches!(record.state, ProviderGrantStatus::Requested { .. }) {
                        sign_ask(home.path(), &mut record);
                    }
                    if kind == "tampered" {
                        record.signed_decision.as_mut().unwrap().signature =
                            Some("tampered".into());
                    }
                    store.records.insert(0, record);
                }
                Ok(((), true))
            })
            .unwrap();
            if operation == "approve" {
                let path = home.path().join(RECORD_FILE);
                let before = std::fs::read(&path).unwrap();
                let error = decide_pending_grant(
                    home.path(),
                    "owner",
                    Some("proof".into()),
                    "request",
                    true,
                    |_, _, _| anyhow::bail!("step-up refused"),
                )
                .unwrap_err();
                assert_eq!(error.to_string(), "step-up refused");
                assert_eq!(std::fs::read(&path).unwrap(), before);
            }
            let decided = if operation == "revoke" {
                revoke_grant(home.path(), "owner", "request").unwrap()
            } else {
                decide_pending_grant(
                    home.path(),
                    "owner",
                    Some("proof".into()),
                    "request",
                    operation == "approve",
                    |_, _, commit| commit(),
                )
                .unwrap()
            };
            let store = read_store(home.path()).unwrap();
            assert_eq!(store.records.len(), 1, "{operation}");
            assert_eq!(
                serde_json::to_value(&store.records[0]).unwrap(),
                serde_json::to_value(&decided).unwrap()
            );
            assert_eq!(decided.signed_decision.unwrap().result, operation);
        }
    }

    #[test]
    fn provider_grants_reclaim_keeps_live_rows_on_uncertain_io() {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        let now = crate::auth::now_ts();
        let mut record = pending();
        install_provider(home.path(), &mut record);
        record.state = ProviderGrantStatus::Requested {
            requested_at: now,
            expires_at: now + GRANT_TTL_SECS,
        };
        sign_ask(home.path(), &mut record);
        let mut store = ProviderGrantStore::empty();
        store.records.push(record);
        let path = home.path().join("capsules/provider/capsule.json");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        reclaim_records(home.path(), &mut store, now, None);
        assert_eq!(store.records.len(), 1, "I/O uncertainty deleted a live ask");
        std::fs::remove_dir(&path).unwrap();
        reclaim_records(home.path(), &mut store, now, None);
        assert!(
            store.records.is_empty(),
            "confirmed missing provider retained a stale ask"
        );
    }

    #[test]
    fn provider_grants_r14_reclaim_uninstalled_bundle_preserves_native_with_same_key() {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        let now = crate::auth::now_ts();
        let mut native = pending();
        install_provider(home.path(), &mut native);
        native.state = ProviderGrantStatus::Requested {
            requested_at: now,
            expires_at: now + GRANT_TTL_SECS,
        };
        sign_ask(home.path(), &mut native);
        let mut bundle = native.clone();
        bundle.request_id = "uninstalled-bundle".into();
        bundle.requires_install_grant = true;
        bundle.provider_bundle_cid = Some("uninstalled-cid".into());
        sign_ask(home.path(), &mut bundle);
        assert_eq!(
            reclaim_surface_identity(home.path(), &bundle).unwrap(),
            None
        );
        let mut store = ProviderGrantStore::empty();
        store.records = vec![bundle.clone(), native.clone()];
        reclaim_records(home.path(), &mut store, now, None);
        assert_eq!(store.records, vec![native]);
        std::fs::remove_file(home.path().join("components.json")).unwrap();
        assert_eq!(
            reclaim_surface_identity(home.path(), &bundle).unwrap(),
            None
        );
        store.records.push(bundle);
        reclaim_records(home.path(), &mut store, now, None);
        assert!(store.records.is_empty());
    }

    #[test]
    fn provider_grants_r14_optional_fields_preserve_native_signatures_and_bind_bundle() {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        let mut record = pending();
        record.state = ProviderGrantStatus::Requested {
            requested_at: 1,
            expires_at: 1 + GRANT_TTL_SECS,
        };
        sign_ask(home.path(), &mut record);
        let value = serde_json::to_value(&record).unwrap();
        assert!(value.get("provider_bundle_cid").is_none());
        assert!(value.get("audit_copied").is_none());
        let loaded: ProviderGrantRecord = serde_json::from_value(value).unwrap();
        verify_signed_ask_decision(home.path(), &loaded).unwrap();
        record.requires_install_grant = true;
        record.provider_bundle_cid = Some("bundle-v1".into());
        sign_ask(home.path(), &mut record);
        verify_signed_ask_decision(home.path(), &record).unwrap();
        record.provider_bundle_cid = Some("bundle-v2".into());
        assert!(verify_signed_ask_decision(home.path(), &record).is_err());
        record.provider_bundle_cid = None;
        sign_ask(home.path(), &mut record);
        assert!(verify_signed_ask_decision(home.path(), &record).is_err());
        record.provider_bundle_cid = Some("bundle-v1".into());
        record.state = ProviderGrantStatus::Granted {
            granted_at: 1,
            expires_at: 1 + GRANT_TTL_SECS,
            by_principal_id: record.principal_id.clone(),
            proof_binding_id: None,
        };
        record.signed_decision = Some(
            crate::provider_install::sign_decision(
                home.path(),
                decision_event(&record, "approve", 1).unwrap(),
            )
            .unwrap(),
        );
        verify_signed_grant_decision(home.path(), &record).unwrap();
        record.provider_bundle_cid = Some("bundle-v2".into());
        assert!(verify_signed_grant_decision(home.path(), &record).is_err());
        record.provider_bundle_cid = None;
        record.signed_decision = Some(
            crate::provider_install::sign_decision(
                home.path(),
                decision_event(&record, "approve", 1).unwrap(),
            )
            .unwrap(),
        );
        assert!(verify_signed_grant_decision(home.path(), &record).is_err());
    }

    #[test]
    fn provider_grants_audit_copy_deduplicates_event_id() {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        let mut record = pending();
        record.state = ProviderGrantStatus::Requested {
            requested_at: 1,
            expires_at: 1 + GRANT_TTL_SECS,
        };
        record.signed_decision = Some(
            crate::provider_install::sign_decision(
                home.path(),
                decision_event(&record, "ask", 1).unwrap(),
            )
            .unwrap(),
        );
        with_store(home.path(), true, |store| {
            store.records.push(record.clone());
            Ok(((), true))
        })
        .unwrap();
        copy_decision_audit(home.path(), &mut record);
        let before = crate::auth::load_auth_state(home.path()).unwrap();
        assert_eq!(before.audit.len(), 1);
        copy_decision_audit(home.path(), &mut record);
        let after = crate::auth::load_auth_state(home.path()).unwrap();
        assert_eq!(after.audit, before.audit);
        assert_eq!(after.audit_chain_state, before.audit_chain_state);
    }

    #[test]
    fn provider_grants_r16_bundle_revoke_reclaims_before_byte_limit_during_audit_outage() {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        let now = crate::auth::now_ts();
        let mut target = pending();
        install_provider(home.path(), &mut target);
        target.provider_bundle_cid = Some("bundle-fixture".into());
        target.reason = "r".repeat(4096);
        target.state = ProviderGrantStatus::Requested {
            requested_at: now,
            expires_at: now + GRANT_TTL_SECS,
        };
        sign_ask(home.path(), &mut target);
        let mut stale = pending();
        stale.request_id = "expired".into();
        stale.state = ProviderGrantStatus::Requested {
            requested_at: 1,
            expires_at: 2,
        };
        stale.audit_copied = true;
        let mut store = ProviderGrantStore::empty();
        store.records = vec![target, stale];
        let size = validate_store(&store).unwrap().len();
        store.records[1].reason = "s".repeat(MAX_STORE_BYTES - size - 128);
        with_store(home.path(), true, |candidate| {
            *candidate = store;
            Ok(((), true))
        })
        .unwrap();
        std::fs::write(crate::auth::auth_state_path(home.path()).unwrap(), "{").unwrap();
        crate::auth_state_files::write_secret_bytes_atomic(&home.path().join(AUDIT_QUEUE), b"{")
            .unwrap();
        revoke_grants_for_bundles(home.path(), &["bundle-fixture".into()]).unwrap();
        let store = read_store(home.path()).unwrap();
        assert_eq!(store.records.len(), 1);
        assert!(matches!(
            store.records[0].state,
            ProviderGrantStatus::Revoked { .. }
        ));
        assert!(
            !store.records[0].prior_audit.is_empty(),
            "audit retry was lost"
        );
        let before = std::fs::read(home.path().join(RECORD_FILE)).unwrap();
        fail_grant_writes_for_test(home.path(), true);
        revoke_grants_for_bundles(home.path(), &["bundle-fixture".into()]).unwrap();
        fail_grant_writes_for_test(home.path(), false);
        assert_eq!(
            before,
            std::fs::read(home.path().join(RECORD_FILE)).unwrap()
        );
    }

    #[test]
    fn provider_grants_validate_binding_and_size_before_step_up() {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        let mut store = ProviderGrantStore::empty();
        let mut record = pending();
        install_provider(home.path(), &mut record);
        let now = crate::auth::now_ts();
        record.state = ProviderGrantStatus::Requested {
            requested_at: now,
            expires_at: now.saturating_add(GRANT_TTL_SECS),
        };
        record.signed_decision = Some(
            crate::provider_install::sign_decision(
                home.path(),
                decision_event(&record, "ask", now).unwrap(),
            )
            .unwrap(),
        );
        store.records.push(record);
        with_store(home.path(), true, |candidate| {
            *candidate = store.clone();
            Ok(((), true))
        })
        .unwrap();
        let error = decide_pending_grant(home.path(), "owner", None, "request", true, |_, _, _| {
            panic!("missing binding spent step-up")
        })
        .unwrap_err();
        assert!(error.to_string().contains("fresh passkey"));
        store.records[0].reason =
            "x".repeat((MAX_STORE_BYTES - validate_store(&store).unwrap().len()) / 2);
        sign_ask(home.path(), &mut store.records[0]);
        assert!(validate_store(&store).unwrap().len() <= MAX_STORE_BYTES);
        assert!(validate_approval_capacity(&store, now).is_err());
        with_store(home.path(), true, |candidate| {
            *candidate = store;
            Ok(((), true))
        })
        .unwrap();
        let error = decide_pending_grant(
            home.path(),
            "owner",
            Some("proof".into()),
            "request",
            true,
            |_, _, _| panic!("oversize candidate spent step-up"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("byte bound"), "{error}");
        assert!(read_grant(home.path(), "request")
            .unwrap()
            .unwrap()
            .signed_decision
            .is_some_and(|event| event.event_type == "provider.grant.ask"));
    }
}

#[cfg(all(test, unix))]
#[test]
fn provider_grants_audit_copy_failure_keeps_durable_decisions() {
    let home = tempfile::tempdir().unwrap();
    elastos_identity::load_or_create_did(home.path()).unwrap();
    // Reuse a realistic pending record shape from the decision fixture.
    let mut record: ProviderGrantRecord = serde_json::from_value(serde_json::json!({
        "request_id":"request", "principal_id":"owner", "executable_actor":"app",
        "target_capsule":"provider", "provider_capsule":"provider", "claim_owner":"owner",
        "provider_manifest_sha256":"manifest", "requires_install_grant":false,
        "scheme":"example", "interface":"example.v1", "method":"read",
        "resource":"elastos://example/read", "operation":"read", "action":"read",
        "approval":"runtime_policy", "reason":"Audit copy failure fixture",
        "state":{"status":"requested", "requested_at":1, "expires_at":u64::MAX}
    }))
    .unwrap();
    decision_capacity_tests::install_provider(home.path(), &mut record);
    let now = crate::auth::now_ts();
    record.state = ProviderGrantStatus::Requested {
        requested_at: now,
        expires_at: now.saturating_add(GRANT_TTL_SECS),
    };
    record.signed_decision = Some(
        crate::provider_install::sign_decision(
            home.path(),
            decision_event(&record, "ask", now).unwrap(),
        )
        .unwrap(),
    );
    with_store(home.path(), true, |store| {
        store.records.push(record.clone());
        Ok(((), true))
    })
    .unwrap();
    let auth_path = crate::auth::auth_state_path(home.path()).unwrap();
    std::fs::create_dir_all(&auth_path).unwrap();
    for approve in [false, true] {
        with_store(home.path(), true, |store| {
            store.records[0] = record.clone();
            Ok(((), true))
        })
        .unwrap();
        let decided = decide_pending_grant(
            home.path(),
            "owner",
            None,
            "request",
            approve,
            |_, _, persist| persist(),
        )
        .unwrap();
        assert_eq!(
            read_grant(home.path(), "request").unwrap().unwrap(),
            decided
        );
        assert_eq!(
            decided.signed_decision.unwrap().event_type,
            if approve {
                "provider.grant.approve"
            } else {
                "provider.grant.deny"
            }
        );
    }
    record = revoke_grant(home.path(), "owner", "request").unwrap();
    assert!(matches!(record.state, ProviderGrantStatus::Revoked { .. }));
    assert_eq!(read_grant(home.path(), "request").unwrap().unwrap(), record);
    assert_eq!(
        record.signed_decision.unwrap().event_type,
        "provider.grant.revoke"
    );
}

#[cfg(test)]
#[test]
fn provider_grants_declared_actions_follow_risk_and_strictest_fallback() {
    let actions = ["read", "message", "write", "delete", "execute", "admin"];
    for (risk, preferred, minimum) in [
        (AffordanceRisk::Read, "read", 0),
        (AffordanceRisk::Write, "write", 1),
        (AffordanceRisk::Payment, "write", 2),
        (AffordanceRisk::Rights, "write", 2),
        (AffordanceRisk::Launch, "execute", 4),
        (AffordanceRisk::Actuator, "execute", 4),
        (AffordanceRisk::Privileged, "admin", 5),
    ] {
        for mask in 0..64 {
            let declared: Vec<_> = actions
                .iter()
                .enumerate()
                .filter(|(index, _)| mask & (1 << index) != 0)
                .map(|(_, action)| *action)
                .collect();
            let authority: ProviderAuthority = serde_json::from_value(serde_json::json!({
                "reason":"Action matrix", "capabilities":[{"resource":"elastos://example/*", "operations":["get"], "actions":declared}], "audit_events":[]
            })).unwrap();
            let expected = if declared.contains(&preferred) {
                Some(preferred)
            } else {
                declared
                    .last()
                    .copied()
                    .filter(|word| actions.iter().position(|a| a == word).unwrap() >= minimum)
            };
            assert_eq!(
                declared_provider_action(&authority, "elastos://example/get", "get", &risk),
                expected,
                "{risk:?}: {declared:?}"
            );
            let synthesized = synthesize_bundle_provider_interfaces("example", &authority);
            assert_eq!(
                synthesized
                    .iter()
                    .flat_map(|interface| &interface.methods)
                    .count(),
                usize::from(mask != 0),
                "{declared:?}"
            );
        }
    }
}

#[cfg(all(test, unix))]
mod round15_tests {
    use super::decision_capacity_tests::{install_provider, pending, sign_ask};
    use super::*;

    fn fixture() -> (tempfile::TempDir, ProviderGrantRecord) {
        let home = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(home.path()).unwrap();
        let mut record = pending();
        install_provider(home.path(), &mut record);
        let now = crate::auth::now_ts();
        record.state = ProviderGrantStatus::Requested {
            requested_at: now,
            expires_at: now + GRANT_TTL_SECS,
        };
        sign_ask(home.path(), &mut record);
        with_store(home.path(), true, |store| {
            store.records.push(record.clone());
            Ok(((), true))
        })
        .unwrap();
        (home, record)
    }

    #[test]
    fn provider_grants_r15_revocation_ledger_requires_signed_owner_custody() {
        use std::os::unix::fs::PermissionsExt as _;
        let (home, mut grant) = fixture();
        let now = crate::auth::now_ts();
        grant.state = ProviderGrantStatus::Granted {
            granted_at: now,
            expires_at: now + GRANT_TTL_SECS,
            by_principal_id: "owner".into(),
            proof_binding_id: Some("proof".into()),
        };
        grant.signed_decision = Some(
            crate::provider_install::sign_decision(
                home.path(),
                decision_event(&grant, "approve", now).unwrap(),
            )
            .unwrap(),
        );
        let mut revoked = grant.clone();
        revoked.request_id = "other-grant".into();
        revoked.state = ProviderGrantStatus::Revoked {
            by_principal_id: "owner".into(),
            at: now,
        };
        revoked.signed_decision = Some(
            crate::provider_install::sign_decision(
                home.path(),
                decision_event(&revoked, "revoke", now).unwrap(),
            )
            .unwrap(),
        );
        persist_revocation(home.path(), &revoked).unwrap();
        verify_signed_grant_decision(home.path(), &grant).unwrap();
        let path = home.path().join(REVOCATIONS);
        let saved = std::fs::read(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(verify_signed_grant_decision(home.path(), &grant).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::write(&path, b"corrupt").unwrap();
        assert!(verify_signed_grant_decision(home.path(), &grant).is_err());
        std::fs::write(&path, saved).unwrap();
        verify_signed_grant_decision(home.path(), &grant).unwrap();
    }

    #[test]
    fn provider_grants_r15_app_manifest_hash_is_signed() {
        let (home, mut record) = fixture();
        record.app_manifest_sha256 = "b".repeat(64);
        assert!(verify_signed_ask_decision(home.path(), &record).is_err());
    }

    #[test]
    fn provider_grants_r15_unverifiable_decisions_emit_a_warning() {
        #[derive(Clone)]
        struct Log(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Log {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let (home, mut record) = fixture();
        record.signed_decision.as_mut().unwrap().signature = Some("invalid".into());
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let output = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(move || Log(output.clone()))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            assert!(AuditCopy::default().can_drop(home.path(), &record));
        });
        let bytes = captured.lock().unwrap();
        let logged = std::str::from_utf8(&bytes).unwrap();
        assert!(
            logged.contains("discarding unverifiable provider grant audit decision")
                && logged.contains(&record.request_id),
            "{logged}"
        );
    }

    #[test]
    fn provider_grants_r15_reclaim_preserves_uncertain_app_io() {
        let (home, record) = fixture();
        let path = home.path().join("capsules/app/capsule.json");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        with_store(home.path(), false, |store| {
            reclaim_records(home.path(), store, crate::auth::now_ts(), None);
            Ok(((), true))
        })
        .unwrap();
        assert!(read_grant(home.path(), &record.request_id)
            .unwrap()
            .is_some());
        std::fs::remove_dir(&path).unwrap();
        with_store(home.path(), false, |store| {
            reclaim_records(home.path(), store, crate::auth::now_ts(), None);
            Ok(((), true))
        })
        .unwrap();
        assert!(read_grant(home.path(), &record.request_id)
            .unwrap()
            .is_none());
    }

    #[test]
    fn provider_grants_r15_floor_covers_all_risks_and_unknown_actions() {
        for risk in [
            AffordanceRisk::Read,
            AffordanceRisk::Write,
            AffordanceRisk::Payment,
            AffordanceRisk::Rights,
            AffordanceRisk::Launch,
            AffordanceRisk::Actuator,
            AffordanceRisk::Privileged,
        ] {
            for declared in [
                AffordanceApprovalMode::None,
                AffordanceApprovalMode::RuntimePolicy,
                AffordanceApprovalMode::User,
            ] {
                for action in ["read", "message", "write", "execute", "unknown"] {
                    let mut record = pending();
                    record.action = action.into();
                    record.approval = effective_approval(&declared, &risk, action);
                    assert_eq!(
                        requires_step_up(&record),
                        !(declared == AffordanceApprovalMode::RuntimePolicy
                            && risk == AffordanceRisk::Read
                            && action == "read")
                    );
                }
            }
        }
    }

    #[test]
    fn provider_grants_r15_signed_reason_and_future_clock() {
        let (home, mut record) = fixture();
        record.reason = "Changed after signature".into();
        assert!(verify_signed_ask_decision(home.path(), &record).is_err());
        for reason in ["a\u{202e}b", "a\u{200b}b", "a\u{e0001}b"] {
            assert!(sanitize_reason(reason).is_err());
        }
        let future = crate::auth::now_ts() + 120;
        record.state = ProviderGrantStatus::Requested {
            requested_at: future,
            expires_at: future + GRANT_TTL_SECS,
        };
        sign_ask(home.path(), &mut record);
        assert!(verify_signed_ask_decision(home.path(), &record).is_err());
        record.state = ProviderGrantStatus::Granted {
            granted_at: future,
            expires_at: future + GRANT_TTL_SECS,
            by_principal_id: "owner".into(),
            proof_binding_id: Some("proof".into()),
        };
        record.signed_decision = Some(
            crate::provider_install::sign_decision(
                home.path(),
                decision_event(&record, "approve", future).unwrap(),
            )
            .unwrap(),
        );
        assert!(verify_signed_grant_decision(home.path(), &record).is_err());
    }

    #[test]
    fn provider_grants_r15_legacy_app_hash_reclaims_without_wedging_store() {
        let (home, record) = fixture();
        let mut value = serde_json::to_value(record).unwrap();
        value.as_object_mut().unwrap().remove("app_manifest_sha256");
        let mut legacy: ProviderGrantRecord = serde_json::from_value(value).unwrap();
        sign_ask(home.path(), &mut legacy);
        assert!(!record_matches_app(home.path(), &legacy));
        with_store(home.path(), false, |store| {
            store.records = vec![legacy];
            reclaim_records(home.path(), store, crate::auth::now_ts(), None);
            Ok(((), true))
        })
        .unwrap();
        assert!(read_store(home.path()).unwrap().records.is_empty());
    }

    #[test]
    fn provider_grants_r15_bad_audit_queue_cannot_block_revoke_or_deny() {
        use std::os::unix::fs::PermissionsExt as _;
        for fault in ["corrupt", "loose", "full"] {
            for approve in [false, true] {
                let (home, record) = fixture();
                if approve {
                    decide_pending_grant(
                        home.path(),
                        "owner",
                        Some("proof".into()),
                        "request",
                        true,
                        |_, _, commit| commit(),
                    )
                    .unwrap();
                }
                with_store(home.path(), false, |store| {
                    store.records[0].audit_copied = false;
                    Ok(((), true))
                })
                .unwrap();
                let auth = crate::auth::auth_state_path(home.path()).unwrap();
                let saved_auth = std::fs::read(&auth).ok();
                if auth.exists() {
                    std::fs::remove_file(&auth).unwrap();
                }
                std::fs::create_dir(&auth).unwrap();
                let path = home.path().join(AUDIT_QUEUE);
                let bytes = if fault == "full" {
                    let rows = (0..MAX_RECORDS)
                        .map(|index| {
                            let mut row = record.clone();
                            row.request_id = format!("queued-{index}");
                            row.audit_copied = false;
                            sign_ask(home.path(), &mut row);
                            row
                        })
                        .collect();
                    validate_store(&ProviderGrantStore {
                        schema: STORE_SCHEMA.into(),
                        records: rows,
                    })
                    .unwrap()
                } else {
                    b"corrupt".to_vec()
                };
                crate::auth_state_files::write_secret_bytes_atomic(&path, &bytes).unwrap();
                if fault == "loose" {
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
                        .unwrap();
                }
                let decided = if approve {
                    revoke_grant(home.path(), "owner", "request").unwrap()
                } else {
                    decide_pending_grant(
                        home.path(),
                        "owner",
                        None,
                        "request",
                        false,
                        |_, _, commit| commit(),
                    )
                    .unwrap()
                };
                assert!(matches!(
                    decided.state,
                    ProviderGrantStatus::Refused { .. } | ProviderGrantStatus::Revoked { .. }
                ));
                assert!(
                    !decided.prior_audit.is_empty(),
                    "prior audit needs durable retry ownership: {fault}"
                );
                std::fs::remove_dir(&auth).unwrap();
                if let Some(bytes) = saved_auth {
                    std::fs::write(&auth, bytes).unwrap();
                }
                let mut retried = decided;
                copy_decision_audit(home.path(), &mut retried);
                assert!(retried.audit_copied);
                let state = crate::auth::load_auth_state(home.path()).unwrap();
                assert!(state
                    .audit
                    .iter()
                    .any(|e| e.event_type == "provider.grant.ask"
                        || e.event_type == APPROVE_OPERATION));
            }
        }
    }

    #[test]
    fn provider_grants_r15_stale_concurrent_audit_copy_stays_once_after_rollover() {
        let (home, mut record) = fixture();
        let stale = record.clone();
        std::thread::scope(|scope| {
            for _ in 0..2 {
                let mut copy = stale.clone();
                let path = home.path();
                scope.spawn(move || copy_decision_audit(path, &mut copy));
            }
        });
        let event_id = record.signed_decision.as_ref().unwrap().event_id.clone();
        assert_eq!(
            crate::auth::load_auth_state(home.path())
                .unwrap()
                .audit
                .iter()
                .filter(|e| e.event_id == event_id)
                .count(),
            1
        );
        let mut event = record.signed_decision.clone().unwrap();
        for index in 0..513 {
            event.event_id = format!("rollover-{index}");
            event.event_type = "fixture".into();
            crate::auth::append_audit_event(home.path(), event.clone()).unwrap();
        }
        copy_decision_audit(home.path(), &mut record);
        assert!(record.audit_copied);
        assert!(!crate::auth::load_auth_state(home.path())
            .unwrap()
            .audit
            .iter()
            .any(|e| e.event_id == event_id));
    }
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn provider_grants_r15_pinned_snapshot_fences_both_replacement_orders() {
    use elastos_runtime::provider::{Provider, ProviderError, ResourceRequest, ResourceResponse};
    use std::sync::Arc;
    struct Version(&'static str);
    #[async_trait::async_trait]
    impl Provider for Version {
        fn schemes(&self) -> Vec<&'static str> {
            vec!["example"]
        }
        fn name(&self) -> &'static str {
            "version-probe"
        }
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            unreachable!()
        }
        async fn send_raw(
            &self,
            _: &serde_json::Value,
        ) -> Result<serde_json::Value, ProviderError> {
            Ok(self.0.into())
        }
    }
    let home = tempfile::tempdir().unwrap();
    let registry = Arc::new(ProviderRegistry::new());
    let owner = ClaimOwner::Capsule {
        name: "provider".into(),
        instance: "fixture".into(),
    };
    provider_claims::register_capsule(&registry, &owner, Arc::new(Version("v1")))
        .await
        .unwrap();
    let running_v1 = crate::provider_install::running_bundle_fixture(
        home.path(),
        &registry,
        owner.clone(),
        "example",
        "v1",
    )
    .await;
    let authorized = AuthorizedProviderInvoke {
        scheme: "example".into(),
        operation: "read".into(),
        claim_owner: owner.canonical_key().unwrap(),
        requires_install_grant: true,
        provider_name: "provider".into(),
        bundle_cid: Some("v1".into()),
    };
    let (claim, pinned) = provider_claims::live_claim(&registry, "example")
        .await
        .unwrap();
    assert!(
        authorized
            .matches_live_owner(home.path(), &registry, &claim, &pinned)
            .await
    );
    // Barrier: dispatch resumes only after the registration has changed.
    let (changed_tx, changed_rx) = tokio::sync::oneshot::channel();
    let updating_registry = registry.clone();
    let updating_owner = owner.clone();
    let update = tokio::spawn(async move {
        provider_claims::register_capsule(
            &updating_registry,
            &updating_owner,
            Arc::new(Version("v2")),
        )
        .await
        .unwrap();
        changed_tx.send(()).unwrap();
    });
    changed_rx.await.unwrap();
    assert_eq!(
        pinned
            .send_raw(&serde_json::json!({"op":"read"}))
            .await
            .unwrap(),
        "v1"
    );
    let (_, v2) = provider_claims::live_claim(&registry, "example")
        .await
        .unwrap();
    assert!(
        !authorized
            .matches_live_owner(home.path(), &registry, &owner, &v2)
            .await,
        "v2 snapshot accepted against v1 running entry"
    );
    drop(running_v1);
    let _running_v2 = crate::provider_install::running_bundle_fixture(
        home.path(),
        &registry,
        owner.clone(),
        "example",
        "v2",
    )
    .await;
    assert!(
        !authorized
            .matches_live_owner(home.path(), &registry, &owner, &pinned)
            .await,
        "v1 snapshot accepted against v2 running entry"
    );
    update.await.unwrap();
}

#[cfg(all(test, unix))]
#[tokio::test]
async fn provider_grants_r15_bundle_names_and_test_instances_cannot_replace_live_cid() {
    let home = tempfile::tempdir().unwrap();
    let registry = ProviderRegistry::new();
    for owner in [
        ClaimOwner::Capsule {
            name: "cid".into(),
            instance: "1".into(),
        },
        ClaimOwner::Capsule {
            name: "provider".into(),
            instance: "bundle:cid".into(),
        },
    ] {
        assert!(
            !matches_bundle_cid(
                home.path(),
                &registry,
                "example",
                &owner,
                "provider",
                Some("cid")
            )
            .await
        );
    }
}
