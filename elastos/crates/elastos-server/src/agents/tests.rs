//! Tests for the agent file. Rules that need the feature on are in
//! `feature_on`; the rest run in every build.

#![cfg(unix)]

use super::*;
use crate::api::routes::tests::make_admin;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::Cell;

static DISPATCH_FIXTURES: std::sync::OnceLock<Mutex<std::collections::HashSet<PathBuf>>> =
    std::sync::OnceLock::new();

pub(crate) fn dispatch_fixture_enabled(data_dir: &Path) -> bool {
    DISPATCH_FIXTURES
        .get()
        .is_some_and(|homes| homes.lock().unwrap().contains(data_dir))
}

/// Lets a file-format row charge on a Home the feature-off build would refuse.
pub(crate) fn allow_dispatch_spend(data_dir: &Path) {
    DISPATCH_FIXTURES
        .get_or_init(|| Mutex::new(std::collections::HashSet::new()))
        .lock()
        .unwrap()
        .insert(data_dir.to_path_buf());
}

pub(crate) fn plant_for_dispatch(data_dir: &Path, owner_id: &str, admin_id: &str) -> String {
    crate::auth::store_test_principal_root_protection(data_dir, owner_id);
    make_admin(data_dir, admin_id);
    let admin = crate::auth::stored_principal_record(data_dir, admin_id)
        .unwrap()
        .unwrap();
    let admin_caller = Caller {
        principal_id: admin_id,
        proof_binding_id: &admin.proof_binding_id,
        session_id: SESSION_ID,
    };
    set_enabled_in_any_build(data_dir, &admin_caller, true, 9).unwrap();
    let owner = crate::auth::stored_principal_record(data_dir, owner_id)
        .unwrap()
        .unwrap();
    let owner_caller = Caller {
        principal_id: owner_id,
        proof_binding_id: &owner.proof_binding_id,
        session_id: SESSION_ID,
    };
    let id = create_in_any_build(
        data_dir,
        &owner_caller,
        &request("request-dispatch"),
        admit,
        10,
    )
    .unwrap()
    .agent_id;
    let opened = open(data_dir, true).unwrap();
    let mut after = opened.file.clone();
    let agent = after
        .agents
        .iter_mut()
        .find(|agent| agent.record.principal_id == id)
        .unwrap();
    agent.active = true;
    agent.record.updated_at = 11;
    after.sequence += 1;
    write(
        data_dir,
        &opened,
        Operation::SetActive,
        &after,
        &owner_caller,
        &id,
        11,
    )
    .unwrap();
    DISPATCH_FIXTURES
        .get_or_init(|| Mutex::new(std::collections::HashSet::new()))
        .lock()
        .unwrap()
        .insert(data_dir.to_path_buf());
    id
}

/// A second active agent for `owner_id` in a Home `plant_for_dispatch` already set up.
pub(crate) fn plant_another_dispatch(data_dir: &Path, owner_id: &str, request_id: &str) -> String {
    let owner = crate::auth::stored_principal_record(data_dir, owner_id)
        .unwrap()
        .unwrap();
    let caller = Caller {
        principal_id: owner_id,
        proof_binding_id: &owner.proof_binding_id,
        session_id: SESSION_ID,
    };
    let id = create_in_any_build(data_dir, &caller, &request(request_id), admit, 12)
        .unwrap()
        .agent_id;
    let opened = open(data_dir, true).unwrap();
    let mut after = opened.file.clone();
    let agent = after
        .agents
        .iter_mut()
        .find(|agent| agent.record.principal_id == id)
        .unwrap();
    agent.active = true;
    agent.record.updated_at = 13;
    after.sequence += 1;
    write(
        data_dir,
        &opened,
        Operation::SetActive,
        &after,
        &caller,
        &id,
        13,
    )
    .unwrap();
    id
}

pub(crate) struct HeldAgentFileLock {
    _lock: WriteLock,
}

pub(crate) fn hold_agent_file_lock_for_test(data_dir: &Path) -> anyhow::Result<HeldAgentFileLock> {
    Ok(HeldAgentFileLock {
        _lock: lock_for_write(data_dir, None)?,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SpendFault {
    None,
    AppendFails,
    StopBeforeFile,
    FileWriteFails,
}

thread_local! {
    static SPEND_FAULT: Cell<SpendFault> = const { Cell::new(SpendFault::None) };
    static LOCK_WAIT: Cell<Option<std::time::Duration>> = const { Cell::new(None) };
}

pub(crate) struct SpendFaultGuard;

impl Drop for SpendFaultGuard {
    fn drop(&mut self) {
        SPEND_FAULT.with(|fault| fault.set(SpendFault::None));
    }
}

/// The next charge append returns an error and does not write the agent file.
pub(crate) fn fail_spend_append() -> SpendFaultGuard {
    SPEND_FAULT.with(|fault| fault.set(SpendFault::AppendFails));
    SpendFaultGuard
}

/// The next charge appends the spend event and returns before the file write.
pub(crate) fn stop_before_spend_file() -> SpendFaultGuard {
    SPEND_FAULT.with(|fault| fault.set(SpendFault::StopBeforeFile));
    SpendFaultGuard
}

/// The next charge appends the spend event and then the file write fails.
pub(crate) fn fail_spend_file_write() -> SpendFaultGuard {
    SPEND_FAULT.with(|fault| fault.set(SpendFault::FileWriteFails));
    SpendFaultGuard
}

pub(crate) fn spend_append_fails() -> bool {
    SPEND_FAULT.with(|fault| fault.get() == SpendFault::AppendFails)
}

pub(crate) fn spend_stops_before_file() -> bool {
    SPEND_FAULT.with(|fault| fault.get() == SpendFault::StopBeforeFile)
}

pub(crate) fn note_agent_lock_wait(elapsed: std::time::Duration) {
    LOCK_WAIT.with(|slot| slot.set(Some(elapsed)));
}

pub(crate) fn take_agent_lock_wait() -> Option<std::time::Duration> {
    LOCK_WAIT.with(|slot| slot.take())
}

pub(crate) fn spend_file_write_fails() -> bool {
    SPEND_FAULT.with(|fault| fault.get() == SpendFault::FileWriteFails)
}

thread_local! {
    static BETWEEN_READS: Cell<Option<Box<dyn FnOnce()>>> = const { Cell::new(None) };
}

/// The next open runs `write` after it read the agent file and before it reads
/// the signed record.
fn between_reads(write: impl FnOnce() + 'static) {
    BETWEEN_READS.with(|slot| slot.set(Some(Box::new(write))));
}

pub(crate) fn run_between_reads() {
    if let Some(write) = BETWEEN_READS.with(|slot| slot.take()) {
        write();
    }
}

thread_local! {
    static WINDOWS_CUSTODY: Cell<bool> = const { Cell::new(false) };
}

pub(crate) struct WindowsCustodyGuard;

impl Drop for WindowsCustodyGuard {
    fn drop(&mut self) {
        WINDOWS_CUSTODY.with(|flag| flag.set(false));
    }
}

/// The next agent-file read is refused the way Windows refuses custody.
pub(crate) fn plant_windows_custody() -> WindowsCustodyGuard {
    WINDOWS_CUSTODY.with(|flag| flag.set(true));
    WindowsCustodyGuard
}

pub(crate) fn windows_custody_is_planted() -> bool {
    WINDOWS_CUSTODY.with(|flag| flag.get())
}

/// Retires a planted agent. The spent total stays on the record.
pub(crate) fn retire_for_dispatch(data_dir: &Path, owner_id: &str, agent_id: &str) {
    let owner = crate::auth::stored_principal_record(data_dir, owner_id)
        .unwrap()
        .unwrap();
    let caller = Caller {
        principal_id: owner_id,
        proof_binding_id: &owner.proof_binding_id,
        session_id: SESSION_ID,
    };
    retire_in_any_build(data_dir, &caller, agent_id, 20).unwrap();
}

/// Turns one planted agent's `active` flag on or off. The feature gate is not involved.
pub(crate) fn set_dispatch_active(data_dir: &Path, owner_id: &str, agent_id: &str, active: bool) {
    let owner = crate::auth::stored_principal_record(data_dir, owner_id)
        .unwrap()
        .unwrap();
    let caller = Caller {
        principal_id: owner_id,
        proof_binding_id: &owner.proof_binding_id,
        session_id: SESSION_ID,
    };
    let opened = open(data_dir, true).unwrap();
    let mut after = opened.file.clone();
    let agent = after
        .agents
        .iter_mut()
        .find(|agent| agent.record.principal_id == agent_id)
        .unwrap();
    if agent.active == active {
        return;
    }
    agent.active = active;
    agent.record.updated_at = 30;
    after.sequence += 1;
    write(
        data_dir,
        &opened,
        Operation::SetActive,
        &after,
        &caller,
        agent_id,
        30,
    )
    .unwrap();
}

/// The agent file as another release of Home would have written and signed it.
pub(crate) fn plant_signed_file(data_dir: &Path, change: impl FnOnce(&mut Value)) {
    let path = agent_file_path(data_dir).unwrap();
    let mut value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    change(&mut value);
    let mut after: AgentRecordsFile = serde_json::from_value(value).unwrap();
    after.sequence += 1;
    let mut row = after.last_audit.clone().unwrap();
    row.sequence = after.sequence;
    row.confirmed = false;
    row.operation = Operation::Heal.event_type().into();
    row.pending_signature = None;
    after.last_audit = Some(row.clone());
    let bytes = serde_json::to_vec_pretty(&after).unwrap();
    crate::agent_record_audit::repair_recorded_audit(data_dir, &row, &bytes).unwrap();
    after.last_audit.as_mut().unwrap().confirmed = true;
    crate::auth::atomic_write(&path, &serde_json::to_vec_pretty(&after).unwrap()).unwrap();
}

/// Sign the synthetic file floor without appending another spend event.
pub(crate) fn plant_stored_total(data_dir: &Path, agent_id: &str, spent: u64, active: bool) {
    let opened = open(data_dir, true).unwrap();
    let mut after = opened.file.clone();
    let agent = after
        .agents
        .iter_mut()
        .find(|agent| agent.record.principal_id == agent_id)
        .unwrap();
    agent.model_tokens_spent = spent;
    agent.active = active;
    after.sequence += 1;
    let mut row = after.last_audit.clone().unwrap();
    row.sequence = after.sequence;
    row.confirmed = false;
    row.operation = Operation::Heal.event_type().into();
    row.pending_signature = None;
    after.last_audit = Some(row.clone());
    let bytes = serde_json::to_vec_pretty(&after).unwrap();
    crate::agent_record_audit::repair_recorded_audit(data_dir, &row, &bytes).unwrap();
    after.last_audit.as_mut().unwrap().confirmed = true;
    crate::auth::atomic_write(
        &agent_file_path(data_dir).unwrap(),
        &serde_json::to_vec_pretty(&after).unwrap(),
    )
    .unwrap();
}

pub(crate) fn stop_dispatch_agent(data_dir: &Path, owner_id: &str, agent_id: &str, disable: bool) {
    let owner = crate::auth::stored_principal_record(data_dir, owner_id)
        .unwrap()
        .unwrap();
    let caller = Caller {
        principal_id: owner_id,
        proof_binding_id: &owner.proof_binding_id,
        session_id: SESSION_ID,
    };
    if disable {
        set_enabled_in_any_build(data_dir, &caller, false, 20).unwrap();
    } else {
        retire_in_any_build(data_dir, &caller, agent_id, 20).unwrap();
    }
}

#[path = "frozen_audit_v2_0_1.rs"]
mod frozen_audit;

/// The stored sign-in state, checked by the code of version 2.0.1.
pub(crate) fn check_with_v2_0_1(did: &str, state: serde_json::Value) -> anyhow::Result<()> {
    frozen_audit::verify_audit_chain_from(did, &serde_json::from_value(state)?)
}

pub(crate) const OWNER_ID: &str = "person:local:agents-owner";
const SESSION_ID: &str = "session:agents-test";
const AGENT_A: &str = "agent:v2:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const AGENT_B: &str = "agent:v2:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

type EditAgent = fn(&mut StoredAgent);
type EditFile = fn(&mut AgentRecordsFile);

/// A Home with one admin person who has storage protection.
pub(crate) struct Home {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) owner: PrincipalRecord,
}

impl Home {
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // Profile and other protected objects still require an owner-only data
        // directory. The signing-key tests that need a world-readable Home
        // widen this directory themselves.
        set_mode(dir.path(), 0o700);
        crate::auth::store_test_principal_root_protection(dir.path(), OWNER_ID);
        make_admin(dir.path(), OWNER_ID);
        let owner = crate::auth::stored_principal_record(dir.path(), OWNER_ID)
            .unwrap()
            .unwrap();
        Self { dir, owner }
    }

    pub(crate) fn path(&self) -> &Path {
        self.dir.path()
    }

    pub(crate) fn caller(&self) -> Caller<'_> {
        Caller {
            principal_id: &self.owner.principal_id,
            proof_binding_id: &self.owner.proof_binding_id,
            session_id: SESSION_ID,
        }
    }

    fn agent_file(&self) -> PathBuf {
        agent_file_path(self.path()).unwrap()
    }

    fn agent_bytes(&self) -> Vec<u8> {
        std::fs::read(self.agent_file()).unwrap()
    }

    /// The sign-in file's own records: the loader also hands agents through,
    /// and that file holds none.
    fn owner_file(&self) -> Vec<PrincipalRecord> {
        crate::auth::load_auth_state(self.path())
            .unwrap()
            .principals
            .into_iter()
            .filter(|record| record.kind != PrincipalKind::Agent)
            .collect()
    }

    fn load(&self) -> AgentFile {
        load(self.path(), &self.owner_file()).unwrap()
    }

    /// The reason a load refuses the file on disk, and proof the load left
    /// its bytes alone.
    fn refusal(&self) -> &'static str {
        let before = std::fs::symlink_metadata(self.agent_file())
            .ok()
            .filter(|metadata| metadata.is_file())
            .map(|_| self.agent_bytes());
        let found = self.load();
        if let Some(before) = before {
            assert_eq!(self.agent_bytes(), before, "a load never rewrites the file");
        }
        match found {
            AgentFile::Unavailable(reason) => reason,
            other => panic!("the file was not refused: {other:?}"),
        }
    }

    /// Puts `value` on disk as the agent file, at mode 0600, with no writer.
    fn plant(&self, value: &Value) {
        let path = self.agent_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
        set_mode(&path, 0o600);
    }

    /// These fixtures represent a Home that really wrote the older shape or
    /// boundary sequence. Sign the exact unconfirmed bytes before confirming.
    fn plant_audited(&self, value: &Value, sequence: u64) {
        let mut file: AgentRecordsFile = serde_json::from_value(value.clone()).unwrap();
        file.sequence = sequence;
        let row = file.last_audit.as_mut().unwrap();
        row.sequence = sequence;
        row.confirmed = false;
        row.pending_signature = None;
        let bytes = serde_json::to_vec_pretty(&file).unwrap();
        crate::agent_record_audit::repair_recorded_audit(
            self.path(),
            file.last_audit.as_ref().unwrap(),
            &bytes,
        )
        .unwrap();
        file.last_audit.as_mut().unwrap().confirmed = true;
        self.plant(&serde_json::to_value(file).unwrap());
    }

    /// The owner's sign-in file as JSON, without its audit chain.
    fn owner_json_without_audit(&self) -> Value {
        let mut value = self.owner_json();
        for key in [
            "audit",
            "audit_chain",
            "audit_chain_state",
            "audit_chain_anchor",
        ] {
            value.as_object_mut().unwrap().remove(key);
        }
        value
    }

    fn owner_json(&self) -> Value {
        let path = crate::auth::auth_state_path(self.path()).unwrap();
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    pub(crate) fn audit(&self) -> Vec<RuntimeAuditEventV1> {
        crate::auth::load_auth_state(self.path()).unwrap().audit
    }

    fn agent_events(&self) -> Vec<RuntimeAuditEventV1> {
        self.audit()
            .into_iter()
            .filter(|event| event.event_type.starts_with("agent."))
            .collect()
    }
}

fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A distinct valid `did:key` for hand-built test agents, derived from `id`.
fn test_agent_did_for(id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(id.as_bytes());
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&digest);
    crate::crypto::encode_signing_key_did(&ed25519_dalek::SigningKey::from_bytes(&seed))
}

/// A hand-built agent of `owner`, shaped as create writes one.
fn stored_agent(owner: &str, id: &str) -> StoredAgent {
    let binding = ProofBinding::agent_admission(id, 5);
    let root = crate::auth::principal_kind_localhost_root(id, PrincipalKind::Agent);
    StoredAgent {
        record: PrincipalRecord {
            principal_id: id.to_string(),
            proof_binding_id: binding.id(),
            proof_binding: binding,
            display_name: "Helper".to_string(),
            initial_profile_display_name: None,
            passkey_added_from: None,
            role: RuntimePrincipalRole::Guest,
            localhost_root: root.clone(),
            kind: PrincipalKind::Agent,
            created_at: 5,
            updated_at: 5,
            owner: Some(owner.to_string()),
            request_id: Some(format!("request-{}", &id[9..13])),
            agent_host_package: Some(AgentHostPackage {
                name: "agent-host".to_string(),
                registry_cid: "bafyagenthost".to_string(),
                bundle_cid: "bafyagenthostbytes".to_string(),
            }),
            retired_at: None,
            version: PRINCIPAL_RECORD_VERSION,
        },
        protection: PrincipalRootProtectionV1 {
            schema: PRINCIPAL_ROOT_PROTECTION_SCHEMA.to_string(),
            principal_id: id.to_string(),
            localhost_root: root,
            data_key_id: format!("pdek:{}", "0".repeat(32)),
            crypto: PrincipalRootCryptoProfileV1 {
                recovery_kdf: OWNER_ROOT_KDF.to_string(),
                ..PrincipalRootCryptoProfileV1::default()
            },
            protectors: vec![PrincipalRootProtectorV1 {
                protector_id: format!("protector:owner-root:{}", &id[9..]),
                kind: PrincipalRootProtectorKind::OwnerRoot,
                label: "Owner root".to_string(),
                subject: Some(owner.to_string()),
                created_at: 5,
                verified_at: None,
                envelope: Some(PrincipalRootProtectorEnvelopeV1 {
                    cipher: DEFAULT_PRINCIPAL_ROOT_CIPHER.to_string(),
                    kdf: OWNER_ROOT_KDF.to_string(),
                    salt: OWNER_ROOT_ENVELOPE_SALT.to_string(),
                    nonce: crate::auth::b64_url(&[0u8; 12]),
                    wrapped_data_key: crate::auth::b64_url(&[0u8; 48]),
                }),
                archive: None,
                profile_coverage: None,
            }],
            created_at: 5,
            updated_at: 5,
        },
        active: true,
        model_tokens_spent: 0,
        agent_did: Some(test_agent_did_for(id)),
        signing_key: None,
    }
}

/// An enabled file at sequence 1 holding `agents`.
fn enabled_file(agents: Vec<StoredAgent>) -> AgentRecordsFile {
    AgentRecordsFile {
        schema: AGENT_RECORDS_SCHEMA.to_string(),
        sequence: 1,
        enabled: Some(Enabled {
            by: OWNER_ID.to_string(),
            at: 5,
        }),
        agents,
        last_audit: None,
        owed_stops: Vec::new(),
    }
}

fn as_json(file: &AgentRecordsFile) -> Value {
    serde_json::to_value(file).unwrap()
}

/// Opens for a write and applies `change` to a copy of the file, with the
/// sequence already raised by one.
fn write_change(
    home: &Home,
    operation: Operation,
    change: impl FnOnce(&mut AgentRecordsFile),
) -> anyhow::Result<()> {
    let opened = open(home.path(), true)?;
    let mut after = opened.file.clone();
    after.sequence += 1;
    change(&mut after);
    write(
        home.path(),
        &opened,
        operation,
        &after,
        &home.caller(),
        OWNER_ID,
        9,
    )
}

fn enable(home: &Home) {
    write_change(home, Operation::Enable, |file| {
        file.enabled = Some(Enabled {
            by: OWNER_ID.to_string(),
            at: 9,
        })
    })
    .unwrap();
}

#[test]
fn a_missing_file_means_no_agents() {
    let home = Home::new();
    assert!(matches!(home.load(), AgentFile::Missing));
    assert_eq!(open(home.path(), false).unwrap().file.sequence, 0);
    refuse_inactive_agent(home.path(), OWNER_ID).unwrap();
    assert!(!home.agent_file().exists(), "a load creates nothing");
}

/// The audit hash is the first write of this sequence, confirmation clear.
/// The file on disk is the second write: the same sequence, mark set.
fn promised_audit_reason(home: &Home, sequence: u64) -> String {
    let mut file = loaded(home);
    assert_eq!(
        file.sequence, sequence,
        "the confirmation does not raise the sequence"
    );
    let audit = file
        .last_audit
        .as_ref()
        .expect("the sequence records its audit");
    assert!(audit.confirmed);
    assert_eq!(audit.sequence, sequence);
    let stored = home.agent_bytes();
    if let Some(audit) = file.last_audit.as_mut() {
        audit.confirmed = false;
    }
    let promised = serde_json::to_vec_pretty(&file).unwrap();
    assert_ne!(
        promised, stored,
        "the confirmation is a second write of the same sequence"
    );
    format!(
        "seq={sequence} sha256={}",
        hex::encode(Sha256::digest(&promised))
    )
}

#[test]
fn a_write_appends_one_audit_event_and_leaves_the_owner_file_otherwise_unchanged() {
    let home = Home::new();
    let owner_before = home.owner_json_without_audit();
    let events_before = home.audit().len();

    enable(&home);

    assert!(matches!(home.load(), AgentFile::Loaded(file) if file.sequence == 1));
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(home.agent_file())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o7777, 0o600, "the agent file is owner-only");

    let events = home.audit();
    assert_eq!(events.len(), events_before + 1, "one event per write");
    let event = events.last().unwrap();
    assert_eq!(event.event_type, "agent.records.enable");
    assert_eq!(event.principal_id.as_deref(), Some(OWNER_ID));
    assert_eq!(event.session_id.as_deref(), Some(SESSION_ID));
    assert_eq!(event.reason, promised_audit_reason(&home, 1));
    assert_eq!(
        home.owner_json_without_audit(),
        owner_before,
        "only the audit chain of the owner's file changed"
    );
    assert!(
        !home.owner_json().to_string().contains("owner_root"),
        "the owner's file holds no agent protection"
    );
}

#[test]
fn an_unknown_field_refuses_the_file() {
    let home = Home::new();
    let valid = as_json(&enabled_file(vec![stored_agent(OWNER_ID, AGENT_A)]));
    home.plant(&valid);
    assert!(matches!(home.load(), AgentFile::Loaded(_)), "the control");

    let mut top = valid.clone();
    top["pending"] = json!(null);
    home.plant(&top);
    assert_eq!(home.refusal(), NOT_OUR_FORM);

    let mut nested = valid.clone();
    nested["agents"][0]["record"]["nickname"] = json!("x");
    home.plant(&nested);
    assert_eq!(home.refusal(), NOT_OUR_FORM);

    let mut missing = valid;
    missing.as_object_mut().unwrap().remove("enabled");
    home.plant(&missing);
    assert_eq!(home.refusal(), NOT_OUR_FORM);
}

#[test]
fn an_unknown_schema_or_record_version_refuses_the_file() {
    let home = Home::new();
    let valid = as_json(&enabled_file(vec![stored_agent(OWNER_ID, AGENT_A)]));

    let mut schema = valid.clone();
    schema["schema"] = json!("elastos.agent.records/v2");
    home.plant(&schema);
    assert_eq!(home.refusal(), UNKNOWN_SCHEMA);

    let mut version = valid.clone();
    version["agents"][0]["record"]["version"] = json!(2);
    home.plant(&version);
    assert_eq!(home.refusal(), UNKNOWN_VERSION);

    let mut sequence = valid;
    sequence["sequence"] = json!(0);
    home.plant(&sequence);
    assert_eq!(home.refusal(), BAD_SEQUENCE);
}

#[test]
fn a_repeated_id_refuses_the_file() {
    let home = Home::new();
    let agent = stored_agent(OWNER_ID, AGENT_A);
    home.plant(&as_json(&enabled_file(vec![agent.clone(), agent])));
    assert_eq!(home.refusal(), REPEATED_ID);
}

#[test]
fn a_repeated_root_refuses_the_file() {
    let home = Home::new();
    let first = stored_agent(OWNER_ID, AGENT_A);
    let mut second = stored_agent(OWNER_ID, AGENT_B);
    second.record.localhost_root = first.record.localhost_root.clone();
    second.protection.localhost_root = first.record.localhost_root.clone();
    // A root is derived from its id, so the agent record rule would refuse
    // this file too. The uniqueness check alone, then the whole file:
    let agents = [first, second];
    assert_eq!(repeated_id_or_root(&agents), Some(REPEATED_ROOT));
    home.plant(&as_json(&enabled_file(agents.to_vec())));
    assert_eq!(home.refusal(), REPEATED_ROOT);
}

#[test]
fn a_mode_wider_than_0600_refuses_the_file() {
    let home = Home::new();
    home.plant(&as_json(&enabled_file(Vec::new())));
    assert!(matches!(home.load(), AgentFile::Loaded(_)), "the control");
    for mode in [0o640, 0o604, 0o700] {
        set_mode(&home.agent_file(), mode);
        assert_eq!(home.refusal(), MODE_TOO_WIDE, "mode {mode:o}");
    }
}

#[test]
fn a_path_that_is_not_a_regular_file_refuses() {
    let home = Home::new();
    let valid = as_json(&enabled_file(Vec::new()));
    home.plant(&valid);
    let elsewhere = home.path().join("elsewhere.json");
    std::fs::rename(home.agent_file(), &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, home.agent_file()).unwrap();
    assert_eq!(home.refusal(), NOT_REGULAR, "a symlink to a valid file");

    std::fs::remove_file(home.agent_file()).unwrap();
    std::fs::create_dir(home.agent_file()).unwrap();
    assert_eq!(home.refusal(), NOT_REGULAR, "a directory");
}

#[test]
fn a_linked_parent_folder_of_the_agent_file_refuses_the_file() {
    let home = Home::new();
    home.plant(&as_json(&enabled_file(Vec::new())));
    let owner_file = home.owner_file();
    assert!(matches!(home.load(), AgentFile::Loaded(_)), "the control");
    // The file stays a regular file at mode 0600; only its folder is a link.
    let folder = home.agent_file().parent().unwrap().to_path_buf();
    let moved = folder.with_file_name("Auth-moved");
    std::fs::rename(&folder, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &folder).unwrap();
    match load(home.path(), &owner_file).unwrap() {
        AgentFile::Unavailable(reason) => assert_eq!(reason, NOT_REGULAR),
        other => panic!("the file was not refused: {other:?}"),
    }
}

#[test]
fn a_record_that_fails_the_agent_record_rule_refuses_the_file() {
    let home = Home::new();
    home.plant(&as_json(&enabled_file(vec![stored_agent(
        "person:local:nobody",
        AGENT_A,
    )])));
    assert_eq!(home.refusal(), "agent admission owner missing");

    let mut admin = stored_agent(OWNER_ID, AGENT_A);
    admin.record.role = RuntimePrincipalRole::Admin;
    home.plant(&as_json(&enabled_file(vec![admin])));
    assert_eq!(home.refusal(), AGENT_IS_ADMIN);

    let mut person = stored_agent(OWNER_ID, AGENT_A);
    person.record.kind = PrincipalKind::Human;
    home.plant(&as_json(&enabled_file(vec![person])));
    assert_eq!(home.refusal(), NOT_AN_AGENT);
}

#[test]
fn a_protection_that_is_not_the_owner_root_wrap_refuses_the_file() {
    let home = Home::new();
    let cases: [(&str, EditAgent); 4] = [
        ("another kind", |agent| {
            agent.protection.protectors[0].kind = PrincipalRootProtectorKind::RecoveryPhrase
        }),
        ("another subject", |agent| {
            agent.protection.protectors[0].subject = Some("person:local:other".to_string())
        }),
        ("another root", |agent| {
            agent.protection.localhost_root =
                crate::auth::principal_kind_localhost_root(AGENT_B, PrincipalKind::Agent)
        }),
        ("two protectors", |agent| {
            let mut second = agent.protection.protectors[0].clone();
            second.protector_id.push_str("-b");
            agent.protection.protectors.push(second)
        }),
    ];
    for (name, edit) in cases {
        let mut agent = stored_agent(OWNER_ID, AGENT_A);
        edit(&mut agent);
        home.plant(&as_json(&enabled_file(vec![agent])));
        assert_eq!(home.refusal(), BAD_PROTECTION, "{name}");
    }
}

#[test]
fn an_id_or_root_the_sign_in_file_holds_refuses_the_file() {
    let home = Home::new();
    let mut agent = stored_agent(OWNER_ID, AGENT_A);
    agent.record.localhost_root = home.owner.localhost_root.clone();
    agent.protection.localhost_root = home.owner.localhost_root.clone();
    home.plant(&as_json(&enabled_file(vec![agent])));
    assert_eq!(home.refusal(), HELD_BY_OWNER_FILE);
}

fn assert_floor_refusal(home: &Home) {
    let before = kept_bytes(home.path());
    for writing in [false, true] {
        assert_eq!(
            refusal_of(open(home.path(), writing)),
            format!("agents are unavailable: {AGENT_FILE_FLOOR_MISMATCH}")
        );
        assert_eq!(kept_bytes(home.path()), before);
    }
}

/// A list of agents that was taken away does not count as no agents: neither
/// when a Recovery Kit is made nor when the owner's root key or id changes, in
/// a build with agents and in one without.
#[test]
fn a_missing_agent_file_is_not_no_agents_for_a_root_key() {
    let changes = |home: &Home| {
        // Each lets go of the list before the next one asks.
        let hold = |next: &str, key: bool| {
            hold_agent_writer_for_root_change(home.path(), OWNER_ID, next, || Ok(key)).map(drop)
        };
        [
            ("a new root key", hold(OWNER_ID, true)),
            ("another owner", hold("person:local:somebody-else", false)),
            (
                "a Recovery Kit",
                hold_unarchived(home.path(), OWNER_ID).map(drop),
            ),
            (
                "a build without agents",
                plain_owner_names(home.path()).map(|names| assert_eq!(names, None)),
            ),
        ]
    };
    // A Home that never had one has no agents.
    let home = Home::new();
    for (what, allowed) in changes(&home) {
        assert!(allowed.is_ok(), "{what}: {allowed:?}");
    }
    turn_on(&home);
    create_one(&home, "request-missing");
    let kept = home.agent_bytes();
    std::fs::remove_file(home.agent_file()).unwrap();
    for (what, refused) in changes(&home) {
        assert_eq!(
            refused.unwrap_err().to_string(),
            format!("agents are unavailable: {AGENT_FILE_FLOOR_MISMATCH}"),
            "{what}"
        );
        assert!(!home.agent_file().exists(), "{what} wrote a list");
    }
    // With the right list back, the agent itself is what refuses.
    std::fs::write(home.agent_file(), &kept).unwrap();
    set_mode(&home.agent_file(), 0o600);
    let refused = hold_unarchived(home.path(), OWNER_ID)
        .map(drop)
        .unwrap_err();
    assert_eq!(refused.to_string(), agents_use_a_key_not_in_a_kit(1));
}

/// A reader takes no lock. A write that lands between its two reads is read
/// again and never taken for a file that does not match its signed record.
#[test]
fn a_reader_starts_again_when_a_write_lands_between_its_reads() {
    let home = std::rc::Rc::new(Home::new());
    let writer = home.clone();
    // From no file at all to agents that are on.
    between_reads(move || turn_on(&writer));
    let opened = open(home.path(), false).unwrap();
    assert!(opened.file.enabled.is_some());

    let writer = home.clone();
    between_reads(move || drop(create_one(&writer, "request-between")));
    let opened = open(home.path(), false).unwrap();
    assert_eq!(opened.file.agents.len(), 1);

    // A file put back to an earlier one stands still, so it is refused.
    let older = home.agent_bytes();
    create_one(&home, "request-later");
    std::fs::write(home.agent_file(), &older).unwrap();
    set_mode(&home.agent_file(), 0o600);
    assert_floor_refusal(&home);
}

#[test]
fn wire_u14_refuses_unsigned_advances_and_altered_pending_writes() {
    let home = Home::new();
    turn_on(&home);
    let mut file = loaded(&home);
    file.sequence += 1;
    file.enabled = None;
    home.plant(&as_json(&file));
    assert_floor_refusal(&home);
    let pending = file.last_audit.as_mut().unwrap();
    pending.confirmed = false;
    pending.sequence = file.sequence;
    home.plant(&as_json(&file));
    assert_floor_refusal(&home);
    file.last_audit = None;
    home.plant(&as_json(&file));
    assert_floor_refusal(&home);

    let home = Home::new();
    turn_on(&home);
    crate::api::gateway::seams::arm_record_audit(home.path());
    assert!(set_enabled_in_any_build(home.path(), &home.caller(), false, 15).is_err());
    let interrupted = home.agent_bytes();
    let mut noncanonical = interrupted.clone();
    noncanonical.push(b' ');
    std::fs::write(home.agent_file(), noncanonical).unwrap();
    assert_floor_refusal(&home);
    let mut changed = loaded(&home);
    changed.last_audit.as_mut().unwrap().at += 1;
    std::fs::write(
        home.agent_file(),
        serde_json::to_vec_pretty(&changed).unwrap(),
    )
    .unwrap();
    assert_floor_refusal(&home);
    std::fs::write(home.agent_file(), interrupted).unwrap();
    assert!(open(home.path(), true).unwrap().file.enabled.is_none());
    assert_eq!(home.agent_events().len(), 2);
}

#[test]
fn wire_u14_replays_signed_spend_before_stop_and_rename() {
    for stopping in [true, false] {
        let home = Home::new();
        allow_dispatch_spend(home.path());
        turn_on(&home);
        let id = create_one(&home, "request-replay").agent_id;
        set_dispatch_active(home.path(), OWNER_ID, &id, true);
        let before = home.agent_bytes();
        let fault = stop_before_spend_file();
        charge_model_spend(home.path(), OWNER_ID, &id, (0, 0), 40, 100, None).unwrap();
        drop(fault);
        assert_eq!(home.agent_bytes(), before);
        let floor = event_floor(home.path(), &id);
        assert_eq!(
            open(home.path(), false).unwrap().file.agents[0].model_tokens_spent,
            floor
        );
        assert_eq!(home.agent_bytes(), before);
        let mut changed = loaded(&home);
        changed.agents[0].active = false;
        home.plant(&as_json(&changed));
        assert_floor_refusal(&home);
        assert_eq!(
            raise_spend_file_to_signed_floor(home.path()),
            Err(AGENT_FILE_FLOOR_MISMATCH)
        );
        std::fs::write(home.agent_file(), &before).unwrap();
        let fault = fail_spend_file_write();
        assert_eq!(
            refusal_of(open(home.path(), true)),
            format!("agents are unavailable: {CANNOT_WRITE}")
        );
        drop(fault);
        assert_eq!(home.agent_bytes(), before);
        if stopping {
            let row = stop_plant(&home, "replay", "agent.stopped", "stopping");
            crate::api::gateway::seams::arm_grant_kind(home.path(), "heal-audit");
            assert!(note_stop_rows(home.path(), std::slice::from_ref(&row)).is_err());
            note_stop_rows(home.path(), &[row]).unwrap();
            assert_eq!(
                home.agent_events().last().unwrap().event_type,
                "agent.record.heal"
            );
            let healed = home.agent_bytes();
            std::fs::write(home.agent_file(), &before).unwrap();
            assert_floor_refusal(&home);
            std::fs::write(home.agent_file(), healed).unwrap();
        } else {
            rename_in_any_build(home.path(), &home.caller(), &id, "Scout: West", 40).unwrap();
        }
        let after = open(home.path(), false).unwrap().file;
        assert_eq!(after.sequence, changed.sequence + 2);
        assert_eq!(after.agents[0].model_tokens_spent, floor);
        assert_eq!(spend_events(home.path()), 1);
        assert_eq!(after.owed_stops.len(), usize::from(stopping));
    }
}

#[test]
fn the_sequence_rises_by_exactly_one() {
    let home = Home::new();
    enable(&home);
    let written = home.agent_bytes();
    for jump in [0u64, 2] {
        let error = write_change(&home, Operation::Disable, |file| {
            file.sequence = 1 + jump;
            file.enabled = None;
        })
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "agent file change is not one Disable permits",
            "a sequence that moves by {jump}"
        );
        assert_eq!(home.agent_bytes(), written, "nothing was written");
    }
    write_change(&home, Operation::Disable, |file| file.enabled = None).unwrap();
    assert!(matches!(home.load(), AgentFile::Loaded(file) if file.sequence == 2));
    let reasons: Vec<String> = home
        .agent_events()
        .iter()
        .map(|event| event.reason[..6].to_string())
        .collect();
    assert_eq!(reasons, ["seq=1 ", "seq=2 "]);
}

#[test]
fn seq_ten_does_not_confirm_sequence_one() {
    let home = Home::new();
    crate::auth::append_audit_event(
        home.dir.path(),
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: "audit:agent-records:10:aaaaaaaaaaaaaaaa".to_string(),
            event_type: "agent.records.enable".to_string(),
            principal_id: Some(OWNER_ID.to_string()),
            proof_binding_id: None,
            session_id: None,
            challenge_id: None,
            capsule_id: None,
            result: "ok".to_string(),
            reason: "seq=10 sha256=abcd".to_string(),
            occurred_at: 1,
            signer_did: None,
            signature: None,
        },
    )
    .unwrap();
    let pending = LastAudit {
        sequence: 1,
        operation: "agent.records.enable".to_string(),
        subject: OWNER_ID.to_string(),
        proof_binding_id: "proof".to_string(),
        session_id: "session".to_string(),
        at: 2,
        confirmed: false,
        pending_signature: None,
    };
    let rows = || {
        crate::auth::load_auth_state(home.dir.path())
            .unwrap()
            .audit
            .len()
    };
    let before = rows();
    crate::agent_record_audit::repair_recorded_audit(home.dir.path(), &pending, b"file").unwrap();
    assert_eq!(rows(), before + 1, "seq=10 does not stand in for seq=1");
    crate::agent_record_audit::repair_recorded_audit(home.dir.path(), &pending, b"file").unwrap();
    assert_eq!(
        rows(),
        before + 1,
        "the repaired seq=1 row is not written twice"
    );
}

#[test]
fn only_the_listed_operations_change_the_file() {
    let before = enabled_file(vec![
        stored_agent(OWNER_ID, AGENT_A),
        stored_agent(OWNER_ID, AGENT_B),
    ]);
    let next = |change: EditFile| {
        let mut after = before.clone();
        after.sequence += 1;
        change(&mut after);
        after
    };
    let retire_first = |file: &mut AgentRecordsFile| {
        file.agents[0].record.retired_at = Some(9);
        file.agents[0].record.updated_at = 9;
    };
    let add_third = |file: &mut AgentRecordsFile| {
        file.agents.push(stored_agent(
            OWNER_ID,
            "agent:v2:cccccccccccccccccccccccccccccccc",
        ))
    };
    let disabled = {
        let mut file = before.clone();
        file.enabled = None;
        file
    };

    // What each operation is for.
    assert!(permits(
        Operation::Disable,
        &before,
        &next(|file| file.enabled = None)
    ));
    assert!(permits(Operation::Create, &before, &next(add_third)));
    assert!(permits(Operation::Retire, &before, &next(retire_first)));
    let rename_first = |file: &mut AgentRecordsFile| {
        file.agents[0].record.display_name = "Renamed".to_string();
        file.agents[0].record.updated_at = 9;
    };
    assert!(permits(Operation::Rename, &before, &next(rename_first)));
    let renew_first = |file: &mut AgentRecordsFile| {
        let package = file.agents[0].record.agent_host_package.as_mut().unwrap();
        package.registry_cid = "bafynextagenthost".to_string();
        package.bundle_cid = "bafynextagenthostbytes".to_string();
        file.agents[0].record.updated_at = 9;
    };
    assert!(permits(Operation::RenewHost, &before, &next(renew_first)));
    let exchange_first = |file: &mut AgentRecordsFile| {
        file.agents[0].signing_key = Some(AgentSigningKey {
            did: test_agent_did_for("another key"),
            exchanges: 1,
        });
        file.agents[0].record.updated_at = 9;
    };
    let exchanged = next(exchange_first);
    assert!(permits(Operation::ExchangeKey, &before, &exchanged));
    assert!(!permits(Operation::Rename, &before, &exchanged));
    // Not back to the first key, not the same number, not the identity itself.
    let mut back = exchanged.clone();
    back.sequence += 1;
    back.agents[0].signing_key = None;
    assert!(!permits(Operation::ExchangeKey, &exchanged, &back));
    let mut same_number = exchanged.clone();
    same_number.sequence += 1;
    same_number.agents[0].signing_key.as_mut().unwrap().did = test_agent_did_for("a third key");
    assert!(!permits(Operation::ExchangeKey, &exchanged, &same_number));
    let mut identity = exchanged.clone();
    identity.agents[0].agent_did = Some(test_agent_did_for("another identity"));
    assert!(!permits(Operation::ExchangeKey, &before, &identity));
    let mut enabled_again = disabled.clone();
    enabled_again.sequence += 1;
    enabled_again.enabled = before.enabled.clone();
    assert!(permits(Operation::Enable, &disabled, &enabled_again));

    // Anything else, under each operation.
    let refused: [(Operation, EditFile, &str); 16] = [
        (Operation::Enable, |_| {}, "enable when already on"),
        (
            Operation::Disable,
            |file| {
                file.enabled = None;
                file.agents.pop();
            },
            "disable that drops an agent",
        ),
        (
            Operation::Create,
            |file| file.agents[0].record.display_name = "Renamed".to_string(),
            "create that edits an agent",
        ),
        (
            Operation::Create,
            |file| {
                file.agents.push(stored_agent(
                    OWNER_ID,
                    "agent:v2:cccccccccccccccccccccccccccccccc",
                ));
                file.enabled = None;
            },
            "create that turns agents off",
        ),
        (
            Operation::Create,
            |file| {
                let mut agent = stored_agent(OWNER_ID, "agent:v2:cccccccccccccccccccccccccccccccc");
                agent.record.retired_at = Some(9);
                file.agents.push(agent);
            },
            "create of a retired agent",
        ),
        (
            Operation::Retire,
            |file| {
                file.agents[0].record.retired_at = Some(9);
                file.agents[0].record.display_name = "Renamed".to_string();
            },
            "retire that renames",
        ),
        (
            Operation::Retire,
            |file| {
                file.agents[0].record.retired_at = Some(9);
                file.agents[1].record.retired_at = Some(9);
            },
            "retire of two agents",
        ),
        (
            Operation::Retire,
            |file| {
                file.agents[0].record.retired_at = Some(9);
                file.agents[0].protection.data_key_id = format!("pdek:{}", "1".repeat(32));
            },
            "retire that changes the protection",
        ),
        (
            Operation::Retire,
            |file| file.agents.swap(0, 1),
            "retire that reorders",
        ),
        (
            Operation::Rename,
            |file| {
                file.agents[0].record.display_name = "Renamed".to_string();
                file.agents[0].record.updated_at = 9;
                file.agents[0].record.created_at = 1;
            },
            "rename that changes another field",
        ),
        (
            Operation::Rename,
            |file| {
                renewed(file);
                file.agents[0].record.display_name = "Renamed".to_string();
            },
            "rename that changes the package",
        ),
        (
            Operation::RenewHost,
            |file| renewed(file).name = "another-host".to_string(),
            "a package of another app",
        ),
        (
            Operation::RenewHost,
            |file| renewed(file).bundle_cid.clear(),
            "a package that names no bytes",
        ),
        (
            Operation::RenewHost,
            |file| {
                renewed(file);
                file.agents[0].record.display_name = "Renamed".to_string();
            },
            "a new package that renames",
        ),
        (
            Operation::RenewHost,
            |file| {
                renewed(file);
                file.agents[0].record.retired_at = Some(9);
            },
            "a new package that retires",
        ),
        (
            Operation::RenewHost,
            |file| file.agents[0].record.updated_at = 9,
            "a new package that is the same one",
        ),
    ];
    for (operation, change, name) in refused {
        assert!(!permits(operation, &before, &next(change)), "{name}");
    }
    let mut retired = next(retire_first);
    let mut again = retired.clone();
    again.sequence += 1;
    again.agents[0].record.retired_at = Some(11);
    assert!(
        !permits(Operation::Retire, &retired, &again),
        "retire happens once"
    );
    retired.schema = "elastos.agent.records/v2".to_string();
    assert!(
        !permits(Operation::Retire, &before, &retired),
        "no operation changes the schema"
    );
}

/// The first agent's package, with other bytes than before.
fn renewed(file: &mut AgentRecordsFile) -> &mut AgentHostPackage {
    let package = file.agents[0].record.agent_host_package.as_mut().unwrap();
    package.bundle_cid = "bafynextagenthostbytes".to_string();
    package
}

#[test]
fn the_writer_refuses_a_change_its_operation_does_not_permit() {
    let home = Home::new();
    enable(&home);
    let written = home.agent_bytes();
    let events = home.audit().len();
    let error = write_change(&home, Operation::Disable, |file| {
        file.enabled = None;
        file.agents.push(stored_agent(OWNER_ID, AGENT_A));
    })
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "agent file change is not one Disable permits"
    );
    assert_eq!(home.agent_bytes(), written, "nothing was written");
    assert_eq!(home.audit().len(), events, "no event was appended");
}

#[test]
fn the_writer_never_writes_a_file_a_load_would_refuse() {
    let home = Home::new();
    enable(&home);
    let written = home.agent_bytes();
    let error = write_change(&home, Operation::Create, |file| {
        file.agents
            .push(stored_agent("person:local:nobody", AGENT_A))
    })
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "agent file change refused: agent admission owner missing"
    );
    assert_eq!(home.agent_bytes(), written, "nothing was written");
}

fn owner_protection(home: &Home) -> PrincipalRootProtectionV1 {
    crate::auth::load_principal_root_protection(
        home.path(),
        &home.owner.principal_id,
        &home.owner.localhost_root,
    )
    .unwrap()
    .unwrap()
}

/// The wrap key `auth` derives for `agent` under the stored person `owner`.
fn wrap_key(home: &Home, owner: &PrincipalRecord, agent: &PrincipalRootProtectionV1) -> [u8; 32] {
    let key = crate::auth::owner_root_wrap_key(
        home.path(),
        &owner.principal_id,
        &owner.localhost_root,
        agent,
    )
    .unwrap()
    .expect("the owner has storage protection");
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&key[..]);
    bytes
}

/// A second person whose storage protection holds the same data key as the
/// Home's owner: their own Recovery Kit, wrapping the owner's key.
fn person_with_the_owners_data_key(home: &Home, principal_id: &str) -> PrincipalRecord {
    let owner = owner_protection(home);
    let archive = owner.protectors[0].archive.as_ref().unwrap();
    let mut kit = crate::auth::recovery_kit_from_archive(home.path(), archive).unwrap();
    let data_key = crate::auth::recovery_kit_data_key(&kit).unwrap();
    let person = crate::auth::store_test_human_principal(home.path(), principal_id);
    kit.principal_id = person.principal_id.clone();
    kit.localhost_root = person.localhost_root.clone();
    let salt = crate::auth::b64_url_decode(&kit.salt).unwrap();
    let nonce = crate::auth::b64_url_decode(&kit.nonce).unwrap();
    let wrapping = crate::auth::derive_recovery_wrapping_key(
        &kit.recovery_phrase,
        &salt,
        &kit.principal_id,
        &kit.localhost_root,
    )
    .unwrap();
    kit.wrapped_data_key =
        crate::auth::encrypt_aes256_gcm_bytes(&wrapping[..], &nonce, &data_key.here().unwrap()[..])
            .unwrap();
    let descriptor = json!({
        "schema": "elastos.principal.root-descriptor/v1",
        "principal_id": kit.principal_id.clone(),
        "localhost_root": kit.localhost_root.clone(),
        "data_key_id": kit.data_key_id,
        "created_at": kit.created_at,
    });
    let descriptor_nonce = [3u8; 12];
    let sealed = crate::auth::encrypt_aes256_gcm_bytes(
        &data_key.here().unwrap()[..],
        &descriptor_nonce,
        &serde_json::to_vec(&descriptor).unwrap(),
    )
    .unwrap();
    kit.encrypted_root_descriptor = format!(
        "aes-256-gcm:v1:{}:{sealed}",
        crate::auth::b64_url(&descriptor_nonce)
    );
    crate::auth::verify_recovery_kit_material(&kit).unwrap();
    let mut protection = owner.clone();
    protection.principal_id = kit.principal_id.clone();
    protection.localhost_root = kit.localhost_root.clone();
    let protector = &mut protection.protectors[0];
    protector.archive = Some(crate::auth::recovery_archive_from_kit(home.path(), &kit).unwrap());
    protector.envelope.as_mut().unwrap().wrapped_data_key = kit.wrapped_data_key.clone();
    crate::auth::store_principal_root_protection(home.path(), protection).unwrap();
    person
}

/// Opens a wrap with `wrap_key`, as the key reader of a later step will.
fn unwrap_data_key(
    wrap_key: &[u8; 32],
    envelope: &PrincipalRootProtectorEnvelopeV1,
) -> anyhow::Result<Vec<u8>> {
    Ok(crate::auth::decrypt_aes256_gcm_bytes(
        wrap_key,
        &crate::auth::b64_url_decode(&envelope.nonce)?,
        &crate::auth::b64_url_decode(&envelope.wrapped_data_key)?,
    )?
    .to_vec())
}

/// Agent storage protection is the wrap key on the agent's data key.
///
/// The wrap key's inputs are the owner, the agent id, and the agent's root.
/// The derivation also binds the agent's data key id.
/// `a_new_agent_protection_opens_under_its_own_derived_key_only` shows that a
/// key derived for another id, another root, or another data key id does not
/// open the wrap. A rename or a reopen keeps that wrap, and the stored note
/// still opens. Owner recovery on the same Home with the same owner key
/// reopens every agent of that owner and leaves every other person's agent
/// closed to the recovered owner. A new Home has no agents. Storing a
/// replaced protection does not re-wrap. A replaced owner data key makes
/// existing agent data unopenable on this Home, for an active agent and a
/// retired agent. A replaced, rolled-back or deleted agent file is not
/// detected on load yet. The sealed file holds none of the object's content
/// in plaintext. This protection makes no claim against a process of the same
/// operating-system user outside the agent's sandbox.
///
/// Claims and the tests that show them:
/// - owner, agent id, root, and data key id: `the_wrap_key_binds_each_input`
/// - the owner id, even when the data key is shared: `the_wrap_key_binds_the_owner_id`
/// - another person derives another key: `the_wrap_key_is_the_owners_alone`
/// - another id, another root, or another data key id does not open the wrap:
///   `a_new_agent_protection_opens_under_its_own_derived_key_only`
/// - a rename leaves the wrap in place: `rename_changes_display_name_only`
/// - a rename and a reopen keep the id, the root, and the note:
///   `stable_id_after_rename_and_reopen`
/// - recovery on this Home with the same owner key reopens an agent's note:
///   `owner_recovery_reopens_agent_data`
/// - that recovery reopens every agent of the owner and no other person's:
///   `owner_recovery_reopens_every_agents_data_and_no_other_persons`
/// - a new Home has no agents: `a_missing_file_means_no_agents`
/// - storing a replaced protection does not re-wrap, and a replaced owner
///   data key makes an active agent's data and a retired agent's data
///   unopenable on this Home:
///   `a_replaced_owner_data_key_does_not_rewrap_agent_data`
/// - the sealed file holds none of the object's content in plaintext:
///   `the_sealed_file_holds_none_of_the_objects_content_in_plaintext`
#[test]
fn the_wrap_key_binds_each_input() {
    let home = Home::new();
    let agent = stored_agent(OWNER_ID, AGENT_A).protection;
    let key = |agent: &PrincipalRootProtectionV1| wrap_key(&home, &home.owner, agent);
    let base = key(&agent);
    assert_eq!(key(&agent), base, "the same inputs give the same key");

    // Three pairs. Each differs from the base in one input only.
    let mut other_id = agent.clone();
    other_id.principal_id = AGENT_B.to_string();
    assert_ne!(key(&other_id), base, "the agent id is bound");

    let mut other_root = agent.clone();
    other_root.localhost_root =
        crate::auth::principal_kind_localhost_root(AGENT_B, PrincipalKind::Agent);
    assert_ne!(key(&other_root), base, "the agent root is bound");

    let mut other_key_id = agent.clone();
    other_key_id.data_key_id = format!("pdek:{}", "1".repeat(32));
    assert_ne!(key(&other_key_id), base, "the agent key id is bound");
}

#[test]
fn the_wrap_key_is_the_owners_alone() {
    let home = Home::new();
    let agent = stored_agent(OWNER_ID, AGENT_A).protection;
    let base = wrap_key(&home, &home.owner, &agent);

    let other = crate::auth::store_test_principal_root_protection(home.path(), "person:local:b");
    let other = crate::auth::stored_principal_record(home.path(), &other.principal_id)
        .unwrap()
        .unwrap();
    assert_ne!(
        wrap_key(&home, &other, &agent),
        base,
        "another person derives another key"
    );

    // A person with no storage protection derives nothing.
    let bare = crate::auth::store_test_human_principal(home.path(), "person:local:bare");
    let none = crate::auth::owner_root_wrap_key(
        home.path(),
        &bare.principal_id,
        &bare.localhost_root,
        &agent,
    );
    assert!(none.unwrap().is_none());
}

#[test]
fn the_wrap_key_binds_the_owner_id() {
    // Two people whose protections hold one and the same data key: only the
    // owner id differs between the two derivations.
    let home = Home::new();
    let twin = person_with_the_owners_data_key(&home, "person:local:twin");
    let twin_protection = crate::auth::load_principal_root_protection(
        home.path(),
        &twin.principal_id,
        &twin.localhost_root,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        twin_protection.data_key_id,
        owner_protection(&home).data_key_id,
        "the twin holds the owner's data key"
    );

    let root = crate::auth::principal_kind_localhost_root(AGENT_A, PrincipalKind::Agent);
    let (wrapped, _data_key) = protect_agent_root(home.path(), &home.owner, AGENT_A, &root, 9)
        .unwrap()
        .unwrap();
    let envelope = wrapped.protectors[0].envelope.as_ref().unwrap();
    assert!(unwrap_data_key(&wrap_key(&home, &home.owner, &wrapped), envelope).is_ok());
    assert!(
        unwrap_data_key(&wrap_key(&home, &twin, &wrapped), envelope).is_err(),
        "the owner id is bound: the twin cannot open the owner's wrap"
    );
}

/// The owner's own protection with an owner-root wrap added to it.
fn owner_protection_carrying_a_wrap(home: &Home) -> PrincipalRootProtectionV1 {
    let mut protection = owner_protection(home);
    let wrap = stored_agent(OWNER_ID, AGENT_A).protection.protectors[0].clone();
    protection.protectors.push(wrap);
    assert!(validate_principal_root_protection(&protection).is_ok());
    protection
}

#[test]
fn the_sign_in_file_never_stores_an_owner_root_wrap() {
    let home = Home::new();
    let before = home.owner_json();
    let carrying = owner_protection_carrying_a_wrap(&home);
    let error = crate::auth::store_principal_root_protection(home.path(), carrying).unwrap_err();
    assert_eq!(error.to_string(), crate::auth::OWNER_ROOT_IN_SIGN_IN_FILE);
    assert_eq!(home.owner_json(), before, "nothing was stored");
    // The owner's own protection still stores and loads.
    let own = owner_protection(&home);
    crate::auth::store_principal_root_protection(home.path(), own.clone()).unwrap();
    assert_eq!(owner_protection(&home), own);
}

#[test]
fn a_sign_in_file_holding_an_owner_root_wrap_refuses_that_protection_only() {
    let home = Home::new();
    let other = crate::auth::store_test_principal_root_protection(home.path(), "person:local:b");
    // Written past the store, as another writer of the file might.
    crate::auth::plant_principal_root_protection(
        home.path(),
        &owner_protection_carrying_a_wrap(&home),
    );
    let (owner_id, owner_root) = (&home.owner.principal_id, &home.owner.localhost_root);
    let refused = crate::auth::load_principal_root_protection(home.path(), owner_id, owner_root);
    assert_eq!(
        refused.unwrap_err().to_string(),
        crate::auth::OWNER_ROOT_IN_SIGN_IN_FILE
    );
    // No wrap key is derived from it.
    let agent = stored_agent(OWNER_ID, AGENT_B).protection;
    assert!(crate::auth::owner_root_wrap_key(home.path(), owner_id, owner_root, &agent).is_err());
    // The file still loads, the owner still signs in, and another person's
    // protection is read as before.
    crate::auth::load_auth_state(home.path()).unwrap();
    let signed_in =
        crate::auth::load_principal_for_proof_binding(home.path(), &home.owner.proof_binding_id)
            .unwrap();
    assert_eq!(signed_in.principal_id, OWNER_ID);
    let theirs = crate::auth::load_principal_root_protection(
        home.path(),
        &other.principal_id,
        &other.localhost_root,
    );
    assert_eq!(theirs.unwrap(), Some(other));
}

fn wrap_data_key(
    wrap_key: &[u8; 32],
    data_key: &[u8; 32],
) -> anyhow::Result<PrincipalRootProtectorEnvelopeV1> {
    let (nonce, wrapped_data_key) = crate::auth::wrap_agent_data_key(wrap_key, data_key)?;
    Ok(PrincipalRootProtectorEnvelopeV1 {
        cipher: DEFAULT_PRINCIPAL_ROOT_CIPHER.to_string(),
        kdf: OWNER_ROOT_KDF.to_string(),
        salt: OWNER_ROOT_ENVELOPE_SALT.to_string(),
        nonce: crate::auth::b64_url(&nonce),
        wrapped_data_key,
    })
}

#[test]
fn two_wraps_of_one_key_differ() {
    let (wrap_key, data_key) = ([7u8; 32], [9u8; 32]);
    let first = wrap_data_key(&wrap_key, &data_key).unwrap();
    let second = wrap_data_key(&wrap_key, &data_key).unwrap();
    assert_ne!(first.nonce, second.nonce, "each wrap draws its own nonce");
    assert_ne!(first.wrapped_data_key, second.wrapped_data_key);
    for envelope in [first, second] {
        assert_eq!(unwrap_data_key(&wrap_key, &envelope).unwrap(), data_key);
    }
}

#[test]
fn a_new_agent_protection_opens_under_its_own_derived_key_only() {
    let home = Home::new();
    let root = crate::auth::principal_kind_localhost_root(AGENT_A, PrincipalKind::Agent);
    let (protection, _minted_key) = protect_agent_root(home.path(), &home.owner, AGENT_A, &root, 9)
        .unwrap()
        .unwrap();
    let mut agent = stored_agent(OWNER_ID, AGENT_A);
    agent.protection = protection.clone();
    assert!(protection_is_sound(&agent), "create's protection loads");

    let envelope = protection.protectors[0].envelope.as_ref().unwrap();
    let data_key = unwrap_data_key(&wrap_key(&home, &home.owner, &protection), envelope).unwrap();
    assert_eq!(
        crate::auth::principal_data_key_id(&data_key),
        protection.data_key_id,
        "the wrap holds the key the protection names"
    );

    let mut other = protection.clone();
    other.principal_id = AGENT_B.to_string();
    assert!(
        unwrap_data_key(&wrap_key(&home, &home.owner, &other), envelope).is_err(),
        "a key derived for another agent opens nothing"
    );

    let mut other_root = protection.clone();
    other_root.localhost_root =
        crate::auth::principal_kind_localhost_root(AGENT_B, PrincipalKind::Agent);
    assert!(
        unwrap_data_key(&wrap_key(&home, &home.owner, &other_root), envelope).is_err(),
        "a key derived for another root opens nothing"
    );

    let mut other_key_id = protection.clone();
    other_key_id.data_key_id = format!("pdek:{}", "1".repeat(32));
    assert!(
        unwrap_data_key(&wrap_key(&home, &home.owner, &other_key_id), envelope).is_err(),
        "a key derived for another data key id opens nothing"
    );
}

/// The reason of a named refusal.
fn refusal_of<T>(result: anyhow::Result<T>) -> String {
    let error = match result {
        Err(error) => error,
        Ok(_) => panic!("the operation was not refused"),
    };
    if let Some(refused) = error.downcast_ref::<Refused>() {
        return refused.0.clone();
    }
    if let Some(named) = error.downcast_ref::<Named>() {
        return named.to_string();
    }
    panic!("the refusal has no type: {error}");
}

fn turn_on(home: &Home) {
    assert!(set_enabled_in_any_build(home.path(), &home.caller(), true, 9).unwrap());
}

fn loaded(home: &Home) -> AgentRecordsFile {
    match home.load() {
        AgentFile::Loaded(file) => *file,
        other => panic!("the agent file did not load: {other:?}"),
    }
}

#[test]
fn turning_agents_on_or_off_writes_once_and_names_the_owner() {
    let home = Home::new();
    assert!(!set_enabled_in_any_build(home.path(), &home.caller(), false, 9).unwrap());
    assert!(
        !home.agent_file().exists(),
        "off when already off writes nothing"
    );

    turn_on(&home);
    turn_on(&home);
    let file = loaded(&home);
    assert_eq!(file.sequence, 1, "on when already on writes nothing");
    assert_eq!(
        file.enabled,
        Some(Enabled {
            by: OWNER_ID.to_string(),
            at: 9
        })
    );

    assert!(!set_enabled_in_any_build(home.path(), &home.caller(), false, 11).unwrap());
    let file = loaded(&home);
    assert_eq!((file.sequence, file.enabled), (2, None));
    let events = home.agent_events();
    let seen: Vec<(&str, Option<&str>)> = events
        .iter()
        .map(|event| (event.event_type.as_str(), event.principal_id.as_deref()))
        .collect();
    assert_eq!(
        seen,
        [
            ("agent.records.enable", Some(OWNER_ID)),
            ("agent.records.disable", Some(OWNER_ID)),
        ]
    );
}

#[test]
fn only_an_admin_person_turns_agents_on() {
    let home = Home::new();
    let guest = crate::auth::store_test_human_principal(home.path(), "person:local:guest");
    let as_guest = Caller {
        principal_id: &guest.principal_id,
        proof_binding_id: &guest.proof_binding_id,
        session_id: SESSION_ID,
    };
    assert_eq!(
        refusal_of(set_enabled_in_any_build(home.path(), &as_guest, true, 9)),
        NOT_AN_ADMIN
    );
    // The admin's id on a binding that is not theirs is no stored person.
    let wrong_binding = Caller {
        proof_binding_id: &guest.proof_binding_id,
        ..home.caller()
    };
    assert_eq!(
        refusal_of(set_enabled_in_any_build(
            home.path(),
            &wrong_binding,
            true,
            9
        )),
        NOT_A_PERSON
    );
    assert!(!home.agent_file().exists(), "a refusal writes nothing");
}

fn request(request_id: &str) -> CreateRequest {
    CreateRequest {
        display_name: "Helper".to_string(),
        agent_host: "agent-host".to_string(),
        request_id: request_id.to_string(),
    }
}

/// Stands in for the Agent Host check, which has its own tests.
fn admit(agent_host: &str) -> anyhow::Result<VerifiedAgentHost> {
    Ok(VerifiedAgentHost::unchecked_for_test(
        agent_host,
        "bafyagenthost",
        "bafyagenthostbytes",
    ))
}

fn create_as(home: &Home, caller: &Caller<'_>, request_id: &str) -> anyhow::Result<AgentView> {
    create_in_any_build(home.path(), caller, &request(request_id), admit, 9)
}

fn create_one(home: &Home, request_id: &str) -> AgentView {
    create_as(home, &home.caller(), request_id).unwrap()
}

#[cfg(feature = "prototype-agents")]
fn create_real(home: &Home, request_id: &str) -> AgentView {
    create(home.path(), &home.caller(), &request(request_id), admit, 9).unwrap()
}

fn write_note(home: &Home, agent_id: &str, bytes: &[u8]) -> (String, String, PathBuf) {
    // The sign-in load includes agent principals when the feature is on, and
    // in a build without it only for a dispatch fixture. The note is still
    // written by the real root writer.
    DISPATCH_FIXTURES
        .get_or_init(|| Mutex::new(std::collections::HashSet::new()))
        .lock()
        .unwrap()
        .insert(home.path().to_path_buf());
    let root = crate::auth::principal_stored_localhost_root(Some(home.path()), agent_id).unwrap();
    let uri = format!("{root}/journal/stable-id.txt");
    let path = elastos_common::localhost::rooted_localhost_fs_path(home.path(), &uri).unwrap();
    crate::auth::write_principal_root_object(home.path(), agent_id, &root, &uri, &path, bytes)
        .unwrap();
    (root, uri, path)
}

#[cfg(feature = "prototype-agents")]
fn write_agent_note(home: &Home, agent_id: &str) -> (String, String, PathBuf) {
    write_note(home, agent_id, b"agent-owned data")
}

#[cfg(feature = "prototype-agents")]
fn assert_agent_note(home: &Home, agent_id: &str, root: &str, uri: &str, path: &Path) {
    assert_eq!(
        crate::auth::read_principal_root_object(home.path(), agent_id, root, uri, path).unwrap(),
        b"agent-owned data"
    );
}

/// A second admin person with storage protection, in the same Home.
fn second_person(home: &Home, principal_id: &str) -> PrincipalRecord {
    crate::auth::store_test_principal_root_protection(home.path(), principal_id);
    make_admin(home.path(), principal_id);
    crate::auth::stored_principal_record(home.path(), principal_id)
        .unwrap()
        .unwrap()
}

fn caller_of(person: &PrincipalRecord) -> Caller<'_> {
    Caller {
        principal_id: &person.principal_id,
        proof_binding_id: &person.proof_binding_id,
        session_id: SESSION_ID,
    }
}

/// A valid Home with agents on and one agent, written with no feature check,
/// so a build without the feature can be shown a file it would otherwise
/// serve. Returns the agent's id.
#[cfg(not(feature = "prototype-agents"))]
pub(crate) fn plant_enabled_home_with_one_agent(
    data_dir: &Path,
    principal_id: &str,
    proof_binding_id: &str,
) -> String {
    let caller = Caller {
        principal_id,
        proof_binding_id,
        session_id: SESSION_ID,
    };
    set_enabled_in_any_build(data_dir, &caller, true, 9).unwrap();
    create_in_any_build(data_dir, &caller, &request("request-fixture"), admit, 9)
        .unwrap()
        .agent_id
}

#[cfg(not(feature = "prototype-agents"))]
#[test]
fn a_writer_pause_is_armed_until_its_guard_drops() {
    let dir = tempfile::tempdir().unwrap();
    let guard = arm_agent_writer_pause(dir.path(), PAUSE_BEFORE_STORE);
    assert!(!agent_writer_pause_arrived(dir.path()));
    drop(guard);
    assert!(!agent_writer_pause_arrived(dir.path()));
}

const REMOVED_LOCK_TEST: &str = "agents::tests::a_waiter_does_not_hold_a_removed_agents_lock";

fn trace_opened_agents_lock(file: &std::fs::File) {
    let Ok(path) = std::env::var("U5_AGENT_LOCK_OPENED") else {
        return;
    };
    if std::fs::symlink_metadata(&path).is_ok() {
        return;
    }
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().expect("opened agents lock");
    std::fs::write(path, format!("{} {}", meta.dev(), meta.ino())).expect("record opened lock");
}

fn parse_lock_identity(text: &str) -> (u64, u64) {
    let mut parts = text.split_whitespace();
    (
        parts.next().expect("device").parse().expect("device"),
        parts.next().expect("inode").parse().expect("inode"),
    )
}

/// The re-exec'd half of the removed-lock row. It is a create: it takes the
/// same lock an import holds, and it keeps that lock until the parent says
/// to drop it.
fn removed_lock_waiter() {
    set_agent_lock_opened_trace(Some(trace_opened_agents_lock));
    let home = PathBuf::from(std::env::var("U5_LOCK_HOME").expect("home"));
    let held_path = std::env::var("U5_LOCK_HELD").expect("held");
    let release = PathBuf::from(std::env::var("U5_LOCK_RELEASE").expect("release"));
    let lock = acquire_agent_lock(&home, true).expect("the waiter takes the agents lock");
    let (dev, ino) = agent_lock_identity(&lock);
    std::fs::write(&held_path, format!("{dev} {ino}")).expect("record the held lock");
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(30) {
        if release.is_file() {
            drop(lock);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("the remover did not release the waiter");
}

struct StopChild(std::process::Child);

impl Drop for StopChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for_lock_note(path: &Path, child: &mut std::process::Child) -> String {
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_secs(15) {
        if let Ok(text) = std::fs::read_to_string(path) {
            if !text.is_empty() {
                return text;
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => panic!("waiter exited early: {status}"),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(error) => panic!("waiter status: {error}"),
        }
    }
    panic!("timed out waiting for {}", path.display());
}

/// One process holds the import lock and removes it while another process is
/// waiting on that file. The waiter is a create. The two do not hold the
/// lock together afterwards: the waiter's file is the one at the path, and
/// a second open cannot lock it.
#[test]
fn a_waiter_does_not_hold_a_removed_agents_lock() {
    if std::env::var("U5_LOCK_ROLE").ok().as_deref() == Some("waiter") {
        removed_lock_waiter();
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    std::fs::create_dir(&home).unwrap();
    let opened = root.path().join("opened");
    let held = root.path().join("held");
    let release = root.path().join("release");
    let remover = acquire_agent_lock(&home, false).expect("the import takes the agents lock");
    let remover_id = agent_lock_identity(&remover);
    let mut child = StopChild(
        std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args(["--exact", REMOVED_LOCK_TEST])
            .env("U5_LOCK_ROLE", "waiter")
            .env("U5_LOCK_HOME", &home)
            .env("U5_AGENT_LOCK_OPENED", &opened)
            .env("U5_LOCK_HELD", &held)
            .env("U5_LOCK_RELEASE", &release)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("re-exec the waiter"),
    );
    let opened_text = wait_for_lock_note(&opened, &mut child.0);
    assert_eq!(
        parse_lock_identity(&opened_text),
        remover_id,
        "the waiter opened the lock the import holds"
    );
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(
        !held.is_file(),
        "the waiter took the lock while the import still held it"
    );
    assert!(
        child.0.try_wait().expect("waiter status").is_none(),
        "the waiter exited before the import removed the lock"
    );
    drop(remover);
    let held_text = wait_for_lock_note(&held, &mut child.0);
    let (dev, ino) = parse_lock_identity(&held_text);
    let path = agent_file_path(&home)
        .unwrap()
        .with_file_name(format!("{AGENT_RECORDS_FILE}.lock"));
    use std::os::unix::fs::MetadataExt;
    let current = std::fs::symlink_metadata(&path)
        .ok()
        .filter(|meta| meta.is_file());
    let same = current
        .as_ref()
        .is_some_and(|meta| meta.dev() == dev && meta.ino() == ino);
    let second_took_it = if same {
        crate::host_lock::FileLock::try_exclusive(std::fs::File::open(&path).unwrap()).is_ok()
    } else {
        crate::auth_state_files::open_regular_lock_file(&path, "agent records")
            .ok()
            .and_then(|file| crate::host_lock::FileLock::try_exclusive(file).ok())
            .is_some()
    };
    assert!(
        same && !second_took_it,
        "the waiter and a second process hold the agents lock together (same={same}, second={second_took_it}, waiter={dev}:{ino})"
    );
    std::fs::write(&release, b"go").unwrap();
    let status = elastos_common::test_process::finish(&mut child.0, None)
        .unwrap_or_else(|error| panic!("waiter: {error}"))
        .status;
    assert!(status.success(), "waiter failed: {status}");
}

struct ClearDisplace;

impl Drop for ClearDisplace {
    fn drop(&mut self) {
        displace_agent_lock_on_the_next_tries(0);
    }
}

#[test]
fn a_lock_that_keeps_changing_is_refused_by_name() {
    let _clear = ClearDisplace;
    let dir = tempfile::tempdir().unwrap();
    displace_agent_lock_on_the_next_tries(AGENT_LOCK_IDENTITY_TRIES);
    let error = match acquire_agent_lock(dir.path(), true) {
        Ok(_lock) => panic!("the lock settled"),
        Err(error) => error,
    };
    assert_eq!(error.to_string(), AGENTS_LOCK_CHANGED);
    let settled = acquire_agent_lock(dir.path(), false).expect("a settled lock is taken");
    drop(settled);
    assert!(
        agent_file_path(dir.path())
            .unwrap()
            .symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
        "the agents file stays absent"
    );
}

fn plain_bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

fn assert_plain_unreadable(bytes: &[u8]) {
    assert_eq!(owners_in_plain_json(bytes), Err(DOES_NOT_PARSE));
    let home = Home::new();
    let path = home.agent_file();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, bytes).unwrap();
    set_mode(&path, 0o600);
    let error = plain_owner_names(home.path()).expect_err("an unreadable agents file");
    assert_eq!(error.to_string(), AGENTS_FILE_UNREADABLE);
}

fn plain_record(owner: &str, retired_at: Option<Value>) -> Value {
    let mut record = json!({ "owner": owner });
    if let Some(retired_at) = retired_at {
        record["retired_at"] = retired_at;
    }
    json!({
        "schema": AGENT_RECORDS_SCHEMA,
        "agents": [{ "record": record }]
    })
}

#[test]
fn a_plain_file_from_a_newer_home_is_unreadable() {
    let newer = plain_bytes(&json!({
        "schema": "elastos.agent.records/v2",
        "agents": [{ "record": { "owner": OWNER_ID } }]
    }));
    assert_plain_unreadable(&newer);
    let missing = plain_bytes(&json!({
        "agents": [{ "record": { "owner": OWNER_ID } }]
    }));
    assert_plain_unreadable(&missing);
}

#[test]
fn a_plain_entry_without_a_record_is_unreadable() {
    assert_plain_unreadable(&plain_bytes(&json!({
        "schema": AGENT_RECORDS_SCHEMA,
        "agents": [{ "owner": OWNER_ID }]
    })));
}

#[test]
fn a_plain_entry_without_an_owner_string_is_unreadable() {
    assert_plain_unreadable(&plain_bytes(&json!({
        "schema": AGENT_RECORDS_SCHEMA,
        "agents": [{ "record": {} }]
    })));
    assert_plain_unreadable(&plain_bytes(&json!({
        "schema": AGENT_RECORDS_SCHEMA,
        "agents": [{ "record": { "owner": 4 } }]
    })));
    assert_plain_unreadable(&plain_bytes(&json!({
        "schema": AGENT_RECORDS_SCHEMA,
        "agents": [{ "record": { "owner": null } }]
    })));
}

#[test]
fn a_plain_retired_at_that_is_not_absent_null_or_unsigned_is_unreadable() {
    for retired_at in [json!(false), json!("4"), json!(-1), json!(1.5), json!([])] {
        assert_plain_unreadable(&plain_bytes(&plain_record(OWNER_ID, Some(retired_at))));
    }
}

#[test]
fn a_plain_file_of_today_still_names_its_owner() {
    let absent = owners_in_plain_json(&plain_bytes(&plain_record(OWNER_ID, None))).unwrap();
    assert_eq!(absent, vec![(OWNER_ID.to_string(), false)]);
    let null_retired =
        owners_in_plain_json(&plain_bytes(&plain_record(OWNER_ID, Some(json!(null))))).unwrap();
    assert_eq!(null_retired, vec![(OWNER_ID.to_string(), false)]);
    let retired =
        owners_in_plain_json(&plain_bytes(&plain_record(OWNER_ID, Some(json!(4))))).unwrap();
    assert_eq!(retired, vec![(OWNER_ID.to_string(), true)]);

    let home = Home::new();
    let caller = home.caller();
    set_enabled_in_any_build(home.path(), &caller, true, 9).unwrap();
    create_in_any_build(
        home.path(),
        &caller,
        &request("request-plain-today"),
        admit,
        9,
    )
    .unwrap();
    let owners = owners_in_plain_json(&home.agent_bytes()).expect("a file this Runtime writes");
    assert_eq!(owners, vec![(OWNER_ID.to_string(), false)]);
}

#[test]
fn a_missing_agent_file_is_checked_before_windows_refuses_custody() {
    let source = include_str!("../agents.rs");
    let missing = source
        .find("NotFound => return Ok(None)")
        .expect("the read names a missing file");
    let windows = source
        .find("agent file custody is unsupported on Windows")
        .expect("Windows still refuses a file that is there");
    assert!(
        missing < windows,
        "a missing file returns before Windows refuses custody"
    );
}

#[test]
fn the_refusal_names_the_count_and_what_to_do() {
    // The same words with the feature on and off: this Home has no Retire control.
    assert_eq!(
        agents_would_stop_opening(1),
        "1 agent on this Home would stop opening, so nothing was changed. Use this Recovery Kit on another Home instead."
    );
    assert_eq!(
        agents_would_stop_opening(2),
        "2 agents on this Home would stop opening, so nothing was changed. Use this Recovery Kit on another Home instead."
    );
    assert_eq!(
        agents_use_a_key_not_in_a_kit(1),
        "1 agent on this Home uses a key this Home can't put in a Recovery Kit yet, so nothing was changed."
    );
    assert_eq!(
        agents_use_a_key_not_in_a_kit(2),
        "2 agents on this Home use a key this Home can't put in a Recovery Kit yet, so nothing was changed."
    );
    assert!(!agents_would_stop_opening(1).contains("Retire"));
    assert!(!agents_use_a_key_not_in_a_kit(1).contains("Retire"));
    assert_eq!(
        agents_would_belong_to_nobody(1),
        "1 agent on this Home would belong to nobody. This recovery changes the owner id its record names."
    );
    assert_eq!(
        agents_would_belong_to_nobody(2),
        "2 agents on this Home would belong to nobody. This recovery changes the owner id their records name."
    );
}

/// One agent whose note opens under the owner's current key. The caller has
/// already stored that owner's protection. The owner is an admin.
#[cfg(feature = "prototype-agents")]
pub(crate) struct PlantedAgent {
    pub agent_id: String,
    pub root: String,
    pub uri: String,
    pub path: PathBuf,
    pub note: Vec<u8>,
}

#[cfg(feature = "prototype-agents")]
pub(crate) fn plant_opening_agent(
    data_dir: &Path,
    owner_id: &str,
    request_id: &str,
) -> PlantedAgent {
    let owner = crate::auth::stored_principal_record(data_dir, owner_id)
        .unwrap()
        .unwrap();
    let caller = Caller {
        principal_id: owner_id,
        proof_binding_id: &owner.proof_binding_id,
        session_id: "session:plant",
    };
    set_enabled_in_any_build(data_dir, &caller, true, 9).unwrap();
    let agent_id = create_in_any_build(data_dir, &caller, &request(request_id), admit, 10)
        .unwrap()
        .agent_id;
    let note = b"note-opens-under-the-key-in-force".to_vec();
    DISPATCH_FIXTURES
        .get_or_init(|| Mutex::new(std::collections::HashSet::new()))
        .lock()
        .unwrap()
        .insert(data_dir.to_path_buf());
    let root = crate::auth::principal_stored_localhost_root(Some(data_dir), &agent_id).unwrap();
    let uri = format!("{root}/journal/stable-id.txt");
    let path = elastos_common::localhost::rooted_localhost_fs_path(data_dir, &uri).unwrap();
    crate::auth::write_principal_root_object(data_dir, &agent_id, &root, &uri, &path, &note)
        .unwrap();
    assert_eq!(
        crate::auth::read_principal_root_object(data_dir, &agent_id, &root, &uri, &path).unwrap(),
        note,
        "the planted note opens under the key in force"
    );
    PlantedAgent {
        agent_id,
        root,
        uri,
        path,
        note,
    }
}

/// The same plant, then the agent is retired. The note still opens: retirement
/// keeps the wrap. The note is data the owner already stopped using.
#[cfg(feature = "prototype-agents")]
pub(crate) fn plant_retired_agent(
    data_dir: &Path,
    owner_id: &str,
    request_id: &str,
) -> PlantedAgent {
    let planted = plant_opening_agent(data_dir, owner_id, request_id);
    let owner = crate::auth::stored_principal_record(data_dir, owner_id)
        .unwrap()
        .unwrap();
    let caller = Caller {
        principal_id: owner_id,
        proof_binding_id: &owner.proof_binding_id,
        session_id: "session:plant",
    };
    retire_in_any_build(data_dir, &caller, &planted.agent_id, 11).unwrap();
    assert_eq!(
        crate::auth::read_principal_root_object(
            data_dir,
            &planted.agent_id,
            &planted.root,
            &planted.uri,
            &planted.path
        )
        .unwrap(),
        planted.note,
        "a retired agent's note still opens under the key that wrapped it"
    );
    planted
}

#[test]
fn a_create_leaves_one_record_and_one_protection_in_the_agent_file_only() {
    let home = Home::new();
    turn_on(&home);
    let owner_before = home.owner_json_without_audit();
    let created = create_one(&home, "request-1");

    let file = loaded(&home);
    let [agent] = file.agents.as_slice() else {
        panic!("one agent is stored");
    };
    let record = &agent.record;
    assert_eq!(view(agent), created);
    assert!(crate::auth::validate_agent_id(&record.principal_id).is_ok());
    assert_eq!(record.owner.as_deref(), Some(OWNER_ID));
    assert_eq!(record.kind, PrincipalKind::Agent);
    assert_eq!(record.role, RuntimePrincipalRole::Guest);
    assert_eq!(record.proof_binding.kind, ProofBindingKind::AgentAdmission);
    assert_eq!(record.proof_binding.subject, record.principal_id);
    assert_eq!(
        record.localhost_root,
        crate::auth::principal_kind_localhost_root(&record.principal_id, PrincipalKind::Agent)
    );
    assert_eq!(record.request_id.as_deref(), Some("request-1"));
    assert_eq!(record.display_name, "Helper");
    assert_eq!(
        record.agent_host_package,
        Some(AgentHostPackage {
            name: "agent-host".to_string(),
            registry_cid: "bafyagenthost".to_string(),
            bundle_cid: "bafyagenthostbytes".to_string(),
        })
    );
    assert_eq!((record.retired_at, record.version), (None, 1));

    // The one protection opens under the owner's derived key.
    let protection = &agent.protection;
    let envelope = protection.protectors[0].envelope.as_ref().unwrap();
    let data_key = unwrap_data_key(&wrap_key(&home, &home.owner, protection), envelope).unwrap();
    assert_eq!(
        crate::auth::principal_data_key_id(&data_key),
        protection.data_key_id
    );

    // The owner's file gained an audit event and nothing else.
    assert_eq!(home.owner_json_without_audit(), owner_before);
    let owner_json = home.owner_json();
    assert!(!owner_json.to_string().contains("\"owner_root\""));
    for stored in ["principals", "principal_root_protections", "sessions"] {
        assert!(
            !owner_json[stored]
                .to_string()
                .contains(&record.principal_id),
            "the owner's {stored} do not name the agent"
        );
    }
    let events = home.agent_events();
    let event = events.last().unwrap();
    assert_eq!(event.event_type, "agent.record.create");
    assert_eq!(
        event.principal_id.as_deref(),
        Some(record.principal_id.as_str())
    );
    assert_eq!(
        event.proof_binding_id.as_deref(),
        Some(home.owner.proof_binding_id.as_str())
    );
    assert_eq!(event.session_id.as_deref(), Some(SESSION_ID));
    assert_eq!(event.reason, promised_audit_reason(&home, 2));
    assert_eq!(events.len(), 2, "one event for enable and one for create");
}

#[test]
fn the_list_returns_whether_each_agent_is_on() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-list");
    let caller = home.caller();
    let off = serde_json::json!({ "agents": list_in_any_build(home.path(), &caller).unwrap() });
    assert_eq!(off["agents"][0]["agent_id"], json!(created.agent_id));
    assert_eq!(
        off["agents"][0]["active"],
        json!(false),
        "the_list_returns_whether_each_agent_is_on"
    );
    write_change(&home, Operation::SetActive, |file| {
        let agent = &mut file.agents[0];
        agent.active = true;
        agent.record.updated_at = 10;
    })
    .unwrap();
    // On disk an agent that is on omits the field. The list still says on.
    let stored: Value = serde_json::from_slice(&home.agent_bytes()).unwrap();
    assert!(stored["agents"][0].get("active").is_none());
    let on = serde_json::json!({
        "agents": list_in_any_build(home.path(), &home.caller()).unwrap()
    });
    assert_eq!(
        on["agents"][0]["active"],
        json!(true),
        "the_list_returns_whether_each_agent_is_on"
    );
}

#[test]
fn a_failed_save_leaves_neither_the_record_nor_the_protection() {
    let home = Home::new();
    turn_on(&home);
    let written = home.agent_bytes();
    let auth_dir = home.agent_file().parent().unwrap().to_path_buf();
    set_mode(&auth_dir, 0o500);
    let result = create_as(&home, &home.caller(), "request-1");
    set_mode(&auth_dir, 0o700);
    assert!(result.is_err(), "the save failed");
    assert_eq!(home.agent_bytes(), written);
    assert!(loaded(&home).agents.is_empty());
    assert_eq!(home.agent_events().len(), 1, "no create event");
}

#[test]
fn the_same_request_returns_the_same_agent_and_a_changed_body_is_refused() {
    let home = Home::new();
    turn_on(&home);
    let first = create_one(&home, "request-1");
    let written = home.agent_bytes();
    let events = home.audit().len();

    assert_eq!(create_one(&home, "request-1"), first);
    assert_eq!(home.agent_bytes(), written, "a repeat writes nothing");
    assert_eq!(home.audit().len(), events, "a repeat appends no event");

    for change in [
        (|body: &mut CreateRequest| body.display_name = "Other".to_string())
            as fn(&mut CreateRequest),
        |body| body.agent_host = "other-host".to_string(),
    ] {
        let mut body = request("request-1");
        change(&mut body);
        let result = create_in_any_build(home.path(), &home.caller(), &body, admit, 9);
        assert_eq!(refusal_of(result), REQUEST_ID_REUSED);
    }
    assert_eq!(home.agent_bytes(), written);

    // The same owner, name and package under another request id: a new agent.
    let second = create_one(&home, "request-2");
    assert_ne!(second.agent_id, first.agent_id);
    let file = loaded(&home);
    assert_ne!(
        file.agents[0].record.localhost_root,
        file.agents[1].record.localhost_root
    );

    // A request id belongs to its owner: another person may use the same one.
    let other = second_person(&home, "person:local:other-owner");
    let theirs = create_as(&home, &caller_of(&other), "request-1").unwrap();
    assert_ne!(theirs.agent_id, first.agent_id);
}

#[test]
fn two_racing_creates_with_one_request_id_leave_one_agent() {
    let home = Home::new();
    turn_on(&home);
    let ids: Vec<String> = std::thread::scope(|scope| {
        let racers: Vec<_> = (0..2)
            .map(|_| scope.spawn(|| create_one(&home, "request-1").agent_id))
            .collect();
        racers
            .into_iter()
            .map(|racer| racer.join().unwrap())
            .collect()
    });
    assert_eq!(ids[0], ids[1]);
    let file = loaded(&home);
    assert_eq!((file.agents.len(), file.sequence), (1, 2));
}

#[cfg(not(feature = "prototype-agents"))]
#[test]
fn sign_agent_envelope_refuses_without_the_feature() {
    let home = Home::new();
    assert_eq!(
        crate::agents::agent_did_for_principal(home.path(), AGENT_A).unwrap(),
        None
    );
    let error = crate::agent_signing_key::sign_agent_envelope(
        home.path(),
        OWNER_ID,
        AGENT_A,
        "elastos.agent.signing-key.test/v1",
        b"unit-1",
    )
    .unwrap_err();
    assert_eq!(error.to_string(), FEATURE_OFF);
}

/// Check the symbols required by the agent implementation.
/// On the parent, `agent_did` is Null and `signing-key.json` is absent, so the
/// assertions fail; this body does not name Unit 1 modules or accessors.
#[cfg(feature = "prototype-agents")]
#[test]
fn create_records_agent_signing_key_and_admission_refuses_pre_u2() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::new();
    // Parent `Home::new()` leaves the temp root to the process umask. Profile
    // authority writes need an owner-only directory, so this portable test
    // sets that mode itself.
    set_mode(home.path(), 0o700);
    let (_, device_did) = elastos_identity::load_or_create_did(home.path()).unwrap();
    let profile_did = crate::collaboration_profile_authority::test_plant_profile_authority(
        home.path(),
        OWNER_ID,
        &home.owner.localhost_root,
        "Owner",
        None,
        9,
    )
    .unwrap()
    .document()
    .profile_did
    .clone();
    let (host, host_cid) = host_capsule(
        crate::agent_admission::tests::AGENT_HOST,
        b"agent host entrypoint",
    );
    turn_on(&home);
    let admit_host = |name: &str| {
        Ok(
            crate::agent_admission::VerifiedAgentHost::unchecked_for_test(
                name,
                crate::agent_admission::tests::AGENT_HOST_CID,
                &host_cid,
            ),
        )
    };
    let mut body = request("request-signing-key");
    body.agent_host = crate::agent_admission::tests::AGENT_HOST.to_string();
    let created = create(home.path(), &home.caller(), &body, admit_host, 9).unwrap();
    let agent_did = serde_json::to_value(&created).unwrap()["agent_did"]
        .as_str()
        .expect("created agent carries agent_did")
        .to_string();
    assert!(agent_did.starts_with("did:key:z6Mk"), "{agent_did}");
    assert_ne!(agent_did, device_did);
    assert_ne!(agent_did, profile_did);
    let root = crate::auth::principal_kind_localhost_root(&created.agent_id, PrincipalKind::Agent);
    let key_path = elastos_common::localhost::rooted_localhost_fs_path(
        home.path(),
        &format!("{root}/.AppData/ElastOS/Agent/signing-key.json"),
    )
    .unwrap();
    let meta = std::fs::metadata(&key_path).expect("signing-key.json exists");
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    let on_disk = std::fs::read(&key_path).unwrap();
    let text = String::from_utf8_lossy(&on_disk);
    assert!(text.contains("elastos.principal-root.object/v1"));
    assert!(!text.contains("signing_seed_hex"));
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    let mut records: Value = serde_json::from_slice(&home.agent_bytes()).unwrap();
    records["agents"][0]
        .as_object_mut()
        .unwrap()
        .remove("agent_did");
    home.plant_audited(&records, records["sequence"].as_u64().unwrap() + 1);
    let _ = std::fs::remove_file(&key_path);
    assert_eq!(
        admit_walked(
            home.path(),
            home.path(),
            host.path(),
            Some(OWNER_ID),
            Some(created.agent_id.as_str()),
        )
        .unwrap_err()
        .to_string(),
        "this agent has no recorded signing key, so no launch can verify its identity"
    );
}

#[cfg(feature = "prototype-agents")]
#[test]
fn admitted_agent_actor_did_matches_and_signs() {
    let home = Home::new();
    let (host, host_cid) = host_capsule(
        crate::agent_admission::tests::AGENT_HOST,
        b"agent host entrypoint",
    );
    turn_on(&home);
    let admit_host = |name: &str| {
        Ok(
            crate::agent_admission::VerifiedAgentHost::unchecked_for_test(
                name,
                crate::agent_admission::tests::AGENT_HOST_CID,
                &host_cid,
            ),
        )
    };
    let mut body = request("request-admit-sign");
    body.agent_host = crate::agent_admission::tests::AGENT_HOST.to_string();
    let created = create(home.path(), &home.caller(), &body, admit_host, 9).unwrap();
    let agent_did = created
        .agent_did
        .clone()
        .expect("created agent carries agent_did");
    assert_eq!(
        crate::agents::agent_did_for_principal(home.path(), &created.agent_id).unwrap(),
        Some(agent_did.clone())
    );
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    let admitted = admit_walked(
        home.path(),
        home.path(),
        host.path(),
        Some(OWNER_ID),
        Some(created.agent_id.as_str()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(admitted.into_parts().5.identity().1, agent_did);
    let stored = stored_created(&home, &created.agent_id);
    let data_key = crate::auth::open_agent_root_data_key(home.path(), &stored.protection).unwrap();
    let verified_did: String =
        crate::agent_signing_key::verify_agent_signing_key(home.path(), &stored, &data_key)
            .unwrap();
    assert_eq!(verified_did, agent_did);
    let domain = "elastos.agent.signing-key.test/v1";
    let payload = b"unit-1";
    let signature = crate::agent_signing_key::sign_agent_envelope(
        home.path(),
        OWNER_ID,
        &created.agent_id,
        domain,
        payload,
    )
    .unwrap();
    let policy = crate::signature_envelope::SignaturePolicy {
        required: &["ed25519"],
        optional: &[],
    };
    let (verified_payload, signer_did) =
        crate::signature_envelope::verify_envelope(&signature, domain, &policy).unwrap();
    assert_eq!(verified_payload, payload);
    assert_eq!(signer_did, agent_did);

    // After an exchange a run has the same identity, and another key signs.
    exchange_key(
        home.path(),
        &home.caller(),
        &created.agent_id,
        11,
        || Ok(()),
    )
    .unwrap();
    let admitted = admit_walked(
        home.path(),
        home.path(),
        host.path(),
        Some(OWNER_ID),
        Some(created.agent_id.as_str()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(admitted.into_parts().5.identity().1, agent_did);
    let signature = crate::agent_signing_key::sign_agent_envelope(
        home.path(),
        OWNER_ID,
        &created.agent_id,
        domain,
        payload,
    )
    .unwrap();
    let (_, signer_did) =
        crate::signature_envelope::verify_envelope(&signature, domain, &policy).unwrap();
    assert_ne!(signer_did, agent_did);
    assert_eq!(
        live_agent_signing_did(home.path(), OWNER_ID, &created.agent_id).unwrap(),
        Some(signer_did)
    );
}

/// An owner exchanges a stolen key of an agent. The agent stays the same one,
/// and the stolen key opens and signs nothing more for it.
#[cfg(feature = "prototype-agents")]
#[test]
fn an_agent_keeps_its_identity_when_its_key_is_exchanged() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-exchange");
    let other = create_one(&home, "request-other");
    let key_file = |number: &str| {
        let root =
            crate::auth::principal_kind_localhost_root(&created.agent_id, PrincipalKind::Agent);
        elastos_common::localhost::rooted_localhost_fs_path(
            home.path(),
            &format!("{root}/.AppData/ElastOS/Agent/signing-key{number}.json"),
        )
        .unwrap()
    };
    let verified = |stored: &StoredAgent| {
        let key = crate::auth::open_agent_root_data_key(home.path(), &stored.protection).unwrap();
        crate::agent_signing_key::verify_agent_signing_key(home.path(), stored, &key)
    };
    let before = stored_created(&home, &created.agent_id);
    assert!(!String::from_utf8(home.agent_bytes())
        .unwrap()
        .contains("signing_key"));
    let stolen = std::fs::read(key_file("")).unwrap();
    let exchange = |at: u64| {
        exchange_key_in_any_build(
            home.path(),
            &home.caller(),
            &created.agent_id,
            at,
            || Ok(()),
        )
    };

    let shown = exchange(20).unwrap();
    assert_eq!(shown.agent_did, created.agent_did);
    assert_eq!(shown.key_exchanges, 1);
    let after = stored_created(&home, &created.agent_id);
    assert_eq!(after.agent_did, before.agent_did);
    assert_eq!(after.protection, before.protection);
    assert_ne!(after.signing_did(), before.signing_did());
    assert_eq!(verified(&after).unwrap(), before.agent_did.clone().unwrap());
    assert_eq!(
        live_agent_did(home.path(), OWNER_ID, &created.agent_id).unwrap(),
        before.agent_did
    );
    assert_eq!(
        live_agent_signing_did(home.path(), OWNER_ID, &created.agent_id)
            .unwrap()
            .as_deref(),
        after.signing_did()
    );
    assert!(!key_file("").exists(), "the stolen key is gone here");
    assert!(verified(&before).is_err());

    // The thief puts the old file in the place of the new one.
    let kept = std::fs::read(key_file("-1")).unwrap();
    std::fs::write(key_file("-1"), &stolen).unwrap();
    assert!(verified(&after).is_err());
    std::fs::write(key_file("-1"), kept).unwrap();

    // A no of the owner leaves the key that is there.
    let bytes = home.agent_bytes();
    let no = || anyhow::bail!("the owner said no");
    assert!(
        exchange_key_in_any_build(home.path(), &home.caller(), &created.agent_id, 21, no).is_err()
    );
    assert_eq!(home.agent_bytes(), bytes);
    assert!(!key_file("-2").exists());

    exchange(21).unwrap();
    let twice = stored_created(&home, &created.agent_id);
    assert_eq!(twice.signing_key.as_ref().unwrap().exchanges, 2);
    assert_eq!(verified(&twice).unwrap(), before.agent_did.unwrap());
    assert!(!key_file("-1").exists());

    // Another person's agent, an unknown one and a retired one are refused.
    let stranger = Caller {
        principal_id: "person:local:stranger",
        ..home.caller()
    };
    assert!(
        exchange_key_in_any_build(home.path(), &stranger, &created.agent_id, 22, || Ok(()))
            .is_err()
    );
    assert!(
        exchange_key_in_any_build(home.path(), &home.caller(), "agent:v2:none", 22, || Ok(()))
            .is_err()
    );
    retire_in_any_build(home.path(), &home.caller(), &created.agent_id, 23).unwrap();
    let bytes = home.agent_bytes();
    assert!(exchange(24).is_err());
    assert_eq!(home.agent_bytes(), bytes);
    assert_eq!(
        stored_created(&home, &other.agent_id).agent_did,
        other.agent_did
    );
}

/// The key file is written by the one principal-root envelope writer. Every
/// envelope field except the random nonce and the ciphertext matches what
/// `encrypt_principal_root_object_bytes` writes for the same object, the
/// bytes keep that writer's layout, and each envelope opens with the same
/// expectation. A second envelope writer that drifts in a field, the layout
/// or the AAD fails here.
#[cfg(feature = "prototype-agents")]
#[test]
fn agent_signing_key_file_uses_the_shared_principal_root_envelope() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-shared-envelope");
    let stored = stored_created(&home, &created.agent_id);
    let data_key = crate::auth::open_agent_root_data_key(home.path(), &stored.protection).unwrap();
    let root = stored.record.localhost_root.clone();
    let uri = crate::agent_signing_key::agent_signing_key_uri(&root);
    let path = elastos_common::localhost::rooted_localhost_fs_path(home.path(), &uri).unwrap();
    let on_disk = std::fs::read(&path).unwrap();
    let expected = crate::auth::PrincipalRootObjectExpectation {
        principal_id: &created.agent_id,
        localhost_root: &root,
        object_uri: &uri,
        data_key_id: Some(stored.protection.data_key_id.as_str()),
    };
    let plaintext =
        crate::agent_signing_key::open_agent_signing_key_plaintext(&data_key, &expected, &on_disk)
            .unwrap();
    let shared = crate::auth::encrypt_principal_root_object_bytes(
        &created.agent_id,
        &root,
        &uri,
        &stored.protection,
        &data_key,
        &plaintext,
    )
    .unwrap();
    let reopened =
        crate::agent_signing_key::open_agent_signing_key_plaintext(&data_key, &expected, &shared)
            .unwrap();
    assert!(
        reopened == plaintext,
        "reopened signing-key plaintext did not match the created bundle"
    );

    let disk: Value = serde_json::from_slice(&on_disk).unwrap();
    let written: Value = serde_json::from_slice(&shared).unwrap();
    let disk = disk.as_object().unwrap();
    let written = written.as_object().unwrap();
    assert_eq!(
        disk.keys().collect::<Vec<_>>(),
        written.keys().collect::<Vec<_>>()
    );
    for (name, value) in disk {
        if name == "nonce" || name == "ciphertext" {
            assert_ne!(value, &written[name], "{name} must be fresh per write");
        } else {
            assert_eq!(value, &written[name], "envelope field {name} drifted");
        }
    }
    let layout = |bytes: &[u8]| -> Vec<String> {
        std::str::from_utf8(bytes)
            .unwrap()
            .lines()
            .map(|line| line.split(':').next().unwrap_or("").to_string())
            .collect()
    };
    assert_eq!(layout(&on_disk), layout(&shared), "envelope layout drifted");
}

/// Plan Unit 1: `signing-key.json` is a standard principal-root envelope, so
/// the existing protected-object reader opens it with the agent data key.
/// Library still refuses the same URI, and Runtime can still domain-sign.
/// On the parent this fails because the ordinary reader cannot open the file.
#[cfg(feature = "prototype-agents")]
#[test]
fn ordinary_principal_root_reader_opens_an_agent_signing_key() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-ordinary-reader");
    let (root, uri, path) = write_agent_note(&home, &created.agent_id);
    assert_agent_note(&home, &created.agent_id, &root, &uri, &path);
    let key_uri = crate::agent_signing_key::agent_signing_key_uri(&root);
    let key_path =
        elastos_common::localhost::rooted_localhost_fs_path(home.path(), &key_uri).unwrap();
    let opened = crate::auth::read_principal_root_object(
        home.path(),
        &created.agent_id,
        &root,
        &key_uri,
        &key_path,
    )
    .expect("ordinary reader opens signing-key.json");
    let bundle: Value = serde_json::from_slice(&opened).unwrap();
    assert_eq!(
        bundle["schema"].as_str(),
        Some(crate::agent_signing_key::AGENT_SIGNING_KEY_BUNDLE_SCHEMA)
    );
    assert_eq!(bundle["agent_id"].as_str(), Some(created.agent_id.as_str()));
    assert_eq!(bundle["agent_did"].as_str(), created.agent_did.as_deref());
    let library = crate::library::test_object_request(
        home.path(),
        &serde_json::json!({
            "op": "read",
            "principal_id": created.agent_id,
            "uri": key_uri,
        }),
    );
    assert_eq!(
        library["status"].as_str(),
        Some("error"),
        "Library must refuse a read of the agent signing key"
    );
    assert!(
        library["message"]
            .as_str()
            .unwrap_or("")
            .contains("Library cannot use an agent's signing key"),
        "Library refusal must name the signing-key custody rule"
    );
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    sign_unit(&home, &created.agent_id).unwrap();
}

/// JSON may encode `/` in the envelope schema as `\/`. The shared
/// principal-root reader validates the decoded schema, so this valid object
/// must still verify and sign. A raw substring check of the unescaped schema
/// refuses it. On the current parent this test fails because that substring
/// check returns `agent signing key bundle is missing or unreadable`.
/// Ordinary unescaped envelopes still open, and a wrong decoded schema still
/// refuses.
#[cfg(feature = "prototype-agents")]
#[test]
fn verify_opens_signing_key_envelope_with_escaped_schema_slash() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-escaped-schema-slash");
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    let key_path = signing_key_file(&home, &created.agent_id);
    let original = std::fs::read(&key_path).unwrap();
    let text = String::from_utf8(original.clone()).expect("signing-key.json is UTF-8");
    let unescaped = "\"schema\": \"elastos.principal-root.object/v1\"";
    let escaped = "\"schema\": \"elastos.principal-root.object\\/v1\"";
    assert!(
        text.contains(unescaped),
        "created envelope uses the unescaped schema"
    );
    let rewritten = text.replace(unescaped, escaped);
    assert!(
        rewritten.contains(escaped),
        "rewritten envelope encodes the schema slash"
    );
    assert!(
        !rewritten.contains("elastos.principal-root.object/v1"),
        "rewritten envelope must not keep the unescaped schema"
    );
    std::fs::write(&key_path, rewritten.as_bytes()).unwrap();
    set_mode(&key_path, 0o600);

    let stored = stored_created(&home, &created.agent_id);
    let data_key = crate::auth::open_agent_root_data_key(home.path(), &stored.protection).unwrap();
    let verified =
        crate::agent_signing_key::verify_agent_signing_key(home.path(), &stored, &data_key)
            .expect("escaped schema slash still verifies");
    assert_eq!(verified, created.agent_did.clone().unwrap());
    sign_unit(&home, &created.agent_id).expect("escaped schema slash still signs");

    std::fs::write(&key_path, &original).unwrap();
    set_mode(&key_path, 0o600);
    let verified_plain =
        crate::agent_signing_key::verify_agent_signing_key(home.path(), &stored, &data_key)
            .expect("ordinary unescaped envelope still verifies");
    assert_eq!(verified_plain, created.agent_did.clone().unwrap());

    let mut envelope: Value = serde_json::from_slice(&original).unwrap();
    envelope["schema"] = json!("elastos.principal-root.object/v0");
    std::fs::write(&key_path, serde_json::to_vec_pretty(&envelope).unwrap()).unwrap();
    set_mode(&key_path, 0o600);
    assert_eq!(
        refusal_of(crate::agent_signing_key::verify_agent_signing_key(
            home.path(),
            &stored,
            &data_key,
        )),
        "agent signing key bundle does not match this agent"
    );
}

/// Writing the sealed bytes back, as a future restore of the agent root
/// would, leaves a file the existing protected-object reader opens with the
/// agent data key. On the parent this fails because that reader cannot open
/// the restored file.
#[cfg(all(unix, feature = "prototype-agents"))]
#[test]
fn restored_signing_key_ciphertext_opens_with_the_ordinary_reader() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-restore-ordinary");
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    let stored = stored_created(&home, &created.agent_id);
    let key_path = signing_key_file(&home, &created.agent_id);
    let sealed = std::fs::read(&key_path).unwrap();
    std::fs::remove_file(&key_path).unwrap();
    std::fs::write(&key_path, &sealed).unwrap();
    set_mode(&key_path, 0o600);
    let root = crate::auth::principal_kind_localhost_root(&created.agent_id, PrincipalKind::Agent);
    let key_uri = crate::agent_signing_key::agent_signing_key_uri(&root);
    let opened = crate::auth::read_principal_root_object(
        home.path(),
        &created.agent_id,
        &root,
        &key_uri,
        &key_path,
    )
    .expect("ordinary reader opens restored signing-key.json");
    let bundle: Value = serde_json::from_slice(&opened).unwrap();
    assert_eq!(bundle["agent_did"].as_str(), created.agent_did.as_deref());
    let data_key = crate::auth::open_agent_root_data_key(home.path(), &stored.protection).unwrap();
    let verified =
        crate::agent_signing_key::verify_agent_signing_key(home.path(), &stored, &data_key)
            .unwrap();
    assert_eq!(verified, created.agent_did.clone().unwrap());
    sign_unit(&home, &created.agent_id).unwrap();
}

#[cfg(feature = "prototype-agents")]
#[test]
fn admission_refuses_missing_or_tampered_signing_key() {
    let home = Home::new();
    let (host, host_cid) = host_capsule(
        crate::agent_admission::tests::AGENT_HOST,
        b"agent host entrypoint",
    );
    turn_on(&home);
    let admit_host = |name: &str| {
        Ok(
            crate::agent_admission::VerifiedAgentHost::unchecked_for_test(
                name,
                crate::agent_admission::tests::AGENT_HOST_CID,
                &host_cid,
            ),
        )
    };
    let mut body = request("request-tamper-key");
    body.agent_host = crate::agent_admission::tests::AGENT_HOST.to_string();
    let created = create(home.path(), &home.caller(), &body, admit_host, 9).unwrap();
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    let root = crate::auth::principal_kind_localhost_root(&created.agent_id, PrincipalKind::Agent);
    let key_path = elastos_common::localhost::rooted_localhost_fs_path(
        home.path(),
        &crate::agent_signing_key::agent_signing_key_uri(&root),
    )
    .unwrap();
    let original = std::fs::read(&key_path).unwrap();
    std::fs::remove_file(&key_path).unwrap();
    assert!(admit_walked(
        home.path(),
        home.path(),
        host.path(),
        Some(OWNER_ID),
        Some(created.agent_id.as_str()),
    )
    .unwrap_err()
    .to_string()
    .contains("signing key"));
    std::fs::write(&key_path, &original).unwrap();
    set_mode(&key_path, 0o600);
    let mut tampered = original.clone();
    if let Some(byte) = tampered.last_mut() {
        *byte ^= 0xff;
    }
    std::fs::write(&key_path, &tampered).unwrap();
    set_mode(&key_path, 0o600);
    assert!(admit_walked(
        home.path(),
        home.path(),
        host.path(),
        Some(OWNER_ID),
        Some(created.agent_id.as_str()),
    )
    .is_err());
    std::fs::write(&key_path, &original).unwrap();
    set_mode(&key_path, 0o644);
    assert!(
        admit_walked(
            home.path(),
            home.path(),
            host.path(),
            Some(OWNER_ID),
            Some(created.agent_id.as_str()),
        )
        .is_err(),
        "loose mode must refuse"
    );
    set_mode(&key_path, 0o600);
    let agent_dir = key_path.parent().unwrap();
    let real_agent_dir = home.path().join("agent-signing-real");
    std::fs::rename(agent_dir, &real_agent_dir).unwrap();
    std::os::unix::fs::symlink(&real_agent_dir, agent_dir).unwrap();
    assert!(
        admit_walked(
            home.path(),
            home.path(),
            host.path(),
            Some(OWNER_ID),
            Some(created.agent_id.as_str()),
        )
        .is_err(),
        "symlink parent must refuse"
    );
}

fn unix_mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
}

#[test]
fn create_stores_the_signing_key_when_the_data_dir_is_world_readable() {
    let home = Home::new();
    turn_on(&home);
    set_mode(home.path(), 0o755);
    let users_ai = home.path().join("UsersAI");
    std::fs::create_dir(&users_ai).unwrap();
    set_mode(&users_ai, 0o755);
    let created = create_one(&home, "request-world-readable-home");
    assert_eq!(unix_mode(home.path()) & 0o777, 0o755);
    assert_eq!(unix_mode(&users_ai) & 0o777, 0o700);
    let key_path = signing_key_file(&home, &created.agent_id);
    assert_eq!(unix_mode(&key_path) & 0o777, 0o600);
    assert_eq!(unix_mode(key_path.parent().unwrap()) & 0o777, 0o700);
    let bytes = std::fs::read(&key_path).unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("elastos.principal-root.object/v1"));
    assert!(!text.contains("signing_seed_hex"));
}

/// Create must refuse a sequence that cannot rise, and must do so before it
/// mints `signing-key.json`. On the parent, `after.sequence += 1` panics in
/// checked builds after the key is already on disk.
#[test]
fn create_refuses_sequence_overflow_before_minting_signing_key() {
    let home = Home::new();
    turn_on(&home);
    let records: Value = serde_json::from_slice(&home.agent_bytes()).unwrap();
    home.plant_audited(&records, u64::MAX);
    let before = home.agent_bytes();
    assert_eq!(
        refusal_of(create_as(
            &home,
            &home.caller(),
            "request-sequence-overflow"
        )),
        BAD_SEQUENCE
    );
    assert_eq!(
        home.agent_bytes(),
        before,
        "overflow must leave the agent file unchanged"
    );
    assert!(
        !home.path().join("UsersAI").exists(),
        "overflow must not mint a signing key"
    );

    // A different Home has its own floor and can still advance one step.
    let home = Home::new();
    turn_on(&home);
    let records: Value = serde_json::from_slice(&home.agent_bytes()).unwrap();
    home.plant_audited(&records, u64::MAX - 1);
    let created = create_one(&home, "request-sequence-max-minus-one");
    let file = loaded(&home);
    assert_eq!(file.sequence, u64::MAX);
    assert_eq!(file.agents.len(), 1);
    assert!(signing_key_file(&home, &created.agent_id).is_file());
}

#[test]
fn create_syncs_signing_key_directory_chain_before_committing_record() {
    let home = Home::new();
    turn_on(&home);
    let data_dir = home.path().to_path_buf();
    let synced = std::sync::Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let synced_in_hook = synced.clone();
    let record_path = home.agent_file();
    let guard = crate::agent_signing_key::install_signing_key_dir_sync_hook(move |dir| {
        // Every directory in the signing-key chain must be synced before
        // `agent-records.json` commits the new agent.
        let bytes = std::fs::read(&record_path).unwrap();
        let file = parse_strict(&bytes).unwrap();
        assert!(
            file.agents.is_empty(),
            "agent record was already committed before syncing {}",
            dir.display()
        );
        synced_in_hook.lock().unwrap().push(dir.to_path_buf());
        Ok(())
    });

    let created = create_one(&home, "request-sync-chain");
    drop(guard);

    let key_path = signing_key_file(&home, &created.agent_id);
    let mut expected = Vec::new();
    let mut cursor = key_path.parent().unwrap().to_path_buf();
    loop {
        expected.push(cursor.clone());
        if cursor == data_dir {
            break;
        }
        cursor = cursor.parent().unwrap().to_path_buf();
    }
    assert_eq!(expected.len(), 6, "{expected:?}");
    assert_eq!(*synced.lock().unwrap(), expected);

    // If syncing an ancestor directory fails, create refuses and does not
    // commit the second agent record.
    let reason = "injected ancestor directory sync failure";
    let fail_dir = data_dir.join("UsersAI");
    let _fail_guard = crate::agent_signing_key::install_signing_key_dir_sync_hook(move |dir| {
        if dir == fail_dir {
            anyhow::bail!("{reason}");
        }
        Ok(())
    });
    let err = create_as(&home, &home.caller(), "request-sync-fail").unwrap_err();
    let message = err.to_string();
    assert!(message.contains(reason), "{message}");
    assert_eq!(loaded(&home).agents.len(), 1);
}

#[test]
fn create_refuses_a_symlinked_usersai_directory() {
    let home = Home::new();
    turn_on(&home);
    let outside = tempfile::tempdir().unwrap();
    let users_ai = home.path().join("UsersAI");
    std::os::unix::fs::symlink(outside.path(), &users_ai).unwrap();
    let result = create_as(&home, &home.caller(), "request-symlink-usersai");
    assert!(result.is_err(), "a symlinked UsersAI must refuse");
    assert!(
        std::fs::read_dir(outside.path()).unwrap().next().is_none(),
        "create must not write the signing key through the symlink"
    );
}

#[test]
fn remove_agent_signing_key_file_does_not_follow_a_symlink() {
    let home = Home::new();
    let root = crate::auth::principal_kind_localhost_root(AGENT_A, PrincipalKind::Agent);
    let path = elastos_common::localhost::rooted_localhost_fs_path(
        home.path(),
        &crate::agent_signing_key::agent_signing_key_uri(&root),
    )
    .unwrap();
    let agent_dir = path.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::write(&path, b"real-key").unwrap();
    crate::agent_signing_key::remove_agent_signing_key_file(home.path(), &root);
    assert!(!path.exists(), "a real signing key file is removed");

    let outside = home.path().join("outside-agent");
    std::fs::create_dir(&outside).unwrap();
    let kept = outside.join("signing-key.json");
    std::fs::write(&kept, b"kept").unwrap();
    std::fs::remove_dir(&agent_dir).unwrap();
    std::os::unix::fs::symlink(&outside, &agent_dir).unwrap();
    crate::agent_signing_key::remove_agent_signing_key_file(home.path(), &root);
    assert_eq!(std::fs::read(&kept).unwrap(), b"kept");
    assert!(std::fs::symlink_metadata(&agent_dir)
        .unwrap()
        .file_type()
        .is_symlink());
}

fn signing_key_file(home: &Home, agent_id: &str) -> PathBuf {
    let root = crate::auth::principal_kind_localhost_root(agent_id, PrincipalKind::Agent);
    elastos_common::localhost::rooted_localhost_fs_path(
        home.path(),
        &crate::agent_signing_key::agent_signing_key_uri(&root),
    )
    .unwrap()
}

#[cfg(feature = "prototype-agents")]
fn sign_unit(home: &Home, agent_id: &str) -> anyhow::Result<Vec<u8>> {
    crate::agent_signing_key::sign_agent_envelope(
        home.path(),
        OWNER_ID,
        agent_id,
        "elastos.agent.signing-key.test/v1",
        b"unit-1",
    )
}

#[cfg(feature = "prototype-agents")]
fn stored_created(home: &Home, agent_id: &str) -> StoredAgent {
    loaded(home)
        .agents
        .into_iter()
        .find(|agent| agent.record.principal_id == agent_id)
        .expect("created agent is stored")
}

#[cfg(feature = "prototype-agents")]
fn rewrite_signing_bundle(home: &Home, agent_id: &str, mutate: impl FnOnce(&mut Value)) {
    let stored = stored_created(home, agent_id);
    let key = crate::auth::open_agent_root_data_key(home.path(), &stored.protection).unwrap();
    let root = stored.record.localhost_root.clone();
    let uri = crate::agent_signing_key::agent_signing_key_uri(&root);
    let path = elastos_common::localhost::rooted_localhost_fs_path(home.path(), &uri).unwrap();
    let encrypted = std::fs::read(&path).unwrap();
    let plaintext = {
        let expected = crate::auth::PrincipalRootObjectExpectation {
            principal_id: agent_id,
            localhost_root: &root,
            object_uri: &uri,
            data_key_id: Some(stored.protection.data_key_id.as_str()),
        };
        crate::agent_signing_key::open_agent_signing_key_plaintext(&key, &expected, &encrypted)
            .unwrap()
    };
    let mut bundle: Value = serde_json::from_slice(&plaintext).unwrap();
    mutate(&mut bundle);
    let sealed = crate::auth::encrypt_principal_root_object_bytes(
        agent_id,
        &root,
        &uri,
        &stored.protection,
        &key,
        &serde_json::to_vec(&bundle).unwrap(),
    )
    .unwrap();
    std::fs::write(&path, sealed).unwrap();
    set_mode(&path, 0o600);
}

#[cfg(feature = "prototype-agents")]
#[test]
fn sign_agent_envelope_refuses_an_inactive_agent() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-sign-inactive");
    assert_eq!(refusal_of(sign_unit(&home, &created.agent_id)), NOT_ACTIVE);
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    assert!(sign_unit(&home, &created.agent_id).is_ok());
}

#[cfg(feature = "prototype-agents")]
#[test]
fn sign_agent_envelope_refuses_when_agents_are_off() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-sign-off");
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    set_enabled_in_any_build(home.path(), &home.caller(), false, 11).unwrap();
    assert_eq!(refusal_of(sign_unit(&home, &created.agent_id)), NOT_ENABLED);
}

#[cfg(feature = "prototype-agents")]
#[test]
fn sign_agent_envelope_refuses_a_retired_agent() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-sign-retired");
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    retire_in_any_build(home.path(), &home.caller(), &created.agent_id, 12).unwrap();
    assert_eq!(
        refusal_of(sign_unit(&home, &created.agent_id)),
        NO_SUCH_AGENT
    );
}

#[cfg(feature = "prototype-agents")]
#[test]
fn a_live_identity_is_the_owners_agents_until_it_is_retired() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-live-identity");
    let of = |owner: &str| live_agent_did(home.path(), owner, &created.agent_id).unwrap();
    assert!(created.agent_did.is_some());
    assert_eq!(of(OWNER_ID), created.agent_did);
    assert_eq!(of("person:local:somebody-else"), None);
    retire_in_any_build(home.path(), &home.caller(), &created.agent_id, 12).unwrap();
    assert_eq!(of(OWNER_ID), None);
}

#[cfg(feature = "prototype-agents")]
#[test]
fn sign_agent_envelope_refuses_when_the_owner_is_not_an_admin() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-sign-demoted");
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    assert!(sign_unit(&home, &created.agent_id).is_ok());
    crate::auth::mutate_auth_state_for_test(home.path(), |state| {
        for principal in &mut state.principals {
            if principal.principal_id == OWNER_ID {
                principal.role = RuntimePrincipalRole::Guest;
            }
        }
    });
    assert_eq!(
        refusal_of(sign_unit(&home, &created.agent_id)),
        OWNER_NOT_ADMIN
    );
}

#[cfg(feature = "prototype-agents")]
#[test]
fn sign_agent_envelope_refuses_a_missing_signing_key() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-sign-missing");
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    std::fs::remove_file(signing_key_file(&home, &created.agent_id)).unwrap();
    assert_eq!(
        refusal_of(sign_unit(&home, &created.agent_id)),
        "agent signing key bundle is missing or unreadable"
    );
}

#[cfg(feature = "prototype-agents")]
#[test]
fn sign_agent_envelope_refuses_a_bundle_for_another_agent() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-sign-other-agent");
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    rewrite_signing_bundle(&home, &created.agent_id, |bundle| {
        bundle["agent_id"] = json!(AGENT_B);
    });
    assert_eq!(
        refusal_of(sign_unit(&home, &created.agent_id)),
        "agent signing key bundle does not match this agent"
    );
}

#[cfg(feature = "prototype-agents")]
#[test]
fn sign_agent_envelope_refuses_a_bundle_whose_seed_is_not_the_recorded_did() {
    let home = Home::new();
    let (_, device_did) = elastos_identity::load_or_create_did(home.path()).unwrap();
    turn_on(&home);
    let created = create_one(&home, "request-sign-wrong-seed");
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    let recorded = created.agent_did.clone().expect("created agent has a DID");
    let planted =
        crate::crypto::encode_signing_key_did(&ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]));
    assert_ne!(planted, recorded);
    assert_ne!(planted, device_did);
    rewrite_signing_bundle(&home, &created.agent_id, |bundle| {
        bundle["signing_seed_hex"] = json!(hex::encode([9u8; 32]));
    });
    assert_eq!(
        refusal_of(sign_unit(&home, &created.agent_id)),
        "agent signing key bundle does not match this agent"
    );
}

#[cfg(feature = "prototype-agents")]
#[test]
fn verify_agent_signing_key_refuses_a_bundle_that_collides_with_the_device_did() {
    let home = Home::new();
    let (_, device_did) = elastos_identity::load_or_create_did(home.path()).unwrap();
    let (device_key, loaded_did) =
        crate::collaboration_profile_authority::load_existing_device_signing_key(home.path())
            .unwrap()
            .unwrap();
    assert_eq!(loaded_did, device_did);
    turn_on(&home);
    let created = create_one(&home, "request-sign-device-did");
    rewrite_signing_bundle(&home, &created.agent_id, |bundle| {
        bundle["agent_did"] = json!(device_did);
        bundle["signing_seed_hex"] = json!(hex::encode(device_key.key_here().unwrap().to_bytes()));
    });
    let mut stored = stored_created(&home, &created.agent_id);
    let key = crate::auth::open_agent_root_data_key(home.path(), &stored.protection).unwrap();
    stored.agent_did = Some(device_did);
    assert_eq!(
        refusal_of(crate::agent_signing_key::verify_agent_signing_key(
            home.path(),
            &stored,
            &key,
        )),
        "agent signing key bundle does not match this agent"
    );
}

#[cfg(feature = "prototype-agents")]
#[test]
fn sign_agent_envelope_refuses_an_owner_exec_or_setuid_signing_key() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-sign-mode");
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    let key_path = signing_key_file(&home, &created.agent_id);
    for mode in [0o700u32, 0o4600] {
        set_mode(&key_path, mode);
        assert_eq!(
            unix_mode(&key_path) & 0o7777,
            mode,
            "planted mode {mode:o} did not stick"
        );
        assert_eq!(
            refusal_of(sign_unit(&home, &created.agent_id)),
            "agent signing key bundle is missing or unreadable"
        );
    }
    set_mode(&key_path, 0o600);
    assert!(sign_unit(&home, &created.agent_id).is_ok());
}

#[cfg(feature = "prototype-agents")]
#[test]
fn sign_agent_envelope_refuses_oversized_signing_key_bundle() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-sign-oversized");
    set_active(home.path(), &home.caller(), &created.agent_id, true, 10).unwrap();
    let key_path = signing_key_file(&home, &created.agent_id);
    let original = std::fs::read(&key_path).unwrap();
    let max_encrypted = crate::agent_signing_key::MAX_AGENT_SIGNING_KEY_BUNDLE_BYTES * 4;

    // At the encrypted byte cap: rejected as unreadable envelope, not oversized.
    std::fs::write(&key_path, vec![b'x'; max_encrypted]).unwrap();
    set_mode(&key_path, 0o600);
    assert_eq!(
        refusal_of(sign_unit(&home, &created.agent_id)),
        "agent signing key bundle is missing or unreadable"
    );

    // One byte over the encrypted cap: refused before reading the file body.
    std::fs::write(&key_path, vec![b'x'; max_encrypted + 1]).unwrap();
    set_mode(&key_path, 0o600);
    assert_eq!(
        refusal_of(sign_unit(&home, &created.agent_id)),
        "agent signing key bundle is too large"
    );

    // One byte over the plaintext cap inside a valid custody envelope: refused.
    let stored = stored_created(&home, &created.agent_id);
    let data_key = crate::auth::open_agent_root_data_key(home.path(), &stored.protection).unwrap();
    let root = stored.record.localhost_root.clone();
    let uri = crate::agent_signing_key::agent_signing_key_uri(&root);
    let oversized_plaintext =
        vec![b'p'; crate::agent_signing_key::MAX_AGENT_SIGNING_KEY_BUNDLE_BYTES + 1];
    let sealed = crate::auth::encrypt_principal_root_object_bytes(
        &created.agent_id,
        &root,
        &uri,
        &stored.protection,
        &data_key,
        &oversized_plaintext,
    )
    .unwrap();
    assert!(sealed.len() <= max_encrypted);
    std::fs::write(&key_path, sealed).unwrap();
    set_mode(&key_path, 0o600);
    assert_eq!(
        refusal_of(sign_unit(&home, &created.agent_id)),
        "agent signing key bundle is too large"
    );

    // Restoring the valid bundle succeeds again.
    std::fs::write(&key_path, original).unwrap();
    set_mode(&key_path, 0o600);
    assert!(sign_unit(&home, &created.agent_id).is_ok());
}

#[cfg(feature = "prototype-agents")]
#[test]
fn check_refuses_invalid_duplicate_and_device_agent_did() {
    let home = Home::new();
    let (_, device_did) = elastos_identity::load_or_create_did(home.path()).unwrap();
    let mut invalid = stored_agent(OWNER_ID, AGENT_A);
    invalid.agent_did = Some("did:key:not-a-key".to_string());
    home.plant(&as_json(&enabled_file(vec![invalid])));
    assert_eq!(home.refusal(), BAD_AGENT_DID);

    let first = stored_agent(OWNER_ID, AGENT_A);
    let mut second = stored_agent(OWNER_ID, AGENT_B);
    second.agent_did = first.agent_did.clone();
    home.plant(&as_json(&enabled_file(vec![first, second])));
    assert_eq!(home.refusal(), REPEATED_AGENT_DID);

    // Retired tombstones still hold their DID so it can never be reused.
    let mut retired_first = stored_agent(OWNER_ID, AGENT_A);
    retired_first.record.retired_at = Some(10);
    let mut reused = stored_agent(OWNER_ID, AGENT_B);
    reused.agent_did = retired_first.agent_did.clone();
    home.plant(&as_json(&enabled_file(vec![retired_first, reused])));
    assert_eq!(home.refusal(), REPEATED_AGENT_DID);

    let mut colliding = stored_agent(OWNER_ID, AGENT_A);
    colliding.agent_did = Some(device_did);
    home.plant(&as_json(&enabled_file(vec![colliding])));
    assert_eq!(home.refusal(), BAD_AGENT_DID);
    // A person reads these refusals, so they use plain words and no "DID".
    assert_eq!(
        REPEATED_AGENT_DID,
        "Two agents have the same signing identity"
    );
    assert_eq!(BAD_AGENT_DID, "An agent's signing identity is not valid");
    for refusal in [REPEATED_AGENT_DID, BAD_AGENT_DID] {
        assert!(!refusal.contains("DID"), "{refusal}");
    }

    let good = enabled_file(vec![stored_agent(OWNER_ID, AGENT_A)]);
    let owners = home.owner_file();
    let device_key = home.path().join("identity").join("device.key");
    // Mode 000 does not stop a privileged reader, so these fixtures make the
    // key unreadable for every user: malformed bytes, then a directory.
    let original = std::fs::read(&device_key).unwrap();
    std::fs::write(&device_key, b"not a 32-byte seed").unwrap();
    assert_eq!(
        check(home.path(), &good, &owners),
        Err(DEVICE_KEY_UNREADABLE)
    );
    std::fs::remove_file(&device_key).unwrap();
    std::fs::create_dir(&device_key).unwrap();
    assert_eq!(
        check(home.path(), &good, &owners),
        Err(DEVICE_KEY_UNREADABLE)
    );
    std::fs::remove_dir(&device_key).unwrap();
    std::fs::write(&device_key, &original).unwrap();
    set_mode(&device_key, 0o600);
    assert_eq!(check(home.path(), &good, &owners), Ok(()));
}

#[cfg(feature = "prototype-agents")]
#[test]
fn agent_did_stays_immutable_across_rename_and_retire() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-immutable-did");
    let before = crate::agents::agent_did_for_principal(home.path(), &created.agent_id)
        .unwrap()
        .expect("created agent has agent_did");
    rename_in_any_build(
        home.path(),
        &home.caller(),
        &created.agent_id,
        "Renamed Helper",
        10,
    )
    .unwrap();
    assert_eq!(
        crate::agents::agent_did_for_principal(home.path(), &created.agent_id).unwrap(),
        Some(before.clone())
    );
    set_active(home.path(), &home.caller(), &created.agent_id, true, 11).unwrap();
    assert_eq!(
        crate::agents::agent_did_for_principal(home.path(), &created.agent_id).unwrap(),
        Some(before.clone())
    );
    charge_model_spend(
        home.path(),
        OWNER_ID,
        &created.agent_id,
        (0, 0),
        10,
        1_000,
        None,
    )
    .unwrap();
    assert!(loaded(&home).agents[0].model_tokens_spent > 0);
    assert_eq!(
        crate::agents::agent_did_for_principal(home.path(), &created.agent_id).unwrap(),
        Some(before.clone())
    );
    retire_in_any_build(home.path(), &home.caller(), &created.agent_id, 12).unwrap();
    assert_eq!(
        crate::agents::agent_did_for_principal(home.path(), &created.agent_id).unwrap(),
        Some(before)
    );
}

#[cfg(feature = "prototype-agents")]
#[test]
fn create_keeps_signing_key_when_record_write_commits() {
    let home = Home::new();
    turn_on(&home);
    crate::api::gateway::seams::arm_persistent_record_fault(home.path(), "audit");
    let result = create_in_any_build(
        home.path(),
        &home.caller(),
        &request("request-keep-key"),
        admit,
        9,
    );
    assert!(result.is_err(), "injected audit failure must surface");
    let file = serde_json::from_slice::<Value>(&home.agent_bytes()).unwrap();
    let agent_id = file["agents"][0]["record"]["principal_id"]
        .as_str()
        .expect("create wrote the agent record before audit failed");
    let root = crate::auth::principal_kind_localhost_root(agent_id, PrincipalKind::Agent);
    let key_path = elastos_common::localhost::rooted_localhost_fs_path(
        home.path(),
        &crate::agent_signing_key::agent_signing_key_uri(&root),
    )
    .unwrap();
    assert!(
        key_path.is_file(),
        "signing-key.json must remain when the agent record is durable"
    );
}

#[test]
fn create_refuses_each_caller_and_request_it_should() {
    let home = Home::new();
    let asked = std::cell::Cell::new(0);
    let counted_admit = |agent_host: &str| {
        asked.set(asked.get() + 1);
        admit(agent_host)
    };

    // Agents are off.
    let result = create_in_any_build(home.path(), &home.caller(), &request("r"), counted_admit, 9);
    assert_eq!(refusal_of(result), NOT_ENABLED);
    assert!(!home.agent_file().exists());
    turn_on(&home);
    let agent = create_one(&home, "request-1");
    let written = home.agent_bytes();

    // An agent is never the caller.
    let stored = loaded(&home).agents[0].record.clone();
    let as_agent = Caller {
        principal_id: &stored.principal_id,
        proof_binding_id: &stored.proof_binding_id,
        session_id: SESSION_ID,
    };
    let result = create_in_any_build(home.path(), &as_agent, &request("r"), counted_admit, 9);
    assert_eq!(refusal_of(result), NOT_A_PERSON);
    assert_eq!(
        refusal_of(set_enabled_in_any_build(home.path(), &as_agent, false, 9)),
        NOT_A_PERSON
    );
    assert_eq!(
        refusal_of(list_in_any_build(home.path(), &as_agent)),
        NOT_A_PERSON
    );
    assert_eq!(
        refusal_of(rename_in_any_build(
            home.path(),
            &as_agent,
            &stored.principal_id,
            "Other",
            9
        )),
        NOT_A_PERSON
    );

    // A person with no storage protection.
    let bare = crate::auth::store_test_human_principal(home.path(), "person:local:bare");
    let result = create_in_any_build(
        home.path(),
        &caller_of(&bare),
        &request("r"),
        counted_admit,
        9,
    );
    assert_eq!(refusal_of(result), OWNER_UNPROTECTED);

    // A field that is empty, too long or malformed.
    let bad: [fn(&mut CreateRequest); 6] = [
        |body| body.display_name = String::new(),
        |body| body.display_name = " padded ".to_string(),
        |body| body.display_name = "two\nlines".to_string(),
        |body| body.display_name = "n".repeat(65),
        |body| body.agent_host = "../agent-host".to_string(),
        |body| body.request_id = String::new(),
    ];
    for (index, change) in bad.into_iter().enumerate() {
        let mut body = request("r");
        change(&mut body);
        let result = create_in_any_build(home.path(), &home.caller(), &body, counted_admit, 9);
        assert_eq!(refusal_of(result), BAD_REQUEST, "case {index}");
    }
    assert_eq!(asked.get(), 0, "the Agent Host is checked last");

    // The Agent Host check refuses.
    let result = create_in_any_build(
        home.path(),
        &home.caller(),
        &request("r"),
        |_| refused("agent host refused"),
        9,
    );
    assert_eq!(refusal_of(result), "agent host refused");

    assert_eq!(home.agent_bytes(), written, "no refusal wrote anything");
    assert_eq!(
        list_in_any_build(home.path(), &home.caller()).unwrap(),
        [agent]
    );
}

#[test]
fn an_owner_at_the_limit_creates_no_more() {
    let home = Home::new();
    turn_on(&home);
    let agents: Vec<AgentView> = (0..MAX_LIVE_AGENTS_PER_OWNER)
        .map(|index| create_one(&home, &format!("request-{index}")))
        .collect();
    assert_eq!(
        refusal_of(create_as(&home, &home.caller(), "request-more")),
        AT_THE_LIMIT
    );
    assert_eq!(
        create_one(&home, "request-0"),
        agents[0],
        "a repeat still returns its agent at the limit"
    );
    // The limit is each owner's own.
    let other = second_person(&home, "person:local:other-owner");
    create_as(&home, &caller_of(&other), "request-0").unwrap();
    assert_eq!(
        list_in_any_build(home.path(), &caller_of(&other))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        list_in_any_build(home.path(), &home.caller()).unwrap(),
        agents
    );
}

#[test]
fn create_never_reuses_an_id_or_a_root_any_record_holds() {
    // A unit row on the one function create asks: create draws its own
    // random id, so no route can produce a collision.
    let home = Home::new();
    let mut tombstone = stored_agent(OWNER_ID, AGENT_A);
    tombstone.record.retired_at = Some(7);
    let opened = Opened {
        lock: None,
        needs_replay: false,
        owner_file: home.owner_file(),
        file: enabled_file(vec![tombstone.clone()]),
    };
    assert!(id_or_root_held(&opened, &tombstone.record), "a retired id");
    let mut same_root = stored_agent(OWNER_ID, AGENT_B).record;
    same_root.localhost_root = tombstone.record.localhost_root.clone();
    assert!(id_or_root_held(&opened, &same_root), "a retired root");
    let mut persons_root = stored_agent(OWNER_ID, AGENT_B).record;
    persons_root.localhost_root = home.owner.localhost_root.clone();
    assert!(id_or_root_held(&opened, &persons_root), "a person's root");
    assert!(!id_or_root_held(
        &opened,
        &stored_agent(OWNER_ID, AGENT_B).record
    ));
}

#[test]
fn a_create_request_has_three_fields_and_no_other() {
    let parse = |body: Value| serde_json::from_value::<CreateRequest>(body);
    let full = json!({"display_name": "Helper", "agent_host": "agent-host", "request_id": "r"});
    assert_eq!(parse(full.clone()).unwrap(), request("r"));
    for extra in ["owner", "agent_id", "kind"] {
        let mut body = full.clone();
        body[extra] = json!("person:local:someone");
        assert!(parse(body).is_err(), "an unknown field: {extra}");
    }
    for missing in ["display_name", "agent_host", "request_id"] {
        let mut body = full.clone();
        body.as_object_mut().unwrap().remove(missing);
        assert!(parse(body).is_err(), "a missing field: {missing}");
    }
}

#[test]
fn retire_happens_once_and_only_for_the_owner() {
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-1");
    let other = second_person(&home, "person:local:other-owner");

    // Another person's agent answers as an unknown id does.
    for (caller, id) in [
        (caller_of(&other), agent.agent_id.as_str()),
        (home.caller(), AGENT_A),
    ] {
        let result = retire_in_any_build(home.path(), &caller, id, 11);
        assert_eq!(refusal_of(result), NO_SUCH_AGENT);
    }
    assert!(list_in_any_build(home.path(), &caller_of(&other))
        .unwrap()
        .is_empty());

    let retired = retire_in_any_build(home.path(), &home.caller(), &agent.agent_id, 11).unwrap();
    assert_eq!(retired.retired_at, Some(11));
    let file = loaded(&home);
    let record = &file.agents[0].record;
    assert_eq!((record.retired_at, record.updated_at), (Some(11), 11));
    assert_eq!(record.created_at, 9);
    let event = home.agent_events().pop().unwrap();
    assert_eq!(event.event_type, "agent.record.retire");
    assert_eq!(event.principal_id.as_deref(), Some(agent.agent_id.as_str()));
    assert_eq!(event.reason[..6], *"seq=3 ");

    let written = home.agent_bytes();
    let again = retire_in_any_build(home.path(), &home.caller(), &agent.agent_id, 12);
    assert_eq!(refusal_of(again), ALREADY_RETIRED);
    assert_eq!(
        home.agent_bytes(),
        written,
        "a second retire writes nothing"
    );

    // The tombstone stays listed, and still holds its id and root.
    assert_eq!(
        list_in_any_build(home.path(), &home.caller()).unwrap(),
        [retired]
    );
}

/// The tombstone is stored and the audit append fails. The next open under
/// the agent lock appends that retire row once, and the second retire is
/// already retired.
#[test]
fn a_lost_retire_row_is_appended_once_on_the_next_open() {
    if crate::agents::require_build().is_err() {
        return;
    }
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-lost-retire");
    crate::api::gateway::seams::arm_record_audit(home.path());
    let failed = retire_in_any_build(home.path(), &home.caller(), &agent.agent_id, 11);
    assert!(failed.is_err(), "the injected append failure must surface");
    assert!(
        home.agent_events()
            .iter()
            .all(|event| event.event_type != "agent.record.retire"),
        "the failed append left no retire row"
    );
    let again = retire_in_any_build(home.path(), &home.caller(), &agent.agent_id, 12);
    assert_eq!(refusal_of(again), ALREADY_RETIRED);
    let retires: Vec<_> = home
        .agent_events()
        .into_iter()
        .filter(|event| event.event_type == "agent.record.retire")
        .collect();
    assert_eq!(retires.len(), 1, "the repair appends the retire row once");
    assert_eq!(
        retires[0].principal_id.as_deref(),
        Some(agent.agent_id.as_str())
    );
}

/// Agent A is already retired and audited. Agent B's retire lands in the file
/// and loses its audit row. The next open repairs B, and A's retire stays one row.
#[test]
fn a_lost_retire_repairs_the_agent_that_lost_its_row() {
    if crate::agents::require_build().is_err() {
        return;
    }
    let home = Home::new();
    turn_on(&home);
    let first = create_one(&home, "request-retire-a");
    let second = create_one(&home, "request-retire-b");
    retire_in_any_build(home.path(), &home.caller(), &first.agent_id, 11).unwrap();
    let first_rows = home
        .agent_events()
        .into_iter()
        .filter(|event| {
            event.event_type == "agent.record.retire"
                && event.principal_id.as_deref() == Some(first.agent_id.as_str())
        })
        .count();
    crate::api::gateway::seams::arm_record_audit(home.path());
    let failed = retire_in_any_build(home.path(), &home.caller(), &second.agent_id, 12);
    assert!(failed.is_err(), "the injected append failure must surface");
    let again = retire_in_any_build(home.path(), &home.caller(), &second.agent_id, 13);
    assert_eq!(refusal_of(again), ALREADY_RETIRED);
    let retires: Vec<_> = home
        .agent_events()
        .into_iter()
        .filter(|event| event.event_type == "agent.record.retire")
        .collect();
    assert_eq!(
        retires
            .iter()
            .filter(|event| event.principal_id.as_deref() == Some(first.agent_id.as_str()))
            .count(),
        first_rows,
        "the earlier agent's retire is not written again"
    );
    assert_eq!(
        retires
            .iter()
            .filter(|event| event.principal_id.as_deref() == Some(second.agent_id.as_str()))
            .count(),
        1,
        "the lost row is the second agent's"
    );
    let file = loaded(&home);
    let audit = file
        .last_audit
        .as_ref()
        .expect("the sequence records its audit");
    assert!(audit.confirmed);
    assert_eq!(audit.subject, second.agent_id);
    assert_eq!(audit.operation, "agent.record.retire");
}

#[test]
fn an_off_agent_is_not_stored_for_its_root() {
    if crate::agents::require_build().is_err() {
        return;
    }
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-off");
    let _ =
        crate::agents::set_active(home.path(), &home.caller(), &agent.agent_id, true, 10).unwrap();
    let root =
        crate::auth::principal_stored_localhost_root(Some(home.path()), &agent.agent_id).unwrap();
    assert!(
        crate::agents::stored_agent_for_root(home.path(), &agent.agent_id, &root)
            .unwrap()
            .is_some()
    );
    crate::agents::set_active(home.path(), &home.caller(), &agent.agent_id, false, 11).unwrap();
    assert!(
        crate::agents::stored_agent_for_root(home.path(), &agent.agent_id, &root)
            .unwrap()
            .is_none(),
        "an off agent is not stored for its root"
    );
    assert!(crate::agents::refuse_inactive_agent(home.path(), &agent.agent_id).is_err());
}

/// A signed `stopping` row is still in the file after the process that wrote
/// it is gone. The next read appends one `agent.stopped` result `ok` for that
/// session, and a second read does not append another.
#[test]
fn a_stopping_row_is_confirmed_once_from_the_file() {
    let home = Home::new();
    let session = "session-stopping-confirm";
    crate::agent_record_audit::append_agent_row(
        home.path(),
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: "audit:stop-plant:1".to_string(),
            event_type: "agent.stopped".to_string(),
            principal_id: Some(home.owner.principal_id.clone()),
            proof_binding_id: Some(home.owner.proof_binding_id.clone()),
            session_id: Some(session.to_string()),
            challenge_id: None,
            capsule_id: None,
            result: "stopping".to_string(),
            reason: "planted stopping row".to_string(),
            occurred_at: 10,
            signer_did: None,
            signature: None,
        },
    )
    .unwrap();
    crate::agent_record_audit::confirm_stopping_rows(home.path(), |_| true).unwrap();
    let stopped: Vec<_> = home
        .audit()
        .into_iter()
        .filter(|event| {
            event.event_type == "agent.stopped" && event.session_id.as_deref() == Some(session)
        })
        .collect();
    assert_eq!(
        stopped.len(),
        2,
        "the file keeps the stopping row and one final row"
    );
    assert!(stopped.iter().any(|event| event.result == "stopping"));
    assert_eq!(
        stopped.iter().filter(|event| event.result == "ok").count(),
        1
    );
    crate::agent_record_audit::confirm_stopping_rows(home.path(), |_| true).unwrap();
    let finals = home
        .audit()
        .into_iter()
        .filter(|event| {
            event.event_type == "agent.stopped"
                && event.session_id.as_deref() == Some(session)
                && event.result == "ok"
        })
        .count();
    assert_eq!(finals, 1, "a second read does not append another final row");
}

/// A session the plane still holds is not signed `ok`. The same file confirms
/// once the caller says the session has ended.
#[test]
fn a_stopping_row_stays_open_while_the_session_has_not_ended() {
    let home = Home::new();
    let session = "session-still-running";
    crate::agent_record_audit::append_agent_row(
        home.path(),
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: "audit:stop-plant:live".to_string(),
            event_type: "agent.stopped".to_string(),
            principal_id: Some(home.owner.principal_id.clone()),
            proof_binding_id: Some(home.owner.proof_binding_id.clone()),
            session_id: Some(session.to_string()),
            challenge_id: None,
            capsule_id: None,
            result: "stopping".to_string(),
            reason: "planted live stopping row".to_string(),
            occurred_at: 10,
            signer_did: None,
            signature: None,
        },
    )
    .unwrap();
    crate::agent_record_audit::confirm_stopping_rows(home.path(), |_| false).unwrap();
    let ok = |home: &Home| {
        home.audit()
            .into_iter()
            .filter(|event| {
                event.event_type == "agent.stopped"
                    && event.session_id.as_deref() == Some(session)
                    && event.result == "ok"
            })
            .count()
    };
    assert_eq!(ok(&home), 0, "a live session is not confirmed");
    crate::agent_record_audit::confirm_stopping_rows(home.path(), |_| true).unwrap();
    assert_eq!(ok(&home), 1, "the ended session is confirmed once");
    crate::agent_record_audit::confirm_stopping_rows(home.path(), |_| true).unwrap();
    assert_eq!(ok(&home), 1, "a second confirm does not append another ok");
}

/// A failed stop is owed a retry only until that agent's next started run.
#[test]
fn a_later_started_run_clears_a_failed_stop() {
    let home = Home::new();
    let row = |id: &str, event_type: &str, result: &str| {
        crate::agent_record_audit::append_agent_row(
            home.path(),
            elastos_runtime::auth::RuntimeAuditEventV1 {
                schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
                event_id: format!("audit:retry-plant:{id}"),
                event_type: event_type.to_string(),
                principal_id: Some(home.owner.principal_id.clone()),
                proof_binding_id: Some(home.owner.proof_binding_id.clone()),
                session_id: None,
                challenge_id: None,
                capsule_id: None,
                result: result.to_string(),
                reason: serde_json::json!({ "agent_id": "agent-a", "cause": "owner demoted" })
                    .to_string(),
                occurred_at: 10,
                signer_did: None,
                signature: None,
            },
        )
        .unwrap();
    };
    let owed = |home: &Home| {
        crate::agent_record_audit::latest_failed_agent_stops(home.path())
            .unwrap()
            .len()
    };
    row("1", "agent.stopped", "failed");
    assert_eq!(owed(&home), 1);
    row("2", "agent.start.completed", "failed");
    assert_eq!(owed(&home), 1, "a failed start is not a new run");
    row("3", "agent.start.completed", "ok");
    assert_eq!(
        owed(&home),
        0,
        "a started run is not the one the stop was about"
    );
    row("4", "agent.stopped", "failed");
    assert_eq!(owed(&home), 1, "a later failed stop is owed again");
}

fn stop_plant(home: &Home, id: &str, event_type: &str, result: &str) -> RuntimeAuditEventV1 {
    RuntimeAuditEventV1 {
        schema: RuntimeAuditEventV1::SCHEMA.to_string(),
        event_id: format!("audit:owed-plant:{id}"),
        event_type: event_type.to_string(),
        principal_id: Some(home.owner.principal_id.clone()),
        proof_binding_id: Some(home.owner.proof_binding_id.clone()),
        session_id: Some("session-owed".to_string()),
        challenge_id: None,
        capsule_id: None,
        result: result.to_string(),
        reason: serde_json::json!({ "agent_id": "agent-owed", "cause": "owner" }).to_string(),
        occurred_at: crate::auth::now_ts(),
        signer_did: None,
        signature: None,
    }
}

fn signed_rows(home: &Home, result: &str) -> usize {
    home.audit()
        .into_iter()
        .filter(|event| event.event_type == "agent.stopped" && event.result == result)
        .count()
}

/// The owed-stop write comes first. Its failure is the answer, and no signed
/// row exists for a stop the agent file does not hold.
#[test]
fn a_failed_owed_stop_write_is_reported_and_signs_nothing() {
    let home = Home::new();
    let fault = fail_spend_file_write();
    let error = crate::agent_record_audit::append_agent_row(
        home.path(),
        stop_plant(&home, "1", "agent.stopped", "stopping"),
    )
    .unwrap_err();
    drop(fault);
    assert!(error.to_string().contains(CANNOT_WRITE), "{error:#}");
    assert_eq!(signed_rows(&home, "stopping"), 0);
    assert!(crate::agents::owed_stop_rows(home.path()).is_empty());
}

/// A crash after the owed row and before its signed row: the next start
/// signs that row once, and the stopping session settles once.
#[test]
fn a_crash_before_the_signed_stop_row_settles_once_after_restart() {
    let home = Home::new();
    let stopping = stop_plant(&home, "2", "agent.stopped", "stopping");
    crate::agents::note_stop_rows(home.path(), std::slice::from_ref(&stopping)).unwrap();
    assert_eq!(signed_rows(&home, "stopping"), 0);
    for _ in 0..2 {
        crate::agent_record_audit::reconcile_owed_stops(home.path()).unwrap();
        crate::agent_record_audit::confirm_stopping_rows(home.path(), |_| true).unwrap();
    }
    assert_eq!(signed_rows(&home, "stopping"), 1);
    assert_eq!(signed_rows(&home, "ok"), 1);
    assert!(crate::agents::owed_stop_rows(home.path()).is_empty());
}

/// In a person's Home another process keeps the keys and signs only what names
/// the person it is asked for. Home notes a stop in its own list in nobody's
/// name, and that is signed too, so an agent there can be stopped and retired.
/// A build that opens no Home with a passphrase has no such process.
#[cfg(feature = "passphrase-unlock")]
#[test]
fn a_stop_is_noted_and_signed_while_another_process_keeps_the_keys() {
    let home = Home::new();
    let _kept = crate::key_keeper::tests::keep(home.path());
    for (id, result) in [("kept-1", "stopping"), ("kept-2", "ok")] {
        let row = stop_plant(&home, id, "agent.stopped", result);
        crate::agent_record_audit::append_agent_row(home.path(), row).unwrap();
        assert_eq!(signed_rows(&home, result), 1);
    }
    assert!(crate::agents::owed_stop_rows(home.path()).is_empty());
}

/// A crash after a settling row cleared the file and before that row was
/// signed: the next start owes the signed open stop again, once.
#[test]
fn a_crash_before_the_signed_settle_owes_the_stop_again() {
    let home = Home::new();
    for (id, result) in [("3", "stopping"), ("4", "failed")] {
        crate::agent_record_audit::append_agent_row(
            home.path(),
            stop_plant(&home, id, "agent.stopped", result),
        )
        .unwrap();
    }
    let started = stop_plant(&home, "5", "agent.start.completed", "ok");
    crate::agents::note_stop_rows(home.path(), std::slice::from_ref(&started)).unwrap();
    assert!(crate::agents::owed_stop_rows(home.path()).is_empty());
    for _ in 0..2 {
        crate::agent_record_audit::reconcile_owed_stops(home.path()).unwrap();
    }
    let owed = crate::agents::owed_stop_rows(home.path());
    assert_eq!(owed.len(), 1, "{owed:?}");
    assert_eq!(owed[0].result, "failed");
    assert_eq!(
        crate::agent_record_audit::latest_failed_agent_stops(home.path())
            .unwrap()
            .len(),
        1
    );
}

/// The `ok` stop is signed and the process dies before the owed `stopping`
/// row is cleared. Restart signs no later `stopping` row for that session.
#[test]
fn a_restart_does_not_sign_stopping_after_a_landed_ok() {
    let home = Home::new();
    let stopping = stop_plant(&home, "landed-open", "agent.stopped", "stopping");
    crate::agents::note_stop_rows(home.path(), std::slice::from_ref(&stopping)).unwrap();
    let ok = stop_plant(&home, "landed-ok", "agent.stopped", "ok");
    crate::api::gateway::seams::arm_grant_kind(home.path(), "after-signed-stop");
    let crashed = crate::agent_record_audit::append_agent_row(home.path(), ok);
    assert!(
        crashed.is_err(),
        "the crash after the signed ok did not fire"
    );
    assert_eq!(signed_rows(&home, "ok"), 1);
    assert_eq!(signed_rows(&home, "stopping"), 0);
    assert!(
        crate::agents::owed_stop_rows(home.path())
            .iter()
            .any(|row| row.result == "stopping"),
        "the owed stop was cleared before the crash"
    );
    for _ in 0..2 {
        crate::agent_record_audit::reconcile_owed_stops(home.path()).unwrap();
        crate::agent_record_audit::confirm_stopping_rows(home.path(), |_| true).unwrap();
    }
    assert_eq!(signed_rows(&home, "ok"), 1, "restart appended another ok");
    assert_eq!(
        signed_rows(&home, "stopping"),
        0,
        "restart signed stopping after ok"
    );
    assert!(crate::agents::owed_stop_rows(home.path()).is_empty());
}

fn append_audit_padding(home: &Home, indices: std::ops::Range<usize>) {
    for index in indices {
        crate::auth::append_audit_event(
            home.path(),
            RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.to_string(),
                event_id: format!("audit:pad:{index}"),
                event_type: "audit.pad".to_string(),
                principal_id: Some(home.owner.principal_id.clone()),
                proof_binding_id: None,
                session_id: None,
                challenge_id: None,
                capsule_id: None,
                result: "ok".to_string(),
                reason: "pad".to_string(),
                occurred_at: crate::auth::now_ts(),
                signer_did: None,
                signature: None,
            },
        )
        .unwrap();
    }
}

// Pin the on-disk retention contract. After 511 unrelated events the last
// commitment is first. Event 512 must follow its newly signed checkpoint.
fn roll_agent_floor(home: &Home, kind: &str) {
    const LIMIT: usize = 512;
    let original = home.audit().pop().unwrap();
    assert!(original.event_id.starts_with("audit:agent-records:"));
    append_audit_padding(home, 0..LIMIT - 1);
    let full = crate::auth::load_auth_state(home.path()).unwrap();
    assert_eq!(full.audit.len(), LIMIT);
    assert_eq!(full.audit[0].event_id, original.event_id);
    assert_eq!(full.audit[0].event_type, original.event_type);
    assert!(!full
        .audit
        .iter()
        .any(|e| e.event_type.starts_with("agent.floor.")));

    append_audit_padding(home, LIMIT - 1..LIMIT);
    let kept = crate::auth::load_auth_state(home.path()).unwrap();
    assert_eq!(kept.audit.len(), LIMIT);
    assert_eq!(kept.audit_chain.len(), LIMIT);
    let anchor = kept.audit_chain_anchor.as_ref().unwrap();
    assert_eq!(anchor.chain_hash, full.audit_chain[1].chain_hash);
    assert_eq!(kept.audit_chain[0].previous_hash, anchor.chain_hash);
    let at = LIMIT - 2;
    let checkpoint = &kept.audit[at];
    assert_eq!(checkpoint.event_type, kind);
    assert_eq!(checkpoint.event_id, original.event_id);
    assert_eq!(checkpoint.reason, original.reason);
    assert_eq!(checkpoint.principal_id, original.principal_id);
    assert_eq!(checkpoint.signer_did, original.signer_did);
    assert_ne!(checkpoint.signature, original.signature);
    assert_eq!(
        kept.audit
            .iter()
            .filter(|e| e.event_id == original.event_id)
            .count(),
        1
    );
    assert_eq!(kept.audit[at + 1].event_id, "audit:pad:511");
    for i in [at, at + 1] {
        let event = &kept.audit[i];
        let link = &kept.audit_chain[i];
        assert_eq!(link.event_id, event.event_id);
        assert_eq!(link.previous_hash, kept.audit_chain[i - 1].chain_hash);
        assert_eq!(link.sequence, kept.audit_chain[i - 1].sequence + 1);
        assert!(event.signature.is_some());
        assert!(!link.signature.is_empty());
    }
}

#[test]
fn wire_u14_record_checkpoint_survives_retention_and_rejects_chain_edits() {
    let home = Home::new();
    turn_on(&home);
    let earlier = home.agent_bytes();
    let id = create_one(&home, "request-checkpoint").agent_id;
    let current = home.agent_bytes();
    roll_agent_floor(&home, "agent.floor.record");
    assert_eq!(open(home.path(), false).unwrap().file.sequence, 2);
    std::fs::write(home.agent_file(), earlier).unwrap();
    assert_floor_refusal(&home);
    std::fs::write(home.agent_file(), &current).unwrap();

    let path = crate::auth::auth_state_path(home.path()).unwrap();
    let genuine = std::fs::read(&path).unwrap();
    let state: Value = serde_json::from_slice(&genuine).unwrap();
    let at = state["audit"].as_array().unwrap().len() - 2;
    let check_refusal = |changed: &Value, expected: &str| {
        let bytes = serde_json::to_vec(changed).unwrap();
        crate::auth::atomic_write(&path, &bytes).unwrap();
        assert_eq!(
            crate::auth::verify_auth_audit_chain_ready(home.path())
                .unwrap_err()
                .to_string(),
            expected
        );
        assert_eq!(
            refusal_of(open(home.path(), false)),
            format!("agents are unavailable: {SIGN_IN_CANNOT_READ}")
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(home.agent_bytes(), current);
    };
    // A signature from the next row cannot authenticate either the checkpoint
    // event or its link, even though the same device signed both rows.
    for (key, expected) in [
        ("audit", "audit event signature is invalid"),
        ("audit_chain", "audit chain signature is invalid"),
    ] {
        let mut changed = state.clone();
        changed[key][at]["signature"] = state[key][at + 1]["signature"].clone();
        check_refusal(&changed, expected);
    }
    // Keep the signed head intact. Moving the event and link together
    // preserves both their signatures and the event-to-link binding.
    for remove in [true, false] {
        let mut changed = state.clone();
        for key in ["audit", "audit_chain"] {
            let rows = changed[key].as_array_mut().unwrap();
            if remove {
                rows.remove(at);
            } else {
                rows.swap(at - 1, at);
            }
        }
        check_refusal(&changed, "audit chain sequence is invalid");
    }
    crate::auth::atomic_write(&path, &genuine).unwrap();
    let restored = open(home.path(), false).unwrap();
    assert_eq!(restored.file.agents[0].record.principal_id, id);
}

#[test]
fn wire_u14_spend_checkpoint_replays_an_interrupted_charge_once() {
    let home = Home::new();
    allow_dispatch_spend(home.path());
    turn_on(&home);
    let id = create_one(&home, "request-spend-checkpoint").agent_id;
    let earlier = home.agent_bytes();
    set_dispatch_active(home.path(), OWNER_ID, &id, true);
    let before = home.agent_bytes();
    let fault = stop_before_spend_file();
    charge_model_spend(home.path(), OWNER_ID, &id, (0, 0), 40, 100, None).unwrap();
    drop(fault);
    let charged = event_floor(home.path(), &id);
    assert!(charged >= 40);
    roll_agent_floor(&home, "agent.floor.spend");
    assert_eq!(
        open(home.path(), false).unwrap().file.agents[0].model_tokens_spent,
        charged
    );
    assert_eq!(home.agent_bytes(), before);
    std::fs::write(home.agent_file(), earlier).unwrap();
    assert_floor_refusal(&home);
    std::fs::write(home.agent_file(), before).unwrap();
    let recovered = open(home.path(), true).unwrap().file;
    assert_eq!(recovered.agents[0].model_tokens_spent, charged);
    assert_eq!(loaded(&home), recovered);
    assert_eq!(open(home.path(), true).unwrap().file, recovered);
    assert_eq!(spend_events(home.path()), 0);
}

/// The landed `ok` has rolled off the anchor. Reconcile drops the owed
/// `stopping` row and does not sign it.
#[test]
fn a_reconcile_drops_a_stopping_row_whose_ok_rolled_off() {
    let home = Home::new();
    let stopping = stop_plant(&home, "rolled-open", "agent.stopped", "stopping");
    crate::agents::note_stop_rows(home.path(), std::slice::from_ref(&stopping)).unwrap();
    let earlier = home.agent_bytes();
    let ok = stop_plant(&home, "rolled-ok", "agent.stopped", "ok");
    crate::api::gateway::seams::arm_grant_kind(home.path(), "after-signed-stop");
    assert!(crate::agent_record_audit::append_agent_row(home.path(), ok).is_err());
    append_audit_padding(&home, 0..600);
    let state = crate::auth::load_auth_state(home.path()).unwrap();
    assert!(state.audit_chain_anchor.is_some(), "the chain did not roll");
    let current = home.agent_bytes();
    std::fs::write(home.agent_file(), earlier).unwrap();
    assert_floor_refusal(&home);
    std::fs::write(home.agent_file(), current).unwrap();
    assert_eq!(
        signed_rows(&home, "ok"),
        0,
        "the pad did not roll the ok off"
    );
    crate::agent_record_audit::reconcile_owed_stops(home.path()).unwrap();
    assert_eq!(
        signed_rows(&home, "stopping"),
        0,
        "reconcile signed stopping after the rolled-off ok"
    );
    assert!(
        crate::agents::owed_stop_rows(home.path()).is_empty(),
        "reconcile left the owed stop"
    );
}

/// A `failed` stop is already in the kept chain. Reconcile does not sign the
/// owed `stopping` row after it.
#[test]
fn a_reconcile_drops_a_stopping_row_after_a_landed_failed() {
    let home = Home::new();
    let stopping = stop_plant(&home, "failed-open", "agent.stopped", "stopping");
    crate::agents::note_stop_rows(home.path(), std::slice::from_ref(&stopping)).unwrap();
    let failed = stop_plant(&home, "failed-landed", "agent.stopped", "failed");
    crate::auth::append_audit_event(home.path(), failed).unwrap();
    crate::agent_record_audit::reconcile_owed_stops(home.path()).unwrap();
    assert_eq!(signed_rows(&home, "failed"), 1);
    assert_eq!(
        signed_rows(&home, "stopping"),
        0,
        "reconcile signed stopping after failed"
    );
    assert!(crate::agents::owed_stop_rows(home.path())
        .iter()
        .all(|row| row.result != "stopping"));
}

#[test]
fn rename_changes_display_name_only() {
    let home = Home::new();
    turn_on(&home);
    let created = create_one(&home, "request-1");
    let before = loaded(&home);
    let snapshot = before.agents[0].clone();
    let owner_file = home.owner_json_without_audit();

    let renamed = rename_in_any_build(
        home.path(),
        &home.caller(),
        &created.agent_id,
        "Helper 2",
        11,
    )
    .unwrap();
    assert_eq!(renamed.display_name, "Helper 2");
    assert_eq!(renamed.agent_id, snapshot.record.principal_id);

    let after = loaded(&home);
    let agent = &after.agents[0];
    // id, root, binding, owner, package and protection stay. The name and
    // updated_at move, and the sign-in file gains no agent record.
    let mut only_name = snapshot.clone();
    only_name.record.display_name = "Helper 2".to_string();
    only_name.record.updated_at = 11;
    assert_eq!(agent.record.principal_id, snapshot.record.principal_id);
    assert_eq!(agent.record.localhost_root, snapshot.record.localhost_root);
    assert_eq!(agent.record.proof_binding, snapshot.record.proof_binding);
    assert_eq!(
        agent.record.proof_binding_id,
        snapshot.record.proof_binding_id
    );
    assert_eq!(agent.record.owner, snapshot.record.owner);
    assert_eq!(
        agent.record.agent_host_package,
        snapshot.record.agent_host_package
    );
    assert_eq!(agent.protection, snapshot.protection);
    assert_eq!(*agent, only_name);
    assert_eq!(home.owner_json_without_audit(), owner_file);
    let event = home.agent_events().pop().unwrap();
    assert_eq!(event.event_type, "agent.record.rename");
    assert_eq!(
        event.principal_id.as_deref(),
        Some(snapshot.record.principal_id.as_str())
    );

    let written = home.agent_bytes();
    let same = rename_in_any_build(
        home.path(),
        &home.caller(),
        &created.agent_id,
        "Helper 2",
        12,
    )
    .unwrap();
    assert_eq!(same.display_name, "Helper 2");
    assert_eq!(home.agent_bytes(), written, "the same name writes nothing");
    let bad = rename_in_any_build(
        home.path(),
        &home.caller(),
        &created.agent_id,
        " padded ",
        12,
    );
    assert_eq!(refusal_of(bad), BAD_REQUEST);
    assert_eq!(home.agent_bytes(), written);

    // A rename that also moves another record field is not the operation.
    let error = write_change(&home, Operation::Rename, |file| {
        file.agents[0].record.display_name = "Other".to_string();
        file.agents[0].record.updated_at = 13;
        file.agents[0].record.created_at = 1;
    })
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "agent file change is not one Rename permits"
    );
    assert_eq!(home.agent_bytes(), written);
    let kept = &loaded(&home).agents[0];
    assert_eq!(kept.record.principal_id, snapshot.record.principal_id);
    assert_eq!(kept.record.localhost_root, snapshot.record.localhost_root);
    assert_eq!(kept.record.proof_binding, snapshot.record.proof_binding);
    assert_eq!(kept.record.owner, snapshot.record.owner);
    assert_eq!(
        kept.record.agent_host_package,
        snapshot.record.agent_host_package
    );
    assert_eq!(kept.protection, snapshot.protection);
}

/// An update of the agent's app brings new files. The record then names those,
/// once, in a signed change of its own, and nothing else about the agent moves.
#[cfg(feature = "prototype-agents")]
#[test]
fn new_files_of_the_same_app_change_only_the_package() {
    use crate::agent_admission::{VerifiedAgentHost, NOT_THE_STORED_HOST, NO_STORED_BYTES};
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-1").agent_id;
    let snapshot = loaded(&home).agents[0].clone();
    let stored = snapshot.record.agent_host_package.clone().unwrap();
    let next = VerifiedAgentHost::unchecked_for_test(&stored.name, "bafynext", "bafynextbytes");
    let renew = |id: &str, host: &VerifiedAgentHost, now| {
        renew_host(home.path(), &home.caller(), id, host, now)
    };

    // Another app, and somebody else's agent, change nothing.
    let written = home.agent_bytes();
    let other = VerifiedAgentHost::unchecked_for_test("another-host", "bafynext", "bafynextbytes");
    assert_eq!(refusal_of(renew(&agent, &other, 10)), NOT_THE_STORED_HOST);
    assert_eq!(refusal_of(renew(AGENT_B, &next, 10)), NO_SUCH_AGENT);
    assert_eq!(home.agent_bytes(), written);

    renew(&agent, &next, 11).unwrap();
    let mut expected = snapshot.clone();
    expected.record.agent_host_package = Some(next.package().clone());
    expected.record.updated_at = 11;
    assert_eq!(loaded(&home).agents, [expected]);
    let event = home.agent_events().pop().unwrap();
    assert_eq!(event.event_type, "agent.record.host");
    assert_eq!(event.principal_id.as_deref(), Some(agent.as_str()));

    let written = home.agent_bytes();
    renew(&agent, &next, 12).unwrap();
    assert_eq!(home.agent_bytes(), written, "the same files write nothing");

    // A record from before Home named the files is not filled in here.
    let unnamed = VerifiedAgentHost::unchecked_for_test(&stored.name, "bafyold", "");
    let old = create(
        home.path(),
        &home.caller(),
        &request("request-2"),
        |_| Ok(unnamed),
        13,
    )
    .unwrap()
    .agent_id;
    assert_eq!(refusal_of(renew(&old, &next, 14)), NO_STORED_BYTES);

    retire_in_any_build(home.path(), &home.caller(), &agent, 15).unwrap();
    let last = VerifiedAgentHost::unchecked_for_test(&stored.name, "bafylast", "bafylastbytes");
    assert_eq!(refusal_of(renew(&agent, &last, 16)), ALREADY_RETIRED);
}

#[cfg(feature = "prototype-agents")]
#[test]
fn stable_id_after_rename_and_reopen() {
    let home = Home::new();
    turn_on(&home);
    let created = create_real(&home, "stable-id-request");
    let original_id = created.agent_id;
    let (original_root, uri, path) = write_agent_note(&home, &original_id);

    let renamed =
        rename(home.path(), &home.caller(), &original_id, "Renamed", 11).expect("rename succeeds");
    assert_eq!(renamed.agent_id, original_id, "rename keeps the ID");

    let Home { dir, owner: _ } = home;
    crate::auth::invalidate_verified_auth_state_cache_for_test(dir.path());
    let owner = crate::auth::stored_principal_record(dir.path(), OWNER_ID)
        .unwrap()
        .unwrap();
    let reopened = Home { dir, owner };
    let [stored] = loaded(&reopened).agents.try_into().unwrap();
    assert_eq!(stored.record.principal_id, original_id, "reopened ID");
    assert_eq!(stored.record.localhost_root, original_root, "reopened root");
    assert_agent_note(&reopened, &original_id, &original_root, &uri, &path);
}

#[cfg(feature = "prototype-agents")]
#[test]
fn owner_recovery_reopens_agent_data() {
    const ORIGIN: &str = "http://localhost:61180";
    let dir = tempfile::tempdir().unwrap();
    let mut identity = elastos_identity::IdentityManager::new(dir.path().into()).unwrap();
    let secret = crate::auth::random_secret_hex();
    let admission = crate::auth::OwnerAdmission {
        origin: ORIGIN,
        rp_id: "localhost",
        claimant: &secret,
        loopback: true,
    };
    let (_, options) = crate::auth::begin_owner_enrollment(
        dir.path(),
        &mut identity,
        &admission,
        "owner",
        crate::auth::now_ts(),
    )
    .unwrap()
    .unwrap();
    let response = crate::auth::owner_attestation_for_test(
        &options.unwrap().public_key.challenge,
        "localhost",
        ORIGIN,
    );
    let grant = crate::auth::complete_owner_enrollment(
        dir.path(),
        &mut identity,
        &admission,
        "owner",
        Some(&response),
        None,
        crate::auth::now_ts(),
    )
    .unwrap()
    .unwrap();
    let owner =
        crate::auth::load_principal_for_proof_binding(dir.path(), &grant.proof_binding_id).unwrap();
    let protection =
        crate::auth::store_test_principal_root_protection(dir.path(), &owner.principal_id);
    let kit = crate::auth::recovery_kit_from_archive(
        dir.path(),
        protection.protectors[0].archive.as_ref().unwrap(),
    )
    .unwrap();
    let home = Home { dir, owner };
    turn_on(&home);
    let original_id = create_real(&home, "recovery-request").agent_id;
    let (original_root, uri, path) = write_agent_note(&home, &original_id);
    let original_binding = home.owner.proof_binding_id.clone();

    let code = crate::auth::arm_owner_recovery(home.path(), ORIGIN, "localhost", 300).unwrap();
    let client = crate::auth::OwnerRecoveryClient {
        origin: ORIGIN,
        rp_id: "localhost",
        code: &code,
    };
    let options =
        crate::auth::begin_owner_recovery(home.path(), &mut identity, &client, "recovery").unwrap();
    let response = crate::auth::passkey_attestation_with_id_for_test(
        &options.public_key.challenge,
        "localhost",
        ORIGIN,
        b"replacement-passkey",
    );
    crate::auth::complete_owner_recovery(
        home.path(),
        &mut identity,
        &client,
        "recovery",
        &response,
        &kit,
        None,
    )
    .expect("same-Home owner recovery succeeds");

    let owner_id = home.owner.principal_id.clone();
    let Home { dir, owner: _ } = home;
    drop(identity);
    crate::auth::invalidate_verified_auth_state_cache_for_test(dir.path());
    let owner = crate::auth::stored_principal_record(dir.path(), &owner_id)
        .unwrap()
        .unwrap();
    assert_ne!(owner.proof_binding_id, original_binding);
    let reopened = Home { dir, owner };
    let [stored] = loaded(&reopened).agents.try_into().unwrap();
    assert_eq!(stored.record.principal_id, original_id, "recovered ID");
    assert_eq!(
        stored.record.localhost_root, original_root,
        "recovered root"
    );
    assert_agent_note(&reopened, &original_id, &original_root, &uri, &path);
}

/// Owner recovery on this Home, with the same owner key, reopens every agent
/// of that owner. The proof is the stored wrap, not the object reader: that
/// reader refuses a person id against an agent root before any key, and it
/// would refuse the owner's own agents the same way. The other person's stored
/// protection opens under that person's wrap key and stays closed under the
/// recovered owner's wrap key. The first owner's stored protection opens under
/// the recovered owner's wrap key and stays closed under the other person's.
#[cfg(feature = "prototype-agents")]
#[test]
fn owner_recovery_reopens_every_agents_data_and_no_other_persons() {
    const ORIGIN: &str = "http://localhost:61180";
    let dir = tempfile::tempdir().unwrap();
    let mut identity = elastos_identity::IdentityManager::new(dir.path().into()).unwrap();
    let secret = crate::auth::random_secret_hex();
    let admission = crate::auth::OwnerAdmission {
        origin: ORIGIN,
        rp_id: "localhost",
        claimant: &secret,
        loopback: true,
    };
    let (_, options) = crate::auth::begin_owner_enrollment(
        dir.path(),
        &mut identity,
        &admission,
        "owner",
        crate::auth::now_ts(),
    )
    .unwrap()
    .unwrap();
    let response = crate::auth::owner_attestation_for_test(
        &options.unwrap().public_key.challenge,
        "localhost",
        ORIGIN,
    );
    let grant = crate::auth::complete_owner_enrollment(
        dir.path(),
        &mut identity,
        &admission,
        "owner",
        Some(&response),
        None,
        crate::auth::now_ts(),
    )
    .unwrap()
    .unwrap();
    let owner =
        crate::auth::load_principal_for_proof_binding(dir.path(), &grant.proof_binding_id).unwrap();
    let protection =
        crate::auth::store_test_principal_root_protection(dir.path(), &owner.principal_id);
    let kit = crate::auth::recovery_kit_from_archive(
        dir.path(),
        protection.protectors[0].archive.as_ref().unwrap(),
    )
    .unwrap();
    let home = Home { dir, owner };
    turn_on(&home);
    let first = create_real(&home, "recovery-a").agent_id;
    let second = create_real(&home, "recovery-b").agent_id;
    let (first_root, first_uri, first_path) = write_agent_note(&home, &first);
    let (second_root, second_uri, second_path) = write_agent_note(&home, &second);
    let other = second_person(&home, "person:local:other-owner");
    let other_id = other.principal_id.clone();
    let foreign = create_as(&home, &caller_of(&other), "recovery-other")
        .unwrap()
        .agent_id;
    let (foreign_root, foreign_uri, foreign_path) = write_agent_note(&home, &foreign);

    let code = crate::auth::arm_owner_recovery(home.path(), ORIGIN, "localhost", 300).unwrap();
    let client = crate::auth::OwnerRecoveryClient {
        origin: ORIGIN,
        rp_id: "localhost",
        code: &code,
    };
    let options =
        crate::auth::begin_owner_recovery(home.path(), &mut identity, &client, "recovery").unwrap();
    let response = crate::auth::passkey_attestation_with_id_for_test(
        &options.public_key.challenge,
        "localhost",
        ORIGIN,
        b"replacement-passkey-every-agent",
    );
    crate::auth::complete_owner_recovery(
        home.path(),
        &mut identity,
        &client,
        "recovery",
        &response,
        &kit,
        None,
    )
    .expect("same-Home owner recovery succeeds");

    let owner_id = home.owner.principal_id.clone();
    let Home { dir, owner: _ } = home;
    drop(identity);
    crate::auth::invalidate_verified_auth_state_cache_for_test(dir.path());
    let owner = crate::auth::stored_principal_record(dir.path(), &owner_id)
        .unwrap()
        .unwrap();
    let reopened = Home { dir, owner };
    let mut ids: Vec<String> = loaded(&reopened)
        .agents
        .iter()
        .map(|agent| agent.record.principal_id.clone())
        .collect();
    ids.sort();
    let mut wanted = vec![first.clone(), second.clone(), foreign.clone()];
    wanted.sort();
    assert_eq!(ids, wanted, "recovery keeps every stored agent");
    assert_agent_note(&reopened, &first, &first_root, &first_uri, &first_path);
    assert_agent_note(&reopened, &second, &second_root, &second_uri, &second_path);
    assert_agent_note(
        &reopened,
        &foreign,
        &foreign_root,
        &foreign_uri,
        &foreign_path,
    );
    // The other person is reloaded after recovery. The wrap key is derived
    // from the protection now stored for that person.
    let other = crate::auth::stored_principal_record(reopened.path(), &other_id)
        .unwrap()
        .unwrap();
    assert_stored_wrap_opens_for_one_owner(&reopened, &foreign, &other, &reopened.owner);
    assert_stored_wrap_opens_for_one_owner(&reopened, &first, &reopened.owner, &other);
}

/// `opener`'s wrap key opens `agent_id`'s stored protection. `stranger`'s
/// wrap key does not. The positive open is the control for the refusal.
#[cfg(feature = "prototype-agents")]
fn assert_stored_wrap_opens_for_one_owner(
    home: &Home,
    agent_id: &str,
    opener: &PrincipalRecord,
    stranger: &PrincipalRecord,
) {
    let protection = loaded(home)
        .agents
        .into_iter()
        .find(|agent| agent.record.principal_id == *agent_id)
        .expect("the agent is stored")
        .protection;
    let envelope = protection.protectors[0]
        .envelope
        .as_ref()
        .expect("the stored protection holds a wrap");
    assert!(
        unwrap_data_key(&wrap_key(home, stranger, &protection), envelope).is_err(),
        "{agent_id}: the other owner's wrap key does not open this stored protection"
    );
    assert!(
        unwrap_data_key(&wrap_key(home, opener, &protection), envelope).is_ok(),
        "{agent_id}: this owner's wrap key opens the stored protection"
    );
}

/// Storing a replaced protection does not re-wrap. A replaced owner data key
/// makes existing agent data unopenable on this Home. The row covers an active
/// agent and a retired agent. Retirement keeps that agent's wrap and its note.
#[test]
fn a_replaced_owner_data_key_does_not_rewrap_agent_data() {
    let home = Home::new();
    turn_on(&home);
    let active = create_one(&home, "request-replaced-key");
    let retired = create_one(&home, "request-replaced-key-retired");
    let active_plain = b"sealed-under-the-original-owner-key";
    let retired_plain = b"retired-agent-sealed-under-the-original-owner-key";
    let (active_root, active_uri, active_path) = write_note(&home, &active.agent_id, active_plain);
    let (retired_root, retired_uri, retired_path) =
        write_note(&home, &retired.agent_id, retired_plain);
    let read = |agent_id: &str, root: &str, uri: &str, path: &std::path::Path| {
        crate::auth::read_principal_root_object(home.path(), agent_id, root, uri, path)
    };
    assert_eq!(
        read(&active.agent_id, &active_root, &active_uri, &active_path).unwrap(),
        active_plain
    );
    assert_eq!(
        read(
            &retired.agent_id,
            &retired_root,
            &retired_uri,
            &retired_path
        )
        .unwrap(),
        retired_plain
    );
    retire_in_any_build(home.path(), &home.caller(), &retired.agent_id, 11).unwrap();
    assert_eq!(
        read(
            &retired.agent_id,
            &retired_root,
            &retired_uri,
            &retired_path
        )
        .unwrap(),
        retired_plain,
        "a retired agent's data still opens before the owner key is replaced"
    );

    let stored = loaded(&home);
    let protection_of = |agent_id: &str| {
        stored
            .agents
            .iter()
            .find(|agent| agent.record.principal_id == agent_id)
            .expect("the agent is stored")
            .protection
            .clone()
    };
    let active_stored = protection_of(&active.agent_id);
    let retired_stored = protection_of(&retired.agent_id);
    let active_envelope = active_stored.protectors[0].envelope.clone().unwrap();
    let retired_envelope = retired_stored.protectors[0].envelope.clone().unwrap();
    let old_active = wrap_key(&home, &home.owner, &active_stored);
    let old_retired = wrap_key(&home, &home.owner, &retired_stored);
    assert!(unwrap_data_key(&old_active, &active_envelope).is_ok());
    assert!(unwrap_data_key(&old_retired, &retired_envelope).is_ok());
    let file = home.agent_bytes();

    crate::auth::store_test_principal_root_protection(home.path(), &home.owner.principal_id);

    assert_eq!(
        home.agent_bytes(),
        file,
        "storing a replaced protection does not re-wrap"
    );
    let after = loaded(&home);
    let still = |agent_id: &str, stored: &PrincipalRootProtectionV1| {
        assert_eq!(
            after
                .agents
                .iter()
                .find(|agent| agent.record.principal_id == agent_id)
                .expect("the agent is stored")
                .protection,
            *stored
        );
    };
    still(&active.agent_id, &active_stored);
    still(&retired.agent_id, &retired_stored);
    let unopenable = |label: &str,
                      stored: &PrincipalRootProtectionV1,
                      envelope: &PrincipalRootProtectorEnvelopeV1,
                      old_wrap: &[u8; 32],
                      agent_id: &str,
                      root: &str,
                      uri: &str,
                      path: &std::path::Path| {
        let new_wrap = wrap_key(&home, &home.owner, stored);
        assert_ne!(
            new_wrap, *old_wrap,
            "{label}: the replacement key derives a different wrap"
        );
        assert!(
            unwrap_data_key(&new_wrap, envelope).is_err(),
            "{label}: the replacement key does not open the stored wrap"
        );
        assert!(unwrap_data_key(old_wrap, envelope).is_ok());
        assert!(
            read(agent_id, root, uri, path).is_err(),
            "{label}: existing agent data is unopenable under the replacement key"
        );
    };
    unopenable(
        "active",
        &active_stored,
        &active_envelope,
        &old_active,
        &active.agent_id,
        &active_root,
        &active_uri,
        &active_path,
    );
    unopenable(
        "retired",
        &retired_stored,
        &retired_envelope,
        &old_retired,
        &retired.agent_id,
        &retired_root,
        &retired_uri,
        &retired_path,
    );
}

/// The sealed file holds none of the object's content in plaintext. This
/// protection makes no claim against a process of the same operating-system
/// user outside the agent's sandbox. The agent's own read still opens the note.
#[test]
fn the_sealed_file_holds_none_of_the_objects_content_in_plaintext() {
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-same-user");
    let plain = b"plain-agent-note";
    let (root, uri, path) = write_note(&home, &agent.agent_id, plain);
    let sealed = std::fs::read(&path).expect("the sealed file can be read");
    assert!(path.is_file(), "the seal is a regular file");
    assert!(
        !sealed.windows(plain.len()).any(|window| window == plain),
        "the sealed file holds none of the object's content in plaintext"
    );
    assert_eq!(
        crate::auth::read_principal_root_object(home.path(), &agent.agent_id, &root, &uri, &path)
            .unwrap(),
        plain
    );
}

#[test]
fn rename_is_owner_only() {
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-1");
    let other = second_person(&home, "person:local:other-owner");
    let written = home.agent_bytes();
    let events = home.audit().len();

    for (caller, id) in [
        (caller_of(&other), agent.agent_id.as_str()),
        (home.caller(), AGENT_A),
    ] {
        let result = rename_in_any_build(home.path(), &caller, id, "Taken", 11);
        assert_eq!(refusal_of(result), NO_SUCH_AGENT);
    }
    assert_eq!(home.agent_bytes(), written);
    assert_eq!(home.audit().len(), events);
    assert_eq!(loaded(&home).agents[0].record.display_name, "Helper");

    let renamed =
        rename_in_any_build(home.path(), &home.caller(), &agent.agent_id, "Helper 2", 11).unwrap();
    assert_eq!(renamed.display_name, "Helper 2");
    assert_eq!(loaded(&home).agents[0].record.principal_id, agent.agent_id);

    retire_in_any_build(home.path(), &home.caller(), &agent.agent_id, 12).unwrap();
    let tombstone = home.agent_bytes();
    let after_retire =
        rename_in_any_build(home.path(), &home.caller(), &agent.agent_id, "After", 13);
    assert_eq!(refusal_of(after_retire), ALREADY_RETIRED);
    assert_eq!(
        home.agent_bytes(),
        tombstone,
        "a retired agent is not renamed"
    );
}

#[test]
fn a_retired_agent_no_longer_counts_toward_the_limit() {
    let home = Home::new();
    turn_on(&home);
    let first = create_one(&home, "request-0");
    for index in 1..MAX_LIVE_AGENTS_PER_OWNER {
        create_one(&home, &format!("request-{index}"));
    }
    assert_eq!(
        refusal_of(create_as(&home, &home.caller(), "request-more")),
        AT_THE_LIMIT
    );
    retire_in_any_build(home.path(), &home.caller(), &first.agent_id, 11).unwrap();
    create_one(&home, "request-more");
}

#[test]
fn with_agents_off_every_use_refuses_and_the_records_are_kept() {
    let home = Home::new();
    let no_file = list_in_any_build(home.path(), &home.caller());
    assert_eq!(refusal_of(no_file), NOT_ENABLED, "no file at all");

    turn_on(&home);
    let agent = create_one(&home, "request-1");
    set_enabled_in_any_build(home.path(), &home.caller(), false, 11).unwrap();
    let written = home.agent_bytes();
    assert_eq!(
        loaded(&home).agents.len(),
        1,
        "turning off keeps the record"
    );

    assert_eq!(
        refusal_of(create_as(&home, &home.caller(), "request-2")),
        NOT_ENABLED
    );
    assert_eq!(
        refusal_of(list_in_any_build(home.path(), &home.caller())),
        NOT_ENABLED
    );
    let retire = retire_in_any_build(home.path(), &home.caller(), &agent.agent_id, 12);
    assert_eq!(refusal_of(retire), NOT_ENABLED);
    let rename = rename_in_any_build(home.path(), &home.caller(), &agent.agent_id, "Helper 2", 12);
    assert_eq!(refusal_of(rename), NOT_ENABLED);
    assert_eq!(home.agent_bytes(), written);

    turn_on(&home);
    assert_eq!(
        list_in_any_build(home.path(), &home.caller()).unwrap(),
        [agent]
    );
}

#[test]
fn a_refused_file_keeps_its_bytes_and_refuses_every_operation() {
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-1");
    let mut value: Value = serde_json::from_slice(&home.agent_bytes()).unwrap();
    value["pending"] = json!(null);
    home.plant(&value);
    let planted = home.agent_bytes();
    let events = home.audit().len();
    let unavailable = format!("agents are unavailable: {NOT_OUR_FORM}");
    let caller = home.caller();

    let on = set_enabled_in_any_build(home.path(), &caller, true, 12);
    assert_eq!(refusal_of(on), unavailable);
    let off = set_enabled_in_any_build(home.path(), &caller, false, 12);
    assert_eq!(refusal_of(off), unavailable);
    assert_eq!(
        refusal_of(create_as(&home, &caller, "request-2")),
        unavailable
    );
    assert_eq!(
        refusal_of(create_as(&home, &caller, "request-1")),
        unavailable
    );
    let retire = retire_in_any_build(home.path(), &caller, &agent.agent_id, 12);
    assert_eq!(refusal_of(retire), unavailable);
    let rename = rename_in_any_build(home.path(), &caller, &agent.agent_id, "Helper 2", 12);
    assert_eq!(refusal_of(rename), unavailable);
    assert_eq!(
        refusal_of(list_in_any_build(home.path(), &caller)),
        unavailable
    );

    assert_eq!(home.agent_bytes(), planted, "the file is never rewritten");
    assert_eq!(home.audit().len(), events, "no event was appended");
    // The owner's own load is as before.
    let state = crate::auth::load_auth_state(home.path()).unwrap();
    assert!(state
        .principals
        .iter()
        .any(|principal| principal.principal_id == OWNER_ID));
    assert_eq!(owner_protection(&home).principal_id, OWNER_ID);
}

#[cfg(not(feature = "prototype-agents"))]
#[test]
fn with_the_feature_off_every_operation_refuses_by_name() {
    assert!(!build_allows());
    let home = Home::new();
    let caller = home.caller();
    let agent_id = plant_enabled_home_with_one_agent(
        home.path(),
        caller.principal_id,
        caller.proof_binding_id,
    );
    assert_eq!(
        loaded(&home).agents.len(),
        1,
        "a valid enabled file is on disk"
    );
    let written = home.agent_bytes();
    let events = home.audit().len();

    assert_eq!(
        refusal_of(set_enabled(home.path(), &caller, true, 12)),
        FEATURE_OFF
    );
    assert_eq!(
        refusal_of(set_enabled(home.path(), &caller, false, 12)),
        FEATURE_OFF
    );
    let created = create(home.path(), &caller, &request("request-2"), admit, 12);
    assert_eq!(refusal_of(created), FEATURE_OFF);
    assert_eq!(refusal_of(list(home.path(), &caller)), FEATURE_OFF);
    assert_eq!(
        refusal_of(retire(home.path(), &caller, &agent_id, 12)),
        FEATURE_OFF
    );
    assert_eq!(
        refusal_of(rename(home.path(), &caller, &agent_id, "Helper 2", 12)),
        FEATURE_OFF
    );

    assert_eq!(home.agent_bytes(), written);
    assert_eq!(home.audit().len(), events);
}

#[cfg(not(feature = "prototype-agents"))]
#[test]
fn model_spend_on_a_home_without_the_feature_is_refused() {
    let home = Home::new();
    assert_eq!(model_spend(home.path(), "agent:v2:none"), Err(FEATURE_OFF));
}

#[cfg(feature = "prototype-agents")]
#[test]
fn with_the_feature_on_the_operations_are_served() {
    assert!(build_allows());
    let home = Home::new();
    let caller = home.caller();
    assert_eq!(refusal_of(list(home.path(), &caller)), NOT_ENABLED);
    assert!(set_enabled(home.path(), &caller, true, 9).unwrap());
    let agent = create(home.path(), &caller, &request("request-1"), admit, 9).unwrap();
    assert_eq!(
        list(home.path(), &caller).unwrap(),
        std::slice::from_ref(&agent)
    );
    let renamed = rename(home.path(), &caller, &agent.agent_id, "Helper 2", 10).unwrap();
    assert_eq!(renamed.display_name, "Helper 2");
    assert_eq!(renamed.agent_id, agent.agent_id);
    let retired = retire(home.path(), &caller, &agent.agent_id, 11).unwrap();
    assert_eq!(retired.retired_at, Some(11));
    assert!(!set_enabled(home.path(), &caller, false, 12).unwrap());
}

/// Every `.rs` file under `dir` that is not test code, with its text.
fn production_sources(dir: &Path, found: &mut Vec<(PathBuf, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if name.contains("tests") || name.starts_with("test_") {
            continue;
        }
        if path.is_dir() {
            production_sources(&path, found);
        } else if name.ends_with(".rs") {
            let text = std::fs::read_to_string(&path).unwrap();
            found.push((path, text));
        }
    }
}

#[test]
fn a_failed_owner_read_is_named() {
    let name: fn(&Path) = fail_owner_admin_read;
    let _ = name;
}

#[test]
fn the_cargo_feature_is_read_in_one_place() {
    let mut sources = Vec::new();
    production_sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut sources,
    );
    assert!(sources.len() > 100, "the walk found the crate's sources");
    let name = ["prototype", "-agents"].concat();
    let readers: Vec<(String, usize)> = sources
        .iter()
        .map(|(path, text)| {
            let file = path.file_name().unwrap().to_string_lossy().to_string();
            (file, text.matches(&name).count())
        })
        .filter(|(_, count)| *count > 0)
        .collect();
    assert_eq!(readers, [("agents.rs".to_string(), 1)]);
}

#[test]
fn demote_passkey_to_guest_is_only_reached_through_the_stop() {
    fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                found.push(path);
            }
        }
    }
    let mut files = Vec::new();
    walk(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    // Both forms of the auth demote: the approved one the route uses and
    // the plain one tests use.
    let needles = [
        ["demote_passkey_to_guest", "("].concat(),
        ["demote_passkey_to_guest", "_approved("].concat(),
    ];
    let mut callers: Vec<String> = files
        .iter()
        .filter(|path| {
            let text = std::fs::read_to_string(path).unwrap();
            needles.iter().any(|needle| text.contains(needle.as_str()))
        })
        .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    callers.sort();
    assert_eq!(
        callers,
        vec!["agents.rs".to_string(), "auth.rs".to_string()]
    );
}

#[test]
fn a_direct_demote_with_no_agents_does_not_run_a_stop() {
    let dir = tempfile::tempdir().unwrap();
    crate::agents::notify_owner_demoted(dir.path(), "nobody");
}

#[test]
fn the_agent_files_name_no_owner_key_function_and_read_no_environment() {
    let sources = [
        ("agents.rs", include_str!("../agents.rs")),
        ("key_exchange.rs", include_str!("key_exchange.rs")),
        ("agent_admission.rs", include_str!("../agent_admission.rs")),
        (
            "gateway_agents.rs",
            include_str!("../api/gateway_agents.rs"),
        ),
        (
            "gateway_agent_identity.rs",
            include_str!("../api/gateway_agent_identity.rs"),
        ),
    ];
    // Every function of `auth` that returns the owner's key, a key that
    // opens it, a fresh secret, or the material a person recovers with.
    let key_functions = [
        "principal_root_data_key_from_protection",
        "load_or_create_recovery_archive_key",
        "recovery_kit_from_archive",
        "recovery_kit_data_key",
        "derive_recovery_wrapping_key",
        "random_secret_hex",
        "recovery_archive_from_kit",
        "decrypt_aes256_gcm_bytes",
        "decrypt_root_descriptor",
        "arm_owner_recovery",
        "check_owner_recovery_code",
        "complete_owner_recovery",
        "attach_recovery_archive",
        "verify_recovery_kit_material",
        // The owner's protection record: it carries the encrypted Recovery Kit.
        "load_principal_root_protection",
        "principal_root_protections",
        "encrypted_recovery_kit",
        // The whole sign-in file holds the protection list; the agents
        // module reads only `load_owner_principals`.
        "load_auth_state",
    ];
    // Broader than the names: no word for opening a ciphertext, and nothing
    // of the person's kit or code.
    let words = [
        "decrypt",
        "recovery_kit",
        "recovery_archive",
        "recovery_code",
        "owner_recovery",
        "RecoveryKit",
        "data_key_from",
    ];
    let environment = ["env::", "var_os", "env!(", "option_env!"];
    // An inline test module is test code, not the module's own.
    let sources = sources.map(|(name, source)| {
        let production = source.split("#[cfg(test)]\npub(crate) mod tests {");
        (name, production.into_iter().next().unwrap())
    });
    for (name, source) in sources {
        for forbidden in key_functions.iter().chain(&words).chain(&environment) {
            assert!(!source.contains(forbidden), "{name} names `{forbidden}`");
        }
    }
    // The one key function they may call gives a new agent its key and the wrap.
    let calls = |name: &str| -> Vec<usize> {
        sources
            .iter()
            .map(|(_, source)| source.matches(name).count())
            .collect()
    };
    assert_eq!(calls("new_agent_data_key("), [1, 0, 0, 0, 0]);
    assert_eq!(calls("owner_root_wrap_key("), [0, 0, 0, 0, 0]);
}

#[derive(Serialize, Deserialize)]
struct FrozenOlderAgentFile {
    schema: String,
    sequence: u64,
    enabled: Option<Value>,
    agents: Vec<FrozenOlderAgent>,
}

#[derive(Serialize, Deserialize)]
struct FrozenOlderAgent {
    record: Value,
    protection: Value,
    #[serde(default = "frozen_active", skip_serializing_if = "is_frozen_active")]
    active: bool,
}

fn frozen_active() -> bool {
    true
}

fn is_frozen_active(active: &bool) -> bool {
    *active
}

/// The agent-file parser from before `model_tokens_spent`: `parse_strict`'s
/// round-trip, on a record shape that does not know the field.
fn frozen_older_agent_parser(bytes: &[u8]) -> Result<(), &'static str> {
    let file: FrozenOlderAgentFile = serde_json::from_slice(bytes).map_err(|_| DOES_NOT_PARSE)?;
    let found: Value = serde_json::from_slice(bytes).map_err(|_| DOES_NOT_PARSE)?;
    let written = serde_json::to_value(file).map_err(|_| DOES_NOT_PARSE)?;
    if written != found {
        return Err(NOT_OUR_FORM);
    }
    Ok(())
}

#[test]
fn an_older_build_refuses_a_spent_file_by_name_and_home_still_loads() {
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-older");
    write_change(&home, Operation::SetActive, |file| {
        let slot = &mut file.agents[0];
        slot.active = true;
        slot.record.updated_at = 10;
    })
    .unwrap();
    let field_less = home.agent_bytes();
    let field_less_text = std::str::from_utf8(&field_less).unwrap();
    assert!(
        !field_less_text.contains("model_tokens_spent"),
        "a zero total is absent from the file"
    );
    assert!(
        field_less_text.contains("last_audit"),
        "a write records the one-way audit field"
    );
    assert!(
        parse_strict(&field_less).is_ok(),
        "this build accepts the field-less file"
    );
    // last_audit and agent_did are one-way. The frozen parser refuses a file
    // that carries either before any spend. Stripping both leaves the older shape.
    assert_eq!(frozen_older_agent_parser(&field_less), Err(NOT_OUR_FORM));
    let mut older_shape = serde_json::from_slice::<Value>(&field_less).unwrap();
    older_shape.as_object_mut().unwrap().remove("last_audit");
    // With only agent_did left, the older build still refuses the file.
    assert_eq!(
        frozen_older_agent_parser(&serde_json::to_vec(&older_shape).unwrap()),
        Err(NOT_OUR_FORM),
        "agent_did alone is a field the older build does not write"
    );
    older_shape["agents"][0]
        .as_object_mut()
        .unwrap()
        .remove("agent_did");
    let older_shape = serde_json::to_vec(&older_shape).unwrap();
    assert_eq!(frozen_older_agent_parser(&older_shape), Ok(()));
    allow_dispatch_spend(home.path());
    charge_model_spend(home.path(), OWNER_ID, &agent.agent_id, (0, 0), 1, 64, None).unwrap();
    let bytes = home.agent_bytes();
    assert!(std::str::from_utf8(&bytes)
        .unwrap()
        .contains("model_tokens_spent"));
    assert_eq!(frozen_older_agent_parser(&bytes), Err(NOT_OUR_FORM));
    let mut without_spend = serde_json::from_slice::<Value>(&bytes).unwrap();
    without_spend["agents"][0]
        .as_object_mut()
        .unwrap()
        .remove("model_tokens_spent");
    let spent_only_removed = serde_json::to_vec(&without_spend).unwrap();
    assert_eq!(
        frozen_older_agent_parser(&spent_only_removed),
        Err(NOT_OUR_FORM)
    );
    without_spend.as_object_mut().unwrap().remove("last_audit");
    without_spend["agents"][0]
        .as_object_mut()
        .unwrap()
        .remove("agent_did");
    let without = serde_json::to_vec(&without_spend).unwrap();
    assert_eq!(frozen_older_agent_parser(&without), Ok(()));
    assert!(
        parse_strict(&without).is_ok(),
        "the older build accepts a field-less file parse_strict accepts"
    );
    let state = crate::auth::load_auth_state(home.path()).unwrap();
    assert!(
        state
            .principals
            .iter()
            .any(|record| record.principal_id == OWNER_ID),
        "Home still loads the owner"
    );
    assert!(
        parse_strict(&bytes).is_ok(),
        "the newer build reads the file"
    );
}

/// A record written before Unit 1 has no `agent_did`. This build still lists
/// it, shows no signing identity for it, and retires it without adding one.
#[test]
fn a_pre_u2_record_without_agent_did_lists_and_retires() {
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-pre-u2");
    let mut records: Value = serde_json::from_slice(&home.agent_bytes()).unwrap();
    records["agents"][0]
        .as_object_mut()
        .unwrap()
        .remove("agent_did");
    home.plant_audited(&records, records["sequence"].as_u64().unwrap() + 1);

    let listed = list_in_any_build(home.path(), &home.caller()).unwrap();
    let view = listed
        .iter()
        .find(|view| view.agent_id == agent.agent_id)
        .expect("the pre-U2 record is listed");
    assert_eq!(
        view.agent_did, None,
        "a pre-U2 record has no signing identity"
    );
    assert_eq!(
        serde_json::to_value(view).unwrap()["agent_did"],
        Value::Null
    );

    let retired = retire_in_any_build(home.path(), &home.caller(), &agent.agent_id, 11).unwrap();
    assert_eq!(retired.agent_id, agent.agent_id);
    assert_eq!(retired.agent_did, None);
    let stored = loaded(&home)
        .agents
        .into_iter()
        .find(|stored| stored.record.principal_id == agent.agent_id)
        .expect("the retired record stays stored");
    assert!(stored.record.retired_at.is_some(), "the record is retired");
    assert_eq!(
        stored.agent_did, None,
        "retire does not invent a signing identity"
    );
}

#[test]
fn an_audit_chain_holding_agent_events_checks_with_the_frozen_code() {
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-1");
    write_change(&home, Operation::SetActive, |file| {
        let slot = &mut file.agents[0];
        slot.active = true;
        slot.record.updated_at = 10;
    })
    .unwrap();
    allow_dispatch_spend(home.path());
    charge_model_spend(home.path(), OWNER_ID, &agent.agent_id, (0, 0), 1, 64, None).unwrap();
    rename_in_any_build(home.path(), &home.caller(), &agent.agent_id, "Helper 2", 10).unwrap();
    retire_in_any_build(home.path(), &home.caller(), &agent.agent_id, 11).unwrap();
    set_enabled_in_any_build(home.path(), &home.caller(), false, 12).unwrap();

    let path = crate::auth::auth_state_path(home.path()).unwrap();
    let stored: frozen_audit::FrozenAuditState =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let (_, runtime_did) = elastos_identity::load_or_create_did(home.path()).unwrap();
    frozen_audit::verify_audit_chain_from(&runtime_did, &stored)
        .expect("the frozen check accepts a chain that holds agent events");

    let agent_events: Vec<&str> = stored
        .audit
        .iter()
        .map(|event| event.event_type.as_str())
        .filter(|event_type| event_type.starts_with("agent."))
        .collect();
    assert_eq!(
        agent_events,
        [
            "agent.records.enable",
            "agent.record.create",
            "agent.record.active",
            "agent.record.spend",
            "agent.record.rename",
            "agent.record.retire",
            "agent.records.disable",
        ]
    );
    let spend = stored
        .audit
        .iter()
        .find(|event| event.event_type == "agent.record.spend")
        .expect("one spend row");
    assert!(spend.proof_binding_id.is_none() && spend.session_id.is_none());
    // Each stored event has exactly the frozen event's fields.
    let ours = serde_json::to_value(home.audit()).unwrap();
    assert_eq!(serde_json::to_value(&stored.audit).unwrap(), ours);
}

/// The launch lookup: one stored agent of the launcher's own, enabled and not
/// retired, and nothing else. The root reader the bridge calls gives the same
/// record, and the protection the sign-in loader keeps apart.
#[cfg(feature = "prototype-agents")]
#[test]
fn a_launch_finds_only_its_owners_enabled_unretired_agent() {
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-1");
    crate::agents::set_active(home.path(), &home.caller(), &agent.agent_id, true, 10).unwrap();
    let stored = crate::agents::stored_agent(home.path(), OWNER_ID, &agent.agent_id).unwrap();
    assert_eq!(stored.record.principal_id, agent.agent_id);
    assert_eq!(stored.record.owner.as_deref(), Some(OWNER_ID));
    let root =
        crate::auth::principal_stored_localhost_root(Some(home.path()), &agent.agent_id).unwrap();
    let by_root = stored_agent_for_root(home.path(), &agent.agent_id, &root)
        .unwrap()
        .expect("the root reader finds the same agent");
    assert_eq!(by_root.record.principal_id, agent.agent_id);
    let protection = stored_protection(home.path(), &agent.agent_id, &root)
        .unwrap()
        .expect("the agent's protection is in the file");
    assert_eq!(protection.principal_id, agent.agent_id);

    // A stored person who does not own it sees nothing, and so does a
    // person the Home does not hold.
    crate::auth::store_test_principal_root_protection(home.path(), "person:local:a5-other");
    assert_eq!(
        crate::agents::stored_agent(home.path(), "person:local:a5-other", &agent.agent_id)
            .unwrap_err()
            .to_string(),
        NO_SUCH_AGENT
    );
    assert_eq!(
        crate::agents::stored_agent(home.path(), "person:local:a5-stranger", &agent.agent_id)
            .unwrap_err()
            .to_string(),
        NOT_A_PERSON
    );
    assert_eq!(
        crate::agents::stored_agent(home.path(), OWNER_ID, AGENT_B)
            .unwrap_err()
            .to_string(),
        NO_SUCH_AGENT
    );

    // Retired and turned off are both no agent.
    retire_in_any_build(home.path(), &home.caller(), &agent.agent_id, 11).unwrap();
    assert_eq!(
        crate::agents::stored_agent(home.path(), OWNER_ID, &agent.agent_id)
            .unwrap_err()
            .to_string(),
        NO_SUCH_AGENT
    );
    set_enabled_in_any_build(home.path(), &home.caller(), false, 12).unwrap();
    assert_eq!(
        crate::agents::stored_agent(home.path(), OWNER_ID, &agent.agent_id)
            .unwrap_err()
            .to_string(),
        NOT_ENABLED
    );
}

/// A file with no `active` field is the shape from before this change.
#[cfg(feature = "prototype-agents")]
#[test]
fn existing_agent_records_keep_their_behaviour() {
    let (host, host_cid) = host_capsule(crate::agent_admission::tests::AGENT_HOST, b"old-record");
    let (home, agents) = home_with_agents(1, &host_cid);
    let raw = home.agent_bytes();
    assert!(!raw.windows(8).any(|window| window == b"\"active\""));
    assert!(parse_strict(&raw).unwrap().agents[0].active);
    assert_eq!(
        admit_walked(
            home.path(),
            home.path(),
            host.path(),
            Some(OWNER_ID),
            Some(&agents[0])
        )
        .unwrap()
        .unwrap()
        .actor(),
        agents[0]
    );
}

#[cfg(not(feature = "prototype-agents"))]
#[test]
fn with_the_feature_off_the_launch_lookup_refuses_by_name() {
    let home = Home::new();
    let caller = home.caller();
    let agent_id = plant_enabled_home_with_one_agent(
        home.path(),
        caller.principal_id,
        caller.proof_binding_id,
    );
    assert_eq!(loaded(&home).agents.len(), 1);
    assert_eq!(
        crate::agents::stored_agent(home.path(), OWNER_ID, &agent_id)
            .unwrap_err()
            .to_string(),
        FEATURE_OFF
    );
    // The root reader answers nothing rather than an error: a save that
    // carries a stored agent must not fail on the Home's own setting.
    assert!(stored_agent_for_root(
        home.path(),
        &agent_id,
        &crate::auth::principal_kind_localhost_root(&agent_id, PrincipalKind::Agent),
    )
    .unwrap()
    .is_none());
}

/// A Home with agents on and `count` real agents, each with its own wrap.
/// `home_with_agents` for rows in production files' test modules that run in
/// both builds: `None` in a build without agents. It keeps the cargo feature's
/// name out of those files, where the guard
/// `the_cargo_feature_is_read_in_one_place` reads every line.
#[cfg(feature = "prototype-agents")]
pub(crate) fn home_with_agents_if_built(
    count: usize,
    bundle_cid: &str,
) -> Option<(crate::agents::tests::Home, Vec<String>)> {
    Some(home_with_agents(count, bundle_cid))
}

/// See the feature-on twin: no agents exist in this build.
#[cfg(not(feature = "prototype-agents"))]
pub(crate) fn home_with_agents_if_built(
    _count: usize,
    _bundle_cid: &str,
) -> Option<(crate::agents::tests::Home, Vec<String>)> {
    None
}

/// `bundle_cid` is the CID creation stores for the Agent Host's bytes, from the
/// one walk the Runtime uses.
#[cfg(feature = "prototype-agents")]
pub(crate) fn home_with_agents(
    count: usize,
    bundle_cid: &str,
) -> (crate::agents::tests::Home, Vec<String>) {
    let home = crate::agents::tests::Home::new();
    let caller = home.caller();
    crate::agents::set_enabled(home.path(), &caller, true, 1).unwrap();
    let agents = (0..count)
        .map(|index| {
            let agent_id = crate::agents::create(
                home.path(),
                &caller,
                &crate::agents::CreateRequest {
                    display_name: format!("Agent {index}"),
                    agent_host: crate::agent_admission::tests::AGENT_HOST.to_string(),
                    request_id: format!("request-{index}"),
                },
                |host| {
                    Ok(
                        crate::agent_admission::VerifiedAgentHost::unchecked_for_test(
                            host,
                            crate::agent_admission::tests::AGENT_HOST_CID,
                            bundle_cid,
                        ),
                    )
                },
                1,
            )
            .unwrap()
            .agent_id;
            crate::agents::set_active(home.path(), &caller, &agent_id, true, 1).unwrap();
            agent_id
        })
        .collect();
    (home, agents)
}

/// Admission over one walk of `capsule`: the same value the launch route
/// carries through the grant check, admission, and the load. The capsules these
/// tests build are walkable.
fn admit_walked(
    data_dir: &Path,
    sign_in_store: &Path,
    capsule: &Path,
    launcher: Option<&str>,
    agent: Option<&str>,
) -> anyhow::Result<Option<crate::agent_admission::AdmissionContext>> {
    crate::agent_admission::admit_launch(
        data_dir,
        sign_in_store,
        launcher,
        agent,
        crate::agent_admission::walk_launch(capsule).expect("the test capsule walks"),
    )
}

/// One Agent Host capsule folder: a manifest that declares the agent kind and a
/// component, the entrypoint bytes, and an `.elastos-cid` receipt. Returns the
/// folder and the CID the Runtime's own walk gives its bytes.
#[cfg(feature = "prototype-agents")]
fn host_capsule(name: &str, entrypoint: &[u8]) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("capsule.json"),
        serde_json::json!({
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": name,
            "role": "app",
            "type": "wasm",
            "runtime_abi": "elastos.component/v1",
            "bus_contract": "elastos:bus@v1",
            "wit_world_sha256": "7a026e0a641c8c04214576dc85a677e0b52c9f02866d231119f9a3ba609d49e2",
            "execution": "component",
            "entrypoint": "main.wasm",
            "agent": {"kind": "agent"}
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(dir.path().join("main.wasm"), entrypoint).unwrap();
    let cid = crate::stage_cmd::bundle_cid(dir.path()).unwrap();
    std::fs::write(dir.path().join(".elastos-cid"), format!("{cid}\n")).unwrap();
    let cid = crate::stage_cmd::bundle_cid(dir.path()).unwrap();
    (dir, cid)
}

/// Two stored agents of one owner admit two actors, and each actor owns
/// the `UsersAI` root its own id derives. The owner's launch with no agent
/// stays unbound.
#[cfg(feature = "prototype-agents")]
#[test]
fn an_agent_launch_admits_each_agents_own_actor_and_root() {
    let (host, host_cid) = host_capsule(
        crate::agent_admission::tests::AGENT_HOST,
        b"agent host entrypoint",
    );
    let (home, agents) = home_with_agents(2, &host_cid);
    let caller = home.caller();
    let first = admit_walked(
        home.path(),
        home.path(),
        host.path(),
        Some(caller.principal_id),
        Some(agents[0].as_str()),
    )
    .unwrap()
    .unwrap();
    let second = admit_walked(
        home.path(),
        home.path(),
        host.path(),
        Some(caller.principal_id),
        Some(agents[1].as_str()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(first.actor(), agents[0]);
    assert_eq!(second.actor(), agents[1]);
    assert_ne!(first.actor(), second.actor());
    let root =
        |id: &str| crate::auth::principal_stored_localhost_root(Some(home.path()), id).unwrap();
    assert_ne!(root(&agents[0]), root(&agents[1]));
    for id in &agents {
        let own = root(id);
        assert!(own.starts_with("localhost://UsersAI/"), "{own}");
        assert_eq!(root(first.actor()), root(&agents[0]));
    }
    assert!(admit_walked(
        home.path(),
        home.path(),
        host.path(),
        Some(caller.principal_id),
        None
    )
    .unwrap()
    .is_none());
}

/// A launcher who does not own the agent is refused, whether that person
/// is stored with no agents or is no stored person at all.
#[cfg(feature = "prototype-agents")]
#[test]
fn an_agent_launch_refuses_a_launcher_who_does_not_own_the_agent() {
    let (host, host_cid) = host_capsule(
        crate::agent_admission::tests::AGENT_HOST,
        b"agent host entrypoint",
    );
    let (home, agents) = home_with_agents(1, &host_cid);
    crate::auth::store_test_principal_root_protection(home.path(), "person:local:a5-other");
    let error = admit_walked(
        home.path(),
        home.path(),
        host.path(),
        Some("person:local:a5-other"),
        Some(agents[0].as_str()),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "the caller owns no agent with that id");
    let error = admit_walked(
        home.path(),
        home.path(),
        host.path(),
        Some("person:local:a5-stranger"),
        Some(agents[0].as_str()),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), crate::agents::NOT_A_PERSON);
}

/// No launcher, no launch, and a child Runtime is not the Home that owns
/// the agent, whatever the launcher says.
#[cfg(feature = "prototype-agents")]
#[test]
fn an_agent_launch_needs_its_launcher_and_its_own_home() {
    let (host, host_cid) = host_capsule(
        crate::agent_admission::tests::AGENT_HOST,
        b"agent host entrypoint",
    );
    let (home, agents) = home_with_agents(1, &host_cid);
    let caller = home.caller();
    let error = admit_walked(
        home.path(),
        home.path(),
        host.path(),
        None,
        Some(agents[0].as_str()),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), crate::agent_admission::NO_LAUNCHER);
    let child = tempfile::tempdir().unwrap();
    let error = admit_walked(
        home.path(),
        child.path(),
        host.path(),
        Some(caller.principal_id),
        Some(agents[0].as_str()),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), crate::agent_admission::NOT_THE_HOME);
}

/// The capsule a launch would load must walk to the Agent Host bytes the agent
/// was created for. A different name, different bytes, a missing receipt, and a
/// forged receipt that claims the stored CID are all refused by name, and
/// admit no actor. In the forged receipt the folder writes
/// the stored CID itself, and only the Runtime's own walk decides.
#[cfg(feature = "prototype-agents")]
#[test]
fn an_agent_launch_refuses_a_capsule_that_is_not_the_stored_host() {
    let (stored_host, stored_cid) = host_capsule(
        crate::agent_admission::tests::AGENT_HOST,
        b"agent host entrypoint",
    );
    let (home, agents) = home_with_agents(1, &stored_cid);
    let caller = home.caller();
    let launch = |capsule: &Path| {
        admit_walked(
            home.path(),
            home.path(),
            capsule,
            Some(caller.principal_id),
            Some(agents[0].as_str()),
        )
    };
    let (other_name, _) = host_capsule("another-host", b"agent host entrypoint");
    assert_eq!(
        launch(other_name.path()).unwrap_err().to_string(),
        crate::agent_admission::NOT_THE_STORED_HOST
    );
    let (other_bytes, _) = host_capsule(
        crate::agent_admission::tests::AGENT_HOST,
        b"different entrypoint bytes",
    );
    assert_eq!(
        launch(other_bytes.path()).unwrap_err().to_string(),
        crate::agent_admission::NOT_THE_STORED_HOST
    );
    let (no_receipt, _) = host_capsule(
        crate::agent_admission::tests::AGENT_HOST,
        b"agent host entrypoint",
    );
    std::fs::remove_file(no_receipt.path().join(".elastos-cid")).unwrap();
    assert_eq!(
        launch(no_receipt.path()).unwrap_err().to_string(),
        crate::agent_admission::NOT_THE_STORED_HOST
    );
    // The forged receipt: the stored manifest name, the stored CID written into
    // the folder's own receipt, and different bytes. Only the walk decides.
    let (forged, _) = host_capsule(
        crate::agent_admission::tests::AGENT_HOST,
        b"forged agent host bytes",
    );
    std::fs::write(
        forged.path().join(".elastos-cid"),
        format!("{stored_cid}\n"),
    )
    .unwrap();
    assert_eq!(
        launch(forged.path()).unwrap_err().to_string(),
        crate::agent_admission::NOT_THE_STORED_HOST
    );
    // The stored host itself still admits the agent's actor.
    assert_eq!(
        launch(stored_host.path()).unwrap().unwrap().actor(),
        agents[0]
    );
}

/// With the feature off, an agent launch is refused before any lookup.
#[cfg(not(feature = "prototype-agents"))]
#[test]
fn with_the_feature_off_an_agent_launch_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let capsule = dir.path().join("capsule");
    std::fs::create_dir_all(&capsule).unwrap();
    std::fs::write(
        capsule.join("capsule.json"),
        serde_json::json!({
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "agent-host",
            "role": "app",
            "type": "wasm",
            "entrypoint": "main.wasm"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(capsule.join("main.wasm"), b"entrypoint").unwrap();
    let error = admit_walked(
        dir.path(),
        dir.path(),
        &capsule,
        Some("person:local:a5-owner"),
        Some("agent:v2:cccccccccccccccccccccccccccccccc"),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), crate::agents::FEATURE_OFF);
}

/// The merged loader returns the stored agent once, from either return path,
/// and a save of what it returned writes the owner's records only.
#[cfg(feature = "prototype-agents")]
#[test]
fn the_loader_returns_the_stored_agent_and_the_save_holds_it_back() {
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-1");
    // The cold read and the cached read both carry the agent, once.
    for _ in 0..2 {
        let state = crate::auth::load_auth_state(home.path()).unwrap();
        let found: Vec<&PrincipalRecord> = state
            .principals
            .iter()
            .filter(|record| record.principal_id == agent.agent_id)
            .collect();
        assert_eq!(found.len(), 1, "the agent is returned once");
        assert_eq!(found[0].kind, PrincipalKind::Agent);
        assert_eq!(found[0].owner.as_deref(), Some(OWNER_ID));
        assert_eq!(found[0].role, RuntimePrincipalRole::Guest);
        assert_eq!(
            found[0].proof_binding.kind,
            ProofBindingKind::AgentAdmission
        );
        assert_eq!(found[0].proof_binding.subject, found[0].principal_id);
    }

    // A save of the loader's answer writes the sign-in file's own records.
    let state = crate::auth::load_auth_state(home.path()).unwrap();
    crate::auth::save_auth_state(home.path(), &state, None).unwrap();
    let path = crate::auth::auth_state_path(home.path()).unwrap();
    let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let ids: Vec<&str> = saved["principals"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|record| record["principal_id"].as_str())
        .collect();
    assert!(ids.contains(&OWNER_ID));
    assert!(
        !ids.contains(&agent.agent_id.as_str()),
        "the sign-in file holds no agent: {ids:?}"
    );
    // The agent file keeps its one record, and its protection still opens.
    assert_eq!(loaded(&home).agents.len(), 1);
    let root =
        crate::auth::principal_stored_localhost_root(Some(home.path()), &agent.agent_id).unwrap();
    assert!(
        crate::auth::load_principal_root_protection(home.path(), &agent.agent_id, &root)
            .unwrap()
            .is_some()
    );
}

/// Row 4: an agent writes and reads only its own root, in its own key. The
/// bytes at rest are not the plaintext, and another person cannot read them.
#[cfg(feature = "prototype-agents")]
#[test]
fn an_agent_writes_and_reads_its_own_root_only() {
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-1");
    let root =
        crate::auth::principal_stored_localhost_root(Some(home.path()), &agent.agent_id).unwrap();
    let owner_root =
        crate::auth::principal_stored_localhost_root(Some(home.path()), OWNER_ID).unwrap();
    assert_ne!(root, owner_root);
    let object_uri = format!("{root}/journal/notes.md");
    let path = elastos_common::localhost::rooted_localhost_fs_path(home.path(), &object_uri)
        .expect("the URI has a canonical path");
    let body = b"agent a journal";
    crate::auth::write_principal_root_object(
        home.path(),
        &agent.agent_id,
        &root,
        &object_uri,
        &path,
        body,
    )
    .unwrap();
    assert_eq!(
        crate::auth::read_principal_root_object(
            home.path(),
            &agent.agent_id,
            &root,
            &object_uri,
            &path,
        )
        .unwrap(),
        body
    );
    // The plaintext is nowhere at rest under the data folder.
    let mut files = Vec::new();
    collect_files(home.path(), &mut files);
    assert!(
        !files
            .iter()
            .any(|bytes| bytes.windows(body.len()).any(|w| w == body)),
        "the journal is not stored in the clear"
    );
    // The owner cannot read it through the agent's root.
    assert!(crate::auth::read_principal_root_object(
        home.path(),
        OWNER_ID,
        &root,
        &object_uri,
        &path,
    )
    .is_err());
}

/// Every file under `dir`, for a test that looks for plaintext at rest.
#[cfg(feature = "prototype-agents")]
fn collect_files(dir: &Path, found: &mut Vec<Vec<u8>>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_files(&path, found);
        } else {
            found.push(std::fs::read(&path).unwrap());
        }
    }
}

/// The owner-root arm opens only the protection the agent file stores.
#[cfg(feature = "prototype-agents")]
#[test]
fn an_owner_root_protection_the_agent_file_does_not_store_opens_nothing() {
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-1");
    let root =
        crate::auth::principal_stored_localhost_root(Some(home.path()), &agent.agent_id).unwrap();
    let stored = crate::auth::load_principal_root_protection(home.path(), &agent.agent_id, &root)
        .unwrap()
        .expect("the loader finds the agent's protection");
    // The same shape for a person's root: the file holds no agent for it.
    let owner_root =
        crate::auth::principal_stored_localhost_root(Some(home.path()), OWNER_ID).unwrap();
    let mut person = stored.clone();
    person.principal_id = OWNER_ID.to_string();
    person.localhost_root = owner_root;
    assert_eq!(
        crate::auth::open_agent_root_data_key(home.path(), &person)
            .unwrap_err()
            .to_string(),
        "agent file holds no record for this principal root"
    );
    // The agent's own protection with one field changed is not the stored one.
    let mut changed = stored.clone();
    changed.data_key_id = "00".repeat(32);
    assert_eq!(
        crate::auth::open_agent_root_data_key(home.path(), &changed)
            .unwrap_err()
            .to_string(),
        "principal-root protection is not the agent file's stored one"
    );
    // The stored protection opens the key the record names.
    let key = crate::auth::open_agent_root_data_key(home.path(), &stored).unwrap();
    assert_eq!(
        crate::auth::principal_data_key_id(key.here().unwrap().as_slice()),
        stored.data_key_id.as_str()
    );
}

/// With the feature off the owner's load carries no agent and no agent's
/// protection, though a valid enabled agent file sits beside it.
#[cfg(not(feature = "prototype-agents"))]
#[test]
fn with_the_feature_off_the_owner_load_carries_no_agent_record() {
    let home = Home::new();
    // The agent file is written directly, with no writer and no audit append:
    // this row is about the owner's load, and its setup must not itself save
    // what the load would merge.
    turn_on(&home);
    home.plant(&as_json(&enabled_file(vec![stored_agent(
        OWNER_ID, AGENT_A,
    )])));
    let agent_id = AGENT_A.to_string();
    let state = crate::auth::load_auth_state(home.path()).unwrap();
    assert_eq!(state.principals.len(), 1, "{:?}", state.principals);
    assert!(state
        .principals
        .iter()
        .all(|record| record.principal_id != agent_id));
    assert_eq!(state.principals[0].principal_id, OWNER_ID);
    let root = crate::auth::principal_kind_localhost_root(&agent_id, PrincipalKind::Agent);
    assert!(
        crate::auth::load_principal_root_protection(home.path(), &agent_id, &root)
            .unwrap()
            .is_none()
    );
}

/// This thread already holds the agent file lock. A second write lock is refused.
#[test]
fn lock_for_write_refuses_when_this_thread_already_holds_it() {
    let home = Home::new();
    let _held = hold_agent_file_lock_for_test(home.path()).unwrap();
    let err = match open(home.path(), true) {
        Err(err) => err,
        Ok(_) => panic!("a second write lock was taken"),
    };
    assert_eq!(
        err.downcast_ref::<Named>().map(|named| named.0),
        Some(LOCK_ORDER),
        "{err}"
    );
}

/// A writer held in one Home leaves another Home's writer free, and still
/// shuts out a second writer of its own Home. With one process mutex for
/// every Home, a paused writer used up another Home's bounded charge wait.
/// The 60 s receive only bounds a hang on the old code.
#[cfg(unix)]
#[test]
fn a_writer_held_in_one_home_leaves_another_home_free() {
    let (held_home, free_home) = (Home::new(), Home::new());
    let held = hold_agent_file_lock_for_test(held_home.path()).unwrap();
    let write_in = |dir: PathBuf, wait: Duration| {
        let (sent, answer) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            let opened = open_for(&dir, true, Some(wait)).map(drop);
            let _ = sent.send(opened.map_err(|err| reason_of(&err)));
        });
        (writer, answer)
    };
    let (same, same_answer) = write_in(held_home.path().to_path_buf(), HEAL_LOCK_WAIT);
    let same_home = same_answer.recv_timeout(Duration::from_secs(60));
    let (other, other_answer) = write_in(free_home.path().to_path_buf(), CHARGE_LOCK_WAIT);
    let other_home = other_answer.recv_timeout(Duration::from_secs(60));
    drop(held);
    same.join().unwrap();
    other.join().unwrap();
    assert_eq!(same_home, Ok(Err(LOCK_NOT_FREE)));
    assert_eq!(other_home, Ok(Ok(())));
}

fn source_from<'a>(source: &'a str, needle: &str) -> &'a str {
    let start = source
        .find(needle)
        .unwrap_or_else(|| panic!("missing {needle}"));
    &source[start..]
}

fn source_until<'a>(source: &'a str, needle: &str) -> &'a str {
    let end = source
        .find(needle)
        .unwrap_or_else(|| panic!("missing {needle}"));
    &source[..end]
}

/// Gateway, public gateway, `home --browser`, and standalone serve heal after
/// the host lock. The managed runtime does not. A heal is one write for every
/// non-retired agent and it is not stopped at 64.
#[test]
fn host_starts_heal_after_the_lock_and_skip_no_agent() {
    let agents = include_str!("../agents.rs");
    let raise = source_until(
        source_from(agents, "fn raise_spend_file_to_signed_floor"),
        "\nfn quiet_when_agents_are_unavailable",
    );
    let sub = raise.find("is_subordinate_managed_runtime()").unwrap();
    let opened = raise.find("open(").unwrap();
    assert!(sub < opened, "the managed runtime returns before any read");
    assert!(!raise.contains("0..64"), "a heal stops after 64 agents");
    assert!(!raise.contains("!agent.active"));
    let copy = source_until(
        source_from(agents, "fn raised_copy"),
        "\npub(crate) fn charge_model_spend",
    );
    assert!(!copy.contains("0..64"));
    assert!(
        !copy.contains("!agent.active"),
        "an inactive agent is skipped"
    );
    assert!(!copy.contains("load_auth_state"));
    assert!(!copy.contains("signed_spend_floor"));
    assert!(copy.contains(".floor("));
    assert_eq!(raise.matches("load_spend_audit(").count(), 1);
    let lock_fn = source_until(source_from(agents, "fn lock_for_write"), "\nfn open(");
    let open_fail = lock_fn.find("Err(_) => Err(Named(LOCK_NOT_FREE)").unwrap();
    let waited = lock_fn.find("exclusive_within").unwrap();
    let process = lock_fn.find("AGENT_WRITE").unwrap();
    assert!(
        open_fail < waited,
        "a lock that cannot be opened waits out the bound"
    );
    assert!(waited < process, "the flock wait holds the process mutex");
    assert!(!agents.contains("auth-state.json"));
    let bounded = [
        source_until(
            source_from(agents, "fn wait_agent_file_lock"),
            "\npub(crate) fn model_spend",
        ),
        source_until(
            source_from(agents, "fn model_spend"),
            "\nfn hosted_owner_still_approved",
        ),
        source_until(
            source_from(agents, "fn hosted_charge_still_standing"),
            "\n/// Writes every non-retired",
        ),
        source_until(
            source_from(agents, "fn charge_model_spend"),
            "\n/// Writes `after`",
        ),
    ];
    for body in bounded {
        assert!(
            body.contains("CHARGE_LOCK_WAIT"),
            "a charge, spend, or standing check does not bound the agent file lock"
        );
    }

    let start = source_until(
        source_from(include_str!("../host_lock.rs"), "fn start_host_for_agents"),
        "\npub fn acquire_host_process_lock",
    );
    let lock = start.find("acquire_host_process_lock(").unwrap();
    let prepare = start.find("prepare_files(").unwrap();
    let skip = start.find("refusal_leaves_elastos_unmade").unwrap();
    let heal = start.find("raise_spend_file_to_signed_floor(").unwrap();
    assert!(
        lock < prepare && prepare < skip && skip < heal,
        "host lock, then prepare, then skip a refused heal before it opens"
    );
    assert!(start.contains("agent spend heal skipped"));
    assert!(start.contains("tracing::warn!"));
    assert!(start.contains("agent spend heal did not run"));
    assert!(!start.contains(".map_err(anyhow::Error::msg)?"));

    let serve = source_from(include_str!("../serve_cmd.rs"), "pub async fn run_serve");
    let serve = source_until(serve, "\n#[cfg");
    assert!(!serve.contains("raise_spend_file_to_signed_floor"));
    let branch = serve.find("if subordinate_host").unwrap();
    let call = serve.find("start_host_for_agents(").unwrap();
    assert!(branch < call, "the subordinate check comes first");
    assert!(serve[branch..call].contains("} else {"));
    assert!(
        serve[call..call + 280].contains("prepare_localhost_files"),
        "serve prepares before the heal"
    );

    let gateway = include_str!("../gateway_cmd.rs");
    let calls: Vec<usize> = gateway
        .match_indices("start_host_for_agents(")
        .map(|(at, _)| at)
        .collect();
    assert_eq!(calls.len(), 2);
    for (at, role) in calls.iter().zip(["gateway", "gateway-public"]) {
        let window = &gateway[*at..(*at + 360).min(gateway.len())];
        assert!(
            window.contains(&format!("\"{role}\"")),
            "{role} is not this start: {window}"
        );
        assert!(
            window.contains("prepare_files(&data_dir)?"),
            "{role} does not prepare after the lock: {window}"
        );
        if role == "gateway" {
            assert!(!window.contains("gateway-public"), "{window}");
        }
    }

    let browser = source_from(
        include_str!("../gateway_entry.rs"),
        "pub async fn run_browser_home",
    );
    assert!(
        browser.contains("run_gateway_direct_with_ready("),
        "home --browser starts the local gateway"
    );

    let decision = source_until(
        source_from(
            include_str!("../api/model_provider_egress_decision.rs"),
            "fn approved_for_owner",
        ),
        "\n/// Stages the pending",
    );
    let prefix = decision.find("model:hosted-").unwrap();
    let contract = decision.find("offer_uses_connection_authority").unwrap();
    assert!(prefix < contract);
    assert!(decision.contains("connection.is_none()"));
    assert!(decision.contains("requested_by_proof"));
}

fn fresh_agent_home() -> (tempfile::TempDir, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let owner = "person:local:file-owner";
    crate::auth::store_test_human_principal(dir.path(), owner);
    let agent = plant_for_dispatch(dir.path(), owner, owner);
    (dir, owner.to_string(), agent)
}

fn kept_bytes(dir: &Path) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let agent = std::fs::read(agent_file_path(dir).unwrap()).unwrap();
    let auth = std::fs::read(crate::auth::auth_state_path(dir).unwrap()).unwrap();
    let lock_path = agent_file_path(dir)
        .unwrap()
        .with_file_name("agent-records.json.lock");
    let lock = std::fs::read(&lock_path).unwrap_or_default();
    (agent, auth, lock)
}

fn assert_start_refuses(dir: &Path, owner: &str, agent: &str, reason: &'static str) {
    let before = kept_bytes(dir);
    for role in ["gateway", "gateway-public", "serve"] {
        crate::host_lock::start_host_for_agents(dir, role, "127.0.0.1:9", |_| Ok(())).unwrap();
        assert_eq!(
            kept_bytes(dir),
            before,
            "{role} wrote before or during the heal"
        );
    }
    let err = charge_model_spend(dir, owner, agent, (0, 0), 1, 64, None).unwrap_err();
    assert!(
        matches!(err, SpendRefusal::Name(name) if name == reason),
        "{err:?}"
    );
    assert_eq!(kept_bytes(dir), before, "a refused charge wrote the file");
}

/// A damaged, newer, unreadable, or Windows agents file still lets Home start.
/// A charge is refused by that file's name, and nothing is written.
#[test]
fn a_damaged_newer_unreadable_or_windows_agents_file_still_starts() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, owner, agent) = fresh_agent_home();
    let path = agent_file_path(dir.path()).unwrap();
    let good = std::fs::read(&path).unwrap();

    std::fs::write(&path, b"{").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_start_refuses(dir.path(), &owner, &agent, DOES_NOT_PARSE);

    let mut newer: Value = serde_json::from_slice(&good).unwrap();
    newer["later_field"] = json!(1);
    crate::auth::atomic_write(&path, &serde_json::to_vec_pretty(&newer).unwrap()).unwrap();
    assert_start_refuses(dir.path(), &owner, &agent, NOT_OUR_FORM);

    crate::auth::atomic_write(&path, &good).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_start_refuses(dir.path(), &owner, &agent, MODE_TOO_WIDE);

    let before = kept_bytes(dir.path());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    crate::host_lock::start_host_for_agents(dir.path(), "serve", "127.0.0.1:9", |_| Ok(()))
        .unwrap();
    let err = charge_model_spend(dir.path(), &owner, &agent, (0, 0), 1, 64, None).unwrap_err();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(matches!(err, SpendRefusal::Name(NOT_REGULAR)), "{err:?}");
    assert_eq!(kept_bytes(dir.path()), before);

    crate::auth::atomic_write(&path, &good).unwrap();
    let _windows = plant_windows_custody();
    assert_start_refuses(dir.path(), &owner, &agent, WINDOWS_AGENT_FILE);
}

#[derive(Clone)]
struct HealLog(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for HealLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn capture_warns(body: impl FnOnce()) -> String {
    let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let writer = HealLog(buf.clone());
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .without_time()
        .with_writer(move || writer.clone())
        .finish();
    let _subscriber = crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);
    body();
    let text = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
    text
}

fn file_spent(dir: &Path, agent: &str) -> u64 {
    let path = agent_file_path(dir).unwrap();
    let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    value["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["record"]["principal_id"] == agent)
        .and_then(|row| row["model_tokens_spent"].as_u64())
        .unwrap_or(0)
}

fn event_floor(dir: &Path, agent: &str) -> u64 {
    crate::auth::load_auth_state(dir)
        .unwrap()
        .audit
        .iter()
        .filter(|event| {
            event.event_type == "agent.record.spend" && event.principal_id.as_deref() == Some(agent)
        })
        .filter_map(|event| {
            event
                .reason
                .split_whitespace()
                .find_map(|word| word.strip_prefix("spent=")?.parse::<u64>().ok())
        })
        .max()
        .unwrap()
}

fn spend_events(dir: &Path) -> usize {
    crate::auth::load_auth_state(dir)
        .unwrap()
        .audit
        .iter()
        .filter(|event| event.event_type == "agent.record.spend")
        .count()
}

struct Behind {
    dir: tempfile::TempDir,
    owner: String,
    agent: String,
    other: String,
    floor: u64,
    other_floor: u64,
}

fn home_behind_its_floor() -> Behind {
    let (dir, owner, agent) = fresh_agent_home();
    let other = plant_another_dispatch(dir.path(), &owner, "request-b");
    charge_model_spend(dir.path(), &owner, &agent, (0, 0), 40, 100, None).unwrap();
    charge_model_spend(dir.path(), &owner, &other, (0, 0), 30, 100, None).unwrap();
    let floor = event_floor(dir.path(), &agent);
    let other_floor = event_floor(dir.path(), &other);
    assert!(floor >= 40, "{floor}");
    assert!(other_floor >= 30, "{other_floor}");
    plant_stored_total(dir.path(), &agent, 0, true);
    plant_stored_total(dir.path(), &other, 0, true);
    assert_eq!(file_spent(dir.path(), &agent), 0);
    assert_eq!(file_spent(dir.path(), &other), 0);
    Behind {
        dir,
        owner,
        agent,
        other,
        floor,
        other_floor,
    }
}

fn assert_named(err: SpendRefusal, reason: &str) {
    match err {
        SpendRefusal::Name(name) => assert_eq!(name, reason),
        other => panic!("unnamed refusal {other:?}"),
    }
}

fn assert_charge_refused(home: &Behind, reason: &str) {
    let files = (
        file_spent(home.dir.path(), &home.agent),
        file_spent(home.dir.path(), &home.other),
    );
    let err = charge_model_spend(
        home.dir.path(),
        &home.owner,
        &home.agent,
        (0, 0),
        1,
        100,
        None,
    )
    .unwrap_err();
    assert_named(err, reason);
    assert_eq!(
        (
            file_spent(home.dir.path(), &home.agent),
            file_spent(home.dir.path(), &home.other),
        ),
        files,
        "a refused charge wrote a total"
    );
}

fn charge_then_restart_stays_above_the_floor(home: &Behind) {
    let rows = spend_events(home.dir.path());
    let _ = crate::model_budget::take_spend_audit_loads();
    raise_spend_file_to_signed_floor(home.dir.path()).unwrap();
    assert_eq!(
        crate::model_budget::take_spend_audit_loads(),
        1,
        "a heal read the sign-in file once for two agents"
    );
    assert_eq!(
        spend_events(home.dir.path()),
        rows,
        "the heal appended a spend"
    );
    assert_eq!(file_spent(home.dir.path(), &home.agent), home.floor);
    assert_eq!(file_spent(home.dir.path(), &home.other), home.other_floor);
    charge_model_spend(
        home.dir.path(),
        &home.owner,
        &home.agent,
        (0, 0),
        1,
        100,
        None,
    )
    .unwrap();
    let charged = file_spent(home.dir.path(), &home.agent);
    assert!(charged > home.floor, "{charged} {}", home.floor);
    assert_eq!(file_spent(home.dir.path(), &home.other), home.other_floor);
    crate::host_lock::start_host_for_agents(home.dir.path(), "serve", "127.0.0.1:9", |_| Ok(()))
        .unwrap();
    assert_eq!(file_spent(home.dir.path(), &home.agent), charged);
    assert_eq!(file_spent(home.dir.path(), &home.other), home.other_floor);
    charge_model_spend(
        home.dir.path(),
        &home.owner,
        &home.agent,
        (0, 0),
        1,
        100,
        None,
    )
    .unwrap();
    let again = file_spent(home.dir.path(), &home.agent);
    assert!(again > charged, "{again} {charged}");
    assert!(again > home.floor, "{again} {}", home.floor);
}

fn warn_once_on_start(dir: &Path, reason: &str) -> String {
    let _ = crate::model_budget::take_spend_audit_loads();
    let log = capture_warns(|| {
        crate::host_lock::start_host_for_agents(dir, "gateway", "127.0.0.1:9", |_| Ok(())).unwrap();
    });
    assert_eq!(
        crate::model_budget::take_spend_audit_loads(),
        1,
        "start read the sign-in file once: {log}"
    );
    assert_eq!(log.matches(reason).count(), 1, "{log}");
    log
}

/// A start with no refusal writes each stored total up to its signed floor
/// and appends no spend event.
#[test]
fn a_normal_start_heals() {
    let home = home_behind_its_floor();
    let rows = spend_events(home.dir.path());
    assert_eq!(file_spent(home.dir.path(), &home.agent), 0);
    crate::host_lock::start_host_for_agents(home.dir.path(), "serve", "127.0.0.1:9", |_| Ok(()))
        .unwrap();
    assert_eq!(file_spent(home.dir.path(), &home.agent), home.floor);
    assert_eq!(file_spent(home.dir.path(), &home.other), home.other_floor);
    assert_eq!(
        spend_events(home.dir.path()),
        rows,
        "the heal appended a spend"
    );
}

/// A full disk is an injected write failure. Home starts, the charge is refused
/// by name, and the next charge that can heal stays at or above the signed floor.
#[test]
fn a_full_disk_lets_home_start_and_the_charge_keeps_the_floor() {
    let home = home_behind_its_floor();
    let _fault = fail_spend_file_write();
    let log = warn_once_on_start(home.dir.path(), CANNOT_WRITE);
    assert!(
        !log.contains(SIGN_IN_CANNOT_READ),
        "a write failure was named as the sign-in file: {log}"
    );
    assert_eq!(file_spent(home.dir.path(), &home.agent), 0);
    let rows = spend_events(home.dir.path());
    assert_charge_refused(&home, CANNOT_WRITE);
    assert_eq!(spend_events(home.dir.path()), rows);
    drop(_fault);
    charge_then_restart_stays_above_the_floor(&home);
}

/// Windows answers before the sign-in read and before the parent check.
#[test]
fn windows_answers_before_the_sign_in_read_and_the_parent_check() {
    let agents = include_str!("../agents.rs");
    let raise = source_until(
        source_from(agents, "fn raise_spend_file_to_signed_floor"),
        "\nfn quiet_when_agents_are_unavailable",
    );
    let windows = raise.find("cfg(not(unix))").expect("windows heal");
    let audit = raise.find("load_spend_audit(").expect("spend audit");
    assert!(
        windows < audit,
        "the heal reads the sign-in file on Windows"
    );
    let wait = source_until(
        source_from(agents, "fn wait_agent_file_lock"),
        "\nfn release_probe_lock",
    );
    let named = wait.find("WINDOWS_AGENT_FILE").expect("windows wait");
    let parent = wait
        .find("ensure_regular_auth_parent")
        .expect("parent check");
    assert!(named < parent, "the wait checks the parent on Windows");
    let lock = source_until(
        source_from(agents, "fn lock_for_write"),
        "\nfn acquire_agent_lock(",
    );
    let named = lock.find("WINDOWS_AGENT_FILE").expect("windows writer");
    let take = lock.find("acquire_agent_lock_for").expect("writer take");
    assert!(named < take, "the writer checks the parent on Windows");
}

/// The spend heal does not block the start. The gateway's own audit check
/// still needs a readable sign-in file, and that check stays.
#[test]
fn the_spend_heal_does_not_block_the_start_and_the_gateway_audit_still_needs_a_readable_sign_in_file(
) {
    let gateway = include_str!("../gateway_cmd.rs");
    assert_eq!(
        gateway.matches("verify_auth_audit_chain_ready(").count(),
        2,
        "gateway and gateway-public keep their own sign-in audit check"
    );
    use std::os::unix::fs::PermissionsExt;
    let home = home_behind_its_floor();
    let path = crate::auth::auth_state_path(home.dir.path()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    crate::auth::invalidate_verified_auth_state_cache_for_test(home.dir.path());
    let log = warn_once_on_start(home.dir.path(), SIGN_IN_CANNOT_READ);
    assert!(
        !log.contains(CANNOT_READ),
        "the sign-in file was named as the agent file: {log}"
    );
    assert_eq!(file_spent(home.dir.path(), &home.agent), 0);
    assert_charge_refused(&home, SIGN_IN_CANNOT_READ);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    crate::auth::invalidate_verified_auth_state_cache_for_test(home.dir.path());
    charge_then_restart_stays_above_the_floor(&home);
}

fn assert_heal_wait(elapsed: std::time::Duration) {
    let slack = std::time::Duration::from_millis(20);
    assert!(
        elapsed + slack >= HEAL_LOCK_WAIT,
        "the held lock did not wait: {elapsed:?}"
    );
    assert!(
        elapsed <= HEAL_LOCK_WAIT + std::time::Duration::from_secs(2),
        "the heal waited {elapsed:?}, bound {HEAL_LOCK_WAIT:?}"
    );
}

/// A held agent lock makes start return within the bound. The charge is refused
/// by name until the lock is free, then it stays at or above the signed floor.
#[test]
fn a_held_agent_lock_lets_home_start_within_the_bound() {
    let home = home_behind_its_floor();
    let path = agent_file_path(home.dir.path())
        .unwrap()
        .with_file_name("agent-records.json.lock");
    let held = crate::host_lock::FileLock::exclusive(
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap(),
    )
    .unwrap();
    let _ = take_agent_lock_wait();
    assert_eq!(
        raise_spend_file_to_signed_floor(home.dir.path()),
        Err(LOCK_NOT_FREE)
    );
    assert_heal_wait(take_agent_lock_wait().expect("the heal did not wait"));
    let log = warn_once_on_start(home.dir.path(), LOCK_NOT_FREE);
    assert_heal_wait(take_agent_lock_wait().expect("start did not wait"));
    assert!(!log.contains(CANNOT_READ), "{log}");
    let rows = spend_events(home.dir.path());
    assert_charge_refused(&home, LOCK_NOT_FREE);
    assert_heal_wait(take_agent_lock_wait().expect("the charge did not wait"));
    assert_eq!(spend_events(home.dir.path()), rows);
    assert_eq!(file_spent(home.dir.path(), &home.agent), 0);
    drop(held);
    charge_then_restart_stays_above_the_floor(&home);
}

/// A lock path that cannot be opened is the same name, and Home still starts.
#[test]
fn a_lock_that_cannot_be_opened_lets_home_start() {
    let home = home_behind_its_floor();
    let path = agent_file_path(home.dir.path())
        .unwrap()
        .with_file_name("agent-records.json.lock");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let _ = take_agent_lock_wait();
    assert_eq!(
        raise_spend_file_to_signed_floor(home.dir.path()),
        Err(LOCK_NOT_FREE)
    );
    assert!(
        take_agent_lock_wait().is_none(),
        "a lock that cannot be opened waited"
    );
    warn_once_on_start(home.dir.path(), LOCK_NOT_FREE);
    assert!(
        take_agent_lock_wait().is_none(),
        "start waited on a lock that cannot be opened"
    );
    let rows = spend_events(home.dir.path());
    assert_charge_refused(&home, LOCK_NOT_FREE);
    assert_eq!(spend_events(home.dir.path()), rows);
    std::fs::remove_dir(&path).unwrap();
    charge_then_restart_stays_above_the_floor(&home);
}

fn home_at_its_floor() -> (tempfile::TempDir, String, String) {
    let (dir, owner, agent) = fresh_agent_home();
    charge_model_spend(dir.path(), &owner, &agent, (0, 0), 40, 100, None).unwrap();
    assert_eq!(
        file_spent(dir.path(), &agent),
        event_floor(dir.path(), &agent)
    );
    (dir, owner, agent)
}

fn hold_external_agent_lock(dir: &Path) -> crate::host_lock::FileLock {
    let path = agent_file_path(dir)
        .unwrap()
        .with_file_name("agent-records.json.lock");
    crate::host_lock::FileLock::exclusive(
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap(),
    )
    .unwrap()
}

fn assert_charge_wait(elapsed: std::time::Duration) {
    let slack = std::time::Duration::from_millis(50);
    assert!(
        elapsed + slack >= CHARGE_LOCK_WAIT,
        "the held lock did not wait out the bound: {elapsed:?}"
    );
    assert!(
        elapsed <= CHARGE_LOCK_WAIT + std::time::Duration::from_secs(2),
        "the check waited {elapsed:?}, bound {CHARGE_LOCK_WAIT:?}"
    );
}

/// The file already holds its signed floor. A held lock refuses the charge,
/// the spend read, and the standing check by name, within the bound, and the
/// three waits overlap.
#[test]
fn a_held_lock_on_a_current_file_refuses_within_two_seconds() {
    let (dir, owner, agent) = home_at_its_floor();
    let _held = hold_external_agent_lock(dir.path());
    let started = std::time::Instant::now();
    let spawn = |owner: String, agent: String, kind: u8| {
        let dir = dir.path().to_path_buf();
        std::thread::spawn(move || {
            let _ = take_agent_lock_wait();
            let name = |err: SpendRefusal| match err {
                SpendRefusal::Name(name) => name,
                other => panic!("{other:?}"),
            };
            let refusal = match kind {
                0 => name(
                    charge_model_spend(&dir, &owner, &agent, (0, 0), 1, 100, None).unwrap_err(),
                ),
                1 => model_spend(&dir, &agent).unwrap_err(),
                _ => name(
                    hosted_charge_still_standing(&dir, &owner, &agent, "offer-held").unwrap_err(),
                ),
            };
            (refusal, take_agent_lock_wait())
        })
    };
    let charge = spawn(owner.clone(), agent.clone(), 0);
    let spend = spawn(owner.clone(), agent.clone(), 1);
    let standing = spawn(owner, agent.clone(), 2);
    let charge = charge.join().unwrap();
    let spend = spend.join().unwrap();
    let standing = standing.join().unwrap();
    let elapsed = started.elapsed();
    for (refusal, wait) in [&charge, &spend, &standing] {
        assert_eq!(*refusal, LOCK_NOT_FREE);
        assert_charge_wait(wait.expect("the check did not wait"));
    }
    assert!(
        elapsed < CHARGE_LOCK_WAIT + std::time::Duration::from_millis(1500),
        "the three waits were one after another: {elapsed:?}"
    );
    assert_eq!(
        file_spent(dir.path(), &agent),
        event_floor(dir.path(), &agent)
    );
}

/// A directory at the lock path is the lock name, on a file that is current.
#[test]
fn a_lock_directory_on_a_current_file_is_named_lock_not_free() {
    let (dir, owner, agent) = home_at_its_floor();
    let path = agent_file_path(dir.path())
        .unwrap()
        .with_file_name("agent-records.json.lock");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let _ = take_agent_lock_wait();
    let err = charge_model_spend(dir.path(), &owner, &agent, (0, 0), 1, 100, None).unwrap_err();
    assert_named(err, LOCK_NOT_FREE);
    assert!(take_agent_lock_wait().is_none(), "a lock directory waited");
    assert_eq!(model_spend(dir.path(), &agent), Err(LOCK_NOT_FREE));
    assert!(take_agent_lock_wait().is_none(), "spend waited");
    let standing =
        hosted_charge_still_standing(dir.path(), &owner, &agent, "offer-dir").unwrap_err();
    assert_named(standing, LOCK_NOT_FREE);
    assert!(take_agent_lock_wait().is_none(), "standing waited");
}

static BOUNDED_LOCK_NOTE: std::sync::Mutex<Option<std::path::PathBuf>> =
    std::sync::Mutex::new(None);
static BOUNDED_LOCK_OPENS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn note_bounded_lock_open(file: &std::fs::File) {
    use std::sync::atomic::Ordering;
    let seen = BOUNDED_LOCK_OPENS.fetch_add(1, Ordering::SeqCst);
    if seen != 0 {
        return;
    }
    let Some(path) = BOUNDED_LOCK_NOTE.lock().unwrap().clone() else {
        return;
    };
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().expect("opened agents lock");
    std::fs::write(path, format!("{} {}", meta.dev(), meta.ino())).expect("note the opened lock");
}

struct ClearBoundedNote;

impl Drop for ClearBoundedNote {
    fn drop(&mut self) {
        *BOUNDED_LOCK_NOTE.lock().unwrap() = None;
        BOUNDED_LOCK_OPENS.store(0, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The outside wait settles on the file that is at the path. A lock removed
/// during that wait is opened again, and the second wait stays inside the
/// original bound.
#[test]
fn a_bounded_wait_opens_a_removed_lock_again_inside_its_bound() {
    use std::sync::atomic::Ordering;
    let _clear = ClearBoundedNote;
    BOUNDED_LOCK_OPENS.store(0, Ordering::SeqCst);
    let (dir, _owner, _agent) = home_at_its_floor();
    let path = agent_file_path(dir.path())
        .unwrap()
        .with_file_name("agent-records.json.lock");
    let old = hold_external_agent_lock(dir.path());
    let note = dir.path().join("bounded-open");
    *BOUNDED_LOCK_NOTE.lock().unwrap() = Some(note.clone());
    let home = dir.path().to_path_buf();
    let (tx, rx) = std::sync::mpsc::channel();
    let waiter = std::thread::spawn(move || {
        set_agent_lock_opened_trace(Some(note_bounded_lock_open));
        let started = std::time::Instant::now();
        let result = wait_agent_file_lock(&home);
        let _ = tx.send((result, started.elapsed()));
    });
    let opened_at = std::time::Instant::now();
    while !note.is_file() {
        assert!(
            waiter.is_finished() || opened_at.elapsed() < std::time::Duration::from_secs(5),
            "the bounded wait did not open the lock"
        );
        assert!(
            !waiter.is_finished(),
            "the waiter exited before opening the lock"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_millis(1200));
    std::fs::remove_file(&path).unwrap();
    let replacement = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .unwrap();
    let new_lock = crate::host_lock::FileLock::exclusive(replacement).unwrap();
    drop(old);
    let outcome = rx.recv_timeout(CHARGE_LOCK_WAIT + std::time::Duration::from_millis(400));
    drop(new_lock);
    let _ = waiter.join();
    let (result, elapsed) = outcome.expect("the bounded wait ran past its bound");
    match result {
        Err(name) => assert_eq!(name, LOCK_NOT_FREE, "{elapsed:?}"),
        Ok(_) => panic!("the bounded wait took a removed lock: {elapsed:?}"),
    }
    assert!(
        BOUNDED_LOCK_OPENS.load(Ordering::SeqCst) >= 2,
        "the removed lock was not opened again"
    );
    assert!(
        elapsed + std::time::Duration::from_millis(50) >= std::time::Duration::from_millis(1200),
        "the wait returned before the lock was removed: {elapsed:?}"
    );
    assert!(
        elapsed <= CHARGE_LOCK_WAIT + std::time::Duration::from_millis(500),
        "the reopen used a new bound: {elapsed:?}"
    );
}

/// A wait on a Home with no agents file does not leave the lock file behind.
#[test]
fn a_lock_wait_on_a_home_without_agents_leaves_no_lock_file() {
    let dir = tempfile::tempdir().unwrap();
    crate::auth::store_test_human_principal(dir.path(), "person:local:no-agents");
    allow_dispatch_spend(dir.path());
    let records = agent_file_path(dir.path()).unwrap();
    assert!(
        records
            .symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
        "the home has an agents file"
    );
    wait_agent_file_lock(dir.path()).expect("the wait takes the lock");
    let path = records.with_file_name("agent-records.json.lock");
    assert!(
        path.symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
        "the wait left a lock file on a home without agents"
    );
}

/// When the planted owner-role read fails, `then` runs once, for example to
/// make the sign-in file unreadable from that point on. Built only where its
/// one caller is: test builds with the feature. This file may name the
/// feature; `agents.rs` names it once.
#[cfg(feature = "prototype-agents")]
pub(crate) fn after_failed_owner_admin_read(data_dir: &Path, then: fn(&Path)) {
    super::AFTER_FAILED_ADMIN_READ
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(data_dir.to_path_buf(), then);
}

/// With the sign-in file unreadable, no owner is looked up: the stop after an
/// owner loses admin names no one, so it ends every live agent on the Home.
/// With it readable, only that owner's agents are named.
#[test]
fn an_unreadable_sign_in_file_names_no_owner_for_the_stop() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, owner, agent) = fresh_agent_home();
    assert_eq!(ids_owned_by(dir.path(), &owner), Some(vec![agent]));
    assert_eq!(
        ids_owned_by(dir.path(), "person:local:someone-else"),
        Some(Vec::new())
    );
    let path = crate::auth::auth_state_path(dir.path()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    crate::auth::invalidate_verified_auth_state_cache_for_test(dir.path());
    assert!(
        open(dir.path(), false).is_err(),
        "the sign-in file was read"
    );
    assert_eq!(ids_owned_by(dir.path(), &owner), None);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// While the sign-in file cannot be read, an owed stop is kept aside and
/// still counts as owed. Once that file reads again, the next fold moves it
/// into the agent file, the aside file is gone, and the stop settles once.
#[test]
fn an_owed_stop_is_kept_aside_while_the_sign_in_file_cannot_be_read() {
    use std::os::unix::fs::PermissionsExt;
    let home = Home::new();
    let stopping = stop_plant(&home, "aside", "agent.stopped", "stopping");
    let path = crate::auth::auth_state_path(home.path()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    crate::auth::invalidate_verified_auth_state_cache_for_test(home.path());
    crate::agents::note_stop_rows(home.path(), std::slice::from_ref(&stopping))
        .expect("the owed stop was kept aside");
    let owed = crate::agents::owed_stop_rows(home.path());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    crate::auth::invalidate_verified_auth_state_cache_for_test(home.path());
    assert_eq!(owed, vec![stopping.clone()]);
    let aside = owed_aside_path(home.path()).unwrap();
    assert!(aside.exists(), "nothing was kept aside");
    crate::agent_record_audit::reconcile_owed_stops(home.path()).unwrap();
    assert!(!aside.exists(), "the aside file stayed after the fold");
    assert!(
        open(home.path(), false)
            .unwrap()
            .file
            .owed_stops
            .iter()
            .any(|row| row.result == "stopping" && row.session_id == stopping.session_id),
        "the agent file did not take the owed stop"
    );
    crate::agent_record_audit::confirm_stopping_rows(home.path(), |_| true).unwrap();
    assert_eq!(signed_rows(&home, "ok"), 1);
    assert!(crate::agents::owed_stop_rows(home.path()).is_empty());
}

fn set_side_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// The side file's mode and bytes, read without leaving its mode changed.
fn side_file_state(path: &Path) -> (u32, Vec<u8>) {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    set_side_mode(path, 0o600);
    let bytes = std::fs::read(path).unwrap();
    set_side_mode(path, mode);
    (mode, bytes)
}

/// An owed stop is kept aside while the sign-in file is out, then `spoil`
/// breaks the side file. Each fold that would read it refuses by that file's
/// `reason`: a fold that writes the agent file, a fold that keeps rows aside,
/// and the reconcile at start. The side file and its rows are left as they are.
fn a_spoiled_side_file_is_refused_by_name(spoil: fn(&Path, &[u8]), reason: &'static str) {
    let home = Home::new();
    let stopping = stop_plant(&home, "aside", "agent.stopped", "stopping");
    let sign_in = crate::auth::auth_state_path(home.path()).unwrap();
    set_side_mode(&sign_in, 0o000);
    crate::auth::invalidate_verified_auth_state_cache_for_test(home.path());
    crate::agents::note_stop_rows(home.path(), std::slice::from_ref(&stopping))
        .expect("the owed stop was kept aside");
    set_side_mode(&sign_in, 0o600);
    crate::auth::invalidate_verified_auth_state_cache_for_test(home.path());
    let side = owed_aside_path(home.path()).unwrap();
    let kept = std::fs::read(&side).expect("nothing was kept aside");
    spoil(&side, &kept);
    let spoiled = side_file_state(&side);
    let mut later = stop_plant(&home, "later", "agent.stopped", "stopping");
    later.session_id = Some("session-later".to_string());
    let name = Named(reason).to_string();
    let rows = std::slice::from_ref(&later);
    assert_eq!(refusal_of(note_stop_rows(home.path(), rows)), name);
    set_side_mode(&sign_in, 0o000);
    crate::auth::invalidate_verified_auth_state_cache_for_test(home.path());
    let aside = refusal_of(note_stop_rows(home.path(), rows));
    set_side_mode(&sign_in, 0o600);
    crate::auth::invalidate_verified_auth_state_cache_for_test(home.path());
    assert_eq!(aside, name);
    let reconciled = crate::agent_record_audit::reconcile_owed_stops(home.path());
    assert_eq!(refusal_of(reconciled), name);
    assert_eq!(
        side_file_state(&side),
        spoiled,
        "the side file was overwritten or removed"
    );
    assert_eq!(
        signed_rows(&home, "stopping"),
        0,
        "a row was signed past the refusal"
    );
}

#[test]
fn a_side_file_with_a_wide_mode_is_refused_by_name() {
    a_spoiled_side_file_is_refused_by_name(|side, _| set_side_mode(side, 0o644), MODE_TOO_WIDE);
}

/// The open itself fails, which the agent-file reader names as not regular.
#[test]
fn a_side_file_that_cannot_be_read_is_refused_by_name() {
    a_spoiled_side_file_is_refused_by_name(|side, _| set_side_mode(side, 0o000), NOT_REGULAR);
}

/// Valid JSON padded past `MAX_AGENT_FILE_BYTES`: only the cap refuses it.
#[test]
fn an_oversized_side_file_is_refused_by_name() {
    a_spoiled_side_file_is_refused_by_name(
        |side, kept| {
            let mut bytes = kept.to_vec();
            bytes.resize(MAX_AGENT_FILE_BYTES as usize + 1, b' ');
            std::fs::write(side, bytes).unwrap();
        },
        CANNOT_READ,
    );
}

#[test]
fn a_side_file_that_does_not_parse_is_refused_by_name() {
    a_spoiled_side_file_is_refused_by_name(
        |side, _| std::fs::write(side, b"[{\"not\": json").unwrap(),
        DOES_NOT_PARSE,
    );
}

/// An unreadable sign-in file is named at the open, with no message-text test.
#[test]
fn an_unreadable_sign_in_file_is_named_where_the_agents_file_opens() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, owner, agent) = home_at_its_floor();
    assert!(!include_str!("../agents.rs").contains("auth-state.json"));
    let path = crate::auth::auth_state_path(dir.path()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    crate::auth::invalidate_verified_auth_state_cache_for_test(dir.path());
    assert_eq!(model_spend(dir.path(), &agent), Err(SIGN_IN_CANNOT_READ));
    let standing =
        hosted_charge_still_standing(dir.path(), &owner, &agent, "offer-sign").unwrap_err();
    assert_named(standing, SIGN_IN_CANNOT_READ);
    let err = charge_model_spend(dir.path(), &owner, &agent, (0, 0), 1, 100, None).unwrap_err();
    assert_named(err, SIGN_IN_CANNOT_READ);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// An agent is renamed while a change of the sign-in file runs: both are saved.
/// A change that itself touches an agent is refused as before.
#[cfg(feature = "prototype-agents")]
#[test]
fn a_sign_in_change_is_saved_while_an_agent_is_renamed() {
    let home = Home::new();
    turn_on(&home);
    let agent = create_one(&home, "request-1");
    let before = home.agent_bytes();
    let (path, caller) = (home.path(), home.caller());
    let name_of = |state: &crate::auth::AuthState| -> Vec<String> {
        let agents = state.principals.iter();
        let agents = agents.filter(|record| record.principal_id == agent.agent_id);
        agents.map(|record| record.display_name.clone()).collect()
    };
    std::thread::scope(|scope| {
        crate::auth::mutate_auth_state_for_test(path, |state| {
            assert_eq!(name_of(state), [agent.display_name.as_str()]);
            state.guest_registration_enabled = true;
            // The rename writes the agent file, and then its row waits for this
            // change to end.
            scope.spawn(|| {
                rename_in_any_build(path, &caller, &agent.agent_id, "New name", 12).unwrap()
            });
            let end = std::time::Instant::now() + Duration::from_secs(20);
            while home.agent_bytes() == before {
                assert!(std::time::Instant::now() < end, "the rename wrote nothing");
                std::thread::sleep(Duration::from_millis(1));
            }
        });
    });
    // Twice: the second look and the second save start from what was kept.
    for _ in 0..2 {
        let state = crate::auth::load_auth_state(path).unwrap();
        assert!(state.guest_registration_enabled);
        assert_eq!(name_of(&state), ["New name"]);
        crate::auth::save_auth_state(path, &state, None).unwrap();
        let file = std::fs::read(crate::auth::auth_state_path(path).unwrap()).unwrap();
        let file: Value = serde_json::from_slice(&file).unwrap();
        let mut stored = file["principals"].as_array().unwrap().iter();
        assert!(stored.all(|record| record["principal_id"] != agent.agent_id.as_str()));
    }
    let mut state = crate::auth::load_auth_state(path).unwrap();
    let mut records = state.principals.iter_mut();
    let record = records.find(|record| record.principal_id == agent.agent_id);
    record.unwrap().display_name = "By the wrong way".into();
    let refused = crate::auth::save_auth_state(path, &state, None).unwrap_err();
    let refused = refused.to_string();
    assert!(refused.contains("new agent admission record"), "{refused}");
}
