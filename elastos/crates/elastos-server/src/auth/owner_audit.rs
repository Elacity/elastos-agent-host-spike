//! The owner's audit records that made room for newer ones.
//!
//! The record keeps the newest entries of everybody. When an entry of the
//! owner leaves it, it goes to a list of its own, so what other people of this
//! Home do does not take the owner's records away. The device key signs the
//! list as a whole, together with the place where the record begins now.
//!
//! A small signed file beside the end mark says that there is a list, and which.
//! A Home from before the list does not know that file, and drops the list with
//! its next save. So a list that does not fit is a finding and never a refusal:
//! Home starts, writes the finding into the record and begins a new list.
//!
//! The file is saved once, directly before the sign-in file. A stop between the
//! two leaves it ahead of the record, and no other way leads there. The list and
//! the file both say where the first list began: only a record that begins there
//! never had one. A file that cannot be read or saved never stops Home.

use super::*;
use std::sync::{Arc, Mutex};

const SCHEMA: &str = "elastos.audit.owner-list/v1";
const DOMAIN: &str = "elastos.audit.owner-list.v1";
const FILE: &str = "owner-audit-required.json";
const FILE_LIMIT: u64 = 16 * 1024;
const LIMIT: usize = AUDIT_RETENTION_LIMIT;
/// The entry that says a list was gone.
const LOST: &str = "audit.owner_list.lost";
pub(crate) const FINDING: &str = "The owner's list is missing or older than it was. Either an older version of Home was used here, or it was changed.";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OwnerAuditList {
    schema: String,
    /// The last entry that left the record when this list was signed.
    through: u64,
    /// Where the record began when the first list came. `None` after a finding,
    /// or when the list does not say it.
    #[serde(default)]
    since: Option<u64>,
    events: Vec<RuntimeAuditEventV1>,
    links: Vec<AuditChainLinkV1>,
    signer_did: String,
    signature: String,
    /// The file about this list, until it is saved.
    #[serde(skip)]
    unsaved: Arc<Mutex<Option<Required>>>,
}

/// The signed file: there is a list, and this is the one.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Required {
    schema: String,
    activated_at: u64,
    through: u64,
    #[serde(default)]
    since: Option<u64>,
    kept: Option<Kept>,
    list_sha256: String,
    signer_did: String,
    signature: String,
}

impl Required {
    fn payload(&self) -> anyhow::Result<Vec<u8>> {
        Ok(serde_json::to_vec(&serde_json::json!({
            "schema": FILE,
            "activated_at": self.activated_at,
            "through": self.through,
            "since": self.since,
            "kept": self.kept,
            "list_sha256": self.list_sha256,
        }))?)
    }

    fn holds(&self, activated_at: u64, signer: &str) -> bool {
        self.schema == FILE
            && self.activated_at == activated_at
            && self.signer_did == signer
            && self
                .payload()
                .is_ok_and(|bytes| signed(signer, &bytes, &self.signature))
    }
}

fn signed(signer: &str, bytes: &[u8], signature: &str) -> bool {
    crate::crypto::verify_domain_separated_signature(signer, DOMAIN, bytes, signature).is_ok()
}

/// How many there are, the first and the last number.
pub(crate) type Kept = (usize, u64, u64);

impl OwnerAuditList {
    pub(crate) fn kept(&self) -> Option<Kept> {
        let (first, last) = (self.links.first()?, self.links.last()?);
        Some((self.links.len(), first.sequence, last.sequence))
    }

    fn payload(&self) -> anyhow::Result<Vec<u8>> {
        let entries = serde_json::to_vec(&(&self.events, &self.links))?;
        Ok(serde_json::to_vec(&serde_json::json!({
            "schema": SCHEMA,
            "through": self.through,
            "since": self.since,
            "entries": hex::encode(Sha256::digest(entries)),
        }))?)
    }
}

/// An entry of the owner, of the owner's agent, or of Home itself. A sign-in that is
/// only extended, work on files and what a page in Browser reads from a chain are
/// not kept: they would push out the rest.
fn is_the_owners(state: &AuthState, event: &RuntimeAuditEventV1) -> bool {
    let find = |id: &str| state.principals.iter().find(|one| one.principal_id == id);
    match event.principal_id.as_deref() {
        _ if event.event_type == "auth.session.refreshed" => false,
        _ if event.event_type.starts_with("object.provider.") => false,
        _ if event.event_type.starts_with("library.viewer.") => false,
        _ if event.event_type.starts_with("browser.chain_read.") => false,
        Some(id) => find(id).is_some_and(|one| match one.kind {
            PrincipalKind::Agent => one.owner.as_deref().and_then(find).is_some_and(is_admin),
            _ => is_admin(one),
        }),
        None if event.event_type == LOST => true,
        None => event.result == "ok" && !event.event_type.starts_with("auth.challenge."),
    }
}

/// Keeps the newest `limit` entries in the record, and the owner's among the
/// others in the owner's list.
pub(super) fn retain_audit_tail(
    data_dir: &Path,
    state: &mut AuthState,
    limit: usize,
) -> anyhow::Result<()> {
    if state.audit.len() <= limit {
        return Ok(());
    }
    let keep_from = state.audit.len() - limit;
    let predecessor = &state.audit_chain[keep_from - 1];
    let anchor = sign_audit_chain_anchor(data_dir, predecessor.sequence, &predecessor.chain_hash)?;
    let (since, mut events, mut links) = match state.owner_audit.take() {
        Some(list) => (list.since, list.events, list.links),
        None => (Some(begins(state)), Vec::new(), Vec::new()),
    };
    let leaving: Vec<_> = state.audit.drain(0..keep_from).collect();
    let their_links: Vec<_> = state.audit_chain.drain(0..keep_from).collect();
    for (event, link) in leaving.into_iter().zip(their_links) {
        if is_the_owners(state, &event) {
            events.push(event);
            links.push(link);
        }
    }
    let over = events.len().saturating_sub(LIMIT);
    events.drain(0..over);
    links.drain(0..over);
    state.audit_chain_anchor = Some(anchor);
    keep(data_dir, state, since, events, links)
}

/// Signs the list for the record as it begins now, and the file about it.
fn keep(
    data_dir: &Path,
    state: &mut AuthState,
    since: Option<u64>,
    events: Vec<RuntimeAuditEventV1>,
    links: Vec<AuditChainLinkV1>,
) -> anyhow::Result<()> {
    let (signing_key, signer_did) = elastos_identity::load_or_create_did(data_dir)?;
    let sign = |bytes: &[u8]| crate::crypto::domain_separated_sign(&signing_key, DOMAIN, bytes).0;
    let mut list = OwnerAuditList {
        schema: SCHEMA.to_string(),
        through: begins(state),
        since,
        events,
        links,
        signer_did,
        signature: String::new(),
        unsaved: Default::default(),
    };
    let payload = list.payload()?;
    list.signature = sign(&payload);
    let mut file = Required {
        schema: FILE.to_string(),
        activated_at: activated_at(state),
        through: list.through,
        since,
        kept: list.kept(),
        list_sha256: hex::encode(Sha256::digest(payload)),
        signer_did: list.signer_did.clone(),
        signature: String::new(),
    };
    file.signature = sign(&file.payload()?);
    list.unsaved = Arc::new(Mutex::new(Some(file)));
    state.owner_audit = Some(list);
    Ok(())
}

/// Saves the file about a new list. When that fails, the record is saved all the
/// same: `verify-audit` tells, and the log says why, once.
pub(super) fn save_file(data_dir: &Path, state: &AuthState) {
    static TOLD: std::sync::Once = std::sync::Once::new();
    let Some(list) = state.owner_audit.as_ref() else {
        return;
    };
    let file = list.unsaved.lock().map(|mut file| file.take());
    let Ok(Some(file)) = file else {
        return;
    };
    if let Err(error) = path(data_dir).and_then(|path| write_secret_json_atomic(&path, &file)) {
        TOLD.call_once(|| tracing::warn!(%error, "Home could not save {FILE}"));
    }
}

fn path(data_dir: &Path) -> anyhow::Result<PathBuf> {
    Ok(audit_chain_activation_path(data_dir)?.with_file_name(FILE))
}

/// The last entry before the record.
fn begins(state: &AuthState) -> u64 {
    let anchor = state.audit_chain_anchor.as_ref();
    anchor.map_or(0, |anchor| anchor.sequence)
}

fn activated_at(state: &AuthState) -> u64 {
    let chain = state.audit_chain_state.as_ref();
    chain.map_or(0, |chain| chain.activated_at)
}

/// The hash of the list, when Home signed it for this record as it begins now.
fn hash(state: &AuthState) -> Option<String> {
    let list = state.owner_audit.as_ref()?;
    let signer = &state.audit_chain_state.as_ref()?.signer_did;
    let payload = list.payload().ok()?;
    (list.schema == SCHEMA
        && list.events.len() == list.links.len()
        && list.through == begins(state)
        && list.signer_did == *signer
        && signed(signer, &payload, &list.signature))
    .then(|| hex::encode(Sha256::digest(payload)))
}

fn read_file(data_dir: &Path) -> anyhow::Result<Option<Required>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = match options.open(path(data_dir)?) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        file => file?,
    };
    anyhow::ensure!(file.metadata()?.is_file(), "not a file");
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT).read_to_end(&mut bytes)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}

/// Whether the list is the one that Home saved last. `state` is a record that was
/// checked, and was read before this looks at the file. Without the file and the
/// list this is a Home from before there were any.
pub(super) fn fits(data_dir: &Path, state: &AuthState) -> bool {
    let (Ok(file), Some(chain)) = (read_file(data_dir), &state.audit_chain_state) else {
        return false;
    };
    let begins = begins(state);
    match file {
        None => state.owner_audit.is_none(),
        Some(file) if !file.holds(chain.activated_at, &chain.signer_did) => false,
        // Home stopped between the two files. The list is the one from before, and
        // only where the first one began there was none.
        Some(file) if begins < file.through => {
            hash(state).is_some() || state.owner_audit.is_none() && file.since == Some(begins)
        }
        Some(file) => hash(state) == Some(file.list_sha256),
    }
}

/// Before a new entry: when the list does not fit, the entry that says so comes
/// first, and a new list begins unless this one is Home's own. A list says for
/// good that there was a finding, so trouble with the file alone is noted once.
pub(super) fn lost(
    data_dir: &Path,
    state: &mut AuthState,
) -> anyhow::Result<Option<RuntimeAuditEventV1>> {
    // A list made for this same save has its file only when that comes.
    let list = state.owner_audit.as_ref();
    let now = list.is_some_and(|list| list.unsaved.lock().is_ok_and(|file| file.is_some()));
    if now || fits(data_dir, state) {
        return Ok(None);
    }
    let (noted, events, links) = match (hash(state), state.owner_audit.take()) {
        (Some(_), Some(list)) => (list.since.is_none(), list.events, list.links),
        _ => (false, Vec::new(), Vec::new()),
    };
    keep(data_dir, state, None, events, links)?;
    if noted {
        return Ok(None);
    }
    tracing::warn!("{FINDING}");
    let event = RuntimeAuditEventV1 {
        schema: RuntimeAuditEventV1::SCHEMA.to_string(),
        event_id: format!("audit:{:032x}", rand::random::<u128>()),
        event_type: LOST.to_string(),
        principal_id: None,
        proof_binding_id: None,
        session_id: None,
        challenge_id: None,
        capsule_id: None,
        result: "failed".to_string(),
        reason: FINDING.to_string(),
        occurred_at: now_ts(),
        signer_did: None,
        signature: None,
    };
    sign_audit_event(data_dir, event).map(Some)
}

/// When a list was last found gone, as far as the entries go back.
pub(super) fn lost_at(state: &AuthState) -> Option<u64> {
    let list = state.owner_audit.iter().flat_map(|list| &list.events);
    let mut all = list.chain(&state.audit).rev();
    all.find(|event| event.event_type == LOST)
        .map(|event| event.occurred_at)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::home_audit::check_home_audit;

    fn event(principal: Option<&str>, event_type: &str, index: usize) -> RuntimeAuditEventV1 {
        RuntimeAuditEventV1 {
            schema: RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: format!("audit:list:{index}"),
            event_type: event_type.to_string(),
            principal_id: principal.map(str::to_owned),
            proof_binding_id: None,
            session_id: None,
            challenge_id: None,
            capsule_id: None,
            result: "ok".into(),
            reason: "list".into(),
            occurred_at: 100,
            signer_did: None,
            signature: None,
        }
    }

    /// Whatever another person of this Home does, the owner's records stay and
    /// check, and a changed, shortened or older list does not.
    #[test]
    fn the_owners_records_stay_when_others_fill_the_record() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let owner = store_test_human_principal(dir, "person:local:owner").principal_id;
        let guest = store_test_human_principal(dir, "person:local:guest").principal_id;
        mutate_auth_state(dir, |state| {
            for principal in &mut state.principals {
                principal.role = match principal.principal_id == owner {
                    true => RuntimePrincipalRole::Admin,
                    false => RuntimePrincipalRole::Guest,
                };
            }
            Ok(())
        })
        .unwrap();
        {
            let mut state = load_auth_state(dir).unwrap();
            assert!(is_the_owners(
                &state,
                &event(Some(&owner), "agent.stopped", 0)
            ));
            assert!(!is_the_owners(
                &state,
                &event(Some(&guest), "agent.stopped", 0)
            ));
            let mut helper = state.principals[0].clone();
            helper.principal_id = "agent:helper".into();
            helper.kind = PrincipalKind::Agent;
            state.principals.push(helper);
            for (person, kept) in [(&owner, true), (&guest, false)] {
                state.principals.last_mut().unwrap().owner = Some(person.clone());
                let stopped = event(Some("agent:helper"), "agent.stopped", 0);
                assert_eq!(is_the_owners(&state, &stopped), kept, "{person}");
            }
        }
        let add = |principal: Option<&str>, kind: &str, from: usize, count: usize| {
            mutate_auth_state(dir, |state| {
                for index in from..from + count {
                    let event = sign_audit_event(dir, event(principal, kind, index))?;
                    push_audit_event(dir, state, event)?;
                }
                Ok(())
            })
            .unwrap()
        };
        add(Some(&owner), "auth.passkey.revoked", 0, 2);
        add(None, "runtime.signing_key.rotated", 2, 1);
        add(Some(&owner), "auth.session.refreshed", 3, 1);
        add(None, "auth.challenge.created", 4, 1);
        add(Some(&owner), "object.provider.completed", 5, 1);
        add(Some(&owner), "library.viewer.completed", 6, 1);
        let first = load_auth_state(dir).unwrap().audit[0].event_id.clone();
        for round in 0..5 {
            add(
                Some(&guest),
                "auth.session.refreshed",
                100 + round * 150,
                150,
            );
        }
        let state = load_auth_state(dir).unwrap();
        assert_eq!(state.audit.len(), AUDIT_RETENTION_LIMIT);
        assert!(!state.audit.iter().any(|event| event.event_id == first));
        let list = state.owner_audit.as_ref().unwrap();
        let kept: Vec<_> = list.events.iter().map(|e| e.event_type.as_str()).collect();
        let rotated = "runtime.signing_key.rotated";
        let expected = ["auth.passkey.revoked", "auth.passkey.revoked", rotated];
        assert_eq!(kept, expected);
        let record = check_home_audit(dir).unwrap();
        assert_eq!(record.owners.unwrap().0, 3);

        let finding = || {
            // Never a refusal: Home starts with it.
            load_auth_state(dir).unwrap();
            check_home_audit(dir).err().map(|error| error.to_string())
        };
        assert_eq!(finding(), None);
        let (saved, file) = (auth_state_path(dir).unwrap(), path(dir).unwrap());
        let write = |state: &AuthState| {
            std::fs::write(&saved, serde_json::to_vec_pretty(state).unwrap()).unwrap();
        };
        let before = (
            std::fs::read(&saved).unwrap(),
            std::fs::read(&file).unwrap(),
        );
        let refresh = |index| add(Some(&guest), "auth.session.refreshed", index, 1);
        let older = |state: &AuthState| {
            // A save by a Home from before the list. It takes the record as it is.
            let stored = serde_json::to_value(state).unwrap();
            let did = &state.audit_chain_state.as_ref().unwrap().signer_did;
            crate::agents::tests::check_with_v2_0_1(did, stored).unwrap();
            let mut state = state.clone();
            state.owner_audit = None;
            state
        };
        let older_with_a_row = |state: &AuthState| {
            let mut state = older(state);
            let row = event(Some(&guest), "auth.session.refreshed", 901);
            let row = sign_audit_event(dir, row).unwrap();
            let link = sign_audit_chain_link(dir, state.audit_chain.last(), &row).unwrap();
            state.audit.push(row);
            state.audit_chain.push(link);
            let gone = state.audit_chain.remove(0);
            state.audit.remove(0);
            let anchor = sign_audit_chain_anchor(dir, gone.sequence, &gone.chain_hash).unwrap();
            state.audit_chain_anchor = Some(anchor);
            let since = activated_at(&state);
            let head = sign_audit_chain_state(dir, since, state.audit_chain.last()).unwrap();
            state.audit_chain_state = Some(head);
            state
        };
        let changed = |change: &dyn Fn(&mut OwnerAuditList)| {
            let mut state = state.clone();
            change(state.owner_audit.as_mut().unwrap());
            state
        };
        let cases: [(&str, AuthState); 5] = [
            ("an older version, no new entry", older(&state)),
            ("an older version, a new entry", older_with_a_row(&state)),
            (
                "a changed list",
                changed(&|list| list.events[1].reason = "edited".into()),
            ),
            (
                "a shorter list",
                changed(&|list| {
                    list.events.remove(0);
                    list.links.remove(0);
                }),
            ),
            ("no file", state.clone()),
        ];
        for (index, (case, with)) in cases.iter().enumerate() {
            write(with);
            if *case == "no file" {
                std::fs::remove_file(&file).unwrap();
            }
            assert_eq!(finding().as_deref(), Some(FINDING), "{case}");
            // Home stops while it saves the finding: it is still there, except
            // that a whole list needs none when its file is there again.
            let index = 1_000 + index * 10;
            let stopped = stop_between(dir);
            refresh(index + 2);
            stopped();
            let still = (*case != "no file").then_some(FINDING);
            assert_eq!(finding().as_deref(), still, "{case}");
            write(&older(&load_auth_state(dir).unwrap()));
            assert_eq!(finding().as_deref(), Some(FINDING), "{case}: removed then");
            write(with);
            if *case == "no file" {
                std::fs::remove_file(&file).unwrap();
            }
            // The next entry begins a new list and says what was found, once.
            add(Some(&owner), "auth.passkey.revoked", index, 1);
            assert_eq!(finding(), None, "{case}");
            assert!(check_home_audit(dir).unwrap().owners_lost_at.is_some());
            refresh(index + 1);
            let now = load_auth_state(dir).unwrap();
            let list = now.owner_audit.as_ref().unwrap();
            let all = list.events.iter().chain(&now.audit);
            assert_eq!(
                all.filter(|event| event.event_type == LOST).count(),
                1,
                "{case}"
            );
            // Back to the start, with the end mark of the present record.
            std::fs::write(&saved, &before.0).unwrap();
            std::fs::write(&file, &before.1).unwrap();
            std::fs::remove_file(audit_chain_activation_path(dir).unwrap()).unwrap();
            load_auth_state(dir).unwrap();
            assert_eq!(finding(), None, "{case}");
        }

        // An older list, with the record of now.
        refresh(2_000);
        let mut mixed = load_auth_state(dir).unwrap();
        mixed.owner_audit = state.owner_audit.clone();
        write(&mixed);
        assert_eq!(finding().as_deref(), Some(FINDING));
        std::fs::write(&saved, &before.0).unwrap();
        std::fs::remove_file(audit_chain_activation_path(dir).unwrap()).unwrap();
        // Here the file is one save ahead, as after a stop between the two.
        assert_eq!(load_auth_state(dir).unwrap().audit.len(), LIMIT);
        assert_eq!(finding(), None);
        refresh(2_001);
        assert_eq!(finding(), None);
        assert!(check_home_audit(dir).unwrap().owners_lost_at.is_none());
        assert_eq!(check_home_audit(dir).unwrap().owners.unwrap().0, 3);
    }

    /// A page in Browser that goes on reading from a chain leaves what the owner
    /// approved in the list.
    #[test]
    fn a_page_that_reads_all_day_leaves_the_owners_approvals() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let owner = store_test_human_principal(dir, "person:local:owner").principal_id;
        let add = |kinds: &[&str], count: usize| {
            mutate_auth_state(dir, |state| {
                state.principals[0].role = RuntimePrincipalRole::Admin;
                for index in 0..count {
                    for kind in kinds {
                        let event = event(Some(&owner), kind, index);
                        push_audit_event(dir, state, sign_audit_event(dir, event)?)?;
                    }
                }
                Ok(())
            })
            .unwrap()
        };
        add(&["wallet.approval.completed"], 1);
        let reads = [
            "browser.chain_read.requested",
            "browser.chain_read.completed",
        ];
        add(&reads, LIMIT + 1);
        let state = load_auth_state(dir).unwrap();
        let record: Vec<_> = state.audit.iter().map(|e| e.event_type.as_str()).collect();
        assert_eq!(
            record,
            reads.repeat(LIMIT / 2),
            "every read is written down"
        );
        let list = state.owner_audit.as_ref().unwrap();
        let kept: Vec<_> = list.events.iter().map(|e| e.event_type.as_str()).collect();
        assert_eq!(kept, ["wallet.approval.completed"]);
        assert_eq!(check_home_audit(dir).unwrap().owners.unwrap().0, 1);
    }

    /// Remembers what is on the disk when the file about the list is saved and the
    /// record is not. The answer puts exactly that back.
    fn stop_between(dir: &Path) -> impl FnOnce() {
        let paths = [
            auth_state_path(dir).unwrap(),
            audit_chain_activation_path(dir).unwrap(),
            path(dir).unwrap(),
        ];
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (hooked, there) = (paths[2].clone(), (paths.clone(), Arc::clone(&seen)));
        let hook = move |_: &Path| -> anyhow::Result<()> {
            *there.1.lock().unwrap() = there
                .0
                .iter()
                .map(|path| std::fs::read(path).ok())
                .collect();
            Ok(())
        };
        let hooks = &crate::auth_state_files::AUTH_STATE_WRITE_HOOKS;
        let hooks = hooks.get_or_init(Default::default);
        hooks.lock().unwrap().insert(hooked, Box::new(hook));
        move || {
            let seen = std::mem::take(&mut *seen.lock().unwrap());
            assert_eq!(seen.len(), 3, "the file was not saved");
            for (path, bytes) in paths.iter().zip(seen) {
                match bytes {
                    Some(bytes) => std::fs::write(path, bytes).unwrap(),
                    None => std::fs::remove_file(path).unwrap(),
                }
            }
        }
    }

    fn fill(dir: &Path, from: usize, to: usize) {
        mutate_auth_state(dir, |state| {
            for index in from..to {
                let event = sign_audit_event(dir, event(None, "home.note", index))?;
                push_audit_event(dir, state, event)?;
            }
            Ok(())
        })
        .unwrap();
    }

    fn findings(dir: &Path) -> usize {
        let state = load_auth_state(dir).unwrap();
        let list = state.owner_audit.iter().flat_map(|list| &list.events);
        let all = list.chain(&state.audit);
        all.filter(|event| event.event_type == LOST).count()
    }

    /// Something else at the place of the file stops nothing. It is noted once,
    /// the list stays whole, and all is well when the place is free again.
    #[test]
    fn a_file_that_cannot_be_saved_stops_nothing() {
        for entries in [1, LIMIT + 3] {
            let home = tempfile::tempdir().unwrap();
            let dir = home.path();
            fill(dir, 0, entries);
            let file = path(dir).unwrap();
            let _ = std::fs::remove_file(&file);
            std::fs::create_dir(&file).unwrap();
            for index in 0..4 {
                fill(dir, 1_000 + index, 1_001 + index);
            }
            assert_eq!(findings(dir), 1, "{entries}");
            let told = check_home_audit(dir).err().unwrap().to_string();
            assert_eq!(told, FINDING);
            let temporary = std::fs::read_dir(file.parent().unwrap()).unwrap();
            let names = temporary.map(|entry| entry.unwrap().file_name());
            let left = names.filter(|name| name.to_string_lossy().ends_with(".tmp"));
            assert_eq!(left.count(), 0, "a temporary file stayed");
            std::fs::remove_dir(&file).unwrap();
            fill(dir, 2_000, 2_001);
            let record = check_home_audit(dir).unwrap();
            assert_eq!(findings(dir), 1);
            // Every entry of Home is there, in the list or in the record.
            let (listed, _, _) = record.owners.unwrap_or_default();
            assert_eq!(listed as u64, record.first - 1, "{entries}");
        }
    }

    /// A long record of an older version has room for no more, and never had a
    /// list. A stop during its first one is no finding; its removal later is.
    #[test]
    fn the_first_list_of_a_long_record_may_be_interrupted() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        fill(dir, 0, LIMIT + 5);
        let mut state = load_auth_state(dir).unwrap();
        state.owner_audit = None;
        std::fs::remove_file(path(dir).unwrap()).unwrap();
        save_auth_state(dir, &state, None).unwrap();
        check_home_audit(dir).unwrap();
        let stopped = stop_between(dir);
        fill(dir, 1_000, 1_001);
        stopped();
        check_home_audit(dir).unwrap();
        fill(dir, 1_001, 1_002);
        assert_eq!(findings(dir), 0);
        // A later stop, and the list is taken out as well.
        let stopped = stop_between(dir);
        fill(dir, 1_002, 1_003);
        stopped();
        check_home_audit(dir).unwrap();
        let mut state = load_auth_state(dir).unwrap();
        state.owner_audit = None;
        let saved = auth_state_path(dir).unwrap();
        std::fs::write(saved, serde_json::to_vec(&state).unwrap()).unwrap();
        let told = check_home_audit(dir).err().unwrap().to_string();
        assert_eq!(told, FINDING);
    }

    /// A list or a file that does not say where the first list began never keeps
    /// Home from starting. It reads as `None`, so the signature does not fit: that
    /// is found, noted once, and a new list begins.
    #[test]
    fn a_list_without_its_beginning_keeps_home_starting() {
        for (in_list, in_file) in [(true, true), (true, false), (false, true)] {
            let home = tempfile::tempdir().unwrap();
            let dir = home.path();
            fill(dir, 0, LIMIT + 3);
            check_home_audit(dir).unwrap();
            let (saved, file) = (auth_state_path(dir).unwrap(), path(dir).unwrap());
            let without = |path: &Path, pointer: &str| {
                let bytes = std::fs::read(path).unwrap();
                let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                let list = value.pointer_mut(pointer).unwrap().as_object_mut();
                assert!(list.unwrap().remove("since").is_some());
                std::fs::write(path, serde_json::to_vec(&value).unwrap()).unwrap();
            };
            if in_list {
                without(&saved, "/owner_audit");
            }
            if in_file {
                without(&file, "");
                assert_eq!(read_file(dir).unwrap().unwrap().since, None);
            }
            let state = load_auth_state(dir).unwrap();
            let since = state.owner_audit.unwrap().since;
            assert_eq!(since.is_none(), in_list);
            let told = check_home_audit(dir).err().unwrap().to_string();
            assert_eq!(told, FINDING);
            for index in 0..3 {
                fill(dir, 1_000 + index, 1_001 + index);
                check_home_audit(dir).unwrap();
                assert_eq!(findings(dir), 1, "{in_list} {in_file}");
            }
        }
    }

    /// The stop between the two files that write the very first list.
    #[test]
    fn a_stop_during_the_first_list_is_no_finding() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let add = |from: usize, to: usize| {
            mutate_auth_state(dir, |state| {
                for index in from..to {
                    let event = sign_audit_event(dir, event(None, "home.note", index))?;
                    push_audit_event(dir, state, event)?;
                }
                Ok(())
            })
        };
        add(0, LIMIT).unwrap();
        let before = std::fs::read(auth_state_path(dir).unwrap()).unwrap();
        assert!(!path(dir).unwrap().exists());
        let mark = std::fs::read(audit_chain_activation_path(dir).unwrap()).unwrap();
        add(LIMIT, LIMIT + 1).unwrap();
        assert!(path(dir).unwrap().exists());
        std::fs::write(auth_state_path(dir).unwrap(), before).unwrap();
        std::fs::write(audit_chain_activation_path(dir).unwrap(), mark).unwrap();
        check_home_audit(dir).unwrap();
        add(LIMIT + 1, LIMIT + 2).unwrap();
        let record = check_home_audit(dir).unwrap();
        assert_eq!(
            (record.owners, record.owners_lost_at),
            (Some((1, 1, 1)), None)
        );
    }
}
