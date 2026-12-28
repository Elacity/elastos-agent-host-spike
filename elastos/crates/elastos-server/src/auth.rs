//! Runtime-owned authentication state for proof-bound sessions.

use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

use aes_gcm::{
    aead::{Aead, Payload},
    Aes256Gcm, KeyInit, Nonce,
};
use anyhow::{anyhow, Context};
use base64::Engine as _;
use elastos_common::localhost::rooted_localhost_fs_path;
use elastos_runtime::auth::{
    validate_principal_root_protection, AuthChallengeV1, AuthSessionGrantV1, PrincipalId,
    PrincipalRootProtectionV1, PrincipalRootProtectorKind, PrincipalRootRecoveryArchiveV1,
    ProofBinding, ProofBindingKind, RecoveryKitV1, RuntimeAuditEventV1,
    DEFAULT_PRINCIPAL_ROOT_CIPHER,
};
use hkdf::Hkdf;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::auth_state_files::{
    ensure_regular_auth_parent, home_key, home_mutex, observe_optional_regular_file_identity,
    open_regular_lock_file, regular_file_identity_from_metadata, sync_parent_directory,
    write_secret_bytes_atomic, write_secret_json_atomic, HomeMutexes, RegularFileIdentity,
};
use crate::home_key_custody::SecretKey32;
use crate::host_lock::FileLock;
use reads::{RootDataKey, PUT_BACK_BOTH};

#[path = "auth_creator_kit_coverage.rs"]
mod creator_kit_coverage;
pub(crate) mod envelope_bound;
mod object_adapter;
#[cfg(all(test, unix))]
pub(crate) use object_adapter::before_the_next_object_commit;
pub(crate) use object_adapter::{
    principal_root_object_content_bound, protect_legacy_plaintext_principal_root_object,
};
use object_adapter::{
    read_principal_root_object_locked, read_protected_principal_root_object_file,
    write_principal_root_object_locked_unchecked,
};
mod verified_launch_token_signer;
pub(crate) use verified_launch_token_signer::{
    VerifiedLaunchTokenSigner, HOME_LAUNCH_TOKEN_DOMAIN,
};

/// Test-only record of principal-root object reads and writes, and of raw
/// filesystem reads Library makes through its test `fs` facade, so a row can
/// prove that an unresolved principal touches no path the id rule names.
#[cfg(test)]
pub(crate) mod principal_object_io {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex};

    #[derive(Default)]
    struct Ops {
        reads: Vec<PathBuf>,
        writes: Vec<PathBuf>,
    }

    static OPS: LazyLock<Mutex<HashMap<PathBuf, Ops>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    /// Reads that have a path and no data directory, matched back by prefix.
    static RAW_READS: LazyLock<Mutex<Vec<PathBuf>>> = LazyLock::new(|| Mutex::new(Vec::new()));

    fn record(data_dir: &Path, path: &Path, write: bool) {
        let mut ops = OPS.lock().unwrap();
        let entry = ops.entry(data_dir.to_path_buf()).or_default();
        if write {
            entry.writes.push(path.to_path_buf());
        } else {
            entry.reads.push(path.to_path_buf());
        }
    }

    pub(crate) fn record_read(data_dir: &Path, path: &Path) {
        record(data_dir, path, false);
    }

    pub(crate) fn record_write(data_dir: &Path, path: &Path) {
        record(data_dir, path, true);
    }

    /// A `std::fs` read that does not know its data directory. `reads` reports
    /// it for every data directory that is a prefix of `path`.
    pub(crate) fn record_raw_read(path: &Path) {
        RAW_READS.lock().unwrap().push(path.to_path_buf());
    }

    #[cfg(unix)]
    pub(crate) fn reads(data_dir: &Path) -> Vec<PathBuf> {
        let mut reads = OPS
            .lock()
            .unwrap()
            .get(data_dir)
            .map(|ops| ops.reads.clone())
            .unwrap_or_default();
        reads.extend(
            RAW_READS
                .lock()
                .unwrap()
                .iter()
                .filter(|path| path.starts_with(data_dir))
                .cloned(),
        );
        reads
    }

    #[cfg(unix)]
    pub(crate) fn writes(data_dir: &Path) -> Vec<PathBuf> {
        OPS.lock()
            .unwrap()
            .get(data_dir)
            .map(|ops| ops.writes.clone())
            .unwrap_or_default()
    }
}

pub(crate) mod archive_custody;
mod owner_audit;
pub(crate) mod reads;
#[cfg(unix)]
pub(crate) mod recovery_archive_custody;
pub(crate) mod setup_lifecycle;
#[cfg(all(test, unix))]
use reads::stored_principal_kind;
pub use reads::{
    active_passkey_principals, ensure_recovered_root_reassignable, guest_registration_enabled,
    is_auth_session_active, list_passkey_principals, load_active_session_grant,
    load_principal_for_proof_binding, load_principal_root_protection,
};
pub(crate) use reads::{
    confirmed_initial_profile_name, ensure_person_still_receives, load_owner_principals,
    owner_setup_pending, principal_stored_localhost_root, stored_principal_record,
};
use reads::{scan_principal_root_with_protection, validate_principal_root_object_binding_in_state};
pub(crate) mod wallet_signin;
// The frozen rc.1 wallet sign-in fixture is reached through a test-only child
// module: a `#[path]` leaving this folder here would make the trusted-code
// count (scripts/trusted-code.py) refuse this listed file.
#[cfg(test)]
mod rc1_fixture;
pub(crate) use creator_kit_coverage::{
    creator_kit_coverage_mint_ids, load_creator_kit_export_coverage,
    mark_recovery_kit_handed_to_person, profile_coverage_from_people_identity,
    record_full_recovery_kit_export, CreatorKitExportCoverage,
};

const AUTH_STATE_SCHEMA: &str = "elastos.auth.state/v1";
pub(crate) const AUTH_SESSION_TTL_SECS: u64 = 12 * 60 * 60;
const AUTH_STATE_ROOT: &str = "ElastOS/System/Auth";
const AUTH_STATE_FILE: &str = "auth-state.json";
const AUDIT_CHAIN_REQUIRED_FILE: &str = "audit-chain-required.json";
const RECOVERY_ARCHIVE_KEY_FILE: &str = "recovery-archive.key";
const AUDIT_EVENT_DOMAIN: &str = "elastos.audit.event.v1";
const AUDIT_CHAIN_SCHEMA: &str = "elastos.audit.chain-link/v1";
const AUDIT_CHAIN_DOMAIN: &str = "elastos.audit.chain-link.v1";
const AUDIT_CHAIN_GENESIS: &str = "sha256:genesis";
const AUDIT_CHAIN_STATE_SCHEMA: &str = "elastos.audit.chain-state/v1";
const AUDIT_CHAIN_STATE_DOMAIN: &str = "elastos.audit.chain-state.v1";
const AUDIT_CHAIN_ANCHOR_SCHEMA: &str = "elastos.audit.chain-anchor/v1";
const AUDIT_CHAIN_ANCHOR_DOMAIN: &str = "elastos.audit.chain-anchor.v1";
const AUDIT_CHAIN_ACTIVATION_SCHEMA: &str = "elastos.audit.chain-activation/v2";
const AUDIT_CHAIN_ACTIVATION_DOMAIN: &str = "elastos.audit.chain-activation.v2";
pub(crate) const AUDIT_RETENTION_LIMIT: usize = 512;
const RECOVERY_DESCRIPTOR_SCHEMA: &str = "elastos.principal.root-descriptor/v1";
pub(crate) const PRINCIPAL_ROOT_OBJECT_SCHEMA: &str = "elastos.principal-root.object/v1";
pub const PROTECTED_PRINCIPAL_ROOT_OBJECT_NOT_ENCRYPTED: &str =
    "protected principal-root object is not encrypted";
pub const PROTECTED_PRINCIPAL_ROOT_OBJECT_DAMAGED: &str =
    "protected principal-root object is damaged";
const PRINCIPAL_ROOT_OBJECT_AAD_DOMAIN: &str = "elastos.principal-root.object.v1";
pub const PRINCIPAL_ROOT_MIGRATION_REQUIRED_SCHEMA: &str =
    "elastos.principal-root.migration-required/v1";
pub const PRINCIPAL_ROOT_MIGRATION_PLAN_SCHEMA: &str = "elastos.principal-root.migration-plan/v1";
pub const PRINCIPAL_ROOT_MIGRATION_RECEIPT_SCHEMA: &str =
    "elastos.principal-root.migration-receipt/v1";
pub const PRINCIPAL_ROOT_UPGRADE_RECEIPT_SCHEMA: &str = "elastos.principal-root.upgrade-receipt/v1";
const LEGACY_PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA: &str =
    "elastos.principal-root.migration-journal/v1";
const PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA: &str = "elastos.principal-root.migration-journal/v2";
const PRINCIPAL_ROOT_MIGRATION_JOURNAL_FILE: &str = "principal-root-migration-journal.json";
const PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE: &str = "receipt.json";
const PRINCIPAL_ROOT_UPGRADE_RECEIPT_FILE: &str = "upgrade-receipt.json";
const PRINCIPAL_ROOT_MIGRATION_CLEANUP_SCHEMA: &str = "elastos.principal-root.migration-cleanup/v1";
const PRINCIPAL_ROOT_MIGRATION_CLEANUP_DIR: &str = "principal-root-migration-cleanup";
#[cfg(unix)]
const PRINCIPAL_ROOT_LIFECYCLE_LOCK_FILE: &str = "principal-root-lifecycle.lock";
const MAX_MIGRATION_CLEANUP_RECORDS: usize = 128;
const MAX_PRINCIPAL_ROOT_INVENTORY_DECLARATIONS: usize = 128;
pub(crate) const MAX_PRINCIPAL_ROOT_INVENTORY_DEPTH: usize = 16;
const MAX_MIGRATION_OBJECTS: usize = 64;
pub(crate) const MAX_MIGRATION_OBJECT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_MIGRATION_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
/// Bytes a scan reads beyond each file's 64 KiB head to classify files that
/// carry no label, in total. The plaintext limit plus one file, so selected
/// plaintext alone reaches P3 before this; a candidate left over when it is
/// spent is named as not checked in this pass.
const MAX_PRINCIPAL_ROOT_SCAN_PROBE_BYTES: u64 =
    MAX_MIGRATION_TOTAL_BYTES + MAX_MIGRATION_OBJECT_BYTES;

static AUDIT_CHAIN_ACTIVATION_LOCKS: HomeMutexes = OnceLock::new();
static PRINCIPAL_ROOT_OBJECT_LOCKS: HomeMutexes = OnceLock::new();
static VERIFIED_AUTH_STATE_CACHE: OnceLock<Mutex<HashMap<PathBuf, VerifiedAuthStateCacheEntry>>> =
    OnceLock::new();

#[cfg(test)]
static VERIFY_AUDIT_CHAIN_CALLS: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();

/// Per-`data_dir` counts of declared-object scan work, so tests can prove
/// which paths walk or open protected objects.
#[cfg(test)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PrincipalRootScanProbes {
    pub scans: usize,
    pub file_opens: usize,
    pub bytes_read: u64,
}

#[cfg(test)]
static PRINCIPAL_ROOT_SCAN_PROBES: std::sync::LazyLock<
    Mutex<HashMap<PathBuf, PrincipalRootScanProbes>>,
> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(test)]
fn record_principal_root_scan_probe(
    data_dir: &Path,
    record: impl FnOnce(&mut PrincipalRootScanProbes),
) {
    let mut probes = PRINCIPAL_ROOT_SCAN_PROBES
        .lock()
        .expect("principal-root scan probe lock");
    record(probes.entry(data_dir.to_path_buf()).or_default());
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) fn principal_root_scan_probes(data_dir: &Path) -> PrincipalRootScanProbes {
    PRINCIPAL_ROOT_SCAN_PROBES
        .lock()
        .expect("principal-root scan probe lock")
        .get(data_dir)
        .copied()
        .unwrap_or_default()
}

/// Per-`data_dir` object URIs opened through the protected read path, in
/// order, so tests can prove which protected objects a path opens.
#[cfg(test)]
static PRINCIPAL_ROOT_OBJECT_OPENS: std::sync::LazyLock<Mutex<HashMap<PathBuf, Vec<String>>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(unix)]
#[cfg(test)]
pub(crate) fn principal_root_object_opens(data_dir: &Path) -> Vec<String> {
    PRINCIPAL_ROOT_OBJECT_OPENS
        .lock()
        .expect("principal-root object open lock")
        .get(data_dir)
        .cloned()
        .unwrap_or_default()
}

/// Test hook: replace one selected object's bytes after preflight, just
/// before migration prepare reads it.
#[cfg(unix)]
#[cfg(test)]
type PrincipalRootPrepareSwap = (String, Vec<u8>);

#[cfg(unix)]
#[cfg(test)]
static PRINCIPAL_ROOT_PREPARE_SWAP_HOOKS: std::sync::LazyLock<
    Mutex<HashMap<PathBuf, PrincipalRootPrepareSwap>>,
> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(unix)]
#[cfg(test)]
pub(crate) fn inject_principal_root_prepare_swap(
    data_dir: &Path,
    object_uri: &str,
    bytes: Vec<u8>,
) {
    PRINCIPAL_ROOT_PREPARE_SWAP_HOOKS
        .lock()
        .expect("principal-root prepare swap hook lock")
        .insert(data_dir.to_path_buf(), (object_uri.to_string(), bytes));
}

#[cfg(unix)]
#[cfg(test)]
fn run_principal_root_prepare_swap_hook(
    data_dir: &Path,
    object_uri: &str,
    path: &Path,
) -> std::io::Result<()> {
    let mut hooks = PRINCIPAL_ROOT_PREPARE_SWAP_HOOKS
        .lock()
        .expect("principal-root prepare swap hook lock");
    if hooks
        .get(data_dir)
        .is_some_and(|(uri, _)| uri == object_uri)
    {
        let (_, bytes) = hooks.remove(data_dir).expect("hook present");
        std::fs::write(path, bytes)?;
    }
    Ok(())
}

#[cfg(test)]
static VERIFIED_AUTH_STATE_CACHE_FILL_HOOKS: OnceLock<
    Mutex<HashMap<PathBuf, VerifiedAuthStateCacheBoundaryHook>>,
> = OnceLock::new();

#[cfg(test)]
static VERIFIED_AUTH_STATE_CACHE_HIT_HOOKS: OnceLock<
    Mutex<HashMap<PathBuf, VerifiedAuthStateCacheBoundaryHook>>,
> = OnceLock::new();

#[cfg(test)]
struct VerifiedAuthStateCacheBoundaryHook {
    reached: std::sync::mpsc::Sender<()>,
    resume: std::sync::mpsc::Receiver<()>,
}

#[derive(Debug, Clone)]
struct VerifiedAuthStateCacheEntry {
    auth_state_identity: Option<AuthStateFileIdentity>,
    activation_identity: Option<RegularFileIdentity>,
    runtime_device_key_identity: Option<RegularFileIdentity>,
    state: AuthState,
}

#[cfg(unix)]
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrincipalRootMigrationTestFault {
    Backup(usize),
    Stage(usize),
    JournalPrepared,
    JournalCommitting,
    Commit(usize),
    JournalCommitted,
    CrashAfterCommit(usize),
}

#[cfg(unix)]
#[cfg(test)]
static PRINCIPAL_ROOT_MIGRATION_TEST_FAULTS: OnceLock<
    Mutex<HashMap<PathBuf, PrincipalRootMigrationTestFault>>,
> = OnceLock::new();

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecoveryReassignmentTestFault {
    TokenPreparation,
    AuditChainRejection,
    AuthStateSave,
    AfterAuthStateWrite,
    PostCommitOutcomeSign,
    PostCommitOutcomeAudit,
}

#[cfg(test)]
static RECOVERY_REASSIGNMENT_TEST_FAULTS: OnceLock<
    Mutex<HashMap<PathBuf, RecoveryReassignmentTestFault>>,
> = OnceLock::new();

#[cfg(unix)]
#[cfg(test)]
pub(crate) fn inject_recovery_reassignment_test_fault(
    data_dir: &Path,
    fault: RecoveryReassignmentTestFault,
) {
    RECOVERY_REASSIGNMENT_TEST_FAULTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("recovery reassignment test fault lock")
        .insert(data_dir.to_path_buf(), fault);
}

#[cfg(test)]
pub(crate) fn consume_recovery_reassignment_test_fault(
    data_dir: &Path,
    fault: RecoveryReassignmentTestFault,
) -> anyhow::Result<()> {
    let faults = RECOVERY_REASSIGNMENT_TEST_FAULTS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut faults = faults
        .lock()
        .map_err(|_| anyhow!("recovery reassignment test fault lock poisoned"))?;
    if faults.get(data_dir) == Some(&fault) {
        faults.remove(data_dir);
        anyhow::bail!("injected recovery reassignment {fault:?} failure");
    }
    Ok(())
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) fn inject_principal_root_migration_test_fault(
    data_dir: &Path,
    fault: PrincipalRootMigrationTestFault,
) {
    PRINCIPAL_ROOT_MIGRATION_TEST_FAULTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("principal-root migration test fault lock")
        .insert(data_dir.to_path_buf(), fault);
}

#[cfg(unix)]
#[cfg(test)]
fn consume_principal_root_migration_test_fault(
    data_dir: &Path,
    fault: PrincipalRootMigrationTestFault,
) -> anyhow::Result<()> {
    let faults = PRINCIPAL_ROOT_MIGRATION_TEST_FAULTS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut faults = faults
        .lock()
        .map_err(|_| anyhow!("principal-root migration test fault lock poisoned"))?;
    if faults.get(data_dir) == Some(&fault) {
        faults.remove(data_dir);
        if matches!(fault, PrincipalRootMigrationTestFault::CrashAfterCommit(_)) {
            return Err(SimulatedPrincipalRootMigrationCrash.into());
        }
        anyhow::bail!("injected principal-root migration {fault:?} failure");
    }
    Ok(())
}

#[cfg(unix)]
fn maybe_inject_principal_root_migration_indexed_fault(
    data_dir: &Path,
    stage: PrincipalRootMigrationIndexedFaultStage,
    index: usize,
) -> anyhow::Result<()> {
    #[cfg(test)]
    {
        let fault = match stage {
            PrincipalRootMigrationIndexedFaultStage::Backup => {
                PrincipalRootMigrationTestFault::Backup(index)
            }
            PrincipalRootMigrationIndexedFaultStage::Stage => {
                PrincipalRootMigrationTestFault::Stage(index)
            }
            PrincipalRootMigrationIndexedFaultStage::Commit => {
                PrincipalRootMigrationTestFault::Commit(index)
            }
        };
        consume_principal_root_migration_test_fault(data_dir, fault)?;
        if matches!(stage, PrincipalRootMigrationIndexedFaultStage::Commit) {
            consume_principal_root_migration_test_fault(
                data_dir,
                PrincipalRootMigrationTestFault::CrashAfterCommit(index),
            )?;
        }
    }
    #[cfg(not(test))]
    {
        let _ = (data_dir, stage, index);
    }
    Ok(())
}

fn audit_chain_activation_mutex(data_dir: &Path) -> &'static Mutex<()> {
    home_mutex(&AUDIT_CHAIN_ACTIVATION_LOCKS, data_dir)
}

#[cfg(test)]
fn hold_static_mutex_until_release(
    mutex: &'static std::sync::Mutex<()>,
    ready: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
    cleanup_after: std::time::Duration,
) {
    let _guard = mutex.lock().expect("lock");
    ready.send(()).expect("lock holder is ready");
    release
        .recv_timeout(cleanup_after)
        .expect("lock release signal");
}

#[cfg(test)]
pub(crate) fn hold_audit_activation_lock_for_test(
    data_dir: &Path,
    ready: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
) {
    hold_static_mutex_until_release(
        audit_chain_activation_mutex(data_dir),
        ready,
        release,
        std::time::Duration::from_secs(20),
    );
}

fn principal_root_object_mutation_lock(data_dir: &Path) -> &'static Mutex<()> {
    home_mutex(&PRINCIPAL_ROOT_OBJECT_LOCKS, data_dir)
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) fn hold_principal_root_lock_for_test(
    data_dir: &Path,
    ready: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
) {
    hold_static_mutex_until_release(
        principal_root_object_mutation_lock(data_dir),
        ready,
        release,
        std::time::Duration::from_secs(20),
    );
}

#[cfg(test)]
#[test]
fn a_lock_holder_fails_without_the_release_signal() {
    static FIXTURE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (_release_tx, release_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        hold_static_mutex_until_release(
            &FIXTURE,
            ready_tx,
            release_rx,
            std::time::Duration::from_millis(50),
        );
    });
    ready_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("holder acquired the lock");
    let err = holder
        .join()
        .expect_err("missing release signal must fail the holder");
    let message = err
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| err.downcast_ref::<&str>().copied())
        .unwrap_or("");
    assert!(message.contains("release signal"), "panic text: {message}");
}

fn verified_auth_state_cache() -> &'static Mutex<HashMap<PathBuf, VerifiedAuthStateCacheEntry>> {
    VERIFIED_AUTH_STATE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn auth_state_cache_key(data_dir: &Path) -> PathBuf {
    home_key(data_dir)
}

#[cfg(not(unix))]
fn unsupported_on_this_platform() -> anyhow::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "unsupported on this platform",
    )
    .into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AuthStateFileIdentity {
    file: RegularFileIdentity,
    content_hash: [u8; 32],
}

/// The auth state file changed while it was read; the caller retries or skips the cache.
#[derive(Debug)]
struct AuthStateReadRace;

impl std::fmt::Display for AuthStateReadRace {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("auth state changed concurrently during readback")
    }
}

impl std::error::Error for AuthStateReadRace {}

fn read_auth_state_bytes(
    data_dir: &Path,
) -> anyhow::Result<Option<(Vec<u8>, AuthStateFileIdentity)>> {
    let path = auth_state_path(data_dir)?;
    let Some(before) = observe_optional_regular_file_identity(&path, "auth state")? else {
        return Ok(None);
    };
    let mut file = match File::open(&path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Err(AuthStateReadRace.into()),
        Err(err) => return Err(err).with_context(|| format!("failed to read {path:?}")),
    };
    let opened = regular_file_identity_from_metadata(&file.metadata()?, "auth state")?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .with_context(|| format!("failed to read {path:?}"))?;
    let after = regular_file_identity_from_metadata(&file.metadata()?, "auth state")?;
    if before != opened
        || opened != after
        || observe_optional_regular_file_identity(&path, "auth state")? != Some(after)
    {
        return Err(AuthStateReadRace.into());
    }
    let content_hash = crate::auth_state_files::records_digest(&bytes);
    Ok(Some((
        bytes,
        AuthStateFileIdentity {
            file: after,
            content_hash,
        },
    )))
}

/// Metadata of the auth state file, compared with an earlier stable, hashed read to detect
/// any change since that read.
fn observe_auth_state_file_metadata(
    data_dir: &Path,
) -> anyhow::Result<Option<RegularFileIdentity>> {
    observe_optional_regular_file_identity(&auth_state_path(data_dir)?, "auth state")
}

fn observe_audit_chain_activation_file_identity(
    data_dir: &Path,
) -> anyhow::Result<Option<RegularFileIdentity>> {
    observe_optional_regular_file_identity(
        &audit_chain_activation_path(data_dir)?,
        "audit chain activation record",
    )
}

fn observe_runtime_device_key_file_identity(
    data_dir: &Path,
) -> anyhow::Result<Option<RegularFileIdentity>> {
    observe_optional_regular_file_identity(
        &elastos_identity::device_key_path(data_dir),
        "runtime device key",
    )
}

fn invalidate_verified_auth_state_cache(data_dir: &Path) {
    let key = auth_state_cache_key(data_dir);
    if let Ok(mut cache) = verified_auth_state_cache().lock() {
        cache.remove(&key);
    }
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) fn invalidate_verified_auth_state_cache_for_test(data_dir: &Path) {
    invalidate_verified_auth_state_cache(data_dir);
}

fn store_verified_auth_state_cache(
    data_dir: &Path,
    auth_state_identity: Option<AuthStateFileIdentity>,
    activation_identity: Option<RegularFileIdentity>,
    runtime_device_key_identity: Option<RegularFileIdentity>,
    state: &AuthState,
) {
    let key = auth_state_cache_key(data_dir);
    if let Ok(mut cache) = verified_auth_state_cache().lock() {
        let mut state = state.clone();
        normalize_principal_records(&mut state);
        cache.insert(
            key,
            VerifiedAuthStateCacheEntry {
                auth_state_identity,
                activation_identity,
                runtime_device_key_identity,
                state,
            },
        );
    }
}

fn take_verified_auth_state_cache_hit(
    data_dir: &Path,
    auth_state_identity: Option<AuthStateFileIdentity>,
    activation_identity: Option<RegularFileIdentity>,
    runtime_device_key_identity: Option<RegularFileIdentity>,
) -> Option<AuthState> {
    let key = auth_state_cache_key(data_dir);
    let cache = verified_auth_state_cache().lock().ok()?;
    let entry = cache.get(&key)?;
    if entry.auth_state_identity == auth_state_identity
        && entry.activation_identity == activation_identity
        && entry.runtime_device_key_identity == runtime_device_key_identity
    {
        Some(entry.state.clone())
    } else {
        None
    }
}

#[cfg(test)]
static AUDIT_SIGNATURE_VERIFICATIONS: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();

#[cfg(unix)]
#[cfg(test)]
fn audit_signature_count(data_dir: &Path) -> usize {
    *AUDIT_SIGNATURE_VERIFICATIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap()
        .get(data_dir)
        .unwrap_or(&0)
}

#[cfg(test)]
fn record_audit_signature(data_dir: &Path) {
    *AUDIT_SIGNATURE_VERIFICATIONS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap()
        .entry(data_dir.to_path_buf())
        .or_default() += 1;
}

/// Releases the cache lock before the caller asserts, so a failed assertion cannot poison it.
#[cfg(unix)]
#[cfg(test)]
fn verified_auth_state_cache_contains(data_dir: &Path) -> bool {
    verified_auth_state_cache()
        .lock()
        .unwrap()
        .contains_key(&auth_state_cache_key(data_dir))
}

#[cfg(unix)]
#[cfg(test)]
fn verify_audit_chain_call_count(data_dir: &Path) -> usize {
    let key = auth_state_cache_key(data_dir);
    VERIFY_AUDIT_CHAIN_CALLS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()
        .and_then(|calls| calls.get(&key).copied())
        .unwrap_or(0)
}

#[cfg(test)]
fn record_verify_audit_chain_call(data_dir: &Path) {
    let key = auth_state_cache_key(data_dir);
    if let Ok(mut calls) = VERIFY_AUDIT_CHAIN_CALLS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        *calls.entry(key).or_insert(0) += 1;
    }
}

#[cfg(unix)]
#[cfg(test)]
fn install_verified_auth_state_cache_fill_hook(
    data_dir: &Path,
) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
    let key = auth_state_cache_key(data_dir);
    let (reached_tx, reached_rx) = std::sync::mpsc::channel();
    let (resume_tx, resume_rx) = std::sync::mpsc::channel();
    VERIFIED_AUTH_STATE_CACHE_FILL_HOOKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("cache-fill hook lock")
        .insert(
            key,
            VerifiedAuthStateCacheBoundaryHook {
                reached: reached_tx,
                resume: resume_rx,
            },
        );
    (reached_rx, resume_tx)
}

#[cfg(test)]
fn run_verified_auth_state_cache_fill_hook(data_dir: &Path) -> anyhow::Result<()> {
    let key = auth_state_cache_key(data_dir);
    let hook = VERIFIED_AUTH_STATE_CACHE_FILL_HOOKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .map_err(|_| anyhow!("cache-fill hook lock poisoned"))?
        .remove(&key);
    let Some(hook) = hook else {
        return Ok(());
    };
    hook.reached
        .send(())
        .map_err(|_| anyhow!("cache-fill test observer closed"))?;
    hook.resume
        .recv_timeout(std::time::Duration::from_secs(5))
        .map_err(|_| anyhow!("cache-fill test resume timed out"))?;
    Ok(())
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) fn install_verified_auth_state_cache_hit_hook(
    data_dir: &Path,
) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
    let key = auth_state_cache_key(data_dir);
    let (reached_tx, reached_rx) = std::sync::mpsc::channel();
    let (resume_tx, resume_rx) = std::sync::mpsc::channel();
    VERIFIED_AUTH_STATE_CACHE_HIT_HOOKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .expect("cache-hit hook lock")
        .insert(
            key,
            VerifiedAuthStateCacheBoundaryHook {
                reached: reached_tx,
                resume: resume_rx,
            },
        );
    (reached_rx, resume_tx)
}

#[cfg(test)]
fn run_verified_auth_state_cache_hit_hook(data_dir: &Path) -> anyhow::Result<()> {
    let key = auth_state_cache_key(data_dir);
    let hook = VERIFIED_AUTH_STATE_CACHE_HIT_HOOKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .map_err(|_| anyhow!("cache-hit hook lock poisoned"))?
        .remove(&key);
    let Some(hook) = hook else {
        return Ok(());
    };
    hook.reached
        .send(())
        .map_err(|_| anyhow!("cache-hit test observer closed"))?;
    hook.resume
        .recv_timeout(std::time::Duration::from_secs(5))
        .map_err(|_| anyhow!("cache-hit test resume timed out"))?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrincipalRootObjectEnvelopeV1 {
    pub(crate) schema: String,
    pub(crate) principal_id: String,
    pub(crate) localhost_root: String,
    pub(crate) data_key_id: String,
    pub(crate) object_uri: String,
    pub(crate) cipher: String,
    pub(crate) nonce: String,
    pub(crate) ciphertext: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum PrincipalRootProtectedObjectDeclarationV1 {
    Exact { object_uri: String },
    Root { root_uri: String },
}

impl PrincipalRootProtectedObjectDeclarationV1 {
    pub fn exact(object_uri: impl Into<String>) -> Self {
        Self::Exact {
            object_uri: object_uri.into(),
        }
    }

    pub fn root(root_uri: impl Into<String>) -> Self {
        Self::Root {
            root_uri: root_uri.into(),
        }
    }

    pub fn uri(&self) -> &str {
        match self {
            Self::Exact { object_uri } => object_uri,
            Self::Root { root_uri } => root_uri,
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PrincipalRootMigrationRequiredV1 {
    pub schema: String,
    pub status: String,
    pub code: String,
    pub principal_id: String,
    pub localhost_root: String,
    pub plaintext_object_count: usize,
    /// Up to three Home-relative paths of the unencrypted files.
    #[serde(skip)]
    pub examples: Vec<String>,
    /// The offline command that encrypts them.
    #[serde(skip)]
    pub upgrade_command: String,
}

impl std::fmt::Display for PrincipalRootMigrationRequiredV1 {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{} file(s) in protected Home folders are not encrypted",
            self.plaintext_object_count
        )?;
        if !self.examples.is_empty() {
            write!(formatter, ", including {}", self.examples.join(", "))?;
        }
        write!(formatter, ". Stop Home, then run: {}", self.upgrade_command)
    }
}

impl std::error::Error for PrincipalRootMigrationRequiredV1 {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrincipalRootMigrationPlanV1 {
    pub schema: String,
    pub principal_id: String,
    pub localhost_root: String,
    pub objects: Vec<PrincipalRootMigrationSelectionV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrincipalRootMigrationSelectionV1 {
    pub object_uri: String,
    pub plaintext_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PrincipalRootMigrationReceiptV1 {
    pub schema: String,
    pub status: String,
    pub plan_sha256: String,
    pub principal_binding_sha256: String,
    pub object_count: usize,
    pub objects: Vec<PrincipalRootMigrationObjectReceiptV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PrincipalRootMigrationObjectReceiptV1 {
    pub object_uri_sha256: String,
    pub plaintext_sha256: String,
    pub backup_sha256: String,
    pub encrypted_sha256: String,
    pub round_trip_verified: bool,
}

#[derive(Debug, Clone)]
pub struct PrincipalRootUpgradeDeclarationV1 {
    pub principal_id: String,
    pub localhost_root: String,
    pub inventory: Vec<PrincipalRootProtectedObjectDeclarationV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrincipalRootUpgradeReceiptV1 {
    pub schema: String,
    pub status: String,
    pub root_count: usize,
    pub object_count: usize,
    pub roots: Vec<PrincipalRootMigrationReceiptV1>,
    /// Damaged files the upgrade did not select, as notices for the
    /// operator; not part of the stored receipt.
    #[serde(skip)]
    pub notices: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum PrincipalRootMigrationJournalPhaseV1 {
    Prepared,
    Committing,
    Committed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrincipalRootMigrationJournalV1 {
    schema: String,
    phase: PrincipalRootMigrationJournalPhaseV1,
    plan_sha256: String,
    principal_id: String,
    localhost_root: String,
    data_key_id: String,
    backup_dir: PathBuf,
    stage_dir: PathBuf,
    objects: Vec<PrincipalRootMigrationJournalObjectV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrincipalRootMigrationJournalObjectV1 {
    object_uri: String,
    plaintext_sha256: String,
    backup_path: PathBuf,
    backup_sha256: String,
    stage_path: PathBuf,
    encrypted_sha256: String,
    original_mode: u32,
}

/// A completed migration has separate cleanup ownership after its recovery
/// journal retires. The receipt stays in the directory after payload removal.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PrincipalRootMigrationCleanupV1 {
    schema: String,
    journal: PrincipalRootMigrationJournalV1,
    backup_device: u64,
    backup_inode: u64,
}

#[cfg(unix)]
#[derive(Debug)]
struct PreparedPrincipalRootMigrationObject {
    journal: PrincipalRootMigrationJournalObjectV1,
    path: PathBuf,
    encrypted: Vec<u8>,
}

#[cfg(unix)]
#[derive(Debug, Clone, Copy)]
enum PrincipalRootMigrationIndexedFaultStage {
    Backup,
    Stage,
    Commit,
}

#[cfg(test)]
#[derive(Debug)]
struct SimulatedPrincipalRootMigrationCrash;

#[cfg(test)]
impl std::fmt::Display for SimulatedPrincipalRootMigrationCrash {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("simulated principal-root migration crash")
    }
}

#[cfg(test)]
impl std::error::Error for SimulatedPrincipalRootMigrationCrash {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredAuthChallenge {
    pub challenge: AuthChallengeV1,
    #[serde(default)]
    pub consumed_at: Option<u64>,
}

/// The installed Agent Host package an agent record is bound to.
/// `name` and `registry_cid` are the release-signed components entry: the
/// package name and the registry CID that entry carries. `bundle_cid` is the
/// CID the Runtime computed by walking the installed files, exactly the bytes a
/// launch must present; an older record without it admits no launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentHostPackage {
    pub name: String,
    pub registry_cid: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub bundle_cid: String,
}

/// The record shape written for an agent. A record stored before this field
/// loads as version 0 and saves without the key.
pub const PRINCIPAL_RECORD_VERSION: u64 = 1;

fn principal_record_version_unset(version: &u64) -> bool {
    *version == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrincipalRecord {
    pub principal_id: String,
    pub proof_binding_id: String,
    pub proof_binding: ProofBinding,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_profile_display_name: Option<String>,
    /// Browser and device used at registration; descriptive, never authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passkey_added_from: Option<String>,
    #[serde(default)]
    pub role: RuntimePrincipalRole,
    #[serde(default)]
    pub localhost_root: String,
    /// Set by the Runtime when it mints the record, never inferred from a
    /// passkey-less binding. Records stored before this field load as Human.
    #[serde(default = "PrincipalKind::human")]
    pub kind: PrincipalKind,
    pub created_at: u64,
    pub updated_at: u64,
    /// The stored person who owns this agent. Absent on a person record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    /// The create request that made this agent. Absent on a person record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// The Agent Host package this agent is bound to. Absent on a person record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_host_package: Option<AgentHostPackage>,
    /// Set when the agent is retired. Absent until then, and on a person record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_at: Option<u64>,
    /// Section 2's version tag. Absent on a record stored before this field.
    /// Agent records are written at `PRINCIPAL_RECORD_VERSION`.
    #[serde(default, skip_serializing_if = "principal_record_version_unset")]
    pub version: u64,
}

/// The two principals a Home can mint. Each kind owns one rooted space:
/// a human under `localhost://Users/`, an agent under `localhost://UsersAI/`.
/// A stored record without this field was minted as a human.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalKind {
    Human,
    Agent,
}

impl PrincipalKind {
    /// The kind every record without a stored kind has.
    fn human() -> Self {
        Self::Human
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimePrincipalRole {
    // Existing local runtimes with a single pre-role passkey remain recoverable.
    #[default]
    Admin,
    Guest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredAuthSession {
    pub grant: AuthSessionGrantV1,
    #[serde(default)]
    pub revoked_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditChainLinkV1 {
    pub schema: String,
    pub sequence: u64,
    pub event_id: String,
    pub previous_hash: String,
    pub event_hash: String,
    pub chain_hash: String,
    pub signer_did: String,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditChainStateV1 {
    pub schema: String,
    pub activated_at: u64,
    pub head_sequence: u64,
    pub head_hash: String,
    pub signer_did: String,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditChainAnchorV1 {
    pub schema: String,
    pub sequence: u64,
    pub chain_hash: String,
    pub signer_did: String,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct AuditChainCheckpointV1 {
    head_sequence: u64,
    head_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anchor_sequence: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anchor_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct AuditChainActivationV2 {
    schema: String,
    activated_at: u64,
    checkpoint: AuditChainCheckpointV1,
    signer_did: String,
    signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthState {
    pub schema: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_enrollment: Option<OwnerEnrollment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) owner_setup_completed_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    guest_registrations: Vec<GuestRegistration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_recovery: Option<OwnerRecovery>,
    #[serde(default)]
    pub challenges: Vec<StoredAuthChallenge>,
    #[serde(default)]
    pub principals: Vec<PrincipalRecord>,
    #[serde(default)]
    pub sessions: Vec<StoredAuthSession>,
    #[serde(default)]
    pub principal_root_protections: Vec<PrincipalRootProtectionV1>,
    #[serde(default)]
    pub audit: Vec<RuntimeAuditEventV1>,
    #[serde(default)]
    pub audit_chain: Vec<AuditChainLinkV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_chain_state: Option<AuditChainStateV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audit_chain_anchor: Option<AuditChainAnchorV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_audit: Option<owner_audit::OwnerAuditList>,
    #[serde(default)]
    pub guest_registration_enabled: bool,
    /// Malformed agent records kept from the file. Not stored. A save writes
    /// each quarantined record from the JSON value it was loaded as.
    #[serde(skip)]
    quarantined: Vec<(String, &'static str)>,
    /// That JSON value, one entry per quarantined record, in principal order.
    #[serde(skip)]
    quarantined_raw: Vec<Value>,
}

impl Default for AuthState {
    fn default() -> Self {
        Self {
            schema: AUTH_STATE_SCHEMA.to_string(),
            owner_enrollment: None,
            owner_setup_completed_at: None,
            guest_registrations: Vec::new(),
            owner_recovery: None,
            challenges: Vec::new(),
            principals: Vec::new(),
            sessions: Vec::new(),
            principal_root_protections: Vec::new(),
            audit: Vec::new(),
            audit_chain: Vec::new(),
            audit_chain_state: None,
            audit_chain_anchor: None,
            owner_audit: None,
            guest_registration_enabled: false,
            quarantined: Vec::new(),
            quarantined_raw: Vec::new(),
        }
    }
}

// Enrollment phases and candidate facts are private to this Runtime owner.
// The auth file lock precedes identity file locks; callers may hold the in-memory
// IdentityManager mutex, but no identity file lock may be held on entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerEnrollment {
    runtime_id: String,
    purpose: String,
    origin: String,
    rp_id: String,
    secret_digest: [u8; 32],
    expires_at: u64,
    public: bool,
    phase: OwnerEnrollmentPhase,
}

/// One operator-armed owner recovery code; only its digest is stored.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerRecovery {
    origin: String,
    rp_id: String,
    secret_digest: [u8; 32],
    expires_at: u64,
    #[serde(default)]
    failed_attempts: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "phase", deny_unknown_fields)]
enum OwnerEnrollmentPhase {
    Issued,
    Claimed {
        ceremony_id: String,
        challenge: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        intent: Option<PasskeyEnrollmentIntent>,
    },
    Verified {
        verification: OwnerVerification,
    },
    Consumed {
        verification: OwnerVerification,
        session_id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerVerification {
    ceremony_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    intent: Option<PasskeyEnrollmentIntent>,
    response_digest: [u8; 32],
    candidate: elastos_identity::webauthn::RegistrationCandidate,
    display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile_display_name: Option<String>,
}

pub(crate) struct OwnerEnrollmentNames<'a> {
    pub display_name: Option<&'a str>,
    pub profile_display_name: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "purpose", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum PasskeyEnrollmentIntent {
    Create { public_name: String },
    Recover {},
}

const MAX_GUEST_REGISTRATIONS: usize = 16;
const MAX_GUEST_REGISTRATION_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GuestRegistration {
    ceremony_id: String,
    intent: PasskeyEnrollmentIntent,
    claimant_digest: [u8; 32],
    binding_digest: [u8; 32],
    response_digest: [u8; 32],
    candidate: elastos_identity::webauthn::RegistrationCandidate,
    previous_history: elastos_identity::store::GuestCredentialHistory,
    terminal: Option<GuestRegistrationTerminal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GuestRegistrationTerminal {
    session_id: String,
    expires_at: u64,
}

#[derive(Debug)]
pub(crate) struct GuestRegistrationCapacityExceeded {
    pub retry_after_secs: Option<u64>,
}

impl std::fmt::Display for GuestRegistrationCapacityExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Guest sign-up is full. Use an existing account or try again later.")
    }
}

impl std::error::Error for GuestRegistrationCapacityExceeded {}

fn guest_registration_capacity_error(state: &AuthState, now: u64) -> anyhow::Error {
    GuestRegistrationCapacityExceeded {
        retry_after_secs: state
            .guest_registrations
            .iter()
            .filter_map(|record| record.terminal.as_ref())
            .map(|terminal| terminal.expires_at.saturating_sub(now).max(1))
            .min(),
    }
    .into()
}

pub(crate) struct GuestRegistrationClient<'a> {
    pub origin: &'a str,
    pub rp_id: &'a str,
    pub client_claim: &'a str,
}

fn require_guest_registration_policy(state: &AuthState) -> anyhow::Result<()> {
    if !state.guest_registration_enabled
        || !state.principals.iter().any(|principal| {
            principal.role == RuntimePrincipalRole::Admin
                && principal
                    .proof_binding
                    .passkey
                    .as_ref()
                    .is_some_and(|passkey| passkey.revoked_at.is_none())
        })
    {
        return enrollment_denied();
    }
    Ok(())
}

fn guest_registration_binding(
    request: &GuestRegistrationClient<'_>,
    intent: &PasskeyEnrollmentIntent,
) -> anyhow::Result<[u8; 32]> {
    validate_owner_enrollment_intent(Some(intent))?;
    if request.origin.len() > 512 || request.rp_id.len() > 253 {
        return enrollment_denied();
    }
    let claimant = claimant_digest(request.client_claim)?;
    Ok(Sha256::digest(serde_json::to_vec(&(
        request.origin,
        request.rp_id,
        claimant,
        intent,
    ))?)
    .into())
}

/// Runtime owns the picker text; the opaque WebAuthn user handle stays unchanged.
/// Keep both strings within the 64 UTF-8 bytes authenticators can store.
pub(crate) fn name_passkey_registration(
    options: &mut elastos_identity::CreationOptions,
    account: &str,
    origin: &str,
) -> anyhow::Result<()> {
    fn plain(value: &str) -> String {
        value
            .chars()
            .filter(|ch| !ch.is_control() && !matches!(*ch,
                '<' | '>' | '\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{feff}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'))
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
    fn prefix(value: &str, bytes: usize) -> &str {
        let mut end = value.len().min(bytes);
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        &value[..end]
    }
    let url = url::Url::parse(origin)?;
    let address = &url[url::Position::BeforeHost..url::Position::AfterPort];
    // Preserve the port even for a long hostname.
    let address = if address.len() > 32 {
        format!("…{}", &address[address.len() - 29..])
    } else {
        address.to_string()
    };
    let account = plain(account);
    let account = if account.is_empty() {
        "Account"
    } else {
        &account
    };
    let suffix = format!(" · ElastOS Home ({address})");
    let label = format!("{}{suffix}", prefix(account, 64 - suffix.len()).trim_end());
    options.public_key.user.name.clone_from(&label);
    options.public_key.user.display_name = label;
    Ok(())
}

fn registration_account_name(intent: Option<&PasskeyEnrollmentIntent>) -> &str {
    match intent {
        Some(PasskeyEnrollmentIntent::Create { public_name }) => public_name,
        Some(PasskeyEnrollmentIntent::Recover {}) => "Account recovery",
        None => "Account",
    }
}

pub(crate) fn begin_guest_registration(
    data_dir: &Path,
    identity: &mut elastos_identity::IdentityManager,
    request: &GuestRegistrationClient<'_>,
    ceremony_id: &str,
    intent: &PasskeyEnrollmentIntent,
) -> anyhow::Result<elastos_identity::CreationOptions> {
    let binding = guest_registration_binding(request, intent)?;
    if let PasskeyEnrollmentIntent::Create { public_name } = intent {
        crate::collaboration_profile_authority::validate_profile_authority_update(
            data_dir,
            public_name,
            None,
        )?;
    }
    mutate_auth_state(data_dir, |state| {
        require_guest_registration_policy(state)?;
        let now = now_ts();
        state.guest_registrations.retain(|record| {
            record
                .terminal
                .as_ref()
                .is_none_or(|terminal| terminal.expires_at > now)
        });
        if state.guest_registrations.len() >= MAX_GUEST_REGISTRATIONS {
            return Err(guest_registration_capacity_error(state, now));
        }
        let mut options = identity.begin_bound_principal_registration(
            ceremony_id,
            request.rp_id,
            request.origin,
            binding,
        )?;
        name_passkey_registration(
            &mut options,
            registration_account_name(Some(intent)),
            request.origin,
        )?;
        Ok(options)
    })
}

pub(crate) fn complete_guest_registration(
    data_dir: &Path,
    identity: &mut elastos_identity::IdentityManager,
    request: &GuestRegistrationClient<'_>,
    ceremony_id: &str,
    response: &elastos_identity::RegistrationResponse,
    intent: &PasskeyEnrollmentIntent,
) -> anyhow::Result<AuthSessionGrantV1> {
    // Bound attacker-controlled strings before hashing/decoding the response.
    if ceremony_id.len() > 128
        || response._id.len() > 8192
        || response._raw_id.len() > 8192
        || response._type != "public-key"
        || response.response.client_data_json.len() > 4096
        || response.response.attestation_object.len() > 32768
    {
        return enrollment_denied();
    }
    let binding = guest_registration_binding(request, intent)?;
    let claimant = claimant_digest(request.client_claim)?;
    let response_digest: [u8; 32] = Sha256::digest(serde_json::to_vec(response)?).into();
    let result = mutate_auth_state(data_dir, |state| {
        let now = now_ts();
        require_guest_registration_policy(state)?;
        identity.reload_credentials()?;
        let index = if let Some(index) = state
            .guest_registrations
            .iter()
            .position(|record| record.ceremony_id == ceremony_id)
        {
            index
        } else {
            state.guest_registrations.retain(|record| {
                record
                    .terminal
                    .as_ref()
                    .is_none_or(|terminal| terminal.expires_at > now)
            });
            if state.guest_registrations.len() >= MAX_GUEST_REGISTRATIONS {
                return Err(guest_registration_capacity_error(state, now));
            }
            let candidate = identity.verify_bound_registration(
                ceremony_id,
                response,
                request.rp_id,
                request.origin,
                binding,
            )?;
            if !candidate.user_verified
                || identity
                    .credentials()
                    .iter()
                    .any(|item| item.credential_id == candidate.credential.credential_id)
                || state.guest_registrations.iter().any(|record| {
                    record.candidate.credential.credential_id == candidate.credential.credential_id
                })
                || state.principals.iter().any(|principal| {
                    principal
                        .proof_binding
                        .passkey
                        .as_ref()
                        .is_some_and(|key| key.credential_id == candidate.credential.credential_id)
                })
            {
                return enrollment_denied();
            }
            let record = GuestRegistration {
                ceremony_id: ceremony_id.into(),
                intent: intent.clone(),
                claimant_digest: claimant,
                binding_digest: binding,
                response_digest,
                candidate,
                previous_history: identity.guest_credential_history()?,
                terminal: None,
            };
            if serde_json::to_vec(&record)?.len() > MAX_GUEST_REGISTRATION_BYTES {
                return enrollment_denied();
            }
            state.guest_registrations.push(record);
            // This same auth record is the pre-effect recovery owner.
            save_auth_state(data_dir, state, None)?;
            identity.cancel_challenge(ceremony_id);
            state.guest_registrations.len() - 1
        };
        let record = state.guest_registrations[index].clone();
        if record.intent != *intent
            || record.claimant_digest != claimant
            || record.binding_digest != binding
            || record.response_digest != response_digest
        {
            return enrollment_denied();
        }
        if let Some(terminal) = &record.terminal {
            let stored = state
                .sessions
                .iter()
                .find(|stored| stored.grant.session_id == terminal.session_id)
                .ok_or(OwnerEnrollmentDenied)?;
            let principal = state
                .principals
                .iter()
                .find(|principal| {
                    principal.proof_binding_id == stored.grant.proof_binding_id
                        && principal.principal_id == stored.grant.principal_id
                })
                .ok_or(OwnerEnrollmentDenied)?;
            ensure_proof_binding_not_revoked(principal)?;
            if terminal.expires_at <= now
                || stored.revoked_at.is_some()
                || stored.grant.expires_at <= now
                || principal.role != RuntimePrincipalRole::Guest
                || !identity.credentials().iter().any(|key| {
                    key.credential_id == record.candidate.credential.credential_id
                        && key.public_key == record.candidate.credential.public_key
                        && key.rp_id == record.candidate.credential.rp_id
                        && key.sign_count >= record.candidate.credential.sign_count
                })
            {
                return enrollment_denied();
            }
            let mut grant = stored.grant.clone();
            grant.expires_at = grant.expires_at.min(terminal.expires_at);
            return Ok(grant);
        }
        #[cfg(test)]
        owner_enrollment_test_fault(data_dir, OwnerEnrollmentTestFault::BeforeCredential)?;
        let credential =
            identity.persist_guest_candidate(&record.candidate, &record.previous_history)?;
        #[cfg(test)]
        owner_enrollment_test_fault(data_dir, OwnerEnrollmentTestFault::AfterCredential)?;
        let name = match intent {
            PasskeyEnrollmentIntent::Create { public_name } => Some(public_name.as_str()),
            PasskeyEnrollmentIntent::Recover {} => None,
        };
        let grant = grant_passkey_session_in_state(
            data_dir,
            state,
            PasskeySessionRequest {
                credential: &credential,
                origin: &record.candidate.origin,
                user_verified: true,
                display_name: name,
                profile_display_name: name,
                reason: "guided guest passkey verified and session granted",
                purpose: PasskeySessionPurpose::GuestRegistration,
            },
            now,
        )?;
        state.guest_registrations[index].terminal = Some(GuestRegistrationTerminal {
            session_id: grant.session_id.clone(),
            expires_at: grant.expires_at,
        });
        #[cfg(test)]
        owner_enrollment_test_fault(data_dir, OwnerEnrollmentTestFault::BeforeTerminal)?;
        Ok(grant)
    });
    #[cfg(test)]
    if result.is_ok() {
        owner_enrollment_test_fault(data_dir, OwnerEnrollmentTestFault::AfterTerminal)?;
    }
    result
}

pub(crate) struct OwnerEnrollmentCompletion<'a> {
    pub intent: Option<&'a PasskeyEnrollmentIntent>,
    pub names: OwnerEnrollmentNames<'a>,
}

pub(crate) fn validate_owner_enrollment_intent(
    intent: Option<&PasskeyEnrollmentIntent>,
) -> anyhow::Result<()> {
    if let Some(PasskeyEnrollmentIntent::Create { public_name }) = intent {
        if public_name.len() > 64
            || public_name.chars().any(char::is_control)
            || clean_principal_display_name(Some(public_name))?.as_deref()
                != Some(public_name.as_str())
        {
            return enrollment_denied();
        }
    }
    Ok(())
}

/// Constructed by the HTTP route from verified transport provenance, never JSON.
pub(crate) struct OwnerAdmission<'a> {
    pub origin: &'a str,
    pub rp_id: &'a str,
    pub claimant: &'a str,
    pub loopback: bool,
}

#[derive(Debug)]
pub(crate) struct OwnerEnrollmentDenied;
impl std::fmt::Display for OwnerEnrollmentDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("owner enrollment unavailable")
    }
}
impl std::error::Error for OwnerEnrollmentDenied {}

fn enrollment_denied<T>() -> anyhow::Result<T> {
    Err(OwnerEnrollmentDenied.into())
}

fn claimant_digest(secret: &str) -> anyhow::Result<[u8; 32]> {
    if secret.len() != 64
        || !secret
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return enrollment_denied();
    }
    Ok(Sha256::digest(secret.as_bytes()).into())
}

fn same_claimant(expected: &[u8; 32], actual: &[u8; 32]) -> bool {
    expected
        .iter()
        .zip(actual)
        .fold(0u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

fn require_unowned(
    data_dir: &Path,
    state: &AuthState,
    identity: &elastos_identity::IdentityManager,
    recovering: bool,
) -> anyhow::Result<()> {
    // Retained raw sessions count even when the normal read projection prunes them.
    let raw = load_auth_state_unverified(data_dir)?.unwrap_or_default();
    if !state.principals.is_empty()
        || !raw.sessions.is_empty()
        || !state.principal_root_protections.is_empty()
        || state.audit.iter().any(|event| {
            event.principal_id.is_some()
                || event.proof_binding_id.is_some()
                || event.session_id.is_some()
        })
        || (!recovering && identity.has_credential_history())
    {
        return enrollment_denied();
    }
    reads::require_empty_users_folder(data_dir)
}

fn require_secure_owner_persistence(data_dir: &Path) -> anyhow::Result<()> {
    #[cfg(not(unix))]
    {
        let _ = data_dir;
        enrollment_denied()
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let auth = auth_state_path(data_dir)?;
        ensure_regular_auth_parent(data_dir, auth.parent().ok_or(OwnerEnrollmentDenied)?)?;
        let mut path = data_dir.to_path_buf();
        // The data root keeps its owner's group permissions (Ubuntu umask
        // 002), as the installation writer admits it; auth paths stay strict.
        let validate = |path: &Path, refused: u32| -> anyhow::Result<()> {
            let metadata = std::fs::symlink_metadata(path)?;
            if metadata.file_type().is_symlink()
                || metadata.uid() != unsafe { libc::geteuid() }
                || metadata.mode() & refused != 0
            {
                return enrollment_denied();
            }
            Ok(())
        };
        validate(&path, 0o002)?;
        for component in auth.strip_prefix(data_dir)?.components() {
            path.push(component);
            if path.exists() {
                validate(&path, 0o022)?;
            }
        }
        Ok(())
    }
}

/// Local operator command. The returned secret is shown once on the operator's
/// terminal; only its digest is stored. This never changes an owned Runtime.
pub fn arm_owner_enrollment(
    data_dir: &Path,
    origin: &str,
    rp_id: &str,
    ttl_secs: u64,
) -> anyhow::Result<zeroize::Zeroizing<String>> {
    let origin_url = url::Url::parse(origin).map_err(|_| OwnerEnrollmentDenied)?;
    if origin.len() > 512
        || rp_id.len() > 253
        || origin_url.scheme() != "https"
        || origin_url.origin().ascii_serialization() != origin
        || origin_url.host_str() != Some(rp_id)
        || ttl_secs == 0
        || ttl_secs > 900
    {
        return enrollment_denied();
    }
    require_secure_owner_persistence(data_dir)?;
    setup_lifecycle::refuse_arm_if_setup_closed(data_dir)?;
    let secret = zeroize::Zeroizing::new(random_secret_hex());
    let digest = claimant_digest(&secret)?;
    let (_, runtime_id) = elastos_identity::load_or_create_did(data_dir)?;
    let now = now_ts();
    mutate_auth_state(data_dir, |state| {
        setup_lifecycle::refuse_closed_setup(state)?;
        let identity = elastos_identity::IdentityManager::new(data_dir.to_path_buf())?;
        require_unowned(data_dir, state, &identity, false)?;
        if let Some(previous) = &state.owner_enrollment {
            if previous.expires_at > now
                || matches!(
                    previous.phase,
                    OwnerEnrollmentPhase::Verified { .. } | OwnerEnrollmentPhase::Consumed { .. }
                )
            {
                return enrollment_denied();
            }
        }
        state.owner_enrollment = Some(OwnerEnrollment {
            runtime_id,
            purpose: "first-owner".into(),
            origin: origin.into(),
            rp_id: rp_id.into(),
            secret_digest: digest,
            expires_at: now + ttl_secs,
            public: true,
            phase: OwnerEnrollmentPhase::Issued,
        });
        Ok(())
    })?;
    Ok(secret)
}

/// Local operator command for a Home whose owner lost every passkey. The
/// returned code is shown once on the operator's terminal; only its digest is
/// stored. The code lets one new passkey register, and that passkey only
/// exists if the same commit imports the Recovery Kit of this Home's admin.
pub fn arm_owner_recovery(
    data_dir: &Path,
    origin: &str,
    rp_id: &str,
    ttl_secs: u64,
) -> anyhow::Result<zeroize::Zeroizing<String>> {
    let origin_url = url::Url::parse(origin).map_err(|_| OwnerEnrollmentDenied)?;
    let loopback = matches!(origin_url.host_str(), Some("localhost" | "127.0.0.1"));
    if origin.len() > 512
        || rp_id.len() > 253
        || !(origin_url.scheme() == "https" || origin_url.scheme() == "http" && loopback)
        || origin_url.origin().ascii_serialization() != origin
        || origin_url.host_str() != Some(rp_id)
        || ttl_secs == 0
        || ttl_secs > 900
    {
        anyhow::bail!("use the exact Home address, for example --origin https://home.example --rp-id home.example, and --expires-in up to 900 seconds");
    }
    require_secure_owner_persistence(data_dir)?;
    let secret = zeroize::Zeroizing::new(random_secret_hex());
    let digest = claimant_digest(&secret)?;
    let now = now_ts();
    mutate_auth_state(data_dir, |state| {
        if !state
            .principals
            .iter()
            .any(|principal| principal.role == RuntimePrincipalRole::Admin)
        {
            anyhow::bail!(
                "this Home has no owner yet; use `elastos identity arm-owner` to set it up"
            );
        }
        state.owner_recovery = Some(OwnerRecovery {
            origin: origin.into(),
            rp_id: rp_id.into(),
            secret_digest: digest,
            expires_at: now + ttl_secs,
            failed_attempts: 0,
        });
        Ok(())
    })?;
    Ok(secret)
}

pub(crate) struct OwnerRecoveryClient<'a> {
    pub origin: &'a str,
    pub rp_id: &'a str,
    pub code: &'a str,
}

fn owner_recovery_binding(client: &OwnerRecoveryClient<'_>) -> anyhow::Result<[u8; 32]> {
    let claimant = claimant_digest(client.code)?;
    Ok(Sha256::digest(serde_json::to_vec(&(
        "owner-recovery",
        client.origin,
        client.rp_id,
        claimant,
    ))?)
    .into())
}

fn require_owner_recovery(
    state: &AuthState,
    client: &OwnerRecoveryClient<'_>,
    now: u64,
) -> anyhow::Result<()> {
    let armed = state.owner_recovery.as_ref().ok_or(OwnerEnrollmentDenied)?;
    let claimant = claimant_digest(client.code)?;
    if armed.expires_at <= now
        || armed.origin != client.origin
        || armed.rp_id != client.rp_id
        || !same_claimant(&armed.secret_digest, &claimant)
    {
        return enrollment_denied();
    }
    Ok(())
}

/// Wrong codes allowed before the armed code is burned.
const MAX_OWNER_RECOVERY_FAILURES: u8 = 5;

/// Cheap gate run before any passkey or Kit work. An unarmed Home refuses
/// without writing. An expired code is removed and then refused. A wrong code
/// is counted, and the fifth wrong code burns the armed code.
pub(crate) fn check_owner_recovery_code(
    data_dir: &Path,
    client: &OwnerRecoveryClient<'_>,
) -> anyhow::Result<()> {
    let now = now_ts();
    let view = reads::OwnerSetupView::read(data_dir)?;
    // The view refuses both missing and expired codes. Only expiry needs a write.
    let Some(refused_digest) = (match view.refused_digest(client, now) {
        Err(error)
            if error.is::<OwnerEnrollmentDenied>()
                && reads::verify_ready(data_dir)?
                    .state()
                    .owner_recovery
                    .as_ref()
                    .is_some_and(|armed| armed.expires_at <= now) =>
        {
            return setup_lifecycle::scrub_expired_owner_recovery(data_dir);
        }
        result => result?,
    }) else {
        return Ok(());
    };
    mutate_auth_state(data_dir, |state| {
        if let Some(armed) = state
            .owner_recovery
            .as_mut()
            .filter(|armed| armed.secret_digest == refused_digest)
        {
            armed.failed_attempts = armed.failed_attempts.saturating_add(1);
            if armed.failed_attempts >= MAX_OWNER_RECOVERY_FAILURES {
                setup_lifecycle::clear_owner_recovery(state);
            }
        }
        Ok(())
    })?;
    enrollment_denied()
}

pub(crate) fn begin_owner_recovery(
    data_dir: &Path,
    identity: &mut elastos_identity::IdentityManager,
    client: &OwnerRecoveryClient<'_>,
    ceremony_id: &str,
) -> anyhow::Result<elastos_identity::CreationOptions> {
    let binding = owner_recovery_binding(client)?;
    check_owner_recovery_code(data_dir, client)?;
    let mut options = identity.begin_bound_principal_registration(
        ceremony_id,
        client.rp_id,
        client.origin,
        binding,
    )?;
    // The recovery code selects this Home. A Kit selects the account only at completion.
    name_passkey_registration(&mut options, "Account recovery", client.origin)?;
    Ok(options)
}

/// Registers the new passkey and moves the admin's root to it in one auth
/// write. Nothing is written unless the code is valid and the Kit is the
/// Recovery Kit this Home stored for one of its admins.
pub(crate) fn complete_owner_recovery(
    data_dir: &Path,
    identity: &mut elastos_identity::IdentityManager,
    client: &OwnerRecoveryClient<'_>,
    ceremony_id: &str,
    response: &elastos_identity::RegistrationResponse,
    kit: &RecoveryKitV1,
    before: Option<(&str, RuntimeAuditEventV1)>,
) -> anyhow::Result<AuthSessionGrantV1> {
    if ceremony_id.len() > 128
        || response._id.len() > 8192
        || response._raw_id.len() > 8192
        || response._type != "public-key"
        || response.response.client_data_json.len() > 4096
        || response.response.attestation_object.len() > 32768
    {
        return enrollment_denied();
    }
    let binding = owner_recovery_binding(client)?;
    require_person_recovery_kit(kit)?;
    verify_recovery_kit_material(kit)?;
    if kit.localhost_root != principal_kind_localhost_root(&kit.principal_id, PrincipalKind::Human)
    {
        anyhow::bail!("recovery kit root does not match its principal");
    }
    mutate_auth_state(data_dir, |state| {
        let now = now_ts();
        setup_lifecycle::refuse_expired_owner_recovery(data_dir, state, now)?;
        authorize_principal_protection(state, &kit.principal_id)?;
        require_owner_recovery(state, client, now)?;
        normalize_principal_records(state);
        let replaced = state
            .principals
            .iter()
            .filter(|principal| {
                principal.principal_id == kit.principal_id
                    || principal.localhost_root == kit.localhost_root
            })
            .cloned()
            .collect::<Vec<_>>();
        if !replaced.iter().any(|principal| {
            principal.kind == PrincipalKind::Human && principal.role == RuntimePrincipalRole::Admin
        }) {
            anyhow::bail!("recovery kit does not match an admin of this Home");
        }
        if !state.principal_root_protections.iter().any(|stored| {
            stored.principal_id == kit.principal_id
                && stored.localhost_root == kit.localhost_root
                && stored.data_key_id == kit.data_key_id
        }) {
            anyhow::bail!("recovery kit does not match this Home's root key for the admin");
        }
        identity.reload_credentials()?;
        let candidate = identity.verify_bound_registration(
            ceremony_id,
            response,
            client.rp_id,
            client.origin,
            binding,
        )?;
        // A credential saved by an interrupted earlier attempt has no principal
        // record; persist_guest_candidate below reconciles the same key and
        // refuses a different one, so only principal records block a retry.
        if !candidate.user_verified
            || state.principals.iter().any(|principal| {
                principal
                    .proof_binding
                    .passkey
                    .as_ref()
                    .is_some_and(|key| key.credential_id == candidate.credential.credential_id)
            })
        {
            return enrollment_denied();
        }
        let previous_history = identity.guest_credential_history()?;
        let proof_binding =
            ProofBinding::passkey_webauthn(elastos_runtime::auth::PasskeyWebAuthnBinding {
                credential_id: candidate.credential.credential_id.clone(),
                public_key: candidate.credential.public_key.clone(),
                sign_count: candidate.credential.sign_count,
                user_verified: true,
                origin: candidate.origin.clone(),
                rp_id: candidate.credential.rp_id.clone(),
                created_at: now,
                last_used_at: now,
                revoked_at: None,
            });
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.into(),
            principal_did: None,
            grant_id: format!("grant:{}", random_secret_hex()),
            session_id: format!("auth:{}", random_secret_hex()),
            principal_id: kit.principal_id.clone(),
            proof_binding_id: proof_binding.id(),
            issued_at: now,
            expires_at: now.saturating_add(AUTH_SESSION_TTL_SECS),
            apps: vec!["home".into(), "system".into()],
        };
        let event = sign_audit_event(
            data_dir,
            RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.into(),
                event_id: format!("audit:{}", random_secret_hex()),
                event_type: "auth.owner.recovered".into(),
                principal_id: Some(kit.principal_id.clone()),
                proof_binding_id: Some(proof_binding.id()),
                session_id: Some(grant.session_id.clone()),
                challenge_id: None,
                capsule_id: None,
                result: "ok".into(),
                reason:
                    "operator-armed owner recovery: new passkey bound to the admin's Recovery Kit"
                        .into(),
                occurred_at: now,
                signer_did: None,
                signature: None,
            },
        )?;
        let display_name = replaced
            .iter()
            .find(|principal| principal.role == RuntimePrincipalRole::Admin)
            .map(|principal| principal.display_name.clone())
            .unwrap_or_default();
        state.principals.retain(|principal| {
            principal.principal_id != kit.principal_id
                && principal.localhost_root != kit.localhost_root
        });
        for stored in &mut state.sessions {
            if replaced
                .iter()
                .any(|principal| principal.proof_binding_id == stored.grant.proof_binding_id)
            {
                stored.revoked_at.get_or_insert(now);
            }
        }
        state.principals.push(PrincipalRecord {
            principal_id: kit.principal_id.clone(),
            localhost_root: kit.localhost_root.clone(),
            proof_binding_id: proof_binding.id(),
            proof_binding,
            display_name,
            initial_profile_display_name: None,
            passkey_added_from: None,
            role: RuntimePrincipalRole::Admin,
            kind: PrincipalKind::Human,
            created_at: now,
            updated_at: now,
            owner: None,
            request_id: None,
            agent_host_package: None,
            retired_at: None,
            version: 0,
        });
        state.sessions.push(StoredAuthSession {
            grant: grant.clone(),
            revoked_at: None,
        });
        setup_lifecycle::clear_owner_recovery(state);
        push_audit_event(data_dir, state, event)?;
        setup_lifecycle::end_in_state(data_dir, state, before, now)?;
        // Last effect before the single auth write: the credential file. A
        // crash between the two leaves only an orphan credential, which a
        // retry with the same passkey reconciles.
        identity.persist_guest_candidate(&candidate, &previous_history)?;
        #[cfg(test)]
        owner_enrollment_test_fault(data_dir, OwnerEnrollmentTestFault::AfterCredential)?;
        identity.cancel_challenge(ceremony_id);
        Ok(grant)
    })
}

/// A signed-in person adding another passkey to their own account. Every
/// field comes from the verified launch, never from the request body.
pub(crate) struct PasskeyAddClient<'a> {
    pub origin: &'a str,
    pub rp_id: &'a str,
    pub principal_id: &'a str,
    pub proof_binding_id: &'a str,
    pub session_id: &'a str,
}

fn passkey_add_binding(client: &PasskeyAddClient<'_>) -> anyhow::Result<[u8; 32]> {
    Ok(Sha256::digest(serde_json::to_vec(&(
        "passkey-add",
        client.origin,
        client.rp_id,
        client.principal_id,
        client.proof_binding_id,
        client.session_id,
    ))?)
    .into())
}

/// Starts a registration only this session can complete.
pub(crate) fn begin_passkey_add(
    identity: &mut elastos_identity::IdentityManager,
    client: &PasskeyAddClient<'_>,
    ceremony_id: &str,
) -> anyhow::Result<elastos_identity::CreationOptions> {
    let binding = passkey_add_binding(client)?;
    identity.begin_bound_principal_registration(ceremony_id, client.rp_id, client.origin, binding)
}

/// Adds the new passkey to the signing owner's own account: same principal,
/// same root, admin role. Only an admin passkey that is still active when
/// the auth write runs can add one, so the new passkey is never a guest and
/// never admin for anyone else. Nothing else on this Home changes.
pub(crate) fn complete_passkey_add(
    data_dir: &Path,
    identity: &mut elastos_identity::IdentityManager,
    client: &PasskeyAddClient<'_>,
    ceremony_id: &str,
    response: &elastos_identity::RegistrationResponse,
) -> anyhow::Result<PrincipalRecord> {
    if ceremony_id.len() > 128
        || response._id.len() > 8192
        || response._raw_id.len() > 8192
        || response._type != "public-key"
        || response.response.client_data_json.len() > 4096
        || response.response.attestation_object.len() > 32768
    {
        return enrollment_denied();
    }
    let binding = passkey_add_binding(client)?;
    let record = mutate_auth_state(data_dir, |state| {
        let now = now_ts();
        normalize_principal_records(state);
        let session = load_active_session_grant(data_dir, client.session_id, now)?;
        if session.principal_id != client.principal_id
            || (!session.proof_binding_id.starts_with("proof:signin-wallet:")
                && session.proof_binding_id != client.proof_binding_id)
        {
            return enrollment_denied();
        }

        let signer = state
            .principals
            .iter()
            .find(|principal| {
                principal.proof_binding_id == client.proof_binding_id
                    && principal.principal_id == client.principal_id
            })
            .cloned()
            .ok_or(OwnerEnrollmentDenied)?;
        ensure_proof_binding_not_revoked(&signer)?;
        if signer.role != RuntimePrincipalRole::Admin {
            anyhow::bail!("admin passkey required to add a passkey");
        }
        if signer
            .proof_binding
            .passkey
            .as_ref()
            .is_none_or(|passkey| passkey.rp_id != client.rp_id)
        {
            return enrollment_denied();
        }
        identity.reload_credentials()?;
        let candidate = identity.verify_bound_registration(
            ceremony_id,
            response,
            client.rp_id,
            client.origin,
            binding,
        )?;
        if !candidate.user_verified
            || state.principals.iter().any(|principal| {
                principal
                    .proof_binding
                    .passkey
                    .as_ref()
                    .is_some_and(|key| key.credential_id == candidate.credential.credential_id)
            })
        {
            return enrollment_denied();
        }
        let previous_history = identity.guest_credential_history()?;
        let proof_binding =
            ProofBinding::passkey_webauthn(elastos_runtime::auth::PasskeyWebAuthnBinding {
                credential_id: candidate.credential.credential_id.clone(),
                public_key: candidate.credential.public_key.clone(),
                sign_count: candidate.credential.sign_count,
                user_verified: true,
                origin: candidate.origin.clone(),
                rp_id: candidate.credential.rp_id.clone(),
                created_at: now,
                last_used_at: now,
                revoked_at: None,
            });
        let event = sign_audit_event(
            data_dir,
            RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.into(),
                event_id: format!("audit:{}", random_secret_hex()),
                event_type: "auth.passkey.added".into(),
                principal_id: Some(signer.principal_id.clone()),
                proof_binding_id: Some(proof_binding.id()),
                session_id: Some(client.session_id.into()),
                challenge_id: None,
                capsule_id: None,
                result: "ok".into(),
                reason: "passkey added to the signed-in account after fresh passkey approval"
                    .into(),
                occurred_at: now,
                signer_did: None,
                signature: None,
            },
        )?;
        let record = PrincipalRecord {
            principal_id: signer.principal_id.clone(),
            localhost_root: signer.localhost_root.clone(),
            proof_binding_id: proof_binding.id(),
            proof_binding,
            display_name: signer.display_name.clone(),
            initial_profile_display_name: None,
            passkey_added_from: None,
            role: RuntimePrincipalRole::Admin,
            kind: signer.kind,
            created_at: now,
            updated_at: now,
            owner: None,
            request_id: None,
            agent_host_package: None,
            retired_at: None,
            version: signer.version,
        };
        state.principals.push(record.clone());
        push_audit_event(data_dir, state, event)?;
        // Last effect before the single auth write, as in owner recovery. If
        // the write fails, the credential has no account: it cannot sign in
        // and is not listed, and the challenge stays open so a retry with the
        // same response reconciles this credential instead of refusing it.
        identity.persist_guest_candidate(&candidate, &previous_history)?;
        #[cfg(test)]
        owner_enrollment_test_fault(data_dir, OwnerEnrollmentTestFault::AfterCredential)?;
        Ok(record)
    })?;
    identity.cancel_challenge(ceremony_id);
    Ok(record)
}

pub(crate) fn random_secret_hex() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn check_owner_claim(
    data_dir: &Path,
    record: &OwnerEnrollment,
    request: &OwnerAdmission<'_>,
) -> anyhow::Result<()> {
    if record.origin.len() > 512 || record.rp_id.len() > 253 {
        return enrollment_denied();
    }
    if record.public {
        require_secure_owner_persistence(data_dir)?;
    }
    let (_, runtime_id) = elastos_identity::load_or_create_did(data_dir)?;
    if record.runtime_id != runtime_id
        || record.purpose != "first-owner"
        || record.origin != request.origin
        || record.rp_id != request.rp_id
        || (!record.public && !request.loopback)
        || !same_claimant(&record.secret_digest, &claimant_digest(request.claimant)?)
    {
        return enrollment_denied();
    }
    Ok(())
}

pub(crate) fn begin_owner_enrollment(
    data_dir: &Path,
    identity: &mut elastos_identity::IdentityManager,
    request: &OwnerAdmission<'_>,
    ceremony_id: &str,
    now: u64,
) -> anyhow::Result<Option<(String, Option<elastos_identity::CreationOptions>)>> {
    // Existing callers select credential enrollment, not public Profile consent.
    begin_owner_enrollment_with_intent(data_dir, identity, request, ceremony_id, None, now)
}

pub(crate) fn begin_owner_enrollment_with_intent(
    data_dir: &Path,
    identity: &mut elastos_identity::IdentityManager,
    request: &OwnerAdmission<'_>,
    ceremony_id: &str,
    intent: Option<&PasskeyEnrollmentIntent>,
    now: u64,
) -> anyhow::Result<Option<(String, Option<elastos_identity::CreationOptions>)>> {
    validate_owner_enrollment_intent(intent)?;
    mutate_auth_state(data_dir, |state| {
        identity.reload_credentials()?;
        setup_lifecycle::guard_closed_begin(state)?;
        if let Some(record) = &state.owner_enrollment {
            if let OwnerEnrollmentPhase::Verified { verification } = &record.phase {
                check_owner_claim(data_dir, record, request)?;
                if verification.intent.as_ref() != intent {
                    return enrollment_denied();
                }
                require_unowned(data_dir, state, identity, true)?;
                return Ok(Some((verification.ceremony_id.clone(), None)));
            }
        }
        if !state.principals.is_empty() {
            return Ok(None);
        }
        require_unowned(data_dir, state, identity, false)?;
        let expired_local = request.loopback
            && state.owner_enrollment.as_ref().is_some_and(|record| {
                !record.public
                    && record.expires_at <= now
                    && matches!(
                        record.phase,
                        OwnerEnrollmentPhase::Issued | OwnerEnrollmentPhase::Claimed { .. }
                    )
            });
        if state.owner_enrollment.is_none() || expired_local {
            if !request.loopback {
                return enrollment_denied();
            }
            if request.origin.len() > 512 || request.rp_id.len() > 253 {
                return enrollment_denied();
            }
            let (_, runtime_id) = elastos_identity::load_or_create_did(data_dir)?;
            state.owner_enrollment = Some(OwnerEnrollment {
                runtime_id,
                purpose: "first-owner".into(),
                origin: request.origin.into(),
                rp_id: request.rp_id.into(),
                secret_digest: claimant_digest(request.claimant)?,
                expires_at: now + 300,
                public: false,
                phase: OwnerEnrollmentPhase::Issued,
            });
        }
        let record = state
            .owner_enrollment
            .as_mut()
            .ok_or(OwnerEnrollmentDenied)?;
        check_owner_claim(data_dir, record, request)?;
        if record.expires_at <= now {
            return enrollment_denied();
        }
        if let Some(PasskeyEnrollmentIntent::Create { public_name }) = intent {
            crate::collaboration_profile_authority::validate_profile_authority_update(
                data_dir,
                public_name,
                None,
            )?;
        }
        if let OwnerEnrollmentPhase::Claimed { intent: saved, .. } = &record.phase {
            if saved.as_ref() != intent {
                return enrollment_denied();
            }
        }
        let mut options =
            identity.begin_principal_registration(ceremony_id, request.rp_id, request.origin)?;
        name_passkey_registration(
            &mut options,
            registration_account_name(intent),
            request.origin,
        )?;
        // The durable record owns this challenge; remove the redundant RAM ceremony.
        identity.cancel_challenge(ceremony_id);
        match &record.phase {
            OwnerEnrollmentPhase::Issued => {
                record.phase = OwnerEnrollmentPhase::Claimed {
                    ceremony_id: ceremony_id.into(),
                    challenge: options.public_key.challenge.clone(),
                    intent: intent.cloned(),
                };
                Ok(Some((ceremony_id.into(), Some(options))))
            }
            OwnerEnrollmentPhase::Claimed {
                ceremony_id,
                challenge,
                ..
            } => {
                options.public_key.challenge.clone_from(challenge);
                Ok(Some((ceremony_id.clone(), Some(options))))
            }
            _ => enrollment_denied(),
        }
    })
}

pub(crate) fn complete_owner_enrollment(
    data_dir: &Path,
    identity: &mut elastos_identity::IdentityManager,
    request: &OwnerAdmission<'_>,
    ceremony_id: &str,
    response: Option<&elastos_identity::RegistrationResponse>,
    display_name: Option<&str>,
    now: u64,
) -> anyhow::Result<Option<AuthSessionGrantV1>> {
    complete_owner_enrollment_with_names(
        data_dir,
        identity,
        request,
        ceremony_id,
        response,
        OwnerEnrollmentNames {
            display_name,
            profile_display_name: None,
        },
        now,
    )
}

pub(crate) fn complete_owner_enrollment_with_names(
    data_dir: &Path,
    identity: &mut elastos_identity::IdentityManager,
    request: &OwnerAdmission<'_>,
    ceremony_id: &str,
    response: Option<&elastos_identity::RegistrationResponse>,
    names: OwnerEnrollmentNames<'_>,
    now: u64,
) -> anyhow::Result<Option<AuthSessionGrantV1>> {
    complete_owner_enrollment_with_intent(
        data_dir,
        identity,
        request,
        ceremony_id,
        response,
        OwnerEnrollmentCompletion {
            intent: None,
            names,
        },
        now,
    )
}

pub(crate) fn complete_owner_enrollment_with_intent(
    data_dir: &Path,
    identity: &mut elastos_identity::IdentityManager,
    request: &OwnerAdmission<'_>,
    ceremony_id: &str,
    response: Option<&elastos_identity::RegistrationResponse>,
    completion: OwnerEnrollmentCompletion<'_>,
    now: u64,
) -> anyhow::Result<Option<AuthSessionGrantV1>> {
    let intent = completion.intent;
    validate_owner_enrollment_intent(intent)?;
    let names = match intent {
        Some(intent) => {
            if completion.names.display_name.is_some()
                || completion.names.profile_display_name.is_some()
            {
                return enrollment_denied();
            }
            let name = match intent {
                PasskeyEnrollmentIntent::Create { public_name } => Some(public_name.as_str()),
                PasskeyEnrollmentIntent::Recover {} => None,
            };
            OwnerEnrollmentNames {
                display_name: name,
                profile_display_name: name,
            }
        }
        None => completion.names,
    };
    let display_name = names.display_name;
    let profile_display_name = names.profile_display_name;
    let response_digest = response
        .map(|response| {
            serde_json::to_vec(response).map(|bytes| <[u8; 32]>::from(Sha256::digest(bytes)))
        })
        .transpose()?;
    let result = mutate_auth_state(data_dir, |state| {
        identity.reload_credentials()?;
        let Some(mut record) = state.owner_enrollment.clone() else {
            setup_lifecycle::refuse_setup_replay(state, request.claimant, ceremony_id)?;
            if !state.principals.is_empty() {
                return Ok(None);
            }
            return enrollment_denied();
        };
        let owns_ceremony = match &record.phase {
            OwnerEnrollmentPhase::Claimed {
                ceremony_id: saved, ..
            } => saved == ceremony_id,
            OwnerEnrollmentPhase::Verified { verification }
            | OwnerEnrollmentPhase::Consumed { verification, .. } => {
                verification.ceremony_id == ceremony_id
            }
            OwnerEnrollmentPhase::Issued => false,
        };
        if !owns_ceremony {
            if !state.principals.is_empty() {
                return Ok(None);
            }
            return enrollment_denied();
        }
        check_owner_claim(data_dir, &record, request)?;
        if let OwnerEnrollmentPhase::Claimed {
            challenge,
            intent: saved,
            ..
        } = &record.phase
        {
            if saved.as_ref() != intent {
                return enrollment_denied();
            }
            if record.expires_at <= now {
                return enrollment_denied();
            }
            require_unowned(data_dir, state, identity, false)?;
            let candidate = elastos_identity::IdentityManager::verify_registration_candidate(
                response.ok_or(OwnerEnrollmentDenied)?,
                request.rp_id,
                request.origin,
                challenge,
            )?;
            record.phase = OwnerEnrollmentPhase::Verified {
                verification: OwnerVerification {
                    ceremony_id: ceremony_id.into(),
                    intent: intent.cloned(),
                    response_digest: response_digest.ok_or(OwnerEnrollmentDenied)?,
                    candidate,
                    display_name: clean_principal_display_name(display_name)?,
                    profile_display_name: clean_principal_display_name(profile_display_name)?,
                },
            };
            state.owner_enrollment = Some(record.clone());
            // The admission and exact candidate reach disk BEFORE credential effects.
            save_auth_state(data_dir, state, None)?;
        }
        let verification = match &record.phase {
            OwnerEnrollmentPhase::Verified { verification }
            | OwnerEnrollmentPhase::Consumed { verification, .. } => verification.clone(),
            _ => return enrollment_denied(),
        };
        if verification.intent.as_ref() != intent {
            return enrollment_denied();
        }
        if response_digest.is_some_and(|digest| digest != verification.response_digest)
            || (response.is_some() || display_name.is_some())
                && verification.display_name != clean_principal_display_name(display_name)?
        {
            return enrollment_denied();
        }
        if (response.is_some() || profile_display_name.is_some())
            && verification.profile_display_name
                != clean_principal_display_name(profile_display_name)?
        {
            return enrollment_denied();
        }
        setup_lifecycle::refuse_consumed_enrollment(data_dir, state, &record.phase, now)?;
        require_unowned(data_dir, state, identity, true)?;
        #[cfg(test)]
        owner_enrollment_test_fault(data_dir, OwnerEnrollmentTestFault::BeforeCredential)?;
        identity.persist_enrollment_candidate(&verification.candidate)?;
        #[cfg(test)]
        owner_enrollment_test_fault(data_dir, OwnerEnrollmentTestFault::AfterCredential)?;
        let candidate = verification.candidate;
        let binding =
            ProofBinding::passkey_webauthn(elastos_runtime::auth::PasskeyWebAuthnBinding {
                credential_id: candidate.credential.credential_id.clone(),
                public_key: candidate.credential.public_key,
                sign_count: identity.credentials()[0].sign_count,
                user_verified: candidate.user_verified,
                origin: candidate.origin,
                rp_id: candidate.credential.rp_id.clone(),
                created_at: now,
                last_used_at: now,
                revoked_at: None,
            });
        let principal_id = passkey_credential_principal_id(
            &candidate.credential.rp_id,
            &candidate.credential.credential_id,
        )?;
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.into(),
            principal_did: None,
            grant_id: format!("grant:{}", random_secret_hex()),
            session_id: format!("auth:{}", random_secret_hex()),
            principal_id: principal_id.clone(),
            proof_binding_id: binding.id(),
            issued_at: now,
            expires_at: now.saturating_add(AUTH_SESSION_TTL_SECS),
            apps: vec!["home".into(), "system".into()],
        };
        let event = sign_audit_event(
            data_dir,
            RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.into(),
                event_id: format!("audit:{}", random_secret_hex()),
                event_type: "auth.owner.enrolled".into(),
                principal_id: Some(principal_id.clone()),
                proof_binding_id: Some(binding.id()),
                session_id: Some(grant.session_id.clone()),
                challenge_id: None,
                capsule_id: None,
                result: "ok".into(),
                reason: "first owner passkey verified".into(),
                occurred_at: now,
                signer_did: None,
                signature: None,
            },
        )?;
        state.principals.push(PrincipalRecord {
            localhost_root: principal_kind_localhost_root(&principal_id, PrincipalKind::Human),
            principal_id,
            proof_binding_id: binding.id(),
            proof_binding: binding,
            display_name: verification.display_name.unwrap_or_default(),
            initial_profile_display_name: verification.profile_display_name.clone(),
            passkey_added_from: None,
            role: RuntimePrincipalRole::Admin,
            kind: PrincipalKind::Human,
            created_at: now,
            updated_at: now,
            owner: None,
            request_id: None,
            agent_host_package: None,
            retired_at: None,
            version: 0,
        });
        state.sessions.push(StoredAuthSession {
            grant: grant.clone(),
            revoked_at: None,
        });
        push_audit_event(data_dir, state, event)?;
        let OwnerEnrollmentPhase::Verified { verification } = record.phase else {
            return enrollment_denied();
        };
        record.phase = OwnerEnrollmentPhase::Consumed {
            verification,
            session_id: grant.session_id.clone(),
        };
        state.owner_enrollment = Some(record);
        setup_lifecycle::close_setup_key(data_dir, state, now)?;
        // Principal, grant, audit and consumption use this ONE terminal auth write.
        #[cfg(test)]
        owner_enrollment_test_fault(data_dir, OwnerEnrollmentTestFault::BeforeTerminal)?;
        Ok(Some(grant))
    });
    #[cfg(test)]
    if matches!(&result, Ok(Some(_))) {
        owner_enrollment_test_fault(data_dir, OwnerEnrollmentTestFault::AfterTerminal)?;
    }
    result
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnerEnrollmentTestFault {
    BeforeCredential,
    AfterCredential,
    BeforeTerminal,
    AfterTerminal,
}

#[cfg(test)]
thread_local! {
    static OWNER_ENROLLMENT_TEST_FAULT: std::cell::RefCell<Option<(PathBuf, OwnerEnrollmentTestFault)>> = const { std::cell::RefCell::new(None) };
}

#[cfg(unix)]
#[cfg(test)]
pub(crate) fn fail_owner_enrollment_once_for_test(
    data_dir: &Path,
    fault: OwnerEnrollmentTestFault,
) {
    OWNER_ENROLLMENT_TEST_FAULT.with(|slot| *slot.borrow_mut() = Some((data_dir.into(), fault)));
}

#[cfg(test)]
fn owner_enrollment_test_fault(
    data_dir: &Path,
    point: OwnerEnrollmentTestFault,
) -> anyhow::Result<()> {
    OWNER_ENROLLMENT_TEST_FAULT.with(|slot| {
        let mut fault = slot.borrow_mut();
        if fault
            .as_ref()
            .is_some_and(|(path, selected)| path == data_dir && *selected == point)
        {
            *fault = None;
            anyhow::bail!("injected owner persistence failure");
        }
        Ok(())
    })
}

#[cfg(test)]
pub(crate) fn owner_attestation_for_test(
    challenge: &str,
    rp: &str,
    origin: &str,
) -> elastos_identity::RegistrationResponse {
    passkey_attestation_with_id_for_test(challenge, rp, origin, b"synthetic-owner")
}

#[cfg(test)]
pub(crate) fn passkey_attestation_with_id_for_test(
    challenge: &str,
    rp: &str,
    origin: &str,
    id: &[u8],
) -> elastos_identity::RegistrationResponse {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let mut auth_data = Sha256::digest(rp.as_bytes()).to_vec();
    auth_data.push(0x45);
    auth_data.extend_from_slice(&[0; 20]);
    auth_data.extend_from_slice(&(id.len() as u16).to_be_bytes());
    auth_data.extend_from_slice(id);
    auth_data.extend_from_slice(
        &hex::decode(concat!(
            "a5010203262001215820",
            "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
            "225820",
            "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5"
        ))
        .unwrap(),
    );
    // Fixed fmt:none CBOR fixture, as in the HTTPS guest registration test.
    let mut attestation =
        hex::decode("a363666d74646e6f6e656761747453746d74a0686175746844617461").unwrap();
    attestation.extend_from_slice(&[0x58, u8::try_from(auth_data.len()).unwrap()]);
    attestation.extend_from_slice(&auth_data);
    serde_json::from_value(serde_json::json!({"id": URL_SAFE_NO_PAD.encode(id), "rawId": URL_SAFE_NO_PAD.encode(id), "type": "public-key", "response": {"clientDataJson": URL_SAFE_NO_PAD.encode(serde_json::json!({"type": "webauthn.create", "challenge": challenge, "origin": origin, "crossOrigin": false}).to_string()), "attestationObject": URL_SAFE_NO_PAD.encode(attestation)}})).unwrap()
}

#[cfg(unix)]
#[cfg(test)]
mod guest_registration_tests {
    use super::*;

    fn client(claim: &str) -> GuestRegistrationClient<'_> {
        GuestRegistrationClient {
            origin: "http://localhost:61180",
            rp_id: "localhost",
            client_claim: claim,
        }
    }

    fn fixture() -> (tempfile::TempDir, elastos_identity::IdentityManager) {
        let root = tempfile::tempdir().unwrap();
        let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
        let secret = random_secret_hex();
        let owner = OwnerAdmission {
            origin: client(&secret).origin,
            rp_id: "localhost",
            claimant: &secret,
            loopback: true,
        };
        let (_, options) =
            begin_owner_enrollment(root.path(), &mut identity, &owner, "owner", now_ts())
                .unwrap()
                .unwrap();
        let response = owner_attestation_for_test(
            &options.unwrap().public_key.challenge,
            "localhost",
            owner.origin,
        );
        complete_owner_enrollment(
            root.path(),
            &mut identity,
            &owner,
            "owner",
            Some(&response),
            None,
            now_ts(),
        )
        .unwrap()
        .unwrap();
        set_guest_registration_enabled(root.path(), true, now_ts()).unwrap();
        (root, identity)
    }

    fn begin(
        root: &Path,
        identity: &mut elastos_identity::IdentityManager,
        claim: &str,
        id: &str,
    ) -> elastos_identity::RegistrationResponse {
        let options = begin_guest_registration(
            root,
            identity,
            &client(claim),
            id,
            &PasskeyEnrollmentIntent::Recover {},
        )
        .unwrap();
        passkey_attestation_with_id_for_test(
            &options.public_key.challenge,
            "localhost",
            client(claim).origin,
            id.as_bytes(),
        )
    }

    #[cfg(unix)]
    #[test]
    fn full_guest_store_refuses_new_records_but_keeps_completion_replay() {
        let (root, mut identity) = fixture();
        let claim = random_secret_hex();
        let intent = PasskeyEnrollmentIntent::Recover {};
        // Begin one valid ceremony before the retained-record pool fills.
        let pending = begin(root.path(), &mut identity, &claim, "pending");
        let mut first = None;
        for index in 0..MAX_GUEST_REGISTRATIONS {
            let id = format!("guest-{index}");
            let response = begin(root.path(), &mut identity, &claim, &id);
            let grant = complete_guest_registration(
                root.path(),
                &mut identity,
                &client(&claim),
                &id,
                &response,
                &intent,
            )
            .unwrap();
            if first.is_none() {
                first = Some((id, response, grant));
            }
        }
        let before = std::fs::read(auth_state_path(root.path()).unwrap()).unwrap();
        let credentials = identity.credentials().len();
        for result in [
            begin_guest_registration(root.path(), &mut identity, &client(&claim), "new", &intent)
                .map(|_| ()),
            complete_guest_registration(
                root.path(),
                &mut identity,
                &client(&claim),
                "pending",
                &pending,
                &intent,
            )
            .map(|_| ()),
        ] {
            let error = result.unwrap_err();
            let capacity = error
                .downcast_ref::<GuestRegistrationCapacityExceeded>()
                .unwrap();
            assert!(capacity
                .retry_after_secs
                .is_some_and(|seconds| { seconds > 0 && seconds <= AUTH_SESSION_TTL_SECS }));
        }
        assert_eq!(
            std::fs::read(auth_state_path(root.path()).unwrap()).unwrap(),
            before
        );
        assert_eq!(identity.credentials().len(), credentials);
        let (id, response, grant) = first.unwrap();
        let replay = complete_guest_registration(
            root.path(),
            &mut identity,
            &client(&claim),
            &id,
            &response,
            &intent,
        )
        .unwrap();
        assert_eq!(replay.session_id, grant.session_id);

        // Capacity cannot override an owner's registration policy.
        set_guest_registration_enabled(root.path(), false, now_ts()).unwrap();
        assert!(begin_guest_registration(
            root.path(),
            &mut identity,
            &client(&claim),
            "new",
            &intent,
        )
        .unwrap_err()
        .is::<OwnerEnrollmentDenied>());
        set_guest_registration_enabled(root.path(), true, now_ts()).unwrap();
        mutate_auth_state(root.path(), |state| {
            state.guest_registrations[0]
                .terminal
                .as_mut()
                .unwrap()
                .expires_at = now_ts() - 1;
            Ok(())
        })
        .unwrap();
        // The denied valid completion can fill the expired slot without a new begin.
        complete_guest_registration(
            root.path(),
            &mut identity,
            &client(&claim),
            "pending",
            &pending,
            &intent,
        )
        .unwrap();
        assert_eq!(
            load_auth_state(root.path())
                .unwrap()
                .guest_registrations
                .len(),
            MAX_GUEST_REGISTRATIONS
        );
    }

    #[cfg(unix)]
    #[test]
    fn guest_capacity_retry_uses_only_known_terminal_expiry() {
        let (root, mut identity) = fixture();
        let claim = random_secret_hex();
        let response = begin(root.path(), &mut identity, &claim, "guest");
        complete_guest_registration(
            root.path(),
            &mut identity,
            &client(&claim),
            "guest",
            &response,
            &PasskeyEnrollmentIntent::Recover {},
        )
        .unwrap();
        let mut state = load_auth_state(root.path()).unwrap();
        let expiry = state.guest_registrations[0]
            .terminal
            .as_ref()
            .unwrap()
            .expires_at;
        let error = guest_registration_capacity_error(&state, expiry - 90);
        assert_eq!(
            error
                .downcast_ref::<GuestRegistrationCapacityExceeded>()
                .unwrap()
                .retry_after_secs,
            Some(90)
        );
        // Interrupted records have no guaranteed expiry; advertise no deadline.
        state.guest_registrations[0].terminal = None;
        let error = guest_registration_capacity_error(&state, expiry - 90);
        assert_eq!(
            error
                .downcast_ref::<GuestRegistrationCapacityExceeded>()
                .unwrap()
                .retry_after_secs,
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn guest_registration_restart_reconciles_each_effect_boundary_once() {
        for fault in [
            OwnerEnrollmentTestFault::BeforeCredential,
            OwnerEnrollmentTestFault::AfterCredential,
            OwnerEnrollmentTestFault::BeforeTerminal,
            OwnerEnrollmentTestFault::AfterTerminal,
        ] {
            let (root, mut identity) = fixture();
            let claim = random_secret_hex();
            let response = begin(root.path(), &mut identity, &claim, "guest");
            let intent = PasskeyEnrollmentIntent::Recover {};
            fail_owner_enrollment_once_for_test(root.path(), fault);
            assert!(complete_guest_registration(
                root.path(),
                &mut identity,
                &client(&claim),
                "guest",
                &response,
                &intent
            )
            .is_err());
            drop(identity);
            let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
            let auth_before = std::fs::read(auth_state_path(root.path()).unwrap()).unwrap();
            assert!(complete_guest_registration(
                root.path(),
                &mut identity,
                &client(&random_secret_hex()),
                "guest",
                &response,
                &intent
            )
            .is_err());
            assert_eq!(
                std::fs::read(auth_state_path(root.path()).unwrap()).unwrap(),
                auth_before
            );
            let grant = complete_guest_registration(
                root.path(),
                &mut identity,
                &client(&claim),
                "guest",
                &response,
                &intent,
            )
            .unwrap();
            let replay = complete_guest_registration(
                root.path(),
                &mut identity,
                &client(&claim),
                "guest",
                &response,
                &intent,
            )
            .unwrap();
            assert_eq!(grant.session_id, replay.session_id);
            let state = load_auth_state(root.path()).unwrap();
            assert_eq!(state.principals.len(), 2);
            assert_eq!(state.sessions.len(), 2);
            assert_eq!(identity.credentials().len(), 2);
            assert_eq!(
                state
                    .principals
                    .iter()
                    .filter(|p| p.role == RuntimePrincipalRole::Guest)
                    .count(),
                1
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn guest_registration_concurrent_ceremonies_and_retries_preserve_grants() {
        for same_ceremony in [false, true] {
            let (root, mut identity) = fixture();
            let claim = random_secret_hex();
            let first = begin(root.path(), &mut identity, &claim, "first");
            let second = if same_ceremony {
                None
            } else {
                Some(begin(root.path(), &mut identity, &claim, "second"))
            };
            // Persist both verified candidates, then restart each independent caller.
            for (id, response) in [("first", Some(&first)), ("second", second.as_ref())] {
                if let Some(response) = response {
                    fail_owner_enrollment_once_for_test(
                        root.path(),
                        OwnerEnrollmentTestFault::BeforeCredential,
                    );
                    assert!(complete_guest_registration(
                        root.path(),
                        &mut identity,
                        &client(&claim),
                        id,
                        response,
                        &PasskeyEnrollmentIntent::Recover {}
                    )
                    .is_err());
                }
            }
            let barrier = std::sync::Barrier::new(2);
            let grants = std::thread::scope(|scope| {
                let launch = |id, response| {
                    let barrier = &barrier;
                    let claim = &claim;
                    let root = root.path();
                    scope.spawn(move || {
                        let mut identity =
                            elastos_identity::IdentityManager::new(root.into()).unwrap();
                        barrier.wait();
                        complete_guest_registration(
                            root,
                            &mut identity,
                            &client(claim),
                            id,
                            response,
                            &PasskeyEnrollmentIntent::Recover {},
                        )
                        .unwrap()
                    })
                };
                let a = launch("first", &first);
                let b = launch(
                    if same_ceremony { "first" } else { "second" },
                    second.as_ref().unwrap_or(&first),
                );
                (a.join().unwrap(), b.join().unwrap())
            });
            assert_eq!(grants.0.session_id == grants.1.session_id, same_ceremony);
            let state = load_auth_state(root.path()).unwrap();
            assert_eq!(state.principals.len(), if same_ceremony { 2 } else { 3 });
            assert_eq!(state.sessions.len(), state.principals.len());
        }
    }

    #[cfg(unix)]
    #[test]
    fn guest_registration_terminal_replay_requires_original_expiry_and_current_policy() {
        for denial in ["expiry", "session", "guest", "admin", "policy"] {
            let (root, mut identity) = fixture();
            let claim = random_secret_hex();
            let response = begin(root.path(), &mut identity, &claim, "guest");
            let intent = PasskeyEnrollmentIntent::Recover {};
            let grant = complete_guest_registration(
                root.path(),
                &mut identity,
                &client(&claim),
                "guest",
                &response,
                &intent,
            )
            .unwrap();
            mutate_auth_state(root.path(), |state| {
                match denial {
                    "expiry" => {
                        state.guest_registrations[0]
                            .terminal
                            .as_mut()
                            .unwrap()
                            .expires_at = now_ts() - 1;
                        state
                            .sessions
                            .iter_mut()
                            .find(|s| s.grant.session_id == grant.session_id)
                            .unwrap()
                            .grant
                            .expires_at = now_ts() + 3600;
                    }
                    "session" => {
                        state
                            .sessions
                            .iter_mut()
                            .find(|s| s.grant.session_id == grant.session_id)
                            .unwrap()
                            .revoked_at = Some(now_ts())
                    }
                    "guest" | "admin" => {
                        state
                            .principals
                            .iter_mut()
                            .find(|p| {
                                (p.role == RuntimePrincipalRole::Guest) == (denial == "guest")
                            })
                            .unwrap()
                            .proof_binding
                            .passkey
                            .as_mut()
                            .unwrap()
                            .revoked_at = Some(now_ts())
                    }
                    "policy" => state.guest_registration_enabled = false,
                    _ => unreachable!(),
                }
                Ok(())
            })
            .unwrap();
            let before = std::fs::read(auth_state_path(root.path()).unwrap()).unwrap();
            assert!(
                complete_guest_registration(
                    root.path(),
                    &mut identity,
                    &client(&claim),
                    "guest",
                    &response,
                    &intent
                )
                .is_err(),
                "{denial}"
            );
            assert_eq!(
                std::fs::read(auth_state_path(root.path()).unwrap()).unwrap(),
                before
            );
        }
    }
}

#[cfg(unix)]
#[cfg(test)]
mod owner_recovery_tests {
    use super::*;

    const ORIGIN: &str = "http://localhost:61180";

    struct Home {
        root: tempfile::TempDir,
        identity: elastos_identity::IdentityManager,
        admin: PrincipalRecord,
        kit: RecoveryKitV1,
    }

    /// An owned Home whose admin made a Recovery Kit, with guest registration off.
    fn home() -> Home {
        let root = tempfile::tempdir().unwrap();
        let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
        let secret = random_secret_hex();
        let owner = OwnerAdmission {
            origin: ORIGIN,
            rp_id: "localhost",
            claimant: &secret,
            loopback: true,
        };
        let (_, options) =
            begin_owner_enrollment(root.path(), &mut identity, &owner, "owner", now_ts())
                .unwrap()
                .unwrap();
        let response =
            owner_attestation_for_test(&options.unwrap().public_key.challenge, "localhost", ORIGIN);
        let grant = complete_owner_enrollment(
            root.path(),
            &mut identity,
            &owner,
            "owner",
            Some(&response),
            None,
            now_ts(),
        )
        .unwrap()
        .unwrap();
        let admin = load_principal_for_proof_binding(root.path(), &grant.proof_binding_id).unwrap();
        let kit = stored_kit(root.path(), &admin.principal_id);
        Home {
            root,
            identity,
            admin,
            kit,
        }
    }

    fn stored_kit(data_dir: &Path, principal_id: &str) -> RecoveryKitV1 {
        let protection = store_test_principal_root_protection(data_dir, principal_id);
        recovery_kit_from_archive(data_dir, protection.protectors[0].archive.as_ref().unwrap())
            .unwrap()
    }

    fn arm(home: &Home) -> String {
        arm_owner_recovery(home.root.path(), ORIGIN, "localhost", 300)
            .unwrap()
            .to_string()
    }

    fn begin(
        home: &mut Home,
        code: &str,
    ) -> anyhow::Result<elastos_identity::RegistrationResponse> {
        let client = OwnerRecoveryClient {
            origin: ORIGIN,
            rp_id: "localhost",
            code,
        };
        let options =
            begin_owner_recovery(home.root.path(), &mut home.identity, &client, "recovery")?;
        Ok(passkey_attestation_with_id_for_test(
            &options.public_key.challenge,
            "localhost",
            ORIGIN,
            b"replacement-passkey",
        ))
    }

    fn complete(
        home: &mut Home,
        code: &str,
        response: &elastos_identity::RegistrationResponse,
        kit: &RecoveryKitV1,
    ) -> anyhow::Result<AuthSessionGrantV1> {
        let client = OwnerRecoveryClient {
            origin: ORIGIN,
            rp_id: "localhost",
            code,
        };
        complete_owner_recovery(
            home.root.path(),
            &mut home.identity,
            &client,
            "recovery",
            response,
            kit,
            None,
        )
    }

    fn auth_bytes(home: &Home) -> Vec<u8> {
        std::fs::read(auth_state_path(home.root.path()).unwrap()).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn owner_recovery_binds_new_passkey_to_admin_kit_once() {
        let mut home = home();
        assert!(!guest_registration_enabled(home.root.path()).unwrap());
        let code = arm(&home);
        let response = begin(&mut home, &code).unwrap();
        let kit = home.kit.clone();

        let grant = complete(&mut home, &code, &response, &kit).unwrap();

        let recovered =
            load_principal_for_proof_binding(home.root.path(), &grant.proof_binding_id).unwrap();
        assert_eq!(recovered.principal_id, home.admin.principal_id);
        assert_eq!(
            recovered.localhost_root,
            "localhost://Users/8872484176d4e15e206171c8"
        );
        assert_eq!(recovered.role, RuntimePrincipalRole::Admin);
        assert!(
            load_principal_for_proof_binding(home.root.path(), &home.admin.proof_binding_id)
                .is_err()
        );
        assert_eq!(
            active_admin_passkey_principal_count(home.root.path()).unwrap(),
            1
        );
        assert!(is_auth_session_active(home.root.path(), &grant.session_id, now_ts()).unwrap());

        // The code is single-use: a second attempt changes nothing.
        let before = auth_bytes(&home);
        assert!(begin(&mut home, &code).is_err());
        assert!(complete(&mut home, &code, &response, &kit).is_err());
        assert_eq!(auth_bytes(&home), before);
    }

    #[cfg(unix)]
    #[test]
    fn owner_recovery_kit_clears_wallet_methods_and_sessions_preserving_account_root() {
        let mut home = home();
        let actor = load_auth_state(home.root.path())
            .unwrap()
            .sessions
            .into_iter()
            .find(|s| s.grant.proof_binding_id == home.admin.proof_binding_id)
            .unwrap()
            .grant;
        let wallet = wallet_signin::tests::enabled_session_for_actor(home.root.path(), &actor);
        assert!(load_active_session_grant(home.root.path(), &wallet.session_id, now_ts()).is_ok());
        let code = arm(&home);
        let response = begin(&mut home, &code).unwrap();
        let kit = home.kit.clone();
        let recovered = complete(&mut home, &code, &response, &kit).unwrap();
        assert_eq!(recovered.principal_id, wallet.principal_id);
        assert_eq!(
            load_principal_for_proof_binding(home.root.path(), &recovered.proof_binding_id)
                .unwrap()
                .localhost_root,
            home.admin.localhost_root
        );
        assert!(wallet_signin::principal(home.root.path(), &wallet.proof_binding_id).is_err());
        assert!(load_active_session_grant(home.root.path(), &wallet.session_id, now_ts()).is_err());
        assert!(
            wallet_signin::list(home.root.path(), &recovered).unwrap()["methods"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            load_active_session_grant(home.root.path(), &recovered.session_id, now_ts()).is_ok()
        );
    }

    #[test]
    fn owner_recovery_refusals_leave_auth_state_byte_identical() {
        for case in [
            "expired",
            "wrong-code",
            "guest-kit",
            "other-home-kit",
            "agent-admin",
        ] {
            let mut home = home();
            let code = arm(&home);
            let response = begin(&mut home, &code).unwrap();
            let mut kit = home.kit.clone();
            let mut presented = code.clone();
            let _other_home;
            match case {
                "expired" => mutate_auth_state(home.root.path(), |state| {
                    state.owner_recovery.as_mut().unwrap().expires_at = now_ts() - 1;
                    Ok(())
                })
                .unwrap(),
                "wrong-code" => presented = random_secret_hex(),
                "guest-kit" => {
                    let mut guest = home.admin.clone();
                    guest.principal_id = "person:local:guest".into();
                    guest.localhost_root = principal_localhost_root(&guest.principal_id);
                    guest.proof_binding_id = "proof:passkey:guest".into();
                    guest.role = RuntimePrincipalRole::Guest;
                    mutate_auth_state(home.root.path(), |state| {
                        state.principals.push(guest.clone());
                        Ok(())
                    })
                    .unwrap();
                    kit = stored_kit(home.root.path(), &guest.principal_id);
                }
                "other-home-kit" => {
                    let other = tempfile::tempdir().unwrap();
                    kit = stored_kit(other.path(), "person:local:elsewhere");
                    _other_home = other;
                }
                "agent-admin" => plant_principal_kind(
                    home.root.path(),
                    &kit.principal_id,
                    PrincipalKind::Agent,
                    Some(&principal_kind_localhost_root(
                        &kit.principal_id,
                        PrincipalKind::Agent,
                    )),
                ),
                _ => unreachable!(),
            }
            let before = auth_bytes(&home);
            let credentials = home.identity.credentials().len();

            let result = complete(&mut home, &presented, &response, &kit);
            if case == "agent-admin" {
                assert!(
                    result.is_err(),
                    "an Agent admin must not move through a Human Kit"
                );
            }
            let error = result.unwrap_err();

            if case == "agent-admin" {
                assert!(
                    error
                        .to_string()
                        .contains("quarantined agent record: agent kind binding mismatch"),
                    "{error}"
                );
            }

            setup_lifecycle::assert_saved_recovery_for_test(home.root.path(), &before, case);
            home.identity.reload_credentials().unwrap();
            assert_eq!(home.identity.credentials().len(), credentials, "{case}");
            if case == "agent-admin" {
                let stored = stored_principal_record(home.root.path(), &home.admin.principal_id)
                    .unwrap()
                    .unwrap();
                assert_eq!(stored.role, RuntimePrincipalRole::Admin, "{case}");
                let refused = load_principal_for_proof_binding(
                    home.root.path(),
                    &home.admin.proof_binding_id,
                )
                .unwrap_err();
                assert!(
                    refused.to_string().contains("quarantined agent record"),
                    "{refused}"
                );
            } else {
                assert_eq!(
                    load_principal_for_proof_binding(
                        home.root.path(),
                        &home.admin.proof_binding_id
                    )
                    .unwrap()
                    .role,
                    RuntimePrincipalRole::Admin,
                    "{case}"
                );
            }
        }
    }

    fn check(home: &Home, code: &str) -> anyhow::Result<()> {
        check_owner_recovery_code(
            home.root.path(),
            &OwnerRecoveryClient {
                origin: ORIGIN,
                rp_id: "localhost",
                code,
            },
        )
    }

    #[cfg(unix)]
    #[test]
    fn owner_recovery_code_is_burned_after_five_wrong_codes() {
        let mut home = home();
        let code = arm(&home);
        for _ in 0..4 {
            assert!(check(&home, &random_secret_hex()).is_err());
        }
        check(&home, &code).unwrap();
        assert!(check(&home, &random_secret_hex()).is_err());

        assert!(
            check(&home, &code).is_err(),
            "fifth wrong code burns the code"
        );
        assert!(begin(&mut home, &code).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn owner_recovery_preserves_unarmed_and_scrubs_expired() {
        let home = home();
        let before = auth_bytes(&home);
        assert!(check(&home, &random_secret_hex()).is_err());
        assert_eq!(auth_bytes(&home), before, "unarmed");

        let code = arm(&home);
        setup_lifecycle::assert_expired_recovery_scrubbed_for_test(home.root.path(), &code);
    }

    #[test]
    fn concurrent_expired_recovery_requests_are_both_denied() {
        setup_lifecycle::assert_concurrent_expiry_for_test(home().root.path());
    }

    #[cfg(unix)]
    #[test]
    fn owner_recovery_retry_reconciles_credential_saved_before_a_crash() {
        let mut home = home();
        let code = arm(&home);
        let response = begin(&mut home, &code).unwrap();
        let kit = home.kit.clone();
        let before = auth_bytes(&home);
        let credentials = home.identity.credentials().len();
        // The credential file is written, then the auth write never happens.
        fail_owner_enrollment_once_for_test(
            home.root.path(),
            OwnerEnrollmentTestFault::AfterCredential,
        );
        assert!(complete(&mut home, &code, &response, &kit).is_err());
        assert_eq!(auth_bytes(&home), before);
        home.identity.reload_credentials().unwrap();
        assert_eq!(home.identity.credentials().len(), credentials + 1);

        let grant = complete(&mut home, &code, &response, &kit).unwrap();

        let recovered =
            load_principal_for_proof_binding(home.root.path(), &grant.proof_binding_id).unwrap();
        assert_eq!(recovered.principal_id, home.admin.principal_id);
        assert_eq!(recovered.role, RuntimePrincipalRole::Admin);
        home.identity.reload_credentials().unwrap();
        assert_eq!(home.identity.credentials().len(), credentials + 1);
    }
    #[cfg(unix)]
    #[test]
    fn owner_recovery_needs_an_owned_home() {
        let root = tempfile::tempdir().unwrap();
        let error = arm_owner_recovery(root.path(), ORIGIN, "localhost", 300)
            .unwrap_err()
            .to_string();
        assert!(error.contains("arm-owner"), "{error}");
    }

    fn agent_selected_by_owner_recovery(admin: &PrincipalRecord) -> PrincipalRecord {
        let mut record = test_agent_record(TEST_AGENT_ID);
        record.owner = Some(admin.principal_id.clone());
        record
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_owner_recovery_leaves_the_agent_record_unchanged() {
        let mut home = home();
        let agent = agent_selected_by_owner_recovery(&home.admin);
        let agent_bytes = serde_json::to_vec(&agent).unwrap();
        insert_principal_into_auth_file(home.root.path(), &agent);
        let code = arm(&home);
        let response = begin(&mut home, &code).unwrap();
        let kit = home.kit.clone();
        complete(&mut home, &code, &response, &kit)
            .expect("owner recovery leaves the agent record in place");
        let stored = load_auth_state(home.root.path())
            .unwrap()
            .principals
            .into_iter()
            .find(|record| record.principal_id == TEST_AGENT_ID)
            .unwrap();
        assert_eq!(
            serde_json::to_vec(&stored).unwrap(),
            agent_bytes,
            "owner recovery leaves the agent record in place"
        );
    }

    #[cfg(unix)]
    #[test]
    fn quarantined_agent_record_lets_the_owner_recover() {
        for case in 0..MALFORMED_AGENT_CASES {
            let mut home = home();
            let mut agent = test_agent_record(TEST_AGENT_ID);
            agent.owner = Some(home.admin.principal_id.clone());
            let reason = edit_malformed_agent(&mut agent, case);
            let planted = serde_json::to_vec(&agent).unwrap();
            insert_principal_into_auth_file(home.root.path(), &agent);
            let loaded = load_auth_state(home.root.path()).expect(reason);
            assert_eq!(
                quarantine_reason(&loaded, &agent.principal_id),
                Some(reason),
                "{reason}"
            );
            let code = arm(&home);
            let response = begin(&mut home, &code).expect(reason);
            let kit = home.kit.clone();
            complete(&mut home, &code, &response, &kit).expect(reason);
            let stored = load_auth_state(home.root.path())
                .unwrap()
                .principals
                .into_iter()
                .find(|record| record.principal_id == agent.principal_id)
                .expect(reason);
            assert_eq!(serde_json::to_vec(&stored).unwrap(), planted, "{reason}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_control_owner_recovery_of_a_person_succeeds() {
        let mut home = home();
        insert_test_agent(home.root.path());
        let code = arm(&home);
        let response = begin(&mut home, &code).unwrap();
        let kit = home.kit.clone();
        complete(&mut home, &code, &response, &kit).expect("owner recovery of a person succeeds");
        let state = load_auth_state(home.root.path()).unwrap();
        assert!(
            state
                .principals
                .iter()
                .any(|principal| principal.principal_id == TEST_AGENT_ID),
            "owner recovery of a person succeeds"
        );
    }
}

#[cfg(unix)]
#[cfg(test)]
mod owner_enrollment_tests {
    use super::*;

    fn local(claimant: &str) -> OwnerAdmission<'_> {
        OwnerAdmission {
            origin: "http://localhost:61180",
            rp_id: "localhost",
            claimant,
            loopback: true,
        }
    }

    fn complete_intent(
        root: &Path,
        identity: &mut elastos_identity::IdentityManager,
        secret: &str,
        response: Option<&elastos_identity::RegistrationResponse>,
        intent: Option<&PasskeyEnrollmentIntent>,
    ) -> anyhow::Result<Option<AuthSessionGrantV1>> {
        complete_owner_enrollment_with_intent(
            root,
            identity,
            &local(secret),
            "intent",
            response,
            OwnerEnrollmentCompletion {
                intent,
                names: OwnerEnrollmentNames {
                    display_name: None,
                    profile_display_name: None,
                },
            },
            now_ts(),
        )
    }

    #[cfg(unix)]
    #[test]
    fn owner_enrollment_intent_validates_name_and_strict_shape() {
        assert!(
            validate_owner_enrollment_intent(Some(&PasskeyEnrollmentIntent::Create {
                public_name: "Person".into(),
            }))
            .is_ok()
        );
        for value in [
            serde_json::json!({"purpose": "recover", "public_name": "Alice"}),
            serde_json::json!({"purpose": "create"}),
            serde_json::json!({"purpose": "other"}),
        ] {
            assert!(
                serde_json::from_value::<PasskeyEnrollmentIntent>(value.clone()).is_err(),
                "accepted invalid owner enrollment intent: {value}"
            );
        }
        for name in [
            "".into(),
            " ".into(),
            "Alice\nSmith".into(),
            "a/b".into(),
            "x".repeat(65),
            " Alice ".into(),
        ] {
            let root = tempfile::tempdir().unwrap();
            let secret = random_secret_hex();
            let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
            assert!(begin_owner_enrollment_with_intent(
                root.path(),
                &mut identity,
                &local(&secret),
                "intent",
                Some(&PasskeyEnrollmentIntent::Create { public_name: name }),
                now_ts(),
            )
            .is_err());
            assert!(identity.credentials().is_empty());
            assert!(load_auth_state(root.path())
                .unwrap()
                .owner_enrollment
                .is_none());
        }
    }

    #[cfg(unix)]
    #[test]
    fn owner_enrollment_intent_is_bound_before_attestation() {
        for intent in [
            PasskeyEnrollmentIntent::Create {
                public_name: "Alice".into(),
            },
            PasskeyEnrollmentIntent::Recover {},
        ] {
            let root = tempfile::tempdir().unwrap();
            let secret = random_secret_hex();
            let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
            let (_, options) = begin_owner_enrollment_with_intent(
                root.path(),
                &mut identity,
                &local(&secret),
                "intent",
                Some(&intent),
                now_ts(),
            )
            .unwrap()
            .unwrap();
            let challenge = options.unwrap().public_key.challenge;
            let response =
                owner_attestation_for_test(&challenge, "localhost", local(&secret).origin);
            drop(identity);
            let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
            let auth_before = std::fs::read(auth_state_path(root.path()).unwrap()).unwrap();
            for replacement in [
                None,
                Some(PasskeyEnrollmentIntent::Create {
                    public_name: "Other".into(),
                }),
                Some(match intent {
                    PasskeyEnrollmentIntent::Create { .. } => PasskeyEnrollmentIntent::Recover {},
                    PasskeyEnrollmentIntent::Recover {} => PasskeyEnrollmentIntent::Create {
                        public_name: "Alice".into(),
                    },
                }),
            ] {
                assert!(begin_owner_enrollment_with_intent(
                    root.path(),
                    &mut identity,
                    &local(&secret),
                    "new-page",
                    replacement.as_ref(),
                    now_ts(),
                )
                .is_err());
                assert!(complete_intent(
                    root.path(),
                    &mut identity,
                    &secret,
                    Some(&response),
                    replacement.as_ref()
                )
                .is_err());
                assert_eq!(
                    std::fs::read(auth_state_path(root.path()).unwrap()).unwrap(),
                    auth_before
                );
                assert!(identity.credentials().is_empty());
            }
            let (ceremony, options) = begin_owner_enrollment_with_intent(
                root.path(),
                &mut identity,
                &local(&secret),
                "new-page",
                Some(&intent),
                now_ts(),
            )
            .unwrap()
            .unwrap();
            assert_eq!(ceremony, "intent");
            assert_eq!(options.unwrap().public_key.challenge, challenge);
            assert_eq!(
                load_auth_state(root.path())
                    .unwrap()
                    .owner_enrollment
                    .unwrap()
                    .purpose,
                "first-owner"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn owner_enrollment_intent_survives_verified_and_consumed_retries() {
        for intent in [
            PasskeyEnrollmentIntent::Create {
                public_name: "Alice".into(),
            },
            PasskeyEnrollmentIntent::Recover {},
        ] {
            for fault in [
                OwnerEnrollmentTestFault::BeforeCredential,
                OwnerEnrollmentTestFault::AfterCredential,
                OwnerEnrollmentTestFault::BeforeTerminal,
                OwnerEnrollmentTestFault::AfterTerminal,
            ] {
                let root = tempfile::tempdir().unwrap();
                let secret = random_secret_hex();
                let mut identity =
                    elastos_identity::IdentityManager::new(root.path().into()).unwrap();
                let (_, options) = begin_owner_enrollment_with_intent(
                    root.path(),
                    &mut identity,
                    &local(&secret),
                    "intent",
                    Some(&intent),
                    now_ts(),
                )
                .unwrap()
                .unwrap();
                let response = owner_attestation_for_test(
                    &options.unwrap().public_key.challenge,
                    "localhost",
                    local(&secret).origin,
                );
                fail_owner_enrollment_once_for_test(root.path(), fault);
                assert!(complete_intent(
                    root.path(),
                    &mut identity,
                    &secret,
                    Some(&response),
                    Some(&intent)
                )
                .is_err());
                drop(identity);
                let mut identity =
                    elastos_identity::IdentityManager::new(root.path().into()).unwrap();
                let auth_before = std::fs::read(auth_state_path(root.path()).unwrap()).unwrap();
                let credentials_before = identity.credentials();
                for replacement in [
                    None,
                    Some(PasskeyEnrollmentIntent::Create {
                        public_name: "Other".into(),
                    }),
                    Some(match intent {
                        PasskeyEnrollmentIntent::Create { .. } => {
                            PasskeyEnrollmentIntent::Recover {}
                        }
                        PasskeyEnrollmentIntent::Recover {} => PasskeyEnrollmentIntent::Create {
                            public_name: "Alice".into(),
                        },
                    }),
                ] {
                    assert!(complete_intent(
                        root.path(),
                        &mut identity,
                        &secret,
                        None,
                        replacement.as_ref()
                    )
                    .is_err());
                }
                assert!(complete_intent(
                    root.path(),
                    &mut identity,
                    &random_secret_hex(),
                    None,
                    Some(&intent)
                )
                .is_err());
                assert!(complete_owner_enrollment_with_intent(
                    root.path(),
                    &mut identity,
                    &local(&secret),
                    "intent",
                    None,
                    OwnerEnrollmentCompletion {
                        intent: Some(&intent),
                        names: OwnerEnrollmentNames {
                            display_name: None,
                            profile_display_name: Some("Injected"),
                        }
                    },
                    now_ts(),
                )
                .is_err());
                assert_eq!(
                    std::fs::read(auth_state_path(root.path()).unwrap()).unwrap(),
                    auth_before
                );
                assert_eq!(
                    serde_json::to_value(identity.credentials()).unwrap(),
                    serde_json::to_value(credentials_before).unwrap()
                );
                let settled =
                    complete_intent(root.path(), &mut identity, &secret, None, Some(&intent));
                if fault == OwnerEnrollmentTestFault::AfterTerminal {
                    assert!(settled.is_err());
                } else {
                    assert!(settled.unwrap().is_some());
                }
                assert!(complete_intent(
                    root.path(),
                    &mut identity,
                    &secret,
                    Some(&response),
                    Some(&intent),
                )
                .is_err());
                let auth = load_auth_state(root.path()).unwrap();
                assert_eq!(
                    (
                        auth.principals.len(),
                        auth.sessions.len(),
                        identity.credentials().len()
                    ),
                    (1, 1, 1)
                );
                let expected_name = match &intent {
                    PasskeyEnrollmentIntent::Create { public_name } => Some(public_name.clone()),
                    PasskeyEnrollmentIntent::Recover {} => None,
                };
                assert_eq!(
                    auth.principals[0].initial_profile_display_name,
                    expected_name
                );
                assert_eq!(auth.principals[0].role, RuntimePrincipalRole::Admin);
                assert!(auth.owner_enrollment.is_none());
                assert!(auth.owner_setup_completed_at.is_some());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn owner_enrollment_native_label_is_not_public_profile_consent() {
        let root = tempfile::tempdir().unwrap();
        let secret = random_secret_hex();
        let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
        let (_, options) = begin_owner_enrollment(
            root.path(),
            &mut identity,
            &local(&secret),
            "native",
            now_ts(),
        )
        .unwrap()
        .unwrap();
        let response = owner_attestation_for_test(
            &options.unwrap().public_key.challenge,
            "localhost",
            local(&secret).origin,
        );
        complete_owner_enrollment(
            root.path(),
            &mut identity,
            &local(&secret),
            "native",
            Some(&response),
            Some("Private label"),
            now_ts(),
        )
        .unwrap()
        .unwrap();
        let auth = load_auth_state(root.path()).unwrap();
        assert_eq!(
            auth.principals[0].localhost_root,
            "localhost://Users/8872484176d4e15e206171c8"
        );
        assert_eq!(auth.principals[0].display_name, "Private label");
        assert!(auth.principals[0].initial_profile_display_name.is_none());
        assert!(auth.owner_enrollment.is_none());
        assert!(auth.owner_setup_completed_at.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn owner_enrollment_public_admission_is_exact_expiring_and_digest_only() {
        let root = tempfile::tempdir().unwrap();
        let secret =
            arm_owner_enrollment(root.path(), "https://home.example", "home.example", 300).unwrap();
        let auth_path = auth_state_path(root.path()).unwrap();
        let before = std::fs::read(&auth_path).unwrap();
        assert!(!String::from_utf8_lossy(&before).contains(secret.as_str()));
        let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
        let exact = OwnerAdmission {
            origin: "https://home.example",
            rp_id: "home.example",
            claimant: &secret,
            loopback: false,
        };
        for request in [
            OwnerAdmission {
                origin: "https://other.example",
                ..exact
            },
            OwnerAdmission {
                rp_id: "other.example",
                ..exact
            },
            OwnerAdmission {
                claimant: "",
                ..exact
            },
            OwnerAdmission {
                claimant: "malformed",
                ..exact
            },
        ] {
            assert!(begin_owner_enrollment(
                root.path(),
                &mut identity,
                &request,
                "denied",
                now_ts()
            )
            .is_err());
            assert_eq!(std::fs::read(&auth_path).unwrap(), before);
        }
        let (_, options) =
            begin_owner_enrollment(root.path(), &mut identity, &exact, "public", now_ts())
                .unwrap()
                .unwrap();
        let response = owner_attestation_for_test(
            &options.unwrap().public_key.challenge,
            exact.rp_id,
            exact.origin,
        );
        mutate_auth_state(root.path(), |state| {
            state.owner_enrollment.as_mut().unwrap().expires_at = now_ts() - 1;
            Ok(())
        })
        .unwrap();
        let expired = std::fs::read(&auth_path).unwrap();
        assert!(complete_owner_enrollment(
            root.path(),
            &mut identity,
            &exact,
            "public",
            Some(&response),
            None,
            now_ts()
        )
        .is_err());
        assert!(
            begin_owner_enrollment(root.path(), &mut identity, &exact, "new", now_ts()).is_err()
        );
        assert_eq!(std::fs::read(&auth_path).unwrap(), expired);
        assert!(!identity.has_credential_history());
        assert!(load_auth_state(root.path()).unwrap().sessions.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn owner_enrollment_concurrent_claims_and_completions_have_one_owner() {
        let root = tempfile::tempdir().unwrap();
        let barrier = std::sync::Barrier::new(2);
        let attempts = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..2)
                .map(|index| {
                    let root = root.path();
                    let barrier = &barrier;
                    scope.spawn(move || {
                        let secret = random_secret_hex();
                        let ceremony = format!("claim-{index}");
                        let mut identity =
                            elastos_identity::IdentityManager::new(root.into()).unwrap();
                        barrier.wait();
                        let result = begin_owner_enrollment(
                            root,
                            &mut identity,
                            &local(&secret),
                            &ceremony,
                            now_ts(),
                        );
                        (secret, result)
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(
            attempts.iter().filter(|(_, result)| result.is_ok()).count(),
            1
        );
        let (secret, result) = attempts
            .into_iter()
            .find(|(_, result)| result.is_ok())
            .unwrap();
        let (ceremony, options) = result.unwrap().unwrap();
        let response = serde_json::to_vec(&owner_attestation_for_test(
            &options.unwrap().public_key.challenge,
            "localhost",
            local(&secret).origin,
        ))
        .unwrap();
        let grants = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..2)
                .map(|_| {
                    let (root, barrier, secret, ceremony, response) =
                        (root.path(), &barrier, &secret, &ceremony, &response);
                    scope.spawn(move || {
                        let mut identity =
                            elastos_identity::IdentityManager::new(root.into()).unwrap();
                        let response = serde_json::from_slice(response).unwrap();
                        barrier.wait();
                        complete_owner_enrollment(
                            root,
                            &mut identity,
                            &local(secret),
                            ceremony,
                            Some(&response),
                            None,
                            now_ts(),
                        )
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().unwrap())
                .collect::<Vec<_>>()
        });
        setup_lifecycle::assert_one_owner_grant_for_test(&grants);
        assert_eq!(grants.iter().filter(|result| result.is_err()).count(), 1);
        let auth = load_auth_state(root.path()).unwrap();
        assert!(auth.owner_enrollment.is_none());
        assert_eq!(
            (auth.principals.len(), auth.sessions.len(), auth.audit.len()),
            (1, 1, 2)
        );
        assert_eq!(
            elastos_identity::IdentityManager::new(root.path().into())
                .unwrap()
                .credentials()
                .len(),
            1
        );
        setup_lifecycle::assert_setup_key_absent_for_test(root.path(), &secret);
    }

    #[cfg(unix)]
    #[test]
    fn owner_enrollment_recovery_preserves_counter_and_rejects_revoked_credential() {
        for revoke in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let secret = random_secret_hex();
            let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
            let (_, options) = begin_owner_enrollment(
                root.path(),
                &mut identity,
                &local(&secret),
                "counter",
                now_ts(),
            )
            .unwrap()
            .unwrap();
            let response = owner_attestation_for_test(
                &options.unwrap().public_key.challenge,
                "localhost",
                local(&secret).origin,
            );
            fail_owner_enrollment_once_for_test(
                root.path(),
                OwnerEnrollmentTestFault::AfterCredential,
            );
            assert!(complete_owner_enrollment(
                root.path(),
                &mut identity,
                &local(&secret),
                "counter",
                Some(&response),
                None,
                now_ts()
            )
            .is_err());
            let mut store = elastos_identity::IdentityStore::new(root.path()).unwrap();
            store.load().unwrap();
            let id = store.get_credentials()[0].credential_id.clone();
            if revoke {
                assert!(store.remove_credential(&id));
            } else {
                store.update_sign_count(&id, 9);
            }
            store.save().unwrap();
            let credential_bytes =
                std::fs::read(root.path().join("identity/credentials.json")).unwrap();
            let auth_bytes = std::fs::read(auth_state_path(root.path()).unwrap()).unwrap();
            let result = complete_owner_enrollment(
                root.path(),
                &mut identity,
                &local(&secret),
                "counter",
                None,
                None,
                now_ts(),
            );
            if revoke {
                assert!(result.is_err());
                assert_eq!(
                    std::fs::read(auth_state_path(root.path()).unwrap()).unwrap(),
                    auth_bytes
                );
                assert!(load_auth_state(root.path()).unwrap().principals.is_empty());
            } else {
                assert!(result.unwrap().is_some());
                assert_eq!(identity.credentials()[0].sign_count, 9);
                assert_eq!(
                    load_auth_state(root.path()).unwrap().principals[0]
                        .proof_binding
                        .passkey
                        .as_ref()
                        .unwrap()
                        .sign_count,
                    9
                );
            }
            assert_eq!(
                std::fs::read(root.path().join("identity/credentials.json")).unwrap(),
                credential_bytes
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn owner_enrollment_expired_local_attempt_can_restart_but_history_cannot() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(rooted_localhost_fs_path(root.path(), "Users").unwrap()).unwrap();
        let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
        let secret = random_secret_hex();
        let first = begin_owner_enrollment(
            root.path(),
            &mut identity,
            &local(&secret),
            "first",
            now_ts(),
        )
        .unwrap()
        .unwrap();
        assert!(first.1.is_some());
        mutate_auth_state(root.path(), |state| {
            state.owner_enrollment.as_mut().unwrap().expires_at = now_ts() - 1;
            Ok(())
        })
        .unwrap();
        let next_secret = random_secret_hex();
        let next = begin_owner_enrollment(
            root.path(),
            &mut identity,
            &local(&next_secret),
            "next",
            now_ts(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(next.0, "next");
        assert!(begin_owner_enrollment(
            root.path(),
            &mut identity,
            &local(&secret),
            "old",
            now_ts()
        )
        .is_err());
        let response = owner_attestation_for_test(
            &next.1.unwrap().public_key.challenge,
            "localhost",
            local(&next_secret).origin,
        );
        complete_owner_enrollment(
            root.path(),
            &mut identity,
            &local(&next_secret),
            "next",
            Some(&response),
            None,
            now_ts(),
        )
        .unwrap();
        // Revoking/count changes never make an owned Runtime fresh again.
        mutate_auth_state(root.path(), |state| {
            for principal in &mut state.principals {
                principal.proof_binding.passkey.as_mut().unwrap().revoked_at = Some(now_ts());
            }
            Ok(())
        })
        .unwrap();
        let bytes = std::fs::read(auth_state_path(root.path()).unwrap()).unwrap();
        assert!(
            arm_owner_enrollment(root.path(), "https://home.example", "home.example", 300).is_err()
        );
        assert_eq!(
            std::fs::read(auth_state_path(root.path()).unwrap()).unwrap(),
            bytes
        );
    }

    #[cfg(unix)]
    #[test]
    fn owner_enrollment_nested_save_and_outer_save_cache_match_disk() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        let secret = random_secret_hex();
        let mut identity = elastos_identity::IdentityManager::new(data.into()).unwrap();
        let (_, options) = begin_owner_enrollment(
            data,
            &mut identity,
            &local(&secret),
            "nested-save",
            now_ts(),
        )
        .unwrap()
        .unwrap();
        let response = owner_attestation_for_test(
            &options.unwrap().public_key.challenge,
            "localhost",
            local(&secret).origin,
        );
        complete_owner_enrollment(
            data,
            &mut identity,
            &local(&secret),
            "nested-save",
            Some(&response),
            Some("Owner"),
            now_ts(),
        )
        .unwrap();
        assert!(verified_auth_state_cache_contains(data));
        let before = audit_signature_count(data);
        let cached = load_auth_state(data).unwrap();
        assert_eq!(audit_signature_count(data), before);
        invalidate_verified_auth_state_cache(data);
        let fresh = load_auth_state(data).unwrap();
        assert_eq!(
            serde_json::to_value(cached).unwrap(),
            serde_json::to_value(fresh).unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn owner_enrollment_restart_recovers_exact_candidate_and_one_terminal_grant() {
        for fault in [
            OwnerEnrollmentTestFault::BeforeCredential,
            OwnerEnrollmentTestFault::AfterCredential,
            OwnerEnrollmentTestFault::BeforeTerminal,
            OwnerEnrollmentTestFault::AfterTerminal,
        ] {
            let root = tempfile::tempdir().unwrap();
            let secret = random_secret_hex();
            let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
            let (_, options) = begin_owner_enrollment(
                root.path(),
                &mut identity,
                &local(&secret),
                "one-operation",
                now_ts(),
            )
            .unwrap()
            .unwrap();
            let response = owner_attestation_for_test(
                &options.unwrap().public_key.challenge,
                "localhost",
                local(&secret).origin,
            );
            fail_owner_enrollment_once_for_test(root.path(), fault);
            assert!(complete_owner_enrollment(
                root.path(),
                &mut identity,
                &local(&secret),
                "one-operation",
                Some(&response),
                Some("Owner"),
                now_ts()
            )
            .is_err());
            drop(identity);
            let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
            let wrong = random_secret_hex();
            assert!(complete_owner_enrollment(
                root.path(),
                &mut identity,
                &local(&wrong),
                "one-operation",
                None,
                None,
                now_ts()
            )
            .is_err());
            if fault != OwnerEnrollmentTestFault::AfterTerminal {
                mutate_auth_state(root.path(), |state| {
                    state.owner_enrollment.as_mut().unwrap().expires_at = now_ts() - 1;
                    Ok(())
                })
                .unwrap();
                let resume = begin_owner_enrollment(
                    root.path(),
                    &mut identity,
                    &local(&secret),
                    "new-page",
                    now_ts(),
                )
                .unwrap()
                .unwrap();
                assert_eq!(resume.0, "one-operation");
                assert!(resume.1.is_none());
            }
            let settled = complete_owner_enrollment(
                root.path(),
                &mut identity,
                &local(&secret),
                "one-operation",
                None,
                None,
                now_ts(),
            );
            if fault == OwnerEnrollmentTestFault::AfterTerminal {
                assert!(settled.is_err());
            } else {
                assert!(settled.unwrap().is_some());
            }
            assert!(complete_owner_enrollment(
                root.path(),
                &mut identity,
                &local(&secret),
                "one-operation",
                None,
                None,
                now_ts(),
            )
            .is_err());
            let auth = load_auth_state(root.path()).unwrap();
            assert_eq!(
                (
                    identity.credentials().len(),
                    auth.principals.len(),
                    auth.sessions.len(),
                    auth.audit.len()
                ),
                (1, 1, 1, 2)
            );
            assert_eq!(auth.principals[0].role, RuntimePrincipalRole::Admin);
            assert_eq!(auth.principals[0].display_name, "Owner");
            assert!(auth.owner_enrollment.is_none());
            assert!(auth.owner_setup_completed_at.is_some());
            mutate_auth_state(root.path(), |state| {
                state.sessions[0].grant.expires_at = now_ts() - 1;
                Ok(())
            })
            .unwrap();
            assert!(complete_owner_enrollment(
                root.path(),
                &mut identity,
                &local(&secret),
                "one-operation",
                None,
                None,
                now_ts()
            )
            .is_err());
            assert_eq!(load_auth_state(root.path()).unwrap().sessions.len(), 1);
        }
    }
}

pub(crate) fn owner_enrollment_already_consumed(data_dir: &Path) -> bool {
    load_auth_state(data_dir).is_ok_and(|state| {
        state
            .owner_enrollment
            .is_some_and(|record| matches!(record.phase, OwnerEnrollmentPhase::Consumed { .. }))
    })
}

pub fn auth_state_path(data_dir: &Path) -> anyhow::Result<PathBuf> {
    #[cfg(any(debug_assertions, test))]
    reads::note_lookup(true);
    rooted_localhost_fs_path(data_dir, AUTH_STATE_ROOT)
        .ok_or_else(|| anyhow!("invalid auth state root"))
        .map(|root| root.join(AUTH_STATE_FILE))
}

pub(crate) enum PasskeySessionPurpose {
    SignIn,
    GuestRegistration,
}

pub(crate) struct PasskeySessionRequest<'a> {
    pub credential: &'a elastos_identity::StoredCredential,
    pub origin: &'a str,
    pub user_verified: bool,
    pub display_name: Option<&'a str>,
    pub profile_display_name: Option<&'a str>,
    pub reason: &'a str,
    pub purpose: PasskeySessionPurpose,
}

/// Enrollment alone creates Admin. Guest registration and sign-in use their
/// existing policies under the same auth mutation lock as enrollment.
pub(crate) fn grant_passkey_session(
    data_dir: &Path,
    request: PasskeySessionRequest<'_>,
) -> anyhow::Result<AuthSessionGrantV1> {
    mutate_auth_state(data_dir, |state| {
        grant_passkey_session_in_state(data_dir, state, request, now_ts())
    })
}

fn grant_passkey_session_in_state(
    data_dir: &Path,
    state: &mut AuthState,
    request: PasskeySessionRequest<'_>,
    now: u64,
) -> anyhow::Result<AuthSessionGrantV1> {
    let credential = request.credential;
    let mut binding =
        ProofBinding::passkey_webauthn(elastos_runtime::auth::PasskeyWebAuthnBinding {
            credential_id: credential.credential_id.clone(),
            public_key: credential.public_key.clone(),
            sign_count: credential.sign_count,
            user_verified: request.user_verified,
            origin: request.origin.into(),
            rp_id: credential.rp_id.clone(),
            created_at: now,
            last_used_at: now,
            revoked_at: None,
        });
    if !request.user_verified {
        return enrollment_denied();
    }
    let display_name = clean_principal_display_name(request.display_name)?;
    let profile_display_name = clean_principal_display_name(request.profile_display_name)?;
    {
        if let Some(principal_id) = state
            .principals
            .iter()
            .find(|principal| principal.proof_binding_id == binding.id())
            .map(|principal| principal.principal_id.clone())
        {
            refuse_named_quarantine(state, &principal_id)?;
        }
        let existing = state
            .principals
            .iter_mut()
            .find(|principal| principal.proof_binding_id == binding.id());
        let principal = match request.purpose {
            PasskeySessionPurpose::SignIn => {
                let principal = existing.ok_or(OwnerEnrollmentDenied)?;
                ensure_proof_binding_not_revoked(principal)?;
                if profile_display_name.is_some()
                    && profile_display_name != principal.initial_profile_display_name
                {
                    return enrollment_denied();
                }
                let passkey = principal
                    .proof_binding
                    .passkey
                    .as_ref()
                    .ok_or(OwnerEnrollmentDenied)?;
                if passkey.public_key != credential.public_key
                    || passkey.rp_id != credential.rp_id
                    || credential.sign_count < passkey.sign_count
                {
                    return enrollment_denied();
                }
                preserve_passkey_binding_metadata(&mut binding, &principal.proof_binding);
                principal.proof_binding = binding;
                principal.updated_at = now;
                principal.clone()
            }
            PasskeySessionPurpose::GuestRegistration => {
                if existing.is_some()
                    || !state.guest_registration_enabled
                    || !state.principals.iter().any(|principal| {
                        principal.role == RuntimePrincipalRole::Admin
                            && principal
                                .proof_binding
                                .passkey
                                .as_ref()
                                .is_some_and(|passkey| passkey.revoked_at.is_none())
                    })
                {
                    return enrollment_denied();
                }
                let principal_id =
                    passkey_credential_principal_id(&credential.rp_id, &credential.credential_id)?;
                let principal = PrincipalRecord {
                    localhost_root: principal_kind_localhost_root(
                        &principal_id,
                        PrincipalKind::Human,
                    ),
                    principal_id,
                    proof_binding_id: binding.id(),
                    proof_binding: binding,
                    display_name: display_name.unwrap_or_default(),
                    initial_profile_display_name: profile_display_name,
                    passkey_added_from: None,
                    role: RuntimePrincipalRole::Guest,
                    kind: PrincipalKind::Human,
                    created_at: now,
                    updated_at: now,
                    owner: None,
                    request_id: None,
                    agent_host_package: None,
                    retired_at: None,
                    version: 0,
                };
                state.principals.push(principal.clone());
                principal
            }
        };
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.into(),
            principal_did: None,
            grant_id: format!("grant:{}", random_secret_hex()),
            session_id: format!("auth:{}", random_secret_hex()),
            principal_id: principal.principal_id,
            proof_binding_id: principal.proof_binding_id,
            issued_at: now,
            expires_at: now.saturating_add(AUTH_SESSION_TTL_SECS),
            apps: vec!["home".into(), "system".into()],
        };
        let event = sign_audit_event(
            data_dir,
            RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.into(),
                event_id: format!("audit:{}", random_secret_hex()),
                event_type: "auth.session.granted".into(),
                principal_id: Some(grant.principal_id.clone()),
                proof_binding_id: Some(grant.proof_binding_id.clone()),
                session_id: Some(grant.session_id.clone()),
                challenge_id: None,
                capsule_id: None,
                result: "ok".into(),
                reason: request.reason.into(),
                occurred_at: now,
                signer_did: None,
                signature: None,
            },
        )?;
        state.sessions.push(StoredAuthSession {
            grant: grant.clone(),
            revoked_at: None,
        });
        push_audit_event(data_dir, state, event)?;
        Ok(grant)
    }
}

fn audit_chain_activation_path(data_dir: &Path) -> anyhow::Result<PathBuf> {
    rooted_localhost_fs_path(data_dir, AUTH_STATE_ROOT)
        .ok_or_else(|| anyhow!("invalid auth state root"))
        .map(|root| root.join(AUDIT_CHAIN_REQUIRED_FILE))
}

fn auth_state_lock_path(data_dir: &Path) -> anyhow::Result<PathBuf> {
    auth_state_path(data_dir).map(|path| path.with_file_name(format!("{AUTH_STATE_FILE}.lock")))
}

fn audit_chain_activation_lock_path(data_dir: &Path) -> anyhow::Result<PathBuf> {
    audit_chain_activation_path(data_dir)
        .map(|path| path.with_file_name(format!("{AUDIT_CHAIN_REQUIRED_FILE}.lock")))
}

fn open_auth_state_lock(data_dir: &Path) -> anyhow::Result<File> {
    let path = auth_state_lock_path(data_dir)?;
    if let Some(parent) = path.parent() {
        ensure_regular_auth_parent(data_dir, parent)?;
    }
    open_regular_lock_file(&path, "auth state")
}

fn open_audit_chain_activation_lock(data_dir: &Path) -> anyhow::Result<File> {
    let path = audit_chain_activation_lock_path(data_dir)?;
    if let Some(parent) = path.parent() {
        ensure_regular_auth_parent(data_dir, parent)?;
    }
    open_regular_lock_file(&path, "audit activation")
}

// The launching Runtime prepares this file before issuing a child launch token.
// Children only open it: a missing fence refuses their save.
#[cfg(unix)]
pub(crate) fn prepare_principal_root_lifecycle(data_dir: &Path) -> anyhow::Result<()> {
    open_principal_root_lifecycle_file(data_dir, true).map(|_| ())
}

/// No lifecycle file off Unix: both lifecycle locks refuse there, so no
/// child save can wait on it, and token issuance stays as it was before 2.0.2.
#[cfg(not(unix))]
pub(crate) fn prepare_principal_root_lifecycle(_data_dir: &Path) -> anyhow::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn open_principal_root_lifecycle_file(data_dir: &Path, create: bool) -> anyhow::Result<File> {
    let path = auth_state_path(data_dir)?.with_file_name(PRINCIPAL_ROOT_LIFECYCLE_LOCK_FILE);
    if create {
        ensure_regular_auth_parent(
            data_dir,
            path.parent()
                .ok_or_else(|| anyhow!("principal-root lifecycle lock parent is missing"))?,
        )?;
    } else {
        ensure_no_symlink_components(data_dir, &path)?;
    }
    let mut options = OpenOptions::new();
    options
        .create(create)
        .truncate(false)
        .read(true)
        .write(true);
    #[cfg(unix)]
    options
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    let file = options
        .open(&path)
        .context("open principal-root lifecycle lock")?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        anyhow::bail!("principal-root lifecycle lock must be a regular file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != unsafe { libc::geteuid() }
            || metadata.nlink() != 1
            || !crate::auth_state_files::is_exact_private_file_mode(metadata.permissions().mode())
        {
            anyhow::bail!("principal-root lifecycle lock must be owner-only with one link");
        }
    }
    Ok(file)
}

// Callers first hold the process-local object mutex. This separate file lock
// fences migration and cleanup across processes without re-entering auth's
// short state lock while protection or receipts are written.
#[cfg(unix)]
pub(crate) fn lock_principal_root_lifecycle(data_dir: &Path) -> anyhow::Result<FileLock> {
    lock_principal_root_lifecycle_file(data_dir, true, FileLock::try_exclusive)
}

#[cfg(unix)]
fn lock_principal_root_lifecycle_file<T>(
    data_dir: &Path,
    create: bool,
    acquire: fn(File) -> std::io::Result<T>,
) -> anyhow::Result<T> {
    let file = open_principal_root_lifecycle_file(data_dir, create)?;
    let metadata = file.metadata()?;
    let lock = acquire(file).context(
        "another process owns principal-root migration or cleanup; retry after it finishes",
    )?;
    {
        use std::os::unix::fs::MetadataExt;
        let path = auth_state_path(data_dir)?.with_file_name(PRINCIPAL_ROOT_LIFECYCLE_LOCK_FILE);
        let current = std::fs::symlink_metadata(&path)?;
        if !current.is_file() || current.dev() != metadata.dev() || current.ino() != metadata.ino()
        {
            anyhow::bail!("principal-root lifecycle lock changed while it was acquired");
        }
    }
    Ok(lock)
}

#[cfg(not(unix))]
pub(crate) fn lock_principal_root_lifecycle(_data_dir: &Path) -> anyhow::Result<FileLock> {
    Err(unsupported_on_this_platform())
}

fn lock_auth_state_file(file: File) -> anyhow::Result<FileLock> {
    FileLock::exclusive(file).context("failed to lock auth state")
}

fn unlock_auth_state_file(lock: FileLock) -> anyhow::Result<()> {
    lock.release().context("failed to unlock auth state")
}

// Only constructed from a verified load, before the mutation closure runs.
pub(crate) struct AuditBaseline {
    audit: Vec<RuntimeAuditEventV1>,
    links: Vec<AuditChainLinkV1>,
    anchor: Option<AuditChainAnchorV1>,
    chain_state: Option<AuditChainStateV1>,
    device_key_identity: Option<RegularFileIdentity>,
}

impl AuditBaseline {
    fn new(state: &AuthState, device_key_identity: Option<RegularFileIdentity>) -> Self {
        Self {
            audit: state.audit.clone(),
            links: state.audit_chain.clone(),
            anchor: state.audit_chain_anchor.clone(),
            chain_state: state.audit_chain_state.clone(),
            device_key_identity,
        }
    }

    fn trusted_prefix(&self, state: &AuthState) -> usize {
        let offset = state
            .audit_chain
            .first()
            .zip(self.links.first())
            .and_then(|(next, old)| next.sequence.checked_sub(old.sequence))
            .and_then(|offset| usize::try_from(offset).ok());
        let Some(offset) = offset.filter(|offset| *offset < self.links.len()) else {
            return 0;
        };
        state
            .audit
            .iter()
            .zip(&state.audit_chain)
            .zip(self.audit.iter().zip(&self.links).skip(offset))
            .take_while(|((event, link), (old_event, old_link))| {
                event == old_event && link == old_link
            })
            .count()
    }
}

fn mutate_auth_state<T>(
    data_dir: &Path,
    mutation: impl FnOnce(&mut AuthState) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    mutate_auth_state_impl(data_dir, mutation, None::<fn(&AuthState) -> bool>).0
}

fn mutate_auth_state_with_commit_probe<T>(
    data_dir: &Path,
    mutation: impl FnOnce(&mut AuthState) -> anyhow::Result<T>,
    commit_probe: impl Fn(&AuthState) -> bool,
) -> (anyhow::Result<T>, bool) {
    mutate_auth_state_impl(data_dir, mutation, Some(commit_probe))
}

fn mutate_auth_state_impl<T, P>(
    data_dir: &Path,
    mutation: impl FnOnce(&mut AuthState) -> anyhow::Result<T>,
    commit_probe: Option<P>,
) -> (anyhow::Result<T>, bool)
where
    P: Fn(&AuthState) -> bool,
{
    let mut durable_commit = false;
    let result = (|| -> anyhow::Result<T> {
        let _guard = crate::auth_state_files::auth_state_mutation_lock(data_dir)
            .lock()
            .map_err(|_| anyhow!("auth state mutation lock poisoned"))?;
        let lock = lock_auth_state_file(open_auth_state_lock(data_dir)?)?;
        let (mut state, device_key_identity) = load_auth_state_with_identity(data_dir)?;
        let baseline = AuditBaseline::new(&state, device_key_identity);
        let previous_principals = state
            .principals
            .iter()
            .map(|p| p.principal_id.clone())
            .collect::<std::collections::BTreeSet<_>>();
        ensure_audit_chain_state(data_dir, &mut state)?;
        let loaded_legacy = setup_lifecycle::legacy_setup_on_load(&state);
        let value = mutation(&mut state)?;
        setup_lifecycle::scrub_loaded_legacy_setup(data_dir, &mut state, loaded_legacy)?;
        if let Err(error) = save_auth_state(data_dir, &state, Some(&baseline)) {
            let Some(probe) = commit_probe.as_ref() else {
                return Err(error);
            };
            match load_auth_state_unverified(data_dir) {
                Ok(Some(published)) if probe(&published) => {
                    // The candidate reached its canonical path. Complete the
                    // durability and audit-checkpoint steps while both auth
                    // mutation locks still exclude another writer. Only then
                    // can the caller safely return its prepared credentials.
                    durable_commit = true;
                    let repaired = auth_state_path(data_dir)
                        .and_then(|path| sync_parent_directory(&path))
                        .and_then(|()| verify_auth_audit_chain_ready(data_dir))
                        .and_then(|()| audit_chain_activation_path(data_dir))
                        .and_then(|path| sync_parent_directory(&path))
                        .and_then(|()| {
                            let exact = load_auth_state_unverified(data_dir)?
                                .as_ref()
                                .is_some_and(probe);
                            anyhow::ensure!(exact, "repaired auth state changed unexpectedly");
                            Ok(())
                        });
                    if let Err(repair_error) = repaired {
                        return Err(anyhow!(
                            "{error}; committed auth state requires repair: {repair_error}"
                        ));
                    }
                }
                Ok(_) => return Err(error),
                Err(_) => {
                    // An unreadable file may already contain the published
                    // candidate. Keep its coupled material for repair, but do
                    // not issue credentials for an unknown state.
                    durable_commit = true;
                    return Err(error);
                }
            }
        }
        durable_commit = commit_probe.is_some();
        if wallet_signin::observe_auth_commit(
            data_dir,
            &state,
            baseline.links.last().map_or(0, |link| link.sequence),
        )
        .is_err()
        {
            tracing::warn!(
                "Wallet sign-in storage requires repair; passkey access remains available"
            );
        }
        for principal in previous_principals {
            if !state.principals.iter().any(|p| p.principal_id == principal)
                && crate::api::gateway::clear_walletconnect_principal_storage(data_dir, &principal)
                    .is_err()
            {
                tracing::warn!(
                    "WalletConnect session cleanup requires operator retry after principal removal"
                );
            }
        }
        if let Err(error) = unlock_auth_state_file(lock) {
            if durable_commit {
                tracing::warn!(
                    %error,
                    "auth state lock release reported an error after a durable recovery commit"
                );
            } else {
                return Err(error);
            }
        }
        Ok(value)
    })();
    (result, durable_commit)
}

fn recovery_archive_key_path(data_dir: &Path) -> anyhow::Result<PathBuf> {
    #[cfg(any(debug_assertions, test))]
    reads::note_lookup(false);
    Ok(rooted_localhost_fs_path(data_dir, AUTH_STATE_ROOT)
        .ok_or_else(|| anyhow!("invalid auth state root"))?
        .join(RECOVERY_ARCHIVE_KEY_FILE))
}

pub(crate) use archive_custody::load_or_create_recovery_archive_key;

fn audit_chain_checkpoint(state: &AuthState) -> anyhow::Result<Option<AuditChainCheckpointV1>> {
    let Some(chain_state) = state.audit_chain_state.as_ref() else {
        return Ok(None);
    };
    let (anchor_sequence, anchor_hash) = match state.audit_chain_anchor.as_ref() {
        Some(anchor) => (Some(anchor.sequence), Some(anchor.chain_hash.clone())),
        None => (None, None),
    };
    Ok(Some(AuditChainCheckpointV1 {
        head_sequence: chain_state.head_sequence,
        head_hash: chain_state.head_hash.clone(),
        anchor_sequence,
        anchor_hash,
    }))
}

fn audit_chain_activation_payload(
    activated_at: u64,
    checkpoint: &AuditChainCheckpointV1,
) -> anyhow::Result<Vec<u8>> {
    Ok(serde_json::to_vec(&serde_json::json!({
        "schema": AUDIT_CHAIN_ACTIVATION_SCHEMA,
        "activated_at": activated_at,
        "checkpoint": checkpoint,
    }))?)
}

fn load_audit_chain_activation_unlocked(
    data_dir: &Path,
) -> anyhow::Result<Option<AuditChainActivationV2>> {
    let path = audit_chain_activation_path(data_dir)?;
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).context("failed to inspect audit chain activation record"),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        anyhow::bail!("audit chain activation record must be a regular non-symlink file");
    }
    let activation: AuditChainActivationV2 = serde_json::from_slice(&std::fs::read(&path)?)
        .with_context(|| format!("failed to parse audit chain activation record {path:?}"))?;
    if activation.schema != AUDIT_CHAIN_ACTIVATION_SCHEMA {
        anyhow::bail!("unsupported audit chain activation schema");
    }
    let (_, expected_did) = elastos_identity::load_authority_did(data_dir)?;
    if activation.signer_did != expected_did {
        anyhow::bail!("audit chain activation signer is not the Runtime identity");
    }
    crate::crypto::verify_domain_separated_signature(
        &activation.signer_did,
        AUDIT_CHAIN_ACTIVATION_DOMAIN,
        &audit_chain_activation_payload(activation.activated_at, &activation.checkpoint)?,
        &activation.signature,
    )
    .context("audit chain activation signature is invalid")?;
    Ok(Some(activation))
}

fn with_audit_chain_activation_lock<T>(
    data_dir: &Path,
    operation: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let _guard = audit_chain_activation_mutex(data_dir)
        .lock()
        .map_err(|_| anyhow!("audit activation lock poisoned"))?;
    let lock = lock_auth_state_file(open_audit_chain_activation_lock(data_dir)?)?;
    let value = operation()?;
    unlock_auth_state_file(lock)?;
    Ok(value)
}

#[cfg(unix)]
#[cfg(test)]
fn load_audit_chain_activation(data_dir: &Path) -> anyhow::Result<Option<AuditChainActivationV2>> {
    with_audit_chain_activation_lock(data_dir, || load_audit_chain_activation_unlocked(data_dir))
}

fn persist_audit_chain_activation_unlocked(
    data_dir: &Path,
    activated_at: u64,
    checkpoint: &AuditChainCheckpointV1,
) -> anyhow::Result<RegularFileIdentity> {
    let path = audit_chain_activation_path(data_dir)?;
    if let Some(parent) = path.parent() {
        ensure_regular_auth_parent(data_dir, parent)?;
    }
    let (signing_key, signer_did) = elastos_identity::load_authority_did(data_dir)?;
    let (signature, _) = crate::crypto::domain_separated_sign(
        &signing_key,
        AUDIT_CHAIN_ACTIVATION_DOMAIN,
        &audit_chain_activation_payload(activated_at, checkpoint)?,
    );
    let activation = AuditChainActivationV2 {
        schema: AUDIT_CHAIN_ACTIVATION_SCHEMA.to_string(),
        activated_at,
        checkpoint: checkpoint.clone(),
        signer_did,
        signature,
    };
    write_secret_json_atomic(&path, &activation)?;
    let identity_before = observe_audit_chain_activation_file_identity(data_dir)?
        .ok_or_else(|| anyhow!("audit chain activation disappeared after persistence"))?;
    let persisted = load_audit_chain_activation_unlocked(data_dir)?
        .ok_or_else(|| anyhow!("audit chain activation disappeared after persistence"))?;
    let identity_after = observe_audit_chain_activation_file_identity(data_dir)?
        .ok_or_else(|| anyhow!("audit chain activation disappeared after persistence"))?;
    if identity_before != identity_after || persisted != activation {
        anyhow::bail!("audit chain activation changed concurrently during persistence");
    }
    invalidate_verified_auth_state_cache(data_dir);
    Ok(identity_after)
}

fn validate_checkpoint_progress(
    current: &AuditChainCheckpointV1,
    next: &AuditChainCheckpointV1,
) -> anyhow::Result<bool> {
    if next.head_sequence < current.head_sequence {
        anyhow::bail!(
            "audit chain rollback detected by the activation checkpoint. {PUT_BACK_BOTH}"
        );
    }
    if next.head_sequence == current.head_sequence {
        if next != current {
            anyhow::bail!(
                "audit chain truncation or substitution detected by the activation checkpoint. {PUT_BACK_BOTH}"
            );
        }
        return Ok(false);
    }
    match (current.anchor_sequence, next.anchor_sequence) {
        (Some(_), None) => anyhow::bail!("retained audit chain anchor rollback detected"),
        (Some(current_sequence), Some(next_sequence)) if next_sequence < current_sequence => {
            anyhow::bail!("retained audit chain anchor rollback detected")
        }
        (Some(current_sequence), Some(next_sequence))
            if next_sequence == current_sequence && current.anchor_hash != next.anchor_hash =>
        {
            anyhow::bail!("retained audit chain anchor substitution detected")
        }
        _ => {}
    }
    Ok(true)
}

pub fn load_auth_state(data_dir: &Path) -> anyhow::Result<AuthState> {
    let mut state = load_auth_state_with_identity(data_dir)?.0;
    if let Ok(sessions) = wallet_signin::sessions(data_dir, &state) {
        state.sessions.extend(sessions);
    }
    Ok(state)
}

fn load_auth_state_with_identity(
    data_dir: &Path,
) -> anyhow::Result<(AuthState, Option<RegularFileIdentity>)> {
    with_audit_chain_activation_lock(data_dir, || {
        for _ in 0..2 {
            match load_auth_state_locked_once(data_dir) {
                Ok(Some(state)) => return Ok(state),
                Ok(None) => {}
                Err(error) if error.is::<AuthStateReadRace>() => {
                    invalidate_verified_auth_state_cache(data_dir);
                }
                Err(error) => return Err(error),
            }
        }
        anyhow::bail!("auth state changed concurrently while it was being verified")
    })
}

fn load_auth_state_locked_once(
    data_dir: &Path,
) -> anyhow::Result<Option<(AuthState, Option<RegularFileIdentity>)>> {
    let disk = read_auth_state_bytes(data_dir)?;
    let initial_auth_state_identity = disk.as_ref().map(|(_, identity)| *identity);
    let mut expected_activation_identity = observe_audit_chain_activation_file_identity(data_dir)?;
    let initial_runtime_device_key_identity = observe_runtime_device_key_file_identity(data_dir)?;
    if let Some(cached) = take_verified_auth_state_cache_hit(
        data_dir,
        initial_auth_state_identity,
        expected_activation_identity,
        initial_runtime_device_key_identity,
    ) {
        #[cfg(test)]
        run_verified_auth_state_cache_hit_hook(data_dir)?;
        let final_auth_state_identity = observe_auth_state_file_metadata(data_dir)?;
        let final_activation_identity = observe_audit_chain_activation_file_identity(data_dir)?;
        let final_runtime_device_key_identity = observe_runtime_device_key_file_identity(data_dir)?;
        if final_auth_state_identity != initial_auth_state_identity.map(|identity| identity.file)
            || final_activation_identity != expected_activation_identity
            || final_runtime_device_key_identity != initial_runtime_device_key_identity
        {
            invalidate_verified_auth_state_cache(data_dir);
            return Ok(None);
        }
        let mut state = cached;
        prune_auth_state(&mut state, now_ts());
        crate::agents::merge_into(data_dir, &mut state);
        return Ok(Some((state, initial_runtime_device_key_identity)));
    }

    let stored_state = disk
        .map(|(bytes, _)| parse_auth_state(data_dir, &bytes))
        .transpose()?;
    let state_was_present = stored_state.is_some();
    let mut state = stored_state.unwrap_or_default();
    let activation = load_audit_chain_activation_unlocked(data_dir)?;
    let mut verified_in_match = false;
    match (state.audit_chain_state.as_ref(), activation.as_ref()) {
        (Some(chain_state), Some(activation)) => {
            verify_audit_chain(data_dir, &state)?;
            verified_in_match = true;
            if chain_state.activated_at != activation.activated_at {
                anyhow::bail!("audit chain state does not match its activation record");
            }
            let checkpoint = audit_chain_checkpoint(&state)?
                .expect("audit chain state must produce a checkpoint");
            if validate_checkpoint_progress(&activation.checkpoint, &checkpoint)? {
                expected_activation_identity = Some(persist_audit_chain_activation_unlocked(
                    data_dir,
                    chain_state.activated_at,
                    &checkpoint,
                )?);
            }
        }
        (Some(chain_state), None) => {
            verify_audit_chain(data_dir, &state)
                .context("cannot recover audit activation from invalid signed chain state")?;
            verified_in_match = true;
            let checkpoint = audit_chain_checkpoint(&state)?
                .expect("audit chain state must produce a checkpoint");
            expected_activation_identity = Some(persist_audit_chain_activation_unlocked(
                data_dir,
                chain_state.activated_at,
                &checkpoint,
            )?);
        }
        (None, Some(_)) => {
            anyhow::bail!("audit chain state is required after activation");
        }
        (None, None) if state_was_present && auth_state_requires_audit_chain(&state) => {
            anyhow::bail!(
                "unchained auth state is unsupported; preserve and back up the existing data root, then use a fresh data root; no automatic migration or offline migration script is provided"
            );
        }
        (None, None) => {}
    }
    if !verified_in_match {
        verify_audit_chain(data_dir, &state)?;
    }
    #[cfg(test)]
    run_verified_auth_state_cache_fill_hook(data_dir)?;

    let final_auth_state_identity = observe_auth_state_file_metadata(data_dir)?;
    let final_activation_identity = observe_audit_chain_activation_file_identity(data_dir)?;
    let final_runtime_device_key_identity = observe_runtime_device_key_file_identity(data_dir)?;
    if final_auth_state_identity != initial_auth_state_identity.map(|identity| identity.file)
        || final_activation_identity != expected_activation_identity
        || final_runtime_device_key_identity != initial_runtime_device_key_identity
    {
        invalidate_verified_auth_state_cache(data_dir);
        return Ok(None);
    }
    store_verified_auth_state_cache(
        data_dir,
        initial_auth_state_identity,
        expected_activation_identity,
        initial_runtime_device_key_identity,
        &state,
    );
    prune_auth_state(&mut state, now_ts());
    crate::agents::merge_into(data_dir, &mut state);
    Ok(Some((state, initial_runtime_device_key_identity)))
}

fn auth_state_requires_audit_chain(state: &AuthState) -> bool {
    !state.challenges.is_empty()
        || !state.principals.is_empty()
        || !state.sessions.is_empty()
        || !state.principal_root_protections.is_empty()
        || !state.audit.is_empty()
        || !state.audit_chain.is_empty()
        || state.audit_chain_anchor.is_some()
        || state.guest_registration_enabled
}

fn load_auth_state_unverified(data_dir: &Path) -> anyhow::Result<Option<AuthState>> {
    read_auth_state_bytes(data_dir)?
        .map(|(bytes, _)| parse_auth_state(data_dir, &bytes))
        .transpose()
}

fn parse_auth_state(data_dir: &Path, bytes: &[u8]) -> anyhow::Result<AuthState> {
    let path = auth_state_path(data_dir)?;
    let value: Value = serde_json::from_slice(bytes)
        .with_context(|| format!("failed to parse auth state {path:?}. {PUT_BACK_BOTH}"))?;
    let raw_principals = value
        .get("principals")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut state: AuthState = serde_json::from_value(value)
        .with_context(|| format!("failed to parse auth state {path:?}. {PUT_BACK_BOTH}"))?;
    if state.schema != AUTH_STATE_SCHEMA {
        anyhow::bail!("unsupported auth state schema");
    }
    if raw_principals.len() != state.principals.len() {
        anyhow::bail!("failed to parse auth state {path:?}. {PUT_BACK_BOTH}");
    }
    state.quarantined_raw = raw_principals;
    quarantine_malformed_agents(&mut state);
    normalize_principal_records(&mut state);
    Ok(state)
}

pub fn verify_auth_audit_chain_ready(data_dir: &Path) -> anyhow::Result<()> {
    reads::verify_ready(data_dir).map(|_| ())
}

/// A later PR names one of these when it changes an AgentAdmission record.
/// None of the five is implemented, so passing one does not authorize a write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentAdmissionOperation {
    Create,
    DisplayName,
    Retire,
    PackageMove,
    OwnerKeyRewrap,
}

fn unimplemented_agent_admission_operations() -> &'static [AgentAdmissionOperation] {
    &[
        AgentAdmissionOperation::Create,
        AgentAdmissionOperation::DisplayName,
        AgentAdmissionOperation::Retire,
        AgentAdmissionOperation::PackageMove,
        AgentAdmissionOperation::OwnerKeyRewrap,
    ]
}

fn agent_admission_permit_clause(permit: Option<AgentAdmissionOperation>) -> String {
    let known = unimplemented_agent_admission_operations().len();
    match permit {
        None => format!("{known} named operations exist and none is authorized"),
        Some(AgentAdmissionOperation::Create) => {
            format!("permit create is not an operation yet ({known} named)")
        }
        Some(AgentAdmissionOperation::DisplayName) => {
            format!("permit display-name change is not an operation yet ({known} named)")
        }
        Some(AgentAdmissionOperation::Retire) => {
            format!("permit retire is not an operation yet ({known} named)")
        }
        Some(AgentAdmissionOperation::PackageMove) => {
            format!("permit package move is not an operation yet ({known} named)")
        }
        Some(AgentAdmissionOperation::OwnerKeyRewrap) => {
            format!("permit owner-key re-wrap is not an operation yet ({known} named)")
        }
    }
}

fn is_agent_admission_record(record: &PrincipalRecord) -> bool {
    record.proof_binding.kind == ProofBindingKind::AgentAdmission
}

/// Compares an AgentAdmission binding, including its subject.
fn agent_admission_binding_same(before: &ProofBinding, after: &ProofBinding) -> bool {
    before == after
}

fn agent_admission_record_same(before: &PrincipalRecord, after: &PrincipalRecord) -> bool {
    if !agent_admission_binding_same(&before.proof_binding, &after.proof_binding) {
        return false;
    }
    let mut after = after.clone();
    after.proof_binding = before.proof_binding.clone();
    before == &after
}

/// Duplicate keys in the after-state. Two human records may share a principal
/// id or a binding id: a person can hold two passkeys, and test setup stores
/// the same human twice. An AgentAdmission record may not share either key
/// with any record, and two of them may not share a root.
fn agent_admission_duplicate_reason(after: &[PrincipalRecord]) -> Option<&'static str> {
    if after.iter().enumerate().any(|(index, record)| {
        after.iter().skip(index + 1).any(|other| {
            other.proof_binding_id == record.proof_binding_id
                && (is_agent_admission_record(record) || is_agent_admission_record(other))
        })
    }) {
        return Some("duplicate proof binding id");
    }
    if after.iter().enumerate().any(|(index, record)| {
        is_agent_admission_record(record)
            && after.iter().enumerate().any(|(other_index, other)| {
                other_index != index && other.principal_id == record.principal_id
            })
    }) {
        return Some("duplicate principal id");
    }
    let agents: Vec<&PrincipalRecord> = after
        .iter()
        .filter(|record| is_agent_admission_record(record))
        .collect();
    if agents.iter().enumerate().any(|(index, record)| {
        agents
            .iter()
            .skip(index + 1)
            .any(|other| other.localhost_root == record.localhost_root)
    }) {
        return Some("duplicate agent admission root");
    }
    None
}

fn agent_admission_pair_difference(
    records: &[PrincipalRecord],
    old: &PrincipalRecord,
    new: &PrincipalRecord,
) -> Option<&'static str> {
    if new.principal_id != old.principal_id {
        return Some("agent admission id change");
    }
    if new.owner != old.owner {
        return Some("agent admission owner change");
    }
    if !agent_admission_binding_same(&old.proof_binding, &new.proof_binding) {
        return Some("agent admission binding change");
    }
    if new.localhost_root != old.localhost_root {
        return Some("agent admission root change");
    }
    if new.kind != old.kind {
        return Some("agent admission kind change");
    }
    if new.version != old.version {
        return Some("agent admission version change");
    }
    // An unchanged malformed record is kept. A real edit names its reason.
    if agent_admission_record_same(old, new) {
        return None;
    }
    if let Some(reason) = agent_admission_record_violation(records, new) {
        return Some(reason);
    }
    Some("agent admission record change")
}

/// Pairs AgentAdmission records by principal id, one-to-one in both directions.
fn agent_admission_paired_change_reason(
    before: &[PrincipalRecord],
    after: &[PrincipalRecord],
) -> Option<&'static str> {
    let before_agents: Vec<&PrincipalRecord> = before
        .iter()
        .filter(|record| is_agent_admission_record(record))
        .collect();
    let after_agents: Vec<&PrincipalRecord> = after
        .iter()
        .filter(|record| is_agent_admission_record(record))
        .collect();
    if before_agents.iter().enumerate().any(|(index, record)| {
        before_agents
            .iter()
            .skip(index + 1)
            .any(|other| other.principal_id == record.principal_id)
    }) {
        return Some("duplicate principal id");
    }
    for old in &before_agents {
        let mut matches = after_agents
            .iter()
            .copied()
            .filter(|record| record.principal_id == old.principal_id);
        let Some(new) = matches.next() else {
            if after_agents
                .iter()
                .any(|record| record.proof_binding_id == old.proof_binding_id)
            {
                return Some("agent admission id change");
            }
            return Some("agent admission record removed");
        };
        if matches.next().is_some() {
            return Some("duplicate principal id");
        }
        if let Some(reason) = agent_admission_pair_difference(after, old, new) {
            return Some(reason);
        }
    }
    if after_agents.iter().any(|record| {
        !before_agents
            .iter()
            .any(|old| old.principal_id == record.principal_id)
    }) {
        return Some("new agent admission record");
    }
    None
}

fn agent_admission_change_reason(
    before: &[PrincipalRecord],
    after: &[PrincipalRecord],
) -> Option<&'static str> {
    if let Some(reason) = agent_admission_duplicate_reason(after) {
        return Some(reason);
    }
    agent_admission_paired_change_reason(before, after)
}

fn refuse_unreadable_auth_state(data_dir: &Path, error: impl std::fmt::Display) -> anyhow::Error {
    let named = auth_state_path(data_dir)
        .map(|path| path.display().to_string())
        .unwrap_or_else(|_| AUTH_STATE_FILE.to_string());
    anyhow!("auth state save refused: auth state file {named} could not be parsed: {error}")
}

/// Bytes of an auth state file the guard can parse. A missing file is the
/// first run. A file that exists and cannot be parsed is refused: it is not
/// treated as "no agents before".
fn guard_readable_auth_bytes(data_dir: &Path) -> anyhow::Result<Option<Vec<u8>>> {
    let Some((bytes, _)) = read_auth_state_bytes(data_dir)? else {
        return Ok(None);
    };
    if let Err(error) = serde_json::from_slice::<AuthState>(&bytes) {
        return Err(refuse_unreadable_auth_state(data_dir, error));
    }
    Ok(Some(bytes))
}

struct AuthFactsBeforeSave {
    principals: Vec<PrincipalRecord>,
    protections: Vec<PrincipalRootProtectionV1>,
    sessions: Vec<StoredAuthSession>,
}

fn auth_facts_before_save(data_dir: &Path) -> anyhow::Result<AuthFactsBeforeSave> {
    let Some(bytes) = guard_readable_auth_bytes(data_dir)? else {
        return Ok(AuthFactsBeforeSave {
            principals: Vec::new(),
            protections: Vec::new(),
            sessions: Vec::new(),
        });
    };
    let state: AuthState = serde_json::from_slice(&bytes)
        .map_err(|error| refuse_unreadable_auth_state(data_dir, error))?;
    Ok(AuthFactsBeforeSave {
        principals: state.principals,
        protections: state.principal_root_protections,
        sessions: state.sessions,
    })
}

fn record_is_agent_store(record: &PrincipalRecord) -> bool {
    record.kind == PrincipalKind::Agent || is_agent_admission_record(record)
}

fn agent_root_protection_change_reason(
    before_principals: &[PrincipalRecord],
    after_principals: &[PrincipalRecord],
    before: &[PrincipalRootProtectionV1],
    after: &[PrincipalRootProtectionV1],
) -> Option<&'static str> {
    let stores: Vec<&PrincipalRecord> = before_principals
        .iter()
        .chain(after_principals)
        .filter(|record| record_is_agent_store(record))
        .collect();
    let mut roots: Vec<&str> = stores
        .iter()
        .map(|record| record.localhost_root.as_str())
        .collect();
    roots.sort_unstable();
    roots.dedup();
    let mut ids: Vec<&str> = stores
        .iter()
        .map(|record| record.principal_id.as_str())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    // A protection is watched when its root is an agent store's root, or its
    // principal id is an agent store's id, whatever root the entry names.
    let watched = |protection: &PrincipalRootProtectionV1| {
        roots.iter().any(|root| *root == protection.localhost_root)
            || ids.iter().any(|id| *id == protection.principal_id)
    };
    let before: Vec<&PrincipalRootProtectionV1> =
        before.iter().filter(|item| watched(item)).collect();
    let after: Vec<&PrincipalRootProtectionV1> =
        after.iter().filter(|item| watched(item)).collect();
    let mut used = vec![false; before.len()];
    let mut added = false;
    let mut changed = false;
    for protection in &after {
        if let Some(index) = before
            .iter()
            .enumerate()
            .find(|(index, old)| !used[*index] && *old == protection)
            .map(|(index, _)| index)
        {
            used[index] = true;
            continue;
        }
        if let Some(index) = before
            .iter()
            .enumerate()
            .find(|(index, old)| {
                !used[*index]
                    && old.principal_id == protection.principal_id
                    && old.localhost_root == protection.localhost_root
            })
            .map(|(index, _)| index)
        {
            used[index] = true;
            changed = true;
            continue;
        }
        added = true;
    }
    if changed {
        return Some("agent root protection changed");
    }
    if added {
        return Some("agent root protection added");
    }
    if used.iter().any(|seen| !seen) {
        return Some("agent root protection removed");
    }
    None
}

fn stored_session_same(before: &StoredAuthSession, after: &StoredAuthSession) -> bool {
    before.grant == after.grant && before.revoked_at == after.revoked_at
}

/// Adds and changes are refused. Removing an agent session is not: the
/// rule names add and change.
fn agent_session_change_reason(
    before_principals: &[PrincipalRecord],
    after_principals: &[PrincipalRecord],
    before: &[StoredAuthSession],
    after: &[StoredAuthSession],
) -> Option<&'static str> {
    let mut ids: Vec<&str> = before_principals
        .iter()
        .chain(after_principals)
        .filter(|record| record_is_agent_store(record))
        .map(|record| record.principal_id.as_str())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    let agent_session =
        |session: &StoredAuthSession| ids.iter().any(|id| *id == session.grant.principal_id);
    for session in after {
        if !agent_session(session) {
            continue;
        }
        match before
            .iter()
            .find(|old| old.grant.session_id == session.grant.session_id)
        {
            None => return Some("agent session added"),
            Some(old) if !stored_session_same(old, session) => {
                return Some("agent session changed")
            }
            Some(_) => {}
        }
    }
    for old in before {
        if !agent_session(old) {
            continue;
        }
        if let Some(session) = after
            .iter()
            .find(|session| session.grant.session_id == old.grant.session_id)
        {
            if !stored_session_same(old, session) {
                return Some("agent session changed");
            }
        }
    }
    None
}

fn kind_and_binding_disagree(record: &PrincipalRecord) -> Option<&'static str> {
    let agent_kind = record.kind == PrincipalKind::Agent;
    let agent_binding = is_agent_admission_record(record);
    if agent_kind && !agent_binding {
        return Some("agent kind binding mismatch");
    }
    if agent_binding && !agent_kind {
        return Some("agent admission kind invalid");
    }
    None
}

/// A mismatched record loaded as quarantined raw may be saved unchanged.
/// Any other disagreement is a save refusal, in both directions.
fn carried_unchanged_quarantine(
    disk_raw: &[Value],
    after: &AuthState,
    record: &PrincipalRecord,
) -> bool {
    disk_raw.iter().any(|raw| {
        after.quarantined_raw.iter().any(|kept| kept == raw)
            && serde_json::from_value::<PrincipalRecord>(raw.clone())
                .ok()
                .as_ref()
                == Some(record)
    })
}

fn kind_binding_save_disagreement(
    before: &[PrincipalRecord],
    after: &AuthState,
    disk_raw: &[Value],
) -> Option<&'static str> {
    for record in &after.principals {
        let Some(reason) = kind_and_binding_disagree(record) else {
            continue;
        };
        if carried_unchanged_quarantine(disk_raw, after, record) {
            continue;
        }
        // An existing admission record keeps the field reasons (kind change,
        // and the rest). This check is the one the pairing does not see.
        let paired_admission = before
            .iter()
            .any(|old| old.principal_id == record.principal_id && is_agent_admission_record(old));
        if paired_admission && is_agent_admission_record(record) {
            continue;
        }
        return Some(reason);
    }
    None
}

fn refuse_agent_admission_changes(
    data_dir: &Path,
    after: &AuthState,
    permit: Option<AgentAdmissionOperation>,
) -> anyhow::Result<()> {
    // Per-field validation of a permitted change arrives with the first slice
    // that permits one. Every permit refuses these stores today.
    let before = auth_facts_before_save(data_dir)?;
    let disk_raw = disk_quarantined_raw(data_dir)?;
    if let Some(reason) = kind_binding_save_disagreement(&before.principals, after, &disk_raw) {
        anyhow::bail!(
            "agent admission record change refused: {reason} ({})",
            agent_admission_permit_clause(permit)
        );
    }
    if let Some(reason) = agent_admission_change_reason(&before.principals, &after.principals) {
        anyhow::bail!(
            "agent admission record change refused: {reason} ({})",
            agent_admission_permit_clause(permit)
        );
    }
    if quarantined_raw_changed(data_dir, after)? {
        return refuse_quarantined_agent_change(permit, &after.principals);
    }
    refuse_new_owner_root_protection(&before.protections, &after.principal_root_protections)?;
    if let Some(reason) = agent_root_protection_change_reason(
        &before.principals,
        &after.principals,
        &before.protections,
        &after.principal_root_protections,
    ) {
        anyhow::bail!(
            "agent admission protection change refused: {reason} ({})",
            agent_admission_permit_clause(permit)
        );
    }
    if let Some(reason) = agent_session_change_reason(
        &before.principals,
        &after.principals,
        &before.sessions,
        &after.sessions,
    ) {
        anyhow::bail!(
            "agent admission session change refused: {reason} ({})",
            agent_admission_permit_clause(permit)
        );
    }
    Ok(())
}

/// Owner-key re-wrap and retire are the only later operations that may change
/// a quarantined agent record. Neither is enabled, so the hook always refuses.
fn refuse_quarantined_agent_change(
    permit: Option<AgentAdmissionOperation>,
    records: &[PrincipalRecord],
) -> anyhow::Result<()> {
    match permit {
        Some(AgentAdmissionOperation::OwnerKeyRewrap) => {
            anyhow::bail!("quarantined agent owner-key re-wrap is not enabled")
        }
        Some(AgentAdmissionOperation::Retire) => {
            anyhow::bail!("quarantined agent retire is not enabled")
        }
        _ => {
            if let Some(reason) = agent_admission_state_violation(records) {
                anyhow::bail!("agent admission record invalid: {reason}");
            }
            anyhow::bail!("quarantined agent record change refused")
        }
    }
}

fn canonical_json(values: &[Value]) -> Vec<Vec<u8>> {
    let mut bytes = values
        .iter()
        .map(|value| serde_json::to_vec(value).unwrap_or_default())
        .collect::<Vec<_>>();
    bytes.sort();
    bytes
}

/// The raw principal values on disk that this save must keep. A file that
/// exists and cannot be parsed is refused, the same way `auth_facts_before_save`
/// refuses it. A missing file has nothing to keep.
fn disk_quarantined_raw(data_dir: &Path) -> anyhow::Result<Vec<Value>> {
    let Some(bytes) = guard_readable_auth_bytes(data_dir)? else {
        return Ok(Vec::new());
    };
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| refuse_unreadable_auth_state(data_dir, error))?;
    let Some(entries) = value.get("principals").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut records = Vec::with_capacity(entries.len());
    for entry in entries {
        match serde_json::from_value::<PrincipalRecord>(entry.clone()) {
            Ok(record) => records.push(record),
            Err(error) => return Err(refuse_unreadable_auth_state(data_dir, error)),
        }
    }
    Ok(entries
        .iter()
        .zip(&records)
        .filter(|(_, record)| agent_admission_record_violation(&records, record).is_some())
        .map(|(entry, _)| entry.clone())
        .collect())
}

/// An in-memory edit of a malformed record is still a change. Unknown fields
/// are not part of the struct, so this does not see them; the raw values do.
fn quarantined_record_was_edited(state: &AuthState) -> bool {
    let mut decoded = Vec::with_capacity(state.quarantined_raw.len());
    for raw in &state.quarantined_raw {
        let Ok(record) = serde_json::from_value::<PrincipalRecord>(raw.clone()) else {
            return true;
        };
        decoded.push(record);
    }
    let current: Vec<&PrincipalRecord> = state
        .principals
        .iter()
        .filter(|record| agent_admission_record_violation(&state.principals, record).is_some())
        .collect();
    if decoded.len() != current.len() {
        return true;
    }
    let mut used = vec![false; decoded.len()];
    for record in current {
        let Some(index) = decoded
            .iter()
            .enumerate()
            .find(|(index, parsed)| !used[*index] && *parsed == record)
            .map(|(index, _)| index)
        else {
            return true;
        };
        used[index] = true;
    }
    false
}

fn quarantined_raw_changed(data_dir: &Path, after: &AuthState) -> anyhow::Result<bool> {
    let disk = disk_quarantined_raw(data_dir)?;
    Ok(
        canonical_json(&disk) != canonical_json(&after.quarantined_raw)
            || quarantined_record_was_edited(after),
    )
}

fn quarantine_reason(state: &AuthState, principal_id: &str) -> Option<&'static str> {
    state
        .quarantined
        .iter()
        .find(|(id, _)| id == principal_id)
        .map(|(_, reason)| *reason)
}

fn refuse_named_quarantine(state: &AuthState, principal_id: &str) -> anyhow::Result<()> {
    if let Some(reason) = quarantine_reason(state, principal_id) {
        anyhow::bail!("quarantined agent record: {reason}");
    }
    Ok(())
}

fn note_quarantined_agent(principal_id: &str, reason: &'static str) {
    use std::collections::HashSet;
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let mut seen = SEEN
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if seen.insert(format!("{principal_id}\n{reason}")) {
        tracing::warn!(principal_id, reason, "quarantined agent record");
    }
}

#[cfg(unix)]
#[cfg(test)]
fn plant_principal_kind(
    data_dir: &Path,
    principal_id: &str,
    kind: PrincipalKind,
    root: Option<&str>,
) {
    let path = auth_state_path(data_dir).unwrap();
    let mut value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let record = value["principals"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|item| item["principal_id"] == principal_id)
        .unwrap();
    record["kind"] = serde_json::to_value(kind).unwrap();
    if let Some(root) = root {
        record["localhost_root"] = serde_json::json!(root);
    }
    std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
    crate::auth_state_files::set_secret_file_permissions(&path).unwrap();
    invalidate_verified_auth_state_cache(data_dir);
}

#[cfg(unix)]
#[cfg(test)]
fn edit_malformed_agent(agent: &mut PrincipalRecord, case: usize) -> &'static str {
    match case {
        0 => {
            agent.kind = PrincipalKind::Human;
            "agent admission kind invalid"
        }
        1 => {
            agent.principal_id = "person:local:not-agent".to_string();
            agent.proof_binding.subject = agent.principal_id.clone();
            agent.localhost_root =
                principal_kind_localhost_root(&agent.principal_id, PrincipalKind::Agent);
            "agent admission id invalid"
        }
        2 => {
            agent.proof_binding.subject = "agent:v2:ffffffffffffffffffffffffffffffff".to_string();
            "agent admission subject mismatch"
        }
        3 => {
            agent.localhost_root = "localhost://UsersAI/000000000000000000000000".to_string();
            "agent admission root mismatch"
        }
        4 => {
            agent.owner = Some("person:local:missing".to_string());
            "agent admission owner missing"
        }
        5 => {
            agent.request_id = Some("  ".to_string());
            "agent admission request id missing"
        }
        6 => {
            agent.agent_host_package = Some(AgentHostPackage {
                name: String::new(),
                registry_cid: "bafyrecord".to_string(),
                bundle_cid: "bafyrecordbytes".to_string(),
            });
            "agent admission package name missing"
        }
        7 => {
            agent.agent_host_package = Some(AgentHostPackage {
                name: "agent-host".to_string(),
                registry_cid: String::new(),
                bundle_cid: "bafyrecordbytes".to_string(),
            });
            "agent admission package cid missing"
        }
        8 => {
            agent.proof_binding_id = "agent-admission:v2:not-derived".to_string();
            "agent admission binding id mismatch"
        }
        9 => {
            agent.proof_binding =
                ProofBinding::evm_account(1, &format!("0x{}", "cd".repeat(20)), 5);
            agent.proof_binding_id = agent.proof_binding.id();
            "agent kind binding mismatch"
        }
        _ => unreachable!("malformed agent case"),
    }
}

#[cfg(unix)]
#[cfg(test)]
const MALFORMED_AGENT_CASES: usize = 10;

fn quarantine_malformed_agents(state: &mut AuthState) {
    let raw_principals = std::mem::take(&mut state.quarantined_raw);
    let mut found = Vec::new();
    let mut kept = Vec::new();
    for (record, raw) in state.principals.iter().zip(raw_principals) {
        let Some(reason) = agent_admission_record_violation(&state.principals, record) else {
            continue;
        };
        note_quarantined_agent(&record.principal_id, reason);
        found.push((record.principal_id.clone(), reason));
        kept.push(raw);
    }
    state.quarantined = found;
    state.quarantined_raw = kept;
}

/// Kind Agent belongs on an AgentAdmission binding. The other direction, an
/// AgentAdmission binding on some other kind, is refused just below.
fn agent_kind_binding_cross_check(record: &PrincipalRecord) -> Option<&'static str> {
    if record.kind == PrincipalKind::Agent && !is_agent_admission_record(record) {
        return Some("agent kind binding mismatch");
    }
    None
}

fn stored_text_missing(value: Option<&str>) -> bool {
    value.is_none_or(|text| text.trim().is_empty())
}

fn agent_admission_record_violation(
    records: &[PrincipalRecord],
    record: &PrincipalRecord,
) -> Option<&'static str> {
    if let Some(reason) = agent_kind_binding_cross_check(record) {
        return Some(reason);
    }
    if !is_agent_admission_record(record) {
        return None;
    }
    if record.kind != PrincipalKind::Agent {
        return Some("agent admission kind invalid");
    }
    if validate_agent_id(&record.principal_id).is_err() {
        return Some("agent admission id invalid");
    }
    if record.proof_binding.subject != record.principal_id {
        return Some("agent admission subject mismatch");
    }
    if record.localhost_root
        != principal_kind_localhost_root(&record.principal_id, PrincipalKind::Agent)
    {
        return Some("agent admission root mismatch");
    }
    let owner_is_person = record.owner.as_deref().is_some_and(|owner| {
        records.iter().any(|stored| {
            !std::ptr::eq(stored, record)
                && stored.principal_id == owner
                && stored.kind == PrincipalKind::Human
                && !is_agent_admission_record(stored)
        })
    });
    if !owner_is_person {
        return Some("agent admission owner missing");
    }
    if stored_text_missing(record.request_id.as_deref()) {
        return Some("agent admission request id missing");
    }
    match record.agent_host_package.as_ref() {
        Some(package) if stored_text_missing(Some(&package.name)) => {
            return Some("agent admission package name missing");
        }
        Some(package) if stored_text_missing(Some(&package.registry_cid)) => {
            return Some("agent admission package cid missing");
        }
        None => return Some("agent admission package name missing"),
        Some(_) => {}
    }
    if record.proof_binding_id != record.proof_binding.id() {
        return Some("agent admission binding id mismatch");
    }
    None
}

pub(crate) fn agent_admission_state_violation(records: &[PrincipalRecord]) -> Option<&'static str> {
    records
        .iter()
        .find_map(|record| agent_admission_record_violation(records, record))
}

fn restore_quarantined_principal_values(
    state: &AuthState,
    value: &mut Value,
) -> anyhow::Result<()> {
    let principals = value
        .get_mut("principals")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| anyhow!("quarantined agent record change refused"))?;
    let mut used = vec![false; state.quarantined_raw.len()];
    for entry in principals {
        let id = entry
            .get("principal_id")
            .and_then(Value::as_str)
            .unwrap_or("");
        if quarantine_reason(state, id).is_none() {
            continue;
        }
        let Some(index) = state
            .quarantined_raw
            .iter()
            .enumerate()
            .find(|(index, raw)| {
                !used[*index] && raw.get("principal_id").and_then(Value::as_str) == Some(id)
            })
            .map(|(index, _)| index)
        else {
            anyhow::bail!("quarantined agent record change refused");
        };
        used[index] = true;
        *entry = state.quarantined_raw[index].clone();
    }
    if used.iter().any(|seen| !seen) {
        anyhow::bail!("quarantined agent record change refused");
    }
    Ok(())
}

/// A save with no quarantined record is the struct encoding used today.
/// A quarantined record is written from the JSON value it was loaded as.
fn persisted_auth_state_bytes(state: &AuthState) -> anyhow::Result<Vec<u8>> {
    if state.quarantined_raw.is_empty() {
        return Ok(serde_json::to_vec_pretty(state)?);
    }
    let mut value = serde_json::to_value(state)?;
    restore_quarantined_principal_values(state, &mut value)?;
    Ok(serde_json::to_vec_pretty(&value)?)
}

pub(crate) fn save_auth_state(
    data_dir: &Path,
    state: &AuthState,
    baseline: Option<&AuditBaseline>,
) -> anyhow::Result<()> {
    save_auth_state_allowing(data_dir, state, baseline, None)
}

pub(crate) fn save_auth_state_allowing(
    data_dir: &Path,
    state: &AuthState,
    baseline: Option<&AuditBaseline>,
    permit: Option<AgentAdmissionOperation>,
) -> anyhow::Result<()> {
    // Every error path, including the gap before the checkpoint, leaves a cold cache.
    invalidate_verified_auth_state_cache(data_dir);
    #[cfg(test)]
    consume_recovery_reassignment_test_fault(
        data_dir,
        RecoveryReassignmentTestFault::AuthStateSave,
    )?;
    // Every production save of auth-state.json comes through here.
    // Create, display-name change, retire, package move, and owner-key
    // re-wrap are named above. None of them exists yet, so every change to
    // an AgentAdmission record is refused and this function writes nothing.
    with_audit_chain_activation_lock(data_dir, || {
        invalidate_verified_auth_state_cache(data_dir);
        // Agents are in the loaded state but never in the sign-in file: the
        // guard and the bytes both see the records that file holds.
        let stripped = crate::agents::without_agent_roots(data_dir, state);
        let saved = stripped.as_ref().unwrap_or(state);
        refuse_agent_admission_changes(data_dir, saved, permit)?;
        let device_key_identity = observe_runtime_device_key_file_identity(data_dir)?;
        verify_audit_chain_from(data_dir, state, baseline)?;
        let mut activation_identity = observe_audit_chain_activation_file_identity(data_dir)?;
        let path = auth_state_path(data_dir)?;
        if let Some(parent) = path.parent() {
            ensure_regular_auth_parent(data_dir, parent)?;
        }
        let activation = load_audit_chain_activation_unlocked(data_dir)?;
        let checkpoint = audit_chain_checkpoint(state)?;
        match (
            activation.as_ref(),
            state.audit_chain_state.as_ref(),
            checkpoint.as_ref(),
        ) {
            (Some(_), None, None) => {
                anyhow::bail!(
                    "audit chain rollback detected: chain state was removed after activation"
                )
            }
            (Some(activation), Some(chain_state), Some(checkpoint)) => {
                if activation.activated_at != chain_state.activated_at {
                    anyhow::bail!("audit chain activation changed unexpectedly");
                }
                validate_checkpoint_progress(&activation.checkpoint, checkpoint)?;
            }
            _ => {}
        }
        let bytes = persisted_auth_state_bytes(saved)?;
        owner_audit::save_file(data_dir, saved);
        let written_identity = write_secret_bytes_atomic(&path, &bytes)?;
        // Metadata sampled after rename alone cannot establish which bytes we wrote.
        let readback = read_auth_state_bytes(data_dir).ok().flatten();
        let published_identity = readback.and_then(|(published, identity)| {
            (published == bytes && Some(identity.file) == written_identity).then_some(identity)
        });
        #[cfg(test)]
        consume_recovery_reassignment_test_fault(
            data_dir,
            RecoveryReassignmentTestFault::AfterAuthStateWrite,
        )?;
        if let (Some(chain_state), Some(checkpoint)) =
            (state.audit_chain_state.as_ref(), checkpoint.as_ref())
        {
            let should_persist = activation
                .as_ref()
                .is_none_or(|activation| activation.checkpoint != *checkpoint);
            if should_persist {
                activation_identity = Some(persist_audit_chain_activation_unlocked(
                    data_dir,
                    chain_state.activated_at,
                    checkpoint,
                )?);
            }
        }
        // The write is durable here; an observation failure only leaves the cache cold.
        if let Some(identity) = published_identity {
            if state.schema == AUTH_STATE_SCHEMA
                && (state.audit_chain_state.is_some() || !auth_state_requires_audit_chain(state))
                && observe_auth_state_file_metadata(data_dir).ok() == Some(Some(identity.file))
                && observe_audit_chain_activation_file_identity(data_dir).ok()
                    == Some(activation_identity)
                && observe_runtime_device_key_file_identity(data_dir).ok()
                    == Some(device_key_identity)
            {
                store_verified_auth_state_cache(
                    data_dir,
                    Some(identity),
                    activation_identity,
                    device_key_identity,
                    saved,
                );
            }
        }
        Ok(())
    })
}

pub fn upsert_principal_for_binding(
    data_dir: &Path,
    binding: ProofBinding,
    now: u64,
) -> anyhow::Result<PrincipalRecord> {
    let proof_binding_id = binding.id();
    let principal_id = local_person_principal_id(&proof_binding_id);
    upsert_principal_for_binding_as(data_dir, binding, principal_id, now)
}

pub fn upsert_principal_for_binding_as(
    data_dir: &Path,
    binding: ProofBinding,
    principal_id: String,
    now: u64,
) -> anyhow::Result<PrincipalRecord> {
    upsert_principal_for_binding_as_role(
        data_dir,
        binding,
        principal_id,
        RuntimePrincipalRole::Guest,
        now,
    )
}

pub fn upsert_principal_for_binding_as_role(
    data_dir: &Path,
    binding: ProofBinding,
    principal_id: String,
    role: RuntimePrincipalRole,
    now: u64,
) -> anyhow::Result<PrincipalRecord> {
    upsert_principal_for_binding_as_role_named(data_dir, binding, principal_id, role, None, now)
}

pub fn upsert_principal_for_binding_as_role_named(
    data_dir: &Path,
    mut binding: ProofBinding,
    principal_id: String,
    role: RuntimePrincipalRole,
    display_name: Option<&str>,
    now: u64,
) -> anyhow::Result<PrincipalRecord> {
    if principal_id.trim().is_empty()
        || principal_id
            .chars()
            .any(|ch| ch.is_ascii_control() || ch.is_ascii_whitespace())
    {
        anyhow::bail!("invalid principal id");
    }
    let display_name = clean_principal_display_name(display_name)?;
    mutate_auth_state(data_dir, |state| {
        normalize_principal_records(state);
        let proof_binding_id = binding.id();
        if let Some(existing) = state
            .principals
            .iter_mut()
            .find(|principal| principal.proof_binding_id == proof_binding_id)
        {
            let localhost_root = principal_kind_localhost_root(&principal_id, existing.kind);
            preserve_passkey_binding_metadata(&mut binding, &existing.proof_binding);
            existing.principal_id = principal_id;
            existing.proof_binding = binding;
            if let Some(display_name) = display_name {
                existing.display_name = display_name;
            }
            existing.localhost_root = localhost_root;
            existing.updated_at = now;
            return Ok(existing.clone());
        }

        let localhost_root = principal_kind_localhost_root(&principal_id, PrincipalKind::Human);
        let record = PrincipalRecord {
            principal_id,
            proof_binding_id,
            proof_binding: binding,
            display_name: display_name.unwrap_or_default(),
            initial_profile_display_name: None,
            passkey_added_from: None,
            role,
            // The Runtime mints a human by default; an agent mint is the
            // step that adds `PrincipalMint` and sets Agent here.
            kind: PrincipalKind::Human,
            localhost_root,
            created_at: now,
            updated_at: now,
            owner: None,
            request_id: None,
            agent_host_package: None,
            retired_at: None,
            version: 0,
        };
        state.principals.push(record.clone());
        Ok(record)
    })
}

/// Save a registration hint on this credential's record, preserving it on retries.
pub(crate) fn set_passkey_added_from(
    data_dir: &Path,
    proof_binding_id: &str,
    added_from: Option<&str>,
) -> anyhow::Result<()> {
    let Some(added_from) = added_from else {
        return Ok(());
    };
    mutate_auth_state(data_dir, |state| {
        let record = state
            .principals
            .iter_mut()
            .find(|record| record.proof_binding_id == proof_binding_id)
            .ok_or(OwnerEnrollmentDenied)?;
        if record.passkey_added_from.is_none() {
            record.passkey_added_from = Some(added_from.into());
        }
        Ok(())
    })
}

fn normalize_principal_records(state: &mut AuthState) {
    let quarantined: std::collections::HashSet<&str> = state
        .quarantined
        .iter()
        .map(|(id, _)| id.as_str())
        .collect();
    for principal in &mut state.principals {
        if quarantined.contains(principal.principal_id.as_str()) {
            continue;
        }
        if principal.localhost_root.trim().is_empty() || principal.kind == PrincipalKind::Agent {
            principal.localhost_root =
                principal_kind_localhost_root(&principal.principal_id, principal.kind);
        }
    }
}

fn preserve_passkey_binding_metadata(binding: &mut ProofBinding, existing: &ProofBinding) {
    let (Some(next), Some(previous)) = (binding.passkey.as_mut(), existing.passkey.as_ref()) else {
        return;
    };
    if next.credential_id == previous.credential_id && next.rp_id == previous.rp_id {
        next.created_at = previous.created_at;
        next.revoked_at = previous.revoked_at;
    }
}

pub fn clean_principal_display_name(input: Option<&str>) -> anyhow::Result<Option<String>> {
    let Some(input) = input else {
        return Ok(None);
    };
    let value = input.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.is_empty() {
        return Ok(None);
    }
    if value.len() > 64
        || value
            .chars()
            .any(|ch| ch.is_ascii_control() || ch == '/' || ch == '\\')
    {
        anyhow::bail!("invalid principal display name");
    }
    Ok(Some(value))
}

pub fn set_principal_display_name(
    data_dir: &Path,
    proof_binding_id: &str,
    display_name: &str,
    updated_at: u64,
) -> anyhow::Result<PrincipalRecord> {
    let display_name = clean_principal_display_name(Some(display_name))?
        .ok_or_else(|| anyhow!("principal display name must not be empty"))?;
    mutate_auth_state(data_dir, |state| {
        let principal_id = state
            .principals
            .iter()
            .find(|principal| principal.proof_binding_id == proof_binding_id)
            .map(|principal| principal.principal_id.clone())
            .ok_or_else(|| anyhow!("proof binding not found"))?;
        refuse_named_quarantine(state, &principal_id)?;
        let principal = state
            .principals
            .iter_mut()
            .find(|principal| principal.proof_binding_id == proof_binding_id)
            .ok_or_else(|| anyhow!("proof binding not found"))?;
        principal.display_name = display_name;
        principal.updated_at = updated_at;
        Ok(principal.clone())
    })
}

/// Test setup for a session the save guard refuses. Production
/// `store_session_grant` still goes through the guard.
#[cfg(test)]
pub(crate) fn plant_session_grant(data_dir: &Path, grant: AuthSessionGrantV1) {
    let path = auth_state_path(data_dir).unwrap();
    let mut value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    if !value.get("sessions").is_some_and(Value::is_array) {
        value["sessions"] = serde_json::json!([]);
    }
    let sessions = value["sessions"].as_array_mut().unwrap();
    sessions.retain(|stored| stored["grant"]["session_id"] != grant.session_id);
    sessions.push(
        serde_json::to_value(StoredAuthSession {
            grant,
            revoked_at: None,
        })
        .unwrap(),
    );
    write_auth_state_value(data_dir, &value);
}

pub fn store_session_grant(data_dir: &Path, grant: AuthSessionGrantV1) -> anyhow::Result<()> {
    anyhow::ensure!(
        !grant.proof_binding_id.starts_with("proof:signin-wallet:"),
        "Wallet sessions belong to the wallet sign-in store"
    );
    mutate_auth_state(data_dir, |state| {
        refuse_named_quarantine(state, &grant.principal_id)?;
        state
            .sessions
            .retain(|stored| stored.grant.session_id != grant.session_id);
        state.sessions.push(StoredAuthSession {
            grant,
            revoked_at: None,
        });
        Ok(())
    })
}

pub fn renew_session_grant(data_dir: &Path, grant: AuthSessionGrantV1) -> anyhow::Result<()> {
    if grant.session_id.starts_with("auth:wallet:") {
        return wallet_signin::update_session(
            data_dir,
            &grant.session_id.clone(),
            Some(grant),
            None,
        );
    }
    mutate_auth_state(data_dir, |state| renew_session_in_state(state, grant))
}

fn renew_session_in_state(state: &mut AuthState, grant: AuthSessionGrantV1) -> anyhow::Result<()> {
    refuse_named_quarantine(state, &grant.principal_id)?;
    let stored = state
        .sessions
        .iter_mut()
        .find(|stored| stored.grant.session_id == grant.session_id)
        .ok_or_else(|| anyhow!("auth session not found"))?;
    if stored.revoked_at.is_some() {
        anyhow::bail!("auth session is not active");
    }
    if stored.grant.grant_id != grant.grant_id
        || stored.grant.principal_id != grant.principal_id
        || stored.grant.proof_binding_id != grant.proof_binding_id
    {
        anyhow::bail!("auth session authority context mismatch");
    }
    stored.grant = grant;
    Ok(())
}

/// Commit renewal and its signed audit event before the caller issues tokens.
pub(crate) fn renew_session_grant_with_audit(
    data_dir: &Path,
    grant: AuthSessionGrantV1,
    event: RuntimeAuditEventV1,
) -> anyhow::Result<()> {
    if event.schema != RuntimeAuditEventV1::SCHEMA
        || event.event_type != "auth.session.refreshed"
        || event.result != "ok"
        || event.principal_id.as_deref() != Some(grant.principal_id.as_str())
        || event.proof_binding_id.as_deref() != Some(grant.proof_binding_id.as_str())
        || event.session_id.as_deref() != Some(grant.session_id.as_str())
    {
        anyhow::bail!("auth session refresh audit binding mismatch");
    }
    if grant.session_id.starts_with("auth:wallet:") {
        append_audit_event(data_dir, event)?;
        return renew_session_grant(data_dir, grant);
    }
    let event = sign_audit_event(data_dir, event)?;
    mutate_auth_state(data_dir, |state| {
        renew_session_in_state(state, grant)?;
        #[cfg(test)]
        consume_recovery_reassignment_test_fault(
            data_dir,
            RecoveryReassignmentTestFault::AuditChainRejection,
        )?;
        push_audit_event(data_dir, state, event)
    })
}

pub fn rotate_session_grant(
    data_dir: &Path,
    previous_session_id: &str,
    grant: AuthSessionGrantV1,
    revoked_at: u64,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !grant.proof_binding_id.starts_with("proof:signin-wallet:"),
        "Wallet sessions belong to the wallet sign-in store"
    );
    mutate_auth_state(data_dir, |state| {
        refuse_named_quarantine(state, &grant.principal_id)?;
        if let Some(previous) = state
            .sessions
            .iter_mut()
            .find(|stored| stored.grant.session_id == previous_session_id)
        {
            previous.revoked_at = Some(revoked_at);
        }
        state
            .sessions
            .retain(|stored| stored.grant.session_id != grant.session_id);
        state.sessions.push(StoredAuthSession {
            grant,
            revoked_at: None,
        });
        Ok(())
    })
}

pub fn revoke_session_grant(
    data_dir: &Path,
    session_id: &str,
    revoked_at: u64,
) -> anyhow::Result<()> {
    revoke_session_grant_approved(data_dir, session_id, revoked_at, || Ok(()))
}

pub(crate) fn revoke_session_grant_approved(
    data_dir: &Path,
    session_id: &str,
    revoked_at: u64,
    approve: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    if session_id.starts_with("auth:wallet:") {
        return wallet_signin::update_session_approved(
            data_dir,
            session_id,
            None,
            Some(revoked_at),
            approve,
        );
    }
    mutate_auth_state(data_dir, |state| {
        let stored = state
            .sessions
            .iter_mut()
            .find(|stored| stored.grant.session_id == session_id)
            .ok_or_else(|| anyhow!("auth session not found"))?;
        approve()?;
        stored.revoked_at = Some(revoked_at);
        Ok(())
    })
}

/// One gate for every protection-map read and write that names a principal.
fn authorize_principal_protection(state: &AuthState, principal_id: &str) -> anyhow::Result<()> {
    refuse_named_quarantine(state, principal_id)
}

/// The refusal for an owner-root wrap found in the sign-in file.
pub(crate) const OWNER_ROOT_IN_SIGN_IN_FILE: &str =
    "a protection in the sign-in file never carries an owner-root wrap";

/// Typed form of that refusal, so a caller can tell it from other save errors.
#[derive(Debug)]
pub(crate) struct OwnerRootInSignInFile;

impl std::fmt::Display for OwnerRootInSignInFile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(OWNER_ROOT_IN_SIGN_IN_FILE)
    }
}

impl std::error::Error for OwnerRootInSignInFile {}

/// Validates a protection kept in the sign-in file. An owner-root wrap is
/// kept only in the agent records file, so a protection here that carries
/// one is refused, on store and whenever it is read.
fn validate_sign_in_file_protection(protection: &PrincipalRootProtectionV1) -> anyhow::Result<()> {
    validate_principal_root_protection(protection).map_err(anyhow::Error::msg)?;
    refuse_owner_root_protector(protection)
}

/// The owner-root rule, shared by the sign-in-file validator and the save.
fn refuse_owner_root_protector(protection: &PrincipalRootProtectionV1) -> anyhow::Result<()> {
    if protection
        .protectors
        .iter()
        .any(|protector| protector.kind == PrincipalRootProtectorKind::OwnerRoot)
    {
        return Err(OwnerRootInSignInFile.into());
    }
    Ok(())
}

/// Refuses a protection that is new or changed against the file on disk and
/// carries an owner-root wrap. An entry already on disk stays as it is, so an
/// unrelated owner save continues.
fn refuse_new_owner_root_protection(
    before: &[PrincipalRootProtectionV1],
    after: &[PrincipalRootProtectionV1],
) -> anyhow::Result<()> {
    let mut unchanged = vec![false; before.len()];
    for protection in after {
        if let Some(index) = before
            .iter()
            .enumerate()
            .find(|(index, old)| !unchanged[*index] && *old == protection)
            .map(|(index, _)| index)
        {
            unchanged[index] = true;
            continue;
        }
        refuse_owner_root_protector(protection)?;
    }
    Ok(())
}

pub fn store_principal_root_protection(
    data_dir: &Path,
    protection: PrincipalRootProtectionV1,
) -> anyhow::Result<()> {
    validate_sign_in_file_protection(&protection)?;
    mutate_auth_state(data_dir, |state| {
        authorize_principal_protection(state, &protection.principal_id)?;
        ensure_users_ai_protection_owner(state, &protection)?;
        state.principal_root_protections.retain(|stored| {
            stored.principal_id != protection.principal_id
                || stored.localhost_root != protection.localhost_root
        });
        state.principal_root_protections.push(protection);
        Ok(())
    })
}

fn ensure_users_ai_protection_owner(
    state: &AuthState,
    protection: &PrincipalRootProtectionV1,
) -> anyhow::Result<()> {
    if protection
        .localhost_root
        .starts_with("localhost://UsersAI/")
    {
        let owner = state
            .principals
            .iter()
            .find(|record| record.principal_id == protection.principal_id);
        anyhow::ensure!(
            owner.is_some_and(|record| {
                record.kind == PrincipalKind::Agent
                    && record.localhost_root == protection.localhost_root
            }),
            "UsersAI protection requires its stored Agent root"
        );
    }
    Ok(())
}

#[derive(Debug)]
pub struct PrincipalRootProtectionActivationGuard {
    _lifecycle: FileLock,
    _guard: std::sync::MutexGuard<'static, ()>,
}

#[derive(Debug, Clone)]
pub(crate) struct PrincipalRootProtectionInspection {
    pub protection: Option<PrincipalRootProtectionV1>,
    pub declared_object_count: usize,
    pub encrypted_object_count: usize,
    /// Object URIs of declared files that are not encrypted.
    pub plaintext: Vec<String>,
    /// Files whose label is damaged or bound elsewhere, in URI order.
    pub notices: Vec<PrincipalRootObjectNotice>,
    /// An earlier migration left its journal: start refuses until it is
    /// finished or undone.
    pub pending_journal: bool,
}

pub fn begin_declarative_principal_root_protection_activation(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    inventory: &[PrincipalRootProtectedObjectDeclarationV1],
) -> anyhow::Result<PrincipalRootProtectionActivationGuard> {
    validate_principal_root_object_binding_in_state(
        data_dir,
        principal_id,
        localhost_root,
        localhost_root,
    )?;
    let guard = principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    let lifecycle = lock_principal_root_lifecycle(data_dir)?;
    let protection = load_principal_root_protection(data_dir, principal_id, localhost_root)?;
    let scan = scan_principal_root_with_protection(
        data_dir,
        principal_id,
        localhost_root,
        inventory,
        protection.as_ref(),
        PrincipalRootScanMode::Readiness,
    )?;
    refuse_damaged_principal_root_objects(&scan)?;
    require_no_declared_principal_root_plaintext(
        data_dir,
        principal_id,
        localhost_root,
        &scan.plaintext,
    )?;
    Ok(PrincipalRootProtectionActivationGuard {
        _guard: guard,
        _lifecycle: lifecycle,
    })
}

pub(crate) struct PrincipalRootProtectionActivationWithPlaintext {
    pub(crate) guard: PrincipalRootProtectionActivationGuard,
    pub(crate) plaintext_objects: Vec<PrincipalRootMigrationSelectionV1>,
}

/// First-time activation cannot demand an already-clean root: the shell writes
/// declared objects (Home browser state, for one) before a person can reach
/// Recovery, so the export flow captures the surviving plaintext here and
/// migrates it under this same guard once the root's protection exists. A file
/// over a migration limit is refused by name before that. A damaged file is
/// refused by name only while the root has no protection, when this commits the
/// first key binding; later it stays as it is and is never selected.
pub(crate) fn begin_principal_root_protection_activation_alone(
    lifecycle: FileLock,
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    inventory: &[PrincipalRootProtectedObjectDeclarationV1],
) -> anyhow::Result<PrincipalRootProtectionActivationWithPlaintext> {
    validate_principal_root_object_binding_in_state(
        data_dir,
        principal_id,
        localhost_root,
        localhost_root,
    )?;
    let guard = principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    recover_principal_root_migration_journal(data_dir)?;
    let protection = load_principal_root_protection(data_dir, principal_id, localhost_root)?;
    let scan = scan_principal_root_with_protection(
        data_dir,
        principal_id,
        localhost_root,
        inventory,
        protection.as_ref(),
        PrincipalRootScanMode::Plan,
    )?;
    if protection.is_none() {
        refuse_damaged_principal_root_objects(&scan)?;
    }
    if !scan.selections.is_empty() {
        // Admission precedes the caller's first protection or step-up write.
        require_principal_root_migration_capacity(data_dir, 1)?;
        reads::note_protection_started(data_dir)?;
    }
    Ok(PrincipalRootProtectionActivationWithPlaintext {
        guard: PrincipalRootProtectionActivationGuard {
            _guard: guard,
            _lifecycle: lifecycle,
        },
        plaintext_objects: scan.selections,
    })
}

/// Migrate the plaintext selections captured at activation begin, under the
/// held activation guard, once the root's protection is stored. Runs the same
/// journaled plan machinery as the offline command; the backup lands under
/// the Home's own backups directory.
pub(crate) fn migrate_principal_root_plaintext_objects_under_activation(
    _activation: &PrincipalRootProtectionActivationGuard,
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    selections: Vec<PrincipalRootMigrationSelectionV1>,
) -> anyhow::Result<PrincipalRootMigrationReceiptV1> {
    let plan = PrincipalRootMigrationPlanV1 {
        schema: PRINCIPAL_ROOT_MIGRATION_PLAN_SCHEMA.to_string(),
        principal_id: principal_id.to_string(),
        localhost_root: localhost_root.to_string(),
        objects: selections,
    };
    validate_principal_root_migration_plan(data_dir, &plan)?;
    let plan_bytes = serde_json::to_vec(&plan)?;
    let plan_sha256 = sha256_label(&plan_bytes);
    let backups_parent = data_dir.join("backups");
    ensure_safe_backup_parent(&backups_parent)?;
    let backup_dir = backups_parent.join(format!(
        "principal-root-migration-{}-{}",
        &plan_sha256["sha256:".len()..][..16],
        now_ts(),
    ));
    recover_principal_root_migration_journal(data_dir)?;
    let receipt =
        migrate_principal_root_objects_plan_locked(data_dir, &plan, &plan_sha256, &backup_dir)?;
    reads::note_protection_finished(data_dir)?;
    Ok(receipt)
}

pub(crate) fn begin_declarative_principal_root_protection_activation_with_candidate(
    data_dir: &Path,
    candidate: &PrincipalRootProtectionV1,
    declared_kind: PrincipalKind,
    data_key: &[u8; 32],
    inventory: &[PrincipalRootProtectedObjectDeclarationV1],
) -> anyhow::Result<PrincipalRootProtectionActivationGuard> {
    validate_sign_in_file_protection(candidate)?;
    if stored_principal_record(data_dir, &candidate.principal_id)?.is_some() {
        validate_principal_root_object_binding_in_state(
            data_dir,
            &candidate.principal_id,
            &candidate.localhost_root,
            &candidate.localhost_root,
        )?;
    } else {
        validate_principal_root_object_binding_for_kind(
            &candidate.principal_id,
            &candidate.localhost_root,
            &candidate.localhost_root,
            declared_kind,
        )?;
    }
    if principal_data_key_id(data_key) != candidate.data_key_id {
        anyhow::bail!("candidate principal-root protection data key binding mismatch");
    }
    let guard = principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    let lifecycle = lock_principal_root_lifecycle(data_dir)?;
    // The candidate's key id is bound to the data key above; each header
    // must carry that key id. Bodies are authenticated when opened.
    let mut scan = scan_declared_principal_root_objects(
        data_dir,
        &candidate.principal_id,
        &candidate.localhost_root,
        inventory,
        Some(&candidate.data_key_id),
        PrincipalRootScanMode::Readiness,
        Some(declared_kind),
    )?;
    reads::take_empty_files(data_dir, &mut scan);
    refuse_damaged_principal_root_objects(&scan)?;
    require_no_declared_principal_root_plaintext(
        data_dir,
        &candidate.principal_id,
        &candidate.localhost_root,
        &scan.plaintext,
    )?;
    Ok(PrincipalRootProtectionActivationGuard {
        _guard: guard,
        _lifecycle: lifecycle,
    })
}

pub(crate) fn inspect_declarative_principal_root_protection(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    inventory: &[PrincipalRootProtectedObjectDeclarationV1],
) -> anyhow::Result<PrincipalRootProtectionInspection> {
    validate_principal_root_object_binding_in_state(
        data_dir,
        principal_id,
        localhost_root,
        localhost_root,
    )?;
    let _guard = principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    let protection = load_principal_root_protection(data_dir, principal_id, localhost_root)?;
    let scan = scan_principal_root_with_protection(
        data_dir,
        principal_id,
        localhost_root,
        inventory,
        protection.as_ref(),
        PrincipalRootScanMode::Readiness,
    )?;
    // Same test as start's journal check, but reported instead of failing.
    let pending_journal =
        match std::fs::symlink_metadata(principal_root_migration_journal_path(data_dir)?) {
            Ok(_) => true,
            Err(error) => error.kind() != ErrorKind::NotFound,
        };
    Ok(PrincipalRootProtectionInspection {
        protection,
        declared_object_count: scan.declared,
        encrypted_object_count: scan.encrypted,
        plaintext: scan.plaintext,
        notices: scan.notices,
        pending_journal,
    })
}

pub fn read_principal_root_object(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
) -> anyhow::Result<Vec<u8>> {
    #[cfg(test)]
    principal_object_io::record_read(data_dir, path);
    validate_principal_root_object_binding_in_state(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
    )?;
    let _guard = principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    read_principal_root_object_locked(data_dir, principal_id, localhost_root, object_uri, path)
}

pub(crate) fn read_principal_root_object_resolved(
    data_dir: &Path,
    resolved: &ResolvedPrincipalRoot,
    object_uri: &str,
    path: &Path,
) -> anyhow::Result<Vec<u8>> {
    #[cfg(test)]
    principal_object_io::record_read(data_dir, path);
    let (principal_id, root) = resolved.guard_object(data_dir, object_uri, path)?;
    let _guard = principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    read_principal_root_object_locked(data_dir, principal_id, root, object_uri, path)
}

/// Reads only under current principal-root protection. Missing protection
/// returns None before object bytes are read; each call loads fresh authority.
pub(crate) fn read_protected_principal_root_object(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
) -> anyhow::Result<Option<Vec<u8>>> {
    validate_principal_root_object_binding_in_state(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
    )?;
    let _guard = principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    let Some(protection) = load_principal_root_protection(data_dir, principal_id, localhost_root)?
    else {
        return Ok(None);
    };
    read_protected_principal_root_object_file(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
        path,
        &protection,
    )
    .map(Some)
}

/// A file whose canonical label names another format, Home, place or key is
/// refused without reading past the label (#450 L9). It can never open: the
/// full parse (`deny_unknown_fields`, which also refuses a repeated field)
/// either fails or yields the same first seven values, decoded the same way,
/// and `validate_principal_root_object_envelope` refuses that same mismatch
/// before AES-GCM. An unreadable label is still read whole: an authentic
/// envelope written in another layout opens.
pub(crate) fn principal_root_object_label_never_opens(damage: &PrincipalRootObjectDamage) -> bool {
    matches!(
        damage,
        PrincipalRootObjectDamage::UnsupportedFormat { .. }
            | PrincipalRootObjectDamage::OtherHome
            | PrincipalRootObjectDamage::WrongPlace { .. }
            | PrincipalRootObjectDamage::OtherKey { .. }
            | PrincipalRootObjectDamage::NoKey
    )
}

/// The agent signing-key reader takes ownership and immediately wraps
/// this allocation in Zeroizing. Transfer it without copying its contents.
#[cfg(unix)]
pub(crate) fn decrypt_principal_root_object_envelope_bytes(
    data_key: &[u8; 32],
    expected: &PrincipalRootObjectExpectation<'_>,
    bytes: &[u8],
) -> anyhow::Result<Vec<u8>> {
    decrypt_protected_object(data_key, expected, bytes).map(|mut plain| std::mem::take(&mut *plain))
}

/// Full parse, binding and AES-GCM over an envelope's whole bytes.
pub(crate) fn decrypt_protected_object(
    data_key: &[u8; 32],
    expected: &PrincipalRootObjectExpectation<'_>,
    bytes: &[u8],
) -> anyhow::Result<zeroize::Zeroizing<Vec<u8>>> {
    let envelope: PrincipalRootObjectEnvelopeV1 = serde_json::from_slice(bytes)?;
    validate_principal_root_object_envelope(
        &envelope,
        expected.principal_id,
        expected.localhost_root,
        expected
            .data_key_id
            .ok_or_else(|| anyhow!("principal-root object has no key to open it"))?,
        expected.object_uri,
    )?;
    let nonce = b64_url_decode(&envelope.nonce)?;
    if nonce.len() != 12 {
        anyhow::bail!("principal-root object nonce must be 12 bytes");
    }
    let ciphertext = b64_url_decode(&envelope.ciphertext)?;
    decrypt_aes256_gcm_bytes_with_aad(
        data_key,
        &nonce,
        &ciphertext,
        principal_root_object_aad(&envelope).as_bytes(),
    )
}

/// Opens a declared object without following a final symlink and requires a
/// regular file. Returns the file and its length at open. `O_NONBLOCK` keeps
/// a FIFO swapped in after the walk from blocking the open while the caller
/// holds its locks (#450 L8); it does not change reads of a regular file.
#[cfg(unix)]
pub(crate) fn open_principal_root_object_file(path: &Path) -> anyhow::Result<(File, u64)> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options
        .open(path)
        .with_context(|| format!("failed to read {path:?}"))?;
    let metadata = file
        .metadata()
        .with_context(|| format!("failed to inspect {path:?}"))?;
    if !metadata.is_file() {
        anyhow::bail!("principal-root object must be a regular file");
    }
    Ok((file, metadata.len()))
}

#[cfg(not(unix))]
pub(crate) fn open_principal_root_object_file(_path: &Path) -> anyhow::Result<(File, u64)> {
    Err(unsupported_on_this_platform())
}

pub fn write_principal_root_object(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
    plaintext: &[u8],
) -> anyhow::Result<()> {
    #[cfg(test)]
    principal_object_io::record_write(data_dir, path);
    write_principal_root_object_inner(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
        path,
        plaintext,
        PrincipalRootObjectWriteOptions {
            require_protection: false,
            create_only: None,
            precondition: None,
            create_owner_only_parent: false,
            kept_elsewhere: false,
        },
    )
}

/// Every held-root write passes through here. The root decides where the
/// person's stored record is kept, so a write on a Runtime that does not hold
/// the record, and holds no protection for the object, is refused.
fn write_held_root_object(
    data_dir: &Path,
    resolved: &ResolvedPrincipalRoot,
    object_uri: &str,
    path: &Path,
    plaintext: &[u8],
    mut options: PrincipalRootObjectWriteOptions<'_>,
) -> anyhow::Result<()> {
    let (principal_id, root) = resolved.guard_object(data_dir, object_uri, path)?;
    options.kept_elsewhere = resolved.record_kept_in_another_store(data_dir);
    let _guard = principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    write_principal_root_object_locked_unchecked(
        data_dir,
        principal_id,
        root,
        object_uri,
        path,
        plaintext,
        options,
    )
}

pub(crate) fn write_principal_root_object_resolved(
    data_dir: &Path,
    resolved: &ResolvedPrincipalRoot,
    object_uri: &str,
    path: &Path,
    plaintext: &[u8],
) -> anyhow::Result<()> {
    #[cfg(test)]
    principal_object_io::record_write(data_dir, path);
    write_held_root_object(
        data_dir,
        resolved,
        object_uri,
        path,
        plaintext,
        PrincipalRootObjectWriteOptions {
            require_protection: false,
            create_only: None,
            precondition: None,
            create_owner_only_parent: true,
            kept_elsewhere: false,
        },
    )
}

pub(crate) fn create_principal_root_object(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
    plaintext: &[u8],
    note: crate::object_store::NoteOfNew<'_>,
) -> anyhow::Result<()> {
    // Create does not read the existing bytes. Tests still record the write:
    // this path does not go through `write_principal_root_object`.
    #[cfg(test)]
    principal_object_io::record_write(data_dir, path);
    PrincipalRootObjectMutation::acquire(data_dir)?.create_noted(
        principal_id,
        localhost_root,
        object_uri,
        path,
        plaintext,
        note,
    )
}

pub(crate) fn write_protected_principal_root_object(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
    plaintext: &[u8],
) -> anyhow::Result<()> {
    write_principal_root_object_inner(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
        path,
        plaintext,
        PrincipalRootObjectWriteOptions {
            require_protection: true,
            create_only: None,
            precondition: None,
            create_owner_only_parent: false,
            kept_elsewhere: false,
        },
    )
}

pub(crate) fn write_protected_principal_root_object_resolved(
    data_dir: &Path,
    resolved: &ResolvedPrincipalRoot,
    object_uri: &str,
    path: &Path,
    plaintext: &[u8],
) -> anyhow::Result<()> {
    #[cfg(test)]
    principal_object_io::record_write(data_dir, path);
    write_held_root_object(
        data_dir,
        resolved,
        object_uri,
        path,
        plaintext,
        PrincipalRootObjectWriteOptions {
            require_protection: true,
            create_only: None,
            precondition: None,
            create_owner_only_parent: false,
            kept_elsewhere: false,
        },
    )
}

pub(crate) enum PrincipalRootObjectPrecondition<'a> {
    Absent,
    Revision(&'a str),
}

#[derive(Debug)]
pub(crate) struct PrincipalRootObjectWriteConflict;

impl std::fmt::Display for PrincipalRootObjectWriteConflict {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("principal-root object write precondition failed")
    }
}

impl std::error::Error for PrincipalRootObjectWriteConflict {}

/// A held-root write refused because the person's stored record is kept in
/// another Runtime's store and this Runtime holds no protection for the
/// object. The write creates nothing. Also answered for a principal whose
/// root is protected by the Runtime whose sign-in state this Runtime verifies
/// launches against (a child Runtime serving a parent's person), while this
/// Runtime holds no protection record for that root: the save is left to the
/// Runtime that holds the protection.
#[derive(Debug)]
pub(crate) struct ProtectedRecordKeptElsewhere;

impl std::fmt::Display for ProtectedRecordKeptElsewhere {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("protected record is kept only on the Runtime this person signed in on")
    }
}

impl std::error::Error for ProtectedRecordKeptElsewhere {}

pub(crate) fn principal_root_object_revision(
    principal_id: &str,
    object_uri: &str,
    plaintext: &[u8],
) -> String {
    let mut digest = Sha256::new();
    digest.update(principal_id.as_bytes());
    digest.update([0]);
    digest.update(object_uri.as_bytes());
    digest.update([0]);
    digest.update(plaintext);
    format!("\"{}\"", hex::encode(digest.finalize()))
}

pub(crate) fn write_principal_root_object_if_revision(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
    plaintext: &[u8],
    precondition: PrincipalRootObjectPrecondition<'_>,
) -> anyhow::Result<()> {
    write_principal_root_object_inner(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
        path,
        plaintext,
        PrincipalRootObjectWriteOptions {
            require_protection: false,
            create_only: precondition.creates(),
            precondition: Some(precondition),
            create_owner_only_parent: false,
            kept_elsewhere: false,
        },
    )
}

pub(crate) fn write_principal_root_object_if_revision_resolved(
    data_dir: &Path,
    resolved: &ResolvedPrincipalRoot,
    object_uri: &str,
    path: &Path,
    plaintext: &[u8],
    precondition: PrincipalRootObjectPrecondition<'_>,
) -> anyhow::Result<()> {
    #[cfg(test)]
    principal_object_io::record_write(data_dir, path);
    write_held_root_object(
        data_dir,
        resolved,
        object_uri,
        path,
        plaintext,
        PrincipalRootObjectWriteOptions {
            require_protection: false,
            create_only: precondition.creates(),
            precondition: Some(precondition),
            create_owner_only_parent: false,
            kept_elsewhere: false,
        },
    )
}

/// Read the launch Runtime's protection while the caller holds its lifecycle
/// lock through the object commit. An unreadable state refuses the save.
fn principal_root_protected_elsewhere(
    launch_auth_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> bool {
    let read = || -> anyhow::Result<bool> {
        let Some((bytes, _)) = read_auth_state_bytes(launch_auth_dir)? else {
            return Ok(false);
        };
        Ok(parse_auth_state(launch_auth_dir, &bytes)?
            .principal_root_protections
            .iter()
            .any(|stored| {
                stored.principal_id == principal_id && stored.localhost_root == localhost_root
            }))
    };
    read().unwrap_or(true)
}

struct PrincipalRootObjectWriteOptions<'a> {
    require_protection: bool,
    create_only: Option<crate::object_store::BeforeItsName<'a>>,
    precondition: Option<PrincipalRootObjectPrecondition<'a>>,
    /// Set only by the plain held-root write. After every check and the
    /// protection decision, make the file's parent folder owner-only: create
    /// it, or narrow an existing folder this process owns. Without this
    /// option the atomic write still creates a missing parent, with default
    /// permissions. The option sets the folder's permissions; it does not
    /// decide whether the folder exists.
    create_owner_only_parent: bool,
    /// Set only by `write_held_root_object`, from the root it writes for.
    /// True when the person's stored record is kept in another store; the
    /// write then refuses unless this Runtime holds protection.
    kept_elsewhere: bool,
}

/// Internal access to a group of local object operations under the existing mutation lock.
pub(crate) struct PrincipalRootObjectMutation<'a> {
    data_dir: &'a Path,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl<'a> PrincipalRootObjectMutation<'a> {
    pub(crate) fn acquire(data_dir: &'a Path) -> anyhow::Result<Self> {
        Ok(Self {
            data_dir,
            _guard: principal_root_object_mutation_lock(data_dir)
                .lock()
                .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?,
        })
    }

    pub(crate) fn data_dir(&self) -> &Path {
        self.data_dir
    }

    pub(crate) fn read(
        &self,
        principal_id: &str,
        localhost_root: &str,
        object_uri: &str,
        path: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        validate_principal_root_object_binding_in_state(
            self.data_dir,
            principal_id,
            localhost_root,
            object_uri,
        )?;
        validate_principal_root_object_path(self.data_dir, object_uri, path)?;
        read_principal_root_object_locked(
            self.data_dir,
            principal_id,
            localhost_root,
            object_uri,
            path,
        )
    }

    pub(crate) fn write(
        &self,
        principal_id: &str,
        localhost_root: &str,
        object_uri: &str,
        path: &Path,
        plaintext: &[u8],
    ) -> anyhow::Result<()> {
        write_principal_root_object_locked(
            self.data_dir,
            principal_id,
            localhost_root,
            object_uri,
            path,
            plaintext,
            PrincipalRootObjectWriteOptions {
                require_protection: false,
                create_only: None,
                precondition: None,
                create_owner_only_parent: false,
                kept_elsewhere: false,
            },
        )
    }

    pub(crate) fn atomic_file(&self, path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
        atomic_write(path, bytes)
    }
}

fn write_principal_root_object_inner(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
    plaintext: &[u8],
    options: PrincipalRootObjectWriteOptions<'_>,
) -> anyhow::Result<()> {
    validate_principal_root_object_binding_in_state(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
    )?;
    validate_principal_root_object_path(data_dir, object_uri, path)?;
    let _guard = principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    write_principal_root_object_locked(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
        path,
        plaintext,
        options,
    )
}

fn write_principal_root_object_locked(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    path: &Path,
    plaintext: &[u8],
    options: PrincipalRootObjectWriteOptions<'_>,
) -> anyhow::Result<()> {
    validate_principal_root_object_binding_in_state(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
    )?;
    validate_principal_root_object_path(data_dir, object_uri, path)?;
    write_principal_root_object_locked_unchecked(
        data_dir,
        principal_id,
        localhost_root,
        object_uri,
        path,
        plaintext,
        options,
    )
}

pub(crate) fn recovery_archive_from_kit(
    data_dir: &Path,
    kit: &RecoveryKitV1,
) -> anyhow::Result<PrincipalRootRecoveryArchiveV1> {
    let archive_key = load_or_create_recovery_archive_key(data_dir)?;
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let bytes = zeroize::Zeroizing::new(serde_json::to_vec(kit)?);
    Ok(PrincipalRootRecoveryArchiveV1 {
        cipher: kit.crypto.cipher.clone(),
        nonce: b64_url(&nonce),
        encrypted_recovery_kit: encrypt_aes256_gcm_bytes(archive_key.as_ref(), &nonce, &bytes)?,
        created_at: kit.created_at,
    })
}

pub(crate) fn recovery_kit_from_archive(
    data_dir: &Path,
    archive: &PrincipalRootRecoveryArchiveV1,
) -> anyhow::Result<RecoveryKitV1> {
    if archive.cipher != DEFAULT_PRINCIPAL_ROOT_CIPHER {
        anyhow::bail!("unsupported recovery kit archive cipher");
    }
    let archive_key = reads::load_existing_recovery_archive_key(data_dir)?;
    let nonce = b64_url_decode(&archive.nonce)?;
    if nonce.len() != 12 {
        anyhow::bail!("recovery kit archive nonce must be 12 bytes");
    }
    let ciphertext = b64_url_decode(&archive.encrypted_recovery_kit)?;
    let plaintext = decrypt_aes256_gcm_bytes(&archive_key[..], &nonce, &ciphertext)?;
    serde_json::from_slice(&plaintext).map_err(Into::into)
}

pub(crate) fn verify_recovery_kit_material(kit: &RecoveryKitV1) -> anyhow::Result<SecretKey32> {
    elastos_runtime::auth::validate_recovery_kit(kit).map_err(anyhow::Error::msg)?;
    let data_key = recovery_kit_data_key(kit)?;
    let descriptor = decrypt_root_descriptor(kit, &data_key[..])?;
    if descriptor.get("schema").and_then(Value::as_str) != Some(RECOVERY_DESCRIPTOR_SCHEMA)
        || descriptor.get("principal_id").and_then(Value::as_str) != Some(kit.principal_id.as_str())
        || descriptor.get("localhost_root").and_then(Value::as_str)
            != Some(kit.localhost_root.as_str())
        || descriptor.get("data_key_id").and_then(Value::as_str) != Some(kit.data_key_id.as_str())
    {
        anyhow::bail!("recovery kit root descriptor binding mismatch");
    }
    Ok(data_key)
}

pub(crate) fn recovery_kit_data_key(kit: &RecoveryKitV1) -> anyhow::Result<SecretKey32> {
    let salt = b64_url_decode(&kit.salt)?;
    let nonce = b64_url_decode(&kit.nonce)?;
    if salt.len() != 32 {
        anyhow::bail!("recovery kit salt must be 32 bytes");
    }
    if nonce.len() != 12 {
        anyhow::bail!("recovery kit nonce must be 12 bytes");
    }
    let wrapping_key = derive_recovery_wrapping_key(
        &kit.recovery_phrase,
        &salt,
        &kit.principal_id,
        &kit.localhost_root,
    )?;
    let wrapped_data_key = b64_url_decode(&kit.wrapped_data_key)?;
    let raw = decrypt_aes256_gcm_bytes(&wrapping_key[..], &nonce, &wrapped_data_key)?;
    let key = SecretKey32::from_slice(&raw, "recovered principal data key must be 32 bytes")?;
    if principal_data_key_id(&key[..]) != kit.data_key_id {
        anyhow::bail!("recovery kit data key binding mismatch");
    }
    Ok(key)
}

pub(crate) fn derive_recovery_wrapping_key(
    recovery_phrase: &str,
    salt: &[u8],
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<SecretKey32> {
    let hk = Hkdf::<Sha256>::new(Some(salt), recovery_phrase.as_bytes());
    let mut key = zeroize::Zeroizing::new([0u8; 32]);
    let info = format!("elastos:root-recovery:v1:{principal_id}:{localhost_root}");
    hk.expand(info.as_bytes(), key.as_mut_slice())
        .map_err(|_| anyhow!("recovery key derivation failed"))?;
    Ok(SecretKey32::from_zeroizing(key))
}

pub(crate) fn encrypt_aes256_gcm_bytes(
    key: &[u8],
    nonce: &[u8],
    plaintext: &[u8],
) -> anyhow::Result<String> {
    encrypt_aes256_gcm_bytes_with_aad(key, nonce, plaintext, &[])
}

pub(crate) fn decrypt_aes256_gcm_bytes(
    key: &[u8],
    nonce: &[u8],
    ciphertext: &[u8],
) -> anyhow::Result<zeroize::Zeroizing<Vec<u8>>> {
    decrypt_aes256_gcm_bytes_with_aad(key, nonce, ciphertext, &[])
}

pub(crate) fn principal_data_key_id(data_key: &[u8]) -> String {
    format!("pdek:{}", hex::encode(&Sha256::digest(data_key)[..16]))
}

pub(crate) fn b64_url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

pub(crate) fn b64_url_decode(value: &str) -> anyhow::Result<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(value)
        .map_err(Into::into)
}

pub fn active_passkey_principal_count(data_dir: &Path) -> anyhow::Result<usize> {
    Ok(active_passkey_principals(data_dir)?.len())
}

pub fn active_admin_passkey_principal_count(data_dir: &Path) -> anyhow::Result<usize> {
    Ok(active_passkey_principals(data_dir)?
        .into_iter()
        .filter(is_admin)
        .count())
}

pub fn set_guest_registration_enabled(
    data_dir: &Path,
    enabled: bool,
    updated_at: u64,
) -> anyhow::Result<bool> {
    set_guest_registration_enabled_approved(data_dir, enabled, updated_at, || Ok(()))
}

pub(crate) fn set_guest_registration_enabled_approved(
    data_dir: &Path,
    enabled: bool,
    updated_at: u64,
    approve: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<bool> {
    let reason = if enabled {
        "guest passkey registration enabled"
    } else {
        "guest passkey registration disabled"
    };
    let event = sign_audit_event(
        data_dir,
        RuntimeAuditEventV1 {
            schema: RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: format!(
                "audit:guest-registration:{updated_at}:{}",
                if enabled { "enabled" } else { "disabled" }
            ),
            event_type: "auth.guest_registration.updated".to_string(),
            principal_id: None,
            proof_binding_id: None,
            session_id: None,
            challenge_id: None,
            capsule_id: None,
            result: "ok".to_string(),
            reason: reason.to_string(),
            occurred_at: updated_at,
            signer_did: None,
            signature: None,
        },
    )?;
    mutate_auth_state(data_dir, |state| {
        approve()?;
        state.guest_registration_enabled = enabled;
        push_audit_event(data_dir, state, event)?;
        Ok(enabled)
    })
}

pub fn is_admin(record: &PrincipalRecord) -> bool {
    record.role == RuntimePrincipalRole::Admin
}

pub fn ensure_proof_binding_not_revoked(record: &PrincipalRecord) -> anyhow::Result<()> {
    if record
        .proof_binding
        .passkey
        .as_ref()
        .and_then(|passkey| passkey.revoked_at)
        .is_some()
    {
        anyhow::bail!("passkey proof binding revoked");
    }
    Ok(())
}

fn revoke_binding_in_state(
    state: &mut AuthState,
    proof_binding_id: &str,
    revoked_at: u64,
) -> anyhow::Result<PrincipalRecord> {
    let principal = state
        .principals
        .iter_mut()
        .find(|principal| principal.proof_binding_id == proof_binding_id)
        .ok_or_else(|| anyhow!("passkey proof binding not found"))?;
    let Some(passkey) = principal.proof_binding.passkey.as_mut() else {
        anyhow::bail!("proof binding is not a passkey");
    };
    passkey.revoked_at = Some(revoked_at);
    principal.updated_at = revoked_at;
    let record = principal.clone();
    for stored in &mut state.sessions {
        if stored.grant.proof_binding_id == proof_binding_id {
            stored.revoked_at = Some(revoked_at);
        }
    }
    Ok(record)
}

/// Unchecked revocation for test fixtures; requests use
/// `revoke_passkey_for_actor`.
#[cfg(test)]
pub fn revoke_passkey_binding(
    data_dir: &Path,
    proof_binding_id: &str,
    revoked_at: u64,
) -> anyhow::Result<PrincipalRecord> {
    mutate_auth_state(data_dir, |state| {
        revoke_binding_in_state(state, proof_binding_id, revoked_at)
    })
}

pub(crate) fn active_passkey(principal: &PrincipalRecord) -> bool {
    principal
        .proof_binding
        .passkey
        .as_ref()
        .is_some_and(|passkey| passkey.revoked_at.is_none())
}

fn is_active_admin(principal: &PrincipalRecord) -> bool {
    is_admin(principal) && active_passkey(principal)
}

#[derive(Debug)]
pub(crate) struct LastAdminPasskeyRemovalDenied;

impl std::fmt::Display for LastAdminPasskeyRemovalDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Add another admin passkey before removing this one.")
    }
}

impl std::error::Error for LastAdminPasskeyRemovalDenied {}

#[derive(Debug)]
pub(crate) struct LastAccountMethodRemovalDenied;
impl std::fmt::Display for LastAccountMethodRemovalDenied {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Keep a passkey on this account, or choose Remove account.")
    }
}
impl std::error::Error for LastAccountMethodRemovalDenied {}
#[derive(Clone, Copy)]
pub(crate) struct PasskeyRemovalTarget<'a> {
    pub proof_binding_id: &'a str,
    pub account_id: &'a str,
    pub remove_account: bool,
}

/// Ordinary method removal preserves a passkey on the account. Account removal
/// has a distinct, passkey-approved intent and preserves another Home Admin.
pub fn revoke_passkey_for_actor(
    data_dir: &Path,
    actor_principal_id: &str,
    actor_proof_binding_id: &str,
    proof_binding_id: &str,
    revoked_at: u64,
) -> anyhow::Result<PrincipalRecord> {
    let target = load_principal_for_proof_binding(data_dir, proof_binding_id)?;
    revoke_passkey_for_actor_approved(
        data_dir,
        actor_principal_id,
        actor_proof_binding_id,
        PasskeyRemovalTarget {
            proof_binding_id,
            account_id: &target.principal_id,
            remove_account: false,
        },
        revoked_at,
        || Ok(()),
    )
}
pub(crate) fn revoke_passkey_for_actor_approved(
    data_dir: &Path,
    actor_principal_id: &str,
    actor_proof_binding_id: &str,
    request: PasskeyRemovalTarget<'_>,
    revoked_at: u64,
    approve: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<PrincipalRecord> {
    mutate_auth_state(data_dir, |state| {
        let actor = state
            .principals
            .iter()
            .find(|p| {
                p.proof_binding_id == actor_proof_binding_id && p.principal_id == actor_principal_id
            })
            .ok_or_else(|| anyhow!("auth session principal mismatch"))?;
        ensure_proof_binding_not_revoked(actor)?;
        let target = state
            .principals
            .iter()
            .find(|p| p.proof_binding_id == request.proof_binding_id)
            .cloned()
            .ok_or_else(|| anyhow!("passkey proof binding not found"))?;
        anyhow::ensure!(
            target.principal_id == request.account_id,
            "account removal target changed"
        );
        anyhow::ensure!(
            actor.principal_id == target.principal_id || actor.role == RuntimePrincipalRole::Admin,
            "admin passkey required to remove another account's method"
        );
        anyhow::ensure!(
            target.proof_binding.passkey.is_some(),
            "proof binding is not a passkey"
        );
        if !active_passkey(&target) && !request.remove_account {
            return Ok(target);
        }
        let remaining_admin = state.principals.iter().any(|p| {
            is_active_admin(p)
                && if request.remove_account {
                    p.principal_id != target.principal_id
                } else {
                    p.proof_binding_id != request.proof_binding_id
                }
        });
        if target.role == RuntimePrincipalRole::Admin && !remaining_admin {
            return Err(LastAdminPasskeyRemovalDenied.into());
        }
        if !request.remove_account && !reads::another_passkey(state, request.proof_binding_id) {
            return Err(LastAccountMethodRemovalDenied.into());
        }
        approve()?;
        if request.remove_account {
            let ids: Vec<_> = state
                .principals
                .iter()
                .filter(|p| {
                    p.principal_id == target.principal_id && p.proof_binding.passkey.is_some()
                })
                .map(|p| p.proof_binding_id.clone())
                .collect();
            for id in ids {
                revoke_binding_in_state(state, &id, revoked_at)?;
            }
            state
                .principals
                .iter()
                .find(|p| p.proof_binding_id == request.proof_binding_id)
                .cloned()
                .ok_or_else(|| anyhow!("account removal target unavailable"))
        } else {
            revoke_binding_in_state(state, request.proof_binding_id, revoked_at)
        }
    })
}

/// A role belongs to the account, not to one of its passkeys: every passkey
/// of the same principal gets the new role together.
fn set_account_role(
    state: &mut AuthState,
    index: usize,
    role: RuntimePrincipalRole,
    updated_at: u64,
) -> PrincipalRecord {
    let principal_id = state.principals[index].principal_id.clone();
    for principal in &mut state.principals {
        if principal.principal_id == principal_id {
            principal.role = role;
            principal.updated_at = updated_at;
        }
    }
    state.principals[index].clone()
}

fn active_passkey_role_target(state: &AuthState, proof_binding_id: &str) -> anyhow::Result<usize> {
    let index = state
        .principals
        .iter()
        .position(|principal| principal.proof_binding_id == proof_binding_id)
        .ok_or_else(|| anyhow!("passkey proof binding not found"))?;
    let target = &state.principals[index];
    ensure_proof_binding_not_revoked(target)?;
    if target.proof_binding.passkey.is_none() {
        anyhow::bail!("proof binding is not a passkey");
    }
    Ok(index)
}

pub fn promote_passkey_to_admin(
    data_dir: &Path,
    proof_binding_id: &str,
    updated_at: u64,
) -> anyhow::Result<PrincipalRecord> {
    promote_passkey_to_admin_approved(data_dir, proof_binding_id, updated_at, || Ok(()))
}

pub(crate) fn promote_passkey_to_admin_approved(
    data_dir: &Path,
    proof_binding_id: &str,
    updated_at: u64,
    approve: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<PrincipalRecord> {
    mutate_auth_state(data_dir, |state| {
        approve()?;
        let index = active_passkey_role_target(state, proof_binding_id)?;
        if state.principals[index].role == RuntimePrincipalRole::Admin {
            anyhow::bail!("passkey is already admin");
        }
        Ok(set_account_role(
            state,
            index,
            RuntimePrincipalRole::Admin,
            updated_at,
        ))
    })
}

/// Tests only: the built server demotes through
/// `demote_passkey_to_guest_approved`, reached only from the agent stop.
#[cfg(test)]
pub(crate) fn demote_passkey_to_guest(
    data_dir: &Path,
    proof_binding_id: &str,
    updated_at: u64,
) -> anyhow::Result<PrincipalRecord> {
    demote_passkey_to_guest_approved(data_dir, proof_binding_id, updated_at, || Ok(()))
}

pub(crate) fn demote_passkey_to_guest_approved(
    data_dir: &Path,
    proof_binding_id: &str,
    updated_at: u64,
    approve: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<PrincipalRecord> {
    mutate_auth_state(data_dir, |state| {
        approve()?;
        let index = active_passkey_role_target(state, proof_binding_id)?;
        let target = &state.principals[index];
        if target.role != RuntimePrincipalRole::Admin {
            anyhow::bail!("passkey is already guest");
        }
        // Another account must keep an active admin passkey.
        if !state.principals.iter().any(|principal| {
            principal.principal_id != target.principal_id
                && principal.role == RuntimePrincipalRole::Admin
                && principal
                    .proof_binding
                    .passkey
                    .as_ref()
                    .is_some_and(|passkey| passkey.revoked_at.is_none())
        }) {
            anyhow::bail!("last admin passkey cannot be demoted");
        }
        Ok(set_account_role(
            state,
            index,
            RuntimePrincipalRole::Guest,
            updated_at,
        ))
    })
}

pub struct RecoveredRootReassignment {
    pub proof_binding_id: String,
    pub authorizing_session_id: String,
    pub authorizing_grant_id: String,
    pub expected_principal_id: String,
    pub expected_localhost_root: String,
    pub expected_role: RuntimePrincipalRole,
    pub recovered_principal_id: String,
    pub recovered_localhost_root: String,
    pub protection: PrincipalRootProtectionV1,
    /// Verified Kit; its archive is sealed inside the commit so a refusal
    /// leaves no new key material behind.
    pub kit: RecoveryKitV1,
    pub replacement_grant: AuthSessionGrantV1,
    pub signed_audit_event: RuntimeAuditEventV1,
    pub updated_at: u64,
    /// The account that is left stays open by another passkey of its person.
    pub another_passkey_stays: bool,
}

pub(crate) fn commit_recovered_root_reassignment(
    data_dir: &Path,
    activation: &PrincipalRootProtectionActivationGuard,
    reassignment: RecoveredRootReassignment,
) -> anyhow::Result<PrincipalRecord> {
    commit_recovered_root_reassignment_inner(data_dir, activation, reassignment, None)
}

pub(crate) fn commit_recovered_root_reassignment_with_creator_recovery_wraps(
    data_dir: &Path,
    activation: &PrincipalRootProtectionActivationGuard,
    reassignment: RecoveredRootReassignment,
    creator_recovery_wraps: crate::protected_content_runtime::PreparedCreatorRecoveryWraps,
) -> anyhow::Result<PrincipalRecord> {
    commit_recovered_root_reassignment_inner(
        data_dir,
        activation,
        reassignment,
        Some(creator_recovery_wraps),
    )
}

fn commit_recovered_root_reassignment_inner(
    data_dir: &Path,
    _activation: &PrincipalRootProtectionActivationGuard,
    reassignment: RecoveredRootReassignment,
    mut creator_recovery_wraps: Option<
        crate::protected_content_runtime::PreparedCreatorRecoveryWraps,
    >,
) -> anyhow::Result<PrincipalRecord> {
    let RecoveredRootReassignment {
        proof_binding_id,
        authorizing_session_id,
        authorizing_grant_id,
        expected_principal_id,
        expected_localhost_root,
        expected_role,
        recovered_principal_id,
        recovered_localhost_root,
        protection,
        kit,
        replacement_grant,
        signed_audit_event,
        updated_at,
        another_passkey_stays,
    } = reassignment;
    validate_sign_in_file_protection(&protection)?;
    if !recovered_localhost_root.starts_with("localhost://Users/") {
        anyhow::bail!("recovery kit requires a human root");
    }
    if protection.principal_id != recovered_principal_id
        || protection.localhost_root != recovered_localhost_root
        || protection.data_key_id != kit.data_key_id
    {
        anyhow::bail!("recovery protection does not match the recovered root");
    }
    validate_recovery_replacement_grant(
        &replacement_grant,
        &proof_binding_id,
        &recovered_principal_id,
        updated_at,
    )?;
    validate_recovery_reassignment_audit(
        &signed_audit_event,
        &proof_binding_id,
        &recovered_principal_id,
        &replacement_grant.session_id,
        updated_at,
    )?;
    let (_, runtime_did) = elastos_identity::load_or_create_did(data_dir)?;
    verify_audit_event_signature(&signed_audit_event, &runtime_did)?;

    let durable_grant_id = replacement_grant.grant_id.clone();
    let durable_session_id = replacement_grant.session_id.clone();
    let durable_proof_binding_id = proof_binding_id.clone();
    let durable_principal_id = recovered_principal_id.clone();
    let durable_localhost_root = recovered_localhost_root.clone();
    let durable_data_key_id = protection.data_key_id.clone();
    let mut creator_recovery_wrap_reservation = None;
    let (result, durable_reassignment) = mutate_auth_state_with_commit_probe(
        data_dir,
        |state| {
            normalize_principal_records(state);
            let stays = !another_passkey_stays || reads::another_passkey(state, &proof_binding_id);
            anyhow::ensure!(stays, LastAccountMethodRemovalDenied);
            let authorizing_principal = state
                .principals
                .iter()
                .find(|principal| principal.proof_binding_id == proof_binding_id)
                .ok_or_else(|| anyhow!("passkey proof binding not found"))?;
            if authorizing_principal.principal_id != expected_principal_id
                || authorizing_principal.localhost_root != expected_localhost_root
                || authorizing_principal.role != expected_role
            {
                anyhow::bail!("recovery authorization changed before commit");
            }
            let authorization_is_active = state.sessions.iter().any(|stored| {
                stored.revoked_at.is_none()
                    && stored.grant.session_id == authorizing_session_id
                    && stored.grant.grant_id == authorizing_grant_id
                    && stored.grant.proof_binding_id == proof_binding_id
                    && stored.grant.principal_id == expected_principal_id
                    && stored.grant.expires_at > now_ts()
            });
            if !authorization_is_active {
                anyhow::bail!("recovery authorization is no longer active");
            }
            ensure_recovered_root_reassignable_in_state(
                state,
                &proof_binding_id,
                &recovered_principal_id,
                &recovered_localhost_root,
                &protection.data_key_id,
            )?;
            if state.sessions.iter().any(|stored| {
                stored.grant.session_id == replacement_grant.session_id
                    || stored.grant.grant_id == replacement_grant.grant_id
            }) {
                anyhow::bail!("replacement recovery session collides with existing auth state");
            }
            if let Some(prepared) = creator_recovery_wraps.take() {
                creator_recovery_wrap_reservation = Some(
                    crate::protected_content_runtime::reserve_prepared_creator_recovery_wraps(
                        data_dir, prepared,
                    )?,
                );
            }

            let removed_proof_binding_ids = state
                .principals
                .iter()
                .filter(|principal| {
                    principal.proof_binding_id != proof_binding_id
                        && (principal.principal_id == recovered_principal_id
                            || principal.localhost_root == recovered_localhost_root)
                })
                .map(|principal| principal.proof_binding_id.clone())
                .collect::<Vec<_>>();
            // The recovered root keeps its authority: the importer becomes Admin if
            // it is one, or if a record it replaces is one with an active passkey. A
            // removed Admin counts only while this Home has no active Admin at all.
            let orphaned = !state.principals.iter().any(is_active_admin);
            let role = if state.principals.iter().any(|principal| {
                (is_active_admin(principal) || orphaned && is_admin(principal))
                    && (principal.proof_binding_id == proof_binding_id
                        || removed_proof_binding_ids.contains(&principal.proof_binding_id))
            }) {
                RuntimePrincipalRole::Admin
            } else {
                RuntimePrincipalRole::Guest
            };
            state.principals.retain(|principal| {
                principal.proof_binding_id == proof_binding_id
                    || (principal.principal_id != recovered_principal_id
                        && principal.localhost_root != recovered_localhost_root)
            });
            let principal = state
                .principals
                .iter_mut()
                .find(|principal| principal.proof_binding_id == proof_binding_id)
                .ok_or_else(|| {
                    anyhow!("passkey proof binding not found after reassignment cleanup")
                })?;
            principal.principal_id = recovered_principal_id;
            principal.localhost_root = recovered_localhost_root;
            principal.initial_profile_display_name = None;
            principal.role = role;
            principal.updated_at = updated_at;
            let record = principal.clone();
            for stored in &mut state.sessions {
                if stored.grant.proof_binding_id == proof_binding_id
                    || removed_proof_binding_ids.contains(&stored.grant.proof_binding_id)
                {
                    stored.revoked_at = Some(updated_at);
                }
            }
            state.sessions.push(StoredAuthSession {
                grant: replacement_grant,
                revoked_at: None,
            });
            #[cfg(test)]
            consume_recovery_reassignment_test_fault(
                data_dir,
                RecoveryReassignmentTestFault::AuditChainRejection,
            )?;
            push_audit_event(data_dir, state, signed_audit_event)?;
            install_imported_root_protection(data_dir, state, protection, &kit)?;
            Ok(record)
        },
        |state| {
            state.principals.iter().any(|principal| {
                principal.proof_binding_id == durable_proof_binding_id
                    && principal.principal_id == durable_principal_id
                    && principal.localhost_root == durable_localhost_root
            }) && state.sessions.iter().any(|stored| {
                stored.revoked_at.is_none()
                    && stored.grant.grant_id == durable_grant_id
                    && stored.grant.session_id == durable_session_id
                    && stored.grant.proof_binding_id == durable_proof_binding_id
                    && stored.grant.principal_id == durable_principal_id
                    && stored.grant.expires_at > now_ts()
            }) && state.principal_root_protections.iter().any(|stored| {
                stored.principal_id == durable_principal_id
                    && stored.localhost_root == durable_localhost_root
                    && stored.data_key_id == durable_data_key_id
            })
        },
    );
    finish_recovery_storage(
        result,
        durable_reassignment,
        creator_recovery_wrap_reservation,
    )
}

/// The archive is sealed last, so a refusal before it leaves no new key material.
fn install_imported_root_protection(
    data_dir: &Path,
    state: &mut AuthState,
    mut protection: PrincipalRootProtectionV1,
    kit: &RecoveryKitV1,
) -> anyhow::Result<()> {
    attach_recovery_archive(data_dir, &mut protection, kit)?;
    state.principal_root_protections.retain(|stored| {
        stored.principal_id != protection.principal_id
            || stored.localhost_root != protection.localhost_root
    });
    state.principal_root_protections.push(protection);
    Ok(())
}

/// An import into the current account commits its protection and success event
/// together. Sidecar conflicts are checked before either can change. The second
/// answer says whether the import is on disk, also when a later step failed.
pub(crate) fn commit_current_root_recovery(
    data_dir: &Path,
    _activation: &PrincipalRootProtectionActivationGuard,
    protection: PrincipalRootProtectionV1,
    kit: &RecoveryKitV1,
    wraps: Option<crate::protected_content_runtime::PreparedCreatorRecoveryWraps>,
    grant_id: &str,
    event: RuntimeAuditEventV1,
) -> (anyhow::Result<()>, bool) {
    let signed = match validate_sign_in_file_protection(&protection)
        .and_then(|()| sign_audit_event(data_dir, event))
    {
        Ok(signed) => signed,
        Err(error) => return (Err(error), false),
    };
    let signature = signed.signature.clone();
    let event_id = signed.event_id.clone();
    let mut reservation = None;
    let (result, durable_commit) = mutate_auth_state_with_commit_probe(
        data_dir,
        |state| {
            authorize_principal_protection(state, &protection.principal_id)?;
            ensure_users_ai_protection_owner(state, &protection)?;
            let active = state.sessions.iter().any(|stored| {
                let grant = &stored.grant;
                stored.revoked_at.is_none()
                    && grant.expires_at > now_ts()
                    && grant.grant_id == grant_id
                    && grant.principal_id == protection.principal_id
                    && Some(grant.proof_binding_id.as_str()) == signed.proof_binding_id.as_deref()
                    && Some(grant.session_id.as_str()) == signed.session_id.as_deref()
            });
            let bound = state.principals.iter().any(|principal| {
                principal.principal_id == protection.principal_id
                    && principal.localhost_root == protection.localhost_root
                    && Some(principal.proof_binding_id.as_str())
                        == signed.proof_binding_id.as_deref()
            });
            anyhow::ensure!(
                active && bound,
                "recovery authorization is no longer active"
            );
            if let Some(prepared) = wraps {
                reservation = Some(
                    crate::protected_content_runtime::reserve_prepared_creator_recovery_wraps(
                        data_dir, prepared,
                    )?,
                );
            }
            push_audit_event(data_dir, state, signed)?;
            install_imported_root_protection(data_dir, state, protection, kit)
        },
        |state| {
            state
                .audit
                .iter()
                .any(|event| event.event_id == event_id && event.signature == signature)
        },
    );
    let result = finish_recovery_storage(result, durable_commit, reservation);
    (result, durable_commit)
}

fn finish_recovery_storage<T>(
    result: anyhow::Result<T>,
    durable_commit: bool,
    creator_recovery_wrap_reservation: Option<
        crate::protected_content_runtime::CreatorRecoveryWrapReservation,
    >,
) -> anyhow::Result<T> {
    let sidecar_rollback_error = creator_recovery_wrap_reservation.and_then(|reservation| {
        if durable_commit {
            reservation.keep();
            None
        } else {
            reservation.rollback().err()
        }
    });
    match (result, sidecar_rollback_error) {
        (Err(error), Some(rollback_error)) => Err(anyhow!(
            "{error}; creator recovery wrap rollback failed: {rollback_error}"
        )),
        (result, None) => result,
        (Ok(_), Some(_)) => unreachable!("a durable recovery commit keeps its sidecars"),
    }
}

/// Seal the Kit using the unlocked Home's existing archive key.
pub(crate) fn attach_recovery_archive(
    data_dir: &Path,
    protection: &mut PrincipalRootProtectionV1,
    kit: &RecoveryKitV1,
) -> anyhow::Result<()> {
    let archive = recovery_archive_from_kit(data_dir, kit)?;
    protection
        .protectors
        .iter_mut()
        .find(|protector| protector.kind == PrincipalRootProtectorKind::RecoveryKit)
        .ok_or_else(|| anyhow!("candidate protection has no Recovery Kit protector"))?
        .archive = Some(archive);
    Ok(())
}

fn validate_recovery_replacement_grant(
    grant: &AuthSessionGrantV1,
    proof_binding_id: &str,
    recovered_principal_id: &str,
    updated_at: u64,
) -> anyhow::Result<()> {
    if grant.schema != AuthSessionGrantV1::SCHEMA
        || grant.principal_id != recovered_principal_id
        || grant.proof_binding_id != proof_binding_id
        || grant.issued_at != updated_at
        || grant.expires_at <= grant.issued_at
    {
        anyhow::bail!("invalid replacement recovery session grant");
    }
    for (label, value) in [
        ("grant_id", grant.grant_id.as_str()),
        ("session_id", grant.session_id.as_str()),
        ("principal_id", grant.principal_id.as_str()),
        ("proof_binding_id", grant.proof_binding_id.as_str()),
    ] {
        if value.is_empty()
            || value.len() > 256
            || value
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
        {
            anyhow::bail!("invalid replacement recovery {label}");
        }
    }
    if grant.apps.is_empty()
        || grant.apps.len() > 8
        || grant.apps.iter().any(|app| {
            app.is_empty()
                || app.len() > 128
                || app.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        })
    {
        anyhow::bail!("invalid replacement recovery session app scope");
    }
    let apps = grant.apps.iter().collect::<std::collections::BTreeSet<_>>();
    if apps.len() != grant.apps.len() {
        anyhow::bail!("replacement recovery session app scope contains duplicates");
    }
    Ok(())
}

fn validate_recovery_reassignment_audit(
    event: &RuntimeAuditEventV1,
    proof_binding_id: &str,
    recovered_principal_id: &str,
    replacement_session_id: &str,
    updated_at: u64,
) -> anyhow::Result<()> {
    if event.schema != RuntimeAuditEventV1::SCHEMA
        || event.event_type != "auth.recovery_kit.reassigned"
        || event.principal_id.as_deref() != Some(recovered_principal_id)
        || event.proof_binding_id.as_deref() != Some(proof_binding_id)
        || event.session_id.as_deref() != Some(replacement_session_id)
        || event.result != "ok"
        || event.occurred_at != updated_at
        || event.signer_did.as_deref().is_none_or(str::is_empty)
        || event.signature.as_deref().is_none_or(str::is_empty)
    {
        anyhow::bail!("invalid signed recovery reassignment audit event");
    }
    Ok(())
}

fn ensure_recovered_root_reassignable_in_state(
    state: &AuthState,
    proof_binding_id: &str,
    recovered_principal_id: &str,
    recovered_localhost_root: &str,
    recovered_data_key_id: &str,
) -> anyhow::Result<()> {
    authorize_principal_protection(state, recovered_principal_id)?;
    let current = state
        .principals
        .iter()
        .find(|principal| principal.proof_binding_id == proof_binding_id)
        .ok_or_else(|| anyhow!("passkey proof binding not found"))?;
    ensure_proof_binding_not_revoked(current)?;
    if current.proof_binding.passkey.is_none() {
        anyhow::bail!("proof binding is not a passkey");
    }
    // A Kit's material only proves itself. When this Home already knows the
    // recovered principal or root, the Kit must unwrap the same data key this
    // Home stored for it; otherwise anyone who knows a principal id could
    // fabricate a Kit and take over that principal's records.
    let known_here = state.principals.iter().any(|principal| {
        principal.proof_binding_id != proof_binding_id
            && (principal.principal_id == recovered_principal_id
                || principal.localhost_root == recovered_localhost_root)
    }) || state.principal_root_protections.iter().any(|stored| {
        stored.principal_id == recovered_principal_id
            || stored.localhost_root == recovered_localhost_root
    });
    if known_here
        && !state.principal_root_protections.iter().any(|stored| {
            stored.principal_id == recovered_principal_id
                && stored.localhost_root == recovered_localhost_root
                && stored.data_key_id == recovered_data_key_id
        })
    {
        anyhow::bail!(
            "recovery kit does not hold this Home's root key for the recovered principal"
        );
    }
    // An active Admin stays or hands its role to the importer. A Home without
    // one takes it from the replaced records (commit_recovered_root_reassignment).
    let admin_after = |principal: &PrincipalRecord| {
        is_active_admin(principal)
            || is_admin(principal)
                && (principal.principal_id == recovered_principal_id
                    || principal.localhost_root == recovered_localhost_root)
    };
    if !state.principals.iter().any(admin_after) {
        anyhow::bail!("recovery would leave this Home without an active admin passkey");
    }
    Ok(())
}

pub fn append_audit_event(data_dir: &Path, event: RuntimeAuditEventV1) -> anyhow::Result<()> {
    let event = sign_audit_event(data_dir, event)?;
    mutate_auth_state(data_dir, |state| push_audit_event(data_dir, state, event))
}

pub fn append_signed_full_recovery_outcome_audit_event(
    data_dir: &Path,
    event: RuntimeAuditEventV1,
) -> anyhow::Result<()> {
    verify_signed_full_recovery_outcome_audit_event(data_dir, &event)?;
    mutate_auth_state(data_dir, |state| {
        if let Some(existing) = state
            .audit
            .iter()
            .find(|existing| existing.event_id == event.event_id)
        {
            let same_outcome = existing.schema == event.schema
                && existing.event_type == event.event_type
                && existing.principal_id == event.principal_id
                && existing.proof_binding_id == event.proof_binding_id
                && existing.session_id == event.session_id
                && existing.challenge_id == event.challenge_id
                && existing.capsule_id == event.capsule_id
                && existing.result == event.result
                && existing.reason == event.reason
                && existing.signer_did == event.signer_did;
            anyhow::ensure!(same_outcome, "full recovery outcome audit id collision");
            return Ok(());
        }
        push_audit_event(data_dir, state, event)
    })
}

pub fn verify_signed_full_recovery_outcome_audit_event(
    data_dir: &Path,
    event: &RuntimeAuditEventV1,
) -> anyhow::Result<()> {
    let (_, runtime_did) = elastos_identity::load_or_create_did(data_dir)?;
    verify_audit_event_signature(event, &runtime_did)
}

pub fn find_signed_full_recovery_outcome_audit_event(
    data_dir: &Path,
    matches: impl Fn(&RuntimeAuditEventV1) -> bool,
) -> anyhow::Result<Option<RuntimeAuditEventV1>> {
    let event = load_auth_state(data_dir)?
        .audit
        .iter()
        .find(|event| matches(event))
        .cloned();
    if let Some(event) = event.as_ref() {
        verify_signed_full_recovery_outcome_audit_event(data_dir, event)?;
    }
    Ok(event)
}

pub fn sign_audit_event(
    data_dir: &Path,
    mut event: RuntimeAuditEventV1,
) -> anyhow::Result<RuntimeAuditEventV1> {
    let (signing_key, signer_did) = elastos_identity::load_or_create_did(data_dir)?;
    event.signer_did = Some(signer_did);
    event.signature = None;
    let bytes = serde_json::to_vec(&event)?;
    let (signature, _) =
        crate::crypto::domain_separated_sign(&signing_key, AUDIT_EVENT_DOMAIN, &bytes);
    event.signature = Some(signature);
    Ok(event)
}

fn push_audit_event(
    data_dir: &Path,
    state: &mut AuthState,
    event: RuntimeAuditEventV1,
) -> anyhow::Result<()> {
    ensure_audit_chain_state(data_dir, state)?;
    for event in owner_audit::lost(data_dir, state)?
        .into_iter()
        .chain([event])
    {
        for row in crate::agents::rows_to_append(data_dir, &state.audit, event)? {
            let link = sign_audit_chain_link(data_dir, state.audit_chain.last(), &row)?;
            state.audit.push(row);
            state.audit_chain.push(link);
        }
        owner_audit::retain_audit_tail(data_dir, state, AUDIT_RETENTION_LIMIT)?;
    }
    state.audit_chain_state = Some(sign_audit_chain_state(
        data_dir,
        state
            .audit_chain_state
            .as_ref()
            .map_or_else(now_ts, |chain_state| chain_state.activated_at),
        state.audit_chain.last(),
    )?);
    Ok(())
}

fn ensure_audit_chain_state(data_dir: &Path, state: &mut AuthState) -> anyhow::Result<()> {
    if state.audit_chain_state.is_some() {
        return Ok(());
    }
    if !state.audit.is_empty()
        || !state.audit_chain.is_empty()
        || state.audit_chain_anchor.is_some()
    {
        anyhow::bail!(
            "unchained audit history is unsupported; preserve and back up the existing data root, then use a fresh data root or restore a valid anchored audit chain"
        );
    }
    state.audit_chain_state = Some(sign_audit_chain_state(
        data_dir,
        now_ts(),
        state.audit_chain.last(),
    )?);
    Ok(())
}

fn sign_audit_chain_link(
    data_dir: &Path,
    previous: Option<&AuditChainLinkV1>,
    event: &RuntimeAuditEventV1,
) -> anyhow::Result<AuditChainLinkV1> {
    let sequence = previous.map_or(1, |link| link.sequence.saturating_add(1));
    let previous_hash = previous
        .map(|link| link.chain_hash.clone())
        .unwrap_or_else(|| AUDIT_CHAIN_GENESIS.to_string());
    let event_hash = format!(
        "sha256:{}",
        hex::encode(Sha256::digest(serde_json::to_vec(event)?))
    );
    let chain_hash = audit_chain_hash(sequence, &event.event_id, &previous_hash, &event_hash)?;
    let payload = audit_chain_signature_payload(
        sequence,
        &event.event_id,
        &previous_hash,
        &event_hash,
        &chain_hash,
    )?;
    let (signing_key, signer_did) = elastos_identity::load_or_create_did(data_dir)?;
    let (signature, _) =
        crate::crypto::domain_separated_sign(&signing_key, AUDIT_CHAIN_DOMAIN, &payload);
    Ok(AuditChainLinkV1 {
        schema: AUDIT_CHAIN_SCHEMA.to_string(),
        sequence,
        event_id: event.event_id.clone(),
        previous_hash,
        event_hash,
        chain_hash,
        signer_did,
        signature,
    })
}

fn audit_chain_hash(
    sequence: u64,
    event_id: &str,
    previous_hash: &str,
    event_hash: &str,
) -> anyhow::Result<String> {
    let bytes = serde_json::to_vec(&serde_json::json!({
        "schema": AUDIT_CHAIN_SCHEMA,
        "sequence": sequence,
        "event_id": event_id,
        "previous_hash": previous_hash,
        "event_hash": event_hash,
    }))?;
    Ok(format!("sha256:{}", hex::encode(Sha256::digest(bytes))))
}

fn audit_chain_signature_payload(
    sequence: u64,
    event_id: &str,
    previous_hash: &str,
    event_hash: &str,
    chain_hash: &str,
) -> anyhow::Result<Vec<u8>> {
    Ok(serde_json::to_vec(&serde_json::json!({
        "schema": AUDIT_CHAIN_SCHEMA,
        "sequence": sequence,
        "event_id": event_id,
        "previous_hash": previous_hash,
        "event_hash": event_hash,
        "chain_hash": chain_hash,
    }))?)
}

fn sign_audit_chain_state(
    data_dir: &Path,
    activated_at: u64,
    head: Option<&AuditChainLinkV1>,
) -> anyhow::Result<AuditChainStateV1> {
    let head_sequence = head.map_or(0, |link| link.sequence);
    let head_hash = head
        .map(|link| link.chain_hash.clone())
        .unwrap_or_else(|| AUDIT_CHAIN_GENESIS.to_string());
    let payload = audit_chain_state_payload(activated_at, head_sequence, &head_hash)?;
    let (signing_key, signer_did) = elastos_identity::load_or_create_did(data_dir)?;
    let (signature, _) =
        crate::crypto::domain_separated_sign(&signing_key, AUDIT_CHAIN_STATE_DOMAIN, &payload);
    Ok(AuditChainStateV1 {
        schema: AUDIT_CHAIN_STATE_SCHEMA.to_string(),
        activated_at,
        head_sequence,
        head_hash,
        signer_did,
        signature,
    })
}

fn audit_chain_state_payload(
    activated_at: u64,
    head_sequence: u64,
    head_hash: &str,
) -> anyhow::Result<Vec<u8>> {
    Ok(serde_json::to_vec(&serde_json::json!({
        "schema": AUDIT_CHAIN_STATE_SCHEMA,
        "activated_at": activated_at,
        "head_sequence": head_sequence,
        "head_hash": head_hash,
    }))?)
}

fn sign_audit_chain_anchor(
    data_dir: &Path,
    sequence: u64,
    chain_hash: &str,
) -> anyhow::Result<AuditChainAnchorV1> {
    let payload = audit_chain_anchor_payload(sequence, chain_hash)?;
    let (signing_key, signer_did) = elastos_identity::load_or_create_did(data_dir)?;
    let (signature, _) =
        crate::crypto::domain_separated_sign(&signing_key, AUDIT_CHAIN_ANCHOR_DOMAIN, &payload);
    Ok(AuditChainAnchorV1 {
        schema: AUDIT_CHAIN_ANCHOR_SCHEMA.to_string(),
        sequence,
        chain_hash: chain_hash.to_string(),
        signer_did,
        signature,
    })
}

fn audit_chain_anchor_payload(sequence: u64, chain_hash: &str) -> anyhow::Result<Vec<u8>> {
    Ok(serde_json::to_vec(&serde_json::json!({
        "schema": AUDIT_CHAIN_ANCHOR_SCHEMA,
        "sequence": sequence,
        "chain_hash": chain_hash,
    }))?)
}

fn verify_audit_event_signature(
    event: &RuntimeAuditEventV1,
    expected_runtime_did: &str,
) -> anyhow::Result<()> {
    if event.schema != RuntimeAuditEventV1::SCHEMA {
        anyhow::bail!("unsupported audit event schema");
    }
    let signer_did = event
        .signer_did
        .as_deref()
        .ok_or_else(|| anyhow!("audit event is missing its signer DID"))?;
    if signer_did != expected_runtime_did {
        anyhow::bail!("audit event signer is not the Runtime identity");
    }
    let signature = event
        .signature
        .as_deref()
        .ok_or_else(|| anyhow!("audit event is missing its signature"))?;
    let mut unsigned = event.clone();
    unsigned.signature = None;
    crate::crypto::verify_domain_separated_signature(
        expected_runtime_did,
        AUDIT_EVENT_DOMAIN,
        &serde_json::to_vec(&unsigned)?,
        signature,
    )
    .context("audit event signature is invalid")
}

fn require_runtime_audit_signer(
    actual: &str,
    expected_runtime_did: &str,
    artifact: &str,
) -> anyhow::Result<()> {
    if actual != expected_runtime_did {
        anyhow::bail!("{artifact} signer is not the Runtime identity");
    }
    Ok(())
}

fn verify_audit_chain(data_dir: &Path, state: &AuthState) -> anyhow::Result<()> {
    #[cfg(test)]
    record_verify_audit_chain_call(data_dir);
    verify_audit_chain_from(data_dir, state, None)
}

fn verify_audit_chain_from(
    data_dir: &Path,
    state: &AuthState,
    baseline: Option<&AuditBaseline>,
) -> anyhow::Result<()> {
    let device_key_identity = observe_runtime_device_key_file_identity(data_dir)?;
    let baseline = baseline.filter(|baseline| baseline.device_key_identity == device_key_identity);
    let trusted_prefix = baseline.map_or(0, |baseline| baseline.trusted_prefix(state));
    if state.audit.is_empty()
        && state.audit_chain.is_empty()
        && state.audit_chain_state.is_none()
        && state.audit_chain_anchor.is_none()
    {
        return Ok(());
    }
    let (_, expected_runtime_did) = elastos_identity::load_authority_did(data_dir)?;
    if let Some(chain_state) = state.audit_chain_state.as_ref() {
        if chain_state.schema != AUDIT_CHAIN_STATE_SCHEMA {
            anyhow::bail!("unsupported audit chain state schema");
        }
        require_runtime_audit_signer(
            &chain_state.signer_did,
            &expected_runtime_did,
            "audit chain state",
        )?;
        if baseline.is_none_or(|baseline| baseline.chain_state.as_ref() != Some(chain_state)) {
            let payload = audit_chain_state_payload(
                chain_state.activated_at,
                chain_state.head_sequence,
                &chain_state.head_hash,
            )?;
            #[cfg(test)]
            record_audit_signature(data_dir);
            crate::crypto::verify_domain_separated_signature(
                &expected_runtime_did,
                AUDIT_CHAIN_STATE_DOMAIN,
                &payload,
                &chain_state.signature,
            )
            .context("audit chain state signature is invalid")?;
        }
        let (head_sequence, head_hash) = state
            .audit_chain
            .last()
            .map(|link| (link.sequence, link.chain_hash.as_str()))
            .unwrap_or((0, AUDIT_CHAIN_GENESIS));
        if chain_state.head_sequence != head_sequence || chain_state.head_hash != head_hash {
            anyhow::bail!("audit chain state does not match the persisted chain head");
        }
    } else if state.audit_chain_anchor.is_some() {
        anyhow::bail!("audit chain anchor requires explicit chain state");
    }
    if state.audit_chain.is_empty() {
        if !state.audit.is_empty() && state.audit_chain_state.is_some() {
            anyhow::bail!("audit chain is required after activation");
        }
        return Ok(());
    }
    if state.audit_chain.len() != state.audit.len() {
        anyhow::bail!("audit chain length does not match persisted audit events");
    }
    let protected_chain = state.audit_chain_state.is_some();
    let anchor = state.audit_chain_anchor.as_ref();
    if let Some(anchor) = anchor {
        if anchor.schema != AUDIT_CHAIN_ANCHOR_SCHEMA {
            anyhow::bail!("unsupported audit chain anchor schema");
        }
        require_runtime_audit_signer(
            &anchor.signer_did,
            &expected_runtime_did,
            "audit chain anchor",
        )?;
        if baseline.is_none_or(|baseline| baseline.anchor.as_ref() != Some(anchor)) {
            let payload = audit_chain_anchor_payload(anchor.sequence, &anchor.chain_hash)?;
            #[cfg(test)]
            record_audit_signature(data_dir);
            crate::crypto::verify_domain_separated_signature(
                &expected_runtime_did,
                AUDIT_CHAIN_ANCHOR_DOMAIN,
                &payload,
                &anchor.signature,
            )
            .context("audit chain anchor signature is invalid")?;
        }
    }
    let mut previous: Option<&AuditChainLinkV1> = None;
    for (index, (event, link)) in state.audit.iter().zip(&state.audit_chain).enumerate() {
        if link.schema != AUDIT_CHAIN_SCHEMA || link.event_id != event.event_id {
            anyhow::bail!("audit chain event binding is invalid");
        }
        require_runtime_audit_signer(&link.signer_did, &expected_runtime_did, "audit chain link")?;
        if let Some(previous) = previous {
            if link.sequence != previous.sequence.saturating_add(1)
                || link.previous_hash != previous.chain_hash
            {
                anyhow::bail!("audit chain sequence is invalid");
            }
        } else if let Some(anchor) = anchor {
            if link.sequence != anchor.sequence.saturating_add(1)
                || link.previous_hash != anchor.chain_hash
            {
                anyhow::bail!("audit chain does not continue from its retained anchor");
            }
        } else if protected_chain
            && (link.sequence != 1 || link.previous_hash != AUDIT_CHAIN_GENESIS)
        {
            anyhow::bail!("protected audit chain is missing its retained anchor");
        } else if link.sequence == 1 && link.previous_hash != AUDIT_CHAIN_GENESIS {
            anyhow::bail!("audit chain genesis is invalid");
        }
        if index >= trusted_prefix {
            #[cfg(test)]
            record_audit_signature(data_dir);
            verify_audit_event_signature(event, &expected_runtime_did)?;
            let event_hash = format!(
                "sha256:{}",
                hex::encode(Sha256::digest(serde_json::to_vec(event)?))
            );
            if link.event_hash != event_hash
                || link.chain_hash
                    != audit_chain_hash(
                        link.sequence,
                        &link.event_id,
                        &link.previous_hash,
                        &link.event_hash,
                    )?
            {
                anyhow::bail!("audit chain hash is invalid");
            }
            let payload = audit_chain_signature_payload(
                link.sequence,
                &link.event_id,
                &link.previous_hash,
                &link.event_hash,
                &link.chain_hash,
            )?;
            #[cfg(test)]
            record_audit_signature(data_dir);
            crate::crypto::verify_domain_separated_signature(
                &expected_runtime_did,
                AUDIT_CHAIN_DOMAIN,
                &payload,
                &link.signature,
            )
            .context("audit chain signature is invalid")?;
        }
        previous = Some(link);
    }
    Ok(())
}

pub fn local_person_principal_id(proof_binding_id: &str) -> String {
    let digest = Sha256::digest(proof_binding_id.as_bytes());
    format!("person:local:{}", hex::encode(&digest[..16]))
}

/// An imported Recovery Kit may only name a person id the Runtime mints:
/// `person:local:` plus one id segment. A device, agent or parent-DID
/// principal has no stored record, so `known_here` never covers it and a
/// made-up Kit naming one would move the importer onto that principal's
/// canonical root. Every path that takes a Kit from a request calls this
/// before it reads or writes anything.
pub(crate) fn require_person_recovery_kit(kit: &RecoveryKitV1) -> anyhow::Result<()> {
    let minted = kit.principal_id.strip_prefix("person:local:");
    if !minted.is_some_and(|rest| !rest.is_empty() && !rest.contains(':')) {
        anyhow::bail!("invalid recovery kit: principal is not a person id this Runtime mints");
    }
    Ok(())
}

/// An agent id is `agent:v2:` followed by exactly 32 lowercase hex digits.
pub(crate) fn validate_agent_id(id: &str) -> Result<(), &'static str> {
    let Some(hex_digits) = id.strip_prefix("agent:v2:") else {
        return Err("invalid agent id");
    };
    if hex_digits.len() == 32
        && hex_digits
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        Ok(())
    } else {
        Err("invalid agent id")
    }
}

/// Draws 128 bits from the OS random generator and formats them as an agent id.
///
/// Create in `crate::agents` is its one production caller. The pin row counts the call sites.
pub(crate) fn fresh_agent_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    format!("agent:v2:{}", hex::encode(bytes))
}

pub fn passkey_credential_principal_id(rp_id: &str, credential_id: &str) -> anyhow::Result<String> {
    if rp_id.trim().is_empty()
        || credential_id.trim().is_empty()
        || rp_id
            .chars()
            .chain(credential_id.chars())
            .any(|ch| ch.is_ascii_control() || ch.is_ascii_whitespace())
    {
        anyhow::bail!("invalid passkey credential principal input");
    }
    let digest = Sha256::digest(format!("passkey-credential:{rp_id}:{credential_id}").as_bytes());
    Ok(format!("person:local:{}", hex::encode(&digest[..16])))
}

#[cfg(test)]
pub fn principal_localhost_root(principal_id: &str) -> String {
    principal_kind_localhost_root(principal_id, PrincipalKind::Human)
}

/// The record's root, chosen by the kind the Runtime minted: an agent owns
/// `localhost://UsersAI/<sha256 of the same principal id>` and a human keeps
/// `localhost://Users/<sha256 of the same principal id>`.
pub(crate) fn principal_kind_localhost_root(principal_id: &str, kind: PrincipalKind) -> String {
    match kind {
        PrincipalKind::Human => {
            let digest = Sha256::digest(principal_id.as_bytes());
            format!("localhost://Users/{}", hex::encode(&digest[..12]))
        }
        PrincipalKind::Agent => {
            let digest = Sha256::digest(principal_id.as_bytes());
            format!("localhost://UsersAI/{}", hex::encode(&digest[..12]))
        }
    }
}

/// The Users root for a device DID verified by the Runtime or a launch token.
fn verified_device_localhost_root(did: &str) -> String {
    let device_id = PrincipalId::device_did(did);
    let digest = Sha256::digest(device_id.as_str().as_bytes());
    format!("localhost://Users/{}", hex::encode(&digest[..12]))
}

/// A principal's root, resolved once where the principal is bound (C6 P1,
/// rong-ruling-1455b-s3c1a-1430-1000). Only this module constructs one.
/// A remote principal's root owns no localhost path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResolvedPrincipalRoot {
    principal_id: String,
    arm: RootArm,
    /// The kind of the principal that owns this root. `Some(Human)` and
    /// `Some(Agent)` come from a stored record or verified recovery material;
    /// `None` for a device, test or remote root, which has no stored kind.
    kind: Option<PrincipalKind>,
    /// The auth store whose stored record gave this root. `None` for a
    /// device, recovery, test or remote root: those have no record kept
    /// elsewhere.
    record_store: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RootArm {
    Local(String),
    Remote,
}

impl ResolvedPrincipalRoot {
    /// The principal this root was resolved for. A launch context carries no
    /// separate id: the root is the one record of whose data it describes.
    pub(crate) fn principal_id(&self) -> &str {
        &self.principal_id
    }

    /// The kind that chose this root. `None` for a device, test or remote root,
    /// which has no stored kind.
    pub(crate) fn kind(&self) -> Option<PrincipalKind> {
        self.kind
    }

    /// True only when this root came from a stored record in a folder other
    /// than `data_dir`: the store that holds the record, not this Runtime's.
    fn record_kept_in_another_store(&self, data_dir: &Path) -> bool {
        self.record_store
            .as_deref()
            .is_some_and(|store| store != data_dir)
    }

    /// Refuse a caller that pairs this root with another principal's id.
    pub(crate) fn require_for(&self, principal_id: &str) -> anyhow::Result<()> {
        if self.principal_id != principal_id {
            anyhow::bail!("resolved root belongs to another principal");
        }
        Ok(())
    }

    /// The localhost root this principal owns. A remote principal owns no
    /// localhost path, so it has the empty root: every path resolver refuses
    /// an empty root, and no caller falls back to the principal-id rule.
    pub(crate) fn localhost_root(&self) -> &str {
        match &self.arm {
            RootArm::Local(root) => root,
            RootArm::Remote => "",
        }
    }

    /// The device arm for a launch token whose signature verified against an
    /// expected signer. Only the witness module can build that signer, after
    /// the signature check accepts its DID.
    /// A subordinate Runtime can trust its parent's DID without holding its key.
    pub(crate) fn verified_device_signer(signer: &VerifiedLaunchTokenSigner) -> Self {
        let did = signer.did();
        Self {
            principal_id: PrincipalId::device_did(did).as_str().to_string(),
            arm: RootArm::Local(verified_device_localhost_root(did)),
            kind: None,
            record_store: None,
        }
    }

    fn local_binding(&self, object_uri: &str) -> anyhow::Result<(&str, &str)> {
        match &self.arm {
            RootArm::Local(root) if object_uri_is_under_root(root, object_uri) => {
                Ok((&self.principal_id, root))
            }
            _ => anyhow::bail!("principal-root object URI is outside the resolved root"),
        }
    }

    /// The three checks each held-root read or write makes before it touches
    /// bytes: the record is not quarantined, the address is under this root,
    /// and the path is the address's canonical path.
    fn guard_object(
        &self,
        data_dir: &Path,
        object_uri: &str,
        path: &Path,
    ) -> anyhow::Result<(&str, &str)> {
        self.refuse_if_quarantined(data_dir)?;
        let binding = self.local_binding(object_uri)?;
        validate_principal_root_object_path(data_dir, object_uri, path)?;
        Ok(binding)
    }

    /// The root that verified Recovery Kit material proves for its principal.
    /// The kit's principal and root are verified and bound before this is
    /// built, and the constructor accepts only the canonical root for that
    /// principal, so a kit cannot name another principal's localhost path. The
    /// import path uses it for the grant it issues before the recovered record
    /// is committed.
    pub(crate) fn verified_recovery_kit(
        principal_id: &str,
        localhost_root: &str,
    ) -> anyhow::Result<Self> {
        if localhost_root != principal_kind_localhost_root(principal_id, PrincipalKind::Human) {
            anyhow::bail!("recovery kit root is not canonical for its principal");
        }
        Ok(Self {
            principal_id: principal_id.to_string(),
            arm: RootArm::Local(localhost_root.to_string()),
            kind: Some(PrincipalKind::Human),
            record_store: None,
        })
    }

    /// A recovered record already binds this kit to its stored root. The
    /// importer's Human-kind gate owns eligibility for reassignment.
    pub(crate) fn verified_stored_recovery_kit(
        record: &PrincipalRecord,
        kit: &RecoveryKitV1,
    ) -> anyhow::Result<Self> {
        if record.principal_id != kit.principal_id || record.localhost_root != kit.localhost_root {
            anyhow::bail!("recovery kit does not match the stored principal root");
        }
        Ok(Self {
            principal_id: kit.principal_id.clone(),
            arm: RootArm::Local(kit.localhost_root.clone()),
            kind: Some(record.kind),
            record_store: None,
        })
    }

    /// Test-only root for a fixture principal (A5-P2a-ii-0b's two
    /// `from_verified_context` test constructors). Production builds roots
    /// through `resolve` or verified recovery material.
    #[cfg(test)]
    pub(crate) fn for_test_principal(principal_id: &str, kind: PrincipalKind) -> Self {
        Self {
            principal_id: principal_id.to_string(),
            arm: RootArm::Local(format!("test-root/{principal_id}")),
            kind: Some(kind),
            record_store: None,
        }
    }

    /// The remote principal's root (D2, rong-ruling-1514-1515-p2a-1059 3.3):
    /// `remote:` plus 32 hex digits, and no localhost root.
    pub(crate) fn remote(remote_principal_id: &str) -> anyhow::Result<Self> {
        let shaped = match remote_principal_id.strip_prefix("remote:") {
            Some(hex) => {
                hex.len() == 32 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            }
            None => false,
        };
        if !shaped {
            anyhow::bail!("resolved remote root needs a remote principal id");
        }
        Ok(Self {
            principal_id: remote_principal_id.to_string(),
            arm: RootArm::Remote,
            kind: None,
            record_store: None,
        })
    }

    /// Whether this root may own `object_uri`; a remote root owns nothing.
    #[cfg(test)]
    pub(crate) fn owns_object_uri(&self, object_uri: &str) -> anyhow::Result<()> {
        match &self.arm {
            RootArm::Local(root) if object_uri_is_under_root(root, object_uri) => Ok(()),
            _ => anyhow::bail!("this principal root owns no such localhost object"),
        }
    }
}

pub fn now_ts() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub(crate) fn principal_root_data_key_from_protection(
    data_dir: &Path,
    protection: &PrincipalRootProtectionV1,
) -> anyhow::Result<RootDataKey> {
    if protection.crypto.cipher != DEFAULT_PRINCIPAL_ROOT_CIPHER {
        anyhow::bail!("unsupported principal-root cipher");
    }
    if protection
        .protectors
        .iter()
        .any(|protector| protector.kind == PrincipalRootProtectorKind::OwnerRoot)
    {
        return open_agent_root_data_key(data_dir, protection);
    }
    let archive = reads::recovery_kit_archive(protection)?;
    let kit = recovery_kit_from_archive(data_dir, archive)?;
    let key = RootDataKey::from_secret(verify_recovery_kit_material(&kit)?);
    if kit.principal_id != protection.principal_id
        || kit.localhost_root != protection.localhost_root
        || kit.data_key_id != protection.data_key_id
    {
        anyhow::bail!("recovery kit archive is not bound to this principal root");
    }
    Ok(key)
}

/// An agent's data key, opened from the wrap its own stored protection holds.
/// Nothing but the checked key leaves this function.
pub(crate) fn open_agent_root_data_key(
    data_dir: &Path,
    protection: &PrincipalRootProtectionV1,
) -> anyhow::Result<RootDataKey> {
    let (owner_id, nonce, wrapped) = crate::agents::stored_wrap(data_dir, protection)?;
    let owner_root =
        principal_stored_localhost_root(Some(data_dir), &owner_id).map_err(anyhow::Error::msg)?;
    let wrap_key = owner_root_wrap_key(data_dir, &owner_id, &owner_root, protection)?
        .ok_or_else(|| anyhow!("agent's owner holds no storage protection"))?;
    let key = decrypt_aes256_gcm_bytes(wrap_key.as_slice(), &nonce, &wrapped)
        .map_err(|_| anyhow!("principal-root decrypt failed"))?;
    let key = RootDataKey::new(key, "agent data key has the wrong length")?;
    if principal_data_key_id(&key[..]) != protection.data_key_id {
        anyhow::bail!("agent data key does not match its protection");
    }
    Ok(key)
}

/// What an owner-root wrap key is derived for. Each part is length-prefixed
/// in the derivation, so no two inputs can run together.
const OWNER_ROOT_WRAP_INFO: &str = "elastos/usersai-owner-root/v1";

/// Derives the key that wraps an agent's data key under its owner's root:
/// HKDF-SHA256 over the owner's data key, bound to the owner, the agent, the
/// agent's root and the agent's data key id. The owner's protection is
/// loaded here and its data key never leaves this function. Only the derived
/// key is returned, and it is erased when dropped. `None`: the owner has no
/// storage protection.
pub(crate) fn owner_root_wrap_key(
    data_dir: &Path,
    owner_id: &str,
    owner_root: &str,
    agent: &PrincipalRootProtectionV1,
) -> anyhow::Result<Option<SecretKey32>> {
    let Some(owner) = load_principal_root_protection(data_dir, owner_id, owner_root)? else {
        return Ok(None);
    };
    let owner_key = principal_root_data_key_from_protection(data_dir, &owner)?;
    let mut info = Vec::new();
    for part in [
        OWNER_ROOT_WRAP_INFO,
        owner_id,
        agent.principal_id.as_str(),
        agent.localhost_root.as_str(),
        agent.data_key_id.as_str(),
    ] {
        info.extend_from_slice(&(part.len() as u64).to_be_bytes());
        info.extend_from_slice(part.as_bytes());
    }
    let mut key = zeroize::Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(None, owner_key.as_slice())
        .expand(&info, key.as_mut_slice())
        .map_err(|_| anyhow!("owner-root wrap key derivation failed"))?;
    Ok(Some(SecretKey32::from_zeroizing(key)))
}

/// Checks the object URI against the root the minted kind owns. The caller
/// supplies the kind from a stored record or an explicit Human declaration.
fn validate_principal_root_object_binding_for_kind(
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    kind: PrincipalKind,
) -> anyhow::Result<()> {
    if principal_id.trim().is_empty() {
        anyhow::bail!("principal id must not be empty");
    }
    let own_root = principal_kind_localhost_root(principal_id, kind);
    if localhost_root != own_root {
        anyhow::bail!("principal localhost root must be the record's own root for its kind");
    }
    if !object_uri_is_under_root(localhost_root, object_uri) {
        anyhow::bail!("principal-root object URI is outside the principal root");
    }
    Ok(())
}

pub(crate) fn object_uri_is_under_root(localhost_root: &str, object_uri: &str) -> bool {
    object_uri
        .strip_prefix(localhost_root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub(crate) fn validate_principal_root_object_path(
    data_dir: &Path,
    object_uri: &str,
    path: &Path,
) -> anyhow::Result<()> {
    let expected = rooted_localhost_fs_path(data_dir, object_uri)
        .ok_or_else(|| anyhow!("principal-root object URI has no canonical filesystem path"))?;
    if path != expected {
        anyhow::bail!("principal-root object path does not match its canonical URI path")
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PrincipalRootScanMode {
    /// Report: plaintext (including files over 16 MiB with no label) and
    /// damaged or unchecked files. Selects nothing.
    Readiness,
    #[cfg(unix)]
    /// The wrapped Home key passed structural checks while the vault was locked.
    LockedReadiness,
    /// Select whole plaintext files for migration. Refuse files over a limit by name.
    Plan,
}

/// One header-level pass over a root's declared files. Envelopes are never
/// read whole and nothing is decrypted.
#[derive(Debug, Default)]
pub(crate) struct PrincipalRootScan {
    pub declared: usize,
    pub encrypted: usize,
    /// Object URIs of files that are not encrypted, in URI order.
    pub plaintext: Vec<String>,
    /// Plan mode: the selected plaintext, in URI order.
    pub selections: Vec<PrincipalRootMigrationSelectionV1>,
    /// Damaged files, in URI order.
    pub notices: Vec<PrincipalRootObjectNotice>,
}

fn scan_declared_principal_root_objects(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    inventory: &[PrincipalRootProtectedObjectDeclarationV1],
    data_key_id: Option<&str>,
    mode: PrincipalRootScanMode,
    declared_kind: Option<PrincipalKind>,
) -> anyhow::Result<PrincipalRootScan> {
    #[cfg(test)]
    record_principal_root_scan_probe(data_dir, |probes| probes.scans += 1);
    let declared = walk_declared_principal_root_objects(
        data_dir,
        principal_id,
        localhost_root,
        inventory,
        declared_kind,
    )?;
    let mut scan = PrincipalRootScan {
        declared: declared.len(),
        ..PrincipalRootScan::default()
    };
    let mut probe_budget = MAX_PRINCIPAL_ROOT_SCAN_PROBE_BYTES;
    let mut plaintext_bytes = 0u64;
    for (object_uri, path) in declared {
        let (mut file, len) = open_principal_root_object_file(&path)?;
        let expected = PrincipalRootObjectExpectation {
            principal_id,
            localhost_root,
            object_uri: &object_uri,
            data_key_id,
        };
        let probe =
            classify_principal_root_object_file(&mut file, len, &expected, &mut probe_budget)
                .with_context(|| format!("failed to read declared object {path:?}"))?;
        #[cfg(test)]
        record_principal_root_scan_probe(data_dir, |probes| {
            probes.file_opens += 1;
            probes.bytes_read += probe.bytes_read;
        });
        match probe.class {
            PrincipalRootObjectFileClass::Envelope => scan.encrypted += 1,
            PrincipalRootObjectFileClass::Damaged(damage) => scan.notices.push(
                PrincipalRootObjectNotice::new(data_dir, localhost_root, &object_uri, damage),
            ),
            PrincipalRootObjectFileClass::Plaintext if mode == PrincipalRootScanMode::Plan => {
                plaintext_bytes += probe.prefix.len() as u64;
                if plaintext_bytes > MAX_MIGRATION_TOTAL_BYTES {
                    return Err(principal_root_plaintext_total_refusal(
                        localhost_root,
                        &object_uri,
                    ));
                }
                scan.selections.push(PrincipalRootMigrationSelectionV1 {
                    object_uri: object_uri.clone(),
                    plaintext_sha256: sha256_label(&probe.prefix),
                });
                scan.plaintext.push(object_uri);
            }
            // Over 16 MiB: never read whole and never encrypted in place.
            PrincipalRootObjectFileClass::UnconfirmedPlaintext
                if mode == PrincipalRootScanMode::Plan =>
            {
                return Err(principal_root_plaintext_size_refusal(
                    data_dir,
                    localhost_root,
                    &object_uri,
                    len,
                ));
            }
            PrincipalRootObjectFileClass::Plaintext
            | PrincipalRootObjectFileClass::UnconfirmedPlaintext => scan.plaintext.push(object_uri),
        }
    }
    if mode == PrincipalRootScanMode::Plan && scan.selections.len() > MAX_MIGRATION_OBJECTS {
        return Err(anyhow!(
            "{} files in protected Home folders are not encrypted (first: {}); Home encrypts up \
             to {MAX_MIGRATION_OBJECTS} in one run. Move some of them out of their folders and \
             try again; then move them back and try again.",
            scan.selections.len(),
            principal_root_home_relative_path(localhost_root, &scan.selections[0].object_uri),
        ));
    }
    Ok(scan)
}

fn principal_root_plaintext_size_refusal(
    _data_dir: &Path,
    localhost_root: &str,
    object_uri: &str,
    len: u64,
) -> anyhow::Error {
    const MIB: u64 = 1024 * 1024;
    anyhow!(
        "{} is not encrypted and is {} MiB. Home encrypts existing files of up to 16 MiB in \
         place. Move it out of your Home's data folder and try again; once Home is running, \
         upload it again in Library, which encrypts files of up to 100 MiB.",
        principal_root_home_relative_path(localhost_root, object_uri),
        len.div_ceil(MIB),
    )
}

fn principal_root_plaintext_total_refusal(localhost_root: &str, object_uri: &str) -> anyhow::Error {
    anyhow!(
        "Unencrypted files in protected Home folders add up to more than 64 MiB (reached at \
         {}); Home encrypts up to 64 MiB in one run. Move some of them out of their folders and \
         try again; then move them back and try again.",
        principal_root_home_relative_path(localhost_root, object_uri),
    )
}

/// Activation commits a key binding, so it refuses the first damaged file.
fn refuse_damaged_principal_root_objects(scan: &PrincipalRootScan) -> anyhow::Result<()> {
    match scan.notices.first() {
        Some(notice) => Err(principal_root_object_damaged_error(notice)),
        None => Ok(()),
    }
}

fn require_no_declared_principal_root_plaintext(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    plaintext: &[String],
) -> anyhow::Result<()> {
    match principal_root_migration_required(data_dir, principal_id, localhost_root, plaintext) {
        Some(required) => Err(required.into()),
        None => Ok(()),
    }
}

/// P1: unencrypted declared files, named, with the command that fixes them.
fn principal_root_migration_required(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    plaintext: &[String],
) -> Option<PrincipalRootMigrationRequiredV1> {
    if plaintext.is_empty() {
        return None;
    }
    Some(PrincipalRootMigrationRequiredV1 {
        schema: PRINCIPAL_ROOT_MIGRATION_REQUIRED_SCHEMA.to_string(),
        status: "migration_required".to_string(),
        code: "declared_plaintext_objects".to_string(),
        principal_id: principal_id.to_string(),
        localhost_root: localhost_root.to_string(),
        plaintext_object_count: plaintext.len(),
        examples: plaintext
            .iter()
            .take(3)
            .map(|uri| principal_root_home_relative_path(localhost_root, uri))
            .collect(),
        upgrade_command: principal_root_upgrade_command(data_dir),
    })
}

fn principal_root_upgrade_command(data_dir: &Path) -> String {
    let exe = reads::lasting_program(data_dir);
    let (exe, data_dir) = (exe.display(), data_dir.display());
    format!(
        "\"{exe}\" principal-root-upgrade --data-dir \"{data_dir}\" --backup-dir \
         \"{data_dir}/backups/principal-root-upgrade-{}\"",
        now_ts()
    )
}

/// The walk of a root's declarations: every regular file, by URI. Links,
/// special files, non-UTF-8 names and folders deeper than 16 are refused by
/// name. There is no count bound: a Home may hold any number of files.
fn walk_declared_principal_root_objects(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    inventory: &[PrincipalRootProtectedObjectDeclarationV1],
    declared_kind: Option<PrincipalKind>,
) -> anyhow::Result<std::collections::BTreeMap<String, PathBuf>> {
    if inventory.len() > MAX_PRINCIPAL_ROOT_INVENTORY_DECLARATIONS {
        anyhow::bail!("principal-root protected-object inventory exceeds its declaration bound");
    }
    let mut declared = std::collections::BTreeMap::<String, PathBuf>::new();
    for declaration in inventory {
        let uri = declaration.uri();
        if declared_kind.is_some() && stored_principal_record(data_dir, principal_id)?.is_none() {
            if !object_uri_is_under_root(localhost_root, uri) {
                anyhow::bail!("principal-root object URI is outside the principal root");
            }
        } else {
            validate_principal_root_object_binding_in_state(
                data_dir,
                principal_id,
                localhost_root,
                uri,
            )?;
        }
        let path = rooted_localhost_fs_path(data_dir, uri)
            .ok_or_else(|| anyhow!("declared principal-root object path is invalid"))?;
        let walk = PrincipalRootWalk {
            data_dir,
            localhost_root,
        };
        walk.refuse_linked_ancestors(uri)?;
        match declaration {
            PrincipalRootProtectedObjectDeclarationV1::Exact { object_uri } => {
                let metadata = match std::fs::symlink_metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(err) if err.kind() == ErrorKind::NotFound => continue,
                    Err(err) => {
                        return Err(err).context("failed to inspect declared principal-root object")
                    }
                };
                if metadata.file_type().is_symlink() {
                    return Err(walk.refusal(object_uri, "is a link."));
                }
                if !metadata.is_file() {
                    return Err(walk.refusal(object_uri, "is not a regular file."));
                }
                declared.insert(object_uri.clone(), path);
            }
            PrincipalRootProtectedObjectDeclarationV1::Root { root_uri } => {
                walk.collect(&path, root_uri, 0, &mut declared)?;
            }
        }
    }
    Ok(declared)
}

struct PrincipalRootWalk<'a> {
    data_dir: &'a Path,
    localhost_root: &'a str,
}

impl PrincipalRootWalk<'_> {
    const ACTION: &'static str = "Protected Home folders hold only regular files and folders.";

    fn refusal(&self, uri: &str, problem: &str) -> anyhow::Error {
        anyhow!(
            "{} {problem} {} Move it out of your Home's data folder, then try again.",
            principal_root_home_relative_path(self.localhost_root, uri),
            Self::ACTION,
        )
    }

    /// A link on the way to a declaration is refused by name, as one inside
    /// it is. The declaration itself is checked where it is read.
    fn refuse_linked_ancestors(&self, uri: &str) -> anyhow::Result<()> {
        let rest = uri
            .strip_prefix("localhost://")
            .ok_or_else(|| anyhow!("declared principal-root object path is invalid"))?;
        let segments: Vec<&str> = rest
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        let mut path = self.data_dir.to_path_buf();
        let mut ancestor = String::from("localhost:/");
        for segment in &segments[..segments.len().saturating_sub(1)] {
            path.push(segment);
            ancestor.push('/');
            ancestor.push_str(segment);
            match std::fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(self.refusal(&ancestor, "is a link."));
                }
                Ok(_) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => break,
                Err(err) => {
                    return Err(err)
                        .context("failed to inspect declared principal-root object path")
                }
            }
        }
        Ok(())
    }

    fn collect(
        &self,
        path: &Path,
        uri: &str,
        depth: usize,
        declared: &mut std::collections::BTreeMap<String, PathBuf>,
    ) -> anyhow::Result<()> {
        let metadata = match std::fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err).context("failed to inspect declared principal-root root"),
        };
        if metadata.file_type().is_symlink() {
            return Err(self.refusal(uri, "is a link."));
        }
        if metadata.is_file() {
            declared.insert(uri.to_string(), path.to_path_buf());
            return Ok(());
        }
        if !metadata.is_dir() {
            return Err(self.refusal(uri, "is not a regular file."));
        }
        if depth >= MAX_PRINCIPAL_ROOT_INVENTORY_DEPTH {
            return Err(self.refusal(uri, "is more than 16 folders deep."));
        }

        let mut entries = std::fs::read_dir(path)?
            .collect::<Result<Vec<_>, _>>()
            .context("failed to enumerate declared principal-root root")?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let Ok(name) = entry.file_name().into_string() else {
                let folder = printable_path(path);
                return Err(anyhow!(
                    "A file in {folder} has a name that is not valid UTF-8. {} Move it out of \
                     {folder}, then try again.",
                    Self::ACTION,
                ));
            };
            let child_uri = format!("{uri}/{name}");
            let child_path = entry.path();
            let child_metadata = std::fs::symlink_metadata(&child_path)?;
            if child_metadata.file_type().is_symlink() {
                return Err(self.refusal(&child_uri, "is a link."));
            }
            if child_metadata.is_dir() {
                self.collect(&child_path, &child_uri, depth + 1, declared)?;
            } else if child_metadata.is_file() {
                declared.insert(child_uri, child_path);
            } else {
                return Err(self.refusal(&child_uri, "is not a regular file."));
            }
        }
        Ok(())
    }
}

/// The walk's folder-depth rule for a writer (#449). The walk refuses a
/// folder 16 or more folders below a declared root, so a writer refuses to
/// create one, or a file inside one, before anything is written: no write can
/// stop the next start. `folder` is false for a file, which sits in the
/// folder above it. The walk's other rules need no writer check: writers name
/// objects with UTF-8 text and create only regular files and folders.
///
/// The rule applies to the folder the write lands in, not to its spelling:
/// empty segments are dropped as `rooted_localhost_fs_path` drops them, and
/// segments are compared case-insensitively, so `Root//documents/…` on a
/// case-insensitive volume counts as `Root/Documents/…`. On a case-sensitive
/// volume that also limits a sibling folder that differs only in case.
pub(crate) fn refuse_principal_root_depth_breach(
    localhost_root: &str,
    inventory: &[PrincipalRootProtectedObjectDeclarationV1],
    object_uri: &str,
    folder: bool,
) -> anyhow::Result<()> {
    let object = canonical_localhost_segments(object_uri);
    for declaration in inventory {
        let PrincipalRootProtectedObjectDeclarationV1::Root { root_uri } = declaration else {
            continue;
        };
        let root = canonical_localhost_segments(root_uri);
        if object.len() < root.len() || object[..root.len()] != root[..] {
            continue;
        }
        let below = object.len() - root.len();
        let depth = if folder {
            below
        } else {
            below.saturating_sub(1)
        };
        if depth >= MAX_PRINCIPAL_ROOT_INVENTORY_DEPTH {
            let shown = format!(
                "localhost://{}",
                object_uri
                    .strip_prefix("localhost://")
                    .unwrap_or(object_uri)
                    .split('/')
                    .filter(|segment| !segment.is_empty())
                    .collect::<Vec<_>>()
                    .join("/")
            );
            return Err(anyhow!(
                "{} was not saved: it would be more than 16 folders deep in {}, and Home does not \
                 start with folders that deep. Save it fewer folders down.",
                principal_root_home_relative_path(localhost_root, &shown),
                principal_root_home_relative_path(localhost_root, root_uri),
            ));
        }
    }
    Ok(())
}

/// A localhost URI's non-empty segments, case-folded (upper, then lower, so
/// `ſ` and `K` fold as a case-insensitive volume folds them).
fn canonical_localhost_segments(uri: &str) -> Vec<String> {
    uri.strip_prefix("localhost://")
        .unwrap_or(uri)
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| {
            segment
                .chars()
                .flat_map(char::to_uppercase)
                .flat_map(char::to_lowercase)
                .collect()
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Principal-root object classifier (#444).
//
// Every ElastOS writer since v0.7.1 emits one canonical layout:
// `serde_json::to_vec_pretty` of `PrincipalRootObjectEnvelopeV1`, fields in
// declaration order, `ciphertext` last, no trailing newline. Only that layout
// is an Envelope. A file that shows any sign of an envelope without being one
// is Damaged; only a file with no sign at all is Plaintext. Every path that
// encrypts re-classifies the whole file, including the full parser, so no
// parsable envelope is ever wrapped again.
// ---------------------------------------------------------------------------

const CANONICAL_OPENING: &[u8] = b"{\n  \"schema\": \"elastos.principal-root.object/";
const CANONICAL_OPENING_SHORT: usize = 6;
const CANONICAL_OPENING_TOLERANCE: usize = 2;
const CANONICAL_TAIL: &[u8] = b"\"\n}";
const CANONICAL_FIELDS: [&str; 8] = [
    "schema",
    "principal_id",
    "localhost_root",
    "data_key_id",
    "object_uri",
    "cipher",
    "nonce",
    "ciphertext",
];
const ENVELOPE_STRONG_MARKERS: [&[u8]; 3] = [
    b"elastos.principal-root.object/",
    b"\"ciphertext\"",
    b"\"data_key_id\"",
];
const HEAD_WINDOW_FIRST: usize = 4 * 1024;
const HEAD_WINDOW_MAX: usize = 64 * 1024;
const MIN_CIPHERTEXT_B64_LEN: u64 = 22;

/// Why a protected object cannot be opened or treated as plaintext.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrincipalRootObjectDamage {
    /// A sign of an envelope, but not the canonical layout.
    LabelUnreadable,
    /// Nothing in it: Home was stopped while it was first saved.
    Empty,
    UnsupportedFormat {
        schema: String,
        cipher: String,
    },
    OtherHome,
    WrongPlace {
        label_uri: String,
    },
    OtherKey {
        file_key_id: String,
        current_key_id: String,
    },
    /// An envelope under a root with no protection.
    NoKey,
    /// At open only: full parse, base64 or AES-GCM failed.
    FailedCheck,
    /// A file with no label that the scan's probe cap left unread. Treated
    /// as damaged until a later scan checks it.
    Unchecked,
}

impl PrincipalRootObjectDamage {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::LabelUnreadable => "label_unreadable",
            Self::Empty => "empty",
            Self::UnsupportedFormat { .. } => "unsupported_format",
            Self::OtherHome => "other_home",
            Self::WrongPlace { .. } => "wrong_place",
            Self::OtherKey { .. } => "other_key",
            Self::NoKey => "no_key",
            Self::FailedCheck => "failed_check",
            Self::Unchecked => "unchecked",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrincipalRootObjectClass {
    Envelope,
    Plaintext,
    Damaged(PrincipalRootObjectDamage),
}

/// The binding a caller expects a protected object to carry.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PrincipalRootObjectExpectation<'a> {
    pub principal_id: &'a str,
    pub localhost_root: &'a str,
    pub object_uri: &'a str,
    /// The root's current key id; None when the root has no protection.
    pub data_key_id: Option<&'a str>,
}

/// A damaged protected object, named for people. `Display` is the notice
/// `{path}: {sentence}` used in logs, errors and Recovery status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrincipalRootObjectNotice {
    pub object_uri: String,
    /// Home-relative path.
    pub path: String,
    /// Absolute parent directory on disk.
    pub disk_folder: String,
    pub damage: PrincipalRootObjectDamage,
    localhost_root: String,
}

impl PrincipalRootObjectNotice {
    pub(crate) fn new(
        _data_dir: &Path,
        localhost_root: &str,
        object_uri: &str,
        damage: PrincipalRootObjectDamage,
    ) -> Self {
        Self {
            object_uri: object_uri.to_string(),
            path: principal_root_home_relative_path(localhost_root, object_uri),
            disk_folder: "your Home's data folder".to_string(),
            damage,
            localhost_root: localhost_root.to_string(),
        }
    }

    pub(crate) fn sentence(&self) -> String {
        let path = &self.path;
        let disk_folder = &self.disk_folder;
        match &self.damage {
            PrincipalRootObjectDamage::LabelUnreadable => format!(
                "{path} does not carry the label this Home writes on encrypted files: it may be \
                 damaged, written by other software, or your own file that looks like one. Home \
                 will not encrypt, change or delete it. If it opens in Library, copy it to a new \
                 file there and move the original out of {disk_folder}. Otherwise move it out of \
                 {disk_folder}; if it is your own unencrypted file, upload it again in Library."
            ),
            PrincipalRootObjectDamage::Empty => format!(
                "{path} is empty. Home may have been stopped while it was saved. Save it again, \
                 or move it out of {disk_folder} to clear this notice."
            ),
            PrincipalRootObjectDamage::OtherKey {
                file_key_id,
                current_key_id,
            } => format!(
                "{path} is labelled for key {}, but this Home's key is {}, so Home will not open \
                 it. Keep it: only a Home with that key can open it. To clear this notice, move \
                 it out of {disk_folder}.",
                printable_label(file_key_id),
                printable_label(current_key_id),
            ),
            PrincipalRootObjectDamage::NoKey => format!(
                "{path} is encrypted, but this Home has no key yet. Import the Recovery Kit it \
                 was made with in System → Recovery, or move it out of {disk_folder}."
            ),
            PrincipalRootObjectDamage::WrongPlace { label_uri } => {
                let label_path = printable_label(&principal_root_home_relative_path(
                    &self.localhost_root,
                    label_uri,
                ));
                format!(
                    "{path} is labelled for {label_path}, so Home will not open it here. It may \
                     hold the latest copy of {label_path}; keep it. To clear this notice, move it \
                     out of {disk_folder}."
                )
            }
            PrincipalRootObjectDamage::OtherHome => format!(
                "{path} is labelled for another Home, so this Home will not open it. To clear \
                 this notice, move it out of {disk_folder}."
            ),
            PrincipalRootObjectDamage::UnsupportedFormat { schema, cipher } => format!(
                "{path} uses an encryption format this version of Home does not know ({}, {}). \
                 Home will not open or change it. Update ElastOS, or move it out of \
                 {disk_folder}.",
                printable_label(schema),
                printable_label(cipher),
            ),
            PrincipalRootObjectDamage::FailedCheck => format!(
                "{path} is damaged: its contents failed the integrity check, so Home will not \
                 open it. Restore it from your own backup, or move it out of {disk_folder}."
            ),
            PrincipalRootObjectDamage::Unchecked => format!(
                "{path} could not be checked in this pass: Home reads at most 80 MiB of files \
                 without a label in one pass and stopped before it. Home will not encrypt, \
                 change or delete it until it is checked. Move the other files listed with it \
                 out of their folders, or move it out of {disk_folder}; Home checks it again the \
                 next time it starts or shows Recovery status."
            ),
        }
    }
}

impl std::fmt::Display for PrincipalRootObjectNotice {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.sentence())
    }
}

pub(crate) fn principal_root_object_damaged_error(
    notice: &PrincipalRootObjectNotice,
) -> anyhow::Error {
    anyhow!("{PROTECTED_PRINCIPAL_ROOT_OBJECT_DAMAGED}: {notice}")
}

pub(crate) fn principal_root_object_changed_error(
    localhost_root: &str,
    object_uri: &str,
) -> anyhow::Error {
    anyhow!(
        "{} changed while Home was preparing to encrypt it. Nothing was changed; try again.",
        principal_root_home_relative_path(localhost_root, object_uri)
    )
}

pub(crate) fn principal_root_home_relative_path(localhost_root: &str, object_uri: &str) -> String {
    printable_text(
        object_uri
            .strip_prefix(localhost_root)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|rest| !rest.is_empty())
            .unwrap_or(object_uri),
    )
}

fn printable_path(path: &Path) -> String {
    printable_text(&path.display().to_string())
}

/// Names and label values come from disk: they are shown on one line, in
/// order. Control, format (bidi included) and line or paragraph separator
/// characters are written as `\u{…}`, so no name can start a forged second
/// line or reorder the text around it.
pub(crate) fn printable_text(value: &str) -> String {
    let mut printable = String::with_capacity(value.len());
    for ch in value.chars() {
        if is_unprintable_char(ch) {
            printable.extend(ch.escape_unicode());
        } else {
            printable.push(ch);
        }
    }
    printable
}

/// Cc, Cf (Unicode 15.1), Zl and Zp.
fn is_unprintable_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch as u32,
            0x00AD
                | 0x0600..=0x0605
                | 0x061C
                | 0x06DD
                | 0x070F
                | 0x0890..=0x0891
                | 0x08E2
                | 0x180E
                | 0x200B..=0x200F
                | 0x2028..=0x202E
                | 0x2060..=0x2064
                | 0x2066..=0x206F
                | 0xFEFF
                | 0xFFF9..=0xFFFB
                | 0x110BD
                | 0x110CD
                | 0x13430..=0x1343F
                | 0x1BCA0..=0x1BCA3
                | 0x1D173..=0x1D17A
                | 0xE0001
                | 0xE0020..=0xE007F
        )
}

/// Label values come from the file itself: show them on one line, bounded.
fn printable_label(value: &str) -> String {
    const MAX_LABEL_CHARS: usize = 120;
    let escaped = printable_text(value);
    let mut printable: String = escaped.chars().take(MAX_LABEL_CHARS).collect();
    if escaped.chars().count() > MAX_LABEL_CHARS {
        printable.push('…');
    }
    printable
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CanonicalEnvelopeHead {
    schema: String,
    principal_id: String,
    localhost_root: String,
    data_key_id: String,
    object_uri: String,
    cipher: String,
    nonce: String,
    /// Bytes up to and including `"ciphertext": "`.
    len: usize,
}

enum CanonicalHeadParse {
    Complete(CanonicalEnvelopeHead),
    /// The bytes end before the template does; more bytes may complete it.
    Incomplete,
    Mismatch,
}

/// Step A over the head: the template literals byte for byte, each value one
/// JSON string token decoded on its own (invalid UTF-8 or escapes fail).
fn parse_canonical_envelope_head(bytes: &[u8]) -> CanonicalHeadParse {
    let mut pos = 0usize;
    let mut values = Vec::with_capacity(CANONICAL_FIELDS.len() - 1);
    for (index, field) in CANONICAL_FIELDS.iter().enumerate() {
        let literal = if index == 0 {
            format!("{{\n  \"{field}\": \"")
        } else {
            format!("\",\n  \"{field}\": \"")
        };
        let literal = literal.as_bytes();
        let available = &bytes[pos..];
        if available.len() < literal.len() {
            return if literal.starts_with(available) {
                CanonicalHeadParse::Incomplete
            } else {
                CanonicalHeadParse::Mismatch
            };
        }
        if &available[..literal.len()] != literal {
            return CanonicalHeadParse::Mismatch;
        }
        pos += literal.len();
        if index == CANONICAL_FIELDS.len() - 1 {
            break;
        }
        let mut cursor = pos;
        loop {
            match bytes.get(cursor) {
                None => return CanonicalHeadParse::Incomplete,
                Some(b'\\') => cursor += 2,
                Some(b'"') => break,
                Some(_) => cursor += 1,
            }
        }
        match serde_json::from_slice::<String>(&bytes[pos - 1..=cursor]) {
            Ok(value) => values.push(value),
            Err(_) => return CanonicalHeadParse::Mismatch,
        }
        pos = cursor;
    }
    let mut values = values.into_iter();
    let mut next = || values.next().unwrap_or_default();
    CanonicalHeadParse::Complete(CanonicalEnvelopeHead {
        schema: next(),
        principal_id: next(),
        localhost_root: next(),
        data_key_id: next(),
        object_uri: next(),
        cipher: next(),
        nonce: next(),
        len: pos,
    })
}

/// The rest of Step A: the `"\n}` end, a decodable ciphertext length and a
/// 12-byte nonce. The ciphertext alphabet is checked at open, by decoding.
fn canonical_envelope_frame_is_valid(head: &CanonicalEnvelopeHead, len: u64, tail: &[u8]) -> bool {
    if tail != CANONICAL_TAIL {
        return false;
    }
    let Some(ciphertext_len) = len.checked_sub(head.len as u64 + CANONICAL_TAIL.len() as u64)
    else {
        return false;
    };
    ciphertext_len >= MIN_CIPHERTEXT_B64_LEN
        && ciphertext_len % 4 != 1
        && b64_url_decode(&head.nonce).is_ok_and(|nonce| nonce.len() == 12)
}

/// Step B: the canonical head's binding against what the caller expects.
fn bind_canonical_envelope_head(
    head: &CanonicalEnvelopeHead,
    expected: &PrincipalRootObjectExpectation<'_>,
) -> Result<(), PrincipalRootObjectDamage> {
    if head.schema != PRINCIPAL_ROOT_OBJECT_SCHEMA || head.cipher != DEFAULT_PRINCIPAL_ROOT_CIPHER {
        return Err(PrincipalRootObjectDamage::UnsupportedFormat {
            schema: head.schema.clone(),
            cipher: head.cipher.clone(),
        });
    }
    if head.principal_id != expected.principal_id || head.localhost_root != expected.localhost_root
    {
        return Err(PrincipalRootObjectDamage::OtherHome);
    }
    if !crate::letter_forms::same_letters(&head.object_uri, expected.object_uri) {
        return Err(PrincipalRootObjectDamage::WrongPlace {
            label_uri: head.object_uri.clone(),
        });
    }
    let Some(current_key_id) = expected.data_key_id else {
        return Err(PrincipalRootObjectDamage::NoKey);
    };
    if head.data_key_id != current_key_id {
        return Err(PrincipalRootObjectDamage::OtherKey {
            file_key_id: head.data_key_id.clone(),
            current_key_id: current_key_id.to_string(),
        });
    }
    Ok(())
}

/// Step C: signs of an envelope, by byte search, independent of UTF-8.
/// `len` is the file's length; `bytes` are the bytes read from offset 0.
fn principal_root_object_shows_envelope_sign(bytes: &[u8], len: u64) -> bool {
    let opening_len = (len.min(CANONICAL_OPENING.len() as u64) as usize).min(bytes.len());
    let opening = &bytes[..opening_len];
    let template = &CANONICAL_OPENING[..opening_len];
    let opening_sign = match opening_len {
        0 => false,
        short if short < CANONICAL_OPENING_SHORT => opening == template,
        _ => {
            opening
                .iter()
                .zip(template)
                .filter(|(found, wanted)| found != wanted)
                .count()
                <= CANONICAL_OPENING_TOLERANCE
        }
    };
    let contains = |needle: &[u8]| memchr::memmem::find(bytes, needle).is_some();
    opening_sign
        || ENVELOPE_STRONG_MARKERS
            .iter()
            .any(|marker| contains(marker))
        || (contains(b"\"nonce\"") && contains(b"\"cipher\""))
}

/// Step D: the full parser accepts an envelope in any layout.
fn principal_root_object_parses_as_envelope(bytes: &[u8]) -> bool {
    serde_json::from_slice::<PrincipalRootObjectEnvelopeV1>(bytes).is_ok()
}

enum PrincipalRootObjectShape {
    Canonical(CanonicalEnvelopeHead),
    Damaged,
    Plaintext,
}

/// Steps A, C and D over a file's whole bytes, without the binding.
fn principal_root_object_bytes_shape(bytes: &[u8]) -> PrincipalRootObjectShape {
    let len = bytes.len() as u64;
    if let CanonicalHeadParse::Complete(head) =
        parse_canonical_envelope_head(&bytes[..bytes.len().min(HEAD_WINDOW_MAX)])
    {
        let tail = &bytes[bytes.len().saturating_sub(CANONICAL_TAIL.len())..];
        if canonical_envelope_frame_is_valid(&head, len, tail) {
            return PrincipalRootObjectShape::Canonical(head);
        }
    }
    if principal_root_object_shows_envelope_sign(bytes, len)
        || principal_root_object_parses_as_envelope(bytes)
    {
        PrincipalRootObjectShape::Damaged
    } else {
        PrincipalRootObjectShape::Plaintext
    }
}

/// Whole-bytes classification: every path that encrypts requires Plaintext
/// from this first.
pub(crate) fn classify_principal_root_object_bytes(
    bytes: &[u8],
    expected: &PrincipalRootObjectExpectation<'_>,
) -> PrincipalRootObjectClass {
    match principal_root_object_bytes_shape(bytes) {
        PrincipalRootObjectShape::Canonical(head) => {
            match bind_canonical_envelope_head(&head, expected) {
                Ok(()) => PrincipalRootObjectClass::Envelope,
                Err(damage) => PrincipalRootObjectClass::Damaged(damage),
            }
        }
        PrincipalRootObjectShape::Damaged => {
            PrincipalRootObjectClass::Damaged(PrincipalRootObjectDamage::LabelUnreadable)
        }
        PrincipalRootObjectShape::Plaintext => PrincipalRootObjectClass::Plaintext,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PrincipalRootObjectFileClass {
    Envelope,
    Damaged(PrincipalRootObjectDamage),
    /// Whole bytes read: no sign, and the full parser refused them.
    Plaintext,
    /// No sign in the first 64 KiB and over 16 MiB, so not read whole.
    /// Never encrypted on this verdict.
    UnconfirmedPlaintext,
}

#[derive(Debug)]
pub(crate) struct PrincipalRootObjectFileProbe {
    pub class: PrincipalRootObjectFileClass,
    /// The bytes read from offset 0, contiguous; the whole file for Plaintext.
    pub prefix: Vec<u8>,
    /// Every byte read from the file, including a separate 3-byte tail.
    /// Tests hold every caller to the design's read bounds with it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub bytes_read: u64,
}

/// Classifies an open regular file of length `len` while reading as little
/// as it can: the head grows from 4 KiB up to 64 KiB, continuing where it
/// stopped; an envelope adds a 3-byte tail. A candidate with no label is
/// read whole only when it is at most 16 MiB and fits `probe_budget`, which
/// every such read spends. One that no longer fits is Damaged(Unchecked):
/// named, never encrypted, and checked again by the next scan.
pub(crate) fn classify_principal_root_object_file(
    file: &mut File,
    len: u64,
    expected: &PrincipalRootObjectExpectation<'_>,
    probe_budget: &mut u64,
) -> std::io::Result<PrincipalRootObjectFileProbe> {
    let mut len = len;
    let mut prefix = Vec::new();
    let mut bytes_read = 0u64;
    let window_max = len.min(HEAD_WINDOW_MAX as u64) as usize;
    let mut target = len.min(HEAD_WINDOW_FIRST as u64) as usize;
    let head = loop {
        bytes_read += read_principal_root_object_prefix(file, &mut prefix, target)?;
        if prefix.len() < target {
            // The file shrank after it was inspected: judge the bytes it holds.
            len = prefix.len() as u64;
        }
        match parse_canonical_envelope_head(&prefix) {
            CanonicalHeadParse::Complete(head) => break Some(head),
            CanonicalHeadParse::Incomplete if prefix.len() == target && target < window_max => {
                target = (target * 2).min(window_max);
            }
            _ => break None,
        }
    };
    let probe = |class, prefix, bytes_read| PrincipalRootObjectFileProbe {
        class,
        prefix,
        bytes_read,
    };

    if let Some(head) = head {
        let tail = if prefix.len() as u64 >= len {
            prefix[prefix.len().saturating_sub(CANONICAL_TAIL.len())..].to_vec()
        } else {
            bytes_read += CANONICAL_TAIL.len() as u64;
            read_principal_root_object_tail(file, len)?
        };
        if canonical_envelope_frame_is_valid(&head, len, &tail) {
            let class = match bind_canonical_envelope_head(&head, expected) {
                Ok(()) => PrincipalRootObjectFileClass::Envelope,
                Err(damage) => PrincipalRootObjectFileClass::Damaged(damage),
            };
            return Ok(probe(class, prefix, bytes_read));
        }
    }

    let label_unreadable =
        PrincipalRootObjectFileClass::Damaged(PrincipalRootObjectDamage::LabelUnreadable);
    if principal_root_object_shows_envelope_sign(&prefix, len) {
        return Ok(probe(label_unreadable, prefix, bytes_read));
    }
    let remaining = len.saturating_sub(prefix.len() as u64);
    if remaining > 0 && len <= MAX_MIGRATION_OBJECT_BYTES && remaining <= *probe_budget {
        // Charged as read: a file that shrank costs only the bytes it held.
        let rest = read_principal_root_object_prefix(file, &mut prefix, len as usize)?;
        *probe_budget -= rest;
        bytes_read += rest;
        len = prefix.len() as u64;
    } else if remaining > 0 {
        bytes_read += read_principal_root_object_prefix(file, &mut prefix, window_max)?;
        let class = if principal_root_object_shows_envelope_sign(&prefix, len) {
            label_unreadable
        } else if len <= MAX_MIGRATION_OBJECT_BYTES {
            PrincipalRootObjectFileClass::Damaged(PrincipalRootObjectDamage::Unchecked)
        } else {
            PrincipalRootObjectFileClass::UnconfirmedPlaintext
        };
        return Ok(probe(class, prefix, bytes_read));
    }
    let class = if principal_root_object_shows_envelope_sign(&prefix, len)
        || principal_root_object_parses_as_envelope(&prefix)
    {
        label_unreadable
    } else {
        PrincipalRootObjectFileClass::Plaintext
    };
    Ok(probe(class, prefix, bytes_read))
}

/// Reads from where `prefix` ends up to `target` bytes in total, or EOF.
fn read_principal_root_object_prefix(
    file: &mut File,
    prefix: &mut Vec<u8>,
    target: usize,
) -> std::io::Result<u64> {
    use std::io::{Seek, SeekFrom};
    let start = prefix.len();
    if start >= target {
        return Ok(0);
    }
    file.seek(SeekFrom::Start(start as u64))?;
    Read::by_ref(file)
        .take((target - start) as u64)
        .read_to_end(prefix)?;
    Ok((prefix.len() - start) as u64)
}

fn read_principal_root_object_tail(file: &mut File, len: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Seek, SeekFrom};
    let mut tail = vec![0u8; CANONICAL_TAIL.len()];
    file.seek(SeekFrom::Start(len.saturating_sub(tail.len() as u64)))?;
    match file.read_exact(&mut tail) {
        Ok(()) => Ok(tail),
        Err(err) if err.kind() == ErrorKind::UnexpectedEof => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

/// Reads the rest of the file after an already-read prefix.
pub(crate) fn read_principal_root_object_rest(
    file: &mut File,
    prefix: Vec<u8>,
) -> std::io::Result<Vec<u8>> {
    use std::io::{Seek, SeekFrom};
    let mut bytes = prefix;
    file.seek(SeekFrom::Start(bytes.len() as u64))?;
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn validate_principal_root_object_envelope(
    envelope: &PrincipalRootObjectEnvelopeV1,
    principal_id: &str,
    localhost_root: &str,
    data_key_id: &str,
    object_uri: &str,
) -> anyhow::Result<()> {
    if envelope.schema != PRINCIPAL_ROOT_OBJECT_SCHEMA {
        anyhow::bail!("unsupported principal-root object schema");
    }
    if envelope.cipher != DEFAULT_PRINCIPAL_ROOT_CIPHER {
        anyhow::bail!("unsupported principal-root object cipher");
    }
    if envelope.principal_id != principal_id
        || envelope.localhost_root != localhost_root
        || envelope.data_key_id != data_key_id
        || !crate::letter_forms::same_letters(&envelope.object_uri, object_uri)
    {
        anyhow::bail!("principal-root object binding mismatch");
    }
    Ok(())
}

pub(crate) fn principal_root_object_aad(envelope: &PrincipalRootObjectEnvelopeV1) -> String {
    format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        PRINCIPAL_ROOT_OBJECT_AAD_DOMAIN,
        envelope.schema,
        envelope.principal_id,
        envelope.localhost_root,
        envelope.data_key_id,
        envelope.object_uri
    )
}

fn decrypt_root_descriptor(kit: &RecoveryKitV1, data_key: &[u8]) -> anyhow::Result<Value> {
    let Some(rest) = kit
        .encrypted_root_descriptor
        .strip_prefix("aes-256-gcm:v1:")
    else {
        anyhow::bail!("unsupported encrypted root descriptor envelope");
    };
    let mut parts = rest.splitn(2, ':');
    let nonce = parts
        .next()
        .ok_or_else(|| anyhow!("encrypted root descriptor nonce missing"))
        .and_then(b64_url_decode)?;
    let ciphertext = parts
        .next()
        .ok_or_else(|| anyhow!("encrypted root descriptor ciphertext missing"))
        .and_then(b64_url_decode)?;
    if nonce.len() != 12 {
        anyhow::bail!("encrypted root descriptor nonce must be 12 bytes");
    }
    let plaintext = decrypt_aes256_gcm_bytes(data_key, &nonce, &ciphertext)?;
    serde_json::from_slice(&plaintext).map_err(Into::into)
}

pub(crate) fn encrypt_aes256_gcm_bytes_with_aad(
    key: &[u8],
    nonce: &[u8],
    plaintext: &[u8],
    aad: &[u8],
) -> anyhow::Result<String> {
    let cipher = Aes256Gcm::new_from_slice(key)?;
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| anyhow!("principal-root encryption failed"))?;
    Ok(b64_url(&ciphertext))
}

pub(crate) fn decrypt_aes256_gcm_bytes_with_aad(
    key: &[u8],
    nonce: &[u8],
    ciphertext: &[u8],
    aad: &[u8],
) -> anyhow::Result<zeroize::Zeroizing<Vec<u8>>> {
    let cipher = Aes256Gcm::new_from_slice(key)?;
    cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map(zeroize::Zeroizing::new)
        .map_err(|_| anyhow!("principal-root decrypt failed"))
}

pub fn migrate_principal_root_objects_offline(
    data_dir: &Path,
    plan_path: &Path,
    backup_dir: &Path,
) -> anyhow::Result<PrincipalRootMigrationReceiptV1> {
    if !data_dir.is_absolute() || !plan_path.is_absolute() || !backup_dir.is_absolute() {
        anyhow::bail!("principal-root migration data, plan, and backup paths must all be absolute");
    }
    let _host_guard = crate::host_lock::acquire_host_process_lock(
        data_dir,
        "principal-root-migration",
        "offline",
    )?;
    let _object_guard = principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    let _lifecycle = lock_principal_root_lifecycle(data_dir)?;
    recover_principal_root_migration_journal(data_dir)?;

    match migrate_principal_root_objects_offline_locked(data_dir, plan_path, backup_dir) {
        Ok(receipt) => Ok(receipt),
        Err(error) => {
            #[cfg(test)]
            if error
                .downcast_ref::<SimulatedPrincipalRootMigrationCrash>()
                .is_some()
            {
                return Err(error);
            }
            if let Err(recovery_error) = recover_principal_root_migration_journal(data_dir) {
                return Err(anyhow!(
                    "{error}; principal-root migration recovery also failed: {recovery_error}"
                ));
            }
            Err(error)
        }
    }
}

#[cfg(unix)]
fn migrate_principal_root_objects_offline_locked(
    data_dir: &Path,
    plan_path: &Path,
    backup_dir: &Path,
) -> anyhow::Result<PrincipalRootMigrationReceiptV1> {
    let plan_metadata = std::fs::symlink_metadata(plan_path)
        .with_context(|| format!("failed to inspect migration plan {plan_path:?}"))?;
    if plan_metadata.file_type().is_symlink() || !plan_metadata.is_file() {
        anyhow::bail!("principal-root migration plan must be a regular non-symlink file");
    }
    if plan_metadata.len() > 256 * 1024 {
        anyhow::bail!("principal-root migration plan exceeds 256 KiB");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !crate::auth_state_files::is_exact_private_file_mode(plan_metadata.permissions().mode())
        {
            anyhow::bail!("principal-root migration plan must be owner-only");
        }
    }
    let plan_bytes = std::fs::read(plan_path)?;
    let plan_sha256 = sha256_label(&plan_bytes);
    let plan: PrincipalRootMigrationPlanV1 = serde_json::from_slice(&plan_bytes)
        .context("failed to decode principal-root migration plan")?;
    validate_principal_root_migration_plan(data_dir, &plan)?;
    migrate_principal_root_objects_plan_locked(data_dir, &plan, &plan_sha256, backup_dir)
}

#[cfg(not(unix))]
fn migrate_principal_root_objects_offline_locked(
    _data_dir: &Path,
    _plan_path: &Path,
    _backup_dir: &Path,
) -> anyhow::Result<PrincipalRootMigrationReceiptV1> {
    Err(unsupported_on_this_platform())
}

#[cfg(unix)]
fn migrate_principal_root_objects_plan_locked(
    data_dir: &Path,
    plan: &PrincipalRootMigrationPlanV1,
    plan_sha256: &str,
    backup_dir: &Path,
) -> anyhow::Result<PrincipalRootMigrationReceiptV1> {
    require_principal_root_migration_capacity(data_dir, 1)?;
    let protection =
        load_principal_root_protection(data_dir, &plan.principal_id, &plan.localhost_root)?
            .ok_or_else(|| {
                anyhow!("principal-root migration requires existing verified Runtime protection")
            })?;
    let data_key = principal_root_data_key_from_protection(data_dir, &protection)?;

    if backup_dir.exists() {
        anyhow::bail!("principal-root migration backup directory must not already exist");
    }
    let journal_path = principal_root_migration_journal_path(data_dir)?;
    if journal_path.exists() {
        anyhow::bail!("principal-root migration journal already exists");
    }
    let stage_dir = journal_path.with_file_name(format!(
        ".principal-root-migration-{}.stage",
        &plan_sha256["sha256:".len()..][..24]
    ));
    if stage_dir.exists() {
        // No journal names it, so a stop came before its first file.
        std::fs::remove_dir(&stage_dir)
            .context("principal-root migration stage directory already exists")?;
    }

    let mut prepared = Vec::with_capacity(plan.objects.len());
    let mut total_bytes = 0u64;
    for (index, selection) in plan.objects.iter().enumerate() {
        let path = rooted_localhost_fs_path(data_dir, &selection.object_uri)
            .ok_or_else(|| anyhow!("migration object path is invalid"))?;
        ensure_no_symlink_components(data_dir, &path)?;
        let metadata = std::fs::symlink_metadata(&path)
            .with_context(|| format!("failed to inspect selected migration object {path:?}"))?;
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            anyhow::bail!("selected migration object must be a regular non-symlink file");
        }
        if metadata.len() > MAX_MIGRATION_OBJECT_BYTES {
            return Err(principal_root_plaintext_size_refusal(
                data_dir,
                &plan.localhost_root,
                &selection.object_uri,
                metadata.len(),
            ));
        }
        total_bytes = total_bytes
            .checked_add(metadata.len())
            .ok_or_else(|| anyhow!("migration object byte total overflow"))?;
        if total_bytes > MAX_MIGRATION_TOTAL_BYTES {
            return Err(principal_root_plaintext_total_refusal(
                &plan.localhost_root,
                &selection.object_uri,
            ));
        }
        #[cfg(test)]
        run_principal_root_prepare_swap_hook(data_dir, &selection.object_uri, &path)?;
        let plaintext = std::fs::read(&path)?;
        let expected = PrincipalRootObjectExpectation {
            principal_id: &plan.principal_id,
            localhost_root: &plan.localhost_root,
            object_uri: &selection.object_uri,
            data_key_id: Some(&protection.data_key_id),
        };
        if classify_principal_root_object_bytes(&plaintext, &expected)
            != PrincipalRootObjectClass::Plaintext
            || sha256_label(&plaintext) != selection.plaintext_sha256
        {
            return Err(principal_root_object_changed_error(
                &plan.localhost_root,
                &selection.object_uri,
            ));
        }
        let backup_name = format!(
            "{index:03}-{}.encrypted.backup",
            &hex::encode(Sha256::digest(selection.object_uri.as_bytes()))[..24]
        );
        let backup_path = backup_dir.join(backup_name);
        let stage_path = stage_dir.join(format!("{index:03}.encrypted"));
        let encrypted = encrypt_principal_root_object_bytes(
            &plan.principal_id,
            &plan.localhost_root,
            &selection.object_uri,
            &protection,
            &data_key,
            &plaintext,
        )?;
        verify_migrated_principal_root_object(
            &encrypted,
            &plan.principal_id,
            &plan.localhost_root,
            &selection.object_uri,
            &protection,
            &data_key,
            &selection.plaintext_sha256,
        )?;
        prepared.push(PreparedPrincipalRootMigrationObject {
            journal: PrincipalRootMigrationJournalObjectV1 {
                object_uri: selection.object_uri.clone(),
                plaintext_sha256: selection.plaintext_sha256.clone(),
                backup_path,
                backup_sha256: sha256_label(&encrypted),
                stage_path,
                encrypted_sha256: sha256_label(&encrypted),
                original_mode: principal_root_file_mode(&metadata),
            },
            path,
            encrypted,
        });
    }

    create_owner_only_dir(backup_dir)?;
    create_owner_only_dir(&stage_dir)?;
    let mut journal = PrincipalRootMigrationJournalV1 {
        schema: PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA.to_string(),
        phase: PrincipalRootMigrationJournalPhaseV1::Prepared,
        plan_sha256: plan_sha256.to_string(),
        principal_id: plan.principal_id.clone(),
        localhost_root: plan.localhost_root.clone(),
        data_key_id: protection.data_key_id.clone(),
        backup_dir: backup_dir.to_path_buf(),
        stage_dir,
        objects: prepared
            .iter()
            .map(|object| object.journal.clone())
            .collect(),
    };
    write_principal_root_migration_journal(data_dir, &journal)?;
    #[cfg(test)]
    consume_principal_root_migration_test_fault(
        data_dir,
        PrincipalRootMigrationTestFault::JournalPrepared,
    )?;

    for (index, object) in prepared.iter().enumerate() {
        // Reuse the bound, round-trip-verified ciphertext for rollback. A failed
        // commit can decrypt this copy without leaving another plaintext file.
        write_owner_only_new_file(&object.journal.backup_path, &object.encrypted)?;
        if sha256_label(&std::fs::read(&object.journal.backup_path)?)
            != object.journal.backup_sha256
        {
            anyhow::bail!("principal-root migration backup verification failed");
        }
        maybe_inject_principal_root_migration_indexed_fault(
            data_dir,
            PrincipalRootMigrationIndexedFaultStage::Backup,
            index,
        )?;
    }
    File::open(backup_dir)?.sync_all()?;
    for (index, object) in prepared.iter().enumerate() {
        write_owner_only_new_file(&object.journal.stage_path, &object.encrypted)?;
        let staged = std::fs::read(&object.journal.stage_path)?;
        if sha256_label(&staged) != object.journal.encrypted_sha256 {
            anyhow::bail!("principal-root migration staged ciphertext hash mismatch");
        }
        verify_migrated_principal_root_object(
            &staged,
            &plan.principal_id,
            &plan.localhost_root,
            &object.journal.object_uri,
            &protection,
            &data_key,
            &object.journal.plaintext_sha256,
        )?;
        maybe_inject_principal_root_migration_indexed_fault(
            data_dir,
            PrincipalRootMigrationIndexedFaultStage::Stage,
            index,
        )?;
    }
    File::open(&journal.stage_dir)?.sync_all()?;

    journal.phase = PrincipalRootMigrationJournalPhaseV1::Committing;
    write_principal_root_migration_journal(data_dir, &journal)?;
    #[cfg(test)]
    consume_principal_root_migration_test_fault(
        data_dir,
        PrincipalRootMigrationTestFault::JournalCommitting,
    )?;

    for (index, object) in prepared.iter().enumerate() {
        verify_plaintext_migration_target(data_dir, object)?;
        let staged = std::fs::read(&object.journal.stage_path)?;
        if sha256_label(&staged) != object.journal.encrypted_sha256 {
            anyhow::bail!("principal-root migration stage changed before commit");
        }
        verify_migrated_principal_root_object(
            &staged,
            &journal.principal_id,
            &journal.localhost_root,
            &object.journal.object_uri,
            &protection,
            &data_key,
            &object.journal.plaintext_sha256,
        )?;
        tempfile::TempPath::try_from_path(object.journal.stage_path.clone())?
            .persist(&object.path)
            .map_err(|error| error.error)
            .context("failed to atomically commit staged principal-root object")?;
        sync_parent_directory(&object.path)?;
        maybe_inject_principal_root_migration_indexed_fault(
            data_dir,
            PrincipalRootMigrationIndexedFaultStage::Commit,
            index,
        )?;
    }

    for object in &journal.objects {
        verify_journal_encrypted_object(data_dir, &journal, object, &protection, &data_key)?;
    }
    journal.phase = PrincipalRootMigrationJournalPhaseV1::Committed;
    write_principal_root_migration_journal(data_dir, &journal)?;
    #[cfg(test)]
    consume_principal_root_migration_test_fault(
        data_dir,
        PrincipalRootMigrationTestFault::JournalCommitted,
    )?;

    let receipt = principal_root_migration_receipt_from_journal(&journal);
    write_principal_root_migration_receipt(&journal, &receipt)?;
    write_principal_root_migration_cleanup(data_dir, &journal)?;
    cleanup_principal_root_migration_journal(data_dir, &journal)?;
    Ok(receipt)
}

#[cfg(not(unix))]
fn migrate_principal_root_objects_plan_locked(
    _data_dir: &Path,
    _plan: &PrincipalRootMigrationPlanV1,
    _plan_sha256: &str,
    _backup_dir: &Path,
) -> anyhow::Result<PrincipalRootMigrationReceiptV1> {
    Err(unsupported_on_this_platform())
}

/// Start and update readiness: no interrupted migration, no unencrypted
/// declared file, and every label names its root's current key. Reads
/// headers only. Damaged files do not stop Home; their notices (`{path}:
/// {sentence}`) are returned for the caller to print.
pub fn verify_declared_principal_roots_ready(
    data_dir: &Path,
    declarations: &[PrincipalRootUpgradeDeclarationV1],
) -> anyhow::Result<Vec<String>> {
    reads::declared_principal_roots_ready(data_dir, declarations)
}

pub fn migrate_declared_principal_roots_offline<F>(
    data_dir: &Path,
    backup_dir: &Path,
    declarations: F,
) -> anyhow::Result<PrincipalRootUpgradeReceiptV1>
where
    F: FnOnce() -> anyhow::Result<Vec<PrincipalRootUpgradeDeclarationV1>>,
{
    migrate_declared_principal_roots_offline_inner(data_dir, backup_dir, declarations, None)
}

pub(crate) fn migrate_declared_principal_roots_for_update<F>(
    data_dir: &Path,
    backup_dir: &Path,
    declarations: F,
    activation: &crate::install_transaction::SupportActivation<'_>,
) -> anyhow::Result<PrincipalRootUpgradeReceiptV1>
where
    F: FnOnce() -> anyhow::Result<Vec<PrincipalRootUpgradeDeclarationV1>>,
{
    migrate_declared_principal_roots_offline_inner(
        data_dir,
        backup_dir,
        declarations,
        Some(activation),
    )
}

fn migrate_declared_principal_roots_offline_inner<F>(
    data_dir: &Path,
    backup_dir: &Path,
    declarations: F,
    activation: Option<&crate::install_transaction::SupportActivation<'_>>,
) -> anyhow::Result<PrincipalRootUpgradeReceiptV1>
where
    F: FnOnce() -> anyhow::Result<Vec<PrincipalRootUpgradeDeclarationV1>>,
{
    if !data_dir.is_absolute() || !backup_dir.is_absolute() {
        anyhow::bail!("principal-root upgrade data and backup paths must be absolute");
    }
    let expected_backup_parent = data_dir.join("backups");
    if backup_dir.parent() != Some(expected_backup_parent.as_path()) {
        anyhow::bail!("principal-root upgrade backup must be a direct child of data-dir/backups");
    }
    let _host_guard = match activation {
        Some(activation) => {
            crate::host_lock::acquire_principal_root_update_lock(data_dir, activation)?
        }
        None => crate::host_lock::acquire_host_process_lock(
            data_dir,
            "principal-root-upgrade",
            "offline",
        )?,
    };
    let _object_guard = principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    let _lifecycle = lock_principal_root_lifecycle(data_dir)?;
    let declarations = declarations()?;
    if recover_principal_root_migration_journal(data_dir)? {
        anyhow::bail!(
            "recovered an incomplete principal-root migration; rerun the upgrade after reviewing the retained owner-only backup"
        );
    }

    let (notices, plans) = reads::roots_to_protect(data_dir, &declarations)?;
    if plans.is_empty() {
        return Ok(PrincipalRootUpgradeReceiptV1 {
            schema: PRINCIPAL_ROOT_UPGRADE_RECEIPT_SCHEMA.to_string(),
            status: "already_ready".to_string(),
            root_count: 0,
            object_count: 0,
            roots: Vec::new(),
            notices,
        });
    }
    if backup_dir.exists() {
        anyhow::bail!("principal-root upgrade backup directory must not already exist");
    }
    require_principal_root_migration_capacity(data_dir, plans.len())?;
    ensure_no_symlink_components(data_dir, backup_dir)?;
    ensure_safe_backup_parent(&expected_backup_parent)?;
    create_owner_only_dir(backup_dir)?;

    let mut roots = Vec::with_capacity(plans.len());
    for (index, plan) in plans.iter().enumerate() {
        let plan_bytes = serde_json::to_vec_pretty(plan)?;
        let plan_sha256 = sha256_label(&plan_bytes);
        let root_backup_dir = backup_dir.join(format!("root-{index:03}"));
        match migrate_principal_root_objects_plan_locked(
            data_dir,
            plan,
            &plan_sha256,
            &root_backup_dir,
        ) {
            Ok(receipt) => roots.push(receipt),
            Err(error) => {
                if let Err(recovery_error) = recover_principal_root_migration_journal(data_dir) {
                    return Err(anyhow!(
                        "{error}; principal-root upgrade recovery also failed: {recovery_error}"
                    ));
                }
                return Err(error);
            }
        }
    }

    let remaining = preflight_declared_principal_root_upgrade(
        data_dir,
        &declarations,
        PrincipalRootScanMode::Readiness,
    )?;
    if remaining.unencrypted.is_some() {
        anyhow::bail!("principal-root upgrade left declared plaintext objects");
    }
    let receipt = PrincipalRootUpgradeReceiptV1 {
        schema: PRINCIPAL_ROOT_UPGRADE_RECEIPT_SCHEMA.to_string(),
        status: "migrated".to_string(),
        root_count: roots.len(),
        object_count: roots.iter().map(|root| root.object_count).sum(),
        roots,
        notices,
    };
    let receipt_path = backup_dir.join(PRINCIPAL_ROOT_UPGRADE_RECEIPT_FILE);
    write_owner_only_new_file(&receipt_path, &serde_json::to_vec_pretty(&receipt)?)?;
    Ok(receipt)
}

#[derive(Debug, Default)]
struct PrincipalRootUpgradePreflight {
    /// Plan mode: one plan per root with selected plaintext.
    plans: Vec<PrincipalRootMigrationPlanV1>,
    /// Readiness mode: the first root that still holds unencrypted files.
    unencrypted: Option<PrincipalRootMigrationRequiredV1>,
    /// Damaged files in every root; never selected, never a refusal here.
    notices: Vec<PrincipalRootObjectNotice>,
}

fn preflight_declared_principal_root_upgrade(
    data_dir: &Path,
    declarations: &[PrincipalRootUpgradeDeclarationV1],
    mode: PrincipalRootScanMode,
) -> anyhow::Result<PrincipalRootUpgradePreflight> {
    let state = load_auth_state(data_dir)?;
    reads::preflight_declared_principal_root_upgrade_with_state(
        data_dir,
        declarations,
        mode,
        &state,
    )
}

fn require_no_principal_root_migration_journal(data_dir: &Path) -> anyhow::Result<()> {
    let journal_path = principal_root_migration_journal_path(data_dir)?;
    match std::fs::symlink_metadata(&journal_path) {
        Ok(_) => {
            anyhow::bail!(
                "principal-root migration is incomplete; Home readiness is blocked until offline recovery completes"
            )
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => {
            Err(error).context("failed to inspect the principal-root migration readiness journal")
        }
    }
}

#[cfg(unix)]
fn ensure_safe_backup_parent(path: &Path) -> anyhow::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                anyhow::bail!(
                    "principal-root upgrade backup parent must be a non-symlink directory"
                );
            }
            Ok(())
        }
        Err(error) if error.kind() == ErrorKind::NotFound => create_owner_only_dir(path),
        Err(error) => Err(error).context("failed to inspect principal-root upgrade backup parent"),
    }
}

#[cfg(not(unix))]
fn ensure_safe_backup_parent(_path: &Path) -> anyhow::Result<()> {
    Err(unsupported_on_this_platform())
}

fn validate_principal_root_migration_plan(
    data_dir: &Path,
    plan: &PrincipalRootMigrationPlanV1,
) -> anyhow::Result<()> {
    if plan.schema != PRINCIPAL_ROOT_MIGRATION_PLAN_SCHEMA {
        anyhow::bail!("unsupported principal-root migration plan schema");
    }
    reads::validate_migration_object_binding_in_state(
        data_dir,
        &plan.principal_id,
        &plan.localhost_root,
        &plan.localhost_root,
    )?;
    if plan.objects.is_empty() || plan.objects.len() > MAX_MIGRATION_OBJECTS {
        anyhow::bail!("migration plan must select 1-64 objects");
    }
    let mut uris = std::collections::BTreeSet::new();
    for selection in &plan.objects {
        reads::validate_migration_object_binding_in_state(
            data_dir,
            &plan.principal_id,
            &plan.localhost_root,
            &selection.object_uri,
        )?;
        if !is_sha256_label(&selection.plaintext_sha256) {
            anyhow::bail!("migration plaintext hash must be sha256:<64 lowercase hex>");
        }
        if !uris.insert(selection.object_uri.as_str()) {
            anyhow::bail!("migration plan contains duplicate object URIs");
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn encrypt_principal_root_object_bytes(
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    protection: &PrincipalRootProtectionV1,
    data_key: &[u8; 32],
    plaintext: &[u8],
) -> anyhow::Result<Vec<u8>> {
    let mut nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let mut envelope = PrincipalRootObjectEnvelopeV1 {
        schema: PRINCIPAL_ROOT_OBJECT_SCHEMA.to_string(),
        principal_id: principal_id.to_string(),
        localhost_root: localhost_root.to_string(),
        data_key_id: protection.data_key_id.clone(),
        object_uri: object_uri.to_string(),
        cipher: DEFAULT_PRINCIPAL_ROOT_CIPHER.to_string(),
        nonce: b64_url(&nonce),
        ciphertext: String::new(),
    };
    envelope.ciphertext = encrypt_aes256_gcm_bytes_with_aad(
        data_key,
        &nonce,
        plaintext,
        principal_root_object_aad(&envelope).as_bytes(),
    )?;
    serde_json::to_vec_pretty(&envelope).map_err(Into::into)
}

fn verify_migrated_principal_root_object(
    encrypted: &[u8],
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    protection: &PrincipalRootProtectionV1,
    data_key: &[u8; 32],
    plaintext_sha256: &str,
) -> anyhow::Result<()> {
    decrypt_migrated_principal_root_object(
        encrypted,
        principal_id,
        localhost_root,
        object_uri,
        protection,
        data_key,
        plaintext_sha256,
    )
    .map(|_| ())
}

fn decrypt_migrated_principal_root_object(
    encrypted: &[u8],
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
    protection: &PrincipalRootProtectionV1,
    data_key: &[u8; 32],
    plaintext_sha256: &str,
) -> anyhow::Result<zeroize::Zeroizing<Vec<u8>>> {
    let envelope: PrincipalRootObjectEnvelopeV1 = serde_json::from_slice(encrypted)?;
    validate_principal_root_object_envelope(
        &envelope,
        principal_id,
        localhost_root,
        &protection.data_key_id,
        object_uri,
    )?;
    let nonce = b64_url_decode(&envelope.nonce)?;
    if nonce.len() != 12 {
        anyhow::bail!("principal-root object nonce must be 12 bytes");
    }
    let ciphertext = b64_url_decode(&envelope.ciphertext)?;
    let plaintext = decrypt_aes256_gcm_bytes_with_aad(
        data_key,
        &nonce,
        &ciphertext,
        principal_root_object_aad(&envelope).as_bytes(),
    )?;
    if sha256_label(&plaintext) != plaintext_sha256 {
        anyhow::bail!("principal-root migration round-trip verification failed");
    }
    Ok(plaintext)
}

fn decrypt_migration_backup(
    bytes: &[u8],
    journal: &PrincipalRootMigrationJournalV1,
    object: &PrincipalRootMigrationJournalObjectV1,
    protection: &PrincipalRootProtectionV1,
    data_key: &[u8; 32],
) -> anyhow::Result<zeroize::Zeroizing<Vec<u8>>> {
    decrypt_migrated_principal_root_object(
        bytes,
        &journal.principal_id,
        &journal.localhost_root,
        &object.object_uri,
        protection,
        data_key,
        &object.plaintext_sha256,
    )
}

#[cfg(unix)]
fn verify_plaintext_migration_target(
    data_dir: &Path,
    object: &PreparedPrincipalRootMigrationObject,
) -> anyhow::Result<()> {
    ensure_no_symlink_components(data_dir, &object.path)?;
    let metadata = std::fs::symlink_metadata(&object.path)?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        anyhow::bail!("selected migration object changed type before commit");
    }
    if sha256_label(&std::fs::read(&object.path)?) != object.journal.plaintext_sha256 {
        anyhow::bail!("selected migration object changed before commit");
    }
    Ok(())
}

fn principal_root_migration_journal_path(data_dir: &Path) -> anyhow::Result<PathBuf> {
    let auth_state = auth_state_path(data_dir)?;
    Ok(auth_state.with_file_name(PRINCIPAL_ROOT_MIGRATION_JOURNAL_FILE))
}

#[cfg(unix)]
fn write_principal_root_migration_journal(
    data_dir: &Path,
    journal: &PrincipalRootMigrationJournalV1,
) -> anyhow::Result<()> {
    validate_principal_root_migration_journal(data_dir, journal)?;
    let bytes = serde_json::to_vec_pretty(journal)?;
    if bytes.len() > 256 * 1024 {
        anyhow::bail!("principal-root migration journal exceeds 256 KiB");
    }
    durable_atomic_replace(
        &principal_root_migration_journal_path(data_dir)?,
        &bytes,
        0o600,
    )
}

fn validate_principal_root_migration_journal(
    data_dir: &Path,
    journal: &PrincipalRootMigrationJournalV1,
) -> anyhow::Result<()> {
    if journal.schema != PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA
        && journal.schema != LEGACY_PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA
    {
        anyhow::bail!("unsupported principal-root migration journal schema");
    }
    if !is_sha256_label(&journal.plan_sha256)
        || !journal.backup_dir.is_absolute()
        || !journal.stage_dir.is_absolute()
    {
        anyhow::bail!("principal-root migration journal plan hash is invalid");
    }
    reads::validate_migration_object_binding_in_state(
        data_dir,
        &journal.principal_id,
        &journal.localhost_root,
        &journal.localhost_root,
    )?;
    if journal.objects.is_empty() || journal.objects.len() > MAX_MIGRATION_OBJECTS {
        anyhow::bail!("principal-root migration journal object count is invalid");
    }
    let mut uris = std::collections::BTreeSet::new();
    for (index, object) in journal.objects.iter().enumerate() {
        let suffix = if journal.schema == LEGACY_PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA {
            "plaintext"
        } else {
            "encrypted"
        };
        let expected_backup_name = format!(
            "{index:03}-{}.{suffix}.backup",
            &hex::encode(Sha256::digest(object.object_uri.as_bytes()))[..24]
        );
        reads::validate_migration_object_binding_in_state(
            data_dir,
            &journal.principal_id,
            &journal.localhost_root,
            &object.object_uri,
        )?;
        if !uris.insert(object.object_uri.as_str())
            || !is_sha256_label(&object.plaintext_sha256)
            || !is_sha256_label(&object.backup_sha256)
            || !is_sha256_label(&object.encrypted_sha256)
            || object.backup_path.parent() != Some(journal.backup_dir.as_path())
            || object.backup_path.file_name() != Some(std::ffi::OsStr::new(&expected_backup_name))
            || object.stage_path.parent() != Some(journal.stage_dir.as_path())
            || (journal.schema == PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA
                && object.backup_sha256 != object.encrypted_sha256)
            || (journal.schema == LEGACY_PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA
                && object.backup_sha256 != object.plaintext_sha256)
        {
            anyhow::bail!("principal-root migration journal object is invalid");
        }
    }
    Ok(())
}

fn recover_principal_root_migration_journal(data_dir: &Path) -> anyhow::Result<bool> {
    let path = principal_root_migration_journal_path(data_dir)?;
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err).context("failed to inspect principal-root migration journal"),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        anyhow::bail!("principal-root migration journal must be a regular non-symlink file");
    }
    if metadata.len() > 256 * 1024 {
        anyhow::bail!("principal-root migration journal exceeds 256 KiB");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !crate::auth_state_files::is_exact_private_file_mode(metadata.permissions().mode()) {
            anyhow::bail!("principal-root migration journal must be owner-only");
        }
    }
    let journal: PrincipalRootMigrationJournalV1 =
        serde_json::from_slice(&std::fs::read(&path)?)
            .context("failed to decode principal-root migration journal")?;
    validate_principal_root_migration_journal(data_dir, &journal)?;
    let protection =
        load_principal_root_protection(data_dir, &journal.principal_id, &journal.localhost_root)?
            .ok_or_else(|| anyhow!("principal-root migration journal has no existing protection"))?;
    if protection.data_key_id != journal.data_key_id {
        anyhow::bail!("principal-root migration journal protection binding mismatch");
    }
    let data_key = principal_root_data_key_from_protection(data_dir, &protection)?;

    match journal.phase {
        PrincipalRootMigrationJournalPhaseV1::Prepared => {
            for object in &journal.objects {
                verify_journal_plaintext_object(data_dir, &journal, object)?;
            }
        }
        PrincipalRootMigrationJournalPhaseV1::Committing => {
            for object in &journal.objects {
                restore_journal_plaintext_object(data_dir, &journal, object)?;
            }
        }
        PrincipalRootMigrationJournalPhaseV1::Committed => {
            let retain_encrypted = journal.objects.iter().all(|object| {
                verify_journal_encrypted_object(data_dir, &journal, object, &protection, &data_key)
                    .is_ok()
            });
            if retain_encrypted {
                let receipt = principal_root_migration_receipt_from_journal(&journal);
                write_principal_root_migration_receipt(&journal, &receipt)?;
                write_principal_root_migration_cleanup(data_dir, &journal)?;
            } else {
                for object in &journal.objects {
                    restore_journal_plaintext_object(data_dir, &journal, object)?;
                }
                remove_principal_root_migration_receipt(&journal)?;
                remove_principal_root_migration_cleanup(data_dir, &journal)?;
            }
        }
    }
    cleanup_principal_root_migration_journal(data_dir, &journal)?;
    Ok(true)
}

fn principal_root_migration_receipt_from_journal(
    journal: &PrincipalRootMigrationJournalV1,
) -> PrincipalRootMigrationReceiptV1 {
    let objects = journal
        .objects
        .iter()
        .map(|object| PrincipalRootMigrationObjectReceiptV1 {
            object_uri_sha256: sha256_label(object.object_uri.as_bytes()),
            plaintext_sha256: object.plaintext_sha256.clone(),
            backup_sha256: object.backup_sha256.clone(),
            encrypted_sha256: object.encrypted_sha256.clone(),
            round_trip_verified: true,
        })
        .collect::<Vec<_>>();
    PrincipalRootMigrationReceiptV1 {
        schema: PRINCIPAL_ROOT_MIGRATION_RECEIPT_SCHEMA.to_string(),
        status: "migrated".to_string(),
        plan_sha256: journal.plan_sha256.clone(),
        principal_binding_sha256: sha256_label(
            format!("{}\n{}", journal.principal_id, journal.localhost_root).as_bytes(),
        ),
        object_count: objects.len(),
        objects,
    }
}

fn write_principal_root_migration_receipt(
    journal: &PrincipalRootMigrationJournalV1,
    receipt: &PrincipalRootMigrationReceiptV1,
) -> anyhow::Result<()> {
    let path = journal
        .backup_dir
        .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE);
    let bytes = serde_json::to_vec_pretty(receipt)?;
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                anyhow::bail!(
                    "principal-root migration receipt must be a regular non-symlink file"
                );
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if !crate::auth_state_files::is_exact_private_file_mode(
                    metadata.permissions().mode(),
                ) {
                    anyhow::bail!("principal-root migration receipt must be owner-only");
                }
            }
            let present = std::fs::read(&path)?;
            if !bytes.starts_with(&present) {
                anyhow::bail!("principal-root migration receipt changed unexpectedly");
            }
            if present != bytes {
                // An older version wrote it in place and was stopped halfway.
                atomic_write(&path, &bytes)?;
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            write_owner_only_new_file(&path, &bytes)?;
        }
        Err(error) => {
            return Err(error).context("failed to inspect principal-root migration receipt")
        }
    }
    Ok(())
}

fn remove_principal_root_migration_receipt(
    journal: &PrincipalRootMigrationJournalV1,
) -> anyhow::Result<()> {
    let path = journal
        .backup_dir
        .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE);
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_file() {
                anyhow::bail!(
                    "principal-root migration receipt must be a regular non-symlink file"
                );
            }
            std::fs::remove_file(&path)?;
            sync_parent_directory(&path)?;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).context("failed to inspect principal-root migration receipt")
        }
    }
    Ok(())
}

fn verify_journal_plaintext_object(
    data_dir: &Path,
    journal: &PrincipalRootMigrationJournalV1,
    object: &PrincipalRootMigrationJournalObjectV1,
) -> anyhow::Result<()> {
    let path = rooted_localhost_fs_path(data_dir, &object.object_uri)
        .ok_or_else(|| anyhow!("principal-root migration journal object path is invalid"))?;
    ensure_no_symlink_components(data_dir, &path)?;
    reads::validate_migration_object_binding_in_state(
        data_dir,
        &journal.principal_id,
        &journal.localhost_root,
        &object.object_uri,
    )?;
    let metadata = std::fs::symlink_metadata(&path)?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        anyhow::bail!("selected migration object changed type before recovery");
    }
    if sha256_label(&std::fs::read(path)?) != object.plaintext_sha256 {
        anyhow::bail!("selected migration object changed before recovery");
    }
    Ok(())
}

fn verify_journal_encrypted_object(
    data_dir: &Path,
    journal: &PrincipalRootMigrationJournalV1,
    object: &PrincipalRootMigrationJournalObjectV1,
    protection: &PrincipalRootProtectionV1,
    data_key: &[u8; 32],
) -> anyhow::Result<()> {
    let path = rooted_localhost_fs_path(data_dir, &object.object_uri)
        .ok_or_else(|| anyhow!("principal-root migration journal object path is invalid"))?;
    ensure_no_symlink_components(data_dir, &path)?;
    let metadata = std::fs::symlink_metadata(&path)?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        anyhow::bail!("migrated principal-root object must be a regular non-symlink file");
    }
    let encrypted = std::fs::read(&path)?;
    if sha256_label(&encrypted) != object.encrypted_sha256 {
        anyhow::bail!("migrated principal-root object ciphertext hash mismatch");
    }
    verify_migrated_principal_root_object(
        &encrypted,
        &journal.principal_id,
        &journal.localhost_root,
        &object.object_uri,
        protection,
        data_key,
        &object.plaintext_sha256,
    )
}

fn restore_journal_plaintext_object(
    data_dir: &Path,
    journal: &PrincipalRootMigrationJournalV1,
    object: &PrincipalRootMigrationJournalObjectV1,
) -> anyhow::Result<()> {
    let directory = open_migration_backup_directory(&journal.backup_dir)?;
    let (_, backup) = read_migration_cleanup_file(
        &directory,
        object
            .backup_path
            .file_name()
            .ok_or_else(|| anyhow!("migration backup filename is missing"))?,
        MAX_MIGRATION_OBJECT_BYTES * 2,
    )?
    .ok_or_else(|| anyhow!("principal-root migration backup is missing"))?;
    if sha256_label(&backup) != object.backup_sha256 {
        anyhow::bail!("principal-root migration backup hash mismatch");
    }
    let plaintext = if journal.schema == LEGACY_PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA {
        zeroize::Zeroizing::new(backup)
    } else {
        let protection = load_principal_root_protection(
            data_dir,
            &journal.principal_id,
            &journal.localhost_root,
        )?
        .ok_or_else(|| anyhow!("migration backup protection is missing"))?;
        if protection.data_key_id != journal.data_key_id {
            anyhow::bail!("migration backup protection binding mismatch");
        }
        let data_key = principal_root_data_key_from_protection(data_dir, &protection)?;
        decrypt_migration_backup(&backup, journal, object, &protection, &data_key)?
    };
    if sha256_label(&plaintext) != object.plaintext_sha256 {
        anyhow::bail!("principal-root migration backup plaintext hash mismatch");
    }
    let path = rooted_localhost_fs_path(data_dir, &object.object_uri)
        .ok_or_else(|| anyhow!("principal-root migration journal object path is invalid"))?;
    ensure_no_symlink_components(data_dir, &path)?;
    reads::validate_migration_object_binding_in_state(
        data_dir,
        &journal.principal_id,
        &journal.localhost_root,
        &object.object_uri,
    )?;
    durable_atomic_replace(&path, &plaintext, object.original_mode)?;
    if sha256_label(&std::fs::read(path)?) != object.plaintext_sha256 {
        anyhow::bail!("principal-root migration rollback verification failed");
    }
    Ok(())
}

fn cleanup_principal_root_migration_journal(
    data_dir: &Path,
    journal: &PrincipalRootMigrationJournalV1,
) -> anyhow::Result<()> {
    for object in &journal.objects {
        match std::fs::remove_file(&object.stage_path) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(err).context("failed to remove migration stage object"),
        }
    }
    if journal.stage_dir.is_dir() {
        elastos_common::durable_file::remove_leftovers(&journal.stage_dir)?;
    }
    match std::fs::remove_dir(&journal.stage_dir) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(err).context("failed to remove migration stage directory"),
    }
    let journal_path = principal_root_migration_journal_path(data_dir)?;
    std::fs::remove_file(&journal_path)?;
    sync_parent_directory(&journal_path)
}

fn principal_root_migration_cleanup_dir(data_dir: &Path) -> anyhow::Result<PathBuf> {
    Ok(auth_state_path(data_dir)?.with_file_name(PRINCIPAL_ROOT_MIGRATION_CLEANUP_DIR))
}

fn migration_cleanup_record_name(journal: &PrincipalRootMigrationJournalV1) -> String {
    let identity = format!("{}\n{}", journal.backup_dir.display(), journal.plan_sha256);
    format!("{}.json", &sha256_label(identity.as_bytes())[7..])
}

#[derive(Debug)]
struct MigrationCleanupCapacityReached;

impl std::fmt::Display for MigrationCleanupCapacityReached {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("migration cleanup records need owner reconciliation before another migration")
    }
}

impl std::error::Error for MigrationCleanupCapacityReached {}

// The lifecycle lock keeps this admission valid until every admitted root has
// committed. Recovery can always finish a previously committed journal, even
// if an older writer exceeded this bound before recording its cleanup owner.
fn require_principal_root_migration_capacity(
    data_dir: &Path,
    additional: usize,
) -> anyhow::Result<()> {
    let directory = principal_root_migration_cleanup_dir(data_dir)?;
    ensure_regular_auth_parent(
        data_dir,
        directory
            .parent()
            .ok_or_else(|| anyhow!("migration cleanup directory parent is missing"))?,
    )?;
    ensure_auth_owner_only_directory(&directory)?;
    let existing = std::fs::read_dir(&directory)?
        .take(MAX_MIGRATION_CLEANUP_RECORDS + 1)
        .try_fold(0usize, |count, entry| entry.map(|_| count + 1))?;
    if existing
        .checked_add(additional)
        .is_none_or(|count| count > MAX_MIGRATION_CLEANUP_RECORDS)
    {
        return Err(MigrationCleanupCapacityReached.into());
    }
    Ok(())
}

fn write_principal_root_migration_cleanup(
    data_dir: &Path,
    journal: &PrincipalRootMigrationJournalV1,
) -> anyhow::Result<()> {
    let backup = open_migration_backup_directory(&journal.backup_dir)?;
    write_principal_root_migration_cleanup_with_directory(data_dir, journal, &backup)
}

fn write_principal_root_migration_cleanup_with_directory(
    data_dir: &Path,
    journal: &PrincipalRootMigrationJournalV1,
    backup: &File,
) -> anyhow::Result<()> {
    validate_principal_root_migration_journal(data_dir, journal)?;
    if journal.phase != PrincipalRootMigrationJournalPhaseV1::Committed {
        anyhow::bail!("migration cleanup requires a committed migration");
    }
    let (backup_device, backup_inode) = migration_file_identity(backup)?;
    let current = open_migration_backup_directory(&journal.backup_dir)?;
    if migration_file_identity(&current)? != (backup_device, backup_inode) {
        anyhow::bail!("migration cleanup backup directory changed before ownership was recorded");
    }
    let directory = principal_root_migration_cleanup_dir(data_dir)?;
    ensure_regular_auth_parent(
        data_dir,
        directory
            .parent()
            .ok_or_else(|| anyhow!("migration cleanup directory parent is missing"))?,
    )?;
    ensure_auth_owner_only_directory(&directory)?;
    let record = PrincipalRootMigrationCleanupV1 {
        schema: PRINCIPAL_ROOT_MIGRATION_CLEANUP_SCHEMA.to_string(),
        journal: journal.clone(),
        backup_device,
        backup_inode,
    };
    durable_atomic_replace(
        &directory.join(migration_cleanup_record_name(journal)),
        &serde_json::to_vec_pretty(&record)?,
        0o600,
    )
}

fn remove_principal_root_migration_cleanup(
    data_dir: &Path,
    journal: &PrincipalRootMigrationJournalV1,
) -> anyhow::Result<()> {
    let path = principal_root_migration_cleanup_dir(data_dir)?;
    if !path.exists() {
        return Ok(());
    }
    ensure_no_symlink_components(data_dir, &path)?;
    let directory = open_migration_backup_directory(&path)?;
    let name = std::ffi::OsString::from(migration_cleanup_record_name(journal));
    if let Some((file, bytes)) = read_migration_cleanup_file(&directory, &name, 256 * 1024)? {
        let record: PrincipalRootMigrationCleanupV1 = serde_json::from_slice(&bytes)?;
        if record.schema != PRINCIPAL_ROOT_MIGRATION_CLEANUP_SCHEMA
            || record.journal.backup_dir != journal.backup_dir
            || record.journal.plan_sha256 != journal.plan_sha256
        {
            anyhow::bail!("migration rollback cleanup record binding changed");
        }
        unlink_migration_cleanup_file(&directory, &name, &file)?;
        directory.sync_all()?;
    }
    Ok(())
}

/// An operator supplies the original plan for a legacy manual backup outside
/// Runtime's discoverable layouts. The accepted Home caller holds its writer.
pub(crate) fn reconcile_legacy_principal_root_migration(
    data_dir: &Path,
    plan_path: &Path,
    backup_dir: &Path,
    binary: &Path,
    writer: &crate::install_transaction::InstallationGuard,
) -> anyhow::Result<()> {
    if !data_dir.is_absolute() || !plan_path.is_absolute() || !backup_dir.is_absolute() {
        anyhow::bail!("legacy migration data, plan and backup paths must be absolute");
    }
    writer.require_binary(binary)?;
    if crate::install_transaction::InstallTransaction::has_pending_recovery(binary) {
        anyhow::bail!("retain migration backups until release recovery finishes");
    }
    let _guard = principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    let _lifecycle = lock_principal_root_lifecycle(data_dir)?;
    require_no_principal_root_migration_journal(data_dir)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let mut file = options.open(plan_path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > 256 * 1024 {
        anyhow::bail!("legacy migration plan must be a bounded regular file");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != unsafe { libc::geteuid() }
            || metadata.nlink() != 1
            || !crate::auth_state_files::is_exact_private_file_mode(metadata.permissions().mode())
        {
            anyhow::bail!("legacy migration plan must be owner-only with one link");
        }
    }
    let mut bytes = Vec::new();
    (&mut file).take(256 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 256 * 1024 {
        anyhow::bail!("legacy migration plan exceeds its bound");
    }
    let plan: PrincipalRootMigrationPlanV1 = serde_json::from_slice(&bytes)?;
    validate_principal_root_migration_plan(data_dir, &plan)?;
    let directory = open_migration_backup_directory(backup_dir)?;
    let (_, receipt_bytes) = read_migration_cleanup_file(
        &directory,
        std::ffi::OsStr::new(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE),
        256 * 1024,
    )?
    .ok_or_else(|| anyhow!("legacy manual migration receipt is missing"))?;
    let receipt: PrincipalRootMigrationReceiptV1 = serde_json::from_slice(&receipt_bytes)?;
    if receipt.plan_sha256 != sha256_label(&bytes) {
        anyhow::bail!("legacy migration receipt differs from the supplied original plan");
    }
    let declarations = [PrincipalRootUpgradeDeclarationV1 {
        principal_id: plan.principal_id,
        localhost_root: plan.localhost_root,
        inventory: plan
            .objects
            .into_iter()
            .map(|object| PrincipalRootProtectedObjectDeclarationV1::exact(object.object_uri))
            .collect(),
    }];
    if preflight_declared_principal_root_upgrade(
        data_dir,
        &declarations,
        PrincipalRootScanMode::Readiness,
    )?
    .unencrypted
    .is_some()
    {
        anyhow::bail!("legacy migration objects still need encryption; retain the backup");
    }
    import_legacy_migration_cleanup(data_dir, backup_dir, &declarations, Some(&receipt))
}

/// The caller has accepted the exact Home generation. Its installation writer
/// guard fences new release activation while cleanup checks readiness. Migration
/// and update preflight never call this function.
pub(crate) fn finalize_declared_principal_root_migrations(
    data_dir: &Path,
    declarations: &[PrincipalRootUpgradeDeclarationV1],
    binary: &Path,
    writer: &crate::install_transaction::InstallationGuard,
) -> anyhow::Result<usize> {
    writer.require_binary(binary)?;
    if crate::install_transaction::InstallTransaction::has_pending_recovery(binary) {
        anyhow::bail!("retain migration backups until release recovery and Home acceptance finish");
    }
    let _guard = principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    let _lifecycle = lock_principal_root_lifecycle(data_dir)?;
    require_no_principal_root_migration_journal(data_dir)?;
    let preflight = preflight_declared_principal_root_upgrade(
        data_dir,
        declarations,
        PrincipalRootScanMode::Readiness,
    )?;
    if preflight.unencrypted.is_some() {
        anyhow::bail!("retain migration backups until all configured principal roots are ready");
    }
    let path = principal_root_migration_cleanup_dir(data_dir)?;
    let mut removed = 0;
    // Each pass imports legacy backups up to record capacity, then drains one
    // bounded record batch, so every discoverable backup is handled this call.
    loop {
        let legacy_pending =
            import_legacy_principal_root_migration_cleanups(data_dir, declarations)?;
        if !path.exists() {
            return Ok(removed);
        }
        ensure_no_symlink_components(data_dir, &path)?;
        let directory = open_migration_backup_directory(&path)?;
        let mut names = std::fs::read_dir(&path)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .take(MAX_MIGRATION_CLEANUP_RECORDS + 1)
            .collect::<Result<Vec<_>, _>>()?;
        let records_pending = names.len() > MAX_MIGRATION_CLEANUP_RECORDS;
        names.truncate(MAX_MIGRATION_CLEANUP_RECORDS);
        names.sort();
        for name in names {
            let (record_file, bytes) = read_migration_cleanup_file(&directory, &name, 256 * 1024)?
                .ok_or_else(|| anyhow!("migration cleanup record disappeared"))?;
            let record: PrincipalRootMigrationCleanupV1 = serde_json::from_slice(&bytes)?;
            if record.schema != PRINCIPAL_ROOT_MIGRATION_CLEANUP_SCHEMA
                || record.journal.phase != PrincipalRootMigrationJournalPhaseV1::Committed
                || name != std::ffi::OsStr::new(&migration_cleanup_record_name(&record.journal))
            {
                anyhow::bail!("migration cleanup record has an invalid binding");
            }
            validate_principal_root_migration_journal(data_dir, &record.journal)?;
            removed += finalize_principal_root_migration_cleanup(data_dir, &record)?;
            unlink_migration_cleanup_file(&directory, &name, &record_file)?;
            directory.sync_all()?;
        }
        if !legacy_pending && !records_pending {
            return Ok(removed);
        }
    }
}

fn finalize_principal_root_migration_cleanup(
    data_dir: &Path,
    record: &PrincipalRootMigrationCleanupV1,
) -> anyhow::Result<usize> {
    let journal = &record.journal;
    require_no_principal_root_migration_journal(data_dir)?;
    let directory = open_migration_backup_directory(&journal.backup_dir)?;
    if migration_file_identity(&directory)? != (record.backup_device, record.backup_inode) {
        anyhow::bail!("migration backup directory changed; owner reconciliation is required");
    }
    let (_, receipt_bytes) = read_migration_cleanup_file(
        &directory,
        std::ffi::OsStr::new(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE),
        256 * 1024,
    )?
    .ok_or_else(|| anyhow!("migration cleanup receipt is missing"))?;
    let receipt: PrincipalRootMigrationReceiptV1 = serde_json::from_slice(&receipt_bytes)?;
    if receipt != principal_root_migration_receipt_from_journal(journal) {
        anyhow::bail!("migration cleanup receipt binding changed");
    }
    let protection =
        load_principal_root_protection(data_dir, &journal.principal_id, &journal.localhost_root)?
            .ok_or_else(|| anyhow!("migration cleanup protection is missing"))?;
    if protection.data_key_id != journal.data_key_id {
        anyhow::bail!("migration cleanup protection binding changed");
    }
    let data_key = principal_root_data_key_from_protection(data_dir, &protection)?;
    let mut files = Vec::new();
    for object in &journal.objects {
        let active = rooted_localhost_fs_path(data_dir, &object.object_uri)
            .ok_or_else(|| anyhow!("migration cleanup object path is invalid"))?;
        ensure_no_symlink_components(data_dir, &active)?;
        // Active objects can have changed after migration. Verify their current
        // authenticated envelope rather than requiring the original content hash.
        read_principal_root_object_locked(
            data_dir,
            &journal.principal_id,
            &journal.localhost_root,
            &object.object_uri,
            &active,
        )?;
        let name = object
            .backup_path
            .file_name()
            .ok_or_else(|| anyhow!("migration cleanup backup filename is missing"))?;
        if let Some((file, bytes)) =
            read_migration_cleanup_file(&directory, name, MAX_MIGRATION_OBJECT_BYTES * 2)?
        {
            if sha256_label(&bytes) != object.backup_sha256 {
                anyhow::bail!("migration cleanup backup hash changed; retain it for owner review");
            }
            if journal.schema == PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA {
                decrypt_migration_backup(&bytes, journal, object, &protection, &data_key)?;
            }
            files.push((name.to_os_string(), file));
        }
    }
    let removed = files.len();
    for (name, file) in files {
        require_no_principal_root_migration_journal(data_dir)?;
        unlink_migration_cleanup_file(&directory, &name, &file)?;
    }
    directory.sync_all()?;
    Ok(removed)
}

/// Home start runs the full readiness proof only when a cleanup record or a
/// backup payload in a discoverable Runtime backup directory remains.
pub(crate) fn principal_root_migration_cleanup_pending(data_dir: &Path) -> anyhow::Result<bool> {
    fn holds_payload(directory: &Path, depth: usize) -> std::io::Result<bool> {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.ends_with(".backup")
                || (depth == 0
                    && name.starts_with("root-")
                    && entry.file_type()?.is_dir()
                    && holds_payload(&entry.path(), 1)?)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
    let records = principal_root_migration_cleanup_dir(data_dir)?;
    if records.is_dir() && std::fs::read_dir(&records)?.next().is_some() {
        return Ok(true);
    }
    let parent = data_dir.join("backups");
    if !parent.is_dir() {
        return Ok(false);
    }
    for entry in std::fs::read_dir(&parent)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if (name.starts_with("principal-root-migration-")
            || name.starts_with("principal-root-upgrade-"))
            && entry.file_type()?.is_dir()
            && holds_payload(&entry.path(), 0)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Older releases left receipts but no cleanup record. Only the two Runtime
/// directory layouts are discovered automatically. Manual, receipt-less and
/// ambiguous copies remain with their owner for explicit reconciliation.
/// Returns true when record capacity stopped the import before every candidate.
fn import_legacy_principal_root_migration_cleanups(
    data_dir: &Path,
    declarations: &[PrincipalRootUpgradeDeclarationV1],
) -> anyhow::Result<bool> {
    let parent = data_dir.join("backups");
    if !parent.exists() {
        return Ok(false);
    }
    ensure_no_symlink_components(data_dir, &parent)?;
    // Stream retained history with bounded per-receipt reads. Receipt-only
    // completed directories consume neither active capacity nor batch memory.
    let candidates = std::fs::read_dir(&parent)?.filter_map(|entry| match entry {
        Ok(entry)
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("principal-root-migration-")
                || entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("principal-root-upgrade-") =>
        {
            Some(Ok(entry.path()))
        }
        Ok(_) => None,
        Err(error) => Some(Err(error)),
    });
    for candidate in candidates {
        let candidate = candidate?;
        let result = (|| {
            let directory = open_migration_backup_directory(&candidate)?;
            if candidate
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("principal-root-upgrade-")
            {
                let (_, bytes) = read_migration_cleanup_file(
                    &directory,
                    std::ffi::OsStr::new(PRINCIPAL_ROOT_UPGRADE_RECEIPT_FILE),
                    256 * 1024,
                )?
                .ok_or_else(|| anyhow!("legacy upgrade has no committed receipt"))?;
                let receipt: PrincipalRootUpgradeReceiptV1 = serde_json::from_slice(&bytes)?;
                if receipt.schema != PRINCIPAL_ROOT_UPGRADE_RECEIPT_SCHEMA
                    || receipt.status != "migrated"
                    || receipt.root_count != receipt.roots.len()
                    || receipt.roots.is_empty()
                    || receipt.roots.len() > MAX_MIGRATION_CLEANUP_RECORDS
                    || receipt.object_count
                        != receipt
                            .roots
                            .iter()
                            .map(|root| root.object_count)
                            .sum::<usize>()
                {
                    anyhow::bail!("legacy upgrade receipt is ambiguous");
                }
                let expected_names = std::iter::once(std::ffi::OsString::from(
                    PRINCIPAL_ROOT_UPGRADE_RECEIPT_FILE,
                ))
                .chain(
                    (0..receipt.roots.len())
                        .map(|index| std::ffi::OsString::from(format!("root-{index:03}"))),
                )
                .collect::<std::collections::BTreeSet<_>>();
                let names = std::fs::read_dir(&candidate)?
                    .map(|entry| entry.map(|entry| entry.file_name()))
                    .take(MAX_MIGRATION_CLEANUP_RECORDS + 2)
                    .collect::<Result<Vec<_>, _>>()?;
                if names.len() != expected_names.len()
                    || names.iter().any(|name| !expected_names.contains(name))
                {
                    anyhow::bail!("legacy upgrade directory contains ambiguous files; owner reconciliation is required");
                }
                for (index, root_receipt) in receipt.roots.iter().enumerate() {
                    import_legacy_migration_cleanup(
                        data_dir,
                        &candidate.join(format!("root-{index:03}")),
                        declarations,
                        Some(root_receipt),
                    )?;
                }
            } else {
                import_legacy_migration_cleanup(data_dir, &candidate, declarations, None)?;
            }
            Ok::<_, anyhow::Error>(())
        })();
        match result {
            Err(error) if error.is::<MigrationCleanupCapacityReached>() => return Ok(true),
            Err(error) => {
                tracing::warn!(error = %error, "Migration backup retained. Its owner must reconcile the legacy receipt and payload.")
            }
            Ok(()) => {}
        }
    }
    Ok(false)
}

fn import_legacy_migration_cleanup(
    data_dir: &Path,
    backup_dir: &Path,
    declarations: &[PrincipalRootUpgradeDeclarationV1],
    expected_receipt: Option<&PrincipalRootMigrationReceiptV1>,
) -> anyhow::Result<()> {
    if backup_dir.starts_with(data_dir) {
        ensure_no_symlink_components(data_dir, backup_dir)?;
    }
    let directory = open_migration_backup_directory(backup_dir)?;
    let (_, bytes) = read_migration_cleanup_file(
        &directory,
        std::ffi::OsStr::new(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE),
        256 * 1024,
    )?
    .ok_or_else(|| anyhow!("legacy migration has no committed receipt"))?;
    let receipt: PrincipalRootMigrationReceiptV1 = serde_json::from_slice(&bytes)?;
    if expected_receipt.is_some_and(|expected| expected != &receipt)
        || receipt.schema != PRINCIPAL_ROOT_MIGRATION_RECEIPT_SCHEMA
        || receipt.status != "migrated"
        || receipt.object_count == 0
        || receipt.object_count > MAX_MIGRATION_OBJECTS
        || receipt.object_count != receipt.objects.len()
        || !is_sha256_label(&receipt.plan_sha256)
    {
        anyhow::bail!("legacy migration receipt is ambiguous");
    }
    let names = std::fs::read_dir(backup_dir)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .take(MAX_MIGRATION_OBJECTS + 2)
        .collect::<Result<Vec<_>, _>>()?;
    if names.len() == 1 && names[0] == PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE {
        return Ok(()); // The proof directory has already lost its payload.
    }
    let declaration = declarations
        .iter()
        .find(|declaration| {
            sha256_label(
                format!(
                    "{}\n{}",
                    declaration.principal_id, declaration.localhost_root
                )
                .as_bytes(),
            ) == receipt.principal_binding_sha256
        })
        .ok_or_else(|| anyhow!("legacy migration root is absent from the configured inventory"))?;
    let protection = load_principal_root_protection(
        data_dir,
        &declaration.principal_id,
        &declaration.localhost_root,
    )?
    .ok_or_else(|| anyhow!("legacy migration root protection is missing"))?;
    let active_objects = walk_declared_principal_root_objects(
        data_dir,
        &declaration.principal_id,
        &declaration.localhost_root,
        &declaration.inventory,
        None,
    )?;
    let plaintext_backup = receipt
        .objects
        .iter()
        .all(|object| object.backup_sha256 == object.plaintext_sha256);
    let encrypted_backup = receipt
        .objects
        .iter()
        .all(|object| object.backup_sha256 == object.encrypted_sha256);
    if !plaintext_backup && !encrypted_backup {
        anyhow::bail!("legacy migration backup encoding is ambiguous");
    }
    let stage_dir =
        principal_root_migration_journal_path(data_dir)?.with_file_name(".legacy-migration.stage");
    let mut objects = Vec::new();
    let mut expected_names = std::collections::BTreeSet::from([std::ffi::OsString::from(
        PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE,
    )]);
    for (index, object) in receipt.objects.iter().enumerate() {
        if !object.round_trip_verified
            || !is_sha256_label(&object.plaintext_sha256)
            || !is_sha256_label(&object.encrypted_sha256)
            || !is_sha256_label(&object.object_uri_sha256)
        {
            anyhow::bail!("legacy migration object receipt is invalid");
        }
        let active_uri = active_objects
            .keys()
            .find(|uri| sha256_label(uri.as_bytes()) == object.object_uri_sha256)
            .ok_or_else(|| {
                anyhow!("legacy migration object is absent from the configured inventory")
            })?;
        let suffix = if plaintext_backup {
            "plaintext"
        } else {
            "encrypted"
        };
        let name = format!(
            "{index:03}-{}.{suffix}.backup",
            &object.object_uri_sha256[7..31]
        );
        expected_names.insert(std::ffi::OsString::from(&name));
        objects.push(PrincipalRootMigrationJournalObjectV1 {
            object_uri: active_uri.clone(),
            plaintext_sha256: object.plaintext_sha256.clone(),
            backup_path: backup_dir.join(name),
            backup_sha256: object.backup_sha256.clone(),
            stage_path: stage_dir.join(format!("{index:03}.encrypted")),
            encrypted_sha256: object.encrypted_sha256.clone(),
            original_mode: 0o600,
        });
    }
    let journal = PrincipalRootMigrationJournalV1 {
        schema: if plaintext_backup {
            LEGACY_PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA
        } else {
            PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA
        }
        .to_string(),
        phase: PrincipalRootMigrationJournalPhaseV1::Committed,
        plan_sha256: receipt.plan_sha256,
        principal_id: declaration.principal_id.clone(),
        localhost_root: declaration.localhost_root.clone(),
        data_key_id: protection.data_key_id,
        backup_dir: backup_dir.to_path_buf(),
        stage_dir,
        objects,
    };
    let record = principal_root_migration_cleanup_dir(data_dir)?
        .join(migration_cleanup_record_name(&journal));
    if record.exists() {
        return Ok(());
    } // A partial cleanup keeps its own durable record.
    if names.len() != expected_names.len()
        || names.iter().any(|name| !expected_names.contains(name))
    {
        anyhow::bail!(
            "legacy migration directory contains ambiguous files; owner reconciliation is required"
        );
    }
    for object in &journal.objects {
        let (_, bytes) = read_migration_cleanup_file(
            &directory,
            object.backup_path.file_name().unwrap(),
            MAX_MIGRATION_OBJECT_BYTES * 2,
        )?
        .ok_or_else(|| anyhow!("legacy migration backup is missing"))?;
        if sha256_label(&bytes) != object.backup_sha256 {
            anyhow::bail!("legacy migration backup hash changed");
        }
    }
    require_principal_root_migration_capacity(data_dir, 1)?;
    write_principal_root_migration_cleanup_with_directory(data_dir, &journal, &directory)
}

// Cleanup uses directory-relative operations. A replaced path cannot redirect
// deletion into a different directory, and links never become deletion targets.
fn open_migration_backup_directory(path: &Path) -> anyhow::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let file = options
        .open(path)
        .context("open migration backup directory")?;
    #[cfg(unix)]
    if !auth_owner_only_directory_matches_uid(&file.metadata()?, unsafe { libc::geteuid() }) {
        anyhow::bail!("migration backup directory must be a real owner-only directory");
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        anyhow::bail!("migration backup cleanup requires directory-relative filesystem support");
    }
    #[allow(unreachable_code)]
    Ok(file)
}

fn migration_file_identity(file: &File) -> anyhow::Result<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        anyhow::bail!("migration backup identity requires directory-relative filesystem support")
    }
}

fn read_migration_cleanup_file(
    directory: &File,
    name: &std::ffi::OsStr,
    limit: u64,
) -> anyhow::Result<Option<(File, Vec<u8>)>> {
    #[cfg(unix)]
    {
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, PermissionsExt},
        };
        if name.as_bytes().contains(&b'/') || name == "." || name == ".." {
            anyhow::bail!("migration cleanup requires a direct-child filename");
        }
        let name = std::ffi::CString::new(name.as_bytes())?;
        let fd = unsafe {
            libc::openat(
                directory.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == ErrorKind::NotFound {
                return Ok(None);
            }
            return Err(error).context("open owned migration cleanup file");
        }
        let mut file = unsafe { File::from_raw_fd(fd) };
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.uid() != unsafe { libc::geteuid() }
            || !crate::auth_state_files::is_exact_private_file_mode(metadata.permissions().mode())
            || metadata.nlink() != 1
            || metadata.len() > limit
        {
            anyhow::bail!(
                "migration cleanup file must be a bounded owner-only regular file with one link"
            );
        }
        let mut bytes = Vec::new();
        (&mut file).take(limit + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > limit {
            anyhow::bail!("migration cleanup file exceeds its byte bound");
        }
        Ok(Some((file, bytes)))
    }
    #[cfg(not(unix))]
    {
        let _ = (directory, name, limit);
        anyhow::bail!("migration backup cleanup requires directory-relative filesystem support")
    }
}

#[cfg(test)]
thread_local! {
    static MIGRATION_UNLINK_TEST_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

// POSIX unlinkat removes a name, not an inode. The owner-only directory limits
// who can rename entries between the identity check and the unlink; the held
// descriptor's link count then proves the verified file itself lost its name.
fn unlink_migration_cleanup_file(
    directory: &File,
    name: &std::ffi::OsStr,
    verified_file: &File,
) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::CString::new(name.as_bytes())?;
        let mut current: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe {
            libc::fstatat(
                directory.as_raw_fd(),
                name.as_ptr(),
                &mut current,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return Err(std::io::Error::last_os_error())
                .context("inspect migration cleanup target");
        }
        let mut held: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(verified_file.as_raw_fd(), &mut held) } != 0 {
            return Err(std::io::Error::last_os_error())
                .context("inspect verified migration cleanup file");
        }
        if current.st_dev != held.st_dev
            || current.st_ino != held.st_ino
            || current.st_nlink != 1
            || current.st_mode & libc::S_IFMT != libc::S_IFREG
        {
            anyhow::bail!("migration cleanup target changed; retain it for owner review");
        }
        #[cfg(test)]
        if let Some(hook) = MIGRATION_UNLINK_TEST_HOOK.with(|hook| hook.borrow_mut().take()) {
            hook();
        }
        if unsafe { libc::unlinkat(directory.as_raw_fd(), name.as_ptr(), 0) } != 0 {
            return Err(std::io::Error::last_os_error()).context("remove owned migration backup");
        }
        if std::os::unix::fs::MetadataExt::nlink(&verified_file.metadata()?) != 0 {
            anyhow::bail!(
                "migration cleanup removed a different entry; the verified file remains for owner review"
            );
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (directory, name, verified_file);
        anyhow::bail!("migration backup cleanup requires directory-relative filesystem support")
    }
}

#[cfg(unix)]
fn create_owner_only_dir(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(path)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn create_owner_only_dir(_path: &Path) -> anyhow::Result<()> {
    Err(unsupported_on_this_platform())
}

/// Create a principal-root directory and every missing parent owner-only.
///
/// Protected writes refuse a parent anyone else can read, and rightly so — a
/// loose directory can mean the objects under it were already exposed. That
/// makes it the writer's job to never create one: `create_dir_all` follows
/// the process umask, so a Home whose shell saved its state before any
/// protection existed left a world-readable root behind and locked the person
/// out of ever saving a Profile.
#[cfg(unix)]
pub(crate) fn create_owner_only_dir_all(data_dir: &Path, path: &Path) -> anyhow::Result<()> {
    // Only ever create or narrow inside this Home's own data directory. The
    // path above it belongs to the person's machine, not to us.
    if !path.starts_with(data_dir) || path == data_dir {
        std::fs::create_dir_all(path)
            .with_context(|| format!("failed to create directory {path:?}"))?;
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        create_owner_only_dir_all(data_dir, parent)?;
    }
    if !path.is_dir() {
        if let Err(err) = create_owner_only_dir(path) {
            if !path.is_dir() {
                return Err(err)
                    .with_context(|| format!("failed to create owner-only directory {path:?}"));
            }
        }
    }
    // A directory that already exists may predate this rule — earlier writers
    // used the process umask — so bring our own tree up to it rather than
    // leave a person permanently unable to save. This does not soften the
    // check that refuses a loose parent at write time; it stops the Runtime
    // from creating the loose parent at all, and only ever narrows access on
    // a directory this process owns.
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let metadata = std::fs::symlink_metadata(path)
            .with_context(|| format!("failed to inspect owner-only directory {path:?}"))?;
        if !metadata.file_type().is_symlink()
            && metadata.is_dir()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.permissions().mode() & 0o077 != 0
        {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
                .with_context(|| format!("failed to restrict {path:?} to owner-only"))?;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
pub(crate) fn create_owner_only_dir_all(_data_dir: &Path, _path: &Path) -> anyhow::Result<()> {
    Err(unsupported_on_this_platform())
}

#[cfg(unix)]
fn durable_atomic_replace(path: &Path, bytes: &[u8], mode: u32) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("durable replacement path has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(if mode == 0 {
                0o600
            } else {
                mode
            }))?;
    }
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    elastos_common::durable_file::step()?;
    temp.persist(path)
        .map_err(|error| error.error)
        .context("failed to durably replace file")?;
    sync_parent_directory(path)
}

#[cfg(not(unix))]
fn durable_atomic_replace(_path: &Path, _bytes: &[u8], _mode: u32) -> anyhow::Result<()> {
    Err(unsupported_on_this_platform())
}

#[cfg(unix)]
fn principal_root_file_mode(metadata: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o777
    }
}

pub(crate) fn ensure_no_symlink_components(data_dir: &Path, path: &Path) -> anyhow::Result<()> {
    let relative = path
        .strip_prefix(data_dir)
        .map_err(|_| anyhow!("principal-root object path escapes the Runtime data root"))?;
    let mut current = data_dir.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                anyhow::bail!("principal-root object path rejects symlink components")
            }
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => break,
            Err(error) => {
                return Err(error).context("failed to inspect principal-root object path")
            }
        }
    }
    Ok(())
}

pub(crate) fn ensure_protected_principal_root_object_parent(
    data_dir: &Path,
    path: &Path,
) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("protected principal-root object path has no parent"))?;
    let relative = parent.strip_prefix(data_dir).map_err(|_| {
        anyhow!("protected principal-root object path escapes the Runtime data root")
    })?;
    ensure_auth_owner_only_directory(data_dir)?;
    let mut current = data_dir.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        ensure_auth_owner_only_directory(&current)?;
    }
    Ok(())
}

#[cfg(unix)]
fn auth_owner_only_directory_matches_uid(
    metadata: &std::fs::Metadata,
    expected_uid: libc::uid_t,
) -> bool {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    metadata.is_dir()
        && metadata.uid() == expected_uid
        && metadata.permissions().mode() & 0o077 == 0
}

/// Ensures an auth-owned parent directory is an owner-only real directory.
///
/// Protected principal-root objects contain secrets, so this intentionally
/// differs from the generic unprotected-object writer: it creates each missing
/// component with 0700 and rejects an existing symlink, non-directory, foreign
/// owner, or group/world-accessible directory before any object write.
#[cfg(unix)]
fn ensure_auth_owner_only_directory(path: &Path) -> anyhow::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(path) {
                Ok(()) => {}
                Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
                Err(err) => {
                    return Err(err)
                        .with_context(|| format!("failed to create protected parent {path:?}"))
                }
            }
        }
        Err(err) => {
            return Err(err).with_context(|| format!("failed to inspect protected parent {path:?}"))
        }
    }

    let metadata = std::fs::symlink_metadata(path)
        .with_context(|| format!("failed to inspect protected parent {path:?}"))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        anyhow::bail!("protected principal-root parent must be a real directory")
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;

        let mut options = OpenOptions::new();
        options
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
        let directory = options
            .open(path)
            .with_context(|| format!("failed to open protected parent {path:?}"))?;
        let metadata = directory
            .metadata()
            .with_context(|| format!("failed to inspect opened protected parent {path:?}"))?;
        if !auth_owner_only_directory_matches_uid(&metadata, unsafe { libc::geteuid() }) {
            anyhow::bail!("protected principal-root parent must be owner-only: {path:?}")
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_auth_owner_only_directory(_path: &Path) -> anyhow::Result<()> {
    Err(unsupported_on_this_platform())
}

#[cfg(unix)]
pub(crate) fn write_owner_only_new_file(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    Ok(elastos_common::durable_file::create_new(path, bytes)?)
}

#[cfg(not(unix))]
pub(crate) fn write_owner_only_new_file(_path: &Path, _bytes: &[u8]) -> anyhow::Result<()> {
    Err(unsupported_on_this_platform())
}

fn sha256_label(bytes: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
}

fn is_sha256_label(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|digest| {
        digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

#[cfg(all(test, unix))]
type ObjectCommitTestHook = Box<dyn FnOnce(&Path)>;

#[cfg(all(test, unix))]
thread_local! {
    static OBJECT_COMMIT_TEST_HOOK: std::cell::RefCell<Option<ObjectCommitTestHook>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, unix))]
pub(crate) fn run_object_commit_test_hook(path: &Path) {
    OBJECT_COMMIT_TEST_HOOK.with(|hook| hook.borrow_mut().take().map(|hook| hook(path)));
}

#[cfg(unix)]
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(test)]
    run_object_commit_test_hook(path);
    Ok(elastos_common::durable_file::replace(
        path,
        bytes,
        Some(0o600),
    )?)
}

#[cfg(not(unix))]
pub(crate) fn atomic_write(_path: &Path, _bytes: &[u8]) -> anyhow::Result<()> {
    Err(unsupported_on_this_platform())
}

fn prune_auth_state(state: &mut AuthState, now: u64) {
    state
        .challenges
        .retain(|stored| stored.challenge.expires_at > now && stored.consumed_at.is_none());
    state.sessions.retain(|stored| {
        stored.revoked_at.is_none() && stored.grant.expires_at > now.saturating_sub(86_400)
    });
}

/// Test-only access to the checked state mutation, for rows that need a
/// record or protection added or removed in a given data folder.
#[cfg(test)]
pub(crate) fn mutate_auth_state_for_test(data_dir: &Path, mutation: impl FnOnce(&mut AuthState)) {
    mutate_auth_state(data_dir, |state| {
        mutation(state);
        Ok(())
    })
    .unwrap();
}

#[cfg(test)]
pub(crate) fn store_test_principal_root_protection(
    data_dir: &Path,
    principal_id: &str,
) -> PrincipalRootProtectionV1 {
    if stored_principal_record(data_dir, principal_id)
        .unwrap()
        .is_none()
    {
        store_test_human_principal(data_dir, principal_id);
    }
    let localhost_root = principal_localhost_root(principal_id);
    store_test_principal_root_protection_for(data_dir, principal_id, &localhost_root)
}

/// Forgets every protection the sign-in file stores, as a Home whose owner
/// lost the key. Agent-file protections stay where they are. Test-only.
#[cfg(unix)]
#[cfg(test)]
pub(crate) fn clear_test_principal_root_protections(data_dir: &Path) {
    mutate_auth_state(data_dir, |state| {
        state.principal_root_protections.clear();
        Ok(())
    })
    .unwrap();
}

/// Stores a Human record under a fixed test principal id, so a test that
/// names its own id has the stored record a kind check reads. Test-only.
#[cfg(test)]
pub(crate) fn store_test_human_principal(data_dir: &Path, principal_id: &str) -> PrincipalRecord {
    let now = now_ts();
    let record = PrincipalRecord {
        principal_id: principal_id.to_string(),
        proof_binding_id: format!("test-binding:{principal_id}"),
        proof_binding: ProofBinding::evm_account(20, &format!("0x{}", "0".repeat(40)), now),
        display_name: String::new(),
        initial_profile_display_name: None,
        passkey_added_from: None,
        role: RuntimePrincipalRole::Guest,
        localhost_root: principal_localhost_root(principal_id),
        kind: PrincipalKind::Human,
        created_at: now,
        updated_at: now,
        owner: None,
        request_id: None,
        agent_host_package: None,
        retired_at: None,
        version: 0,
    };
    mutate_auth_state(data_dir, |state| {
        state.principals.push(record.clone());
        Ok(())
    })
    .unwrap();
    record
}

#[cfg(test)]
const TEST_AGENT_ID: &str = valid_agent::ID;

#[cfg(test)]
fn test_agent_record(agent_id: &str) -> PrincipalRecord {
    let display_name = "Agent";
    let binding = ProofBinding::agent_admission(agent_id, 5);
    PrincipalRecord {
        principal_id: agent_id.to_string(),
        proof_binding_id: binding.id(),
        proof_binding: binding,
        display_name: display_name.to_string(),
        initial_profile_display_name: None,
        passkey_added_from: None,
        role: RuntimePrincipalRole::Guest,
        localhost_root: principal_kind_localhost_root(agent_id, PrincipalKind::Agent),
        kind: PrincipalKind::Agent,
        created_at: 5,
        updated_at: 5,
        owner: Some(valid_agent::OWNER_ID.to_string()),
        request_id: Some("request-1".to_string()),
        agent_host_package: Some(AgentHostPackage {
            name: "agent-host".to_string(),
            registry_cid: "bafyrecord".to_string(),
            bundle_cid: "bafyrecordbytes".to_string(),
        }),
        retired_at: None,
        version: PRINCIPAL_RECORD_VERSION,
    }
}

/// The one stored agent the older root fixtures share. Each test has its own
/// temp directory, so one id is enough. The root constant is the hand literal
/// pinned by `agent_record_root_is_the_hand_computed_literal`.
#[cfg(test)]
pub(crate) mod valid_agent {
    use super::*;

    pub const ID: &str = "agent:v2:0123456789abcdef0123456789abcdef";
    /// Hand SHA-256 of `ID`, first 12 bytes, under `UsersAI`.
    pub const ROOT: &str = "localhost://UsersAI/ba287e12925d9408db0f24e3";
    /// The same digest under `Users`. This is the id rule for `ID`.
    #[cfg(unix)]
    pub const USERS_ROOT: &str = "localhost://Users/ba287e12925d9408db0f24e3";
    pub const OWNER_ID: &str = "person:local:owner";

    pub fn plant(data_dir: &Path) -> PrincipalRecord {
        if stored_principal_record(data_dir, OWNER_ID)
            .ok()
            .flatten()
            .is_none()
        {
            store_test_human_principal(data_dir, OWNER_ID);
        }
        if let Some(existing) = stored_principal_record(data_dir, ID).ok().flatten() {
            return existing;
        }
        let record = super::test_agent_record(ID);
        super::insert_principal_into_auth_file(data_dir, &record);
        let state = load_auth_state(data_dir).expect("planted agent auth state loads");
        assert!(
            super::quarantine_reason(&state, ID).is_none(),
            "planted agent is quarantined: {:?}",
            super::quarantine_reason(&state, ID)
        );
        state
            .principals
            .into_iter()
            .find(|principal| principal.principal_id == ID)
            .expect("planted agent is stored")
    }
}

#[cfg(test)]
fn write_auth_state_value(data_dir: &Path, value: &Value) {
    let path = auth_state_path(data_dir).unwrap();
    std::fs::write(&path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
    crate::auth_state_files::set_secret_file_permissions(&path).unwrap();
    invalidate_verified_auth_state_cache(data_dir);
}

#[cfg(test)]
fn insert_principal_into_auth_file(data_dir: &Path, record: &PrincipalRecord) {
    let path = auth_state_path(data_dir).unwrap();
    let mut value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    value["principals"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::to_value(record).unwrap());
    write_auth_state_value(data_dir, &value);
}

#[cfg(unix)]
#[cfg(test)]
fn admit_passkey_principal_as_agent(
    data_dir: &Path,
    principal_id: &str,
    agent_id: &str,
    role: RuntimePrincipalRole,
) {
    let path = auth_state_path(data_dir).unwrap();
    let mut value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let principal = value["principals"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|item| item["principal_id"] == principal_id)
        .unwrap();
    principal["principal_id"] = serde_json::json!(agent_id);
    principal["kind"] = serde_json::json!("agent");
    principal["role"] = serde_json::json!(role);
    principal["localhost_root"] = serde_json::json!(principal_kind_localhost_root(
        agent_id,
        PrincipalKind::Agent
    ));
    principal["owner"] = serde_json::json!(principal_id);
    principal["request_id"] = serde_json::json!("request-1");
    principal["agent_host_package"] =
        serde_json::json!({"name": "agent-host", "registry_cid": "bafyrecord"});
    principal["proof_binding"]["kind"] = serde_json::json!("agent_admission");
    principal["proof_binding"]["subject"] = serde_json::json!(agent_id);
    principal["version"] = serde_json::json!(PRINCIPAL_RECORD_VERSION);
    value["principals"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::to_value(test_person_record(principal_id)).unwrap());
    write_auth_state_value(data_dir, &value);
}

#[cfg(unix)]
#[cfg(test)]
fn test_person_record(principal_id: &str) -> PrincipalRecord {
    PrincipalRecord {
        principal_id: principal_id.to_string(),
        proof_binding_id: format!("test-binding:{principal_id}"),
        proof_binding: ProofBinding::evm_account(21, &format!("0x{}", "1".repeat(40)), 5),
        display_name: String::new(),
        initial_profile_display_name: None,
        passkey_added_from: None,
        role: RuntimePrincipalRole::Guest,
        localhost_root: principal_kind_localhost_root(principal_id, PrincipalKind::Human),
        kind: PrincipalKind::Human,
        created_at: 5,
        updated_at: 5,
        owner: None,
        request_id: None,
        agent_host_package: None,
        retired_at: None,
        version: 0,
    }
}

#[cfg(unix)]
#[cfg(test)]
fn insert_test_agent(data_dir: &Path) {
    store_test_human_principal(data_dir, "person:local:owner");
    insert_principal_into_auth_file(data_dir, &test_agent_record(TEST_AGENT_ID));
}

#[cfg(unix)]
#[cfg(test)]
fn auth_state_file_bytes(data_dir: &Path) -> Vec<u8> {
    std::fs::read(auth_state_path(data_dir).unwrap()).unwrap()
}

#[cfg(test)]
pub(crate) mod r4_fixture {
    use super::*;
    pub const ID: &str = "person:local:r4";
    pub const HUMAN_ROOT: &str = "localhost://Users/b2caa01d2e3d5fb2ec0d1478";
    pub const AGENT_ID: &str = super::valid_agent::ID;
    pub const AGENT_ROOT: &str = super::valid_agent::ROOT;
    /// Id-rule root of `AGENT_ID`. A decoy placed here shows the stored root was used.
    #[cfg(unix)]
    pub const USERS_ROOT: &str = super::valid_agent::USERS_ROOT;

    pub fn principal_id(kind: PrincipalKind) -> &'static str {
        match kind {
            PrincipalKind::Human => ID,
            PrincipalKind::Agent => AGENT_ID,
        }
    }

    pub fn store(data_dir: &Path, kind: PrincipalKind) {
        match kind {
            PrincipalKind::Human => {
                store_test_human_principal(data_dir, ID);
            }
            // A stored Agent root needs the admission record. set_kind does not write one.
            PrincipalKind::Agent => {
                super::valid_agent::plant(data_dir);
            }
        }
    }

    #[cfg(unix)]
    pub fn remove(data_dir: &Path, principal_id: &str) {
        let path = super::auth_state_path(data_dir).unwrap();
        let mut value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        value["principals"]
            .as_array_mut()
            .unwrap()
            .retain(|item| item["principal_id"] != principal_id);
        std::fs::write(&path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        crate::auth_state_files::set_secret_file_permissions(&path).unwrap();
        super::invalidate_verified_auth_state_cache(data_dir);
    }

    #[cfg(unix)]
    pub fn set_kind(data_dir: &Path, principal_id: &str, kind: PrincipalKind, root: &str) {
        // Rewrites kind and root on a record that is already stored. Kind Agent
        // here has no admission binding, so load quarantines it. A stored-root
        // fixture calls valid_agent::plant instead.
        super::plant_principal_kind(data_dir, principal_id, kind, Some(root));
    }
}

/// Writes one protection into the auth file. The save guard refuses an
/// agent store's protection under every permit, so a row that needs the map
/// entry writes it here. The production store still goes through the guard.
#[cfg(test)]
pub(crate) fn plant_principal_root_protection(
    data_dir: &Path,
    protection: &PrincipalRootProtectionV1,
) {
    let path = auth_state_path(data_dir).unwrap();
    let mut value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    if !value
        .get("principal_root_protections")
        .is_some_and(Value::is_array)
    {
        value["principal_root_protections"] = serde_json::json!([]);
    }
    let entries = value["principal_root_protections"].as_array_mut().unwrap();
    entries.retain(|stored| {
        stored["principal_id"] != protection.principal_id
            || stored["localhost_root"] != protection.localhost_root
    });
    entries.push(serde_json::to_value(protection).unwrap());
    write_auth_state_value(data_dir, &value);
}

/// The test protection written under a caller-named root, so a test can put
/// an object under a root the human default does not name.
#[cfg(test)]
pub(crate) fn store_test_principal_root_protection_for(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> PrincipalRootProtectionV1 {
    let localhost_root = localhost_root.to_string();
    let created_at = now_ts();
    let mut data_key = [0u8; 32];
    let mut salt = [0u8; 32];
    let mut wrap_nonce = [0u8; 12];
    let mut descriptor_nonce = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut data_key);
    rand::rngs::OsRng.fill_bytes(&mut salt);
    rand::rngs::OsRng.fill_bytes(&mut wrap_nonce);
    rand::rngs::OsRng.fill_bytes(&mut descriptor_nonce);
    let recovery_phrase = "aaaa-bbbb-cccc-dddd-eeee-ffff-1111-2222".to_string();
    let crypto = elastos_runtime::auth::PrincipalRootCryptoProfileV1 {
        recovery_kdf: "hkdf-sha256".to_string(),
        ..elastos_runtime::auth::PrincipalRootCryptoProfileV1::default()
    };
    let wrapping_key =
        derive_recovery_wrapping_key(&recovery_phrase, &salt, principal_id, &localhost_root)
            .unwrap();
    let wrapped_data_key =
        encrypt_aes256_gcm_bytes(&wrapping_key[..], &wrap_nonce, &data_key).unwrap();
    let data_key_id = principal_data_key_id(&data_key);
    let descriptor = serde_json::json!({
        "schema": RECOVERY_DESCRIPTOR_SCHEMA,
        "principal_id": principal_id,
        "localhost_root": localhost_root,
        "data_key_id": data_key_id,
        "created_at": created_at,
    });
    let descriptor_ciphertext = encrypt_aes256_gcm_bytes(
        &data_key,
        &descriptor_nonce,
        &serde_json::to_vec(&descriptor).unwrap(),
    )
    .unwrap();
    let encrypted_root_descriptor = format!(
        "aes-256-gcm:v1:{}:{}",
        b64_url(&descriptor_nonce),
        descriptor_ciphertext
    );
    let kit = RecoveryKitV1 {
        schema: elastos_runtime::auth::RECOVERY_KIT_SCHEMA.to_string(),
        kit_id: "kit:test-principal-root".to_string(),
        protector_id: "protector:recovery:test-principal-root".to_string(),
        principal_id: principal_id.to_string(),
        localhost_root: localhost_root.clone(),
        data_key_id: data_key_id.clone(),
        recovery_phrase,
        salt: b64_url(&salt),
        nonce: b64_url(&wrap_nonce),
        wrapped_data_key,
        encrypted_root_descriptor,
        crypto: crypto.clone(),
        created_at,
        instructions: vec!["Test recovery kit.".to_string()],
    };
    verify_recovery_kit_material(&kit).unwrap();
    #[cfg(unix)]
    recovery_archive_custody::unlock_fixture(data_dir);
    let archive = recovery_archive_from_kit(data_dir, &kit).unwrap();
    let protection = PrincipalRootProtectionV1 {
        schema: elastos_runtime::auth::PRINCIPAL_ROOT_PROTECTION_SCHEMA.to_string(),
        principal_id: principal_id.to_string(),
        localhost_root,
        data_key_id,
        crypto,
        protectors: vec![elastos_runtime::auth::PrincipalRootProtectorV1 {
            profile_coverage: None,
            protector_id: kit.protector_id.clone(),
            kind: PrincipalRootProtectorKind::RecoveryKit,
            label: "Test Recovery Kit".to_string(),
            subject: None,
            created_at,
            verified_at: Some(created_at),
            envelope: Some(elastos_runtime::auth::PrincipalRootProtectorEnvelopeV1 {
                cipher: DEFAULT_PRINCIPAL_ROOT_CIPHER.to_string(),
                kdf: "hkdf-sha256".to_string(),
                salt: kit.salt.clone(),
                nonce: kit.nonce.clone(),
                wrapped_data_key: kit.wrapped_data_key.clone(),
            }),
            archive: Some(archive),
        }],
        created_at,
        updated_at: created_at,
    };
    // The save guard refuses a protection for an agent store's root or id
    // under every permit. A row that needs the map entry writes it into the
    // file. The production store still refuses.
    let loaded = load_auth_state(data_dir).unwrap();
    let agent_root = loaded.principals.iter().any(|record| {
        record_is_agent_store(record)
            && (record.localhost_root == protection.localhost_root
                || record.principal_id == protection.principal_id)
    });
    if agent_root {
        plant_principal_root_protection(data_dir, &protection);
        return protection;
    }
    // The production store refuses a quarantined principal. A row that plants
    // one still needs the map entry, so this helper writes that entry itself.
    if quarantine_reason(&loaded, principal_id).is_some() {
        mutate_auth_state(data_dir, |state| {
            state.principal_root_protections.retain(|stored| {
                stored.principal_id != protection.principal_id
                    || stored.localhost_root != protection.localhost_root
            });
            state.principal_root_protections.push(protection.clone());
            Ok(())
        })
        .unwrap();
    } else {
        store_principal_root_protection(data_dir, protection.clone()).unwrap();
    }
    protection
}

#[cfg(unix)]
#[cfg(test)]
#[path = "auth/object_class_tests.rs"]
mod object_class_tests;

#[cfg(unix)]
#[cfg(test)]
#[path = "auth/scan_tests.rs"]
mod scan_tests;

#[cfg(test)]
pub(crate) mod tests {
    mod removed_admin;
    #[cfg(unix)]
    use super::reads::begin_declarative_principal_root_protection_activation_migrating_plaintext;
    use super::*;

    #[cfg(unix)]
    use crate::auth_state_files::{ensure_regular_auth_parent, AUTH_STATE_WRITE_HOOKS};

    #[cfg(unix)]
    #[test]
    fn r4_users_ai_protection_requires_agent_record_kind() {
        let data_dir = tempfile::tempdir().unwrap();
        let human = store_test_human_principal(data_dir.path(), "person:local:r4-kind");
        let mut protection =
            store_test_principal_root_protection(data_dir.path(), &human.principal_id);
        let agent_root = principal_kind_localhost_root(&human.principal_id, PrincipalKind::Agent);
        mutate_auth_state(data_dir.path(), |state| {
            let record = state
                .principals
                .iter_mut()
                .find(|record| record.principal_id == human.principal_id)
                .unwrap();
            record.localhost_root = agent_root.clone();
            Ok(())
        })
        .unwrap();
        protection.localhost_root = agent_root.clone();
        let error = store_principal_root_protection(data_dir.path(), protection.clone())
            .expect_err("a Human record cannot own a UsersAI protection");
        assert_eq!(
            error.to_string(),
            "UsersAI protection requires its stored Agent root"
        );
        assert!(
            load_principal_root_protection(data_dir.path(), &human.principal_id, &agent_root)
                .unwrap()
                .is_none()
        );
        plant_principal_kind(
            data_dir.path(),
            &human.principal_id,
            PrincipalKind::Agent,
            None,
        );
        let quarantined = store_principal_root_protection(data_dir.path(), protection.clone())
            .expect_err("a quarantined record cannot store a UsersAI protection");
        assert!(
            quarantined
                .to_string()
                .contains("quarantined agent record: agent kind binding mismatch"),
            "{quarantined}"
        );
        // The production store already refused this entry. The load below
        // needs it in the file, so the row writes the file directly.
        plant_principal_root_protection(data_dir.path(), &protection);
        plant_principal_kind(
            data_dir.path(),
            &human.principal_id,
            PrincipalKind::Human,
            None,
        );
        let error =
            load_principal_root_protection(data_dir.path(), &human.principal_id, &agent_root)
                .expect_err("a stored UsersAI protection requires the current Agent kind");
        assert_eq!(
            error.to_string(),
            "UsersAI protection requires its stored Agent root"
        );
    }

    /// One row for each production function that names a principal and still
    /// reached a protection, a recovery record, or an object without the
    /// quarantine reason. The protection rows share `authorize_principal_protection`.
    /// The object rows share `validate_principal_root_object_binding_in_state`.
    /// Owner recovery calls the same protection gate.
    #[cfg(unix)]
    #[test]
    fn quarantined_principal_is_refused_for_protection_and_recovery() {
        let data_dir = tempfile::tempdir().unwrap();
        let human =
            store_test_human_principal(data_dir.path(), "person:local:quarantine-protection");
        let root = human.localhost_root.clone();
        let protection =
            store_test_principal_root_protection_for(data_dir.path(), &human.principal_id, &root);
        let kit = recovery_kit_from_archive(
            data_dir.path(),
            protection.protectors[0].archive.as_ref().unwrap(),
        )
        .unwrap();
        plant_principal_kind(
            data_dir.path(),
            &human.principal_id,
            PrincipalKind::Agent,
            None,
        );
        let reason = "quarantined agent record: agent kind binding mismatch";
        let refuse = |label: &str, result: anyhow::Result<()>| {
            let error = result.expect_err(label);
            assert!(error.to_string().contains(reason), "{label}: {error}");
        };
        refuse(
            "protection store",
            store_principal_root_protection(data_dir.path(), protection.clone()).map(|_| ()),
        );
        refuse(
            "protection load",
            load_principal_root_protection(data_dir.path(), &human.principal_id, &root).map(|_| ()),
        );
        refuse(
            "recovery kit handoff",
            mark_recovery_kit_handed_to_person(data_dir.path(), &kit, None, &[], now_ts()),
        );
        refuse(
            "recovered root check",
            ensure_recovered_root_reassignable(
                data_dir.path(),
                "missing-binding",
                &human.principal_id,
                &root,
                &protection.data_key_id,
            ),
        );
        let object = format!("{root}/notes.md");
        refuse(
            "legacy plaintext protection",
            protect_legacy_plaintext_principal_root_object(
                data_dir.path(),
                &human.principal_id,
                &root,
                &object,
                data_dir.path(),
            )
            .map(|_| ()),
        );
        refuse(
            "object content bound",
            principal_root_object_content_bound(
                data_dir.path(),
                &human.principal_id,
                &root,
                &object,
                data_dir.path(),
                None,
            )
            .map(|_| ()),
        );
    }

    #[test]
    fn auth_state_lock_child_probe() {
        let Some(path) = std::env::var_os("ELASTOS_AUTH_LOCK_TEST_PATH") else {
            return;
        };
        let file = File::options().read(true).write(true).open(path).unwrap();
        let probe = FileLock::try_exclusive(file);
        if std::env::var_os("ELASTOS_AUTH_LOCK_TEST_HELD").is_some() {
            assert_eq!(probe.unwrap_err().kind(), ErrorKind::WouldBlock);
        } else {
            probe.unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn owner_persistence_accepts_group_writable_data_root_only() {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let auth = auth_state_path(&data).unwrap();
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(auth.parent().unwrap())
            .unwrap();
        let set = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        set(&data, 0o770);
        require_secure_owner_persistence(&data).unwrap();
        set(&data, 0o777);
        assert!(require_secure_owner_persistence(&data).is_err());
        set(&data, 0o700);
        if auth.parent().unwrap() != data {
            set(auth.parent().unwrap(), 0o770);
            assert!(require_secure_owner_persistence(&data).is_err());
        }
    }
    #[cfg(unix)]
    #[test]
    fn auth_state_lock_excludes_another_process_and_releases() {
        let root = tempfile::tempdir().unwrap();
        let mut lock =
            Some(lock_auth_state_file(open_auth_state_lock(root.path()).unwrap()).unwrap());
        for held in [true, false] {
            if !held {
                unlock_auth_state_file(lock.take().unwrap()).unwrap();
            }
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args(["--exact", "auth::tests::auth_state_lock_child_probe"])
                .env(
                    "ELASTOS_AUTH_LOCK_TEST_PATH",
                    auth_state_lock_path(root.path()).unwrap(),
                )
                .env_remove("ELASTOS_AUTH_LOCK_TEST_HELD");
            if held {
                child.env("ELASTOS_AUTH_LOCK_TEST_HELD", "1");
            }
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "child lock probe failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
    use elastos_runtime::auth::PasskeyWebAuthnBinding;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[cfg(unix)]
    #[test]
    fn verified_auth_state_cache_returns_equivalent_state_on_unchanged_dir() {
        let data_dir = tempfile::tempdir().unwrap();
        set_guest_registration_enabled(data_dir.path(), true, 20).unwrap();

        invalidate_verified_auth_state_cache(data_dir.path());
        let verifies_before_first = verify_audit_chain_call_count(data_dir.path());
        let first = load_auth_state(data_dir.path()).unwrap();
        let verifies_after_first = verify_audit_chain_call_count(data_dir.path());
        assert!(
            verifies_after_first > verifies_before_first,
            "first load should verify the audit chain"
        );

        let second = load_auth_state(data_dir.path()).unwrap();
        assert_eq!(
            verify_audit_chain_call_count(data_dir.path()),
            verifies_after_first,
            "cache hit must not re-verify"
        );
        assert_eq!(
            serde_json::to_value(&first).unwrap(),
            serde_json::to_value(&second).unwrap()
        );
        assert!(second.guest_registration_enabled);
    }

    #[cfg(unix)]
    #[test]
    fn verified_auth_state_cache_invalidates_after_save_mutation() {
        let data_dir = tempfile::tempdir().unwrap();
        set_guest_registration_enabled(data_dir.path(), true, 20).unwrap();
        let enabled = load_auth_state(data_dir.path()).unwrap();
        assert!(enabled.guest_registration_enabled);

        set_guest_registration_enabled(data_dir.path(), false, 30).unwrap();
        let disabled = load_auth_state(data_dir.path()).unwrap();
        assert!(!disabled.guest_registration_enabled);
        assert_eq!(disabled.audit.len(), enabled.audit.len() + 1);
    }

    #[cfg(unix)]
    #[test]
    fn verified_auth_state_cache_does_not_return_stale_after_external_rewrite() {
        let data_dir = tempfile::tempdir().unwrap();
        set_guest_registration_enabled(data_dir.path(), true, 20).unwrap();
        let auth_path = auth_state_path(data_dir.path()).unwrap();
        let activation_path = audit_chain_activation_path(data_dir.path()).unwrap();
        let enabled_auth_bytes = std::fs::read(&auth_path).unwrap();
        let enabled_activation_bytes = std::fs::read(&activation_path).unwrap();
        let enabled = load_auth_state(data_dir.path()).unwrap();
        assert!(enabled.guest_registration_enabled);

        set_guest_registration_enabled(data_dir.path(), false, 30).unwrap();
        let disabled = load_auth_state(data_dir.path()).unwrap();
        assert!(!disabled.guest_registration_enabled);

        // External rewrite restores prior auth-state + activation without save_auth_state.
        // Changing only auth-state.json would trip activation rollback detection; both must move.
        std::fs::write(&auth_path, &enabled_auth_bytes).unwrap();
        std::fs::write(&activation_path, &enabled_activation_bytes).unwrap();
        let restored = load_auth_state(data_dir.path()).unwrap();
        assert!(
            restored.guest_registration_enabled,
            "external rewrite must bypass the process-local cache"
        );
        assert_eq!(
            serde_json::to_value(&restored).unwrap(),
            serde_json::to_value(&enabled).unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn verified_auth_state_cache_retries_when_files_change_before_cache_fill() {
        let data_dir = tempfile::tempdir().unwrap();
        set_guest_registration_enabled(data_dir.path(), true, 20).unwrap();
        let auth_path = auth_state_path(data_dir.path()).unwrap();
        let activation_path = audit_chain_activation_path(data_dir.path()).unwrap();
        let enabled_auth_bytes = std::fs::read(&auth_path).unwrap();
        let enabled_activation_bytes = std::fs::read(&activation_path).unwrap();

        set_guest_registration_enabled(data_dir.path(), false, 30).unwrap();
        let disabled_auth_bytes = std::fs::read(&auth_path).unwrap();
        let disabled_activation_bytes = std::fs::read(&activation_path).unwrap();

        std::fs::write(&auth_path, &enabled_auth_bytes).unwrap();
        std::fs::write(&activation_path, &enabled_activation_bytes).unwrap();
        invalidate_verified_auth_state_cache(data_dir.path());
        let verifies_before = verify_audit_chain_call_count(data_dir.path());
        let (verified, resume) = install_verified_auth_state_cache_fill_hook(data_dir.path());
        let loader_data_dir = data_dir.path().to_path_buf();
        let loader = std::thread::spawn(move || load_auth_state(&loader_data_dir));

        verified
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("load reached the cache-fill boundary");
        std::fs::write(&auth_path, &disabled_auth_bytes).unwrap();
        std::fs::write(&activation_path, &disabled_activation_bytes).unwrap();
        resume.send(()).unwrap();

        let loaded = loader.join().unwrap().unwrap();
        assert!(
            !loaded.guest_registration_enabled,
            "verified enabled state must not be cached under the disabled file identities"
        );
        let verifies_after_retry = verify_audit_chain_call_count(data_dir.path());
        assert!(verifies_after_retry >= verifies_before + 2);

        let cached = load_auth_state(data_dir.path()).unwrap();
        assert!(!cached.guest_registration_enabled);
        assert_eq!(
            verify_audit_chain_call_count(data_dir.path()),
            verifies_after_retry,
            "the retry result should be cached only under its own file identities"
        );
    }

    #[cfg(unix)]
    #[test]
    fn verified_auth_state_cache_retries_when_files_change_before_cache_hit_return() {
        let data_dir = tempfile::tempdir().unwrap();
        set_guest_registration_enabled(data_dir.path(), true, 20).unwrap();
        let auth_path = auth_state_path(data_dir.path()).unwrap();
        let activation_path = audit_chain_activation_path(data_dir.path()).unwrap();
        let enabled_auth_bytes = std::fs::read(&auth_path).unwrap();
        let enabled_activation_bytes = std::fs::read(&activation_path).unwrap();

        set_guest_registration_enabled(data_dir.path(), false, 30).unwrap();
        let disabled_auth_bytes = std::fs::read(&auth_path).unwrap();
        let disabled_activation_bytes = std::fs::read(&activation_path).unwrap();

        std::fs::write(&auth_path, &enabled_auth_bytes).unwrap();
        std::fs::write(&activation_path, &enabled_activation_bytes).unwrap();
        invalidate_verified_auth_state_cache(data_dir.path());
        assert!(
            load_auth_state(data_dir.path())
                .unwrap()
                .guest_registration_enabled
        );
        let verifies_after_prime = verify_audit_chain_call_count(data_dir.path());
        let (hit_observed, resume) = install_verified_auth_state_cache_hit_hook(data_dir.path());
        let loader_data_dir = data_dir.path().to_path_buf();
        let loader = std::thread::spawn(move || load_auth_state(&loader_data_dir));

        hit_observed
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("load reached the cache-hit return boundary");
        std::fs::write(&auth_path, &disabled_auth_bytes).unwrap();
        std::fs::write(&activation_path, &disabled_activation_bytes).unwrap();
        resume.send(()).unwrap();

        let loaded = loader.join().unwrap().unwrap();
        assert!(
            !loaded.guest_registration_enabled,
            "cache hit must not return enabled state after both files changed to disabled"
        );
        let verifies_after_retry = verify_audit_chain_call_count(data_dir.path());
        assert!(verifies_after_retry > verifies_after_prime);

        let cached = load_auth_state(data_dir.path()).unwrap();
        assert!(!cached.guest_registration_enabled);
        assert_eq!(
            verify_audit_chain_call_count(data_dir.path()),
            verifies_after_retry,
            "the changed state should be cached only after full verification"
        );
    }

    #[cfg(unix)]
    #[test]
    fn verified_auth_state_cache_retries_when_runtime_device_key_changes_before_cache_fill() {
        let data_dir = tempfile::tempdir().unwrap();
        set_guest_registration_enabled(data_dir.path(), true, 20).unwrap();
        invalidate_verified_auth_state_cache(data_dir.path());
        let (verified, resume) = install_verified_auth_state_cache_fill_hook(data_dir.path());
        let device_key_path = elastos_identity::device_key_path(data_dir.path());
        let replacement = [7_u8; 32];
        let loader_data_dir = data_dir.path().to_path_buf();
        let loader = std::thread::spawn(move || load_auth_state(&loader_data_dir));

        verified
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("load reached the cache-fill boundary");
        std::fs::write(&device_key_path, replacement).unwrap();
        resume.send(()).unwrap();

        let error = loader
            .join()
            .unwrap()
            .expect_err("runtime device key replacement must fail closed");
        assert!(!error.to_string().is_empty());
        let repeat_error = load_auth_state(data_dir.path())
            .expect_err("changed runtime device key must not retain a cached verified state");
        assert!(!repeat_error.to_string().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn verified_auth_state_cache_retries_when_runtime_device_key_changes_before_cache_hit_return() {
        let data_dir = tempfile::tempdir().unwrap();
        set_guest_registration_enabled(data_dir.path(), true, 20).unwrap();
        invalidate_verified_auth_state_cache(data_dir.path());
        assert!(
            load_auth_state(data_dir.path())
                .unwrap()
                .guest_registration_enabled
        );
        let (hit_observed, resume) = install_verified_auth_state_cache_hit_hook(data_dir.path());
        let device_key_path = elastos_identity::device_key_path(data_dir.path());
        let replacement = [9_u8; 32];
        let loader_data_dir = data_dir.path().to_path_buf();
        let loader = std::thread::spawn(move || load_auth_state(&loader_data_dir));

        hit_observed
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("load reached the cache-hit return boundary");
        std::fs::write(&device_key_path, replacement).unwrap();
        resume.send(()).unwrap();

        let error = loader
            .join()
            .unwrap()
            .expect_err("runtime device key replacement must fail closed");
        assert!(!error.to_string().is_empty());
        let repeat_error = load_auth_state(data_dir.path())
            .expect_err("cache hit must be invalidated after runtime device key replacement");
        assert!(!repeat_error.to_string().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn verified_auth_state_cache_detects_same_size_rewrite_with_restored_mtime() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let data_dir = tempfile::tempdir().unwrap();
        set_guest_registration_enabled(data_dir.path(), true, 20).unwrap();
        let auth_path = auth_state_path(data_dir.path()).unwrap();
        let original = std::fs::read(&auth_path).unwrap();
        let original_metadata = std::fs::metadata(&auth_path).unwrap();
        let original_identity =
            regular_file_identity_from_metadata(&original_metadata, "auth state").unwrap();

        invalidate_verified_auth_state_cache(data_dir.path());
        let verifies_before_prime = verify_audit_chain_call_count(data_dir.path());
        assert!(
            load_auth_state(data_dir.path())
                .unwrap()
                .guest_registration_enabled
        );
        let verifies_after_prime = verify_audit_chain_call_count(data_dir.path());
        assert!(verifies_after_prime > verifies_before_prime);

        let mut tampered = original.clone();
        let marker = b"\"signature\":";
        let marker_start = tampered
            .windows(marker.len())
            .position(|window| window == marker)
            .expect("stored AuthState has a signed audit entry");
        let signature_start = tampered[marker_start + marker.len()..]
            .iter()
            .position(|byte| *byte == b'\"')
            .map(|offset| marker_start + marker.len() + offset + 1)
            .expect("signature value is a JSON string");
        tampered[signature_start] = if tampered[signature_start] == b'A' {
            b'B'
        } else {
            b'A'
        };
        assert_eq!(tampered.len(), original.len());

        let mut file = OpenOptions::new().write(true).open(&auth_path).unwrap();
        file.write_all(&tampered).unwrap();
        file.sync_all().unwrap();
        drop(file);
        let path = CString::new(auth_path.as_os_str().as_bytes()).unwrap();
        let times = [
            libc::timespec {
                tv_sec: 0,
                tv_nsec: libc::UTIME_OMIT,
            },
            libc::timespec {
                tv_sec: original_identity.mtime_secs as libc::time_t,
                tv_nsec: original_identity.mtime_nanos as libc::c_long,
            },
        ];
        assert_eq!(
            unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), 0) },
            0
        );

        let rewritten_identity = regular_file_identity_from_metadata(
            &std::fs::metadata(&auth_path).unwrap(),
            "auth state",
        )
        .unwrap();
        assert_eq!(rewritten_identity.dev, original_identity.dev);
        assert_eq!(rewritten_identity.ino, original_identity.ino);
        assert_eq!(rewritten_identity.len, original_identity.len);
        assert_eq!(
            (
                rewritten_identity.mtime_secs,
                rewritten_identity.mtime_nanos
            ),
            (original_identity.mtime_secs, original_identity.mtime_nanos)
        );
        assert_ne!(
            (
                rewritten_identity.ctime_secs,
                rewritten_identity.ctime_nanos
            ),
            (original_identity.ctime_secs, original_identity.ctime_nanos)
        );

        let error = load_auth_state(data_dir.path())
            .expect_err("ctime change must prevent returning the cached verified state");
        assert!(!error.to_string().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn verified_auth_state_cache_detects_same_size_runtime_device_key_replacement_with_restored_mtime(
    ) {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let data_dir = tempfile::tempdir().unwrap();
        set_guest_registration_enabled(data_dir.path(), true, 20).unwrap();
        let device_key_path = elastos_identity::device_key_path(data_dir.path());
        let original = std::fs::read(&device_key_path).unwrap();
        let original_metadata = std::fs::metadata(&device_key_path).unwrap();
        let original_identity =
            regular_file_identity_from_metadata(&original_metadata, "runtime device key").unwrap();

        invalidate_verified_auth_state_cache(data_dir.path());
        let verifies_before_prime = verify_audit_chain_call_count(data_dir.path());
        assert!(
            load_auth_state(data_dir.path())
                .unwrap()
                .guest_registration_enabled
        );
        let verifies_after_prime = verify_audit_chain_call_count(data_dir.path());
        assert!(verifies_after_prime > verifies_before_prime);

        let replacement = vec![original[0].wrapping_add(1); original.len()];
        assert_eq!(replacement.len(), original.len());

        let mut file = OpenOptions::new()
            .write(true)
            .open(&device_key_path)
            .unwrap();
        file.write_all(&replacement).unwrap();
        file.sync_all().unwrap();
        drop(file);
        let path = CString::new(device_key_path.as_os_str().as_bytes()).unwrap();
        let times = [
            libc::timespec {
                tv_sec: 0,
                tv_nsec: libc::UTIME_OMIT,
            },
            libc::timespec {
                tv_sec: original_identity.mtime_secs as libc::time_t,
                tv_nsec: original_identity.mtime_nanos as libc::c_long,
            },
        ];
        assert_eq!(
            unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), times.as_ptr(), 0) },
            0
        );

        let rewritten_identity = regular_file_identity_from_metadata(
            &std::fs::metadata(&device_key_path).unwrap(),
            "runtime device key",
        )
        .unwrap();
        assert_eq!(rewritten_identity.dev, original_identity.dev);
        assert_eq!(rewritten_identity.ino, original_identity.ino);
        assert_eq!(rewritten_identity.len, original_identity.len);
        assert_eq!(
            (
                rewritten_identity.mtime_secs,
                rewritten_identity.mtime_nanos
            ),
            (original_identity.mtime_secs, original_identity.mtime_nanos)
        );
        assert_ne!(
            (
                rewritten_identity.ctime_secs,
                rewritten_identity.ctime_nanos
            ),
            (original_identity.ctime_secs, original_identity.ctime_nanos)
        );

        let error = load_auth_state(data_dir.path())
            .expect_err("ctime change on runtime device key must prevent returning cached state");
        assert!(!error.to_string().is_empty());
    }

    #[cfg(unix)]
    fn test_audit_event(index: u64) -> RuntimeAuditEventV1 {
        RuntimeAuditEventV1 {
            schema: RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: format!("audit:test:{index}"),
            event_type: "test.audit".to_string(),
            principal_id: Some("person:local:test".to_string()),
            proof_binding_id: None,
            session_id: Some("session:test".to_string()),
            challenge_id: None,
            capsule_id: Some("system".to_string()),
            result: "allowed".to_string(),
            reason: format!("test event {index}"),
            occurred_at: index,
            signer_did: None,
            signature: None,
        }
    }

    #[cfg(unix)]
    fn refresh_audit(grant: &AuthSessionGrantV1, index: u64) -> RuntimeAuditEventV1 {
        RuntimeAuditEventV1 {
            event_type: "auth.session.refreshed".into(),
            principal_id: Some(grant.principal_id.clone()),
            proof_binding_id: Some(grant.proof_binding_id.clone()),
            session_id: Some(grant.session_id.clone()),
            result: "ok".into(),
            occurred_at: now_ts(),
            ..test_audit_event(index)
        }
    }

    #[cfg(unix)]
    fn refresh_fixture(data_dir: &Path, events: u64) -> AuthSessionGrantV1 {
        let now = now_ts();
        let principal =
            upsert_principal_for_binding(data_dir, passkey_binding(1, now, now), now).unwrap();
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.into(),
            principal_did: None,
            grant_id: "grant:refresh".into(),
            session_id: "auth:refresh".into(),
            principal_id: principal.principal_id,
            proof_binding_id: principal.proof_binding_id,
            issued_at: now,
            expires_at: now + 3600,
            apps: vec!["home".into(), "system".into()],
        };
        let mut state = load_auth_state(data_dir).unwrap();
        for index in 0..3 {
            let mut session = grant.clone();
            if index > 0 {
                session.session_id = format!("auth:other:{index}");
            }
            state.sessions.push(StoredAuthSession {
                grant: session,
                revoked_at: None,
            });
        }
        // Build valid signed fixture links directly, then run the full verifier
        // at persistence. Avoid 512 progressively larger setup mutations.
        for index in 1..=events {
            let event = sign_audit_event(data_dir, test_audit_event(index)).unwrap();
            let link = sign_audit_chain_link(data_dir, state.audit_chain.last(), &event).unwrap();
            state.audit.push(event);
            state.audit_chain.push(link);
        }
        state.audit_chain_state = Some(
            sign_audit_chain_state(
                data_dir,
                state.audit_chain_state.as_ref().unwrap().activated_at,
                state.audit_chain.last(),
            )
            .unwrap(),
        );
        save_auth_state(data_dir, &state, None).unwrap();
        grant
    }

    #[cfg(unix)]
    fn refresh_persisted_bytes(data_dir: &Path) -> (Vec<u8>, Vec<u8>) {
        (
            std::fs::read(auth_state_path(data_dir).unwrap()).unwrap(),
            std::fs::read(audit_chain_activation_path(data_dir).unwrap()).unwrap(),
        )
    }

    #[cfg(unix)]
    fn assert_own_write_cache_matches_disk(data: &Path) {
        assert!(
            verified_auth_state_cache_contains(data),
            "own write must fill the verified cache"
        );
        let before = audit_signature_count(data);
        let cached = load_auth_state(data).unwrap();
        assert_eq!(audit_signature_count(data), before);
        invalidate_verified_auth_state_cache(data);
        let fresh = load_auth_state(data).unwrap();
        assert_eq!(
            serde_json::to_value(cached).unwrap(),
            serde_json::to_value(fresh).unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn cache_after_own_write_matches_fresh_full_load() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        let mut grant = refresh_fixture(data, 511);
        assert_own_write_cache_matches_disk(data);
        append_audit_event(data, test_audit_event(512)).unwrap();
        assert_own_write_cache_matches_disk(data);
        append_audit_event(data, test_audit_event(513)).unwrap();
        assert_own_write_cache_matches_disk(data);
        grant.expires_at += 60;
        renew_session_grant_with_audit(data, grant.clone(), refresh_audit(&grant, 514)).unwrap();
        assert_own_write_cache_matches_disk(data);
        set_guest_registration_enabled(data, true, now_ts()).unwrap();
        assert_own_write_cache_matches_disk(data);
        revoke_session_grant(data, &grant.session_id, now_ts()).unwrap();
        assert_own_write_cache_matches_disk(data);
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_appends_keep_cache_coherent() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        refresh_fixture(data, 4);
        std::thread::scope(|scope| {
            for writer in 0..2 {
                scope.spawn(move || {
                    for index in 0..8 {
                        append_audit_event(data, test_audit_event(100 + writer * 8 + index))
                            .unwrap();
                    }
                });
            }
            scope.spawn(|| {
                for _ in 0..16 {
                    load_auth_state(data).unwrap();
                }
            });
        });
        // The last operation is a write, so the cache must hold exactly that write.
        append_audit_event(data, test_audit_event(116)).unwrap();
        assert_own_write_cache_matches_disk(data);
        let state = load_auth_state(data).unwrap();
        assert_eq!(state.audit.len(), 21);
        for index in 100..=116 {
            assert_eq!(
                state
                    .audit
                    .iter()
                    .filter(|event| event.event_id == format!("audit:test:{index}"))
                    .count(),
                1
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn external_rewrite_after_own_write_is_fully_verified() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        refresh_fixture(data, 4);
        append_audit_event(data, test_audit_event(5)).unwrap();
        let path = auth_state_path(data).unwrap();
        let original = std::fs::read_to_string(&path).unwrap();
        let changed = original.replacen("test event 1", "fake event 1", 1);
        assert_ne!(original, changed);
        assert_eq!(original.len(), changed.len());
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::write(&path, changed).unwrap();
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        let before = verify_audit_chain_call_count(data);
        assert!(load_auth_state(data).is_err());
        assert!(verify_audit_chain_call_count(data) > before);
    }

    /// A save must REPLACE the state file via rename, not rewrite it in place.
    ///
    /// `append_audit_event` persists by writing a temp file and renaming it over the
    /// target, so the file identity (`dev`, `ino` on Unix) changes on every save. A
    /// future in-place `std::fs::write` would leave the inode unchanged and fail this
    /// assertion. Note that a delete-then-recreate also changes the inode, so this test
    /// alone does not distinguish rename from delete-then-recreate; it proves only that
    /// the file is not rewritten in place.
    #[cfg(unix)]
    #[test]
    fn auth_state_save_replaces_the_file_instead_of_rewriting_it() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        refresh_fixture(data, 3);
        let path = auth_state_path(data).unwrap();
        let before = observe_optional_regular_file_identity(&path, "auth state")
            .unwrap()
            .unwrap_or_else(|| panic!("auth state fixture was never written"));

        append_audit_event(data, test_audit_event(4)).unwrap();

        let after = observe_optional_regular_file_identity(&path, "auth state")
            .unwrap()
            .unwrap_or_else(|| panic!("auth state disappeared after save"));
        #[cfg(unix)]
        assert_ne!(
            (before.dev, before.ino),
            (after.dev, after.ino),
            "auth state rewrites must swap the file in via atomic rename, not truncate in place"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_race_replacement_and_in_place_write_are_not_cached() {
        for replace in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let data = root.path();
            refresh_fixture(data, 4);
            AUTH_STATE_WRITE_HOOKS
                .get_or_init(|| Mutex::new(HashMap::new()))
                .lock()
                .unwrap()
                .insert(
                    auth_state_path(data).unwrap(),
                    Box::new(move |path| {
                        let path = path.to_path_buf();
                        let original = std::fs::read_to_string(&path)?;
                        let changed = original.replacen("test event 1", "fake event 1", 1);
                        assert_ne!(changed, original);
                        let modified = std::fs::metadata(&path)?.modified()?;
                        if replace {
                            let replacement = path.with_extension("replacement");
                            std::fs::write(&replacement, changed)?;
                            std::fs::rename(replacement, &path)?;
                        } else {
                            let mut file = File::options().write(true).open(&path)?;
                            file.write_all(changed.as_bytes())?;
                            file.sync_all()?;
                            file.set_modified(modified)?;
                        }
                        Ok(())
                    }),
                );
            append_audit_event(data, test_audit_event(5)).unwrap();
            assert!(!verified_auth_state_cache_contains(data));
            let before = verify_audit_chain_call_count(data);
            assert!(load_auth_state(data).is_err());
            assert!(verify_audit_chain_call_count(data) > before);
        }
    }

    #[cfg(unix)]
    #[test]
    fn checked_save_rejects_edits_forgery_dropped_links_and_swapped_anchors() {
        // Each case enters save with a verified baseline and must leave both files intact.
        for case in 0..7 {
            let root = tempfile::tempdir().unwrap();
            let data = root.path();
            refresh_fixture(data, 512);
            append_audit_event(data, test_audit_event(513)).unwrap();
            let before = refresh_persisted_bytes(data);
            let result = mutate_auth_state(data, |state| {
                match case {
                    0 => state.audit[3].reason = "edited retained event".into(),
                    1 => {
                        let event = sign_audit_event(data, test_audit_event(514))?;
                        push_audit_event(data, state, event)?;
                        state.audit_chain.last_mut().unwrap().signature = "forged".into();
                    }
                    2 => {
                        state.audit.remove(3);
                        state.audit_chain.remove(3);
                    }
                    3 => {
                        state.audit.swap(3, 4);
                        state.audit_chain.swap(3, 4);
                    }
                    4 => {
                        state.audit_chain_anchor =
                            Some(sign_audit_chain_anchor(data, 1, AUDIT_CHAIN_GENESIS)?);
                    }
                    5 => state.audit_chain_state.as_mut().unwrap().signature = "forged".into(),
                    6 => {
                        state.audit.pop();
                        state.audit_chain.pop();
                    }
                    _ => unreachable!(),
                }
                Ok(())
            });
            assert!(result.is_err(), "tamper case {case}");
            assert_eq!(refresh_persisted_bytes(data), before, "tamper case {case}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn device_key_change_during_mutation_forces_full_verify() {
        let root = tempfile::tempdir().unwrap();
        let replacement = tempfile::tempdir().unwrap();
        let data = root.path();
        refresh_fixture(data, 4);
        elastos_identity::load_or_create_did(replacement.path()).unwrap();
        let before = refresh_persisted_bytes(data);
        assert!(mutate_auth_state(data, |_state| {
            std::fs::copy(
                elastos_identity::device_key_path(replacement.path()),
                elastos_identity::device_key_path(data),
            )?;
            Ok(())
        })
        .is_err());
        assert_eq!(refresh_persisted_bytes(data), before);
        assert!(load_auth_state(data).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn fault_after_auth_state_write_invalidates_cache_and_recovers_checkpoint() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        refresh_fixture(data, 4);
        load_auth_state(data).unwrap();
        let before = refresh_persisted_bytes(data);
        inject_recovery_reassignment_test_fault(
            data,
            RecoveryReassignmentTestFault::AfterAuthStateWrite,
        );
        assert!(append_audit_event(data, test_audit_event(5)).is_err());
        assert!(!verified_auth_state_cache_contains(data));
        let interrupted = refresh_persisted_bytes(data);
        assert_ne!(interrupted.0, before.0);
        assert_eq!(interrupted.1, before.1);
        let recovered = load_auth_state(data).unwrap();
        assert_eq!(recovered.audit.last().unwrap().event_id, "audit:test:5");
        let activation = load_audit_chain_activation(data).unwrap().unwrap();
        assert_eq!(
            Some(activation.checkpoint),
            audit_chain_checkpoint(&recovered).unwrap()
        );
        assert_own_write_cache_matches_disk(data);
    }

    #[cfg(unix)]
    #[test]
    fn rollback_to_older_signed_own_write_after_cache_fill_fails_closed() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        refresh_fixture(data, 4);
        let older = refresh_persisted_bytes(data).0;
        append_audit_event(data, test_audit_event(5)).unwrap();
        assert_own_write_cache_matches_disk(data);
        std::fs::write(auth_state_path(data).unwrap(), older).unwrap();
        assert!(load_auth_state(data)
            .unwrap_err()
            .to_string()
            .contains("rollback"));
    }

    #[cfg(unix)]
    #[test]
    fn nested_bare_save_then_outer_baseline_save_keeps_cache_coherent() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        refresh_fixture(data, 4);
        // Assert outside the closure: a panic under the mutation lock would poison it.
        let nested = mutate_auth_state(data, |state| {
            state.guest_registration_enabled = true;
            save_auth_state(data, state, None)?;
            let filled = verified_auth_state_cache_contains(data);
            let cached = serde_json::to_value(load_auth_state(data)?)?;
            invalidate_verified_auth_state_cache(data);
            let fresh = serde_json::to_value(load_auth_state(data)?)?;
            let event = sign_audit_event(data, test_audit_event(5))?;
            push_audit_event(data, state, event)?;
            Ok((filled, cached, fresh))
        })
        .unwrap();
        assert!(nested.0, "nested save must fill the verified cache");
        assert_eq!(nested.1, nested.2);
        assert_own_write_cache_matches_disk(data);
        assert_eq!(load_auth_state(data).unwrap().audit.len(), 5);
    }

    #[cfg(unix)]
    #[test]
    fn append_at_cap_verifies_only_new_signatures() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        refresh_fixture(data, 512);
        load_auth_state(data).unwrap();
        let before = audit_signature_count(data);
        append_audit_event(data, test_audit_event(513)).unwrap();
        let checks = audit_signature_count(data) - before;
        assert_eq!(checks, 4, "warm retained append signature checks");
        let before = audit_signature_count(data);
        load_auth_state(data).unwrap();
        assert_eq!(audit_signature_count(data), before);
        invalidate_verified_auth_state_cache(data);
        load_auth_state(data).unwrap();
        assert_eq!(audit_signature_count(data) - before, 1026);
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "manual Mac before/after measurement; timing is not an assertion"]
    fn warm_library_sized_append_measurement() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        let mut state = AuthState::default();
        ensure_audit_chain_state(data, &mut state).unwrap();
        for index in 1..=512 {
            let mut event = test_audit_event(index);
            event.event_type = "object.provider.completed".into();
            event.reason = "Library read completed ".repeat(20);
            let event = sign_audit_event(data, event).unwrap();
            let link = sign_audit_chain_link(data, state.audit_chain.last(), &event).unwrap();
            state.audit.push(event);
            state.audit_chain.push(link);
        }
        state.audit_chain_state = Some(
            sign_audit_chain_state(
                data,
                state.audit_chain_state.as_ref().unwrap().activated_at,
                state.audit_chain.last(),
            )
            .unwrap(),
        );
        save_auth_state(data, &state, None).unwrap();
        load_auth_state(data).unwrap();
        let mut next = 513;
        let mut append = || {
            let mut event = test_audit_event(next);
            next += 1;
            event.event_type = "object.provider.completed".into();
            event.reason = "Library read completed ".repeat(20);
            append_audit_event(data, event).unwrap();
        };
        fn median(mut samples: Vec<f64>) -> f64 {
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        }
        let timed = |run: &mut dyn FnMut()| {
            let start = std::time::Instant::now();
            run();
            start.elapsed().as_secs_f64() * 1000.0
        };
        let before = audit_signature_count(data);
        let single: Vec<f64> = (0..21).map(|_| timed(&mut || append())).collect();
        let signatures = (audit_signature_count(data) - before) / 21;
        let op: Vec<f64> = (0..21)
            .map(|_| {
                timed(&mut || {
                    append();
                    append();
                })
            })
            .collect();
        let load: Vec<f64> = (0..21)
            .map(|_| timed(&mut || drop(load_auth_state(data).unwrap())))
            .collect();
        println!(
            "warm_library_append: bytes={} events={} n=21 append_median_ms={:.2} op_2_appends_median_ms={:.2} warm_load_median_ms={:.2} signatures_per_append={signatures}",
            std::fs::metadata(auth_state_path(data).unwrap()).unwrap().len(),
            load_auth_state(data).unwrap().audit.len(),
            median(single),
            median(op),
            median(load),
        );
    }

    #[cfg(unix)]
    #[test]
    fn refresh_at_cap_verifies_only_new_signatures() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path();
        let mut grant = refresh_fixture(data, 512);
        let initial = load_auth_state(data).unwrap(); // warm the exact file cache
        assert_eq!(initial.principals.len(), 1);
        assert_eq!(initial.sessions.len(), 3);
        grant.expires_at += 60;
        let before = audit_signature_count(data);
        renew_session_grant(data, grant.clone()).unwrap();
        append_audit_event(data, refresh_audit(&grant, 513)).unwrap();
        let separate = audit_signature_count(data) - before;
        assert_eq!(separate, 4);
        let prior = load_auth_state(data).unwrap(); // verify and warm for the fused operation
        grant.expires_at += 60;
        let before = audit_signature_count(data);
        renew_session_grant_with_audit(data, grant.clone(), refresh_audit(&grant, 514)).unwrap();
        let fused = audit_signature_count(data) - before;
        assert_eq!(fused, 4);
        println!("refresh_signatures: retained_events=512 separate={separate} fused={fused}");
        let after = load_auth_state(data).unwrap();
        assert_eq!(
            serde_json::to_value(&after.sessions[0].grant).unwrap(),
            serde_json::to_value(&grant).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&after.sessions[1..]).unwrap(),
            serde_json::to_value(&prior.sessions[1..]).unwrap()
        );
        assert_eq!(after.audit.len(), 512);
        assert_eq!(after.audit_chain.len(), 512);
        assert_eq!(
            after
                .audit
                .iter()
                .filter(|event| event.event_id == "audit:test:514")
                .count(),
            1
        );
        let event = after.audit.last().unwrap();
        assert_eq!(event.event_type, "auth.session.refreshed");
        assert_eq!(
            event.principal_id.as_deref(),
            Some(grant.principal_id.as_str())
        );
        assert_eq!(
            event.proof_binding_id.as_deref(),
            Some(grant.proof_binding_id.as_str())
        );
        assert_eq!(event.session_id.as_deref(), Some(grant.session_id.as_str()));
        assert_eq!(after.audit_chain.last().unwrap().sequence, 514);
        assert_eq!(after.audit_chain_anchor.as_ref().unwrap().sequence, 2);
        assert_eq!(
            load_audit_chain_activation(data)
                .unwrap()
                .unwrap()
                .checkpoint,
            audit_chain_checkpoint(&after).unwrap().unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn refresh_fusion_rejects_authority_and_audit_mismatches_without_writes() {
        for case in [
            "missing",
            "revoked",
            "grant",
            "principal",
            "proof",
            "audit_schema",
            "audit_type",
            "audit_result",
            "audit_principal",
            "audit_proof",
            "audit_session",
        ] {
            let root = tempfile::tempdir().unwrap();
            let data = root.path();
            let mut grant = refresh_fixture(data, 2);
            grant.expires_at += 60;
            match case {
                "missing" => grant.session_id = "auth:missing".into(),
                "revoked" => mutate_auth_state(data, |state| {
                    state.sessions[0].revoked_at = Some(now_ts());
                    Ok(())
                })
                .unwrap(),
                "grant" => grant.grant_id = "grant:other".into(),
                "principal" => grant.principal_id = "person:other".into(),
                "proof" => grant.proof_binding_id = "proof:other".into(),
                _ => {}
            }
            let mut event = refresh_audit(&grant, 3);
            match case {
                "audit_schema" => event.schema = "wrong".into(),
                "audit_type" => event.event_type = "wrong".into(),
                "audit_result" => event.result = "denied".into(),
                "audit_principal" => event.principal_id = None,
                "audit_proof" => event.proof_binding_id = Some("proof:other".into()),
                "audit_session" => event.session_id = Some("auth:other".into()),
                _ => {}
            }
            let before = refresh_persisted_bytes(data);
            let error = renew_session_grant_with_audit(data, grant, event).unwrap_err();
            // Verified loads prune revoked sessions before renewal admission.
            assert!(
                error.to_string().contains(if case.starts_with("audit_") {
                    "audit binding mismatch"
                } else if matches!(case, "missing" | "revoked") {
                    "session not found"
                } else {
                    "authority context mismatch"
                }),
                "{case}: {error}"
            );
            assert_eq!(refresh_persisted_bytes(data), before, "{case}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn refresh_fusion_audit_and_save_failure_preserve_grant_and_checkpoint() {
        for fault in [
            RecoveryReassignmentTestFault::AuditChainRejection,
            RecoveryReassignmentTestFault::AuthStateSave,
        ] {
            let root = tempfile::tempdir().unwrap();
            let data = root.path();
            let mut grant = refresh_fixture(data, 2);
            let original_expiry = grant.expires_at;
            grant.expires_at += 60;
            let before = refresh_persisted_bytes(data);
            inject_recovery_reassignment_test_fault(data, fault);
            let error =
                renew_session_grant_with_audit(data, grant.clone(), refresh_audit(&grant, 3))
                    .unwrap_err();
            assert!(error.to_string().contains(&format!("{fault:?}")));
            assert_eq!(refresh_persisted_bytes(data), before);
            let state = load_auth_state(data).unwrap();
            assert_eq!(state.sessions[0].grant.expires_at, original_expiry);
            assert_eq!(state.audit.len(), 2);
        }
    }

    #[cfg(unix)]
    fn passkey_binding(sign_count: u32, created_at: u64, last_used_at: u64) -> ProofBinding {
        passkey_binding_with_credential("credential-1", sign_count, created_at, last_used_at)
    }

    #[cfg(unix)]
    fn passkey_binding_with_credential(
        credential_id: &str,
        sign_count: u32,
        created_at: u64,
        last_used_at: u64,
    ) -> ProofBinding {
        ProofBinding::passkey_webauthn(PasskeyWebAuthnBinding {
            credential_id: credential_id.to_string(),
            public_key: "public-key".to_string(),
            sign_count,
            user_verified: true,
            origin: "https://elastos.elacitylabs.com".to_string(),
            rp_id: "elastos.elacitylabs.com".to_string(),
            created_at,
            last_used_at,
            revoked_at: None,
        })
    }

    #[cfg(unix)]
    fn recovered_root_reassignment_fixture(
        data_dir: &Path,
    ) -> (
        RecoveredRootReassignment,
        PrincipalRecord,
        AuthSessionGrantV1,
    ) {
        create_owner_only_dir_all(
            data_dir,
            &crate::protected_content_runtime::protected_content_root(data_dir),
        )
        .unwrap();
        let updated_at = now_ts();
        let current = upsert_principal_for_binding_as_role(
            data_dir,
            passkey_binding(1, updated_at, updated_at),
            "person:local:current-passkey".to_string(),
            RuntimePrincipalRole::Guest,
            updated_at,
        )
        .unwrap();
        let current_grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            principal_did: None,
            grant_id: "grant:current-passkey".to_string(),
            session_id: "auth:current-passkey".to_string(),
            principal_id: current.principal_id.clone(),
            proof_binding_id: current.proof_binding_id.clone(),
            issued_at: updated_at,
            expires_at: updated_at + 3_600,
            apps: vec!["home".to_string(), "system".to_string()],
        };
        store_session_grant(data_dir, current_grant.clone()).unwrap();

        let recovered_principal_id = "person:local:recovered-signature-test".to_string();
        // This fixture models a Kit from another Home, with no local record.
        let root = principal_localhost_root(&recovered_principal_id);
        let protection =
            store_test_principal_root_protection_for(data_dir, &recovered_principal_id, &root);
        let replacement_grant = AuthSessionGrantV1 {
            grant_id: "grant:recovered-signature-test".to_string(),
            session_id: "auth:recovered-signature-test".to_string(),
            principal_id: recovered_principal_id.clone(),
            ..current_grant.clone()
        };
        let signed_audit_event = sign_audit_event(
            data_dir,
            RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.to_string(),
                event_id: "audit:recovered-signature-test".to_string(),
                event_type: "auth.recovery_kit.reassigned".to_string(),
                principal_id: Some(recovered_principal_id.clone()),
                proof_binding_id: Some(current.proof_binding_id.clone()),
                session_id: Some(replacement_grant.session_id.clone()),
                challenge_id: None,
                capsule_id: None,
                result: "ok".to_string(),
                reason: "principal root reassigned from verified Recovery Kit and session reissued"
                    .to_string(),
                occurred_at: updated_at,
                signer_did: None,
                signature: None,
            },
        )
        .unwrap();
        (
            RecoveredRootReassignment {
                proof_binding_id: current.proof_binding_id.clone(),
                authorizing_session_id: current_grant.session_id.clone(),
                authorizing_grant_id: current_grant.grant_id.clone(),
                expected_principal_id: current.principal_id.clone(),
                expected_localhost_root: current.localhost_root.clone(),
                expected_role: current.role,
                recovered_principal_id,
                recovered_localhost_root: protection.localhost_root.clone(),
                kit: recovery_kit_from_archive(
                    data_dir,
                    protection.protectors[0].archive.as_ref().unwrap(),
                )
                .unwrap(),
                protection,
                replacement_grant,
                signed_audit_event,
                updated_at,
                another_passkey_stays: false,
            },
            current,
            current_grant,
        )
    }

    fn prepared_creator_recovery_wraps_for_reassignment(
        reassignment: &RecoveredRootReassignment,
        mint_id: elastos_protected_content_contracts::Digest32,
    ) -> crate::protected_content_runtime::PreparedCreatorRecoveryWraps {
        use elastos_protected_content_contracts::CanonicalContract as _;

        let data_key = recovery_kit_data_key(&reassignment.kit).unwrap();
        let recovery_public_key =
            elastos_protected_content_custody::derive_creator_recovery_public_key(
                &data_key,
                &reassignment.recovered_principal_id,
                &reassignment.recovered_localhost_root,
            )
            .unwrap();
        let (mut sealer, framed_prefix) =
            elastos_protected_content_custody::PayloadSealerV1::open("text/plain", 1).unwrap();
        sealer.seal_chunk(0, b"x").unwrap();
        let sealed = sealer.finish_unprovisioned().unwrap();
        let commitment = elastos_protected_content_contracts::Digest32::new(
            framed_prefix[framed_prefix.len() - 32..]
                .try_into()
                .unwrap(),
        );
        let wrap = elastos_protected_content_custody::wrap_creator_backup_cek_with_os_rng(
            sealed.content_key(),
            commitment,
            &recovery_public_key,
        )
        .unwrap();
        let bundle = serde_json::json!({
            "creator_recovery_wraps": [{
                "mint_id": hex::encode(mint_id.as_bytes()),
                "canonical_creator_recovery_wrap":
                    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
                        wrap.canonical_bytes().unwrap(),
                    ),
            }],
        });
        crate::protected_content_runtime::prepare_creator_recovery_wraps_from_bundle(
            &bundle,
            &reassignment.kit,
        )
        .unwrap()
    }

    fn commit_recovered_root_reassignment_for_test(
        data_dir: &Path,
        reassignment: RecoveredRootReassignment,
    ) -> anyhow::Result<PrincipalRecord> {
        let data_key = recovery_kit_data_key(&reassignment.kit)?;
        let activation = begin_declarative_principal_root_protection_activation_with_candidate(
            data_dir,
            &reassignment.protection,
            PrincipalKind::Human,
            &data_key,
            &[],
        )?;
        commit_recovered_root_reassignment(data_dir, &activation, reassignment)
    }

    fn commit_recovered_root_reassignment_with_creator_recovery_wraps_for_test(
        data_dir: &Path,
        reassignment: RecoveredRootReassignment,
        creator_recovery_wraps: crate::protected_content_runtime::PreparedCreatorRecoveryWraps,
    ) -> anyhow::Result<PrincipalRecord> {
        let data_key = recovery_kit_data_key(&reassignment.kit)?;
        let activation = begin_declarative_principal_root_protection_activation_with_candidate(
            data_dir,
            &reassignment.protection,
            PrincipalKind::Human,
            &data_key,
            &[],
        )?;
        commit_recovered_root_reassignment_with_creator_recovery_wraps(
            data_dir,
            &activation,
            reassignment,
            creator_recovery_wraps,
        )
    }

    #[cfg(unix)]
    #[test]
    fn recovered_root_reassignment_retires_initial_profile_consent() {
        let data_dir = tempfile::tempdir().unwrap();
        let (reassignment, current, current_grant) =
            recovered_root_reassignment_fixture(data_dir.path());
        mutate_auth_state(data_dir.path(), |state| {
            let principal = state
                .principals
                .iter_mut()
                .find(|principal| principal.proof_binding_id == current.proof_binding_id)
                .unwrap();
            principal.initial_profile_display_name = Some("Original Create name".into());
            Ok(())
        })
        .unwrap();
        assert_eq!(
            confirmed_initial_profile_name(data_dir.path(), &current_grant).unwrap(),
            Some("Original Create name".into())
        );
        let replacement_grant = reassignment.replacement_grant.clone();
        let recovered_root = reassignment.recovered_localhost_root.clone();
        let protection = serde_json::to_value(&reassignment.protection).unwrap();
        let audit = serde_json::to_value(&reassignment.signed_audit_event).unwrap();
        let admin = import_admin(data_dir.path());
        let kit = serde_json::to_value(&reassignment.kit).unwrap();
        let before = load_auth_state(data_dir.path()).unwrap();
        let device_key_path = elastos_identity::device_key_path(data_dir.path());
        let device_key = std::fs::read(&device_key_path).unwrap();

        let recovered =
            commit_recovered_root_reassignment_for_test(data_dir.path(), reassignment).unwrap();
        assert_eq!(recovered.principal_id, replacement_grant.principal_id);
        assert_eq!(recovered.localhost_root, recovered_root);
        // A Guest importing a Kit from another Home stays Guest; the admin is untouched.
        assert_eq!(recovered.role, RuntimePrincipalRole::Guest);
        assert_eq!(
            serde_json::to_value(
                load_principal_for_proof_binding(data_dir.path(), &admin.proof_binding_id).unwrap()
            )
            .unwrap(),
            serde_json::to_value(&admin).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&recovered.proof_binding).unwrap(),
            serde_json::to_value(&current.proof_binding).unwrap()
        );
        assert_eq!(std::fs::read(&device_key_path).unwrap(), device_key);
        // The commit seals a fresh archive of the same Kit; the rest is as given.
        let stored = load_principal_root_protection(
            data_dir.path(),
            &recovered.principal_id,
            &recovered.localhost_root,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            serde_json::to_value(
                recovery_kit_from_archive(
                    data_dir.path(),
                    stored.protectors[0].archive.as_ref().unwrap()
                )
                .unwrap()
            )
            .unwrap(),
            kit
        );
        let without_archive = |mut value: Value| {
            value["protectors"][0]
                .as_object_mut()
                .unwrap()
                .remove("archive");
            value
        };
        assert_eq!(
            without_archive(serde_json::to_value(&stored).unwrap()),
            without_archive(protection)
        );
        let after = load_auth_state(data_dir.path()).unwrap();
        assert_eq!(after.principals.len(), before.principals.len());
        assert_eq!(after.audit.len(), before.audit.len() + 1);
        assert_eq!(
            serde_json::to_value(after.audit.last().unwrap()).unwrap(),
            audit
        );
        assert!(
            !is_auth_session_active(data_dir.path(), &current_grant.session_id, now_ts()).unwrap()
        );
        assert!(
            is_auth_session_active(data_dir.path(), &replacement_grant.session_id, now_ts())
                .unwrap()
        );
        // Create consent belongs to the original identity, not a recovered root
        // whose Profile restoration may still be incomplete.
        assert_eq!(
            confirmed_initial_profile_name(data_dir.path(), &replacement_grant).unwrap(),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn recovered_root_reassignment_refuses_usersai_root() {
        let data_dir = tempfile::tempdir().unwrap();
        let (mut reassignment, _, _) = recovered_root_reassignment_fixture(data_dir.path());
        let usersai = "localhost://UsersAI/dc663b8d8301915163d871b9";
        mutate_auth_state(data_dir.path(), |state| {
            state
                .principal_root_protections
                .retain(|stored| stored.principal_id != reassignment.recovered_principal_id);
            Ok(())
        })
        .unwrap();
        let recovered_id = reassignment.recovered_principal_id.clone();
        let binding =
            ProofBinding::evm_account(20, "0x5555555555555555555555555555555555555555", now_ts());
        upsert_principal_for_binding_as(data_dir.path(), binding, recovered_id.clone(), now_ts())
            .unwrap();
        mutate_auth_state(data_dir.path(), |state| {
            state
                .principals
                .iter_mut()
                .find(|record| record.proof_binding_id == reassignment.proof_binding_id)
                .unwrap()
                .role = RuntimePrincipalRole::Admin;
            Ok(())
        })
        .unwrap();
        plant_principal_kind(
            data_dir.path(),
            &recovered_id,
            PrincipalKind::Agent,
            Some(usersai),
        );
        let protection = store_test_principal_root_protection_for(
            data_dir.path(),
            &reassignment.recovered_principal_id,
            usersai,
        );
        reassignment.kit = recovery_kit_from_archive(
            data_dir.path(),
            protection.protectors[0].archive.as_ref().unwrap(),
        )
        .unwrap();
        reassignment.protection = protection;
        reassignment.recovered_localhost_root = usersai.into();
        let path = auth_state_path(data_dir.path()).unwrap();
        let before = std::fs::read(&path).unwrap();

        // The kit itself is refused, also by a caller that holds the activation.
        let activation = PrincipalRootProtectionActivationGuard {
            _guard: principal_root_object_mutation_lock(data_dir.path())
                .lock()
                .unwrap(),
            _lifecycle: lock_principal_root_lifecycle(data_dir.path()).unwrap(),
        };
        let error = commit_recovered_root_reassignment(data_dir.path(), &activation, reassignment)
            .unwrap_err()
            .to_string();

        assert!(
            error.contains("recovery kit requires a human root"),
            "{error}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[cfg(unix)]
    #[test]
    fn recovered_root_reassignment_carries_admin_role_to_guest_importer() {
        let data_dir = tempfile::tempdir().unwrap();
        let (reassignment, current, _) = recovered_root_reassignment_fixture(data_dir.path());
        let owner = upsert_principal_for_binding_as_role(
            data_dir.path(),
            passkey_binding_with_credential("credential-owner", 1, 10, 10),
            reassignment.recovered_principal_id.clone(),
            RuntimePrincipalRole::Admin,
            10,
        )
        .unwrap();

        let recovered =
            commit_recovered_root_reassignment_for_test(data_dir.path(), reassignment).unwrap();

        assert_eq!(recovered.proof_binding_id, current.proof_binding_id);
        assert_eq!(recovered.role, RuntimePrincipalRole::Admin);
        let after = load_auth_state(data_dir.path()).unwrap();
        assert!(!after
            .principals
            .iter()
            .any(|principal| principal.proof_binding_id == owner.proof_binding_id));
        assert_eq!(
            active_admin_passkey_principal_count(data_dir.path()).unwrap(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn recovered_root_reassignment_refuses_kit_without_this_homes_root_key() {
        for case in ["wrong-data-key", "no-stored-binding"] {
            let data_dir = tempfile::tempdir().unwrap();
            let (reassignment, _, _) = recovered_root_reassignment_fixture(data_dir.path());
            upsert_principal_for_binding_as_role(
                data_dir.path(),
                passkey_binding_with_credential("credential-owner", 1, 10, 10),
                reassignment.recovered_principal_id.clone(),
                RuntimePrincipalRole::Admin,
                10,
            )
            .unwrap();
            match case {
                // A self-consistent Kit for the admin's id whose key is not
                // the one this Home stored for the admin.
                "wrong-data-key" => {
                    store_test_principal_root_protection(
                        data_dir.path(),
                        &reassignment.recovered_principal_id,
                    );
                }
                // The admin never made a Kit here: nothing to prove against.
                "no-stored-binding" => mutate_auth_state(data_dir.path(), |state| {
                    state.principal_root_protections.clear();
                    Ok(())
                })
                .unwrap(),
                _ => unreachable!(),
            }
            let path = auth_state_path(data_dir.path()).unwrap();
            let before = std::fs::read(&path).unwrap();

            let error = commit_recovered_root_reassignment_for_test(data_dir.path(), reassignment)
                .unwrap_err()
                .to_string();

            assert!(error.contains("root key"), "{case}: {error}");
            assert_eq!(std::fs::read(&path).unwrap(), before, "{case}");
        }
    }

    #[cfg(unix)]
    fn import_admin(dir: &Path) -> PrincipalRecord {
        upsert_principal_for_binding_as_role(
            dir,
            passkey_binding_with_credential("credential-home-admin", 1, 10, 10),
            "person:local:home-admin".to_string(),
            RuntimePrincipalRole::Admin,
            10,
        )
        .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn recovered_root_reassignment_refused_at_commit_leaves_no_archive_key() {
        for case in ["importer-revoked", "audit-rejected"] {
            let data_dir = tempfile::tempdir().unwrap();
            let (reassignment, current, _) = recovered_root_reassignment_fixture(data_dir.path());
            import_admin(data_dir.path());
            match case {
                // Revoked after the route's pre-check, before the commit.
                "importer-revoked" => {
                    revoke_passkey_binding(data_dir.path(), &current.proof_binding_id, now_ts())
                        .unwrap();
                }
                "audit-rejected" => inject_recovery_reassignment_test_fault(
                    data_dir.path(),
                    RecoveryReassignmentTestFault::AuditChainRejection,
                ),
                _ => unreachable!(),
            }
            let key_path = recovery_archive_key_path(data_dir.path()).unwrap();
            let auth_path = auth_state_path(data_dir.path()).unwrap();
            let before = std::fs::read(&auth_path).unwrap();

            commit_recovered_root_reassignment_for_test(data_dir.path(), reassignment).unwrap_err();

            assert!(!key_path.exists(), "{case}");
            assert_eq!(std::fs::read(&auth_path).unwrap(), before, "{case}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn recovered_root_reassignment_rolls_back_reserved_sidecars_before_auth_write() {
        let data_dir = tempfile::tempdir().unwrap();
        let (reassignment, current, current_grant) =
            recovered_root_reassignment_fixture(data_dir.path());
        upsert_principal_for_binding_as_role(
            data_dir.path(),
            passkey_binding_with_credential("credential-home-admin", 1, 10, 10),
            "person:local:home-admin".to_string(),
            RuntimePrincipalRole::Admin,
            10,
        )
        .unwrap();
        let replacement_session_id = reassignment.replacement_grant.session_id.clone();
        let mint_id = elastos_protected_content_contracts::Digest32::new([0x81; 32]);
        let prepared = prepared_creator_recovery_wraps_for_reassignment(&reassignment, mint_id);
        let sidecar_root = data_dir
            .path()
            .join("protected-content/creator-recovery-wraps");
        let sidecar = sidecar_root.join(format!("{}.bin", hex::encode(mint_id.as_bytes())));
        let binding = sidecar_root.join(format!("{}.binding", hex::encode(mint_id.as_bytes())));
        let auth_path = auth_state_path(data_dir.path()).unwrap();
        let before = std::fs::read(&auth_path).unwrap();
        inject_recovery_reassignment_test_fault(
            data_dir.path(),
            RecoveryReassignmentTestFault::AuthStateSave,
        );

        let error = commit_recovered_root_reassignment_with_creator_recovery_wraps_for_test(
            data_dir.path(),
            reassignment,
            prepared,
        )
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("injected recovery reassignment AuthStateSave failure"),
            "{error}"
        );

        assert_eq!(std::fs::read(auth_path).unwrap(), before);
        assert!(!sidecar.exists());
        assert!(!binding.exists());
        assert_eq!(
            load_principal_for_proof_binding(data_dir.path(), &current.proof_binding_id)
                .unwrap()
                .principal_id,
            current.principal_id
        );
        assert!(
            is_auth_session_active(data_dir.path(), &current_grant.session_id, now_ts(),).unwrap()
        );
        assert!(
            !is_auth_session_active(data_dir.path(), &replacement_session_id, now_ts(),).unwrap()
        );
    }

    #[test]
    fn recovered_root_reassignment_finishes_exact_commit_after_auth_write() {
        let data_dir = tempfile::tempdir().unwrap();
        let (reassignment, _, _) = recovered_root_reassignment_fixture(data_dir.path());
        upsert_principal_for_binding_as_role(
            data_dir.path(),
            passkey_binding_with_credential("credential-home-admin", 1, 10, 10),
            "person:local:home-admin".to_string(),
            RuntimePrincipalRole::Admin,
            10,
        )
        .unwrap();
        let replacement_session_id = reassignment.replacement_grant.session_id.clone();
        let mint_id = elastos_protected_content_contracts::Digest32::new([0x82; 32]);
        let prepared = prepared_creator_recovery_wraps_for_reassignment(&reassignment, mint_id);
        inject_recovery_reassignment_test_fault(
            data_dir.path(),
            RecoveryReassignmentTestFault::AfterAuthStateWrite,
        );

        commit_recovered_root_reassignment_with_creator_recovery_wraps_for_test(
            data_dir.path(),
            reassignment,
            prepared,
        )
        .unwrap();

        assert!(
            is_auth_session_active(data_dir.path(), &replacement_session_id, now_ts()).unwrap()
        );
        assert!(
            crate::protected_content_runtime::load_creator_recovery_wrap(data_dir.path(), mint_id,)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn recovered_root_reassignment_finishes_archive_commit_after_auth_write() {
        let data_dir = tempfile::tempdir().unwrap();
        let (reassignment, _, _) = recovered_root_reassignment_fixture(data_dir.path());
        import_admin(data_dir.path());
        let principal_id = reassignment.recovered_principal_id.clone();
        let localhost_root = reassignment.recovered_localhost_root.clone();
        let key_path = recovery_archive_key_path(data_dir.path()).unwrap();
        // The auth file is written, then a later step (the checkpoint) fails.
        inject_recovery_reassignment_test_fault(
            data_dir.path(),
            RecoveryReassignmentTestFault::AfterAuthStateWrite,
        );

        commit_recovered_root_reassignment_for_test(data_dir.path(), reassignment).unwrap();

        let written = load_auth_state_unverified(data_dir.path())
            .unwrap()
            .unwrap();
        let protection = written
            .principal_root_protections
            .iter()
            .find(|stored| {
                stored.principal_id == principal_id && stored.localhost_root == localhost_root
            })
            .unwrap();
        assert!(key_path.with_extension("key.enc").exists() && !key_path.exists());
        recovery_kit_from_archive(
            data_dir.path(),
            protection.protectors[0].archive.as_ref().unwrap(),
        )
        .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn recovered_root_reassignment_refuses_to_leave_home_without_admin() {
        let data_dir = tempfile::tempdir().unwrap();
        let (reassignment, _, _) = recovered_root_reassignment_fixture(data_dir.path());
        let path = auth_state_path(data_dir.path()).unwrap();
        let before = std::fs::read(&path).unwrap();

        let error = commit_recovered_root_reassignment_for_test(data_dir.path(), reassignment)
            .unwrap_err()
            .to_string();

        assert!(error.contains("active admin"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[cfg(unix)]
    #[test]
    fn recovered_root_reassignment_rejects_invalid_audit_signatures_before_mutation() {
        for case in ["malformed", "substituted", "wrong-runtime-signer"] {
            let data_dir = tempfile::tempdir().unwrap();
            let (mut reassignment, current, current_grant) =
                recovered_root_reassignment_fixture(data_dir.path());
            mutate_auth_state(data_dir.path(), |state| {
                state
                    .principals
                    .iter_mut()
                    .find(|principal| principal.proof_binding_id == current.proof_binding_id)
                    .unwrap()
                    .initial_profile_display_name = Some("Original Create name".into());
                Ok(())
            })
            .unwrap();
            match case {
                "malformed" => {
                    reassignment.signed_audit_event.signature =
                        Some("not-a-valid-signature".to_string());
                }
                "substituted" => {
                    reassignment.signed_audit_event.reason =
                        "substituted after Runtime signing".to_string();
                }
                "wrong-runtime-signer" => {
                    let foreign_dir = tempfile::tempdir().unwrap();
                    reassignment.signed_audit_event =
                        sign_audit_event(foreign_dir.path(), reassignment.signed_audit_event)
                            .unwrap();
                }
                _ => unreachable!(),
            }
            let replacement_session_id = reassignment.replacement_grant.session_id.clone();
            let before = serde_json::to_value(load_auth_state(data_dir.path()).unwrap()).unwrap();

            let error = commit_recovered_root_reassignment_for_test(data_dir.path(), reassignment)
                .unwrap_err()
                .to_string();

            assert!(
                error.contains("signature") || error.contains("signer"),
                "{case} failed for an unexpected reason: {error}"
            );
            let after = serde_json::to_value(load_auth_state(data_dir.path()).unwrap()).unwrap();
            assert_eq!(after, before, "{case} mutated auth state");
            let retained =
                load_principal_for_proof_binding(data_dir.path(), &current.proof_binding_id)
                    .unwrap();
            assert_eq!(retained.principal_id, current.principal_id);
            assert_eq!(
                confirmed_initial_profile_name(data_dir.path(), &current_grant).unwrap(),
                Some("Original Create name".into())
            );
            assert!(
                is_auth_session_active(data_dir.path(), &current_grant.session_id, now_ts())
                    .unwrap()
            );
            assert!(
                !is_auth_session_active(data_dir.path(), &replacement_session_id, now_ts())
                    .unwrap()
            );
        }
    }
    #[cfg(unix)]
    #[test]
    fn passkey_principal_upsert_preserves_creation_time() {
        let data_dir = tempfile::tempdir().unwrap();

        let first =
            upsert_principal_for_binding(data_dir.path(), passkey_binding(1, 10, 10), 10).unwrap();
        let second =
            upsert_principal_for_binding(data_dir.path(), passkey_binding(2, 20, 20), 20).unwrap();

        assert_eq!(first.principal_id, second.principal_id);
        let passkey = second.proof_binding.passkey.unwrap();
        assert_eq!(passkey.created_at, 10);
        assert_eq!(passkey.last_used_at, 20);
        assert_eq!(passkey.sign_count, 2);
        assert_eq!(second.role, RuntimePrincipalRole::Guest);
        assert!(second.localhost_root.starts_with("localhost://Users/"));
    }
    #[cfg(unix)]
    #[test]
    fn passkey_principal_role_and_root_are_explicit() {
        let data_dir = tempfile::tempdir().unwrap();
        let now = 10;
        let principal_id =
            passkey_credential_principal_id("elastos.elacitylabs.com", "credential-1").unwrap();

        let principal = upsert_principal_for_binding_as_role(
            data_dir.path(),
            passkey_binding(1, now, now),
            principal_id.clone(),
            RuntimePrincipalRole::Admin,
            now,
        )
        .unwrap();

        assert_eq!(principal.role, RuntimePrincipalRole::Admin);
        assert_eq!(
            principal.localhost_root,
            "localhost://Users/24182714fcf4f264a8c3dda2"
        );
        assert_eq!(active_passkey_principal_count(data_dir.path()).unwrap(), 1);
    }

    /// An existing stored Agent keeps its kind-derived UsersAI root when its
    /// binding is upserted under a new id. The stored kind chooses the root.
    #[cfg(unix)]
    #[test]
    fn stored_agent_upsert_keeps_its_usersai_root() {
        let data_dir = tempfile::tempdir().unwrap();
        let first =
            upsert_principal_for_binding(data_dir.path(), passkey_binding(1, 10, 10), 10).unwrap();
        plant_principal_kind(
            data_dir.path(),
            &first.principal_id,
            PrincipalKind::Agent,
            None,
        );
        let before = auth_state_file_bytes(data_dir.path());
        let error = upsert_principal_for_binding_as_role_named(
            data_dir.path(),
            passkey_binding(2, 20, 20),
            "person:local:agent-upsert-literal".to_string(),
            RuntimePrincipalRole::Admin,
            None,
            20,
        )
        .expect_err("a quarantined agent record cannot be upserted");
        assert!(
            error.to_string().contains("agent kind binding mismatch"),
            "{error}"
        );
        assert_eq!(auth_state_file_bytes(data_dir.path()), before);
    }
    #[cfg(unix)]
    #[test]
    fn passkey_promotion_changes_active_guest_to_admin() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal = upsert_principal_for_binding_as_role(
            data_dir.path(),
            passkey_binding(1, 10, 10),
            "person:local:guest".to_string(),
            RuntimePrincipalRole::Guest,
            10,
        )
        .unwrap();

        let promoted =
            promote_passkey_to_admin(data_dir.path(), &principal.proof_binding_id, 20).unwrap();

        assert_eq!(promoted.role, RuntimePrincipalRole::Admin);
        assert_eq!(promoted.updated_at, 20);
        assert_eq!(
            active_admin_passkey_principal_count(data_dir.path()).unwrap(),
            1
        );
    }
    #[cfg(unix)]
    #[test]
    fn passkey_demotion_changes_active_admin_to_guest_but_keeps_one_admin() {
        let data_dir = tempfile::tempdir().unwrap();
        let primary = upsert_principal_for_binding_as_role(
            data_dir.path(),
            passkey_binding_with_credential("credential-1", 1, 10, 10),
            "person:local:admin-1".to_string(),
            RuntimePrincipalRole::Admin,
            10,
        )
        .unwrap();
        let secondary = upsert_principal_for_binding_as_role(
            data_dir.path(),
            passkey_binding_with_credential("credential-2", 1, 12, 12),
            "person:local:admin-2".to_string(),
            RuntimePrincipalRole::Admin,
            12,
        )
        .unwrap();

        let demoted =
            demote_passkey_to_guest(data_dir.path(), &secondary.proof_binding_id, 20).unwrap();

        assert_eq!(demoted.role, RuntimePrincipalRole::Guest);
        assert_eq!(demoted.updated_at, 20);
        assert_eq!(
            active_admin_passkey_principal_count(data_dir.path()).unwrap(),
            1
        );
        let primary =
            load_principal_for_proof_binding(data_dir.path(), &primary.proof_binding_id).unwrap();
        assert_eq!(primary.role, RuntimePrincipalRole::Admin);
    }
    #[cfg(unix)]
    #[test]
    fn passkey_demotion_rejects_last_admin() {
        let data_dir = tempfile::tempdir().unwrap();
        let admin = upsert_principal_for_binding_as_role(
            data_dir.path(),
            passkey_binding(1, 10, 10),
            "person:local:admin".to_string(),
            RuntimePrincipalRole::Admin,
            10,
        )
        .unwrap();

        let err = demote_passkey_to_guest(data_dir.path(), &admin.proof_binding_id, 20)
            .unwrap_err()
            .to_string();

        assert!(err.contains("last admin passkey cannot be demoted"));
    }

    #[cfg(unix)]
    #[test]
    fn guest_registration_defaults_off_and_can_be_toggled() {
        let data_dir = tempfile::tempdir().unwrap();

        assert!(!guest_registration_enabled(data_dir.path()).unwrap());
        assert!(set_guest_registration_enabled(data_dir.path(), true, 20).unwrap());
        assert!(guest_registration_enabled(data_dir.path()).unwrap());
        assert!(!set_guest_registration_enabled(data_dir.path(), false, 30).unwrap());
        assert!(!guest_registration_enabled(data_dir.path()).unwrap());

        let state = load_auth_state(data_dir.path()).unwrap();
        assert_eq!(state.audit.len(), 2);
        assert_eq!(state.audit_chain.len(), 2);
        assert_eq!(state.audit_chain[0].sequence, 1);
        assert_eq!(
            state.audit_chain[1].previous_hash,
            state.audit_chain[0].chain_hash
        );
        assert!(state.audit.iter().all(|event| event
            .signer_did
            .as_deref()
            .is_some_and(|did| did.starts_with("did:key:"))));
        assert!(state.audit.iter().all(|event| event
            .signature
            .as_deref()
            .is_some_and(|signature| signature.len() == 128)));
    }

    #[cfg(unix)]
    #[test]
    fn persisted_audit_events_are_always_runtime_signed() {
        let data_dir = tempfile::tempdir().unwrap();
        append_audit_event(
            data_dir.path(),
            RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.to_string(),
                event_id: "audit:foreign-claim".to_string(),
                event_type: "test.foreign-claim".to_string(),
                principal_id: None,
                proof_binding_id: None,
                session_id: None,
                challenge_id: None,
                capsule_id: Some("component-test".to_string()),
                result: "claimed".to_string(),
                reason: "guest-supplied claim".to_string(),
                occurred_at: 1,
                signer_did: Some("did:key:guest".to_string()),
                signature: Some("guest-signature".to_string()),
            },
        )
        .unwrap();

        let state = load_auth_state(data_dir.path()).unwrap();
        let event = state.audit.last().unwrap();
        assert_ne!(event.signer_did.as_deref(), Some("did:key:guest"));
        assert_ne!(event.signature.as_deref(), Some("guest-signature"));
        assert!(event
            .signer_did
            .as_deref()
            .is_some_and(|did| did.starts_with("did:key:")));
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_audit_appends_do_not_race_on_temp_file() {
        let data_dir = tempfile::tempdir().unwrap();
        append_audit_event(
            data_dir.path(),
            RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.to_string(),
                event_id: "audit:seed".to_string(),
                event_type: "test.seed".to_string(),
                principal_id: Some("person:local:test".to_string()),
                proof_binding_id: None,
                session_id: Some("session:test".to_string()),
                challenge_id: None,
                capsule_id: Some("browser".to_string()),
                result: "allowed".to_string(),
                reason: "seed signing key".to_string(),
                occurred_at: 1,
                signer_did: None,
                signature: None,
            },
        )
        .unwrap();

        let mut handles = Vec::new();
        for index in 0..24 {
            let data_dir = data_dir.path().to_path_buf();
            handles.push(std::thread::spawn(move || {
                append_audit_event(
                    &data_dir,
                    RuntimeAuditEventV1 {
                        schema: RuntimeAuditEventV1::SCHEMA.to_string(),
                        event_id: format!("audit:browser-chain-read:{index}"),
                        event_type: "browser.chain_read.completed".to_string(),
                        principal_id: Some("person:local:test".to_string()),
                        proof_binding_id: None,
                        session_id: Some("session:test".to_string()),
                        challenge_id: Some(format!("read:{index}")),
                        capsule_id: Some("browser".to_string()),
                        result: "allowed".to_string(),
                        reason: "method=eth_call decision=provider_mediated_typed_read".to_string(),
                        occurred_at: 2 + index,
                        signer_did: None,
                        signature: None,
                    },
                )
            }));
        }

        for handle in handles {
            handle.join().unwrap().unwrap();
        }

        let state = load_auth_state(data_dir.path()).unwrap();
        let read_events = state
            .audit
            .iter()
            .filter(|event| event.event_type == "browser.chain_read.completed")
            .count();
        assert_eq!(read_events, 24);
        assert_eq!(state.audit_chain.len(), state.audit.len());
    }

    #[cfg(unix)]
    #[test]
    fn audit_chain_rejects_tampered_event_content() {
        let data_dir = tempfile::tempdir().unwrap();
        append_audit_event(
            data_dir.path(),
            RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.to_string(),
                event_id: "audit:tamper-test".to_string(),
                event_type: "test.audit".to_string(),
                principal_id: Some("person:local:test".to_string()),
                proof_binding_id: None,
                session_id: Some("session:test".to_string()),
                challenge_id: None,
                capsule_id: Some("system".to_string()),
                result: "allowed".to_string(),
                reason: "original".to_string(),
                occurred_at: 1,
                signer_did: None,
                signature: None,
            },
        )
        .unwrap();
        let path = auth_state_path(data_dir.path()).unwrap();
        let mut state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        state["audit"][0]["reason"] = serde_json::json!("tampered");
        std::fs::write(path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();

        let err = load_auth_state(data_dir.path()).unwrap_err();
        assert!(err.to_string().contains("audit event signature is invalid"));
    }

    #[cfg(unix)]
    #[test]
    fn audit_chain_activation_recovers_and_rejects_signed_state_rollback() {
        let data_dir = tempfile::tempdir().unwrap();
        append_audit_event(data_dir.path(), test_audit_event(1)).unwrap();

        let marker_path = audit_chain_activation_path(data_dir.path()).unwrap();
        let marker = std::fs::read(&marker_path).unwrap();

        std::fs::remove_file(&marker_path).unwrap();
        verify_auth_audit_chain_ready(data_dir.path()).unwrap();
        assert_eq!(std::fs::read(&marker_path).unwrap(), marker);

        let auth_path = auth_state_path(data_dir.path()).unwrap();
        let first_state = std::fs::read(&auth_path).unwrap();
        append_audit_event(data_dir.path(), test_audit_event(2)).unwrap();
        std::fs::write(&auth_path, first_state).unwrap();

        let err = load_auth_state(data_dir.path()).unwrap_err().to_string();
        assert!(err.contains("audit chain rollback detected"));
    }
    #[cfg(unix)]
    #[test]
    fn audit_chain_activation_advances_after_an_interrupted_checkpoint_publish() {
        let data_dir = tempfile::tempdir().unwrap();
        append_audit_event(data_dir.path(), test_audit_event(1)).unwrap();

        let marker_path = audit_chain_activation_path(data_dir.path()).unwrap();
        let stale_marker = std::fs::read(&marker_path).unwrap();
        append_audit_event(data_dir.path(), test_audit_event(2)).unwrap();
        let advanced_marker = std::fs::read(&marker_path).unwrap();
        assert_ne!(stale_marker, advanced_marker);

        std::fs::write(&marker_path, stale_marker).unwrap();
        verify_auth_audit_chain_ready(data_dir.path()).unwrap();
        assert_eq!(std::fs::read(&marker_path).unwrap(), advanced_marker);
    }

    #[cfg(unix)]
    fn pin_cached_activation_metadata_to_the_live_file(data_dir: &std::path::Path) {
        let live = observe_audit_chain_activation_file_identity(data_dir)
            .unwrap()
            .expect("activation record");
        let mut cache = verified_auth_state_cache()
            .lock()
            .expect("verified auth state cache");
        let cached = cache
            .get_mut(&auth_state_cache_key(data_dir))
            .expect("cached auth state")
            .activation_identity
            .as_mut()
            .expect("cached activation identity");
        assert_ne!(
            cached.content_hash, live.content_hash,
            "stale activation bytes must change the content hash"
        );
        assert_ne!(cached.content_hash, [0; 32]);
        let content_hash = cached.content_hash;
        *cached = live;
        cached.content_hash = content_hash;
    }

    /// A same-length rewrite can keep the inode and the timestamps. Metadata
    /// then matches the cached activation record, and a cache hit used to
    /// return without publishing the newer checkpoint.
    #[cfg(unix)]
    #[test]
    fn audit_chain_activation_advances_when_metadata_matches_the_stale_checkpoint() {
        let data_dir = tempfile::tempdir().unwrap();
        append_audit_event(data_dir.path(), test_audit_event(1)).unwrap();
        let marker_path = audit_chain_activation_path(data_dir.path()).unwrap();
        let stale_marker = std::fs::read(&marker_path).unwrap();
        append_audit_event(data_dir.path(), test_audit_event(2)).unwrap();
        let advanced_marker = std::fs::read(&marker_path).unwrap();
        assert_ne!(stale_marker, advanced_marker);

        std::fs::write(&marker_path, stale_marker).unwrap();
        pin_cached_activation_metadata_to_the_live_file(data_dir.path());
        verify_auth_audit_chain_ready(data_dir.path()).unwrap();
        assert_eq!(std::fs::read(&marker_path).unwrap(), advanced_marker);
    }

    #[cfg(unix)]
    #[test]
    fn audit_chain_activation_rejects_same_sequence_substitution() {
        let data_dir = tempfile::tempdir().unwrap();
        append_audit_event(data_dir.path(), test_audit_event(1)).unwrap();
        let activated_at = load_auth_state(data_dir.path())
            .unwrap()
            .audit_chain_state
            .unwrap()
            .activated_at;

        let mut substituted = AuthState {
            audit_chain_state: Some(
                sign_audit_chain_state(data_dir.path(), activated_at, None).unwrap(),
            ),
            ..AuthState::default()
        };
        let mut event = test_audit_event(1);
        event.reason = "substituted-at-the-same-sequence".to_string();
        let event = sign_audit_event(data_dir.path(), event).unwrap();
        push_audit_event(data_dir.path(), &mut substituted, event).unwrap();
        std::fs::write(
            auth_state_path(data_dir.path()).unwrap(),
            serde_json::to_vec_pretty(&substituted).unwrap(),
        )
        .unwrap();

        let error = load_auth_state(data_dir.path()).unwrap_err().to_string();
        assert!(error.contains("truncation or substitution detected"));
    }

    #[cfg(unix)]
    #[test]
    fn first_authority_write_activates_the_signed_audit_checkpoint() {
        let data_dir = tempfile::tempdir().unwrap();
        upsert_principal_for_binding(data_dir.path(), passkey_binding(1, 10, 10), 10).unwrap();

        let state = load_auth_state(data_dir.path()).unwrap();
        let activation = load_audit_chain_activation(data_dir.path())
            .unwrap()
            .unwrap();
        let chain_state = state.audit_chain_state.as_ref().unwrap();
        assert_eq!(activation.activated_at, chain_state.activated_at);
        assert_eq!(activation.checkpoint.head_sequence, 0);
        assert_eq!(activation.checkpoint.head_hash, AUDIT_CHAIN_GENESIS);
    }

    #[cfg(unix)]
    #[test]
    fn audit_chain_rejects_foreign_signers_for_every_artifact() {
        let data_dir = tempfile::tempdir().unwrap();
        for index in 1..=3 {
            append_audit_event(data_dir.path(), test_audit_event(index)).unwrap();
        }
        let mut state = load_auth_state(data_dir.path()).unwrap();
        owner_audit::retain_audit_tail(data_dir.path(), &mut state, 2).unwrap();
        let activated_at = state.audit_chain_state.as_ref().unwrap().activated_at;
        state.audit_chain_state = Some(
            sign_audit_chain_state(data_dir.path(), activated_at, state.audit_chain.last())
                .unwrap(),
        );
        let foreign_dir = tempfile::tempdir().unwrap();
        let (_, foreign_did) = elastos_identity::load_or_create_did(foreign_dir.path()).unwrap();

        let activation_path = audit_chain_activation_path(data_dir.path()).unwrap();
        let activation_bytes = std::fs::read(&activation_path).unwrap();
        let mut foreign_activation: AuditChainActivationV2 =
            serde_json::from_slice(&activation_bytes).unwrap();
        foreign_activation.signer_did = foreign_did.clone();
        std::fs::write(
            &activation_path,
            serde_json::to_vec_pretty(&foreign_activation).unwrap(),
        )
        .unwrap();
        let err = load_auth_state(data_dir.path()).unwrap_err();
        assert!(err
            .to_string()
            .contains("audit chain activation signer is not the Runtime identity"));
        std::fs::write(&activation_path, activation_bytes).unwrap();

        let mut foreign_event = state.clone();
        foreign_event.audit[0].signer_did = Some(foreign_did.clone());
        let err = verify_audit_chain(data_dir.path(), &foreign_event).unwrap_err();
        assert!(err
            .to_string()
            .contains("audit event signer is not the Runtime identity"));

        let mut foreign_link = state.clone();
        foreign_link.audit_chain[0].signer_did = foreign_did.clone();
        let err = verify_audit_chain(data_dir.path(), &foreign_link).unwrap_err();
        assert!(err
            .to_string()
            .contains("audit chain link signer is not the Runtime identity"));

        let mut foreign_anchor = state.clone();
        foreign_anchor
            .audit_chain_anchor
            .as_mut()
            .unwrap()
            .signer_did = foreign_did.clone();
        let err = verify_audit_chain(data_dir.path(), &foreign_anchor).unwrap_err();
        assert!(err
            .to_string()
            .contains("audit chain anchor signer is not the Runtime identity"));

        let mut foreign_state = state;
        foreign_state.audit_chain_state.as_mut().unwrap().signer_did = foreign_did;
        let err = verify_audit_chain(data_dir.path(), &foreign_state).unwrap_err();
        assert!(err
            .to_string()
            .contains("audit chain state signer is not the Runtime identity"));
    }

    #[cfg(unix)]
    #[test]
    fn retained_audit_chain_requires_its_signed_anchor() {
        let data_dir = tempfile::tempdir().unwrap();
        let mut state = AuthState::default();
        ensure_audit_chain_state(data_dir.path(), &mut state).unwrap();
        save_auth_state(data_dir.path(), &state, None).unwrap();
        for index in 1..=3 {
            let event = sign_audit_event(data_dir.path(), test_audit_event(index)).unwrap();
            push_audit_event(data_dir.path(), &mut state, event).unwrap();
        }
        owner_audit::retain_audit_tail(data_dir.path(), &mut state, 2).unwrap();
        let activated_at = state.audit_chain_state.as_ref().unwrap().activated_at;
        state.audit_chain_state = Some(
            sign_audit_chain_state(data_dir.path(), activated_at, state.audit_chain.last())
                .unwrap(),
        );
        save_auth_state(data_dir.path(), &state, None).unwrap();

        let retained = load_auth_state(data_dir.path()).unwrap();
        let anchor = retained.audit_chain_anchor.as_ref().unwrap();
        assert_eq!(anchor.sequence, 1);
        assert_eq!(retained.audit_chain[0].sequence, 2);
        assert_eq!(retained.audit_chain[0].previous_hash, anchor.chain_hash);

        let mut truncated = retained;
        truncated.audit.remove(0);
        truncated.audit_chain.remove(0);
        let activated_at = truncated.audit_chain_state.as_ref().unwrap().activated_at;
        truncated.audit_chain_state = Some(
            sign_audit_chain_state(data_dir.path(), activated_at, truncated.audit_chain.last())
                .unwrap(),
        );
        let err = save_auth_state(data_dir.path(), &truncated, None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not continue from its retained anchor"));
    }

    #[cfg(unix)]
    #[test]
    fn legacy_unchained_authority_is_rejected_before_expiry_pruning() {
        let data_dir = tempfile::tempdir().unwrap();
        let mut legacy = AuthState::default();
        legacy.challenges.push(StoredAuthChallenge {
            challenge: AuthChallengeV1 {
                schema: AuthChallengeV1::SCHEMA.to_string(),
                challenge_id: "challenge:legacy-expired".to_string(),
                domain: "localhost".to_string(),
                uri: "http://localhost/apps/home/".to_string(),
                statement: "Sign in to ElastOS Runtime.".to_string(),
                address: "0x1111111111111111111111111111111111111111".to_string(),
                chain_id: 20,
                nonce: "legacy-expired".to_string(),
                issued_at: 0,
                expires_at: 1,
                resources: vec!["elastos://auth/challenge/legacy-expired".to_string()],
            },
            consumed_at: None,
        });
        let path = auth_state_path(data_dir.path()).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_vec_pretty(&legacy).unwrap()).unwrap();

        let err = load_auth_state(data_dir.path()).unwrap_err().to_string();
        assert!(err.contains("unchained auth state is unsupported"));
        assert!(err.contains("fresh data root"));
        assert!(err.contains("no automatic migration"));
    }

    #[cfg(unix)]
    #[test]
    fn auth_secret_files_are_private_and_symlink_paths_fail_closed() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let data_dir = tempfile::tempdir().unwrap();
        append_audit_event(data_dir.path(), test_audit_event(1)).unwrap();
        for path in [
            auth_state_path(data_dir.path()).unwrap(),
            audit_chain_activation_path(data_dir.path()).unwrap(),
            auth_state_lock_path(data_dir.path()).unwrap(),
            audit_chain_activation_lock_path(data_dir.path()).unwrap(),
        ] {
            assert_eq!(
                std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        let marker = audit_chain_activation_path(data_dir.path()).unwrap();
        let target = marker.with_file_name("attacker-activation.json");
        std::fs::write(&target, b"{}").unwrap();
        std::fs::remove_file(&marker).unwrap();
        symlink(&target, &marker).unwrap();
        let error = load_auth_state(data_dir.path()).unwrap_err().to_string();
        assert!(error.contains("regular non-symlink file"));

        let poisoned_data_dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let relative_auth_parent = auth_state_path(poisoned_data_dir.path())
            .unwrap()
            .parent()
            .unwrap()
            .strip_prefix(poisoned_data_dir.path())
            .unwrap()
            .to_path_buf();
        let first_component = relative_auth_parent
            .components()
            .next()
            .expect("auth path must be below the data root");
        symlink(
            outside.path(),
            poisoned_data_dir.path().join(first_component.as_os_str()),
        )
        .unwrap();
        let error = append_audit_event(poisoned_data_dir.path(), test_audit_event(1))
            .unwrap_err()
            .to_string();
        assert!(error.contains("regular non-symlink directories"));
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_session_grants_do_not_lose_tokens() {
        let data_dir = tempfile::tempdir().unwrap();
        let now = now_ts();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(24));
        let mut handles = Vec::new();

        for index in 0..24 {
            let data_dir = data_dir.path().to_path_buf();
            let barrier = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                store_session_grant(
                    &data_dir,
                    AuthSessionGrantV1 {
                        schema: AuthSessionGrantV1::SCHEMA.to_string(),
                        principal_did: None,
                        grant_id: format!("grant:{index}"),
                        session_id: format!("auth:{index}"),
                        principal_id: "person:local:test".to_string(),
                        proof_binding_id: "proof:passkey:test".to_string(),
                        issued_at: now,
                        expires_at: now + 1_000,
                        apps: vec!["home".to_string(), "system".to_string()],
                    },
                )
            }));
        }

        for handle in handles {
            handle.join().unwrap().unwrap();
        }

        let state = load_auth_state(data_dir.path()).unwrap();
        for index in 0..24 {
            let session_id = format!("auth:{index}");
            assert!(
                state
                    .sessions
                    .iter()
                    .any(|stored| stored.grant.session_id == session_id
                        && stored.revoked_at.is_none()),
                "missing active session {session_id}",
            );
        }
        assert_eq!(state.sessions.len(), 24);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_supports_concurrent_writers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(24));
        let mut handles = Vec::new();

        for index in 0..24 {
            let path = path.clone();
            let barrier = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                atomic_write(&path, format!("writer-{index}").as_bytes())
            }));
        }

        for handle in handles {
            handle.join().unwrap().unwrap();
        }
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .starts_with("writer-"));
        assert_eq!(
            std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .count(),
            1
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_cleans_up_a_staged_file_when_rename_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::create_dir(&path).unwrap();

        assert!(atomic_write(&path, b"replacement").is_err());
        assert!(path.is_dir());
        assert_eq!(
            std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .count(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn principal_root_object_stays_plaintext_without_protection() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:plain-root";
        store_test_human_principal(data_dir.path(), principal_id);
        let localhost_root = principal_localhost_root(principal_id);
        let object_uri = format!("{localhost_root}/Documents/plain.md");
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::set_permissions(
                path.parent().unwrap(),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }

        write_principal_root_object(
            data_dir.path(),
            principal_id,
            &localhost_root,
            &object_uri,
            &path,
            b"plain body",
        )
        .unwrap();

        assert_eq!(std::fs::read(&path).unwrap(), b"plain body");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            assert_eq!(
                std::fs::metadata(path.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
        }
        assert_eq!(
            read_principal_root_object(
                data_dir.path(),
                principal_id,
                &localhost_root,
                &object_uri,
                &path,
            )
            .unwrap(),
            b"plain body"
        );
    }

    #[cfg(unix)]
    #[test]
    fn child_save_refuses_missing_parent_lifecycle_without_creating_files() {
        for removed in [false, true] {
            let parent = tempfile::tempdir().unwrap();
            let child = tempfile::tempdir().unwrap();
            let principal = "person:local:missing-parent-lock";
            let root = principal_localhost_root(principal);
            let uri = format!("{root}/Documents/save.md");
            let path = rooted_localhost_fs_path(child.path(), &uri).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"first").unwrap();
            // The child stores the person (S12): the stored-record binding
            // check passes, so the missing parent fence is what refuses.
            store_test_human_principal(child.path(), principal);
            let lock_path = auth_state_path(parent.path())
                .unwrap()
                .with_file_name(PRINCIPAL_ROOT_LIFECYCLE_LOCK_FILE);
            if removed {
                prepare_principal_root_lifecycle(parent.path()).unwrap();
                std::fs::remove_file(&lock_path).unwrap();
            }
            let _launch = crate::api::gateway::set_test_home_launch_auth_data_dir(parent.path());
            let error =
                write_principal_root_object(child.path(), principal, &root, &uri, &path, b"second")
                    .unwrap_err();
            assert!(error.is::<ProtectedRecordKeptElsewhere>());
            assert_eq!(std::fs::read(&path).unwrap(), b"first");
            assert!(!lock_path.exists());
            let unchanged = if removed {
                lock_path.parent().unwrap()
            } else {
                parent.path()
            };
            assert_eq!(std::fs::read_dir(unchanged).unwrap().count(), 0);

            // Only the parent can restore the fence. Activation still owns
            // that same file before publishing protection. Activation checks
            // the parent's stored record, so the parent stores the person now,
            // after the empty-folder check above.
            store_test_human_principal(parent.path(), principal);
            let activation =
                begin_declarative_principal_root_protection_activation_migrating_plaintext(
                    parent.path(),
                    principal,
                    &root,
                    &[],
                )
                .unwrap();
            assert!(lock_path.is_file());
            let error =
                write_principal_root_object(child.path(), principal, &root, &uri, &path, b"second")
                    .unwrap_err();
            assert!(error.is::<ProtectedRecordKeptElsewhere>());
            assert_eq!(std::fs::read(&path).unwrap(), b"first");
            store_test_principal_root_protection(parent.path(), principal);
            drop(activation);
            child_save_refuses_published_parent_protection(
                parent.path(),
                child.path(),
                principal,
                &root,
                &uri,
                &path,
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn child_save_activation_first_refuses_during_and_after_activation() {
        let parent = tempfile::tempdir().unwrap();
        let child = tempfile::tempdir().unwrap();
        let principal = "person:local:activation-first";
        let root = principal_localhost_root(principal);
        let uri = format!("{root}/Documents/save.md");
        let path = rooted_localhost_fs_path(child.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"first").unwrap();
        let revision = principal_root_object_revision(principal, &uri, b"first");
        // Both Runtimes store the person (S12): activation checks the
        // parent's record and each child writer the child's, so the parent
        // fence is what refuses below, not a missing record.
        store_test_human_principal(parent.path(), principal);
        store_test_human_principal(child.path(), principal);
        let _launch = crate::api::gateway::set_test_home_launch_auth_data_dir(parent.path());
        let mut activation = Some(
            begin_declarative_principal_root_protection_activation_migrating_plaintext(
                parent.path(),
                principal,
                &root,
                &[],
            )
            .unwrap(),
        );

        assert!(activation.as_ref().unwrap().plaintext_objects.is_empty());
        assert!(
            load_principal_root_protection(parent.path(), principal, &root)
                .unwrap()
                .is_none()
        );

        // Check every entry into the shared writer while activation owns the
        // file lock before publishing protection, and after releasing the lock
        // with protection published. The child is outside the parent's scan.
        for phase in ["locked", "protected"] {
            for writer in [
                "plain",
                "create",
                "absent",
                "revision",
                "mutation",
                "protected",
            ] {
                let started = std::time::Instant::now();
                let result = match writer {
                    "create" => {
                        let uri = format!("{root}/Documents/new.md");
                        let path = rooted_localhost_fs_path(child.path(), &uri).unwrap();
                        create_principal_root_object(
                            child.path(),
                            principal,
                            &root,
                            &uri,
                            &path,
                            b"second",
                            &|_, _| Ok(()),
                        )
                    }
                    "absent" => {
                        let uri = format!("{root}/Documents/new.md");
                        let path = rooted_localhost_fs_path(child.path(), &uri).unwrap();
                        write_principal_root_object_if_revision(
                            child.path(),
                            principal,
                            &root,
                            &uri,
                            &path,
                            b"second",
                            PrincipalRootObjectPrecondition::Absent,
                        )
                    }
                    "revision" => write_principal_root_object_if_revision(
                        child.path(),
                        principal,
                        &root,
                        &uri,
                        &path,
                        b"second",
                        PrincipalRootObjectPrecondition::Revision(&revision),
                    ),
                    "mutation" => PrincipalRootObjectMutation::acquire(child.path())
                        .unwrap()
                        .write(principal, &root, &uri, &path, b"second"),
                    "protected" => write_protected_principal_root_object(
                        child.path(),
                        principal,
                        &root,
                        &uri,
                        &path,
                        b"second",
                    ),
                    _ => write_principal_root_object(
                        child.path(),
                        principal,
                        &root,
                        &uri,
                        &path,
                        b"second",
                    ),
                };
                assert!(started.elapsed() < std::time::Duration::from_secs(2));
                let error = result.expect_err("activation owns the parent root");
                assert!(
                    error.is::<ProtectedRecordKeptElsewhere>(),
                    "{phase}/{writer}: {error:#}"
                );
                assert_eq!(std::fs::read(&path).unwrap(), b"first");
                let new_uri = format!("{root}/Documents/new.md");
                assert!(!rooted_localhost_fs_path(child.path(), &new_uri)
                    .unwrap()
                    .exists());
            }
            if phase == "locked" {
                store_test_principal_root_protection(parent.path(), principal);
                drop(activation.take());
            }
        }
    }

    #[cfg(unix)]
    fn child_save_refuses_published_parent_protection(
        parent: &Path,
        child: &Path,
        principal: &str,
        root: &str,
        uri: &str,
        path: &Path,
    ) {
        assert!(load_principal_root_protection(parent, principal, root)
            .unwrap()
            .is_some());
        let error =
            write_principal_root_object(child, principal, root, uri, path, b"second").unwrap_err();
        assert!(error.is::<ProtectedRecordKeptElsewhere>());
        assert_eq!(std::fs::read(path).unwrap(), b"first");
    }

    #[cfg(unix)]
    #[test]
    fn child_save_child_first_holds_parent_lifecycle_through_commit() {
        let parent = tempfile::tempdir().unwrap();
        let child = tempfile::tempdir().unwrap();
        let principal = "person:local:child-first";
        // Both Runtimes store the person (S12): the child's save passes the
        // stored-record check, and activation inside the hook meets the held
        // fence (WouldBlock), not a missing record.
        store_test_human_principal(parent.path(), principal);
        store_test_human_principal(child.path(), principal);
        prepare_principal_root_lifecycle(parent.path()).unwrap();
        let root = principal_localhost_root(principal);
        let uri = format!("{root}/Documents/save.md");
        let path = rooted_localhost_fs_path(child.path(), &uri).unwrap();
        let _launch = crate::api::gateway::set_test_home_launch_auth_data_dir(parent.path());
        assert!(
            load_principal_root_protection(child.path(), principal, &root)
                .unwrap()
                .is_none()
        );
        assert!(
            load_principal_root_protection(parent.path(), principal, &root)
                .unwrap()
                .is_none()
        );
        let (send, receive) = std::sync::mpsc::channel();
        let parent_path = parent.path().to_path_buf();
        let child_path = path.clone();
        let activation_root = root.clone();
        OBJECT_COMMIT_TEST_HOOK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |committing| {
                assert_eq!(committing, child_path);
                assert!(!committing.exists(), "child is paused before its rename");
                let activation =
                    begin_declarative_principal_root_protection_activation_migrating_plaintext(
                        &parent_path,
                        principal,
                        &activation_root,
                        &[],
                    );
                let refused = match activation {
                    Err(error) => {
                        assert_eq!(
                            error
                                .downcast_ref::<std::io::Error>()
                                .map(|error| error.kind()),
                            Some(ErrorKind::WouldBlock)
                        );
                        true
                    }
                    Ok(activation) => {
                        // Without the fence, activation completes before the
                        // paused child's plaintext commit, reproducing the race.
                        assert!(activation.plaintext_objects.is_empty());
                        store_test_principal_root_protection(&parent_path, principal);
                        drop(activation);
                        false
                    }
                };
                send.send(refused).unwrap();
            }));
        });
        PrincipalRootObjectMutation::acquire(child.path())
            .unwrap()
            .write(principal, &root, &uri, &path, b"first")
            .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        assert!(
            receive.try_recv().unwrap(),
            "parent activation overtook the child commit"
        );

        // Once the save returns, activation can scan and finish. The child
        // copy is outside that scan, but its complete write precedes it.
        let activation =
            begin_declarative_principal_root_protection_activation_migrating_plaintext(
                parent.path(),
                principal,
                &root,
                &[],
            )
            .unwrap();
        assert!(activation.plaintext_objects.is_empty());
        store_test_principal_root_protection(parent.path(), principal);
        drop(activation);
        child_save_refuses_published_parent_protection(
            parent.path(),
            child.path(),
            principal,
            &root,
            &uri,
            &path,
        );
    }

    #[test]
    fn principal_root_object_encrypts_when_root_is_protected() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:protected-root";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        let object_uri = format!("{}/Documents/secret.md", protection.localhost_root);
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();

        write_principal_root_object(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &object_uri,
            &path,
            b"# Secret\n",
        )
        .unwrap();

        let stored = std::fs::read_to_string(&path).unwrap();
        assert!(!stored.contains("# Secret"));
        let envelope: PrincipalRootObjectEnvelopeV1 = serde_json::from_str(&stored).unwrap();
        assert_eq!(envelope.schema, PRINCIPAL_ROOT_OBJECT_SCHEMA);
        assert_eq!(envelope.principal_id, principal_id);
        assert_eq!(envelope.object_uri, object_uri);
        assert_eq!(
            read_principal_root_object(
                data_dir.path(),
                principal_id,
                &protection.localhost_root,
                &object_uri,
                &path,
            )
            .unwrap(),
            b"# Secret\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn required_protected_read_refuses_plaintext_and_observes_each_current_protection() {
        let root = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let data = root.path();
        let principal = "person:local:required-protected-read";
        store_test_human_principal(data, principal);
        let localhost_root = principal_localhost_root(principal);
        let uri = format!("{localhost_root}/Documents/example.txt");
        let path = rooted_localhost_fs_path(data, &uri).unwrap();
        write_principal_root_object(data, principal, &localhost_root, &uri, &path, b"plain")
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for directory in path.parent().unwrap().ancestors() {
                if !directory.starts_with(data) {
                    break;
                }
                std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))
                    .unwrap();
            }
        }
        let plain = std::fs::read(&path).unwrap();
        assert!(read_protected_principal_root_object(
            data,
            principal,
            &localhost_root,
            &uri,
            &path
        )
        .unwrap()
        .is_none());
        assert_eq!(std::fs::read(&path).unwrap(), plain);
        assert_eq!(
            read_principal_root_object(data, principal, &localhost_root, &uri, &path).unwrap(),
            b"plain",
            "the ordinary unprotected read keeps its existing behavior"
        );

        let protection = store_test_principal_root_protection(data, principal);
        assert!(
            read_protected_principal_root_object(data, principal, &localhost_root, &uri, &path)
                .is_err(),
            "current protection requires an encrypted object"
        );
        write_protected_principal_root_object(
            data,
            principal,
            &localhost_root,
            &uri,
            &path,
            b"protected",
        )
        .unwrap();
        let encrypted = std::fs::read(&path).unwrap();
        let auth_before = refresh_persisted_bytes(data);
        for _ in 0..3 {
            assert_eq!(
                read_protected_principal_root_object(data, principal, &localhost_root, &uri, &path)
                    .unwrap()
                    .unwrap(),
                b"protected"
            );
        }
        assert_eq!(std::fs::read(&path).unwrap(), encrypted);
        assert_eq!(refresh_persisted_bytes(data), auth_before);

        // A new protected key for the same owner is current immediately. The
        // reader cannot use the earlier key to accept old encrypted bytes.
        let replacement = store_test_principal_root_protection(data, principal);
        assert_ne!(replacement.data_key_id, protection.data_key_id);
        assert!(read_protected_principal_root_object(
            data,
            principal,
            &localhost_root,
            &uri,
            &path
        )
        .is_err());
        mutate_auth_state(data, |state| {
            state.principal_root_protections.clear();
            Ok(())
        })
        .unwrap();
        assert!(read_protected_principal_root_object(
            data,
            principal,
            &localhost_root,
            &uri,
            &path
        )
        .unwrap()
        .is_none());
        assert_eq!(std::fs::read(&path).unwrap(), encrypted);
        // A foreign id under this principal's `Users/` root names another
        // root, so that id's kind binding refuses before any open.
        assert!(read_protected_principal_root_object(
            data,
            "person:local:foreign",
            &localhost_root,
            &uri,
            &path,
        )
        .is_err());
        assert!(read_protected_principal_root_object(
            data,
            principal,
            &localhost_root,
            "localhost://Users/foreign/example.txt",
            &path,
        )
        .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn protected_principal_root_create_only_preserves_encrypted_bytes_on_collision() {
        let data_dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            std::fs::set_permissions(data_dir.path(), std::fs::Permissions::from_mode(0o700))
                .unwrap();
        }
        let principal_id = "person:local:protected-create-only";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        let object_uri = format!(
            "{}/.AppData/ElastOS/People/contact-state.json",
            protection.localhost_root
        );
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();

        write_principal_root_object_inner(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &object_uri,
            &path,
            br#"{"profile":"first"}"#,
            PrincipalRootObjectWriteOptions {
                require_protection: true,
                create_only: Some(&|_| Ok(())),
                precondition: None,
                create_owner_only_parent: false,
                kept_elsewhere: false,
            },
        )
        .unwrap();

        let stored_before = std::fs::read(&path).unwrap();
        let envelope: PrincipalRootObjectEnvelopeV1 =
            serde_json::from_slice(&stored_before).unwrap();
        assert_eq!(envelope.schema, PRINCIPAL_ROOT_OBJECT_SCHEMA);
        assert_eq!(envelope.principal_id, principal_id);
        assert_eq!(envelope.object_uri, object_uri);
        assert!(!String::from_utf8_lossy(&stored_before).contains("first"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert_eq!(
            read_principal_root_object(
                data_dir.path(),
                principal_id,
                &protection.localhost_root,
                &object_uri,
                &path,
            )
            .unwrap(),
            br#"{"profile":"first"}"#
        );

        let error = write_principal_root_object_inner(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &object_uri,
            &path,
            br#"{"profile":"second"}"#,
            PrincipalRootObjectWriteOptions {
                require_protection: true,
                create_only: Some(&|_| Ok(())),
                precondition: None,
                create_owner_only_parent: false,
                kept_elsewhere: false,
            },
        )
        .unwrap_err();
        assert_eq!(
            error
                .downcast_ref::<std::io::Error>()
                .map(|value| value.kind()),
            Some(ErrorKind::AlreadyExists)
        );

        let stored_after = std::fs::read(&path).unwrap();
        assert_eq!(stored_after, stored_before);
        assert_eq!(
            read_principal_root_object(
                data_dir.path(),
                principal_id,
                &protection.localhost_root,
                &object_uri,
                &path,
            )
            .unwrap(),
            br#"{"profile":"first"}"#
        );
    }

    #[cfg(unix)]
    #[test]
    fn principal_root_conditional_write_preserves_protection_and_rejects_stale_revision() {
        let data = tempfile::tempdir().unwrap();
        let principal = "person:local:conditional-save";
        let protection = store_test_principal_root_protection(data.path(), principal);
        let root = &protection.localhost_root;
        let uri = format!("{root}/.AppData/LocalHost/GBA/game.sav");
        let path = rooted_localhost_fs_path(data.path(), &uri).unwrap();
        let write = |bytes: &[u8], condition| {
            write_principal_root_object_if_revision(
                data.path(),
                principal,
                root,
                &uri,
                &path,
                bytes,
                condition,
            )
        };
        write(b"first", PrincipalRootObjectPrecondition::Absent).unwrap();
        let revision = principal_root_object_revision(principal, &uri, b"first");
        write(
            b"winner",
            PrincipalRootObjectPrecondition::Revision(&revision),
        )
        .unwrap();
        let encrypted = std::fs::read(&path).unwrap();
        let envelope: PrincipalRootObjectEnvelopeV1 = serde_json::from_slice(&encrypted).unwrap();
        assert_eq!(envelope.object_uri, uri);
        assert_eq!(envelope.principal_id, principal);
        assert!(!String::from_utf8_lossy(&encrypted).contains("winner"));
        for condition in [
            PrincipalRootObjectPrecondition::Absent,
            PrincipalRootObjectPrecondition::Revision(&revision),
        ] {
            assert!(write(b"loser", condition)
                .unwrap_err()
                .is::<PrincipalRootObjectWriteConflict>());
            assert_eq!(std::fs::read(&path).unwrap(), encrypted);
        }
        assert_eq!(
            read_principal_root_object(data.path(), principal, root, &uri, &path).unwrap(),
            b"winner"
        );
        // Content revisions remain stable when read again after a restart, and bind the root/principal.
        let current = principal_root_object_revision(principal, &uri, b"winner");
        let other = principal_root_object_revision("person:local:other", &uri, b"winner");
        assert_ne!(current, other);
        assert!(write(
            b"foreign",
            PrincipalRootObjectPrecondition::Revision(&other)
        )
        .unwrap_err()
        .is::<PrincipalRootObjectWriteConflict>());
        assert!(write_principal_root_object_if_revision(
            data.path(),
            "person:local:other",
            root,
            &uri,
            &path,
            b"foreign",
            PrincipalRootObjectPrecondition::Revision(&current)
        )
        .is_err());
        write(b"next", PrincipalRootObjectPrecondition::Revision(&current)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn principal_root_conditional_write_serializes_same_revision_and_first_create() {
        let data = tempfile::tempdir().unwrap();
        let principal = "person:local:save-race";
        store_test_human_principal(data.path(), principal);
        let root = principal_localhost_root(principal);
        let uri = format!("{root}/.AppData/LocalHost/GBA/game.sav");
        let path = rooted_localhost_fs_path(data.path(), &uri).unwrap();
        for existing in [false, true] {
            let revision = if existing {
                write_principal_root_object(
                    data.path(),
                    principal,
                    &root,
                    &uri,
                    &path,
                    b"round baseline",
                )
                .unwrap();
                Some(principal_root_object_revision(
                    principal,
                    &uri,
                    b"round baseline",
                ))
            } else {
                None
            };
            let barrier = std::sync::Barrier::new(2);
            let results = std::thread::scope(|scope| {
                let writers: Vec<_> = [b"window-one".as_slice(), b"window-two".as_slice()]
                    .into_iter()
                    .map(|bytes| {
                        let barrier = &barrier;
                        let revision = revision.as_deref();
                        let path = &path;
                        let root = &root;
                        let uri = &uri;
                        let data = data.path();
                        scope.spawn(move || {
                            barrier.wait();
                            let condition = revision.map_or(
                                PrincipalRootObjectPrecondition::Absent,
                                PrincipalRootObjectPrecondition::Revision,
                            );
                            (
                                bytes,
                                write_principal_root_object_if_revision(
                                    data, principal, root, uri, path, bytes, condition,
                                ),
                            )
                        })
                    })
                    .collect();
                writers
                    .into_iter()
                    .map(|writer| writer.join().unwrap())
                    .collect::<Vec<_>>()
            });
            assert_eq!(
                results.iter().filter(|(_, result)| result.is_ok()).count(),
                1
            );
            let (winner, _) = results.iter().find(|(_, result)| result.is_ok()).unwrap();
            assert!(results
                .iter()
                .find(|(_, result)| result.is_err())
                .unwrap()
                .1
                .as_ref()
                .unwrap_err()
                .is::<PrincipalRootObjectWriteConflict>());
            assert_eq!(
                read_principal_root_object(data.path(), principal, &root, &uri, &path).unwrap(),
                *winner
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn principal_root_conditional_write_rejects_symlink() {
        let data = tempfile::tempdir().unwrap();
        let principal = "person:local:save-link";
        let root = principal_localhost_root(principal);
        let uri = format!("{root}/game.sav");
        let path = rooted_localhost_fs_path(data.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let victim = data.path().join("victim");
        std::fs::write(&victim, b"preserve").unwrap();
        std::os::unix::fs::symlink(&victim, &path).unwrap();
        assert!(write_principal_root_object_if_revision(
            data.path(),
            principal,
            &root,
            &uri,
            &path,
            b"overwrite",
            PrincipalRootObjectPrecondition::Absent
        )
        .is_err());
        assert_eq!(std::fs::read(victim).unwrap(), b"preserve");
    }

    /// A symlinked folder inside a protected root must not redirect a save.
    /// The create-only, revision and plain writers each refuse it, write
    /// nothing at the link's target and leave an existing object unchanged.
    #[cfg(unix)]
    #[test]
    fn principal_root_writers_refuse_a_symlinked_parent() {
        for writer in ["create-only", "revision", "plain"] {
            let data = tempfile::tempdir().unwrap();
            let principal = "person:local:save-parent-link";
            let protection = store_test_principal_root_protection(data.path(), principal);
            let root = &protection.localhost_root;
            let uri = format!("{root}/saves/game.sav");
            let path = rooted_localhost_fs_path(data.path(), &uri).unwrap();
            let saves = path.parent().unwrap();
            // Control: with a real folder the same writer succeeds.
            write_principal_root_object(data.path(), principal, root, &uri, &path, b"first")
                .unwrap();
            let revision = principal_root_object_revision(principal, &uri, b"first");
            // The folder moves aside and a link takes its place.
            let elsewhere = data.path().join("elsewhere");
            std::fs::rename(saves, &elsewhere).unwrap();
            std::os::unix::fs::symlink(&elsewhere, saves).unwrap();
            let moved = elsewhere.join("game.sav");
            if writer == "create-only" {
                std::fs::remove_file(&moved).unwrap();
            }
            let before = std::fs::read(&moved).ok();

            let result = match writer {
                "create-only" => write_principal_root_object_if_revision(
                    data.path(),
                    principal,
                    root,
                    &uri,
                    &path,
                    b"second",
                    PrincipalRootObjectPrecondition::Absent,
                ),
                "revision" => write_principal_root_object_if_revision(
                    data.path(),
                    principal,
                    root,
                    &uri,
                    &path,
                    b"second",
                    PrincipalRootObjectPrecondition::Revision(&revision),
                ),
                _ => write_principal_root_object(
                    data.path(),
                    principal,
                    root,
                    &uri,
                    &path,
                    b"second",
                ),
            };

            let error = result.expect_err(writer).to_string();
            assert!(
                error.contains("rejects symlink components"),
                "{writer}: {error}"
            );
            assert_eq!(std::fs::read(&moved).ok(), before, "{writer}");
            assert_eq!(
                std::fs::read_dir(&elsewhere).unwrap().count(),
                usize::from(before.is_some()),
                "{writer}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn owner_only_directory_policy_rejects_foreign_owner() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        let directory = tempfile::tempdir().unwrap();
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let metadata = std::fs::symlink_metadata(directory.path()).unwrap();
        let owner_uid = metadata.uid();
        let foreign_uid = owner_uid ^ 1;

        assert!(auth_owner_only_directory_matches_uid(&metadata, owner_uid));
        assert!(!auth_owner_only_directory_matches_uid(
            &metadata,
            foreign_uid
        ));
    }

    #[cfg(unix)]
    #[test]
    fn protected_principal_root_writes_create_owner_only_parents() {
        use std::os::unix::fs::PermissionsExt;

        let data_dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(data_dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let principal_id = "person:local:protected-owner-only";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        let object_uri = format!(
            "{}/.AppData/ElastOS/People/contact-state.json",
            protection.localhost_root
        );
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();

        write_protected_principal_root_object(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &object_uri,
            &path,
            b"protected",
        )
        .unwrap();

        let relative_parent = path
            .parent()
            .unwrap()
            .strip_prefix(data_dir.path())
            .unwrap();
        let mut current = data_dir.path().to_path_buf();
        assert_eq!(
            std::fs::metadata(&current).unwrap().permissions().mode() & 0o777,
            0o700
        );
        for component in relative_parent.components() {
            current.push(component.as_os_str());
            assert_eq!(
                std::fs::metadata(&current).unwrap().permissions().mode() & 0o777,
                0o700,
                "{} is not owner-only",
                current.display()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn protected_principal_root_writes_reject_insecure_or_symlink_parents_without_writing() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        for parent_kind in ["insecure", "symlink"] {
            let data_dir = tempfile::tempdir().unwrap();
            std::fs::set_permissions(data_dir.path(), std::fs::Permissions::from_mode(0o700))
                .unwrap();
            let principal_id = format!("person:local:protected-parent-{parent_kind}");
            let protection = store_test_principal_root_protection(data_dir.path(), &principal_id);
            let object_uri = format!(
                "{}/.AppData/ElastOS/People/contact-state.json",
                protection.localhost_root
            );
            let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
            let users = data_dir.path().join("Users");

            if parent_kind == "insecure" {
                std::fs::create_dir(&users).unwrap();
                std::fs::set_permissions(&users, std::fs::Permissions::from_mode(0o755)).unwrap();
            } else {
                let outside = tempfile::tempdir().unwrap();
                symlink(outside.path(), &users).unwrap();
            }

            let error = write_protected_principal_root_object(
                data_dir.path(),
                &principal_id,
                &protection.localhost_root,
                &object_uri,
                &path,
                b"protected",
            )
            .unwrap_err();
            assert!(error
                .to_string()
                .contains("protected principal-root parent"));
            assert!(!path.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn principal_root_write_rejects_a_path_that_does_not_match_its_uri() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:protected-wrong-path";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        let object_uri = format!("{}/Documents/expected.md", protection.localhost_root);
        let escaped = data_dir
            .path()
            .join("outside")
            .join("..")
            .join("escaped")
            .join("wrong.md");

        let error = write_protected_principal_root_object(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &object_uri,
            &escaped,
            b"protected",
        )
        .unwrap_err();
        assert!(error
            .to_string()
            .contains("does not match its canonical URI path"));
        assert!(!data_dir.path().join("escaped").exists());
    }

    #[cfg(unix)]
    #[test]
    fn principal_root_object_rejects_plaintext_when_root_is_protected() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:protected-plaintext";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        let object_uri = format!("{}/Documents/plaintext.md", protection.localhost_root);
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, b"plaintext").unwrap();

        let err = read_principal_root_object(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &object_uri,
            &path,
        )
        .unwrap_err();

        assert!(err
            .to_string()
            .contains("protected principal-root object is not encrypted"));
    }

    #[cfg(unix)]
    #[test]
    fn principal_root_object_read_rejects_symlink_and_non_regular_paths() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:protected-read-path";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        let object_uri = format!("{}/Documents/read-check.md", protection.localhost_root);
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(data_dir.path().join("missing-object"), &path).unwrap();
            let err = read_principal_root_object(
                data_dir.path(),
                principal_id,
                &protection.localhost_root,
                &object_uri,
                &path,
            )
            .unwrap_err();
            assert!(err.to_string().contains("failed to read"));
            std::fs::remove_file(&path).unwrap();
        }

        std::fs::create_dir_all(&path).unwrap();
        let err = read_principal_root_object(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &object_uri,
            &path,
        )
        .unwrap_err();
        assert!(err.to_string().contains("regular file"));
    }

    #[cfg(unix)]
    #[test]
    fn root_protection_activation_rejects_untouched_declared_plaintext_without_mutation() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:gba-transition";
        store_test_human_principal(data_dir.path(), principal_id);
        let localhost_root = principal_localhost_root(principal_id);
        let object_uri = format!("{localhost_root}/.AppData/LocalHost/GBA/ucity/rom-id.sav");
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"existing uCity save").unwrap();
        let inventory = [PrincipalRootProtectedObjectDeclarationV1::root(format!(
            "{localhost_root}/.AppData/LocalHost/GBA"
        ))];
        let before = std::fs::read(
            auth_state_path(data_dir.path())
                .unwrap_or_else(|_| data_dir.path().join("missing-auth-state")),
        )
        .ok();

        let err = begin_declarative_principal_root_protection_activation(
            data_dir.path(),
            principal_id,
            &localhost_root,
            &inventory,
        )
        .expect_err("untouched declared plaintext must block root protection");
        let outcome = err
            .downcast_ref::<PrincipalRootMigrationRequiredV1>()
            .expect("typed migration-required outcome");

        assert_eq!(outcome.schema, PRINCIPAL_ROOT_MIGRATION_REQUIRED_SCHEMA);
        assert_eq!(outcome.code, "declared_plaintext_objects");
        assert_eq!(outcome.plaintext_object_count, 1);
        assert_eq!(std::fs::read(&path).unwrap(), b"existing uCity save");
        assert_eq!(
            std::fs::read(auth_state_path(data_dir.path()).unwrap()).ok(),
            before
        );
        assert!(
            load_principal_root_protection(data_dir.path(), principal_id, &localhost_root)
                .unwrap()
                .is_none()
        );
    }

    #[cfg(unix)]
    #[test]
    fn recovery_activation_migrates_first_run_plaintext_under_new_protection() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:first-run-shell-state";
        store_test_human_principal(data_dir.path(), principal_id);
        let localhost_root = principal_localhost_root(principal_id);
        // The shell persists Home browser state before a person can reach
        // Recovery — the exact object that used to deadlock first-run
        // activation (activation demanded a clean root, migration demanded
        // existing protection).
        let object_uri = format!("{localhost_root}/.AppData/ElastOS/Home/browser-state.json");
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, br#"{"schema":"home-state","windows":[]}"#).unwrap();
        let inventory = [PrincipalRootProtectedObjectDeclarationV1::exact(
            object_uri.clone(),
        )];

        let activation =
            begin_declarative_principal_root_protection_activation_migrating_plaintext(
                data_dir.path(),
                principal_id,
                &localhost_root,
                &inventory,
            )
            .expect("first-run plaintext must not block migrating activation");
        assert_eq!(activation.plaintext_objects.len(), 1);
        assert_eq!(activation.plaintext_objects[0].object_uri, object_uri);

        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        assert_eq!(protection.localhost_root, localhost_root);

        let receipt = migrate_principal_root_plaintext_objects_under_activation(
            &activation.guard,
            data_dir.path(),
            principal_id,
            &localhost_root,
            activation.plaintext_objects.clone(),
        )
        .expect("plaintext migrates online under the activation guard");
        assert_eq!(receipt.object_count, 1);
        drop(activation);

        let migrated = std::fs::read(&path).unwrap();
        assert!(
            matches!(
                principal_root_object_bytes_shape(&migrated),
                PrincipalRootObjectShape::Canonical(_)
            ),
            "migrated object must be a canonical envelope"
        );

        begin_declarative_principal_root_protection_activation(
            data_dir.path(),
            principal_id,
            &localhost_root,
            &inventory,
        )
        .expect("strict activation passes once the root is clean");
    }

    #[cfg(unix)]
    #[test]
    fn root_protection_activation_rejects_plaintext_despite_existing_protection() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:configured-plaintext";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        let object_uri = format!("{}/Documents/plaintext.md", protection.localhost_root);
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"legacy plaintext").unwrap();
        let before = std::fs::read(auth_state_path(data_dir.path()).unwrap()).unwrap();

        let err = begin_declarative_principal_root_protection_activation(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &[PrincipalRootProtectedObjectDeclarationV1::exact(object_uri)],
        )
        .expect_err("a protection record must not excuse declared plaintext");
        let outcome = err
            .downcast_ref::<PrincipalRootMigrationRequiredV1>()
            .expect("typed migration-required outcome");

        assert_eq!(outcome.code, "declared_plaintext_objects");
        assert_eq!(outcome.plaintext_object_count, 1);
        assert_eq!(std::fs::read(&path).unwrap(), b"legacy plaintext");
        assert_eq!(
            std::fs::read(auth_state_path(data_dir.path()).unwrap()).unwrap(),
            before
        );
    }

    #[cfg(unix)]
    #[test]
    fn root_protection_activation_accepts_exact_retained_key_binding() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:retained-binding";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        let object_uri = format!("{}/Documents/exact.md", protection.localhost_root);
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
        write_principal_root_object(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &object_uri,
            &path,
            b"exact retained key",
        )
        .unwrap();

        let _activation = begin_declarative_principal_root_protection_activation(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &[PrincipalRootProtectedObjectDeclarationV1::exact(object_uri)],
        )
        .expect("the exact retained protection must authenticate its envelope");
    }

    #[cfg(unix)]
    #[test]
    fn root_protection_activation_rejects_substituted_data_key_binding() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:retained-key";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        let other_data_dir = tempfile::tempdir().unwrap();
        let other_protection =
            store_test_principal_root_protection(other_data_dir.path(), "person:local:other-key");
        let other_data_key =
            principal_root_data_key_from_protection(other_data_dir.path(), &other_protection)
                .unwrap();
        let object_uri = format!("{}/Documents/substituted.md", protection.localhost_root);
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let encrypted = encrypt_principal_root_object_bytes(
            principal_id,
            &protection.localhost_root,
            &object_uri,
            &other_protection,
            &other_data_key,
            b"wrong key",
        )
        .unwrap();
        std::fs::write(&path, &encrypted).unwrap();

        let err = begin_declarative_principal_root_protection_activation(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &[PrincipalRootProtectedObjectDeclarationV1::exact(object_uri)],
        )
        .expect_err("a substituted data-key id must fail closed");

        let message = err.to_string();
        assert!(message.contains(&format!(
            "Documents/substituted.md is labelled for key {}, but this Home's key is {}",
            other_protection.data_key_id, protection.data_key_id
        )));
        assert_eq!(std::fs::read(path).unwrap(), encrypted);
    }

    #[cfg(unix)]
    #[test]
    fn tampered_ciphertext_passes_activation_and_start_and_fails_at_open() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:tampered-envelope";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        let object_uri = format!("{}/Documents/tampered.md", protection.localhost_root);
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
        write_principal_root_object(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &object_uri,
            &path,
            b"authenticated body",
        )
        .unwrap();
        let mut envelope: PrincipalRootObjectEnvelopeV1 =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let mut ciphertext = b64_url_decode(&envelope.ciphertext).unwrap();
        ciphertext[0] ^= 0x01;
        envelope.ciphertext = b64_url(&ciphertext);
        let tampered = serde_json::to_vec_pretty(&envelope).unwrap();
        std::fs::write(&path, &tampered).unwrap();

        let declaration = PrincipalRootProtectedObjectDeclarationV1::exact(object_uri.clone());
        drop(
            begin_declarative_principal_root_protection_activation(
                data_dir.path(),
                principal_id,
                &protection.localhost_root,
                std::slice::from_ref(&declaration),
            )
            .expect("a body change keeps the label; activation reads headers only"),
        );
        let notices = verify_declared_principal_roots_ready(
            data_dir.path(),
            &[PrincipalRootUpgradeDeclarationV1 {
                principal_id: principal_id.to_string(),
                localhost_root: protection.localhost_root.clone(),
                inventory: vec![declaration],
            }],
        )
        .expect("start reads headers only");
        assert!(notices.is_empty());
        let err = read_principal_root_object(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &object_uri,
            &path,
        )
        .expect_err("opening authenticates the whole body");
        assert!(err
            .to_string()
            .contains("Documents/tampered.md is damaged: its contents failed the integrity check"));
        assert_eq!(std::fs::read(path).unwrap(), tampered);
    }

    #[cfg(unix)]
    #[test]
    fn root_protection_activation_rejects_malformed_envelope_distinctly() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:malformed-envelope";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        let object_uri = format!("{}/Documents/malformed.json", protection.localhost_root);
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let malformed = format!(
            "{{\"schema\":\"{PRINCIPAL_ROOT_OBJECT_SCHEMA}\",\"data_key_id\":\"{}\",\"nonce\":\"AAAAAAAAAAAAAAAA\",\"ciphertext\":",
            protection.data_key_id
        )
        .into_bytes();
        std::fs::write(&path, &malformed).unwrap();

        let err = begin_declarative_principal_root_protection_activation(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &[PrincipalRootProtectedObjectDeclarationV1::exact(object_uri)],
        )
        .expect_err("a malformed envelope must not be classified as plaintext");

        let message = err.to_string();
        assert!(message.contains(PROTECTED_PRINCIPAL_ROOT_OBJECT_DAMAGED));
        assert!(message.contains("Documents/malformed.json does not carry the label"));
        assert!(err
            .downcast_ref::<PrincipalRootMigrationRequiredV1>()
            .is_none());
        assert_eq!(std::fs::read(path).unwrap(), malformed);
        let notices = verify_declared_principal_roots_ready(
            data_dir.path(),
            &[PrincipalRootUpgradeDeclarationV1 {
                principal_id: principal_id.to_string(),
                localhost_root: protection.localhost_root.clone(),
                inventory: vec![PrincipalRootProtectedObjectDeclarationV1::exact(format!(
                    "{}/Documents/malformed.json",
                    protection.localhost_root
                ))],
            }],
        )
        .expect("start continues past a damaged file and names it");
        assert_eq!(notices.len(), 1);
        assert!(notices[0].starts_with("Documents/malformed.json does not carry the label"));
    }

    #[cfg(unix)]
    #[test]
    fn fresh_root_protection_rejects_preexisting_envelope_shaped_data() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:fresh-envelope";
        store_test_human_principal(data_dir.path(), principal_id);
        let localhost_root = principal_localhost_root(principal_id);
        let other_data_dir = tempfile::tempdir().unwrap();
        let other_protection =
            store_test_principal_root_protection(other_data_dir.path(), "person:local:source-key");
        let other_data_key =
            principal_root_data_key_from_protection(other_data_dir.path(), &other_protection)
                .unwrap();
        let object_uri = format!("{localhost_root}/Documents/envelope.json");
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let encrypted = encrypt_principal_root_object_bytes(
            principal_id,
            &localhost_root,
            &object_uri,
            &other_protection,
            &other_data_key,
            b"unbound encrypted body",
        )
        .unwrap();
        std::fs::write(&path, &encrypted).unwrap();

        let err = begin_declarative_principal_root_protection_activation(
            data_dir.path(),
            principal_id,
            &localhost_root,
            &[PrincipalRootProtectedObjectDeclarationV1::exact(object_uri)],
        )
        .expect_err("fresh activation requires an empty declared inventory");

        assert!(err.to_string().contains(
            "Documents/envelope.json is encrypted, but this Home has no key yet. Import the \
             Recovery Kit it was made with in System → Recovery"
        ));
        assert_eq!(std::fs::read(path).unwrap(), encrypted);
    }

    #[cfg(unix)]
    #[test]
    fn declarative_preflight_migrates_plaintext_beside_a_tampered_body() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:mixed-tamper";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        let data_key =
            principal_root_data_key_from_protection(data_dir.path(), &protection).unwrap();
        let plaintext_uri = format!("{}/Documents/plain.txt", protection.localhost_root);
        let encrypted_uri = format!("{}/Documents/encrypted.txt", protection.localhost_root);
        let plaintext_path = rooted_localhost_fs_path(data_dir.path(), &plaintext_uri).unwrap();
        let encrypted_path = rooted_localhost_fs_path(data_dir.path(), &encrypted_uri).unwrap();
        std::fs::create_dir_all(plaintext_path.parent().unwrap()).unwrap();
        std::fs::write(&plaintext_path, b"legacy plaintext").unwrap();
        let mut envelope: PrincipalRootObjectEnvelopeV1 = serde_json::from_slice(
            &encrypt_principal_root_object_bytes(
                principal_id,
                &protection.localhost_root,
                &encrypted_uri,
                &protection,
                &data_key,
                b"protected bytes",
            )
            .unwrap(),
        )
        .unwrap();
        let replacement = if envelope.ciphertext.starts_with('A') {
            "B"
        } else {
            "A"
        };
        envelope.ciphertext.replace_range(..1, replacement);
        let tampered = serde_json::to_vec_pretty(&envelope).unwrap();
        std::fs::write(&encrypted_path, &tampered).unwrap();

        let declarations = vec![PrincipalRootUpgradeDeclarationV1 {
            principal_id: principal_id.to_string(),
            localhost_root: protection.localhost_root.clone(),
            inventory: vec![
                PrincipalRootProtectedObjectDeclarationV1::exact(plaintext_uri.clone()),
                PrincipalRootProtectedObjectDeclarationV1::exact(encrypted_uri.clone()),
            ],
        }];
        let backup_dir = data_dir
            .path()
            .join("backups/principal-root-upgrade-mixed-tamper");
        let receipt =
            migrate_declared_principal_roots_offline(data_dir.path(), &backup_dir, || {
                Ok(declarations)
            })
            .expect("a body change is found at open, not by the header preflight");
        assert_eq!(receipt.object_count, 1);
        assert!(receipt.notices.is_empty());
        assert_eq!(
            read_principal_root_object(
                data_dir.path(),
                principal_id,
                &protection.localhost_root,
                &plaintext_uri,
                &plaintext_path,
            )
            .unwrap(),
            b"legacy plaintext"
        );
        assert_eq!(std::fs::read(&encrypted_path).unwrap(), tampered);
        assert!(read_principal_root_object(
            data_dir.path(),
            principal_id,
            &protection.localhost_root,
            &encrypted_uri,
            &encrypted_path,
        )
        .unwrap_err()
        .to_string()
        .contains("failed the integrity check"));
    }

    #[cfg(unix)]
    #[test]
    fn offline_migration_uses_explicit_hashes_owner_only_backups_and_round_trip() {
        let data_dir = tempfile::tempdir().unwrap();
        let operator_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:offline-migration";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        let object_uri = format!(
            "{}/.AppData/LocalHost/GBA/ucity/rom-id.sav",
            protection.localhost_root
        );
        let path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let plaintext = b"legacy save bytes";
        std::fs::write(&path, plaintext).unwrap();
        let plan = PrincipalRootMigrationPlanV1 {
            schema: PRINCIPAL_ROOT_MIGRATION_PLAN_SCHEMA.to_string(),
            principal_id: principal_id.to_string(),
            localhost_root: protection.localhost_root.clone(),
            objects: vec![PrincipalRootMigrationSelectionV1 {
                object_uri: object_uri.clone(),
                plaintext_sha256: sha256_label(plaintext),
            }],
        };
        let plan_path = operator_dir.path().join("migration-plan.json");
        let plan_bytes = serde_json::to_vec_pretty(&plan).unwrap();
        let plan_text = String::from_utf8(plan_bytes.clone()).unwrap();
        assert!(!plan_text.contains("recovery_kit"));
        assert!(!plan_text.contains("recovery_phrase"));
        assert!(!plan_text.contains("wrapped_data_key"));
        assert!(!plan_text.contains("encrypted_root_descriptor"));
        let mut plan_with_secret = serde_json::to_value(&plan).unwrap();
        plan_with_secret["recovery_kit"] =
            serde_json::json!({"recovery_phrase": "must never enter a plan"});
        assert!(serde_json::from_value::<PrincipalRootMigrationPlanV1>(plan_with_secret).is_err());
        write_owner_only_new_file(&plan_path, &plan_bytes).unwrap();
        let backup_dir = operator_dir.path().join("backups");

        let receipt =
            migrate_principal_root_objects_offline(data_dir.path(), &plan_path, &backup_dir)
                .unwrap();

        assert_eq!(receipt.schema, PRINCIPAL_ROOT_MIGRATION_RECEIPT_SCHEMA);
        assert_eq!(receipt.object_count, 1);
        assert!(receipt.objects[0].round_trip_verified);
        assert!(!serde_json::to_string(&receipt)
            .unwrap()
            .contains(&object_uri));
        assert_ne!(std::fs::read(&path).unwrap(), plaintext);
        assert_eq!(
            read_principal_root_object(
                data_dir.path(),
                principal_id,
                &protection.localhost_root,
                &object_uri,
                &path,
            )
            .unwrap(),
            plaintext
        );
        let backups = std::fs::read_dir(&backup_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".encrypted.backup")
            })
            .collect::<Vec<_>>();
        assert_eq!(backups.len(), 1);
        assert!(backup_dir
            .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE)
            .is_file());
        let backup_bytes = std::fs::read(backups[0].path()).unwrap();
        assert_ne!(backup_bytes, plaintext);
        verify_migrated_principal_root_object(
            &backup_bytes,
            principal_id,
            &protection.localhost_root,
            &object_uri,
            &protection,
            &principal_root_data_key_from_protection(data_dir.path(), &protection).unwrap(),
            &sha256_label(plaintext),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&backup_dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                backups[0].metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[cfg(unix)]
    struct OfflineMigrationFixture {
        data_dir: tempfile::TempDir,
        operator_dir: tempfile::TempDir,
        principal_id: String,
        localhost_root: String,
        object_uris: Vec<String>,
        object_paths: Vec<PathBuf>,
        plaintexts: Vec<Vec<u8>>,
        plan_path: PathBuf,
        backup_dir: PathBuf,
    }

    #[cfg(unix)]
    impl OfflineMigrationFixture {
        fn new(object_count: usize) -> Self {
            let data_dir = tempfile::tempdir().unwrap();
            let operator_dir = tempfile::tempdir().unwrap();
            let principal_id = "person:local:migration-fixture".to_string();
            let protection = store_test_principal_root_protection(data_dir.path(), &principal_id);
            let mut object_uris = Vec::new();
            let mut object_paths = Vec::new();
            let mut plaintexts = Vec::new();
            let mut objects = Vec::new();
            for index in 0..object_count {
                let object_uri = format!(
                    "{}/.AppData/LocalHost/GBA/ucity/save-{index}.sav",
                    protection.localhost_root
                );
                let object_path = rooted_localhost_fs_path(data_dir.path(), &object_uri).unwrap();
                std::fs::create_dir_all(object_path.parent().unwrap()).unwrap();
                let plaintext = format!("legacy save {index}").into_bytes();
                std::fs::write(&object_path, &plaintext).unwrap();
                objects.push(PrincipalRootMigrationSelectionV1 {
                    object_uri: object_uri.clone(),
                    plaintext_sha256: sha256_label(&plaintext),
                });
                object_uris.push(object_uri);
                object_paths.push(object_path);
                plaintexts.push(plaintext);
            }
            let plan = PrincipalRootMigrationPlanV1 {
                schema: PRINCIPAL_ROOT_MIGRATION_PLAN_SCHEMA.to_string(),
                principal_id: principal_id.clone(),
                localhost_root: protection.localhost_root.clone(),
                objects,
            };
            let plan_path = operator_dir.path().join("migration-plan.json");
            write_owner_only_new_file(&plan_path, &serde_json::to_vec_pretty(&plan).unwrap())
                .unwrap();
            let backup_dir = operator_dir.path().join("backups");
            Self {
                data_dir,
                operator_dir,
                principal_id,
                localhost_root: protection.localhost_root,
                object_uris,
                object_paths,
                plaintexts,
                plan_path,
                backup_dir,
            }
        }

        fn assert_all_plaintext(&self) {
            for (path, plaintext) in self.object_paths.iter().zip(&self.plaintexts) {
                assert_eq!(std::fs::read(path).unwrap(), *plaintext);
            }
        }

        fn assert_all_encrypted(&self) {
            for ((uri, path), plaintext) in self
                .object_uris
                .iter()
                .zip(&self.object_paths)
                .zip(&self.plaintexts)
            {
                let stored = std::fs::read(path).unwrap();
                assert_ne!(stored, *plaintext);
                assert_eq!(
                    read_principal_root_object(
                        self.data_dir.path(),
                        &self.principal_id,
                        &self.localhost_root,
                        uri,
                        path,
                    )
                    .unwrap(),
                    *plaintext
                );
            }
        }

        fn declarations(&self) -> Vec<PrincipalRootUpgradeDeclarationV1> {
            vec![PrincipalRootUpgradeDeclarationV1 {
                principal_id: self.principal_id.clone(),
                localhost_root: self.localhost_root.clone(),
                inventory: self
                    .object_uris
                    .iter()
                    .cloned()
                    .map(PrincipalRootProtectedObjectDeclarationV1::exact)
                    .collect(),
            }]
        }

        fn migrate(&self) {
            migrate_principal_root_objects_offline(
                self.data_dir.path(),
                &self.plan_path,
                &self.backup_dir,
            )
            .unwrap();
        }

        fn cleanup(&self) -> anyhow::Result<usize> {
            let binary = self.data_dir.path().join("elastos");
            let writer =
                crate::install_transaction::InstallationGuard::acquire(self.data_dir.path())?;
            finalize_declared_principal_root_migrations(
                self.data_dir.path(),
                &self.declarations(),
                &binary,
                &writer,
            )
        }

        fn cleanup_record(&self) -> (PathBuf, PrincipalRootMigrationCleanupV1) {
            let entry = std::fs::read_dir(
                principal_root_migration_cleanup_dir(self.data_dir.path()).unwrap(),
            )
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
            (
                entry.path(),
                serde_json::from_slice(&std::fs::read(entry.path()).unwrap()).unwrap(),
            )
        }

        fn legacy_journal(
            &self,
            mut journal: PrincipalRootMigrationJournalV1,
        ) -> PrincipalRootMigrationJournalV1 {
            journal.schema = LEGACY_PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA.to_string();
            for (object, plaintext) in journal.objects.iter_mut().zip(&self.plaintexts) {
                let name = object
                    .backup_path
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .replace(".encrypted.backup", ".plaintext.backup");
                let path = journal.backup_dir.join(name);
                write_owner_only_new_file(&path, plaintext).unwrap();
                std::fs::remove_file(&object.backup_path).unwrap();
                object.backup_path = path;
                object.backup_sha256 = object.plaintext_sha256.clone();
            }
            journal
        }
    }

    #[cfg(unix)]
    fn fill_migration_cleanup_slots(data_dir: &Path, count: usize) -> Vec<PathBuf> {
        let directory = principal_root_migration_cleanup_dir(data_dir).unwrap();
        ensure_regular_auth_parent(data_dir, directory.parent().unwrap()).unwrap();
        ensure_auth_owner_only_directory(&directory).unwrap();
        (0..count)
            .map(|index| {
                let path = directory.join(format!("capacity-{index:03}.json"));
                write_owner_only_new_file(&path, b"retained owner reconciliation fixture").unwrap();
                path
            })
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn migration_capacity_refuses_before_journal_or_object_changes() {
        let fixture = OfflineMigrationFixture::new(1);
        fill_migration_cleanup_slots(fixture.data_dir.path(), MAX_MIGRATION_CLEANUP_RECORDS);
        let auth_path = auth_state_path(fixture.data_dir.path()).unwrap();
        let before = std::fs::read(&auth_path).unwrap();

        let error = migrate_principal_root_objects_offline(
            fixture.data_dir.path(),
            &fixture.plan_path,
            &fixture.backup_dir,
        )
        .unwrap_err();

        assert!(error.to_string().contains("owner reconciliation"));
        fixture.assert_all_plaintext();
        assert_eq!(std::fs::read(auth_path).unwrap(), before);
        assert!(!fixture.backup_dir.exists());
        require_no_principal_root_migration_journal(fixture.data_dir.path()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn online_migration_capacity_refuses_before_new_protection() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:capacity-first-activation";
        store_test_human_principal(data_dir.path(), principal_id);
        let root = principal_localhost_root(principal_id);
        let uri = format!("{root}/.AppData/LocalHost/GBA/ucity/save.sav");
        let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"first-run save").unwrap();
        fill_migration_cleanup_slots(data_dir.path(), MAX_MIGRATION_CLEANUP_RECORDS);
        let before = std::fs::read(auth_state_path(data_dir.path()).unwrap()).ok();

        let error = begin_declarative_principal_root_protection_activation_migrating_plaintext(
            data_dir.path(),
            principal_id,
            &root,
            &[PrincipalRootProtectedObjectDeclarationV1::exact(uri)],
        )
        .err()
        .expect("full capacity must refuse online activation");

        assert!(error.to_string().contains("owner reconciliation"));
        assert_eq!(std::fs::read(path).unwrap(), b"first-run save");
        assert_eq!(
            std::fs::read(auth_state_path(data_dir.path()).unwrap()).ok(),
            before
        );
        assert!(
            load_principal_root_protection(data_dir.path(), principal_id, &root)
                .unwrap()
                .is_none()
        );
        require_no_principal_root_migration_journal(data_dir.path()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn online_migration_recovers_pending_ownership_before_capacity_admission() {
        let fixture = OfflineMigrationFixture::new(1);
        inject_principal_root_migration_test_fault(
            fixture.data_dir.path(),
            PrincipalRootMigrationTestFault::CrashAfterCommit(0),
        );
        migrate_principal_root_objects_offline(
            fixture.data_dir.path(),
            &fixture.plan_path,
            &fixture.backup_dir,
        )
        .unwrap_err();
        let journal_path = principal_root_migration_journal_path(fixture.data_dir.path()).unwrap();
        let mut journal: PrincipalRootMigrationJournalV1 =
            serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
        assert_eq!(
            journal.phase,
            PrincipalRootMigrationJournalPhaseV1::Committing
        );
        // Preserve the real installed ciphertext and rollback at the boundary
        // after durable commit, before its receipt and cleanup ownership.
        journal.phase = PrincipalRootMigrationJournalPhaseV1::Committed;
        write_principal_root_migration_journal(fixture.data_dir.path(), &journal).unwrap();
        for index in 0..MAX_MIGRATION_CLEANUP_RECORDS - 1 {
            let mut retained = journal.clone();
            retained.backup_dir = fixture
                .operator_dir
                .path()
                .join(format!("retained-{index:03}"));
            create_owner_only_dir(&retained.backup_dir).unwrap();
            for object in &mut retained.objects {
                object.backup_path = retained
                    .backup_dir
                    .join(object.backup_path.file_name().unwrap());
            }
            write_principal_root_migration_receipt(
                &retained,
                &principal_root_migration_receipt_from_journal(&retained),
            )
            .unwrap();
            write_principal_root_migration_cleanup(fixture.data_dir.path(), &retained).unwrap();
        }
        let principal_id = "person:local:capacity-after-pending-commit";
        store_test_human_principal(fixture.data_dir.path(), principal_id);
        let root = principal_localhost_root(principal_id);
        let uri = format!("{root}/.AppData/LocalHost/GBA/ucity/save.sav");
        let path = rooted_localhost_fs_path(fixture.data_dir.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"first-run save").unwrap();
        let auth_path = auth_state_path(fixture.data_dir.path()).unwrap();
        let before = std::fs::read(&auth_path).unwrap();

        let error = begin_declarative_principal_root_protection_activation_migrating_plaintext(
            fixture.data_dir.path(),
            principal_id,
            &root,
            &[PrincipalRootProtectedObjectDeclarationV1::exact(uri)],
        )
        .err()
        .expect("pending ownership must fill capacity before online activation");

        assert!(error.to_string().contains("owner reconciliation"));
        assert_eq!(std::fs::read(path).unwrap(), b"first-run save");
        assert!(std::fs::read(auth_path).unwrap() == before);
        assert!(
            load_principal_root_protection(fixture.data_dir.path(), principal_id, &root)
                .unwrap()
                .is_none()
        );
        require_no_principal_root_migration_journal(fixture.data_dir.path()).unwrap();
        assert_eq!(
            std::fs::read_dir(
                principal_root_migration_cleanup_dir(fixture.data_dir.path()).unwrap()
            )
            .unwrap()
            .count(),
            MAX_MIGRATION_CLEANUP_RECORDS
        );
        fixture.assert_all_encrypted();
        let protection = load_principal_root_protection(
            fixture.data_dir.path(),
            &fixture.principal_id,
            &fixture.localhost_root,
        )
        .unwrap()
        .unwrap();
        let data_key =
            principal_root_data_key_from_protection(fixture.data_dir.path(), &protection).unwrap();
        let object = &journal.objects[0];
        let backup = std::fs::read(&object.backup_path).unwrap();
        assert_eq!(sha256_label(&backup), object.backup_sha256);
        assert_eq!(
            decrypt_migration_backup(&backup, &journal, object, &protection, &data_key)
                .unwrap()
                .as_slice(),
            fixture.plaintexts[0]
        );
        assert!(fixture
            .backup_dir
            .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE)
            .is_file());
    }

    #[cfg(unix)]
    #[test]
    fn declared_migration_admits_the_complete_root_batch_before_changes() {
        let fixture = OfflineMigrationFixture::new(1);
        let second_principal = "person:local:capacity-second-root";
        let protection =
            store_test_principal_root_protection(fixture.data_dir.path(), second_principal);
        let second_uri = format!(
            "{}/.AppData/LocalHost/GBA/ucity/second.sav",
            protection.localhost_root
        );
        let second_path = rooted_localhost_fs_path(fixture.data_dir.path(), &second_uri).unwrap();
        std::fs::create_dir_all(second_path.parent().unwrap()).unwrap();
        std::fs::write(&second_path, b"second-root save").unwrap();
        let mut declarations = fixture.declarations();
        declarations.push(PrincipalRootUpgradeDeclarationV1 {
            principal_id: second_principal.to_string(),
            localhost_root: protection.localhost_root,
            inventory: vec![PrincipalRootProtectedObjectDeclarationV1::exact(second_uri)],
        });
        fill_migration_cleanup_slots(fixture.data_dir.path(), MAX_MIGRATION_CLEANUP_RECORDS - 1);
        let auth_path = auth_state_path(fixture.data_dir.path()).unwrap();
        let before = std::fs::read(&auth_path).unwrap();
        let backup = fixture
            .data_dir
            .path()
            .join("backups/principal-root-upgrade-capacity");

        let error =
            migrate_declared_principal_roots_offline(fixture.data_dir.path(), &backup, || {
                Ok(declarations)
            })
            .unwrap_err();

        assert!(error.to_string().contains("owner reconciliation"));
        fixture.assert_all_plaintext();
        assert_eq!(std::fs::read(second_path).unwrap(), b"second-root save");
        assert_eq!(std::fs::read(auth_path).unwrap(), before);
        assert!(!backup.exists());
        require_no_principal_root_migration_journal(fixture.data_dir.path()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn committed_migration_recovers_at_capacity_and_cleanup_drains_every_batch() {
        let fixture = OfflineMigrationFixture::new(1);
        inject_principal_root_migration_test_fault(
            fixture.data_dir.path(),
            PrincipalRootMigrationTestFault::CrashAfterCommit(0),
        );
        migrate_principal_root_objects_offline(
            fixture.data_dir.path(),
            &fixture.plan_path,
            &fixture.backup_dir,
        )
        .unwrap_err();
        let journal_path = principal_root_migration_journal_path(fixture.data_dir.path()).unwrap();
        let mut journal: PrincipalRootMigrationJournalV1 =
            serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
        assert_eq!(
            journal.phase,
            PrincipalRootMigrationJournalPhaseV1::Committing
        );
        // This one-object crash retains all installed ciphertext and rollback.
        // Model the next durable phase before receipt and cleanup ownership.
        journal.phase = PrincipalRootMigrationJournalPhaseV1::Committed;
        write_principal_root_migration_journal(fixture.data_dir.path(), &journal).unwrap();
        // Model an older writer's full, valid retained-record set. The old
        // records have already lost their payload but still own their receipts.
        for index in 0..MAX_MIGRATION_CLEANUP_RECORDS {
            let mut retained = journal.clone();
            retained.backup_dir = fixture
                .operator_dir
                .path()
                .join(format!("retained-{index:03}"));
            create_owner_only_dir(&retained.backup_dir).unwrap();
            for object in &mut retained.objects {
                object.backup_path = retained
                    .backup_dir
                    .join(object.backup_path.file_name().unwrap());
            }
            write_principal_root_migration_receipt(
                &retained,
                &principal_root_migration_receipt_from_journal(&retained),
            )
            .unwrap();
            write_principal_root_migration_cleanup(fixture.data_dir.path(), &retained).unwrap();
        }

        // The production entry first finishes recovery; admission then refuses
        // a fresh migration without restoring ciphertext to plaintext.
        let error = migrate_principal_root_objects_offline(
            fixture.data_dir.path(),
            &fixture.plan_path,
            &fixture.backup_dir,
        )
        .unwrap_err();
        assert!(error.to_string().contains("owner reconciliation"));
        assert!(!journal_path.exists());
        fixture.assert_all_encrypted();
        let records = principal_root_migration_cleanup_dir(fixture.data_dir.path()).unwrap();
        assert_eq!(
            std::fs::read_dir(&records).unwrap().count(),
            MAX_MIGRATION_CLEANUP_RECORDS + 1
        );
        assert_eq!(fixture.cleanup().unwrap(), 1);
        assert_eq!(std::fs::read_dir(&records).unwrap().count(), 0);
        assert!(!journal.objects[0].backup_path.exists());
        assert!(fixture
            .backup_dir
            .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE)
            .is_file());
    }

    #[cfg(unix)]
    #[test]
    fn completed_legacy_receipt_history_does_not_exhaust_cleanup_capacity() {
        let mut fixture = OfflineMigrationFixture::new(1);
        fixture.migrate();
        let receipt = std::fs::read(
            fixture
                .backup_dir
                .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE),
        )
        .unwrap();
        assert_eq!(fixture.cleanup().unwrap(), 1);
        let parent = fixture.data_dir.path().join("backups");
        create_owner_only_dir(&parent).unwrap();
        for index in 0..=MAX_MIGRATION_CLEANUP_RECORDS {
            let directory = parent.join(format!("principal-root-migration-completed-{index:03}"));
            create_owner_only_dir(&directory).unwrap();
            write_owner_only_new_file(
                &directory.join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE),
                &receipt,
            )
            .unwrap();
        }
        assert_eq!(fixture.cleanup().unwrap(), 0);
        std::fs::write(&fixture.object_paths[0], &fixture.plaintexts[0]).unwrap();
        fixture.backup_dir = parent.join("principal-root-migration-after-history");
        fixture.migrate();
        fixture.assert_all_encrypted();
        assert_eq!(fixture.cleanup().unwrap(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn principal_root_lifecycle_cleanup_child() {
        let Some(data_dir) = std::env::var_os("ELASTOS_PRINCIPAL_ROOT_LIFECYCLE_TEST_DIR") else {
            return;
        };
        let data_dir = PathBuf::from(data_dir);
        let principal_id = "person:local:migration-fixture";
        let root = principal_localhost_root(principal_id);
        let declarations = [PrincipalRootUpgradeDeclarationV1 {
            principal_id: principal_id.to_string(),
            localhost_root: root.clone(),
            inventory: vec![PrincipalRootProtectedObjectDeclarationV1::exact(format!(
                "{root}/.AppData/LocalHost/GBA/ucity/save-0.sav"
            ))],
        }];
        let binary = data_dir.join("elastos");
        // Cleanup reads the backups with the Home key, which each process opens itself.
        recovery_archive_custody::unlock_fixture(&data_dir);
        let writer = crate::install_transaction::InstallationGuard::acquire(&data_dir).unwrap();
        let result =
            finalize_declared_principal_root_migrations(&data_dir, &declarations, &binary, &writer);
        if std::env::var_os("ELASTOS_PRINCIPAL_ROOT_LIFECYCLE_TEST_HELD").is_some() {
            let error = result.unwrap_err();
            assert!(error.to_string().contains("another process owns"));
            assert_eq!(
                error.downcast_ref::<std::io::Error>().unwrap().kind(),
                ErrorKind::WouldBlock
            );
        } else {
            assert_eq!(result.unwrap(), 1);
        }
    }

    #[cfg(unix)]
    #[test]
    fn activation_fences_cleanup_in_another_process_and_releases() {
        let fixture = OfflineMigrationFixture::new(1);
        let other = OfflineMigrationFixture::new(1);
        fixture.migrate();
        other.migrate();
        let (_, record) = fixture.cleanup_record();
        let activation = begin_declarative_principal_root_protection_activation(
            fixture.data_dir.path(),
            &fixture.principal_id,
            &fixture.localhost_root,
            &fixture.declarations()[0].inventory,
        )
        .unwrap();
        let child_cleanup = |data_dir: &Path, held: bool| {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "auth::tests::principal_root_lifecycle_cleanup_child",
                ])
                .env("ELASTOS_PRINCIPAL_ROOT_LIFECYCLE_TEST_DIR", data_dir)
                .env_remove("ELASTOS_PRINCIPAL_ROOT_LIFECYCLE_TEST_HELD");
            if held {
                child.env("ELASTOS_PRINCIPAL_ROOT_LIFECYCLE_TEST_HELD", "1");
            }
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "child cleanup failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        child_cleanup(fixture.data_dir.path(), true);
        assert!(record.journal.objects[0].backup_path.exists());
        // Another data root has its own lifecycle, even with the same principal.
        child_cleanup(other.data_dir.path(), false);
        drop(activation);
        child_cleanup(fixture.data_dir.path(), false);
        assert!(!record.journal.objects[0].backup_path.exists());
        assert_eq!(fixture.cleanup().unwrap(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn principal_root_lifecycle_lock_rejects_links_and_unsafe_mode() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        for kind in ["symlink", "hardlink", "mode", "special"] {
            let dir = tempfile::tempdir().unwrap();
            let path = auth_state_path(dir.path())
                .unwrap()
                .with_file_name(PRINCIPAL_ROOT_LIFECYCLE_LOCK_FILE);
            ensure_regular_auth_parent(dir.path(), path.parent().unwrap()).unwrap();
            let target = dir.path().join("unrelated");
            write_owner_only_new_file(&target, b"preserve lock target").unwrap();
            match kind {
                "symlink" => symlink(&target, &path).unwrap(),
                "hardlink" => std::fs::hard_link(&target, &path).unwrap(),
                "mode" | "special" => {
                    let mode = if kind == "special" { 0o1600 } else { 0o644 };
                    write_owner_only_new_file(&path, b"").unwrap();
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
                }
                _ => unreachable!(),
            }
            lock_principal_root_lifecycle(dir.path()).unwrap_err();
            assert_eq!(std::fs::read(target).unwrap(), b"preserve lock target");
        }
    }

    #[cfg(unix)]
    #[test]
    fn encrypted_migration_cleanup_is_retryable_and_retains_receipt() {
        let fixture = OfflineMigrationFixture::new(2);
        fixture.migrate();
        let (record_path, record) = fixture.cleanup_record();
        std::fs::remove_file(&record.journal.objects[0].backup_path).unwrap();
        assert_eq!(fixture.cleanup().unwrap(), 1);
        assert!(!record_path.exists());
        assert!(record
            .journal
            .objects
            .iter()
            .all(|object| !object.backup_path.exists()));
        assert!(fixture
            .backup_dir
            .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE)
            .is_file());
        assert_eq!(fixture.cleanup().unwrap(), 0);
        fixture.assert_all_encrypted();
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_keeps_backup_unless_fully_authenticated() {
        let fixture = OfflineMigrationFixture::new(1);
        fixture.migrate();
        let (record_path, record) = fixture.cleanup_record();
        let backup = record.journal.objects[0].backup_path.clone();
        let active = std::fs::read(&fixture.object_paths[0]).unwrap();

        // A forged header passes header-only readiness; cleanup's own full
        // read of the active object fails and the rollback copy stays.
        let mut forged: PrincipalRootObjectEnvelopeV1 = serde_json::from_slice(&active).unwrap();
        forged.ciphertext = "Q".repeat(forged.ciphertext.len());
        std::fs::write(
            &fixture.object_paths[0],
            serde_json::to_vec_pretty(&forged).unwrap(),
        )
        .unwrap();
        fixture
            .cleanup()
            .expect_err("a forged active object keeps the backup");
        assert!(backup.is_file());
        assert!(record_path.exists());
        std::fs::write(&fixture.object_paths[0], &active).unwrap();

        // A changed byte in the backup keeps it too.
        let backup_bytes = std::fs::read(&backup).unwrap();
        let mut flipped = backup_bytes.clone();
        let index = flipped.len() / 2;
        flipped[index] ^= 0x01;
        std::fs::write(&backup, &flipped).unwrap();
        fixture.cleanup().expect_err("a changed backup is kept");
        assert!(backup.is_file());
        std::fs::write(&backup, &backup_bytes).unwrap();

        assert_eq!(fixture.cleanup().unwrap(), 1);
        assert!(!backup.exists());
        fixture.assert_all_encrypted();
    }

    #[cfg(unix)]
    #[test]
    fn migration_cleanup_rejects_payload_tampering_links_and_directory_replacement() {
        use std::os::unix::fs::symlink;
        for kind in ["hash", "symlink", "hardlink", "directory"] {
            let fixture = OfflineMigrationFixture::new(1);
            fixture.migrate();
            let (record_path, record) = fixture.cleanup_record();
            let backup = &record.journal.objects[0].backup_path;
            match kind {
                "hash" => std::fs::write(backup, b"changed backup").unwrap(),
                "symlink" => {
                    std::fs::remove_file(backup).unwrap();
                    symlink(&fixture.object_paths[0], backup).unwrap();
                }
                "hardlink" => {
                    std::fs::hard_link(backup, fixture.operator_dir.path().join("extra-link"))
                        .unwrap()
                }
                "directory" => {
                    std::fs::rename(
                        &fixture.backup_dir,
                        fixture.operator_dir.path().join("original-backup"),
                    )
                    .unwrap();
                    create_owner_only_dir(&fixture.backup_dir).unwrap();
                    write_owner_only_new_file(&fixture.backup_dir.join("sentinel"), b"replacement")
                        .unwrap();
                }
                _ => unreachable!(),
            }
            fixture
                .cleanup()
                .expect_err("changed cleanup custody must retain all payload");
            assert!(record_path.exists());
            fixture.assert_all_encrypted();
        }
    }

    #[cfg(unix)]
    #[test]
    fn encrypted_backup_recovery_rejects_wrong_object_binding() {
        let fixture = OfflineMigrationFixture::new(2);
        inject_principal_root_migration_test_fault(
            fixture.data_dir.path(),
            PrincipalRootMigrationTestFault::CrashAfterCommit(0),
        );
        migrate_principal_root_objects_offline(
            fixture.data_dir.path(),
            &fixture.plan_path,
            &fixture.backup_dir,
        )
        .unwrap_err();
        let journal_path = principal_root_migration_journal_path(fixture.data_dir.path()).unwrap();
        let mut journal: PrincipalRootMigrationJournalV1 =
            serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
        let second = std::fs::read(&journal.objects[1].backup_path).unwrap();
        std::fs::write(&journal.objects[0].backup_path, &second).unwrap();
        journal.objects[0].backup_sha256 = sha256_label(&second);
        journal.objects[0].encrypted_sha256 = sha256_label(&second);
        write_principal_root_migration_journal(fixture.data_dir.path(), &journal).unwrap();
        recover_principal_root_migration_journal(fixture.data_dir.path()).unwrap_err();
        assert!(journal_path.exists());
        assert_ne!(
            std::fs::read(&fixture.object_paths[0]).unwrap(),
            fixture.plaintexts[0]
        );
        assert_eq!(
            std::fs::read(&fixture.object_paths[1]).unwrap(),
            fixture.plaintexts[1]
        );
    }

    #[cfg(unix)]
    #[test]
    fn legacy_plaintext_journal_recovers_after_partial_commit() {
        let fixture = OfflineMigrationFixture::new(2);
        inject_principal_root_migration_test_fault(
            fixture.data_dir.path(),
            PrincipalRootMigrationTestFault::CrashAfterCommit(0),
        );
        migrate_principal_root_objects_offline(
            fixture.data_dir.path(),
            &fixture.plan_path,
            &fixture.backup_dir,
        )
        .unwrap_err();
        let path = principal_root_migration_journal_path(fixture.data_dir.path()).unwrap();
        let journal = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let legacy = fixture.legacy_journal(journal);
        write_principal_root_migration_journal(fixture.data_dir.path(), &legacy).unwrap();
        assert!(recover_principal_root_migration_journal(fixture.data_dir.path()).unwrap());
        fixture.assert_all_plaintext();
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn committed_recovery_rollback_retires_cleanup_record() {
        let fixture = OfflineMigrationFixture::new(1);
        fixture.migrate();
        let (record_path, record) = fixture.cleanup_record();
        write_principal_root_migration_journal(fixture.data_dir.path(), &record.journal).unwrap();
        std::fs::write(&fixture.object_paths[0], b"damaged active envelope").unwrap();
        recover_principal_root_migration_journal(fixture.data_dir.path()).unwrap();
        fixture.assert_all_plaintext();
        assert!(!record_path.exists());
        assert!(!fixture
            .backup_dir
            .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE)
            .exists());
        assert!(record.journal.objects[0].backup_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn legacy_manual_plaintext_cleanup_requires_original_plan_and_keeps_ambiguous_files() {
        for extra in [false, true] {
            let fixture = OfflineMigrationFixture::new(1);
            fixture.migrate();
            let (record_path, record) = fixture.cleanup_record();
            let legacy = fixture.legacy_journal(record.journal);
            durable_atomic_replace(
                &fixture
                    .backup_dir
                    .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE),
                &serde_json::to_vec_pretty(&principal_root_migration_receipt_from_journal(&legacy))
                    .unwrap(),
                0o600,
            )
            .unwrap();
            std::fs::remove_file(record_path).unwrap();
            if extra {
                write_owner_only_new_file(&fixture.backup_dir.join("unowned-copy"), b"keep")
                    .unwrap();
            }
            let binary = fixture.data_dir.path().join("elastos");
            let writer =
                crate::install_transaction::InstallationGuard::acquire(fixture.data_dir.path())
                    .unwrap();
            let result = reconcile_legacy_principal_root_migration(
                fixture.data_dir.path(),
                &fixture.plan_path,
                &fixture.backup_dir,
                &binary,
                &writer,
            );
            if extra {
                assert!(result.is_err());
                assert!(legacy.objects[0].backup_path.exists());
            } else {
                result.unwrap();
                assert_eq!(
                    finalize_declared_principal_root_migrations(
                        fixture.data_dir.path(),
                        &fixture.declarations(),
                        &binary,
                        &writer
                    )
                    .unwrap(),
                    1
                );
                assert!(!legacy.objects[0].backup_path.exists());
                assert!(fixture
                    .backup_dir
                    .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE)
                    .is_file());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn legacy_runtime_plaintext_backup_is_discovered_and_cleaned_after_readiness() {
        let mut fixture = OfflineMigrationFixture::new(1);
        let parent = fixture.data_dir.path().join("backups");
        create_owner_only_dir(&parent).unwrap();
        fixture.backup_dir = parent.join("principal-root-migration-legacy-regression");
        fixture.migrate();
        let (record_path, record) = fixture.cleanup_record();
        let legacy = fixture.legacy_journal(record.journal);
        durable_atomic_replace(
            &fixture
                .backup_dir
                .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE),
            &serde_json::to_vec_pretty(&principal_root_migration_receipt_from_journal(&legacy))
                .unwrap(),
            0o600,
        )
        .unwrap();
        std::fs::remove_file(record_path).unwrap();
        assert_eq!(fixture.cleanup().unwrap(), 1);
        assert!(!legacy.objects[0].backup_path.exists());
        assert!(fixture
            .backup_dir
            .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE)
            .is_file());
    }

    #[cfg(unix)]
    #[test]
    fn legacy_plaintext_backups_beyond_record_capacity_are_all_cleaned() {
        let mut fixture = OfflineMigrationFixture::new(1);
        let parent = fixture.data_dir.path().join("backups");
        create_owner_only_dir(&parent).unwrap();
        fixture.backup_dir = parent.join("principal-root-migration-000");
        fixture.migrate();
        let (record_path, record) = fixture.cleanup_record();
        let legacy = fixture.legacy_journal(record.journal);
        let receipt =
            serde_json::to_vec_pretty(&principal_root_migration_receipt_from_journal(&legacy))
                .unwrap();
        durable_atomic_replace(
            &fixture
                .backup_dir
                .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE),
            &receipt,
            0o600,
        )
        .unwrap();
        std::fs::remove_file(record_path).unwrap();
        let payload_name = legacy.objects[0].backup_path.file_name().unwrap();
        let count = MAX_MIGRATION_CLEANUP_RECORDS + 2;
        let directories = (0..count)
            .map(|index| parent.join(format!("principal-root-migration-{index:03}")))
            .collect::<Vec<_>>();
        for directory in &directories[1..] {
            create_owner_only_dir(directory).unwrap();
            write_owner_only_new_file(
                &directory.join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE),
                &receipt,
            )
            .unwrap();
            write_owner_only_new_file(&directory.join(payload_name), &fixture.plaintexts[0])
                .unwrap();
        }
        assert_eq!(fixture.cleanup().unwrap(), count);
        for directory in &directories {
            assert!(!directory.join(payload_name).exists());
            assert!(directory
                .join(PRINCIPAL_ROOT_MIGRATION_RECEIPT_FILE)
                .is_file());
        }
        let records = principal_root_migration_cleanup_dir(fixture.data_dir.path()).unwrap();
        assert_eq!(std::fs::read_dir(records).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn migration_cleanup_reports_a_name_swapped_after_its_identity_check() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("backup");
        create_owner_only_dir(&path).unwrap();
        write_owner_only_new_file(&path.join("payload"), b"verified").unwrap();
        let directory = open_migration_backup_directory(&path).unwrap();
        let (held, _) =
            read_migration_cleanup_file(&directory, std::ffi::OsStr::new("payload"), 100)
                .unwrap()
                .unwrap();
        let swap = path.clone();
        MIGRATION_UNLINK_TEST_HOOK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                std::fs::rename(swap.join("payload"), swap.join("moved")).unwrap();
                write_owner_only_new_file(&swap.join("payload"), b"other").unwrap();
            }))
        });
        let error =
            unlink_migration_cleanup_file(&directory, std::ffi::OsStr::new("payload"), &held)
                .expect_err("a swapped name must not be reported as the verified file");
        assert!(error.to_string().contains("different entry"), "{error:#}");
        assert_eq!(std::fs::read(path.join("moved")).unwrap(), b"verified");
    }

    #[cfg(unix)]
    #[test]
    fn migration_cleanup_pins_directory_and_rejects_replaced_file_identity() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("backup");
        create_owner_only_dir(&path).unwrap();
        write_owner_only_new_file(&path.join("payload"), b"original").unwrap();
        let directory = open_migration_backup_directory(&path).unwrap();
        let (file, _) =
            read_migration_cleanup_file(&directory, std::ffi::OsStr::new("payload"), 100)
                .unwrap()
                .unwrap();
        let old = root.path().join("old-backup");
        std::fs::rename(&path, &old).unwrap();
        create_owner_only_dir(&path).unwrap();
        write_owner_only_new_file(&path.join("payload"), b"replacement directory").unwrap();
        unlink_migration_cleanup_file(&directory, std::ffi::OsStr::new("payload"), &file).unwrap();
        assert!(!old.join("payload").exists());
        assert_eq!(
            std::fs::read(path.join("payload")).unwrap(),
            b"replacement directory"
        );
        write_owner_only_new_file(&old.join("payload"), b"held").unwrap();
        let (held, _) =
            read_migration_cleanup_file(&directory, std::ffi::OsStr::new("payload"), 100)
                .unwrap()
                .unwrap();
        std::fs::remove_file(old.join("payload")).unwrap();
        write_owner_only_new_file(&old.join("payload"), b"different inode").unwrap();
        unlink_migration_cleanup_file(&directory, std::ffi::OsStr::new("payload"), &held)
            .expect_err("a replaced name is not the verified file");
        assert_eq!(
            std::fs::read(old.join("payload")).unwrap(),
            b"different inode"
        );
    }

    #[cfg(unix)]
    #[test]
    fn update_owned_offline_upgrade_migrates_before_commit_and_preserves_release_recovery() {
        use crate::install_transaction::{InstallTransaction, ReleaseFile};
        use std::os::unix::fs::PermissionsExt;

        for fault in [None, Some(PrincipalRootMigrationTestFault::Commit(0))] {
            let fixture = OfflineMigrationFixture::new(2);
            let data_dir = std::fs::canonicalize(fixture.data_dir.path()).unwrap();
            let binary = data_dir.join("update-bin/elastos");
            std::fs::create_dir(binary.parent().unwrap()).unwrap();
            let metadata = data_dir.join("installation");
            create_owner_only_dir(&metadata).unwrap();
            let old_files = [
                (ReleaseFile::RuntimeBinary, binary.clone()),
                (ReleaseFile::Components, data_dir.join("components.json")),
                (ReleaseFile::Sources, data_dir.join("sources.json")),
                (ReleaseFile::ReleaseHead, metadata.join("release-head.json")),
                (ReleaseFile::ReleaseManifest, metadata.join("release.json")),
            ];
            for (id, path) in &old_files {
                std::fs::write(path, b"previous release").unwrap();
                std::fs::set_permissions(
                    path,
                    std::fs::Permissions::from_mode(if *id == ReleaseFile::RuntimeBinary {
                        0o755
                    } else {
                        0o600
                    }),
                )
                .unwrap();
            }
            let transaction = InstallTransaction::acquire(&data_dir, &binary).unwrap();
            transaction
                .prepare(
                    &old_files
                        .clone()
                        .map(|(id, _)| (id, b"candidate release".as_slice())),
                )
                .unwrap();
            let activation = transaction.activate_artifacts_for_support().unwrap();
            let backup = data_dir.join("backups/update-owned-upgrade");
            let declarations = vec![PrincipalRootUpgradeDeclarationV1 {
                principal_id: fixture.principal_id.clone(),
                localhost_root: fixture.localhost_root.clone(),
                inventory: vec![PrincipalRootProtectedObjectDeclarationV1::root(format!(
                    "{}/.AppData/LocalHost/GBA",
                    fixture.localhost_root,
                ))],
            }];
            if let Some(fault) = fault {
                inject_principal_root_migration_test_fault(&data_dir, fault);
            }
            let result = migrate_declared_principal_roots_for_update(
                &data_dir,
                &backup,
                || Ok(declarations),
                &activation,
            );
            assert!(InstallTransaction::has_pending_recovery(&binary));
            if fault.is_some() {
                result.unwrap_err();
                fixture.assert_all_plaintext();
                transaction.recover().unwrap();
                for (_, path) in &old_files {
                    assert_eq!(std::fs::read(path).unwrap(), b"previous release");
                }
            } else {
                let receipt = result.unwrap();
                assert_eq!(receipt.status, "migrated");
                assert_eq!(receipt.object_count, 2);
                fixture.assert_all_encrypted();
                finalize_declared_principal_root_migrations(
                    &data_dir,
                    &fixture.declarations(),
                    &binary,
                    transaction.writer_guard(),
                )
                .expect_err("pending release owns migration rollback");
                let (_, record) = fixture.cleanup_record();
                assert!(record
                    .journal
                    .objects
                    .iter()
                    .all(|object| object.backup_path.exists()));
                activation
                    .authorize_principal_root_migration(&data_dir)
                    .unwrap();
                transaction.commit_checked(|| Ok(())).unwrap();
                for (_, path) in &old_files {
                    assert_eq!(std::fs::read(path).unwrap(), b"candidate release");
                }
                assert!(
                    record
                        .journal
                        .objects
                        .iter()
                        .all(|object| object.backup_path.exists()),
                    "release commit alone does not accept Home or remove its migration rollback"
                );
            }
            assert!(!InstallTransaction::has_pending_recovery(&binary));
            assert!(backup.is_dir());
        }
    }

    #[cfg(unix)]
    #[test]
    fn offline_migration_changes_only_exactly_selected_objects() {
        let fixture = OfflineMigrationFixture::new(1);
        let unselected_uri = format!(
            "{}/.AppData/LocalHost/GBA/ucity/unselected.sav",
            fixture.localhost_root
        );
        let unselected_path =
            rooted_localhost_fs_path(fixture.data_dir.path(), &unselected_uri).unwrap();
        std::fs::write(&unselected_path, b"unselected legacy save").unwrap();

        migrate_principal_root_objects_offline(
            fixture.data_dir.path(),
            &fixture.plan_path,
            &fixture.backup_dir,
        )
        .unwrap();

        fixture.assert_all_encrypted();
        assert_eq!(
            std::fs::read(unselected_path).unwrap(),
            b"unselected legacy save"
        );
    }

    #[cfg(unix)]
    #[test]
    fn offline_migration_faults_leave_all_plaintext_or_all_verified_encrypted() {
        for fault in [
            PrincipalRootMigrationTestFault::Backup(0),
            PrincipalRootMigrationTestFault::Backup(1),
            PrincipalRootMigrationTestFault::Stage(0),
            PrincipalRootMigrationTestFault::Stage(1),
            PrincipalRootMigrationTestFault::JournalPrepared,
            PrincipalRootMigrationTestFault::JournalCommitting,
            PrincipalRootMigrationTestFault::Commit(0),
            PrincipalRootMigrationTestFault::Commit(1),
            PrincipalRootMigrationTestFault::JournalCommitted,
        ] {
            let fixture = OfflineMigrationFixture::new(2);
            inject_principal_root_migration_test_fault(fixture.data_dir.path(), fault);
            migrate_principal_root_objects_offline(
                fixture.data_dir.path(),
                &fixture.plan_path,
                &fixture.backup_dir,
            )
            .expect_err("injected migration fault must fail");

            if fault == PrincipalRootMigrationTestFault::JournalCommitted {
                fixture.assert_all_encrypted();
            } else {
                fixture.assert_all_plaintext();
            }
            assert!(
                !principal_root_migration_journal_path(fixture.data_dir.path())
                    .unwrap()
                    .exists()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn offline_migration_recovers_partial_commit_after_restart() {
        let fixture = OfflineMigrationFixture::new(2);
        inject_principal_root_migration_test_fault(
            fixture.data_dir.path(),
            PrincipalRootMigrationTestFault::CrashAfterCommit(0),
        );
        migrate_principal_root_objects_offline(
            fixture.data_dir.path(),
            &fixture.plan_path,
            &fixture.backup_dir,
        )
        .expect_err("simulated crash must interrupt migration");
        assert!(
            principal_root_migration_journal_path(fixture.data_dir.path())
                .unwrap()
                .exists()
        );
        assert_ne!(
            std::fs::read(&fixture.object_paths[0]).unwrap(),
            fixture.plaintexts[0]
        );
        assert_eq!(
            std::fs::read(&fixture.object_paths[1]).unwrap(),
            fixture.plaintexts[1]
        );

        migrate_principal_root_objects_offline(
            fixture.data_dir.path(),
            &fixture.plan_path,
            &fixture.backup_dir,
        )
        .expect_err("recovered backups remain operator-owned and require a fresh target");

        fixture.assert_all_plaintext();
        assert!(
            !principal_root_migration_journal_path(fixture.data_dir.path())
                .unwrap()
                .exists()
        );
    }

    #[cfg(unix)]
    #[test]
    fn offline_upgrade_existing_backup_guard_rejects_verified_plaintext_without_mutation() {
        use std::os::unix::fs::MetadataExt;

        let fixture = OfflineMigrationFixture::new(2);
        let data_dir = fixture.data_dir.path();
        let declarations = vec![PrincipalRootUpgradeDeclarationV1 {
            principal_id: fixture.principal_id.clone(),
            localhost_root: fixture.localhost_root.clone(),
            inventory: vec![PrincipalRootProtectedObjectDeclarationV1::root(format!(
                "{}/.AppData/LocalHost/GBA",
                fixture.localhost_root
            ))],
        }];
        let plans = preflight_declared_principal_root_upgrade(
            data_dir,
            &declarations,
            PrincipalRootScanMode::Plan,
        )
        .unwrap()
        .plans;
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].objects.len(), 2);

        let backups = data_dir.join("backups");
        create_owner_only_dir(&backups).unwrap();
        let sentinel = backups.join("c1-ready-sentinel");
        create_owner_only_dir(&sentinel).unwrap();
        let sentinel_before = std::fs::symlink_metadata(&sentinel).unwrap();
        let object_hashes = fixture
            .object_paths
            .iter()
            .map(|path| sha256_label(&std::fs::read(path).unwrap()))
            .collect::<Vec<_>>();
        let auth_path = auth_state_path(data_dir).unwrap();
        let activation_path = audit_chain_activation_path(data_dir).unwrap();
        let auth_hash = sha256_label(&std::fs::read(&auth_path).unwrap());
        let activation_hash = sha256_label(&std::fs::read(&activation_path).unwrap());

        let error = migrate_declared_principal_roots_offline(data_dir, &sentinel, || {
            Ok(declarations.clone())
        })
        .expect_err("existing sentinel must stop a verified nonempty migration plan");

        assert_eq!(
            error.to_string(),
            "principal-root upgrade backup directory must not already exist"
        );
        fixture.assert_all_plaintext();
        for (path, expected) in fixture.object_paths.iter().zip(object_hashes) {
            assert_eq!(sha256_label(&std::fs::read(path).unwrap()), expected);
        }
        assert_eq!(sha256_label(&std::fs::read(auth_path).unwrap()), auth_hash);
        assert_eq!(
            sha256_label(&std::fs::read(activation_path).unwrap()),
            activation_hash
        );
        let sentinel_after = std::fs::symlink_metadata(&sentinel).unwrap();
        assert_eq!(sentinel_before.dev(), sentinel_after.dev());
        assert_eq!(sentinel_before.ino(), sentinel_after.ino());
        assert_eq!(sentinel_after.mode() & 0o777, 0o700);
        assert_eq!(std::fs::read_dir(&sentinel).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(&backups).unwrap().count(), 1);
        assert!(!principal_root_migration_journal_path(data_dir)
            .unwrap()
            .exists());
        assert!(
            !std::fs::read_dir(auth_state_path(data_dir).unwrap().parent().unwrap())
                .unwrap()
                .any(|entry| entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".principal-root-migration-"))
        );

        // The same verified plan succeeds when the sole refusal condition is removed.
        std::fs::remove_dir(&sentinel).unwrap();
        let receipt =
            migrate_declared_principal_roots_offline(data_dir, &sentinel, || Ok(declarations))
                .unwrap();
        assert_eq!(receipt.status, "migrated");
        assert_eq!(receipt.root_count, 1);
        assert_eq!(receipt.object_count, 2);
        fixture.assert_all_encrypted();
    }

    #[cfg(unix)]
    #[test]
    fn offline_upgrade_preflights_every_configured_root_before_mutation() {
        let data_dir = tempfile::tempdir().unwrap();
        let first =
            store_test_principal_root_protection(data_dir.path(), "person:local:first-root");
        let second =
            store_test_principal_root_protection(data_dir.path(), "person:local:second-root");
        let first_uri = format!("{}/Documents/first.txt", first.localhost_root);
        let first_path = rooted_localhost_fs_path(data_dir.path(), &first_uri).unwrap();
        std::fs::create_dir_all(first_path.parent().unwrap()).unwrap();
        std::fs::write(&first_path, b"first plaintext").unwrap();
        let backup_dir = data_dir
            .path()
            .join("backups/principal-root-upgrade-missing-root");
        let declarations = vec![PrincipalRootUpgradeDeclarationV1 {
            principal_id: first.principal_id.clone(),
            localhost_root: first.localhost_root.clone(),
            inventory: vec![PrincipalRootProtectedObjectDeclarationV1::exact(first_uri)],
        }];

        let error = migrate_declared_principal_roots_offline(data_dir.path(), &backup_dir, || {
            Ok(declarations)
        })
        .expect_err("omitting a configured protected root must fail before migration");

        assert!(error
            .to_string()
            .contains("must exactly match configured protections"));
        assert_eq!(std::fs::read(first_path).unwrap(), b"first plaintext");
        assert!(!backup_dir.exists());
        assert_eq!(
            load_principal_root_protection(
                data_dir.path(),
                &second.principal_id,
                &second.localhost_root,
            )
            .unwrap(),
            Some(second)
        );
    }

    #[cfg(unix)]
    #[test]
    fn offline_upgrade_names_a_damaged_later_root_and_refuses_over_limit_before_mutation() {
        let data_dir = tempfile::tempdir().unwrap();
        let first =
            store_test_principal_root_protection(data_dir.path(), "person:local:first-plaintext");
        let second =
            store_test_principal_root_protection(data_dir.path(), "person:local:second-tampered");
        let first_uri = format!("{}/Documents/first.txt", first.localhost_root);
        let second_uri = format!("{}/Documents/second.txt", second.localhost_root);
        let first_path = rooted_localhost_fs_path(data_dir.path(), &first_uri).unwrap();
        let second_path = rooted_localhost_fs_path(data_dir.path(), &second_uri).unwrap();
        std::fs::create_dir_all(first_path.parent().unwrap()).unwrap();
        std::fs::create_dir_all(second_path.parent().unwrap()).unwrap();
        std::fs::write(&first_path, b"first plaintext").unwrap();
        let second_data_key =
            principal_root_data_key_from_protection(data_dir.path(), &second).unwrap();
        let mut damaged = encrypt_principal_root_object_bytes(
            &second.principal_id,
            &second.localhost_root,
            &second_uri,
            &second,
            &second_data_key,
            b"second protected",
        )
        .unwrap();
        damaged[9] = 0xff;
        std::fs::write(&second_path, &damaged).unwrap();
        let declarations = vec![
            PrincipalRootUpgradeDeclarationV1 {
                principal_id: first.principal_id.clone(),
                localhost_root: first.localhost_root.clone(),
                inventory: vec![PrincipalRootProtectedObjectDeclarationV1::exact(
                    first_uri.clone(),
                )],
            },
            PrincipalRootUpgradeDeclarationV1 {
                principal_id: second.principal_id.clone(),
                localhost_root: second.localhost_root.clone(),
                inventory: vec![PrincipalRootProtectedObjectDeclarationV1::root(format!(
                    "{}/Documents",
                    second.localhost_root
                ))],
            },
        ];

        // An over-limit file in the later root refuses the whole upgrade
        // before the first root changes.
        let oversized_path = second_path.with_file_name("oversized.bin");
        std::fs::File::create(&oversized_path)
            .unwrap()
            .set_len(MAX_MIGRATION_OBJECT_BYTES + 1)
            .unwrap();
        let refused_backup_dir = data_dir
            .path()
            .join("backups/principal-root-upgrade-refused-root");
        let refusal = {
            let declarations = declarations.clone();
            migrate_declared_principal_roots_offline(data_dir.path(), &refused_backup_dir, || {
                Ok(declarations)
            })
            .expect_err("an over-limit later root must fail the complete preflight")
        };
        assert!(refusal
            .to_string()
            .starts_with("Documents/oversized.bin is not encrypted and is 17 MiB."));
        assert_eq!(std::fs::read(&first_path).unwrap(), b"first plaintext");
        assert!(!refused_backup_dir.exists());
        std::fs::remove_file(&oversized_path).unwrap();

        // A damaged header is never selected and never a refusal: the first
        // root migrates and the damaged file is named and left as it is.
        let backup_dir = data_dir
            .path()
            .join("backups/principal-root-upgrade-damaged-root");
        let receipt =
            migrate_declared_principal_roots_offline(data_dir.path(), &backup_dir, || {
                Ok(declarations)
            })
            .unwrap();
        assert_eq!(receipt.object_count, 1);
        assert_eq!(receipt.notices.len(), 1);
        assert!(receipt.notices[0].starts_with("Documents/second.txt does not carry the label"));
        assert_eq!(
            read_principal_root_object(
                data_dir.path(),
                &first.principal_id,
                &first.localhost_root,
                &first_uri,
                &first_path,
            )
            .unwrap(),
            b"first plaintext"
        );
        assert_eq!(std::fs::read(second_path).unwrap(), damaged);
    }

    #[cfg(unix)]
    #[test]
    fn offline_upgrade_recovers_incomplete_journal_and_requires_an_explicit_rerun() {
        let fixture = OfflineMigrationFixture::new(2);
        inject_principal_root_migration_test_fault(
            fixture.data_dir.path(),
            PrincipalRootMigrationTestFault::CrashAfterCommit(0),
        );
        migrate_principal_root_objects_offline(
            fixture.data_dir.path(),
            &fixture.plan_path,
            &fixture.backup_dir,
        )
        .expect_err("simulated crash must leave a journal");
        assert!(
            principal_root_migration_journal_path(fixture.data_dir.path())
                .unwrap()
                .exists()
        );
        let backup_dir = fixture
            .data_dir
            .path()
            .join("backups/principal-root-upgrade-rerun");
        let declaration = PrincipalRootUpgradeDeclarationV1 {
            principal_id: fixture.principal_id.clone(),
            localhost_root: fixture.localhost_root.clone(),
            inventory: vec![PrincipalRootProtectedObjectDeclarationV1::root(format!(
                "{}/.AppData/LocalHost/GBA",
                fixture.localhost_root
            ))],
        };
        let readiness_error = verify_declared_principal_roots_ready(
            fixture.data_dir.path(),
            std::slice::from_ref(&declaration),
        )
        .expect_err("startup readiness must reject an incomplete journal");
        assert!(readiness_error
            .to_string()
            .contains("migration is incomplete"));

        let error =
            migrate_declared_principal_roots_offline(fixture.data_dir.path(), &backup_dir, || {
                Ok(vec![declaration])
            })
            .expect_err("recovery must stop this upgrade attempt");

        assert!(error
            .to_string()
            .contains("recovered an incomplete principal-root migration"));
        fixture.assert_all_plaintext();
        assert!(
            !principal_root_migration_journal_path(fixture.data_dir.path())
                .unwrap()
                .exists()
        );
        assert!(!backup_dir.exists());
    }

    #[cfg(unix)]
    #[test]
    fn declarative_inventory_and_migration_reject_symlinks() {
        use std::os::unix::fs::symlink;

        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:inventory-symlink";
        store_test_human_principal(data_dir.path(), principal_id);
        let localhost_root = principal_localhost_root(principal_id);
        let root_uri = format!("{localhost_root}/.AppData/LocalHost/GBA");
        let root_path = rooted_localhost_fs_path(data_dir.path(), &root_uri).unwrap();
        std::fs::create_dir_all(&root_path).unwrap();
        let outside = data_dir.path().join("outside.sav");
        std::fs::write(&outside, b"outside").unwrap();
        symlink(&outside, root_path.join("linked.sav")).unwrap();
        let error = begin_declarative_principal_root_protection_activation(
            data_dir.path(),
            principal_id,
            &localhost_root,
            &[PrincipalRootProtectedObjectDeclarationV1::root(root_uri)],
        )
        .unwrap_err();
        assert!(error.to_string().contains(
            ".AppData/LocalHost/GBA/linked.sav is a link. Protected Home folders hold only \
             regular files and folders. Move it out of "
        ));

        let fixture = OfflineMigrationFixture::new(1);
        std::fs::remove_file(&fixture.object_paths[0]).unwrap();
        let outside = fixture.operator_dir.path().join("outside.sav");
        std::fs::write(&outside, &fixture.plaintexts[0]).unwrap();
        symlink(outside, &fixture.object_paths[0]).unwrap();
        let error = migrate_principal_root_objects_offline(
            fixture.data_dir.path(),
            &fixture.plan_path,
            &fixture.backup_dir,
        )
        .unwrap_err();
        assert!(error.to_string().contains("symlink"));
    }

    #[cfg(unix)]
    #[test]
    fn declarative_inventory_and_migration_plans_are_bounded() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:inventory-bound";
        store_test_human_principal(data_dir.path(), principal_id);
        let localhost_root = principal_localhost_root(principal_id);
        let inventory = (0..=MAX_PRINCIPAL_ROOT_INVENTORY_DECLARATIONS)
            .map(|index| {
                PrincipalRootProtectedObjectDeclarationV1::exact(format!(
                    "{localhost_root}/Documents/{index}.txt"
                ))
            })
            .collect::<Vec<_>>();
        let error = begin_declarative_principal_root_protection_activation(
            data_dir.path(),
            principal_id,
            &localhost_root,
            &inventory,
        )
        .unwrap_err();
        assert!(error.to_string().contains("declaration bound"));

        let deep_root_uri = format!("{localhost_root}/.AppData/Deep");
        let mut deep_path = rooted_localhost_fs_path(data_dir.path(), &deep_root_uri).unwrap();
        for index in 0..=MAX_PRINCIPAL_ROOT_INVENTORY_DEPTH {
            deep_path.push(index.to_string());
        }
        std::fs::create_dir_all(&deep_path).unwrap();
        std::fs::write(deep_path.join("object.bin"), b"deep").unwrap();
        let error = begin_declarative_principal_root_protection_activation(
            data_dir.path(),
            principal_id,
            &localhost_root,
            &[PrincipalRootProtectedObjectDeclarationV1::root(
                deep_root_uri,
            )],
        )
        .unwrap_err();
        assert!(error.to_string().contains("is more than 16 folders deep."));

        // More than 64 unencrypted files are refused by name before
        // protection exists.
        let many_root_uri = format!("{localhost_root}/Documents/Many");
        let many_path = rooted_localhost_fs_path(data_dir.path(), &many_root_uri).unwrap();
        std::fs::create_dir_all(&many_path).unwrap();
        for index in 0..=MAX_MIGRATION_OBJECTS {
            std::fs::write(many_path.join(format!("{index:02}.txt")), b"legacy").unwrap();
        }
        let error = begin_declarative_principal_root_protection_activation_migrating_plaintext(
            data_dir.path(),
            principal_id,
            &localhost_root,
            &[PrincipalRootProtectedObjectDeclarationV1::root(
                many_root_uri,
            )],
        )
        .err()
        .expect("65 unencrypted files exceed one run");
        assert!(error.to_string().starts_with(
            "65 files in protected Home folders are not encrypted (first: Documents/Many/00.txt)"
        ));

        let plan = PrincipalRootMigrationPlanV1 {
            schema: PRINCIPAL_ROOT_MIGRATION_PLAN_SCHEMA.to_string(),
            principal_id: principal_id.to_string(),
            localhost_root: localhost_root.clone(),
            objects: (0..=MAX_MIGRATION_OBJECTS)
                .map(|index| PrincipalRootMigrationSelectionV1 {
                    object_uri: format!("{localhost_root}/Documents/{index}.txt"),
                    plaintext_sha256: sha256_label(format!("{index}").as_bytes()),
                })
                .collect(),
        };
        let error = validate_principal_root_migration_plan(data_dir.path(), &plan).unwrap_err();
        assert!(error.to_string().contains("1-64 objects"));
    }

    #[cfg(unix)]
    #[test]
    fn walletconnect_removed_principal_clears_only_its_session_file() {
        let data = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let principal =
            upsert_principal_for_binding(data.path(), passkey_binding(1, 100, 100), 100).unwrap();
        let directory = data
            .path()
            .join("ElastOS/SystemServices/WalletConnect/sessions");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!(
            "{}.json",
            hex::encode(sha2::Sha256::digest(principal.principal_id.as_bytes()))
        ));
        std::fs::write(&path, b"{}").unwrap();
        let other = directory.join(format!("{}.json", "aa".repeat(32)));
        std::fs::write(&other, b"preserve").unwrap();
        mutate_auth_state(data.path(), |state| {
            state
                .principals
                .retain(|p| p.principal_id != principal.principal_id);
            Ok(())
        })
        .unwrap();
        assert!(!path.exists());
        assert_eq!(std::fs::read(other).unwrap(), b"preserve");
    }

    #[cfg(unix)]
    #[test]
    fn walletconnect_principal_cleanup_failure_preserves_the_committed_auth_result() {
        let data = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let principal =
            upsert_principal_for_binding(data.path(), passkey_binding(1, 100, 100), 100).unwrap();
        let directory = data
            .path()
            .join("ElastOS/SystemServices/WalletConnect/sessions");
        std::fs::create_dir_all(directory.parent().unwrap()).unwrap();
        let other = tempfile::tempdir().unwrap();
        let name = format!(
            "{}.json",
            hex::encode(sha2::Sha256::digest(principal.principal_id.as_bytes()))
        );
        std::fs::write(other.path().join(&name), b"preserve").unwrap();
        std::os::unix::fs::symlink(other.path(), &directory).unwrap();
        mutate_auth_state(data.path(), |state| {
            state
                .principals
                .retain(|p| p.principal_id != principal.principal_id);
            Ok(())
        })
        .unwrap();
        assert!(!load_auth_state(data.path())
            .unwrap()
            .principals
            .iter()
            .any(|p| p.principal_id == principal.principal_id));
        assert_eq!(std::fs::read(other.path().join(name)).unwrap(), b"preserve");
    }

    #[cfg(unix)]
    #[test]
    fn passkey_revoke_marks_binding_and_sessions_revoked() {
        let data_dir = tempfile::tempdir().unwrap();
        let now = 100;
        let principal =
            upsert_principal_for_binding(data_dir.path(), passkey_binding(1, now, now), now)
                .unwrap();
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            principal_did: None,
            grant_id: "grant-1".to_string(),
            session_id: "session-1".to_string(),
            principal_id: principal.principal_id.clone(),
            proof_binding_id: principal.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + 100,
            apps: vec!["home".to_string()],
        };
        store_session_grant(data_dir.path(), grant).unwrap();

        revoke_passkey_binding(data_dir.path(), &principal.proof_binding_id, now + 1).unwrap();

        assert!(!is_auth_session_active(data_dir.path(), "session-1", now + 2).unwrap());
        let passkey = list_passkey_principals(data_dir.path()).unwrap()[0]
            .proof_binding
            .passkey
            .clone()
            .unwrap();
        assert_eq!(passkey.revoked_at, Some(now + 1));
        let record =
            load_principal_for_proof_binding(data_dir.path(), &principal.proof_binding_id).unwrap();
        let err = ensure_proof_binding_not_revoked(&record)
            .unwrap_err()
            .to_string();
        assert!(err.contains("revoked"));
    }
    /// A passkey-less human record keeps the human Users/ root; the kind is
    /// stored, not inferred from the missing passkey.
    #[cfg(unix)]
    #[test]
    fn human_principal_without_passkey_keeps_the_users_root() {
        let data_dir = tempfile::tempdir().unwrap();
        let now = now_ts();
        let binding =
            ProofBinding::evm_account(20, "0x1111111111111111111111111111111111111111", now);
        let record = upsert_principal_for_binding(data_dir.path(), binding, now).unwrap();
        assert!(record.proof_binding.passkey.is_none());
        assert_eq!(record.kind, PrincipalKind::Human);
        let sha = hex::encode(&Sha256::digest(record.principal_id.as_bytes())[..12]);
        assert_eq!(record.localhost_root, format!("localhost://Users/{sha}"));
        assert!(!record.localhost_root.starts_with("localhost://UsersAI/"));

        let stored = load_auth_state(data_dir.path()).unwrap().principals;
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].kind, PrincipalKind::Human);
        assert_eq!(stored[0].localhost_root, record.localhost_root);
        // The stored human record owns its Users/ root on the object route.
        let uri = format!("{}/notes.md", record.localhost_root);
        let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"human note").unwrap();
        assert_eq!(
            read_principal_root_object(
                data_dir.path(),
                &record.principal_id,
                &record.localhost_root,
                &uri,
                &path
            )
            .unwrap(),
            b"human note"
        );
    }

    /// An Agent record roots under UsersAI/ with the same suffix rule.
    #[cfg(unix)]
    #[test]
    fn agent_principal_owns_the_usersai_root() {
        let data_dir = tempfile::tempdir().unwrap();
        let now = now_ts();
        let binding =
            ProofBinding::evm_account(20, "0x2222222222222222222222222222222222222222", now);
        let record = upsert_principal_for_binding(data_dir.path(), binding, now).unwrap();
        let users = record.localhost_root.clone();
        plant_principal_kind(
            data_dir.path(),
            &record.principal_id,
            PrincipalKind::Agent,
            None,
        );
        let loaded = load_auth_state(data_dir.path()).unwrap();
        let stored = loaded
            .principals
            .iter()
            .find(|principal| principal.principal_id == record.principal_id)
            .unwrap();
        assert_eq!(stored.kind, PrincipalKind::Agent);
        assert_eq!(
            stored.localhost_root, users,
            "a quarantined record stays as stored"
        );
        assert_eq!(
            quarantine_reason(&loaded, &record.principal_id),
            Some("agent kind binding mismatch")
        );
        let error = principal_stored_localhost_root(Some(data_dir.path()), &record.principal_id)
            .unwrap_err();
        assert!(error.contains("quarantined agent record"), "{error}");
    }
    #[cfg(unix)]
    /// Each kind's own root only; the other kind's root is refused.
    #[test]
    fn principal_root_binding_accepts_only_the_record_kind_root() {
        let human_id = "person:local:human-binding-check";
        let agent_id = "person:local:agent-binding-check";
        let human_root = "localhost://Users/d81978bb3081a4adbfa39b2a";
        let agent_root = "localhost://UsersAI/698ff91e2d284d5bccd4fd1e";

        // Each record's own root and a path under it are accepted.
        validate_principal_root_object_binding_for_kind(
            human_id,
            human_root,
            human_root,
            PrincipalKind::Human,
        )
        .unwrap();
        validate_principal_root_object_binding_for_kind(
            agent_id,
            agent_root,
            &format!("{agent_root}/notes.md"),
            PrincipalKind::Agent,
        )
        .unwrap();

        // An Agent record refuses the Users/ root of its own id, at the root
        // and under it: the sibling name is not an owned root.
        let human_shaped_agent_root = "localhost://Users/698ff91e2d284d5bccd4fd1e";
        for uri in [
            human_shaped_agent_root.to_string(),
            format!("{human_shaped_agent_root}/notes.md"),
        ] {
            let err = validate_principal_root_object_binding_for_kind(
                agent_id,
                human_shaped_agent_root,
                &uri,
                PrincipalKind::Agent,
            )
            .unwrap_err()
            .to_string();
            assert!(err.contains("own root for its kind"), "{err}");
        }

        // A Human record refuses the UsersAI/ root of its own id.
        let agent_shaped_human_root = "localhost://UsersAI/d81978bb3081a4adbfa39b2a";
        for uri in [
            agent_shaped_human_root.to_string(),
            format!("{agent_shaped_human_root}/notes.md"),
        ] {
            let err = validate_principal_root_object_binding_for_kind(
                human_id,
                agent_shaped_human_root,
                &uri,
                PrincipalKind::Human,
            )
            .unwrap_err()
            .to_string();
            assert!(err.contains("own root for its kind"), "{err}");
        }

        // A declared Human is accepted. An unstored id has no resolvable kind.
        validate_principal_root_object_binding_for_kind(
            human_id,
            human_root,
            human_root,
            PrincipalKind::Human,
        )
        .unwrap();
        let unstored = tempfile::tempdir().unwrap();
        let error = validate_principal_root_object_binding_in_state(
            unstored.path(),
            human_id,
            human_root,
            human_root,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("no stored record"), "{error}");
        assert!(validate_principal_root_object_binding_for_kind(
            agent_id,
            agent_shaped_human_root,
            agent_shaped_human_root,
            PrincipalKind::Human,
        )
        .is_err());
        // A sibling name that only shares the prefix is outside the root.
        assert!(validate_principal_root_object_binding_for_kind(
            agent_id,
            agent_root,
            &format!("{agent_root}x/notes.md"),
            PrincipalKind::Agent,
        )
        .is_err());
    }

    /// A stored record without `kind` loads as Human and keeps Users/.
    #[cfg(unix)]
    #[test]
    fn old_principal_record_without_kind_loads_as_human() {
        let data_dir = tempfile::tempdir().unwrap();
        let now = now_ts();
        let binding =
            ProofBinding::evm_account(20, "0x3333333333333333333333333333333333333333", now);
        let record = upsert_principal_for_binding(data_dir.path(), binding, now).unwrap();
        let uri = format!("{}/notes.md", record.localhost_root);
        let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"legacy note").unwrap();

        // Rewrite the state file as an older Home wrote it: the current record
        // serialised with its `kind` key removed. The real reader then has to
        // load that file without the field.
        let state = load_auth_state(data_dir.path()).unwrap();
        let mut value = serde_json::to_value(&state).unwrap();
        let written = value["principals"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|principal| principal["principal_id"] == record.principal_id.as_str())
            .unwrap();
        assert!(
            written.as_object_mut().unwrap().remove("kind").is_some(),
            "current record did not serialise kind: {written}"
        );
        assert!(
            serde_json::from_value::<PrincipalRecord>(written.clone())
                .unwrap()
                .kind
                == PrincipalKind::Human,
            "legacy json did not default to Human: {written}"
        );
        std::fs::write(
            auth_state_path(data_dir.path()).unwrap(),
            serde_json::to_vec(&value).unwrap(),
        )
        .unwrap();

        let legacy =
            load_principal_for_proof_binding(data_dir.path(), &record.proof_binding_id).unwrap();
        assert_eq!(legacy.kind, PrincipalKind::Human);
        assert_eq!(legacy.localhost_root, record.localhost_root);
        assert!(legacy.localhost_root.starts_with("localhost://Users/"));
        assert_eq!(
            read_principal_root_object(
                data_dir.path(),
                &legacy.principal_id,
                &legacy.localhost_root,
                &uri,
                &path
            )
            .unwrap(),
            b"legacy note"
        );
    }

    /// Makes an existing record kind Agent and sets its root. The id, binding,
    /// owner, and package stay as they were, so the record is quarantined
    /// unless that id was already a valid agent. Stored-root fixtures call
    /// `valid_agent::plant`.
    #[cfg(unix)]
    pub(crate) fn mint_agent_record(
        data_dir: &Path,
        principal_id: &str,
        root: Option<&str>,
    ) -> PrincipalRecord {
        // A kind-only Agent record is malformed. Plant it in the file. The
        // production save refuses to create one.
        let path = auth_state_path(data_dir).unwrap();
        let mut value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let record = value["principals"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|item| item["principal_id"] == principal_id)
            .expect("test principal is stored");
        let root = root
            .map(str::to_string)
            .unwrap_or_else(|| principal_kind_localhost_root(principal_id, PrincipalKind::Agent));
        record["kind"] = serde_json::json!("agent");
        record["localhost_root"] = serde_json::json!(root);
        let agent: PrincipalRecord = serde_json::from_value(record.clone()).unwrap();
        write_auth_state_value(data_dir, &value);
        assert_eq!(
            stored_principal_kind(data_dir, principal_id).unwrap(),
            PrincipalKind::Agent
        );
        agent
    }

    /// A stored Agent record cannot read the `Users/` root of its own id: the
    /// same id, the same existing file and its protection under `Users/`. The
    /// protection covers the `UsersAI/` root, so nothing but the kind check
    /// stands before the open. The same file and protection serve the Human
    /// record's own root.
    #[cfg(unix)]
    #[test]
    fn protected_read_refuses_an_agent_records_users_root() {
        let data_dir = tempfile::tempdir().unwrap();
        let human = upsert_principal_for_binding(
            data_dir.path(),
            ProofBinding::evm_account(20, &format!("0x{}", '1'.to_string().repeat(40)), now_ts()),
            now_ts(),
        )
        .unwrap();
        assert_eq!(human.kind, PrincipalKind::Human);
        let root = human.localhost_root.clone();
        let agent_root = principal_kind_localhost_root(&human.principal_id, PrincipalKind::Agent);
        let uri = format!("{root}/notes.md");
        let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"human note").unwrap();
        let protection =
            store_test_principal_root_protection_for(data_dir.path(), &human.principal_id, &root);

        let agent = mint_agent_record(data_dir.path(), &human.principal_id, None);
        assert_eq!(agent.kind, PrincipalKind::Agent);
        assert_eq!(agent.localhost_root, agent_root);
        let err = read_protected_principal_root_object(
            data_dir.path(),
            &agent.principal_id,
            &root,
            &uri,
            &path,
        )
        .expect_err("an Agent record must not read a Users/ root");
        assert!(
            err.to_string().contains("quarantined agent record"),
            "{err}"
        );
        assert_eq!(
            principal_root_object_opens(data_dir.path()),
            Vec::<String>::new(),
            "the refused reads opened nothing"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"human note",
            "the refused reads left the file untouched"
        );
        let protection_error =
            load_principal_root_protection(data_dir.path(), &human.principal_id, &root)
                .expect_err("a quarantined principal cannot load its protection");
        assert!(
            protection_error
                .to_string()
                .contains("quarantined agent record"),
            "{protection_error}"
        );
        assert!(
            load_auth_state(data_dir.path())
                .unwrap()
                .principal_root_protections
                .iter()
                .any(|stored| stored == &protection),
            "the refusal leaves the stored protection in place"
        );

        // The valid row: once the record is Human again, the same file and
        // its protection serve its own root.
        plant_principal_kind(
            data_dir.path(),
            &human.principal_id,
            PrincipalKind::Human,
            Some(&root),
        );
        assert_eq!(
            read_protected_principal_root_object(
                data_dir.path(),
                &human.principal_id,
                &root,
                &uri,
                &path
            )
            .expect_err("a plaintext object is not read under protection")
            .to_string(),
            format!("{PROTECTED_PRINCIPAL_ROOT_OBJECT_NOT_ENCRYPTED}: {uri}")
        );
    }

    /// One row per non-test `validate_principal_root_object_binding_in_state`
    /// call site, in file order: an Agent record refused under the own
    /// `Users/` root of its id, with the refusal reason and the unchanged
    /// record and file asserted per row.
    #[cfg(unix)]
    #[test]
    fn agent_record_binding_sites_table() {
        struct Site {
            data_dir: tempfile::TempDir,
            backup: Option<tempfile::TempDir>,
            agent: PrincipalRecord,
            uri: String,
            path: PathBuf,
        }
        // An Admin Human record, protected, then moved to the Agent kind under
        // the same root: every field is valid for the site.
        fn site_new(index: u32) -> Site {
            let data_dir = tempfile::tempdir().unwrap();
            let id = format!("person:local:binding-site-{index}");
            upsert_principal_for_binding_as_role_named(
                data_dir.path(),
                ProofBinding::evm_account(
                    40 + u64::from(index),
                    &format!("0x{index:040x}"),
                    now_ts(),
                ),
                id.clone(),
                RuntimePrincipalRole::Admin,
                None,
                now_ts(),
            )
            .unwrap();
            let human = stored_principal_record(data_dir.path(), &id).unwrap();
            let root = principal_localhost_root(&id);
            assert!(human.iter().all(|human| human.localhost_root == root));
            let record = store_test_principal_root_protection_for(data_dir.path(), &id, &root);
            let agent = mint_agent_record(data_dir.path(), &id, Some(&root));
            assert_eq!(agent.kind, PrincipalKind::Agent);
            assert_eq!(record.principal_id, id);
            let uri = format!("{}/Documents/a.txt", agent.localhost_root);
            let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"human note").unwrap();
            Site {
                data_dir,
                backup: None,
                agent,
                uri,
                path,
            }
        }
        // The plaintext v1 journal of an ended run: a real owner-only backup.
        fn site_journal(site: &mut Site) -> PrincipalRootMigrationJournalV1 {
            let backup_dir = tempfile::tempdir().unwrap();
            set_owner_only(backup_dir.path(), 0o700);
            let object_uri = site.agent.localhost_root.clone();
            let digest = hex::encode(Sha256::digest(object_uri.as_bytes()));
            let backup_path = backup_dir
                .path()
                .join(format!("000-{}.plaintext.backup", &digest[..24]));
            std::fs::write(&backup_path, b"human note").unwrap();
            set_owner_only(&backup_path, 0o600);
            let journal = PrincipalRootMigrationJournalV1 {
                schema: LEGACY_PRINCIPAL_ROOT_MIGRATION_JOURNAL_SCHEMA.to_string(),
                phase: PrincipalRootMigrationJournalPhaseV1::Committing,
                plan_sha256: sha256_label(b"plan"),
                data_key_id: "data-key".to_string(),
                principal_id: site.agent.principal_id.clone(),
                localhost_root: object_uri.clone(),
                backup_dir: backup_dir.path().to_path_buf(),
                stage_dir: backup_dir.path().join("stage"),
                objects: vec![PrincipalRootMigrationJournalObjectV1 {
                    object_uri,
                    plaintext_sha256: sha256_label(b"human note"),
                    backup_sha256: sha256_label(b"human note"),
                    encrypted_sha256: sha256_label(b"human note"),
                    original_mode: 0o644,
                    backup_path,
                    stage_path: backup_dir.path().join("000.stage"),
                }],
            };
            site.backup = Some(backup_dir);
            journal
        }
        fn exact(site: &Site) -> [PrincipalRootProtectedObjectDeclarationV1; 1] {
            [PrincipalRootProtectedObjectDeclarationV1::exact(
                site.uri.clone(),
            )]
        }
        fn set_owner_only(path: &Path, mode: u32) {
            std::fs::set_permissions(path, PermissionsExt::from_mode(mode)).unwrap()
        }
        fn plan(site: &Site, root: String) -> PrincipalRootMigrationPlanV1 {
            PrincipalRootMigrationPlanV1 {
                schema: PRINCIPAL_ROOT_MIGRATION_PLAN_SCHEMA.to_string(),
                principal_id: site.agent.principal_id.clone(),
                objects: vec![PrincipalRootMigrationSelectionV1 {
                    object_uri: format!("{root}/Documents/plan.txt"),
                    plaintext_sha256: sha256_label(b"human note"),
                }],
                localhost_root: root,
            }
        }
        const WANT: &str = "quarantined agent record: agent kind binding mismatch";
        fn outside(result: anyhow::Result<()>) -> anyhow::Result<()> {
            let error = result.expect_err("a quarantined agent record is refused");
            assert!(error.to_string().contains(WANT), "{error}");
            Err(error)
        }
        let mut failed = Vec::<String>::new();
        // Runs one row: the body drives the named function; this asserts the
        // reason and that the record and the file are unchanged.
        let mut row = |index: u32, label: &str, body: &dyn Fn(&mut Site) -> anyhow::Result<()>| {
            if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut site = site_new(index);
                let record = |site: &Site| {
                    format!(
                        "{:?}",
                        stored_principal_record(site.data_dir.path(), &site.agent.principal_id)
                            .unwrap()
                    )
                };
                let before_record = record(&site);
                let before_file = std::fs::read(&site.path).unwrap();
                let error = body(&mut site).expect_err("a quarantined agent record is refused");
                assert!(error.to_string().contains(WANT), "{error}");
                assert_eq!(std::fs::read(&site.path).unwrap(), before_file);
                assert_eq!(record(&site), before_record);
            })) {
                let text = panic.downcast_ref::<String>().map(|text| text.as_str());
                let reason = text
                    .or(panic.downcast_ref::<&str>().copied())
                    .unwrap_or("?");
                failed.push(format!("{label}: {reason}"));
            }
        };
        type Row = (&'static str, fn(&mut Site) -> anyhow::Result<()>);
        let rows: [Row; 16] = [
            ("auth.rs:5145 begin activation", |s| {
                begin_declarative_principal_root_protection_activation(
                    s.data_dir.path(),
                    &s.agent.principal_id,
                    &s.agent.localhost_root,
                    &exact(s),
                )
                .map(|_| ())
            }),
            ("auth.rs:5196 begin activation migrating plaintext", |s| {
                begin_declarative_principal_root_protection_activation_migrating_plaintext(
                    s.data_dir.path(),
                    &s.agent.principal_id,
                    &s.agent.localhost_root,
                    &exact(s),
                )
                .map(|_| ())
            }),
            ("auth.rs:5270 begin activation with candidate", |s| {
                let mut candidate = store_test_principal_root_protection_for(
                    s.data_dir.path(),
                    &s.agent.principal_id,
                    &s.agent.localhost_root,
                );
                candidate.principal_id = s.agent.principal_id.clone();
                candidate.localhost_root = s.agent.localhost_root.clone();
                begin_declarative_principal_root_protection_activation_with_candidate(
                    s.data_dir.path(),
                    &candidate,
                    PrincipalKind::Human,
                    &[0u8; 32],
                    &exact(s),
                )
                .map(|_| ())
            }),
            ("auth.rs:5312 inspect", |s| {
                inspect_declarative_principal_root_protection(
                    s.data_dir.path(),
                    &s.agent.principal_id,
                    &s.agent.localhost_root,
                    &[],
                )
                .map(|_| ())
            }),
            ("auth.rs:5353 read", |s| {
                read_principal_root_object(
                    s.data_dir.path(),
                    &s.agent.principal_id,
                    &s.agent.localhost_root,
                    &s.uri,
                    &s.path,
                )
                .map(|_| ())
            }),
            ("auth.rs:5374 protected read", |s| {
                read_protected_principal_root_object(
                    s.data_dir.path(),
                    &s.agent.principal_id,
                    &s.agent.localhost_root,
                    &s.uri,
                    &s.path,
                )
                .map(|_| ())
            }),
            ("auth.rs:5798 store read", |s| {
                PrincipalRootObjectMutation::acquire(s.data_dir.path())?
                    .read(
                        &s.agent.principal_id,
                        &s.agent.localhost_root,
                        &s.uri,
                        &s.path,
                    )
                    .map(|_| ())
            }),
            ("auth.rs:5851 write inner", |s| {
                write_principal_root_object_if_revision(
                    s.data_dir.path(),
                    &s.agent.principal_id,
                    &s.agent.localhost_root,
                    &s.uri,
                    &s.path,
                    b"replacement",
                    PrincipalRootObjectPrecondition::Absent,
                )
            }),
            ("auth.rs:5881 write locked", |s| {
                PrincipalRootObjectMutation::acquire(s.data_dir.path())?.write(
                    &s.agent.principal_id,
                    &s.agent.localhost_root,
                    &s.uri,
                    &s.path,
                    b"x",
                )
            }),
            ("auth.rs:7515 walk", |s| {
                walk_declared_principal_root_objects(
                    s.data_dir.path(),
                    &s.agent.principal_id,
                    &s.agent.localhost_root,
                    &exact(s),
                    None,
                )
                .map(|_| ())
            }),
            ("auth.rs:9024 migration plan root", |s| {
                validate_principal_root_migration_plan(
                    s.data_dir.path(),
                    &plan(s, s.agent.localhost_root.clone()),
                )
            }),
            ("auth.rs:9035 migration plan object", |s| {
                // The plan's own Agent root passes :9024; its URI is Human.
                let mut plan = plan(
                    s,
                    principal_kind_localhost_root(&s.agent.principal_id, PrincipalKind::Agent),
                );
                plan.objects[0].object_uri = s.uri.clone();
                let result = validate_principal_root_migration_plan(s.data_dir.path(), &plan);
                outside(result)
            }),
            ("auth.rs:9204 migration journal root", |s| {
                let journal = site_journal(s);
                validate_principal_root_migration_journal(s.data_dir.path(), &journal)
            }),
            ("auth.rs:9224 migration journal object", |s| {
                let mut journal = site_journal(s);
                journal.localhost_root =
                    principal_kind_localhost_root(&s.agent.principal_id, PrincipalKind::Agent);
                journal.objects[0].object_uri = s.uri.clone();
                let result = validate_principal_root_migration_journal(s.data_dir.path(), &journal);
                outside(result)
            }),
            ("auth.rs:9408 verify journal plaintext object", |s| {
                let journal = site_journal(s);
                verify_journal_plaintext_object(s.data_dir.path(), &journal, &journal.objects[0])
            }),
            ("auth.rs:9492 restore journal plaintext object", |s| {
                let journal = site_journal(s);
                restore_journal_plaintext_object(s.data_dir.path(), &journal, &journal.objects[0])
            }),
        ];
        assert_eq!(rows.len(), 16, "one row per non-test _in_state call site");
        for (position, (label, body)) in rows.into_iter().enumerate() {
            row(position as u32, label, &body);
        }
        assert!(failed.is_empty(), "failing rows:\n{}", failed.join("\n"));
    }

    #[cfg(unix)]
    #[test]
    fn inspect_refuses_an_agent_records_users_root() {
        let data_dir = tempfile::tempdir().unwrap();
        let human = upsert_principal_for_binding(
            data_dir.path(),
            ProofBinding::evm_account(21, &format!("0x{}", '2'.to_string().repeat(40)), now_ts()),
            now_ts(),
        )
        .unwrap();
        let root = human.localhost_root.clone();
        let uri = format!("{root}/Documents/a.txt");
        let inventory = [PrincipalRootProtectedObjectDeclarationV1::root(format!(
            "{root}/Documents"
        ))];
        let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"human note").unwrap();
        let _protection =
            store_test_principal_root_protection_for(data_dir.path(), &human.principal_id, &root);
        let agent = mint_agent_record(data_dir.path(), &human.principal_id, None);
        assert_eq!(agent.kind, PrincipalKind::Agent);
        let state_before = serde_json::to_value(load_auth_state(data_dir.path()).unwrap()).unwrap();

        // The guard is the only refusal: the record, file and protection exist.
        let read = read_protected_principal_root_object(
            data_dir.path(),
            &agent.principal_id,
            &root,
            &uri,
            &path,
        );
        let inspect = inspect_declarative_principal_root_protection(
            data_dir.path(),
            &agent.principal_id,
            &root,
            &inventory,
        )
        .expect_err("an Agent record owns no Users/ root");
        for error in [read.expect_err("the read refuses first"), inspect] {
            assert!(
                error.to_string().contains("quarantined agent record"),
                "{error}"
            );
        }
        let protection_error =
            load_principal_root_protection(data_dir.path(), &human.principal_id, &root)
                .expect_err("a quarantined principal cannot load its protection");
        assert!(
            protection_error
                .to_string()
                .contains("quarantined agent record"),
            "{protection_error}"
        );
        let state_after = serde_json::to_value(load_auth_state(data_dir.path()).unwrap()).unwrap();
        assert_eq!(
            state_after, state_before,
            "the refusal changed no stored state"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"human note",
            "the refused inspection left the file untouched"
        );

        let own = read_protected_principal_root_object(
            data_dir.path(),
            &agent.principal_id,
            &agent.localhost_root,
            &format!("{}/Documents/a.txt", agent.localhost_root),
            &path,
        )
        .expect_err("a quarantined agent record is not read");
        assert!(
            own.to_string().contains("quarantined agent record"),
            "{own}"
        );
    }

    #[test]
    fn resolved_root_names_its_principal() {
        let root = ResolvedPrincipalRoot::for_test_principal(
            "person:local:root-names-its-person",
            PrincipalKind::Human,
        );
        assert_eq!(root.principal_id(), "person:local:root-names-its-person");
    }

    #[test]
    fn resolved_root_refuses_another_principal() {
        let root = ResolvedPrincipalRoot::for_test_principal(
            "person:local:root-owner",
            PrincipalKind::Human,
        );
        root.require_for("person:local:root-owner").unwrap();
        let refused = root.require_for("person:local:someone-else").unwrap_err();
        assert_eq!(
            refused.to_string(),
            "resolved root belongs to another principal"
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolved_root_refuses_a_principal_with_no_stored_record() {
        let data_dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let resolved =
            ResolvedPrincipalRoot::resolve(data_dir.path(), data_dir.path(), "person:local:nobody");
        assert!(resolved
            .unwrap_err()
            .to_string()
            .contains("has no stored record"));
    }

    #[cfg(unix)]
    #[test]
    fn r8_resolve_uses_stored_human_and_agent_roots() {
        let (runtime_dir, auth_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let id = "person:local:human-binding-check";
        let binding =
            ProofBinding::evm_account(20, "0x4444444444444444444444444444444444444444", now_ts());
        let human =
            upsert_principal_for_binding_as(auth_dir.path(), binding, id.to_string(), now_ts())
                .unwrap();
        assert_eq!(
            human.localhost_root,
            "localhost://Users/d81978bb3081a4adbfa39b2a"
        );
        let resolved =
            ResolvedPrincipalRoot::resolve(runtime_dir.path(), auth_dir.path(), id).unwrap();
        assert_eq!(
            resolved.localhost_root(),
            "localhost://Users/d81978bb3081a4adbfa39b2a"
        );

        plant_principal_kind(
            auth_dir.path(),
            id,
            PrincipalKind::Agent,
            Some("localhost://UsersAI/d81978bb3081a4adbfa39b2a"),
        );
        let error = ResolvedPrincipalRoot::resolve(runtime_dir.path(), auth_dir.path(), id)
            .unwrap_err()
            .to_string();
        assert!(error.contains("quarantined agent record"), "{error}");
        plant_principal_kind(
            auth_dir.path(),
            id,
            PrincipalKind::Human,
            Some("localhost://Users/d81978bb3081a4adbfa39b2a"),
        );
        mutate_auth_state(auth_dir.path(), |state| {
            state.principals.retain(|record| record.principal_id != id);
            Ok(())
        })
        .unwrap();
        let error = ResolvedPrincipalRoot::resolve(runtime_dir.path(), auth_dir.path(), id)
            .unwrap_err()
            .to_string();
        assert!(error.contains("has no stored record"), "{error}");
    }
    #[cfg(unix)]
    #[test]
    fn resolved_device_root_is_todays_users_root_never_usersai() {
        let data_dir = tempfile::tempdir().unwrap();
        let seed = [9u8; 32];
        std::fs::create_dir_all(data_dir.path().join("identity")).unwrap();
        std::fs::write(data_dir.path().join("identity").join("device.key"), seed).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                data_dir.path().join("identity"),
                std::fs::Permissions::from_mode(0o700),
            )
            .unwrap();
            std::fs::set_permissions(
                data_dir.path().join("identity").join("device.key"),
                std::fs::Permissions::from_mode(0o600),
            )
            .unwrap();
        }
        let did = "did:key:z6Mku6H97uqmW4aDLCyFLMN3PJMG6T5Jtr4cbqQWaKf4jtCD";
        let id = PrincipalId::device_did(did);
        let resolved =
            ResolvedPrincipalRoot::resolve(data_dir.path(), data_dir.path(), id.as_str()).unwrap();
        assert_eq!(
            resolved.localhost_root(),
            "localhost://Users/06fcab9c268d5acbc1e543ba"
        );
        let users_uri = format!("{}/Documents/a.txt", resolved.localhost_root());
        assert!(resolved.owns_object_uri(&users_uri).is_ok());
        let usersai = "localhost://UsersAI/06fcab9c268d5acbc1e543ba";
        assert!(resolved
            .owns_object_uri(&format!("{usersai}/Documents/a.txt"))
            .is_err());
        // A sibling principal under the same Users parent stays outside this root.
        let sibling = "localhost://Users/f2e8516a13e55773d3c48361";
        let sibling_uri = format!("{sibling}/Documents/a.txt");
        assert!(resolved.owns_object_uri(&sibling_uri).is_err());
    }

    /// P6 (Codex r1 #1462, Rong 1158 sec. 3): a stored Agent resolves to its
    /// UsersAI root, never a person's Users root. The record is minted the way
    /// `agent_principal_owns_the_usersai_root` mints one; no production API
    /// mints an Agent kind yet.
    #[cfg(unix)]
    #[test]
    fn resolved_root_of_a_stored_agent_is_usersai_never_users() {
        let (data_dir, auth_dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        insert_test_agent(auth_dir.path());
        let id = TEST_AGENT_ID;
        let resolved =
            ResolvedPrincipalRoot::resolve(data_dir.path(), auth_dir.path(), id).unwrap();
        let agent = valid_agent::ROOT;
        let agent_uri = format!("{agent}/Documents/a.txt");
        assert!(resolved.owns_object_uri(&agent_uri).is_ok());
        let users_uri = format!("{}/Documents/a.txt", valid_agent::USERS_ROOT);
        assert!(resolved.owns_object_uri(&users_uri).is_err());
        // A sibling path under the same UsersAI parent stays outside this root.
        let sibling = "localhost://UsersAI/000000000000000000000000";
        assert_ne!(sibling, agent);
        let sibling_uri = format!("{sibling}/Documents/a.txt");
        assert!(resolved.owns_object_uri(&sibling_uri).is_err());
    }

    /// Resolution only reads the device identity; it never mints one (Codex
    /// r1 #1462, Rong 1158 sec. 3).
    #[test]
    fn resolved_root_creates_no_device_identity() {
        let data_dir = tempfile::tempdir().unwrap();
        let resolved =
            ResolvedPrincipalRoot::resolve(data_dir.path(), data_dir.path(), "person:local:nobody");
        assert!(resolved.is_err());
        assert!(!data_dir.path().join("identity").exists());
    }

    /// R1: the recovery constructor accepts only the canonical root for its
    /// principal, so verified kit material cannot name another principal's
    /// localhost path. The import caller refuses the same mismatch earlier;
    /// this row calls the constructor directly, so removing its compare alone
    /// turns the second assertion red.
    #[test]
    fn resolved_recovery_kit_root_refuses_a_non_canonical_root() {
        let principal = "person:local:recovery-fixture";
        let canonical = "localhost://Users/66b65a7c653fa2d3e14336c2";
        assert!(
            ResolvedPrincipalRoot::verified_recovery_kit(principal, canonical).is_ok(),
            "the principal's canonical root is accepted"
        );
        let other = "localhost://UsersAI/66b65a7c653fa2d3e14336c2";
        assert_ne!(other, canonical);
        let refused = ResolvedPrincipalRoot::verified_recovery_kit(principal, other).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "recovery kit root is not canonical for its principal"
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolved_root_refuses_a_foreign_device_id() {
        let data_dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let foreign = PrincipalId::device_did("did:key:z6MkForeignDeviceNotThisOne");
        let resolved =
            ResolvedPrincipalRoot::resolve(data_dir.path(), data_dir.path(), foreign.as_str());
        assert!(resolved
            .unwrap_err()
            .to_string()
            .contains("has no stored record"));
    }
    #[cfg(unix)]
    /// A bare device id has no authority to select its matching hash root.
    #[test]
    fn unverified_device_object_binding_refuses_matching_root() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal = "device:did:key:z6MkParentSignedDevice";
        let root = "localhost://Users/45c2b381a3e1d3ed5e2a5ede";
        let uri = format!("{root}/.AppData/ElastOS/Home/services-requests.json");
        let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"foreign bytes").unwrap();
        let written = write_principal_root_object(
            data_dir.path(),
            principal,
            root,
            &uri,
            &path,
            b"parent-signed denial",
        );
        assert!(written
            .unwrap_err()
            .to_string()
            .contains("has no stored record"));
        let read = read_principal_root_object(data_dir.path(), principal, root, &uri, &path);
        assert!(read
            .unwrap_err()
            .to_string()
            .contains("has no stored record"));
        assert_eq!(std::fs::read(&path).unwrap(), b"foreign bytes");

        // A device id with any other root is refused.
        let other = "localhost://UsersAI/45c2b381a3e1d3ed5e2a5ede";
        let other_uri = format!("{other}/notes.md");
        let error = write_principal_root_object(
            data_dir.path(),
            principal,
            other,
            &other_uri,
            &rooted_localhost_fs_path(data_dir.path(), &other_uri).unwrap(),
            b"no",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("has no stored record"), "{error}");

        // An empty device id and a non-device id stay refused.
        for (id, bad_root) in [
            ("device:", "localhost://Users/8d950c4cf76dd90847563784"),
            ("person:local:no-record", root),
        ] {
            let bad_uri = format!("{bad_root}/notes.md");
            let error = write_principal_root_object(
                data_dir.path(),
                id,
                bad_root,
                &bad_uri,
                &rooted_localhost_fs_path(data_dir.path(), &bad_uri).unwrap(),
                b"no",
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("has no stored record"), "{id}: {error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn stored_device_prefix_agent_uses_record_kind() {
        let data_dir = tempfile::tempdir().unwrap();
        let id = "device:did:key:z6MkStoredAgent";
        let binding =
            ProofBinding::evm_account(20, "0x4444444444444444444444444444444444444444", now_ts());
        upsert_principal_for_binding_as(data_dir.path(), binding, id.to_string(), now_ts())
            .unwrap();
        plant_principal_kind(data_dir.path(), id, PrincipalKind::Agent, None);
        let error = ResolvedPrincipalRoot::resolve(data_dir.path(), data_dir.path(), id)
            .unwrap_err()
            .to_string();
        assert!(error.contains("quarantined agent record"), "{error}");
        let users = "localhost://Users/81c212b19cae993c1b378f12";
        let uri = format!("{users}/notes.md");
        let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
        let error = write_principal_root_object(data_dir.path(), id, users, &uri, &path, b"no")
            .unwrap_err()
            .to_string();
        assert!(error.contains("quarantined agent record"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn own_device_id_with_stored_agent_record_resolves_stored_kind_first() {
        let data_dir = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let principal_id = format!("device:{did}");
        store_test_human_principal(data_dir.path(), &principal_id);
        mint_agent_record(data_dir.path(), &principal_id, None);
        let error = ResolvedPrincipalRoot::resolve(data_dir.path(), data_dir.path(), &principal_id)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("quarantined agent record"),
            "a quarantined stored record is refused before the device arm: {error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn recordless_scan_refuses_declaration_outside_stored_root() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:recordless-outside";
        let root = "localhost://Users/stored-noncanonical-root";
        let protection =
            store_test_principal_root_protection_for(data_dir.path(), principal_id, root);
        let outside = "localhost://Users/other-root/Documents/outside.txt";
        let inventory = [PrincipalRootProtectedObjectDeclarationV1::Exact {
            object_uri: outside.to_string(),
        }];
        let error = scan_principal_root_with_protection(
            data_dir.path(),
            principal_id,
            root,
            &inventory,
            Some(&protection),
            PrincipalRootScanMode::Readiness,
        )
        .expect_err("record-less scan must keep declarations under its stored root");
        assert_eq!(
            error.to_string(),
            "principal-root object URI is outside the principal root"
        );
    }

    #[cfg(unix)]
    #[test]
    fn noncanonical_stored_human_root_is_used_by_resolve_and_string_io() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:stored-noncanonical-human";
        store_test_human_principal(data_dir.path(), principal_id);
        let root = "localhost://Users/stored-noncanonical-root";
        assert_ne!(root, principal_localhost_root(principal_id));
        mutate_auth_state(data_dir.path(), |state| {
            state
                .principals
                .iter_mut()
                .find(|record| record.principal_id == principal_id)
                .unwrap()
                .localhost_root = root.to_string();
            Ok(())
        })
        .unwrap();
        let resolved =
            ResolvedPrincipalRoot::resolve(data_dir.path(), data_dir.path(), principal_id).unwrap();
        assert_eq!(resolved.localhost_root(), root);
        let uri = format!("{root}/Documents/stored.txt");
        let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_principal_root_object(
            data_dir.path(),
            principal_id,
            root,
            &uri,
            &path,
            b"stored root",
        )
        .expect("stored noncanonical Human root must accept string write");
        assert_eq!(
            read_principal_root_object(data_dir.path(), principal_id, root, &uri, &path).unwrap(),
            b"stored root"
        );
        assert!(!rooted_localhost_fs_path(
            data_dir.path(),
            &format!(
                "{}/Documents/stored.txt",
                principal_localhost_root(principal_id)
            ),
        )
        .unwrap()
        .exists());
    }

    #[cfg(unix)]
    #[test]
    fn typed_io_refuses_foreign_uri_with_its_correct_path() {
        let data_dir = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let principal_id = format!("device:{did}");
        let root = ResolvedPrincipalRoot::resolve(data_dir.path(), data_dir.path(), &principal_id)
            .unwrap();
        let uri = "localhost://Users/foreign-root/notes.md";
        let path = rooted_localhost_fs_path(data_dir.path(), uri).unwrap();
        let error =
            write_principal_root_object_resolved(data_dir.path(), &root, uri, &path, b"foreign")
                .expect_err("foreign URI must be refused before typed write");
        assert_eq!(
            error.to_string(),
            "principal-root object URI is outside the resolved root"
        );
        let read_error =
            read_principal_root_object_resolved(data_dir.path(), &root, uri, &path).unwrap_err();
        assert_eq!(
            read_error.to_string(),
            "principal-root object URI is outside the resolved root"
        );
        assert!(!path.exists());
        assert!(principal_object_io::writes(data_dir.path()).contains(&path));
        assert!(principal_object_io::reads(data_dir.path()).contains(&path));
    }

    #[cfg(unix)]
    #[test]
    fn typed_io_refuses_in_root_uri_with_wrong_path() {
        let data_dir = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let principal_id = format!("device:{did}");
        let root = ResolvedPrincipalRoot::resolve(data_dir.path(), data_dir.path(), &principal_id)
            .unwrap();
        let uri = format!("{}/notes.md", root.localhost_root());
        let wrong_uri = format!("{}/other.md", root.localhost_root());
        let wrong_path = rooted_localhost_fs_path(data_dir.path(), &wrong_uri).unwrap();
        let error = write_principal_root_object_resolved(
            data_dir.path(),
            &root,
            &uri,
            &wrong_path,
            b"wrong path",
        )
        .expect_err("wrong canonical path must be refused before typed write");
        assert_eq!(
            error.to_string(),
            "principal-root object path does not match its canonical URI path"
        );
        let read_error =
            read_principal_root_object_resolved(data_dir.path(), &root, &uri, &wrong_path)
                .unwrap_err();
        assert_eq!(
            read_error.to_string(),
            "principal-root object path does not match its canonical URI path"
        );
        assert!(!wrong_path.exists());
        assert!(principal_object_io::writes(data_dir.path()).contains(&wrong_path));
        assert!(principal_object_io::reads(data_dir.path()).contains(&wrong_path));
    }
    #[cfg(unix)]
    #[test]
    fn typed_io_refuses_remote_root_even_with_canonical_local_path() {
        let data_dir = tempfile::tempdir().unwrap();
        let root =
            ResolvedPrincipalRoot::remote("remote:0123456789abcdef0123456789abcdef").unwrap();
        let uri = "localhost://Users/foreign-root/notes.md";
        let path = rooted_localhost_fs_path(data_dir.path(), uri).unwrap();
        let error =
            write_principal_root_object_resolved(data_dir.path(), &root, uri, &path, b"remote")
                .unwrap_err();
        assert_eq!(
            error.to_string(),
            "principal-root object URI is outside the resolved root"
        );
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn plain_twin_creates_its_parent_only_after_its_checks() {
        let data_dir = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let principal_id = format!("device:{did}");
        let root = ResolvedPrincipalRoot::resolve(data_dir.path(), data_dir.path(), &principal_id)
            .unwrap();

        // A refused write leaves no folder for the file it would have made.
        let foreign_uri = "localhost://Users/foreign-root/notes.md";
        let foreign_path = rooted_localhost_fs_path(data_dir.path(), foreign_uri).unwrap();
        let error = write_principal_root_object_resolved(
            data_dir.path(),
            &root,
            foreign_uri,
            &foreign_path,
            b"foreign",
        )
        .expect_err("foreign URI must be refused");
        assert_eq!(
            error.to_string(),
            "principal-root object URI is outside the resolved root"
        );
        assert!(!foreign_path.exists());
        assert!(
            !foreign_path.parent().unwrap().exists(),
            "the refused write made its parent"
        );

        // An accepted write makes a fresh parent owner-only.
        let uri = format!("{}/PlainTwin/notes.md", root.localhost_root());
        let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
        write_principal_root_object_resolved(data_dir.path(), &root, &uri, &path, b"plain")
            .expect("in-root plain write");
        assert_eq!(std::fs::read(&path).unwrap(), b"plain");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o700, "fresh parent mode is {mode:o}");

            // A parent this process made earlier with group and other access
            // is narrowed, so the result does not depend on the process umask.
            let uri = format!("{}/PlainTwinNarrowed/notes.md", root.localhost_root());
            let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
            let parent = path.parent().unwrap();
            std::fs::create_dir_all(parent).unwrap();
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o755)).unwrap();
            write_principal_root_object_resolved(data_dir.path(), &root, &uri, &path, b"narrowed")
                .expect("in-root plain write into an existing parent");
            assert_eq!(std::fs::read(&path).unwrap(), b"narrowed");
            let mode = std::fs::metadata(parent).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "existing parent mode is {mode:o}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn plain_twin_leaves_no_parent_when_its_protection_key_is_unrecoverable() {
        let data_dir = tempfile::tempdir().unwrap();
        let principal_id = "person:local:plain-twin-unrecoverable";
        let protection = store_test_principal_root_protection(data_dir.path(), principal_id);
        // The record still passes validation and load; only the data-key
        // recovery from its Recovery Kit archive fails.
        let mut unrecoverable = protection.clone();
        unrecoverable.protectors[0].archive = None;
        plant_principal_root_protection(data_dir.path(), &unrecoverable);
        assert!(
            load_principal_root_protection(
                data_dir.path(),
                principal_id,
                &protection.localhost_root
            )
            .unwrap()
            .is_some(),
            "the protection decision still reads the stored record"
        );
        let root =
            ResolvedPrincipalRoot::resolve(data_dir.path(), data_dir.path(), principal_id).unwrap();
        let uri = format!("{}/PlainTwin/notes.md", root.localhost_root());
        let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
        assert!(!path.parent().unwrap().exists());
        let error =
            write_principal_root_object_resolved(data_dir.path(), &root, &uri, &path, b"plain")
                .expect_err("an unrecoverable data key refuses the write");
        assert_eq!(
            error.to_string(),
            "principal-root protection has no recoverable data key archive"
        );
        assert!(
            !path.parent().unwrap().exists(),
            "the refused write made its parent"
        );
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn typed_io_refuses_a_quarantined_record() {
        let data_dir = tempfile::tempdir().unwrap();
        r4_fixture::store(data_dir.path(), PrincipalKind::Human);
        let root = ResolvedPrincipalRoot::resolve(data_dir.path(), data_dir.path(), r4_fixture::ID)
            .unwrap();
        r4_fixture::set_kind(
            data_dir.path(),
            r4_fixture::ID,
            PrincipalKind::Agent,
            root.localhost_root(),
        );
        let uri = format!("{}/notes.md", root.localhost_root());
        let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"sentinel").unwrap();
        const WANT: &str = "quarantined agent record: agent kind binding mismatch";
        let error = read_principal_root_object_resolved(data_dir.path(), &root, &uri, &path)
            .expect_err("a quarantined record is not read");
        assert_eq!(error.to_string(), WANT);
        let error =
            write_principal_root_object_resolved(data_dir.path(), &root, &uri, &path, b"plain")
                .expect_err("a quarantined record is not written");
        assert_eq!(error.to_string(), WANT);
        let error = write_protected_principal_root_object_resolved(
            data_dir.path(),
            &root,
            &uri,
            &path,
            b"protected",
        )
        .expect_err("a quarantined record is not written");
        assert_eq!(error.to_string(), WANT);
        let error = write_principal_root_object_if_revision_resolved(
            data_dir.path(),
            &root,
            &uri,
            &path,
            b"revision",
            PrincipalRootObjectPrecondition::Absent,
        )
        .expect_err("a quarantined record is not written");
        assert_eq!(error.to_string(), WANT);
        assert_eq!(std::fs::read(&path).unwrap(), b"sentinel");
    }

    #[cfg(unix)]
    #[test]
    fn own_device_string_io_refuses_wrong_root() {
        let data_dir = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let principal_id = format!("device:{did}");
        let wrong_root = "localhost://Users/wrong-device-root";
        let uri = format!("{wrong_root}/notes.md");
        let path = rooted_localhost_fs_path(data_dir.path(), &uri).unwrap();
        let error = write_principal_root_object(
            data_dir.path(),
            &principal_id,
            wrong_root,
            &uri,
            &path,
            b"wrong",
        )
        .expect_err("wrong local device root must be refused");
        assert_eq!(
            error.to_string(),
            "principal localhost root must be the verified device root"
        );
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn own_device_string_io_refuses_out_of_root_uri() {
        use sha2::Digest as _;
        let data_dir = tempfile::tempdir().unwrap();
        let (_, did) = elastos_identity::load_or_create_did(data_dir.path()).unwrap();
        let principal_id = format!("device:{did}");
        let root = format!(
            "localhost://Users/{}",
            hex::encode(&sha2::Sha256::digest(principal_id.as_bytes())[..12])
        );
        let uri = "localhost://Users/another-device/notes.md";
        let path = rooted_localhost_fs_path(data_dir.path(), uri).unwrap();
        let error = write_principal_root_object(
            data_dir.path(),
            &principal_id,
            &root,
            uri,
            &path,
            b"wrong",
        )
        .expect_err("out-of-root URI for local device must be refused");
        assert_eq!(
            error.to_string(),
            "principal localhost root must be the verified device root"
        );
        assert!(!path.exists());
    }

    #[test]
    fn agent_id_rule_accepts_and_refuses_literals() {
        for id in [
            "agent:v2:0123456789abcdef0123456789abcdef",
            "agent:v2:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert!(
                validate_agent_id(id).is_ok(),
                "valid agent id accepted: {id}"
            );
        }
        for (id, message) in [
            (
                "person:v2:0123456789abcdef0123456789abcdef",
                "wrong prefix was refused",
            ),
            (
                "agent:v1:0123456789abcdef0123456789abcdef",
                "agent:v1: was refused",
            ),
            (
                "agent:v2:0123456789abcdef0123456789abcde",
                "31 digits were refused",
            ),
            (
                "agent:v2:0123456789abcdef0123456789abcdef0",
                "33 digits were refused",
            ),
            (
                "agent:v2:0123456789ABCDEF0123456789ABCDEF",
                "upper-case hex was refused",
            ),
            (
                "agent:v2:0123456789abcdef0123456789abcdeg",
                "non-hex was refused",
            ),
            (
                "agent:v2:0123456789abcdef0123456789abcdef ",
                "trailing whitespace was refused",
            ),
        ] {
            assert!(validate_agent_id(id).is_err(), "{message}");
        }
        let fresh = fresh_agent_id();
        assert!(
            validate_agent_id(&fresh).is_ok(),
            "fresh agent id is accepted"
        );
        assert_eq!(
            fresh.len(),
            "agent:v2:".len() + 32,
            "fresh agent id is accepted"
        );
    }

    #[test]
    fn fresh_agent_id_has_one_production_caller() {
        // `fresh_agent_id` then optional whitespace, including a line break, then `(`.
        // The name is split so this scanner is not itself a call.
        fn count_calls(text: &str) -> usize {
            let name = ["fresh_agent", "_id"].concat();
            let mut count = 0usize;
            let mut rest = text;
            while let Some(index) = rest.find(&name) {
                let after = &rest[index + name.len()..];
                if after.trim_start().starts_with('(') {
                    count += 1;
                }
                rest = &rest[index + name.len()..];
            }
            count
        }
        fn walk(dir: &std::path::Path, count: &mut usize) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, count);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    *count += count_calls(&text);
                }
            }
        }
        let split_call = ["fresh_agent", "_id\n("].concat();
        assert_eq!(
            count_calls(&split_call),
            1,
            "a call split by a line break counts"
        );
        let mut count = 0;
        walk(
            &std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut count,
        );
        assert_eq!(count, 3, "fresh agent id maker has one production caller");
    }

    #[test]
    fn agent_record_root_is_the_hand_computed_literal() {
        // Hand SHA-256 of `agent:v2:0123456789abcdef0123456789abcdef`,
        // first 12 bytes. Computed once outside this function.
        let record = test_agent_record(TEST_AGENT_ID);
        assert_eq!(
            record.localhost_root, "localhost://UsersAI/ba287e12925d9408db0f24e3",
            "stored Agent root equals the hand-computed literal"
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_record_round_trips_in_auth_state() {
        let data_dir = tempfile::tempdir().unwrap();
        let now = now_ts();
        upsert_principal_for_binding(
            data_dir.path(),
            ProofBinding::evm_account(1, &format!("0x{}", "ab".repeat(20)), now),
            now,
        )
        .unwrap();
        store_test_human_principal(data_dir.path(), "person:local:owner");
        let agent = test_agent_record(TEST_AGENT_ID);
        insert_principal_into_auth_file(data_dir.path(), &agent);
        let loaded = load_auth_state(data_dir.path()).unwrap();
        let stored = loaded
            .principals
            .iter()
            .find(|principal| principal.principal_id == TEST_AGENT_ID)
            .unwrap();
        assert_eq!(
            serde_json::to_vec(stored).unwrap(),
            serde_json::to_vec(&agent).unwrap(),
            "agent fields round trip byte for byte"
        );
        mutate_auth_state(data_dir.path(), |_state| Ok(())).unwrap();
        let again = load_auth_state(data_dir.path()).unwrap();
        let restored = again
            .principals
            .iter()
            .find(|principal| principal.principal_id == TEST_AGENT_ID)
            .unwrap();
        assert_eq!(
            serde_json::to_vec(restored).unwrap(),
            serde_json::to_vec(&agent).unwrap(),
            "agent fields round trip byte for byte"
        );
    }

    /// A malformed record keeps the JSON value it was loaded as, including an
    /// unknown field. A save that renames the owner leaves that value equal.
    #[cfg(unix)]
    #[test]
    fn quarantined_record_keeps_the_json_value_it_was_loaded_as() {
        let data_dir = tempfile::tempdir().unwrap();
        let person = store_test_human_principal(data_dir.path(), "person:local:kept-owner");
        let mut agent = test_agent_record(TEST_AGENT_ID);
        agent.owner = Some(person.principal_id.clone());
        agent.request_id = Some("  ".to_string());
        insert_principal_into_auth_file(data_dir.path(), &agent);
        let path = auth_state_path(data_dir.path()).unwrap();
        let mut value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let entry = value["principals"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|item| item["principal_id"] == TEST_AGENT_ID)
            .unwrap();
        entry["kept_field"] = serde_json::json!({"n": 1, "s": "kept"});
        let planted = entry.clone();
        write_auth_state_value(data_dir.path(), &value);
        let loaded = load_auth_state(data_dir.path()).unwrap();
        assert_eq!(
            quarantine_reason(&loaded, TEST_AGENT_ID),
            Some("agent admission request id missing")
        );
        assert_eq!(
            loaded.quarantined_raw.as_slice(),
            std::slice::from_ref(&planted)
        );
        mutate_auth_state(data_dir.path(), |state| {
            state
                .principals
                .iter_mut()
                .find(|record| record.principal_id == person.principal_id)
                .unwrap()
                .display_name = "Renamed owner".to_string();
            Ok(())
        })
        .unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let principals = saved["principals"].as_array().unwrap();
        let saved_agent = principals
            .iter()
            .find(|item| item["principal_id"] == TEST_AGENT_ID)
            .unwrap();
        assert_eq!(saved_agent, &planted);
        assert_eq!(
            principals
                .iter()
                .find(|item| item["principal_id"] == person.principal_id)
                .unwrap()["display_name"],
            "Renamed owner"
        );
    }

    #[cfg(unix)]
    fn install_older_device_key(data_dir: &Path) {
        let identity = data_dir.join("identity");
        std::fs::create_dir_all(&identity).unwrap();
        let path = identity.join("device.key");
        std::fs::write(&path, [0x42u8; 32]).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&identity, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        elastos_identity::load_or_create_did(data_dir).unwrap();
    }

    #[cfg(unix)]
    fn person_record_bytes(state: &AuthState) -> Vec<Vec<u8>> {
        state
            .principals
            .iter()
            .filter(|record| record.kind == PrincipalKind::Human)
            .map(|record| serde_json::to_vec(record).unwrap())
            .collect()
    }

    #[cfg(unix)]
    #[test]
    fn populated_older_auth_state_round_trips_person_records() {
        let data_dir = tempfile::tempdir().unwrap();
        install_older_device_key(data_dir.path());
        let fixture = include_bytes!("../fixtures/auth-state-populated.json");
        let stored: AuthState = serde_json::from_slice(fixture).unwrap();
        let expected = person_record_bytes(&stored);
        assert!(!expected.is_empty());
        assert!(!stored.sessions.is_empty());
        assert!(!stored.audit.is_empty());
        assert!(stored.audit_chain_state.is_some());
        let path = auth_state_path(data_dir.path()).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, fixture).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let loaded = load_auth_state(data_dir.path()).unwrap();
        assert_eq!(person_record_bytes(&loaded), expected);
        save_auth_state(data_dir.path(), &loaded, None).unwrap();
        let reloaded = load_auth_state(data_dir.path()).unwrap();
        assert_eq!(person_record_bytes(&reloaded), expected);
    }

    #[cfg(unix)]
    #[test]
    fn auth_state_without_agent_records_is_unchanged() {
        const FIXTURE: &[u8] = include_bytes!("../fixtures/auth-state-no-agent.json");
        let data_dir = tempfile::tempdir().unwrap();
        let path = auth_state_path(data_dir.path()).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, FIXTURE).unwrap();
        let loaded = load_auth_state(data_dir.path()).unwrap();
        assert!(loaded.principals.is_empty());
        assert_eq!(
            serde_json::to_vec_pretty(&loaded).unwrap(),
            FIXTURE,
            "auth state with no agent records is unchanged"
        );
        assert_eq!(
            serde_json::to_vec_pretty(&AuthState::default()).unwrap(),
            FIXTURE,
            "auth state with no agent records is unchanged"
        );
        let human_dir = tempfile::tempdir().unwrap();
        let human = store_test_human_principal(human_dir.path(), "person:local:plain");
        let value = serde_json::to_value(&human).unwrap();
        assert!(
            value.get("owner").is_none(),
            "a person record omits agent fields"
        );
        assert!(
            value.get("request_id").is_none()
                && value.get("agent_host_package").is_none()
                && value.get("retired_at").is_none(),
            "a person record omits agent fields"
        );
        assert!(
            value.get("version").is_none(),
            "a person record omits version"
        );
    }

    #[cfg(unix)]
    fn passkey_credential() -> elastos_identity::StoredCredential {
        elastos_identity::StoredCredential {
            credential_id: "credential-1".to_string(),
            public_key: "public-key".to_string(),
            sign_count: 1,
            rp_id: "elastos.elacitylabs.com".to_string(),
        }
    }

    #[cfg(unix)]
    fn sign_in_passkey(data_dir: &std::path::Path) -> anyhow::Result<AuthSessionGrantV1> {
        let credential = passkey_credential();
        grant_passkey_session(
            data_dir,
            PasskeySessionRequest {
                credential: &credential,
                origin: "https://elastos.elacitylabs.com",
                user_verified: true,
                display_name: None,
                profile_display_name: None,
                reason: "agent admission guard",
                purpose: PasskeySessionPurpose::SignIn,
            },
        )
    }

    #[cfg(unix)]
    fn seeded_passkey_agent(role: RuntimePrincipalRole) -> tempfile::TempDir {
        let data_dir = tempfile::tempdir().unwrap();
        let now = now_ts();
        let person = upsert_principal_for_binding_as(
            data_dir.path(),
            passkey_binding(1, now, now),
            "person:local:signer".to_string(),
            now,
        )
        .unwrap();
        admit_passkey_principal_as_agent(
            data_dir.path(),
            &person.principal_id,
            TEST_AGENT_ID,
            role,
        );
        data_dir
    }

    #[cfg(unix)]
    fn assert_auth_change_refused(
        data_dir: &std::path::Path,
        before: &[u8],
        error: anyhow::Error,
        label: &str,
    ) {
        assert!(
            error
                .to_string()
                .contains("agent admission record change refused"),
            "{label}"
        );
        assert_eq!(auth_state_file_bytes(data_dir), before, "{label}");
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_a_save_over_an_unreadable_auth_state() {
        // A missing file is still the first run: the human store creates it.
        let first = tempfile::tempdir().unwrap();
        assert!(!auth_state_path(first.path()).unwrap().exists());
        store_test_human_principal(first.path(), "person:local:first");
        assert!(auth_state_path(first.path()).unwrap().exists());

        let data_dir = tempfile::tempdir().unwrap();
        let human = store_test_human_principal(data_dir.path(), "person:local:plain");
        let mut loaded = load_auth_state(data_dir.path()).unwrap();
        assert_eq!(loaded.principals[0].principal_id, human.principal_id);
        loaded.principals[0].display_name = "Renamed".to_string();
        let path = auth_state_path(data_dir.path()).unwrap();
        std::fs::write(&path, b"not-json").unwrap();
        invalidate_verified_auth_state_cache(data_dir.path());
        let error = save_auth_state(data_dir.path(), &loaded, None)
            .expect_err("a save over an unreadable auth state was refused");
        let text = error.to_string();
        assert!(
            text.starts_with("auth state save refused:")
                && text.contains("auth-state.json")
                && text.contains("could not be parsed"),
            "auth state save refused: the file is named: {text}"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            b"not-json",
            "a save over an unreadable auth state wrote nothing"
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_kind_agent_without_the_binding() {
        let data_dir = person_file_with_agent();
        let before = auth_state_file_bytes(data_dir.path());
        let error = mutate_auth_state(data_dir.path(), |state| {
            let person = state
                .principals
                .iter_mut()
                .find(|record| {
                    record.kind == PrincipalKind::Human && !is_agent_admission_record(record)
                })
                .unwrap();
            person.kind = PrincipalKind::Agent;
            Ok(())
        })
        .expect_err("kind Agent without the AgentAdmission binding was refused");
        assert!(
            error.to_string().contains("agent kind binding mismatch"),
            "{error}"
        );
        assert_eq!(auth_state_file_bytes(data_dir.path()), before);
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_the_binding_without_kind_agent() {
        let data_dir = person_file_with_agent();
        let before = auth_state_file_bytes(data_dir.path());
        let error = mutate_auth_state(data_dir.path(), |state| {
            let person = state
                .principals
                .iter_mut()
                .find(|record| {
                    record.kind == PrincipalKind::Human && !is_agent_admission_record(record)
                })
                .unwrap();
            let binding =
                ProofBinding::agent_admission("agent:v2:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", 5);
            person.proof_binding_id = binding.id();
            person.proof_binding = binding;
            Ok(())
        })
        .expect_err("the AgentAdmission binding without kind Agent was refused");
        assert!(
            error.to_string().contains("agent admission kind invalid"),
            "{error}"
        );
        assert_eq!(auth_state_file_bytes(data_dir.path()), before);
    }

    #[cfg(unix)]
    fn every_agent_permit() -> [Option<AgentAdmissionOperation>; 6] {
        [
            None,
            Some(AgentAdmissionOperation::Create),
            Some(AgentAdmissionOperation::DisplayName),
            Some(AgentAdmissionOperation::Retire),
            Some(AgentAdmissionOperation::PackageMove),
            Some(AgentAdmissionOperation::OwnerKeyRewrap),
        ]
    }

    #[cfg(unix)]
    fn bare_protection(
        principal_id: &str,
        root: &str,
        updated_at: u64,
    ) -> PrincipalRootProtectionV1 {
        PrincipalRootProtectionV1 {
            schema: elastos_runtime::auth::PRINCIPAL_ROOT_PROTECTION_SCHEMA.to_string(),
            principal_id: principal_id.to_string(),
            localhost_root: root.to_string(),
            data_key_id: "key-r7".to_string(),
            crypto: elastos_runtime::auth::PrincipalRootCryptoProfileV1::default(),
            protectors: Vec::new(),
            created_at: 1,
            updated_at,
        }
    }

    #[cfg(unix)]
    fn human_person_id_and_root(state: &AuthState) -> (String, String) {
        let human = state
            .principals
            .iter()
            .find(|record| record.kind == PrincipalKind::Human)
            .unwrap();
        (human.principal_id.clone(), human.localhost_root.clone())
    }

    #[cfg(unix)]
    fn owner_root_in_sign_in_file_protection(
        principal_id: &str,
        root: &str,
    ) -> PrincipalRootProtectionV1 {
        let mut protection = bare_protection(principal_id, root, 1);
        protection
            .protectors
            .push(elastos_runtime::auth::PrincipalRootProtectorV1 {
                protector_id: "protector:owner-root:r8".to_string(),
                kind: PrincipalRootProtectorKind::OwnerRoot,
                label: "Owner root".to_string(),
                subject: None,
                created_at: 1,
                verified_at: None,
                envelope: None,
                archive: None,
                profile_coverage: None,
            });
        protection
    }

    #[cfg(unix)]
    fn bare_session(principal_id: &str, session_id: &str) -> StoredAuthSession {
        let now = now_ts();
        StoredAuthSession {
            grant: AuthSessionGrantV1 {
                schema: AuthSessionGrantV1::SCHEMA.to_string(),
                principal_did: None,
                grant_id: format!("grant:{session_id}"),
                session_id: session_id.to_string(),
                principal_id: principal_id.to_string(),
                proof_binding_id: "proof:r7".to_string(),
                issued_at: now,
                expires_at: now.saturating_add(600),
                apps: vec!["home".to_string()],
            },
            revoked_at: None,
        }
    }

    #[cfg(unix)]
    fn agent_root_in(state: &AuthState) -> String {
        state
            .principals
            .iter()
            .find(|record| record.principal_id == TEST_AGENT_ID)
            .unwrap()
            .localhost_root
            .clone()
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_an_added_agent_root_protection() {
        for permit in every_agent_permit() {
            let data_dir = person_file_with_agent();
            let before = auth_state_file_bytes(data_dir.path());
            let mut state = load_auth_state(data_dir.path()).unwrap();
            let root = agent_root_in(&state);
            state
                .principal_root_protections
                .push(bare_protection(TEST_AGENT_ID, &root, 1));
            let error = save_auth_state_allowing(data_dir.path(), &state, None, permit)
                .expect_err("an added agent root protection was refused");
            assert!(
                error.to_string().contains("agent root protection added"),
                "{permit:?}: {error}"
            );
            assert_eq!(auth_state_file_bytes(data_dir.path()), before, "{permit:?}");
        }
        let data_dir = person_file_with_agent();
        let mut state = load_auth_state(data_dir.path()).unwrap();
        let human = state
            .principals
            .iter()
            .find(|record| record.kind == PrincipalKind::Human)
            .unwrap();
        let (id, root) = (human.principal_id.clone(), human.localhost_root.clone());
        state
            .principal_root_protections
            .push(bare_protection(&id, &root, 1));
        save_auth_state(data_dir.path(), &state, None)
            .expect("a person root protection still saves");
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_a_protection_for_an_agent_id_under_a_non_agent_root() {
        for permit in every_agent_permit() {
            let data_dir = person_file_with_agent();
            let before = auth_state_file_bytes(data_dir.path());
            let mut state = load_auth_state(data_dir.path()).unwrap();
            let human_root = state
                .principals
                .iter()
                .find(|record| record.principal_id == valid_agent::OWNER_ID)
                .unwrap()
                .localhost_root
                .clone();
            let agent_root = agent_root_in(&state);
            assert_eq!(
                human_root, "localhost://Users/573918759285b7c3f6986149",
                "{permit:?}"
            );
            assert_eq!(
                agent_root, "localhost://UsersAI/ba287e12925d9408db0f24e3",
                "{permit:?}"
            );
            state
                .principal_root_protections
                .push(bare_protection(TEST_AGENT_ID, &human_root, 1));
            let error = save_auth_state_allowing(data_dir.path(), &state, None, permit)
                .expect_err("a protection for an agent id under a non-agent root was refused");
            let expected = match permit {
                None => "agent admission protection change refused: agent root protection added (5 named operations exist and none is authorized)",
                Some(AgentAdmissionOperation::Create) => "agent admission protection change refused: agent root protection added (permit create is not an operation yet (5 named))",
                Some(AgentAdmissionOperation::DisplayName) => "agent admission protection change refused: agent root protection added (permit display-name change is not an operation yet (5 named))",
                Some(AgentAdmissionOperation::Retire) => "agent admission protection change refused: agent root protection added (permit retire is not an operation yet (5 named))",
                Some(AgentAdmissionOperation::PackageMove) => "agent admission protection change refused: agent root protection added (permit package move is not an operation yet (5 named))",
                Some(AgentAdmissionOperation::OwnerKeyRewrap) => "agent admission protection change refused: agent root protection added (permit owner-key re-wrap is not an operation yet (5 named))",
            };
            assert_eq!(error.to_string(), expected, "{permit:?}");
            assert_eq!(auth_state_file_bytes(data_dir.path()), before, "{permit:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_a_changed_agent_root_protection() {
        for permit in every_agent_permit() {
            let data_dir = person_file_with_agent();
            let root = agent_root_in(&load_auth_state(data_dir.path()).unwrap());
            store_test_principal_root_protection_for(data_dir.path(), TEST_AGENT_ID, &root);
            let before = auth_state_file_bytes(data_dir.path());
            let mut state = load_auth_state(data_dir.path()).unwrap();
            let protection = state
                .principal_root_protections
                .iter_mut()
                .find(|stored| stored.localhost_root == root)
                .unwrap();
            protection.updated_at = protection.updated_at.saturating_add(1);
            let error = save_auth_state_allowing(data_dir.path(), &state, None, permit)
                .expect_err("a changed agent root protection was refused");
            assert!(
                error.to_string().contains("agent root protection changed"),
                "{permit:?}: {error}"
            );
            assert_eq!(auth_state_file_bytes(data_dir.path()), before, "{permit:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_a_removed_agent_root_protection() {
        for permit in every_agent_permit() {
            let data_dir = person_file_with_agent();
            let root = agent_root_in(&load_auth_state(data_dir.path()).unwrap());
            store_test_principal_root_protection_for(data_dir.path(), TEST_AGENT_ID, &root);
            let before = auth_state_file_bytes(data_dir.path());
            let mut state = load_auth_state(data_dir.path()).unwrap();
            let removed = state
                .principal_root_protections
                .iter()
                .any(|stored| stored.localhost_root == root);
            assert!(removed, "the planted agent root protection is in the save");
            state
                .principal_root_protections
                .retain(|stored| stored.localhost_root != root);
            let error = save_auth_state_allowing(data_dir.path(), &state, None, permit)
                .expect_err("a removed agent root protection was refused");
            assert!(
                error.to_string().contains("agent root protection removed"),
                "{permit:?}: {error}"
            );
            assert_eq!(auth_state_file_bytes(data_dir.path()), before, "{permit:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn save_refuses_an_added_owner_root_protection() {
        let data_dir = person_file_with_agent();
        let before = auth_state_file_bytes(data_dir.path());
        let mut state = load_auth_state(data_dir.path()).unwrap();
        let (id, root) = human_person_id_and_root(&state);
        state
            .principal_root_protections
            .push(owner_root_in_sign_in_file_protection(&id, &root));
        let error = save_auth_state(data_dir.path(), &state, None)
            .expect_err("an added owner-root protection was refused");
        assert!(
            error.downcast_ref::<OwnerRootInSignInFile>().is_some(),
            "{error}"
        );
        assert_eq!(error.to_string(), OWNER_ROOT_IN_SIGN_IN_FILE, "{error}");
        assert_eq!(auth_state_file_bytes(data_dir.path()), before);
    }

    #[cfg(unix)]
    #[test]
    fn save_refuses_a_changed_owner_root_protection() {
        let data_dir = person_file_with_agent();
        let state = load_auth_state(data_dir.path()).unwrap();
        let (id, root) = human_person_id_and_root(&state);
        store_test_principal_root_protection_for(data_dir.path(), &id, &root);
        let before = auth_state_file_bytes(data_dir.path());
        let mut state = load_auth_state(data_dir.path()).unwrap();
        let protection = state
            .principal_root_protections
            .iter_mut()
            .find(|stored| stored.principal_id == id && stored.localhost_root == root)
            .unwrap();
        protection.protectors[0].kind = PrincipalRootProtectorKind::OwnerRoot;
        let error = save_auth_state(data_dir.path(), &state, None)
            .expect_err("a changed owner-root protection was refused");
        assert!(
            error.downcast_ref::<OwnerRootInSignInFile>().is_some(),
            "{error}"
        );
        assert_eq!(error.to_string(), OWNER_ROOT_IN_SIGN_IN_FILE, "{error}");
        assert_eq!(auth_state_file_bytes(data_dir.path()), before);
    }

    #[cfg(unix)]
    #[test]
    fn save_keeps_an_unchanged_owner_root_protection() {
        let data_dir = person_file_with_agent();
        let state = load_auth_state(data_dir.path()).unwrap();
        let (id, root) = human_person_id_and_root(&state);
        plant_principal_root_protection(
            data_dir.path(),
            &owner_root_in_sign_in_file_protection(&id, &root),
        );
        let before = auth_state_file_bytes(data_dir.path());
        let mut state = load_auth_state(data_dir.path()).unwrap();
        state
            .principals
            .iter_mut()
            .find(|record| record.kind == PrincipalKind::Human)
            .unwrap()
            .display_name = "Renamed".to_string();
        save_auth_state(data_dir.path(), &state, None)
            .expect("a save with an unchanged owner-root entry succeeds");
        assert_ne!(auth_state_file_bytes(data_dir.path()), before);
        let saved = load_auth_state(data_dir.path()).unwrap();
        assert!(saved.principal_root_protections.iter().any(|stored| {
            stored
                .protectors
                .iter()
                .any(|protector| protector.kind == PrincipalRootProtectorKind::OwnerRoot)
        }));
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_an_added_agent_session() {
        for permit in every_agent_permit() {
            let data_dir = person_file_with_agent();
            let before = auth_state_file_bytes(data_dir.path());
            let mut state = load_auth_state(data_dir.path()).unwrap();
            state
                .sessions
                .push(bare_session(TEST_AGENT_ID, "auth:r7-agent"));
            let error = save_auth_state_allowing(data_dir.path(), &state, None, permit)
                .expect_err("an added agent session was refused");
            assert!(
                error.to_string().contains("agent session added"),
                "{permit:?}: {error}"
            );
            assert_eq!(auth_state_file_bytes(data_dir.path()), before, "{permit:?}");
        }
        let data_dir = person_file_with_agent();
        let mut state = load_auth_state(data_dir.path()).unwrap();
        let human = state
            .principals
            .iter()
            .find(|record| record.kind == PrincipalKind::Human)
            .unwrap()
            .principal_id
            .clone();
        state.sessions.push(bare_session(&human, "auth:r7-person"));
        save_auth_state(data_dir.path(), &state, None).expect("a person session still saves");
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_passkey_sign_in_refuses_to_change_the_record() {
        let data_dir = seeded_passkey_agent(RuntimePrincipalRole::Guest);
        let before = auth_state_file_bytes(data_dir.path());
        let error = sign_in_passkey(data_dir.path())
            .expect_err("passkey sign-in refused to change the agent admission record");
        assert!(
            error.to_string().contains("quarantined agent record"),
            "{error}"
        );
        assert_eq!(auth_state_file_bytes(data_dir.path()), before);
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_account_upsert_refuses_to_change_the_record() {
        let data_dir = seeded_passkey_agent(RuntimePrincipalRole::Guest);
        let before = auth_state_file_bytes(data_dir.path());
        let now = now_ts();
        let error = upsert_principal_for_binding_as(
            data_dir.path(),
            passkey_binding(1, now, now),
            "person:local:upsert-changed".to_string(),
            now,
        )
        .expect_err("account upsert refused to change the agent admission record");
        assert_auth_change_refused(
            data_dir.path(),
            &before,
            error,
            "account upsert refused to change the agent admission record",
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_recovered_root_reassignment_refuses_to_change_the_record() {
        let data_dir = tempfile::tempdir().unwrap();
        let (mut reassignment, current, _) = recovered_root_reassignment_fixture(data_dir.path());
        admit_passkey_principal_as_agent(
            data_dir.path(),
            &current.principal_id,
            TEST_AGENT_ID,
            RuntimePrincipalRole::Admin,
        );
        // The request and its session name the record as it is now, so only the
        // save can refuse the change.
        let root = principal_kind_localhost_root(TEST_AGENT_ID, PrincipalKind::Agent);
        reassignment.expected_principal_id = TEST_AGENT_ID.to_string();
        reassignment.expected_localhost_root = root;
        reassignment.expected_role = RuntimePrincipalRole::Admin;
        let path = auth_state_path(data_dir.path()).unwrap();
        let mut value: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for stored in value["sessions"].as_array_mut().unwrap() {
            stored["grant"]["principal_id"] = serde_json::json!(TEST_AGENT_ID);
        }
        write_auth_state_value(data_dir.path(), &value);
        let before = auth_state_file_bytes(data_dir.path());
        let error = commit_recovered_root_reassignment_for_test(data_dir.path(), reassignment)
            .expect_err("recovered root reassignment refused to change the agent admission record");
        assert_auth_change_refused(
            data_dir.path(),
            &before,
            error,
            "recovered root reassignment refused to change the agent admission record",
        );
    }

    #[cfg(unix)]
    fn person_file_with_agent() -> tempfile::TempDir {
        let data_dir = tempfile::tempdir().unwrap();
        let now = now_ts();
        upsert_principal_for_binding(
            data_dir.path(),
            ProofBinding::evm_account(1, &format!("0x{}", "ab".repeat(20)), now),
            now,
        )
        .unwrap();
        insert_test_agent(data_dir.path());
        data_dir
    }

    #[cfg(unix)]
    fn refuse_agent_field_edit(label: &str, reason: &str, edit: impl FnOnce(&mut PrincipalRecord)) {
        let data_dir = person_file_with_agent();
        let before = auth_state_file_bytes(data_dir.path());
        let error = mutate_auth_state(data_dir.path(), |state| {
            let stored = state
                .principals
                .iter_mut()
                .find(|principal| principal.principal_id == TEST_AGENT_ID)
                .unwrap();
            edit(stored);
            Ok(())
        })
        .expect_err(label);
        assert!(error.to_string().contains(reason), "{label}");
        assert_eq!(auth_state_file_bytes(data_dir.path()), before, "{label}");
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_an_owner_change() {
        refuse_agent_field_edit(
            "owner field change was refused",
            "agent admission owner change",
            |record| record.owner = Some("person:local:other".to_string()),
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_a_binding_change() {
        refuse_agent_field_edit(
            "binding subject change was refused",
            "agent admission binding change",
            |record| {
                record.proof_binding.subject =
                    "agent:v2:ffffffffffffffffffffffffffffffff".to_string();
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_a_root_change() {
        refuse_agent_field_edit(
            "root field change was refused",
            "agent admission root change",
            |record| {
                record.localhost_root = "localhost://UsersAI/000000000000000000000000".to_string()
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_a_kind_change() {
        refuse_agent_field_edit(
            "kind field change was refused",
            "agent admission kind change",
            |record| record.kind = PrincipalKind::Human,
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_a_version_change() {
        assert_eq!(
            test_agent_record(TEST_AGENT_ID).version,
            PRINCIPAL_RECORD_VERSION
        );
        refuse_agent_field_edit(
            "version field change was refused",
            "agent admission version change",
            |record| record.version = record.version.saturating_add(1),
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_an_id_change() {
        refuse_agent_field_edit(
            "id field change was refused",
            "agent admission id change",
            |record| record.principal_id = "agent:v2:ffffffffffffffffffffffffffffffff".to_string(),
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_a_new_record() {
        let data_dir = tempfile::tempdir().unwrap();
        let error = mutate_auth_state(data_dir.path(), |state| {
            state.principals.push(test_agent_record(TEST_AGENT_ID));
            Ok(())
        })
        .expect_err("new agent admission record was refused");
        assert!(
            error.to_string().contains("new agent admission record"),
            "new agent admission record was refused"
        );
        assert!(
            !auth_state_path(data_dir.path()).unwrap().exists(),
            "new agent admission record was refused"
        );
    }

    #[cfg(unix)]
    fn assert_invalid_agent_refused(reason: &str, edit: impl FnOnce(&mut PrincipalRecord)) {
        let data_dir = tempfile::tempdir().unwrap();
        store_test_human_principal(data_dir.path(), "person:local:owner");
        let mut agent = test_agent_record(TEST_AGENT_ID);
        edit(&mut agent);
        insert_principal_into_auth_file(data_dir.path(), &agent);
        let before = auth_state_file_bytes(data_dir.path());
        let loaded = load_auth_state(data_dir.path()).expect(reason);
        assert_eq!(
            quarantine_reason(&loaded, &agent.principal_id),
            Some(reason),
            "{reason} on load"
        );
        let stored = loaded
            .principals
            .iter()
            .find(|principal| principal.principal_id == agent.principal_id)
            .unwrap();
        assert_eq!(
            serde_json::to_vec(stored).unwrap(),
            serde_json::to_vec(&agent).unwrap(),
            "{reason} on load"
        );
        let mut changed = loaded;
        changed
            .principals
            .iter_mut()
            .find(|principal| principal.principal_id == agent.principal_id)
            .unwrap()
            .display_name = "Changed".to_string();
        let saved = save_auth_state(data_dir.path(), &changed, None);
        let saved_text = saved
            .as_ref()
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
        assert!(
            saved_text.contains(reason),
            "{reason} on save: {saved_text}"
        );
        assert_eq!(
            auth_state_file_bytes(data_dir.path()),
            before,
            "{reason} on save"
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_subject_must_equal_the_principal_id() {
        assert_invalid_agent_refused("agent admission subject mismatch", |agent| {
            agent.proof_binding.subject = "agent:v2:ffffffffffffffffffffffffffffffff".to_string();
        });
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_record_shape_is_refused_on_save_and_load() {
        assert_invalid_agent_refused("agent admission kind invalid", |agent| {
            agent.kind = PrincipalKind::Human;
        });
        assert_invalid_agent_refused("agent admission id invalid", |agent| {
            agent.principal_id = "person:local:not-agent".to_string();
            agent.proof_binding.subject = agent.principal_id.clone();
            agent.localhost_root =
                principal_kind_localhost_root(&agent.principal_id, PrincipalKind::Agent);
        });
        assert_invalid_agent_refused("agent admission root mismatch", |agent| {
            agent.localhost_root = "localhost://UsersAI/000000000000000000000000".to_string();
        });
        assert_invalid_agent_refused("agent admission owner missing", |agent| {
            agent.owner = Some("person:local:missing".to_string());
        });
        assert_invalid_agent_refused("agent admission request id missing", |agent| {
            agent.request_id = Some("  ".to_string());
        });
        assert_invalid_agent_refused("agent admission package name missing", |agent| {
            agent.agent_host_package = Some(AgentHostPackage {
                name: String::new(),
                registry_cid: "bafyrecord".to_string(),
                bundle_cid: "bafyrecordbytes".to_string(),
            });
        });
        assert_invalid_agent_refused("agent admission package cid missing", |agent| {
            agent.agent_host_package = Some(AgentHostPackage {
                name: "agent-host".to_string(),
                registry_cid: String::new(),
                bundle_cid: "bafyrecordbytes".to_string(),
            });
        });
        assert_invalid_agent_refused("agent admission binding id mismatch", |agent| {
            agent.proof_binding_id = "agent-admission:v2:not-derived".to_string();
        });
    }

    #[cfg(unix)]
    #[test]
    fn agent_kind_binding_cross_check_is_refused_on_save_and_load() {
        assert_invalid_agent_refused("agent kind binding mismatch", |agent| {
            agent.proof_binding =
                ProofBinding::evm_account(1, &format!("0x{}", "cd".repeat(20)), 5);
            agent.proof_binding_id = agent.proof_binding.id();
        });
    }

    #[cfg(unix)]
    #[test]
    fn quarantined_agent_record_lets_the_owner_sign_in() {
        for case in 0..MALFORMED_AGENT_CASES {
            let data_dir = tempfile::tempdir().unwrap();
            let now = now_ts();
            let person = upsert_principal_for_binding_as(
                data_dir.path(),
                passkey_binding(1, now, now),
                "person:local:signer".to_string(),
                now,
            )
            .unwrap();
            let mut agent = test_agent_record(TEST_AGENT_ID);
            agent.owner = Some(person.principal_id.clone());
            let reason = edit_malformed_agent(&mut agent, case);
            let planted = serde_json::to_vec(&agent).unwrap();
            insert_principal_into_auth_file(data_dir.path(), &agent);
            let loaded = load_auth_state(data_dir.path()).expect(reason);
            assert_eq!(
                quarantine_reason(&loaded, &agent.principal_id),
                Some(reason),
                "{reason}"
            );
            let grant = sign_in_passkey(data_dir.path()).expect(reason);
            assert_eq!(grant.principal_id, person.principal_id, "{reason}");
            let root_error =
                principal_stored_localhost_root(Some(data_dir.path()), &agent.principal_id)
                    .unwrap_err();
            assert!(
                root_error.contains("quarantined agent record"),
                "{reason}: {root_error}"
            );
            let resolve_error = ResolvedPrincipalRoot::resolve(
                data_dir.path(),
                data_dir.path(),
                &agent.principal_id,
            )
            .unwrap_err()
            .to_string();
            assert!(
                resolve_error.contains("quarantined agent record"),
                "{reason}: {resolve_error}"
            );
            let uri = format!("{}/notes.md", agent.localhost_root);
            let read_error = read_principal_root_object(
                data_dir.path(),
                &agent.principal_id,
                &agent.localhost_root,
                &uri,
                data_dir.path(),
            )
            .unwrap_err()
            .to_string();
            assert!(
                read_error.contains("quarantined agent record"),
                "{reason}: {read_error}"
            );
            let write_error = write_principal_root_object(
                data_dir.path(),
                &agent.principal_id,
                &agent.localhost_root,
                &uri,
                data_dir.path(),
                b"no",
            )
            .unwrap_err()
            .to_string();
            assert!(
                write_error.contains("quarantined agent record"),
                "{reason}: {write_error}"
            );
            let mut named = grant.clone();
            named.principal_id = agent.principal_id.clone();
            named.session_id = format!("auth:quarantine:{case}");
            let session_error = store_session_grant(data_dir.path(), named)
                .expect_err(reason)
                .to_string();
            assert!(
                session_error.contains("quarantined agent record"),
                "{reason}: {session_error}"
            );
            mutate_auth_state(data_dir.path(), |state| {
                state
                    .principals
                    .iter_mut()
                    .find(|principal| principal.principal_id == person.principal_id)
                    .unwrap()
                    .display_name = "Owner renamed".to_string();
                Ok(())
            })
            .expect(reason);
            let stored = load_auth_state(data_dir.path())
                .unwrap()
                .principals
                .into_iter()
                .find(|principal| principal.principal_id == agent.principal_id)
                .expect(reason);
            assert_eq!(serde_json::to_vec(&stored).unwrap(), planted, "{reason}");
        }
    }

    #[cfg(unix)]
    fn refuse_duplicate_agent_records(
        label: &str,
        reason: &str,
        edit: impl FnOnce(&mut Vec<PrincipalRecord>),
    ) {
        let data_dir = person_file_with_agent();
        let before = auth_state_file_bytes(data_dir.path());
        let error = mutate_auth_state(data_dir.path(), |state| {
            edit(&mut state.principals);
            Ok(())
        })
        .expect_err(label);
        assert!(error.to_string().contains(reason), "{label}: {error}");
        assert_eq!(auth_state_file_bytes(data_dir.path()), before, "{label}");
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_a_duplicate_binding_id() {
        refuse_duplicate_agent_records(
            "duplicate binding id was refused",
            "duplicate proof binding id",
            |principals| {
                let original = principals
                    .iter()
                    .find(|record| record.principal_id == TEST_AGENT_ID)
                    .unwrap()
                    .clone();
                let mut copy = original;
                copy.principal_id = "agent:v2:ffffffffffffffffffffffffffffffff".to_string();
                copy.owner = Some("person:local:other".to_string());
                copy.localhost_root = "localhost://UsersAI/ffffffffffffffffffffffff".to_string();
                principals.push(copy);
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_a_duplicate_principal_id() {
        refuse_duplicate_agent_records(
            "duplicate principal id was refused",
            "duplicate principal id",
            |principals| {
                let principal_id = principals
                    .iter()
                    .find(|record| record.principal_id == TEST_AGENT_ID)
                    .unwrap()
                    .principal_id
                    .clone();
                let mut copy = test_agent_record("agent:v2:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
                copy.principal_id = principal_id;
                copy.localhost_root = "localhost://UsersAI/000000000000000000000000".to_string();
                principals.push(copy);
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_a_duplicate_root() {
        refuse_duplicate_agent_records(
            "duplicate agent root was refused",
            "duplicate agent admission root",
            |principals| {
                let root = principals
                    .iter()
                    .find(|record| record.principal_id == TEST_AGENT_ID)
                    .unwrap()
                    .localhost_root
                    .clone();
                let mut copy = test_agent_record("agent:v2:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
                copy.localhost_root = root;
                principals.push(copy);
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_a_duplicate_binding_id_in_either_order() {
        refuse_duplicate_agent_records(
            "duplicate binding id was refused ahead of the original",
            "duplicate proof binding id",
            |principals| {
                let index = principals
                    .iter()
                    .position(|record| record.principal_id == TEST_AGENT_ID)
                    .unwrap();
                let original = principals.remove(index);
                let mut changed = original.clone();
                changed.owner = Some("person:local:other".to_string());
                principals.insert(0, changed);
                principals.push(original);
            },
        );
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_refuses_every_named_operation() {
        for permit in [
            AgentAdmissionOperation::Create,
            AgentAdmissionOperation::DisplayName,
            AgentAdmissionOperation::Retire,
            AgentAdmissionOperation::PackageMove,
            AgentAdmissionOperation::OwnerKeyRewrap,
        ] {
            let data_dir = tempfile::tempdir().unwrap();
            let mut state = AuthState::default();
            state.principals.push(test_agent_record(TEST_AGENT_ID));
            let error = save_auth_state_allowing(data_dir.path(), &state, None, Some(permit))
                .expect_err("named agent admission operation was refused");
            assert!(
                error
                    .to_string()
                    .contains("agent admission record change refused"),
                "named agent admission operation was refused"
            );
            assert!(
                !auth_state_path(data_dir.path()).unwrap().exists(),
                "named agent admission operation was refused"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_control_passkey_sign_in_of_a_person_succeeds() {
        let data_dir = tempfile::tempdir().unwrap();
        let now = now_ts();
        upsert_principal_for_binding_as(
            data_dir.path(),
            passkey_binding(1, now, now),
            "person:local:signer".to_string(),
            now,
        )
        .unwrap();
        insert_test_agent(data_dir.path());
        sign_in_passkey(data_dir.path()).expect("passkey sign-in of a person succeeds");
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_control_account_upsert_of_a_person_succeeds() {
        let data_dir = person_file_with_agent();
        let now = now_ts();
        upsert_principal_for_binding(
            data_dir.path(),
            ProofBinding::evm_account(1, &format!("0x{}", "cd".repeat(20)), now),
            now,
        )
        .expect("account upsert of a person succeeds");
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_control_person_mutation_succeeds() {
        let data_dir = person_file_with_agent();
        mutate_auth_state(data_dir.path(), |state| {
            let person = state
                .principals
                .iter_mut()
                .find(|principal| principal.kind == PrincipalKind::Human)
                .unwrap();
            person.display_name = "Renamed".to_string();
            Ok(())
        })
        .expect("a person record mutation succeeds");
    }

    #[cfg(unix)]
    #[test]
    fn agent_admission_guard_control_reassignment_of_a_person_succeeds() {
        let data_dir = tempfile::tempdir().unwrap();
        let (reassignment, _, _) = recovered_root_reassignment_fixture(data_dir.path());
        insert_test_agent(data_dir.path());
        import_admin(data_dir.path());
        commit_recovered_root_reassignment_for_test(data_dir.path(), reassignment)
            .expect("recovered root reassignment of a person succeeds");
    }

    /// A signer proved by a real signature over a Home launch-token envelope.
    #[cfg(unix)]
    fn verified_device_signer_for_tests(
        seed: [u8; 32],
    ) -> super::verified_launch_token_signer::VerifiedLaunchTokenSigner {
        use super::verified_launch_token_signer::{
            VerifiedLaunchTokenSigner, HOME_LAUNCH_TOKEN_DOMAIN,
        };

        let key = ed25519_dalek::SigningKey::from_bytes(&seed);
        let payload = serde_json::json!({"body": "kept-elsewhere"});
        let canonical = serde_json::to_vec(&payload).unwrap();
        let (signature, did) =
            crate::crypto::domain_separated_sign(&key, HOME_LAUNCH_TOKEN_DOMAIN, &canonical);
        let envelope = serde_json::json!({
            "payload": payload, "signature": signature, "signer_did": did.clone(),
        });
        let bytes = serde_json::to_vec(&envelope).unwrap();
        VerifiedLaunchTokenSigner::verify(&bytes, &[did]).unwrap()
    }

    /// Each of the three held-root write functions, on its own path under
    /// `root`, with the address and path it wrote or tried to write.
    #[cfg(unix)]
    fn held_root_write_results(
        data_dir: &Path,
        root: &ResolvedPrincipalRoot,
        case: &str,
    ) -> [(&'static str, String, PathBuf, anyhow::Result<()>); 3] {
        let call = |label: &'static str| {
            let uri = format!("{}/{case}/{label}/note.txt", root.localhost_root());
            let path = rooted_localhost_fs_path(data_dir, &uri).unwrap();
            (label, uri, path)
        };
        let (plain, plain_uri, plain_path) = call("plain");
        let (protected, protected_uri, protected_path) = call("protected");
        let (revision, revision_uri, revision_path) = call("revision");
        [
            (
                plain,
                plain_uri.clone(),
                plain_path.clone(),
                write_principal_root_object_resolved(
                    data_dir,
                    root,
                    &plain_uri,
                    &plain_path,
                    b"plain",
                ),
            ),
            (
                protected,
                protected_uri.clone(),
                protected_path.clone(),
                write_protected_principal_root_object_resolved(
                    data_dir,
                    root,
                    &protected_uri,
                    &protected_path,
                    b"plain",
                ),
            ),
            (
                revision,
                revision_uri.clone(),
                revision_path.clone(),
                write_principal_root_object_if_revision_resolved(
                    data_dir,
                    root,
                    &revision_uri,
                    &revision_path,
                    b"plain",
                    PrincipalRootObjectPrecondition::Absent,
                ),
            ),
        ]
    }

    /// A data directory with the owner-only permissions a protected write
    /// requires of its own root.
    #[cfg(unix)]
    fn owner_only_tempdir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        dir
    }

    /// A person stored on this Runtime, with no Recovery Kit: both plain
    /// writes save the bytes as given, and the protected write keeps today's
    /// refusal.
    #[cfg(unix)]
    #[test]
    fn kept_elsewhere_case_1_a_stored_person_writes_plain_on_their_own_runtime() {
        let data_dir = tempfile::tempdir().unwrap();
        let person = store_test_human_principal(data_dir.path(), "person:local:kept-elsewhere-own");
        let root =
            ResolvedPrincipalRoot::resolve(data_dir.path(), data_dir.path(), &person.principal_id)
                .unwrap();
        for (label, _uri, path, result) in held_root_write_results(data_dir.path(), &root, "case1")
        {
            if label == "protected" {
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "protected principal-root object requires active principal-root protection"
                );
                continue;
            }
            result.unwrap_or_else(|error| panic!("{label}: {error:#}"));
            assert_eq!(std::fs::read(&path).unwrap(), b"plain", "{label}");
        }
    }
    #[cfg(unix)]
    /// The device arm has no stored record, so both plain writes save the
    /// bytes as given and the protected write keeps today's refusal.
    #[test]
    fn kept_elsewhere_case_2_a_device_signer_writes_plain() {
        let data_dir = tempfile::tempdir().unwrap();
        let signer = verified_device_signer_for_tests([7u8; 32]);
        let root = ResolvedPrincipalRoot::verified_device_signer(&signer);
        for (label, _uri, path, result) in held_root_write_results(data_dir.path(), &root, "case2")
        {
            if label == "protected" {
                assert_eq!(
                    result.unwrap_err().to_string(),
                    "protected principal-root object requires active principal-root protection"
                );
                continue;
            }
            result.unwrap_or_else(|error| panic!("{label}: {error:#}"));
            assert_eq!(std::fs::read(&path).unwrap(), b"plain", "{label}");
        }
    }

    /// The record is kept in another store and this Runtime holds no
    /// protection: every held-root write refuses with the typed error and
    /// creates nothing.
    #[cfg(unix)]
    #[test]
    fn kept_elsewhere_case_3_a_stored_person_on_another_runtime_is_refused() {
        let runtime_dir = tempfile::tempdir().unwrap();
        let record_dir = tempfile::tempdir().unwrap();
        let person =
            store_test_human_principal(record_dir.path(), "person:local:kept-elsewhere-child");
        let root = ResolvedPrincipalRoot::resolve(
            runtime_dir.path(),
            record_dir.path(),
            &person.principal_id,
        )
        .unwrap();
        for (label, _uri, path, result) in
            held_root_write_results(runtime_dir.path(), &root, "case3")
        {
            let error = result.expect_err(label);
            assert!(
                error.is::<ProtectedRecordKeptElsewhere>(),
                "{label}: {error}"
            );
            assert_eq!(
                error.to_string(),
                "protected record is kept only on the Runtime this person signed in on",
                "{label}"
            );
            assert!(!path.exists(), "{label} wrote a file");
            assert!(!path.parent().unwrap().exists(), "{label} made a directory");
        }
    }

    /// The record is kept in another store and this Runtime holds protection
    /// for the person's root: every held-root write seals.
    #[cfg(unix)]
    #[test]
    fn kept_elsewhere_case_4_a_stored_person_with_protection_here_writes_sealed() {
        let runtime_dir = owner_only_tempdir();
        let record_dir = tempfile::tempdir().unwrap();
        let person =
            store_test_human_principal(record_dir.path(), "person:local:kept-elsewhere-sealed");
        let root = ResolvedPrincipalRoot::resolve(
            runtime_dir.path(),
            record_dir.path(),
            &person.principal_id,
        )
        .unwrap();
        store_test_principal_root_protection_for(
            runtime_dir.path(),
            &person.principal_id,
            root.localhost_root(),
        );
        for (label, uri, path, result) in
            held_root_write_results(runtime_dir.path(), &root, "case4")
        {
            result.unwrap_or_else(|error| panic!("{label}: {error:#}"));
            let stored = std::fs::read(&path).unwrap();
            assert_ne!(stored, b"plain", "{label} holds plaintext");
            let envelope: PrincipalRootObjectEnvelopeV1 = serde_json::from_slice(&stored)
                .unwrap_or_else(|error| panic!("{label} is not a sealed envelope: {error}"));
            assert_eq!(envelope.schema, PRINCIPAL_ROOT_OBJECT_SCHEMA, "{label}");
            let read_back =
                read_principal_root_object_resolved(runtime_dir.path(), &root, &uri, &path)
                    .unwrap_or_else(|error| panic!("{label}: {error:#}"));
            assert_eq!(read_back, b"plain", "{label} reads back its plaintext");
        }
    }

    /// One folder spelled two ways is two stores to the comparison, which
    /// compares path components and does not canonicalise. A `..` segment in
    /// the record's store makes the same folder compare unequal: the write
    /// refuses without protection here, and seals once this Runtime holds
    /// protection for the root.
    #[cfg(unix)]
    #[test]
    fn kept_elsewhere_case_5_one_folder_spelled_two_ways_refuses_or_seals() {
        let runtime_dir = owner_only_tempdir();
        std::fs::create_dir_all(runtime_dir.path().join("inner")).unwrap();
        let person =
            store_test_human_principal(runtime_dir.path(), "person:local:kept-elsewhere-spelling");
        let spelled = runtime_dir.path().join("inner").join("..");
        let root =
            ResolvedPrincipalRoot::resolve(runtime_dir.path(), &spelled, &person.principal_id)
                .unwrap();
        for (label, _uri, path, result) in
            held_root_write_results(runtime_dir.path(), &root, "case5")
        {
            let error = result.expect_err(label);
            assert!(
                error.is::<ProtectedRecordKeptElsewhere>(),
                "{label}: {error}"
            );
            assert!(!path.exists(), "{label} wrote a file");
            assert!(!path.parent().unwrap().exists(), "{label} made a directory");
        }
        store_test_principal_root_protection_for(
            runtime_dir.path(),
            &person.principal_id,
            root.localhost_root(),
        );
        for (label, uri, path, result) in
            held_root_write_results(runtime_dir.path(), &root, "case5-sealed")
        {
            result.unwrap_or_else(|error| panic!("{label}: {error:#}"));
            let stored = std::fs::read(&path).unwrap();
            assert_ne!(stored, b"plain", "{label} holds plaintext");
            let envelope: PrincipalRootObjectEnvelopeV1 = serde_json::from_slice(&stored)
                .unwrap_or_else(|error| panic!("{label} is not a sealed envelope: {error}"));
            assert_eq!(envelope.schema, PRINCIPAL_ROOT_OBJECT_SCHEMA, "{label}");
            let read_back =
                read_principal_root_object_resolved(runtime_dir.path(), &root, &uri, &path)
                    .unwrap_or_else(|error| panic!("{label}: {error:#}"));
            assert_eq!(read_back, b"plain", "{label} reads back its plaintext");
        }
    }
}

#[cfg(all(test, not(unix)))]
mod windows_unprotected_secret_refusal {
    use super::{
        atomic_write, create_owner_only_dir, durable_atomic_replace, write_owner_only_new_file,
    };
    use crate::auth_state_files::{open_new_secret_file, open_regular_lock_file};
    use std::io::ErrorKind;

    fn assert_unsupported(err: anyhow::Error) {
        assert_eq!(
            err.downcast_ref::<std::io::Error>()
                .map(std::io::Error::kind),
            Some(ErrorKind::Unsupported)
        );
        assert!(
            err.to_string().contains("unsupported on this platform"),
            "{err}"
        );
    }

    #[test]
    fn secret_writers_refuse_before_creating_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        assert_unsupported(open_new_secret_file(&path).unwrap_err());
        assert_unsupported(open_regular_lock_file(&path, "auth state").unwrap_err());
        assert_unsupported(write_owner_only_new_file(&path, b"secret").unwrap_err());
        assert_unsupported(atomic_write(&path, b"secret").unwrap_err());
        assert_unsupported(durable_atomic_replace(&path, b"secret", 0o600).unwrap_err());
        assert_unsupported(create_owner_only_dir(&path).unwrap_err());
        assert!(dir.path().read_dir().unwrap().next().is_none());
    }
}
