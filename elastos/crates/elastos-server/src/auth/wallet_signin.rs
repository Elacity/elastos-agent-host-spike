//! Additive wallet authority. The legacy auth file remains the passkey/account owner.
use super::*;
use elastos_runtime::auth::{bitcoin, wallet_signin::*};
use subtle::ConstantTimeEq;
pub(super) mod renewal;

#[cfg(test)]
static WALLET_TEST_CLOCKS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, u64>>,
> = std::sync::LazyLock::new(Default::default);

#[cfg(test)]
pub(crate) fn set_wallet_clock_for_test(data: &Path, now: Option<u64>) {
    let mut clocks = WALLET_TEST_CLOCKS.lock().unwrap();
    if let Some(now) = now {
        clocks.insert(data.to_path_buf(), now);
    } else {
        clocks.remove(data);
    }
}

fn wallet_now_ts(_data: &Path) -> u64 {
    #[cfg(test)]
    if let Some(now) = WALLET_TEST_CLOCKS.lock().unwrap().get(_data).copied() {
        return now;
    }
    now_ts()
}

const MAX_BACKWARD_CLOCK_STEP_SECS: u64 = 60;
struct CeremonyClock {
    issued_at: u64,
    started: std::time::Instant,
    #[cfg(test)]
    elapsed_offset: u64,
}
static CEREMONY_CLOCKS: std::sync::LazyLock<
    std::sync::Mutex<
        std::collections::HashMap<PathBuf, std::collections::HashMap<String, CeremonyClock>>,
    >,
> = std::sync::LazyLock::new(Default::default);

// Wall time still bounds expiry after host sleep. Only a bounded backward
// step during a ceremony started by this process uses elapsed monotonic time.
fn effective_ceremony_now(wall_now: u64, issued_at: u64, elapsed_secs: Option<u64>) -> u64 {
    let Some(elapsed) = elapsed_secs else {
        return wall_now;
    };
    let mono = issued_at.saturating_add(elapsed);
    if wall_now >= issued_at {
        wall_now.max(mono)
    } else if issued_at - wall_now <= MAX_BACKWARD_CLOCK_STEP_SECS {
        mono
    } else {
        wall_now
    }
}
fn ceremony_now(data: &Path, p: &Pending, wall_now: u64) -> u64 {
    let elapsed = CEREMONY_CLOCKS.lock().ok().and_then(|clocks| {
        clocks
            .get(data)
            .and_then(|clocks| clocks.get(&p.id))
            .filter(|c| c.issued_at == p.issued_at)
            .map(|c| {
                let elapsed = c.started.elapsed().as_secs();
                #[cfg(test)]
                let elapsed = elapsed.saturating_add(c.elapsed_offset);
                elapsed
            })
    });
    effective_ceremony_now(wall_now, p.issued_at, elapsed)
}
fn prune_ceremony_clocks(data: &Path, store: &Store) {
    if let Ok(mut by_dir) = CEREMONY_CLOCKS.lock() {
        by_dir.retain(|dir, clocks| {
            if !dir.exists() {
                return false;
            }
            if dir == data {
                clocks.retain(|id, _| {
                    store
                        .pending
                        .iter()
                        .any(|p| p.id == *id && !p.cancelled() && p.expires_at > p.issued_at)
                });
            }
            !clocks.is_empty()
        });
    }
}
fn forget_ceremony_clock(data: &Path, id: &str) {
    if let Ok(mut by_dir) = CEREMONY_CLOCKS.lock() {
        if let Some(clocks) = by_dir.get_mut(data) {
            clocks.remove(id);
            if clocks.is_empty() {
                by_dir.remove(data);
            }
        }
    }
}

fn remember_ceremony_clock(
    data: &Path,
    id: String,
    issued_at: u64,
    started: std::time::Instant,
) -> anyhow::Result<()> {
    let mut by_dir = CEREMONY_CLOCKS.lock().map_err(|_| Refused)?;
    let clocks = by_dir.entry(data.to_path_buf()).or_default();
    // Keep known deadlines until their disk records are pruned. Evicting a
    // deadline could let an earlier wall time revive an expired ceremony.
    require(clocks.len() < MAX_CEREMONY_CLOCKS_PER_HOME)?;
    clocks.insert(
        id,
        CeremonyClock {
            issued_at,
            started,
            #[cfg(test)]
            elapsed_offset: 0,
        },
    );
    Ok(())
}

const FILE: &str = "wallet-signin.json";
pub(crate) const SCHEMA: &str = "elastos.auth.wallet.signin/v1";
const LEGACY_SCHEMA: &str = "elastos.auth.wallet-signin/v1";
const TTL: u64 = 180;
const CONTRACT_VERSION: u32 = 3;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PENDING: usize = 64;
// Retained session receipts plus live ceremonies across four rate windows.
const MAX_CEREMONY_CLOCKS_PER_HOME: usize = 1024 + 4 * MAX_PENDING;
const MAX_METHODS: usize = 128;
pub(crate) const OPERATION: &str = "auth.wallet.method.change";
pub(crate) const RELAY_NOTICE: &str = say!("server.your_wallet_connects_through_a_relay_that_can");

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Method {
    #[serde(alias = "method_id")]
    pub proof_binding_id: String,
    #[serde(alias = "account_id")]
    pub principal_id: String,
    #[serde(deserialize_with = "stored_connector")]
    pub connector: String,
    pub address: String,
    pub chain_id: u64,
    pub network: String,
    pub created_at: u64,
    pub last_used_at: Option<u64>,
    witnesses: Vec<String>,
    root_key: Option<String>,
    generation: String,
    // Read and drop the retired trial field; every other field stays strict.
    #[serde(default, skip_serializing, rename = "sign_in_enabled")]
    _retired_sign_in_enabled: Option<serde::de::IgnoredAny>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    #[serde(default)]
    contract_version: u32,
    id: String,
    action: String,
    method: Method,
    origin: String,
    home: String,
    browser: [u8; 32],
    #[serde(default)]
    peer: Option<std::net::IpAddr>,
    nonce: [u8; 32],
    proof_secret: [u8; 32],
    issued_at: u64,
    expires_at: u64,
    actor: Option<AuthSessionGrantV1>,
    #[serde(default)]
    terminal: Terminal,
    proof_consumed: bool,
    local: bool,
    transport_digest: [u8; 32],
    instance_id: String,
    #[serde(default, skip_serializing, rename = "creates_method")]
    _retired_creates_method: Option<serde::de::IgnoredAny>,
    #[serde(default, skip_serializing, rename = "result")]
    _retired_result: Option<serde::de::IgnoredAny>,
    #[serde(default, skip_serializing, rename = "response_digest")]
    _retired_response_digest: Option<serde::de::IgnoredAny>,
    #[serde(default, skip_serializing, rename = "cancelled")]
    _retired_cancelled: Option<serde::de::IgnoredAny>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
enum Terminal {
    #[default]
    Open,
    Committed {
        result: Value,
        response_digest: String,
    },
    Cancelled,
}
impl Pending {
    fn open(&self) -> bool {
        matches!(self.terminal, Terminal::Open)
    }
    fn cancelled(&self) -> bool {
        matches!(self.terminal, Terminal::Cancelled)
    }
    fn retained(&self, now: u64) -> bool {
        // A sign-in receipt lives as long as its session, so expiry of the
        // signing window cannot erase a committed response or revoke a session.
        self.expires_at > now
            || matches!(&self.terminal, Terminal::Committed { result, .. }
            if self.action == "signin" && result["expires_at"].as_u64().is_some_and(|t| t > now))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PasskeyAddApproval {
    ceremony_id: String,
    actor: AuthSessionGrantV1,
    approver: String,
    expires_at: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Store {
    schema: String,
    methods: Vec<Method>,
    pending: Vec<Pending>,
    sessions: Vec<StoredAuthSession>,
    audit_sequence: u64,
    audit_hash: String,
    #[serde(default)]
    passkey_add: Vec<PasskeyAddApproval>,
}
impl Default for Store {
    fn default() -> Self {
        Self {
            schema: SCHEMA.into(),
            methods: vec![],
            pending: vec![],
            sessions: vec![],
            audit_sequence: 0,
            audit_hash: String::new(),
            passkey_add: vec![],
        }
    }
}

#[derive(Debug)]
pub(crate) struct Refused;
impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("wallet_signin_refused")
    }
}
impl std::error::Error for Refused {}
#[derive(Debug)]
pub(crate) struct Capacity;
impl std::fmt::Display for Capacity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("wallet_attempts_busy")
    }
}
impl std::error::Error for Capacity {}
#[derive(Debug)]
pub(crate) struct Conflict;
impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("wallet_method_conflict")
    }
}
impl std::error::Error for Conflict {}
fn same_grant(a: &AuthSessionGrantV1, b: &AuthSessionGrantV1) -> bool {
    a.session_id == b.session_id
        && a.grant_id == b.grant_id
        && a.principal_id == b.principal_id
        && a.proof_binding_id == b.proof_binding_id
}
fn same_actor(a: Option<&AuthSessionGrantV1>, b: Option<&AuthSessionGrantV1>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => same_grant(a, b),
        _ => false,
    }
}

fn require(value: bool) -> anyhow::Result<()> {
    if value {
        Ok(())
    } else {
        Err(Refused.into())
    }
}
fn digest(value: &str) -> [u8; 32] {
    Sha256::digest(value.as_bytes()).into()
}
fn secret(value: &str) -> anyhow::Result<[u8; 32]> {
    require(value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let bytes: [u8; 32] = hex::decode(value)?.try_into().map_err(|_| Refused)?;
    require(bytes != [0; 32])?;
    Ok(bytes)
}
/// How the file of the sign-ins is read and written.
mod stored;
use stored::{path, read, stored_connector, write};
#[cfg(all(test, unix))]
use stored::{remove_stale_projection, PROJECTION_UNLINK_TEST_HOOK};

fn witnesses(auth: &AuthState, account: &str) -> Vec<String> {
    // Only a stored person that is not quarantined witnesses a wallet method.
    if refuse_named_quarantine(auth, account).is_err() {
        return Vec::new();
    }
    let mut result: Vec<_> = auth
        .principals
        .iter()
        .filter(|p| {
            p.principal_id == account && p.kind == PrincipalKind::Human && active_passkey(p)
        })
        .map(|p| {
            format!(
                "{}:{}",
                p.proof_binding_id,
                hex::encode(digest(
                    &p.proof_binding
                        .passkey
                        .as_ref()
                        .expect("passkey")
                        .public_key
                ))
            )
        })
        .collect();
    result.sort();
    result
}
fn root_key(auth: &AuthState, account: &str) -> Option<String> {
    auth.principal_root_protections
        .iter()
        .find(|p| p.principal_id == account)
        .map(|p| p.data_key_id.clone())
}
fn eligible(auth: &AuthState, method: &Method) -> bool {
    let current = witnesses(auth, &method.principal_id);
    method.witnesses.iter().any(|id| current.contains(id))
        && (method.root_key.is_none() || root_key(auth, &method.principal_id) == method.root_key)
}
fn live_method<'a>(store: &'a Store, auth: &AuthState, id: &str) -> Option<&'a Method> {
    store
        .methods
        .iter()
        .find(|m| m.proof_binding_id == id && eligible(auth, m))
}
fn session_active(store: &Store, auth: &AuthState, session: &StoredAuthSession, now: u64) -> bool {
    session.revoked_at.is_none()
        && session.grant.expires_at > now
        && live_method(store, auth, &session.grant.proof_binding_id)
            .is_some_and(|m| m.principal_id == session.grant.principal_id)
}
fn reconcile(store: &mut Store, auth: &AuthState) {
    reconcile_through(store, auth, u64::MAX);
}
fn reconcile_through(store: &mut Store, auth: &AuthState, revocations_through: u64) {
    for pending in &mut store.pending {
        if pending.contract_version != CONTRACT_VERSION
            || !matches!(pending.action.as_str(), "add" | "remove" | "signin")
        {
            pending.terminal = Terminal::Cancelled;
        }
    }
    let last = auth.audit_chain.last();
    if store.audit_sequence > 0 {
        let continuation = auth
            .audit_chain
            .iter()
            .find(|l| l.sequence == store.audit_sequence);
        let continuous = continuation.is_some_and(|l| l.chain_hash == store.audit_hash)
            || auth.audit_chain_anchor.as_ref().is_some_and(|a| {
                a.sequence == store.audit_sequence && a.chain_hash == store.audit_hash
            });
        if !continuous {
            // An old binary may have recovered an account while its bounded audit
            // tail advanced. Missing continuation cannot preserve wallet authority.
            store.methods.clear();
            store.pending.clear();
            store.sessions.clear();
        }
    }
    let reset_accounts: Vec<_> = auth
        .audit_chain
        .iter()
        .filter(|l| l.sequence > store.audit_sequence)
        .filter_map(|l| auth.audit.iter().find(|e| e.event_id == l.event_id))
        .filter(|e| {
            matches!(
                e.event_type.as_str(),
                "auth.owner.recovered"
                    | "auth.principal.recovered"
                    | "auth.recovery_kit.imported"
                    | "auth.recovery_kit.reassigned"
            )
        })
        .filter_map(|e| e.principal_id.as_ref())
        .collect();
    store
        .methods
        .retain(|m| !reset_accounts.contains(&&m.principal_id));
    for pending in &mut store.pending {
        if reset_accounts.contains(&&pending.method.principal_id)
            || pending
                .actor
                .as_ref()
                .is_some_and(|actor| reset_accounts.contains(&&actor.principal_id))
        {
            pending.terminal = Terminal::Cancelled;
        }
    }
    // A legacy binary cannot see wallet sessions during Undo. Honor its
    // account session revocations when this sidecar next observes the audit.
    let revoked_accounts: Vec<_> = auth
        .audit_chain
        .iter()
        .filter(|l| l.sequence > store.audit_sequence && l.sequence <= revocations_through)
        .filter_map(|l| auth.audit.iter().find(|e| e.event_id == l.event_id))
        .filter(|e| e.event_type == "auth.session.revoked" && e.result == "ok")
        .filter_map(|e| e.principal_id.as_ref())
        .collect();
    store
        .sessions
        .retain(|s| !revoked_accounts.contains(&&s.grant.principal_id));
    let added: Vec<_> = auth
        .audit_chain
        .iter()
        .filter(|l| l.sequence > store.audit_sequence)
        .filter_map(|l| auth.audit.iter().find(|e| e.event_id == l.event_id))
        .filter(|e| e.event_type == "auth.passkey.added" && e.result == "ok")
        .filter_map(|e| Some((e.principal_id.as_deref()?, e.proof_binding_id.as_deref()?)))
        .collect();
    store.methods.retain(|m| {
        eligible(auth, m)
            || ((m.root_key.is_none() || root_key(auth, &m.principal_id) == m.root_key)
                && auth.principals.iter().any(|p| {
                    p.principal_id == m.principal_id
                        && active_passkey(p)
                        && added.contains(&(p.principal_id.as_str(), p.proof_binding_id.as_str()))
                }))
    });
    for method in &mut store.methods {
        method.witnesses = witnesses(auth, &method.principal_id);
        method.root_key = root_key(auth, &method.principal_id);
    }
    let live: Vec<_> = store
        .methods
        .iter()
        .map(|m| (m.proof_binding_id.clone(), m.generation.clone()))
        .collect();
    let relay_enabled = has_relay_method(store);
    for p in &mut store.pending {
        if p.action == "signin" && p.method.connector == "wallet-walletconnect" && !relay_enabled {
            p.terminal = Terminal::Cancelled;
        }
        if p.open()
            && p.action != "add"
            && p.action != "signin"
            && !live
                .iter()
                .any(|(id, g)| *id == p.method.proof_binding_id && *g == p.method.generation)
        {
            p.terminal = Terminal::Cancelled;
        }
        if p.action == "signin"
            && !p.method.principal_id.is_empty()
            && !p.method.address.is_empty()
            && !live
                .iter()
                .any(|(id, g)| *id == p.method.proof_binding_id && *g == p.method.generation)
        {
            p.terminal = Terminal::Cancelled;
        }
    }
    if let Some(last) = last {
        store.audit_sequence = last.sequence;
        store.audit_hash = last.chain_hash.clone();
    }
}
fn mutate<T>(
    data: &Path,
    f: impl FnOnce(&AuthState, &mut Store) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    mutate_with_clock(data, |auth, store| {
        f(auth, store).map(|result| (result, None))
    })
}
type NewCeremonyClock = (String, u64, std::time::Instant);
fn mutate_with_clock<T>(
    data: &Path,
    f: impl FnOnce(&AuthState, &mut Store) -> anyhow::Result<(T, Option<NewCeremonyClock>)>,
) -> anyhow::Result<T> {
    let _guard = crate::auth_state_files::auth_state_mutation_lock(data)
        .lock()
        .map_err(|_| anyhow!("auth state mutation lock poisoned"))?;
    let lock = lock_auth_state_file(open_auth_state_lock(data)?)?;
    let auth = load_auth_state_with_identity(data)?.0;
    let mut store = read(data)?;
    let before = serde_json::to_vec(&store)?;
    let now = wallet_now_ts(data);
    let carried = carried_wallet_sessions(&store, now);
    reconcile(&mut store, &auth);
    for p in &mut store.pending {
        if matches!(p.terminal, Terminal::Committed { .. })
            && ceremony_now(data, p, now) >= p.expires_at
        {
            // Persist the ended signing window before releasing its clock.
            p.expires_at = p.expires_at.min(p.issued_at);
        }
    }
    store
        .pending
        .retain(|p| p.retained(ceremony_now(data, p, now)));
    store.passkey_add.retain(|p| p.expires_at > now);
    store.sessions.retain(|s| s.grant.expires_at > now);
    let (result, clock) = f(&auth, &mut store)?;
    let changed = serde_json::to_vec(&store)? != before;
    if let Some((id, issued_at, started)) = &clock {
        remember_ceremony_clock(data, id.clone(), *issued_at, *started)?;
    }
    if changed {
        if let Err(error) = write(data, &store) {
            if let Some((id, _, _)) = &clock {
                forget_ceremony_clock(data, id);
            }
            return Err(error);
        }
    }
    prune_ceremony_clocks(data, &store);
    // After the write: an unwritten change ended no session.
    drop_ended_frame_shells(&auth, &carried, Some(&store));
    unlock_auth_state_file(lock)?;
    Ok(result)
}
// Called after every current-binary auth commit to keep the bounded legacy audit
// checkpoint current. Reads independently reconcile, including after a crash here.
pub(super) fn observe_auth_commit(
    data: &Path,
    auth: &AuthState,
    previous_audit_sequence: u64,
) -> anyhow::Result<()> {
    let store = match path(data) {
        Ok(path) if !path.exists() => Ok(None),
        Ok(_) => read(data).map(Some),
        Err(error) => Err(error),
    };
    let mut store = match store {
        Ok(Some(store)) => store,
        other => {
            drop_ended_frame_shells(auth, &[], None);
            return other.map(|_| ());
        }
    };
    let carried = carried_wallet_sessions(&store, now_ts());
    // Replay missed legacy events, while the current transaction owns the
    // effects of its new events (including targeted single-session revocation).
    reconcile_through(&mut store, auth, previous_audit_sequence);
    drop_ended_frame_shells(auth, &carried, Some(&store));
    write(data, &store)
}
/// Ids of the wallet sessions a method still carried at the store's last
/// reconcile.
fn carried_wallet_sessions(store: &Store, now: u64) -> Vec<String> {
    store
        .sessions
        .iter()
        .filter(|s| {
            s.revoked_at.is_none()
                && s.grant.expires_at > now
                && store.methods.iter().any(|m| {
                    m.proof_binding_id == s.grant.proof_binding_id
                        && m.principal_id == s.grant.principal_id
                })
        })
        .map(|s| s.grant.session_id.clone())
        .collect()
}
/// The commit hook for frame shells. Every auth commit and every wallet store
/// commit passes here before any later step can fail, so no cached frame shell
/// outlives a sign-in session it was handed to, whichever route ended it. A
/// load drops revoked sessions, so a revoked session in `auth` was revoked by
/// this commit. A carried wallet session ends when it is no longer active in
/// `after`, for example when a new root key retired its method.
fn drop_ended_frame_shells(auth: &AuthState, carried: &[String], after: Option<&Store>) {
    let now = now_ts();
    let mut ended: Vec<&str> = auth
        .sessions
        .iter()
        .filter(|s| s.revoked_at.is_some())
        .map(|s| s.grant.session_id.as_str())
        .collect();
    ended.extend(
        carried
            .iter()
            .filter(|session_id| {
                !after.is_some_and(|store| {
                    store.sessions.iter().any(|s| {
                        s.grant.session_id == **session_id && session_active(store, auth, s, now)
                    })
                })
            })
            .map(String::as_str),
    );
    crate::api::gateway::drop_frame_shells_served_to(&ended);
}
/// A change of the sign-ins was saved between the reading of the accounts and of
/// this store. Home saves the accounts first, so they fit when they are read
/// again. Without that, everybody's wallet sign-in would look ended.
fn is_ahead(store: &Store, auth: &AuthState) -> bool {
    let last = auth.audit_chain.last().map(|last| last.sequence);
    let anchor = auth.audit_chain_anchor.as_ref();
    let last = last.or(anchor.map(|anchor| anchor.sequence));
    store.audit_sequence > last.unwrap_or(0)
}
fn loaded(data: &Path) -> anyhow::Result<(AuthState, Store)> {
    let mut auth = load_auth_state_with_identity(data)?.0;
    let mut store = read(data)?;
    if is_ahead(&store, &auth) {
        auth = load_auth_state_with_identity(data)?.0;
    }
    reconcile(&mut store, &auth);
    Ok((auth, store))
}
fn active_of(mut store: Store, auth: &AuthState) -> Vec<StoredAuthSession> {
    reconcile(&mut store, auth);
    let active = |s: &&StoredAuthSession| session_active(&store, auth, s, now_ts());
    store.sessions.iter().filter(active).cloned().collect()
}
#[cfg(test)]
pub(crate) fn sessions(data: &Path, auth: &AuthState) -> anyhow::Result<Vec<StoredAuthSession>> {
    Ok(active_of(read(data)?, auth))
}
/// The wallet sign-ins beside this reading of the accounts, which is made again
/// when a change came between.
pub(super) fn sessions_beside(
    data: &Path,
    verified: &mut super::reads::VerifiedAuth,
) -> anyhow::Result<Vec<StoredAuthSession>> {
    let store = read(data)?;
    if is_ahead(&store, verified.state()) {
        *verified = super::reads::verify_ready(data)?;
    }
    Ok(active_of(store, verified.state()))
}
/// The same for a state that somebody only looks at.
pub(super) fn with_sessions(data: &Path, mut state: AuthState) -> AuthState {
    let Ok(store) = read(data) else { return state };
    if is_ahead(&store, &state) {
        if let Ok((newer, _)) = load_auth_state_with_identity(data) {
            state = newer;
        }
    }
    let sessions = active_of(store, &state);
    state.sessions.extend(sessions);
    state
}
/// Whether this wallet sign-in ended by its time, and nobody took it back. One
/// whose file cannot be read ends too, and nobody took that one back either.
pub(crate) fn ran_out(data: &Path, session_id: &str, now: u64) -> bool {
    let Ok(store) = read(data) else {
        return session_id.starts_with("auth:wallet:");
    };
    store.sessions.iter().any(|s| {
        s.grant.session_id == session_id && s.revoked_at.is_none() && s.grant.expires_at <= now
    })
}
pub(crate) fn principal(data: &Path, id: &str) -> anyhow::Result<PrincipalRecord> {
    let (auth, store) = loaded(data)?;
    let m = live_method(&store, &auth, id).ok_or(Refused)?;
    refuse_named_quarantine(&auth, &m.principal_id)?;
    let mut p = auth
        .principals
        .iter()
        .find(|p| {
            p.principal_id == m.principal_id && p.kind == PrincipalKind::Human && active_passkey(p)
        })
        .cloned()
        .ok_or(Refused)?;
    p.proof_binding_id = m.proof_binding_id.clone();
    p.proof_binding = if m.connector == "wallet-unisat" {
        ProofBinding {
            kind: elastos_runtime::auth::ProofBindingKind::BtcAddress,
            subject: m.address.clone(),
            chain_id: None,
            verified_at: now_ts(),
            passkey: None,
        }
    } else {
        ProofBinding::evm_account(m.chain_id, &m.address, now_ts())
    };
    Ok(p)
}
pub(crate) fn list(data: &Path, actor: &AuthSessionGrantV1) -> anyhow::Result<Value> {
    mutate(data, |auth, store| {
        require_actor(auth, store, actor, false)?;
        // This snapshot shares completion's lock. An absent open change cannot
        // commit later: expiry/cancellation already retired it on this Home.
        let open_changes: Vec<_> = store
            .pending
            .iter()
            .filter(|p| {
                p.open() && p.action != "signin" && p.method.principal_id == actor.principal_id
            })
            .map(|p| &p.id)
            .collect();
        Ok(
            serde_json::json!({"principal_id":actor.principal_id,"account_name":auth.principals.iter().find(|p| p.principal_id == actor.principal_id && active_passkey(p)).map(|p| &p.display_name),"open_changes":open_changes,"methods":store.methods.iter().filter(|m| m.principal_id == actor.principal_id).map(|m| serde_json::json!({"proof_binding_id":m.proof_binding_id,"connector":m.connector,"address":m.address,"chain_id":m.chain_id,"network":m.network,"sign_in_enabled":true,"created_at":m.created_at,"last_used_at":m.last_used_at})).collect::<Vec<_>>()}),
        )
    })
}
fn require_actor(
    auth: &AuthState,
    store: &Store,
    actor: &AuthSessionGrantV1,
    admin: bool,
) -> anyhow::Result<()> {
    refuse_named_quarantine(auth, &actor.principal_id)?;
    let matches = |s: &StoredAuthSession| {
        s.revoked_at.is_none() && same_grant(&s.grant, actor) && s.grant.expires_at > now_ts()
    };
    require(
        auth.sessions.iter().any(matches)
            || store
                .sessions
                .iter()
                .any(|s| matches(s) && session_active(store, auth, s, now_ts())),
    )?;
    require(auth.principals.iter().any(|p| {
        p.principal_id == actor.principal_id
            && p.kind == PrincipalKind::Human
            && active_passkey(p)
            && (!admin || is_admin(p))
    }))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Begin {
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub proof_binding_id: String,
    #[serde(default)]
    pub connector: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub chain_id: u64,
    #[serde(default)]
    pub network: String,
    pub browser_secret: String,
    #[serde(default)]
    #[serde(rename = "allow_temporary_internet")]
    pub _retired_allow_temporary_internet: bool,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct BeginResult {
    pub ceremony_id: String,
    pub message: String,
    pub expires_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attempt_token: Option<String>,
    pub instance_id: String,
    pub storage_revision: u64,
}
fn normalize(input: &Begin) -> anyhow::Result<(String, String)> {
    require(matches!(
        input.connector.as_str(),
        "wallet-walletconnect" | "wallet-metamask" | "wallet-unisat"
    ))?;
    require(input.address.len() <= 128 && input.network.len() <= 32)?;
    if input.connector == "wallet-unisat" {
        require(input.chain_id == 0)?;
        bitcoin::bitcoin_proof_type_for_address(&input.network, &input.address)
            .map_err(|_| Refused)?;
        // Legacy Base58 is case-sensitive. Bech32 validation permits uniform case.
        let address = bitcoin::bitcoin_address(
            &input.address,
            bitcoin::bitcoin_network(&input.network).map_err(|_| Refused)?,
        )
        .map_err(|_| Refused)?
        .to_string();
        Ok((address, "bitcoin".into()))
    } else {
        require(
            input.chain_id > 0
                && (input.connector != "wallet-walletconnect"
                    || matches!(input.chain_id, 20 | 8453)),
        )?;
        elastos_runtime::auth::validate_evm_address(&input.address).map_err(|_| Refused)?;
        Ok((
            elastos_runtime::auth::normalize_evm_address(&input.address),
            String::new(),
        ))
    }
}
fn compatible_relay_method(m: &Method) -> bool {
    m.connector == "wallet-walletconnect" && matches!(m.chain_id, 20 | 8453)
}
fn has_relay_method(store: &Store) -> bool {
    store.methods.iter().any(compatible_relay_method)
}
fn same_wallet(a: &Method, b: &Method) -> bool {
    a.address == b.address && a.chain_id == b.chain_id && a.network == b.network
}
fn approval(p: &Pending) -> Value {
    serde_json::json!({"ceremony_id":p.id,"principal_id":p.method.principal_id,"action":p.action,"proof_binding_id":p.method.proof_binding_id,"connector":p.method.connector,"address":p.method.address,"chain_id":p.method.chain_id,"network":p.method.network})
}
fn purpose(p: &Pending) -> WalletProofPurpose {
    if p.action == "signin" {
        WalletProofPurpose::SignIn
    } else {
        let account_id = p.method.principal_id.clone();
        let method_digest = digest(&format!(
            "{}:{}:{}:{}",
            p.id, p.action, p.method.proof_binding_id, p.method.generation
        ));
        WalletProofPurpose::AddSignInMethod {
            account_id,
            method_digest,
        }
    }
}
fn challenge(p: &Pending) -> anyhow::Result<WalletProofChallenge> {
    Ok(WalletProofChallenge::new(
        WalletProofInput {
            origin: p.origin.clone(),
            uri: format!("{}/home", p.origin),
            home_id: p.home.clone(),
            ceremony_id: p.id.clone(),
            chain_id: p.method.chain_id,
            address: p.method.address.clone(),
            nonce: p.nonce,
            issued_at: p.issued_at,
            ttl_secs: p.expires_at - p.issued_at,
            purpose: purpose(p),
        },
        &p.proof_secret,
    )?)
}
fn message(p: &Pending) -> anyhow::Result<String> {
    if p.action == "remove" || p.method.address.is_empty() {
        return Ok(String::new());
    }
    if p.method.connector != "wallet-unisat" {
        return Ok(challenge(p)?.message().into());
    }
    let purpose = purpose(p);
    let sentence = purpose.statement()?;
    let resources = purpose
        .resources(&p.home, &p.id, &p.proof_secret)?
        .into_iter()
        .map(|r| format!("- {r}"))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(format!("{} wants you to sign with your Bitcoin account:\n{}\n\n{}\n\nURI: {}/home\nNetwork: {}\nNonce: {}\nIssued At: {}\nExpiration Time: {}\nResources:\n{}",p.origin,p.method.address,sentence,p.origin,p.method.network,hex::encode(p.nonce),p.issued_at,p.expires_at,resources))
}
fn begin_result(p: &Pending, token: Option<String>) -> anyhow::Result<BeginResult> {
    Ok(BeginResult {
        ceremony_id: p.id.clone(),
        message: message(p)?,
        expires_at: p.expires_at,
        approval: p
            .actor
            .as_ref()
            .map(|_| serde_json::json!({"operation":OPERATION,"request":approval(p),"notice":if p.action == "add" && compatible_relay_method(&p.method) {RELAY_NOTICE} else {""}})),
        attempt_token: token,
        instance_id: p.instance_id.clone(),
        storage_revision: 0,
    })
}
pub(crate) fn begin(
    data: &Path,
    origin: &str,
    home: &str,
    input: Begin,
    actor: Option<AuthSessionGrantV1>,
) -> anyhow::Result<BeginResult> {
    begin_for_peer(data, origin, home, input, actor, None)
}

pub(crate) fn begin_for_peer(
    data: &Path,
    origin: &str,
    home: &str,
    mut input: Begin,
    actor: Option<AuthSessionGrantV1>,
    peer: Option<std::net::IpAddr>,
) -> anyhow::Result<BeginResult> {
    let peer = elastos_identity::webauthn::signin_peer_network(peer);
    let browser = digest(&hex::encode(secret(&input.browser_secret)?));
    if actor.is_none() {
        input.action = "signin".into();
    } else {
        require(input.action != "signin")?;
    }
    require(matches!(input.action.as_str(), "signin" | "add" | "remove"))?;
    mutate_with_clock(data, |auth, store| {
        let now = wallet_now_ts(data);
        let started = std::time::Instant::now();
        if let Some(actor) = &actor {
            require_actor(auth, store, actor, input.action == "add")?;
        } else {
            require(auth.principals.iter().any(active_passkey))?;
        }
        store
            .pending
            .retain(|p| !p.cancelled() || p.issued_at.saturating_add(60) > now);
        // Cancel frees active capacity, but keeps the rate debit for one minute.
        // The global bound also covers callers that rotate browser commitments.
        let recent: Vec<_> = store
            .pending
            .iter()
            .filter(|p| p.issued_at.saturating_add(60) > now)
            .collect();
        if recent.len() >= MAX_PENDING
            || recent
                .iter()
                .filter(|p| p.browser == browser && p.actor.is_none() == actor.is_none())
                .count()
                >= 32
        {
            return Err(Capacity.into());
        }
        if actor.is_none()
            && store
                .pending
                .iter()
                .filter(|p| p.actor.is_none() && p.open() && p.expires_at > now && p.peer == peer)
                .count()
                >= 8
        {
            return Err(Capacity.into());
        }
        if store
            .pending
            .iter()
            .filter(|p| p.open() && p.expires_at > now)
            .count()
            >= MAX_PENDING
            || store
                .pending
                .iter()
                .filter(|p| p.expires_at > now && p.open())
                .filter(|p| match (&p.actor, &actor) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.session_id == b.session_id,
                    _ => false,
                })
                .count()
                >= if actor.is_none() { 32 } else { 4 }
        {
            return Err(Capacity.into());
        }
        let mut method = if input.action == "remove" {
            store
                .methods
                .iter()
                .find(|m| {
                    m.proof_binding_id == input.proof_binding_id
                        && Some(m.principal_id.as_str())
                            == actor.as_ref().map(|a| a.principal_id.as_str())
                })
                .cloned()
                .ok_or(Refused)?
        } else {
            let (address, network) = if (actor.is_none() || input.action == "add")
                && input.connector == "wallet-walletconnect"
                && input.address.is_empty()
            {
                (String::new(), String::new())
            } else {
                normalize(&input)?
            };
            Method {
                proof_binding_id: format!("proof:signin-wallet:{}", random_secret_hex()),
                principal_id: actor
                    .as_ref()
                    .map(|a| a.principal_id.clone())
                    .unwrap_or_default(),
                connector: input.connector.clone(),
                address,
                chain_id: input.chain_id,
                network,
                created_at: now,
                last_used_at: None,
                witnesses: vec![],
                root_key: None,
                generation: random_secret_hex(),
                _retired_sign_in_enabled: None,
            }
        };
        if actor.is_none() && !method.address.is_empty() {
            // Unknown addresses receive an indistinguishable challenge.
            if let Some(stored) = store.methods.iter().find(|m| same_wallet(m, &method)) {
                method = stored.clone();
                method.connector = input.connector.clone();
            }
        }
        if input.action == "add" {
            if store.methods.len() >= MAX_METHODS {
                return Err(Capacity.into());
            }
            method.witnesses = witnesses(auth, &method.principal_id);
            method.root_key = root_key(auth, &method.principal_id);
        }
        if method.connector == "wallet-walletconnect"
            && matches!(input.action.as_str(), "signin" | "add")
            && actor.is_none()
        {
            require(has_relay_method(store))?;
        }
        let token = random_secret_hex();
        let mut pending = Pending {
            _retired_creates_method: None,
            _retired_result: None,
            _retired_response_digest: None,
            _retired_cancelled: None,
            contract_version: CONTRACT_VERSION,
            id: format!("ceremony:{}", random_secret_hex()),
            action: input.action,
            method,
            origin: origin.into(),
            home: home.into(),
            browser,
            peer,
            nonce: [0; 32],
            proof_secret: [0; 32],
            issued_at: now,
            expires_at: now + TTL,
            actor,
            terminal: Terminal::Open,
            proof_consumed: false,
            local: false,
            transport_digest: digest(&token),
            instance_id: random_secret_hex(),
        };
        rand::rngs::OsRng.fill_bytes(&mut pending.nonce);
        rand::rngs::OsRng.fill_bytes(&mut pending.proof_secret);
        if let Some(actor) = &pending.actor {
            require(actor.expires_at > now)?;
            pending.expires_at = pending.expires_at.min(actor.expires_at);
        }
        let result = begin_result(
            &pending,
            (pending.method.connector == "wallet-walletconnect"
                && matches!(pending.action.as_str(), "signin" | "add"))
            .then_some(token),
        )?;
        store.pending.push(pending);
        let clock = (result.ceremony_id.clone(), now, started);
        Ok((result, Some(clock)))
    })
}
fn pending<'a>(
    data: &Path,
    store: &'a Store,
    id: &str,
    browser: &str,
    origin: &str,
) -> anyhow::Result<&'a Pending> {
    let candidate = store.pending.iter().find(|p| p.id == id).ok_or(Refused)?;
    let now = ceremony_now(data, candidate, wallet_now_ts(data));
    let expected = digest(&hex::encode(secret(browser)?));
    require(
        bool::from(candidate.browser.ct_eq(&expected))
            && candidate.origin == origin
            && !candidate.cancelled()
            && now >= candidate.issued_at
            && candidate.retained(now),
    )?;
    Ok(candidate)
}
pub(crate) fn intent(
    data: &Path,
    id: &str,
    browser: &str,
    origin: &str,
    actor: &AuthSessionGrantV1,
) -> anyhow::Result<Value> {
    mutate(data, |auth, store| {
        let p = pending(data, store, id, browser, origin)?;
        require_actor(auth, store, actor, p.action == "add")?;
        require(same_actor(p.actor.as_ref(), Some(actor)))?;
        Ok(approval(p))
    })
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Complete {
    pub ceremony_id: String,
    pub browser_secret: String,
    #[serde(default)]
    pub signature: String,
    #[serde(default)]
    pub signature_type: String,
    #[serde(default)]
    pub public_key: String,
    #[serde(default)]
    pub step_up_token: String,
}
impl WalletProofStore for Store {
    type Error = anyhow::Error;
    fn insert_if_absent(
        &mut self,
        key: WalletProofUse,
        _: u64,
        _: &WalletProofResult,
    ) -> anyhow::Result<()> {
        let pending = self
            .pending
            .iter_mut()
            .find(|p| p.home == key.home_id() && &p.nonce == key.nonce())
            .ok_or(Refused)?;
        require(!pending.proof_consumed)?;
        pending.proof_consumed = true;
        Ok(())
    }
}
fn verify(data: &Path, store: &mut Store, p: &Pending, input: &Complete) -> anyhow::Result<()> {
    require(input.signature.len() <= 16384 && input.public_key.len() <= 132)?;
    if p.method.connector == "wallet-unisat" {
        let proof_type =
            bitcoin::bitcoin_proof_type_for_address(&p.method.network, &p.method.address)
                .map_err(|_| Refused)?;
        bitcoin::verify_bitcoin_proof_for_type(
            proof_type,
            &input.signature_type,
            &p.method.network,
            &p.method.address,
            &message(p)?,
            &input.signature,
            Some(&input.public_key),
        )
        .map_err(|_| Refused)?;
    } else {
        require(matches!(
            input.signature_type.as_str(),
            "" | "personal_sign"
        ))?;
        let signature = hex::decode(
            input
                .signature
                .strip_prefix("0x")
                .unwrap_or(&input.signature),
        )
        .map_err(|_| Refused)?;
        let proof = challenge(p)?.verify(
            &message(p)?,
            &signature,
            &purpose(p),
            &p.proof_secret,
            ceremony_now(data, p, wallet_now_ts(data)),
        )?;
        // The surrounding locked file transaction commits this verification's
        // single-use terminal AND authority effect together, or neither.
        proof.consume(store)?;
    }
    Ok(())
}
pub(crate) fn complete(
    data: &Path,
    origin: &str,
    input: &Complete,
    actor: Option<&AuthSessionGrantV1>,
    approve: impl FnOnce(&Value) -> anyhow::Result<()>,
) -> anyhow::Result<Value> {
    complete_or_try(data, origin, input, actor, approve, false)
}
/// What `complete` would answer to this sign-in. Nothing of it is written.
pub(crate) fn try_signin(data: &Path, origin: &str, input: &Complete) -> anyhow::Result<Value> {
    complete_or_try(data, origin, input, None, |_| Err(Refused.into()), true)
}
fn complete_or_try(
    data: &Path,
    origin: &str,
    input: &Complete,
    actor: Option<&AuthSessionGrantV1>,
    approve: impl FnOnce(&Value) -> anyhow::Result<()>,
    only_try: bool,
) -> anyhow::Result<Value> {
    let change = |auth: &AuthState, store: &mut Store| {
        let p = pending(
            data,
            store,
            &input.ceremony_id,
            &input.browser_secret,
            origin,
        )?
        .clone();
        require(same_actor(p.actor.as_ref(), actor))?;
        if let Some(actor) = actor {
            require_actor(auth, store, actor, p.action == "add")?;
        }
        let response_digest = hex::encode(digest(&format!(
            "{}:{}:{}",
            input.signature, input.signature_type, input.public_key
        )));
        if let Terminal::Committed {
            result,
            response_digest: saved_digest,
        } = &p.terminal
        {
            require(
                p.expires_at > ceremony_now(data, &p, wallet_now_ts(data))
                    && saved_digest == &response_digest,
            )?;
            if p.action == "signin" {
                require(store.sessions.iter().any(|s| {
                    Some(s.grant.session_id.as_str()) == result["session_id"].as_str()
                        && session_active(store, auth, s, now_ts())
                }))?;
            }
            return Ok(result.clone());
        }
        if matches!(p.action.as_str(), "add" | "signin") {
            verify(data, store, &p, input)?;
        }
        let result = if p.action == "signin" {
            let index = store
                .methods
                .iter()
                .position(|m| {
                    m.proof_binding_id == p.method.proof_binding_id
                        && m.generation == p.method.generation
                        && eligible(auth, m)
                        && same_wallet(m, &p.method)
                })
                .ok_or(Refused)?;
            let m = &mut store.methods[index];
            m.last_used_at = Some(now_ts());
            let now = now_ts();
            if store.sessions.len() >= 1024 {
                return Err(Capacity.into());
            }
            let grant = AuthSessionGrantV1 {
                schema: AuthSessionGrantV1::SCHEMA.into(),
                session_id: format!("auth:wallet:{}", random_secret_hex()),
                grant_id: format!("grant:{}", random_secret_hex()),
                principal_id: m.principal_id.clone(),
                principal_did: None,
                proof_binding_id: m.proof_binding_id.clone(),
                issued_at: now,
                expires_at: now + AUTH_SESSION_TTL_SECS,
                apps: vec!["home".into(), "system".into()],
            };
            store.sessions.push(StoredAuthSession {
                grant: grant.clone(),
                revoked_at: None,
            });
            serde_json::to_value(grant)?
        } else {
            // Consume passkey approval only after proof/ownership validation. A
            // failed write leaves authority unchanged; retry needs new approval.
            let creates_method = p.action == "add";
            if creates_method {
                if store.methods.len() >= MAX_METHODS {
                    return Err(Capacity.into());
                }
                if store.methods.iter().any(|m| same_wallet(m, &p.method)) {
                    return Err(Conflict.into());
                }
            } else {
                require(store.methods.iter().any(|m| {
                    m.proof_binding_id == p.method.proof_binding_id
                        && m.generation == p.method.generation
                        && m.principal_id == p.method.principal_id
                }))?;
            }
            approve(&approval(&p))?;
            if creates_method {
                let mut method = p.method.clone();
                method.witnesses = witnesses(auth, &method.principal_id);
                method.root_key = root_key(auth, &method.principal_id);
                store.methods.push(method);
            } else if p.action == "remove" {
                store
                    .methods
                    .retain(|m| m.proof_binding_id != p.method.proof_binding_id);
            }
            if p.action == "remove" {
                for s in &mut store.sessions {
                    if s.grant.proof_binding_id == p.method.proof_binding_id {
                        s.revoked_at = Some(now_ts());
                    }
                }
                for other in &mut store.pending {
                    if (other.method.proof_binding_id == p.method.proof_binding_id
                        || same_wallet(&other.method, &p.method))
                        && other.id != p.id
                    {
                        other.terminal = Terminal::Cancelled;
                    }
                }
            }
            serde_json::json!({"status":if p.action == "remove" {"removed"} else {"complete"},"proof_binding_id":p.method.proof_binding_id,"sign_in_enabled":p.action == "add"})
        };
        let saved = store
            .pending
            .iter_mut()
            .find(|q| q.id == p.id)
            .ok_or(Refused)?;
        saved.terminal = Terminal::Committed {
            result: result.clone(),
            response_digest,
        };
        reconcile(store, auth);
        Ok(result)
    };
    if only_try {
        let mut tried = None;
        let stopped = mutate(data, |auth, store| {
            tried = Some(change(auth, store));
            Err(Refused.into())
        });
        return tried.unwrap_or(stopped);
    }
    let result = mutate(data, change)?;
    if result.get("session_id").is_some() {
        let grant: AuthSessionGrantV1 = serde_json::from_value(result.clone())?;
        // The sidecar owns the committed grant. The auth owner signs its audit
        // event before HTTP can issue tokens; a lost audit write is retryable.
        mutate_auth_state(data, |auth| {
            let store = read(data)?;
            require(store.sessions.iter().any(|session| {
                session.grant.session_id == grant.session_id
                    && session_active(&store, auth, session, now_ts())
            }))?;
            if !auth.audit.iter().any(|event| {
                event.event_type == "auth.session.granted"
                    && event.session_id.as_deref() == Some(&grant.session_id)
            }) {
                let event = sign_audit_event(
                    data,
                    RuntimeAuditEventV1 {
                        schema: RuntimeAuditEventV1::SCHEMA.into(),
                        event_id: format!("audit:{}", random_secret_hex()),
                        event_type: "auth.session.granted".into(),
                        principal_id: Some(grant.principal_id.clone()),
                        proof_binding_id: Some(grant.proof_binding_id.clone()),
                        session_id: Some(grant.session_id.clone()),
                        challenge_id: Some(input.ceremony_id.clone()),
                        capsule_id: None,
                        result: "ok".into(),
                        reason: "Wallet sign-in".into(),
                        occurred_at: grant.issued_at,
                        signer_did: None,
                        signature: None,
                    },
                )?;
                push_audit_event(data, auth, event)?;
            }
            Ok(())
        })?;
    }
    Ok(result)
}

/// Cancels a pending ceremony. A committed sign-in is revoked instead, and
/// its session's principal is returned so the caller can drop what it cached.
pub(crate) fn cancel(
    data: &Path,
    id: &str,
    browser: &str,
    origin: &str,
) -> anyhow::Result<Option<String>> {
    mutate(data, |_, store| {
        // Check secret on repeats as well; unknown IDs disclose no state.
        let p = store
            .pending
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or(Refused)?;
        require(
            p.origin == origin
                && bool::from(p.browser.ct_eq(&digest(&hex::encode(secret(browser)?)))),
        )?;
        let mut revoked = None;
        if let Terminal::Committed { result, .. } = &p.terminal {
            if let Some(id) = result["session_id"].as_str() {
                for s in &mut store.sessions {
                    if s.grant.session_id == id {
                        s.revoked_at = Some(now_ts());
                        revoked = Some(s.grant.principal_id.clone());
                    }
                }
            }
        } else {
            p.terminal = Terminal::Cancelled;
        }
        Ok(revoked)
    })
}
pub(crate) fn select(
    data: &Path,
    id: &str,
    browser: &str,
    origin: &str,
    address: String,
    chain_id: u64,
) -> anyhow::Result<BeginResult> {
    mutate(data, |_, store| {
        let mut p = pending(data, store, id, browser, origin)?.clone();
        require(
            matches!(p.action.as_str(), "signin" | "add")
                && p.method.connector == "wallet-walletconnect"
                && p.method.address.is_empty()
                && p.open(),
        )?;
        let input = Begin {
            action: String::new(),
            proof_binding_id: String::new(),
            connector: "wallet-walletconnect".into(),
            address,
            chain_id,
            network: String::new(),
            browser_secret: String::new(),
            _retired_allow_temporary_internet: false,
        };
        let (address, _) = normalize(&input)?;
        p.method.address = address;
        p.method.chain_id = chain_id;
        if let Some(m) = store
            .methods
            .iter()
            .find(|m| p.action == "signin" && same_wallet(m, &p.method))
        {
            p.method = m.clone();
            p.method.connector = "wallet-walletconnect".into();
        }
        let result = begin_result(&p, None)?;
        *store
            .pending
            .iter_mut()
            .find(|q| q.id == id)
            .ok_or(Refused)? = p;
        Ok(result)
    })
}
pub(crate) fn update_session(
    data: &Path,
    id: &str,
    grant: Option<AuthSessionGrantV1>,
    revoked_at: Option<u64>,
) -> anyhow::Result<()> {
    update_session_approved(data, id, grant, revoked_at, || Ok(()))
}
/// Ends a session inside a change of the sign-in file, whose lock is held. Says
/// whether it had not ended yet.
pub(super) fn end_session(data: &Path, id: &str, now: u64) -> anyhow::Result<bool> {
    let mut store = read(data)?;
    let mut sessions = store.sessions.iter_mut();
    let Some(live) = sessions.find(|s| s.grant.session_id == id && s.revoked_at.is_none()) else {
        return Ok(false);
    };
    live.revoked_at = Some(now);
    write(data, &store)?;
    crate::api::gateway::drop_frame_shells_served_to(&[id]);
    Ok(true)
}

pub(crate) fn update_session_approved(
    data: &Path,
    id: &str,
    grant: Option<AuthSessionGrantV1>,
    revoked_at: Option<u64>,
    approve: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    mutate(data, |auth, store| {
        let current = store
            .sessions
            .iter()
            .find(|s| s.grant.session_id == id)
            .ok_or(Refused)?;
        require(session_active(store, auth, current, now_ts()))?;
        if let Some(g) = &grant {
            require(
                g.session_id == current.grant.session_id
                    && g.grant_id == current.grant.grant_id
                    && g.principal_id == current.grant.principal_id
                    && g.proof_binding_id == current.grant.proof_binding_id,
            )?;
        }
        approve()?;
        let s = store
            .sessions
            .iter_mut()
            .find(|s| s.grant.session_id == id)
            .ok_or(Refused)?;
        if let Some(g) = grant {
            s.grant = g;
        }
        s.revoked_at = revoked_at;
        Ok(())
    })
}

pub(crate) fn approval_intent(
    data: &Path,
    id: &str,
    actor: &AuthSessionGrantV1,
) -> anyhow::Result<Value> {
    mutate(data, |auth, store| {
        let p = store
            .pending
            .iter()
            .find(|p| {
                p.id == id && !p.cancelled() && p.open() && {
                    let now = ceremony_now(data, p, wallet_now_ts(data));
                    now >= p.issued_at && p.expires_at > now
                }
            })
            .ok_or(Refused)?;
        require_actor(auth, store, actor, p.action == "add")?;
        require(same_actor(p.actor.as_ref(), Some(actor)))?;
        Ok(approval(p))
    })
}

pub(crate) struct AttemptContext {
    pub ceremony_id: String,
    pub instance_id: String,
    pub storage_revision: u64,
    pub expires_at: u64,
    pub local: bool,
    pub session_id: Option<String>,
}
pub(crate) fn attempt_context(
    data: &Path,
    token: &str,
    instance: &str,
    now: u64,
) -> anyhow::Result<AttemptContext> {
    secret(token)?;
    let (auth, store) = loaded(data)?;
    let p = store
        .pending
        .iter()
        .find(|p| {
            bool::from(p.transport_digest.ct_eq(&digest(token)))
                && p.instance_id == instance
                && p.method.connector == "wallet-walletconnect"
                && matches!(p.action.as_str(), "signin" | "add")
                && !p.cancelled()
                && p.open()
                && {
                    let now = ceremony_now(data, p, now);
                    now >= p.issued_at && p.expires_at > now
                }
        })
        .ok_or(Refused)?;
    if let Some(actor) = &p.actor {
        require_actor(&auth, &store, actor, true)?;
    }
    Ok(AttemptContext {
        ceremony_id: p.id.clone(),
        instance_id: p.instance_id.clone(),
        storage_revision: 0,
        expires_at: p.expires_at,
        local: p.local,
        session_id: p.actor.as_ref().map(|a| a.session_id.clone()),
    })
}
pub(crate) fn set_transport_local(data: &Path, id: &str, local: bool) -> anyhow::Result<()> {
    mutate(data, |_, store| {
        let p = store
            .pending
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or(Refused)?;
        p.local = local;
        Ok(())
    })
}
pub(crate) fn expire_attempt(data: &Path, id: &str, instance: &str) -> anyhow::Result<()> {
    mutate(data, |_, store| {
        if let Some(p) = store
            .pending
            .iter_mut()
            .find(|p| p.id == id && p.instance_id == instance)
        {
            if p.open() {
                p.terminal = Terminal::Cancelled;
            }
        }
        Ok(())
    })
}

pub(crate) fn inactive_attempts(data: &Path) -> anyhow::Result<Vec<String>> {
    let (auth, store) = loaded(data)?;
    Ok(store
        .pending
        .iter()
        .filter(|p| {
            !p.open()
                || {
                    let now = ceremony_now(data, p, wallet_now_ts(data));
                    now < p.issued_at || p.expires_at <= now
                }
                || p.actor
                    .as_ref()
                    .is_some_and(|a| require_actor(&auth, &store, a, true).is_err())
        })
        .map(|p| p.id.clone())
        .collect())
}

pub(crate) fn remember_passkey_add(
    data: &Path,
    ceremony: &str,
    actor: &AuthSessionGrantV1,
    approver: &str,
) -> anyhow::Result<()> {
    mutate(data, |auth, store| {
        require_actor(auth, store, actor, true)?;
        require(auth.principals.iter().any(|p| {
            p.principal_id == actor.principal_id
                && p.proof_binding_id == approver
                && active_passkey(p)
        }))?;
        if store.passkey_add.len() >= MAX_PENDING {
            return Err(Capacity.into());
        }
        store.passkey_add.push(PasskeyAddApproval {
            ceremony_id: ceremony.into(),
            actor: actor.clone(),
            approver: approver.into(),
            expires_at: (now_ts() + TTL).min(actor.expires_at),
        });
        Ok(())
    })
}
pub(crate) fn passkey_add_approver(
    data: &Path,
    ceremony: &str,
    actor: &AuthSessionGrantV1,
) -> anyhow::Result<PrincipalRecord> {
    let (auth, store) = loaded(data)?;
    require_actor(&auth, &store, actor, true)?;
    let approval = store
        .passkey_add
        .iter()
        .find(|p| {
            p.ceremony_id == ceremony && p.expires_at > now_ts() && same_grant(&p.actor, actor)
        })
        .ok_or(Refused)?;
    auth.principals
        .into_iter()
        .find(|p| {
            p.proof_binding_id == approval.approver
                && p.principal_id == actor.principal_id
                && active_passkey(p)
        })
        .ok_or_else(|| Refused.into())
}

pub(crate) fn availability(data: &Path) -> anyhow::Result<(bool, bool, Vec<&'static str>)> {
    let (_, store) = loaded(data)?;
    let mut connectors = Vec::new();
    if store.methods.iter().any(|m| m.connector != "wallet-unisat") {
        connectors.push("wallet-metamask");
    }
    if store.methods.iter().any(|m| m.connector == "wallet-unisat") {
        connectors.push("wallet-unisat");
    }
    if has_relay_method(&store) {
        connectors.push("wallet-walletconnect");
    }
    Ok((!connectors.is_empty(), has_relay_method(&store), connectors))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use k256::ecdsa::SigningKey;

    struct WalletClockGuard(PathBuf);

    impl WalletClockGuard {
        fn pin(data: &Path, now: u64) -> Self {
            set_wallet_clock_for_test(data, Some(now));
            Self(data.to_path_buf())
        }
    }

    impl Drop for WalletClockGuard {
        fn drop(&mut self) {
            set_wallet_clock_for_test(&self.0, None);
        }
    }

    const ORIGIN: &str = "http://localhost:4100";
    const BROWSER: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    #[test]
    fn ceremony_clock_step_boundaries() {
        for (wall, elapsed, expected) in [
            (1000, Some(0), 1000),
            (960, Some(1), 1001),
            (940, Some(1), 1001),
            (939, Some(1), 939),
            (960, Some(180), 1180),
            (1040, Some(1), 1040),
            (1180, Some(1), 1180),
            (4600, Some(1), 4600),
            (960, None, 960),
            (1040, None, 1040),
        ] {
            assert_eq!(effective_ceremony_now(wall, 1000, elapsed), expected);
        }
        assert_eq!(
            effective_ceremony_now(u64::MAX, u64::MAX - 1, Some(10)),
            u64::MAX
        );
    }

    #[test]
    fn ceremony_clock_expiry_restart_and_cancel_fail_closed() {
        for case in ["elapsed", "restart", "sleep", "cancel", "replay"] {
            let f = fixture();
            let b = begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                input("add", "", &f.address),
                Some(f.actor.clone()),
            )
            .unwrap();
            let issued = b.expires_at - TTL;
            let c = completion(&f, &b);
            set_wallet_clock_for_test(f.data.path(), Some(issued - 40));
            if case == "replay" {
                complete(f.data.path(), ORIGIN, &c, Some(&f.actor), |_| Ok(())).unwrap();
            }
            match case {
                "elapsed" | "replay" => {
                    CEREMONY_CLOCKS
                        .lock()
                        .unwrap()
                        .get_mut(f.data.path())
                        .unwrap()
                        .get_mut(&b.ceremony_id)
                        .unwrap()
                        .elapsed_offset = TTL;
                }
                "restart" => {
                    forget_ceremony_clock(f.data.path(), &b.ceremony_id);
                }
                "sleep" => set_wallet_clock_for_test(f.data.path(), Some(issued + 3600)),
                "cancel" => {
                    cancel(f.data.path(), &b.ceremony_id, BROWSER, ORIGIN).unwrap();
                }
                _ => unreachable!(),
            }
            assert!(
                complete(f.data.path(), ORIGIN, &c, Some(&f.actor), |_| Ok(())).is_err(),
                "{case}"
            );
            // A successful mutation persists expiry and prunes its clock together.
            mutate(f.data.path(), |_, _| Ok(())).unwrap();
            assert!(
                !CEREMONY_CLOCKS
                    .lock()
                    .unwrap()
                    .get(f.data.path())
                    .is_some_and(|clocks| clocks.contains_key(&b.ceremony_id)),
                "{case}"
            );
            set_wallet_clock_for_test(f.data.path(), None);
        }
    }

    #[test]
    fn wallet_clock_retained_bursts_leave_all_actions_available() {
        let f = fixture();
        enabled(&f);
        let base = now_ts();
        let mut first = None;
        for window in 0..4 {
            set_wallet_clock_for_test(f.data.path(), Some(base + window * 61));
            for _ in 0..24 {
                let b = begin(
                    f.data.path(),
                    ORIGIN,
                    "home-test",
                    input("signin", "", &f.address),
                    None,
                )
                .unwrap();
                let c = completion(&f, &b);
                complete(f.data.path(), ORIGIN, &c, None, |_| panic!("signin")).unwrap();
                first.get_or_insert((b, c));
            }
        }
        let (b, c) = first.unwrap();
        set_wallet_clock_for_test(f.data.path(), Some(base + 120));
        assert!(complete(f.data.path(), ORIGIN, &c, None, |_| panic!("retry")).is_err());
        assert!(cancel(f.data.path(), &b.ceremony_id, BROWSER, ORIGIN)
            .unwrap()
            .is_some());
        let store = read(f.data.path()).unwrap();
        assert!(store
            .pending
            .iter()
            .any(|p| p.id == b.ceremony_id && p.expires_at == p.issued_at));
        set_wallet_clock_for_test(f.data.path(), Some(base + 183));
        let other = fixture();
        enabled(&other);
        signin(&other);
        signin(&f);
        let mut add = input("add", "", &f.address);
        add.chain_id = 8453;
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            add,
            Some(f.actor.clone()),
        )
        .unwrap();
        let result = complete(
            f.data.path(),
            ORIGIN,
            &completion(&f, &b),
            Some(&f.actor),
            |_| Ok(()),
        )
        .unwrap();
        let id = result["proof_binding_id"].as_str().unwrap();
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("remove", id, ""),
            Some(f.actor.clone()),
        )
        .unwrap();
        complete(
            f.data.path(),
            ORIGIN,
            &completion(&f, &b),
            Some(&f.actor),
            |_| Ok(()),
        )
        .unwrap();
        set_wallet_clock_for_test(f.data.path(), None);
    }

    #[test]
    fn wallet_clock_refusal_keeps_pending_disk_unchanged() {
        let f = fixture();
        enabled(&f);
        let now = f.actor.issued_at + 100;
        let _clock = WalletClockGuard::pin(f.data.path(), now);
        let mut store = read(f.data.path()).unwrap();
        let mut template = store.pending[0].clone();
        template.issued_at = now - 61;
        template.expires_at = now + 119;
        store.pending = vec![template.clone()];
        // Fill the actual registry bound, with matching retained receipts.
        for n in 0..2000 {
            let mut p = template.clone();
            p.id = format!("filled:{n}");
            if remember_ceremony_clock(
                f.data.path(),
                p.id.clone(),
                p.issued_at,
                std::time::Instant::now(),
            )
            .is_err()
            {
                break;
            }
            store.pending.push(p);
        }
        write(f.data.path(), &store).unwrap();
        let before = std::fs::read(path(f.data.path()).unwrap()).unwrap();
        let result = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("add", "", &f.address),
            Some(f.actor.clone()),
        );
        assert!(matches!(result, Err(e) if e.is::<Refused>()));
        assert_eq!(std::fs::read(path(f.data.path()).unwrap()).unwrap(), before);
        let other = fixture();
        enabled(&other);
        signin(&other);
    }

    #[test]
    fn wallet_clock_write_failure_rolls_back_registration() {
        let f = fixture();
        enabled(&f);
        let before = std::fs::read(path(f.data.path()).unwrap()).unwrap();
        let result = mutate_with_clock(f.data.path(), |_, store| {
            // The real writer rejects an oversized record after registration.
            store.pending[0].home = "x".repeat(MAX_BYTES as usize);
            Ok((
                (),
                Some(("write-fault".into(), now_ts(), std::time::Instant::now())),
            ))
        });
        assert!(result.is_err());
        assert!(!CEREMONY_CLOCKS
            .lock()
            .unwrap()
            .get(f.data.path())
            .unwrap()
            .contains_key("write-fault"));
        assert_eq!(std::fs::read(path(f.data.path()).unwrap()).unwrap(), before);
    }

    pub(crate) struct Fixture {
        pub data: tempfile::TempDir,
        pub actor: AuthSessionGrantV1,
        key: SigningKey,
        pub(crate) address: String,
    }
    pub(crate) fn fixture() -> Fixture {
        let data = tempfile::tempdir().unwrap();
        let actor = add_account(data.path(), "alice", "alice-key");
        let key = SigningKey::from_bytes((&[7u8; 32]).into()).unwrap();
        let encoded = key.verifying_key().to_encoded_point(false);
        let address = format!(
            "0x{}",
            hex::encode(&sha3::Keccak256::digest(&encoded.as_bytes()[1..])[12..])
        );
        Fixture {
            data,
            actor,
            key,
            address,
        }
    }
    fn add_account(data: &Path, account: &str, credential: &str) -> AuthSessionGrantV1 {
        let now = now_ts();
        let binding =
            ProofBinding::passkey_webauthn(elastos_runtime::auth::PasskeyWebAuthnBinding {
                credential_id: credential.into(),
                public_key: format!("public-{credential}"),
                sign_count: 0,
                user_verified: true,
                origin: ORIGIN.into(),
                rp_id: "localhost".into(),
                created_at: now,
                last_used_at: now,
                revoked_at: None,
            });
        let p = upsert_principal_for_binding_as_role(
            data,
            binding,
            format!("person:local:{account}"),
            RuntimePrincipalRole::Admin,
            now,
        )
        .unwrap();
        let actor = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.into(),
            grant_id: format!("grant:{credential}"),
            session_id: format!("auth:{credential}"),
            principal_id: p.principal_id,
            principal_did: None,
            proof_binding_id: p.proof_binding_id,
            issued_at: now,
            expires_at: now + 3600,
            apps: vec!["home".into(), "system".into()],
        };
        store_session_grant(data, actor.clone()).unwrap();
        actor
    }
    fn input(action: &str, method: &str, address: &str) -> Begin {
        serde_json::from_value(serde_json::json!({"action":action,"proof_binding_id":method,"connector":"wallet-metamask","address":address,"chain_id":20,"browser_secret":BROWSER})).unwrap()
    }
    fn signed(key: &SigningKey, message: &str) -> String {
        let hash = elastos_runtime::auth::ethereum_signed_message_hash(message.as_bytes());
        let (sig, id) = key.sign_prehash_recoverable(&hash).unwrap();
        let mut bytes = sig.to_bytes().to_vec();
        bytes.push(id.to_byte() + 27);
        format!("0x{}", hex::encode(bytes))
    }
    pub(crate) fn completion(f: &Fixture, b: &BeginResult) -> Complete {
        Complete {
            ceremony_id: b.ceremony_id.clone(),
            browser_secret: BROWSER.into(),
            signature: if b.message.is_empty() {
                String::new()
            } else {
                signed(&f.key, &b.message)
            },
            signature_type: "personal_sign".into(),
            public_key: String::new(),
            step_up_token: String::new(),
        }
    }
    fn change(f: &Fixture, action: &str, id: &str) -> String {
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input(action, id, &f.address),
            Some(f.actor.clone()),
        )
        .unwrap();
        let out = complete(
            f.data.path(),
            ORIGIN,
            &completion(f, &b),
            Some(&f.actor),
            |_| Ok(()),
        )
        .unwrap();
        out["proof_binding_id"].as_str().unwrap().into()
    }
    pub(crate) fn enabled(f: &Fixture) -> String {
        change(f, "add", "")
    }
    pub(crate) fn enabled_relay(f: &Fixture) -> String {
        let mut req = input("add", "", &f.address);
        req.connector = "wallet-walletconnect".into();
        req._retired_allow_temporary_internet = true;
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            req,
            Some(f.actor.clone()),
        )
        .unwrap();
        let out = complete(
            f.data.path(),
            ORIGIN,
            &completion(f, &b),
            Some(&f.actor),
            |_| Ok(()),
        )
        .unwrap();
        out["proof_binding_id"].as_str().unwrap().into()
    }
    #[test]
    fn wallet_signin_names_rc1_journal_and_real_undo_signin() {
        use super::super::rc1_fixture::wallet_signin_rc1 as rc1;
        for (old, new) in [
            ("metamask", "wallet-metamask"),
            ("walletconnect", "wallet-walletconnect"),
            ("unisat", "wallet-unisat"),
        ] {
            let f = fixture();
            // The person has an identity, and their session holds it.
            #[cfg(unix)]
            let (f, person) = {
                use std::os::unix::fs::PermissionsExt;
                let (dir, who) = (f.data.path(), f.actor.principal_id.clone());
                let owner_only = std::fs::Permissions::from_mode(0o700);
                std::fs::set_permissions(dir, owner_only).unwrap();
                store_test_principal_root_protection(dir, &who);
                let profile = crate::collaboration_profile_authority::test_plant_profile_authority(
                    dir,
                    &who,
                    &principal_localhost_root(&who),
                    "Alice",
                    None,
                    now_ts(),
                )
                .unwrap();
                let actor = crate::principal_did::bind_active(dir, &f.actor.session_id).unwrap();
                let person = Some(profile.document().profile_did.clone());
                assert_eq!(actor.principal_did, person);
                (Fixture { actor, ..f }, person)
            };
            let mut btc_key = [0u8; 32];
            btc_key[31] = 1;
            let btc_key = SigningKey::from_bytes((&btc_key).into()).unwrap();
            let address = if old == "unisat" {
                "1BgGZ9tcN4rm9KBzDn7KprQz87SZ26SAMH"
            } else {
                &f.address
            };
            let chain = if old == "unisat" { 0 } else { 20 };
            let network = if old == "unisat" { "bitcoin" } else { "" };
            let proof = |id: &str, message: &str| {
                let (signature, signature_type, public_key) = if message.is_empty() {
                    (String::new(), "", String::new())
                } else if old == "unisat" {
                    let (sig, recovery) = btc_key
                        .sign_prehash_recoverable(&bitcoin::bitcoin_signed_message_hash(
                            message.as_bytes(),
                        ))
                        .unwrap();
                    let mut raw = vec![31 + recovery.to_byte()];
                    raw.extend_from_slice(&sig.to_bytes());
                    (
                        base64::engine::general_purpose::STANDARD.encode(raw),
                        "bitcoin_signed_message",
                        hex::encode(btc_key.verifying_key().to_encoded_point(true).as_bytes()),
                    )
                } else {
                    (signed(&f.key, message), "personal_sign", String::new())
                };
                serde_json::json!({"ceremony_id":id,"browser_secret":BROWSER,"signature":signature,"signature_type":signature_type,"public_key":public_key})
            };
            let legacy_input = |action: &str, id: &str| {
                serde_json::from_value(serde_json::json!({
                    "action":action,"method_id":id,"connector":old,"address":address,
                    "chain_id":chain,"network":network,"browser_secret":BROWSER,"allow_temporary_internet":true
                }))
                .unwrap()
            };
            let legacy_complete = |b: &rc1::BeginResult| {
                serde_json::from_value(proof(&b.ceremony_id, &b.message)).unwrap()
            };
            let legacy_actor: super::super::rc1_fixture::AuthSessionGrantV1 =
                serde_json::from_value(serde_json::to_value(&f.actor).unwrap()).unwrap();
            let b = rc1::begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                legacy_input("add", ""),
                Some(legacy_actor.clone()),
            )
            .unwrap();
            let id = rc1::complete(
                f.data.path(),
                ORIGIN,
                &legacy_complete(&b),
                Some(&legacy_actor),
                |_| Ok(()),
            )
            .unwrap()["method_id"]
                .as_str()
                .unwrap()
                .to_string();
            let listed = list(f.data.path(), &f.actor).unwrap();
            assert_eq!(listed["principal_id"], f.actor.principal_id);
            assert_eq!(listed["methods"][0]["proof_binding_id"], id);
            assert_eq!(listed["methods"][0]["connector"], new);
            assert!(listed.get("account_id").is_none());
            assert!(listed["methods"][0].get("method_id").is_none());
            let journal = path(f.data.path()).unwrap();
            assert!(!journal
                .with_file_name("wallet-signin-bindings.json")
                .exists());
            let stored: Value = serde_json::from_slice(&std::fs::read(&journal).unwrap()).unwrap();
            assert_eq!(stored["schema"], LEGACY_SCHEMA);
            assert_eq!(stored["methods"][0]["account_id"], f.actor.principal_id);
            assert_eq!(stored["methods"][0]["method_id"], id);
            assert_eq!(stored["methods"][0]["connector"], old);
            let current_input = serde_json::from_value(serde_json::json!({"connector":new,"address":address,"chain_id":chain,"network":network,"browser_secret":BROWSER,"allow_temporary_internet":true})).unwrap();
            let b = begin(f.data.path(), ORIGIN, "home-test", current_input, None).unwrap();
            let session = complete(
                f.data.path(),
                ORIGIN,
                &serde_json::from_value(proof(&b.ceremony_id, &b.message)).unwrap(),
                None,
                |_| panic!("sign-in approval"),
            )
            .unwrap();
            assert_eq!(session["proof_binding_id"], id);
            // Undo executes the frozen rc.1 reader, message builder and verifier.
            let b = rc1::begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                legacy_input("signin", ""),
                None,
            )
            .unwrap();
            let session = rc1::complete(f.data.path(), ORIGIN, &legacy_complete(&b), None, |_| {
                panic!("sign-in approval")
            })
            .unwrap();
            assert_eq!(session["principal_id"], f.actor.principal_id);
            assert_eq!(session["proof_binding_id"], id);
            // A removal during Undo stays removed on re-upgrade.
            let b = rc1::begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                legacy_input("remove", &id),
                Some(legacy_actor.clone()),
            )
            .unwrap();
            rc1::complete(
                f.data.path(),
                ORIGIN,
                &legacy_complete(&b),
                Some(&legacy_actor),
                |_| Ok(()),
            )
            .unwrap();
            // The old release saved the session without the identity. Back on
            // this one, the person is still signed in and has it again.
            #[cfg(unix)]
            let actor = {
                let (dir, session) = (f.data.path(), f.actor.session_id.clone());
                let kept = load_active_session_grant(dir, &session, now_ts()).unwrap();
                assert_eq!(kept.principal_id, f.actor.principal_id);
                assert_eq!(kept.principal_did, None);
                let actor = crate::principal_did::bind_active(dir, &session).unwrap();
                assert_eq!(actor.principal_did, person);
                actor
            };
            #[cfg(not(unix))]
            let actor = f.actor.clone();
            assert!(list(f.data.path(), &actor).unwrap()["methods"]
                .as_array()
                .unwrap()
                .is_empty());
            assert!(principal(f.data.path(), &id).is_err());
            // A binding first enrolled with the new names also survives Undo.
            let request = serde_json::from_value(serde_json::json!({"action":"add","connector":new,"address":address,"chain_id":chain,"network":network,"browser_secret":BROWSER,"allow_temporary_internet":true})).unwrap();
            let b = begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                request,
                Some(actor.clone()),
            )
            .unwrap();
            let added = complete(
                f.data.path(),
                ORIGIN,
                &serde_json::from_value(proof(&b.ceremony_id, &b.message)).unwrap(),
                Some(&actor),
                |_| Ok(()),
            )
            .unwrap();
            let b = rc1::begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                legacy_input("signin", ""),
                None,
            )
            .unwrap();
            let session = rc1::complete(f.data.path(), ORIGIN, &legacy_complete(&b), None, |_| {
                panic!("sign-in approval")
            })
            .unwrap();
            assert_eq!(session["proof_binding_id"], added["proof_binding_id"]);
        }
    }

    #[test]
    fn wallet_signin_names_removes_stale_projection_without_restoring_authority() {
        let f = fixture();
        let id = enabled(&f);
        let file = path(f.data.path()).unwrap();
        let retired = file.with_file_name("wallet-signin-bindings.json");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                file.parent().unwrap(),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        let saved = std::fs::read(&file).unwrap();
        change(&f, "remove", &id);
        write_secret_bytes_atomic(&retired, &saved).unwrap();
        assert!(principal(f.data.path(), &id).is_err());
        assert!(!retired.exists());
        assert!(list(f.data.path(), &f.actor).unwrap()["methods"]
            .as_array()
            .unwrap()
            .is_empty());
        std::fs::remove_file(&file).unwrap();
        write_secret_bytes_atomic(&retired, &saved).unwrap();
        assert!(principal(f.data.path(), &id).is_err());
        assert!(!retired.exists());
    }

    #[cfg(unix)]
    #[test]
    fn wallet_signin_names_cleanup_racing_removal_keeps_reads_available() {
        for before_stat in [true, false] {
            let f = fixture();
            let id = enabled(&f);
            let retired = path(f.data.path())
                .unwrap()
                .with_file_name("wallet-signin-bindings.json");
            write_secret_bytes_atomic(&retired, b"retired projection").unwrap();
            let removed = retired.clone();
            let hook: Box<dyn FnOnce()> = Box::new(move || {
                std::fs::remove_file(removed).unwrap();
            });
            if before_stat {
                PROJECTION_UNLINK_TEST_HOOK.with(|slot| *slot.borrow_mut() = Some(hook));
            } else {
                MIGRATION_UNLINK_TEST_HOOK.with(|slot| *slot.borrow_mut() = Some(hook));
            }
            assert_eq!(read(f.data.path()).unwrap().methods[0].proof_binding_id, id);
            assert!(!retired.exists());
            assert_eq!(signin(&f).proof_binding_id, id);
        }
    }

    #[cfg(unix)]
    #[test]
    fn wallet_signin_names_cleanup_unremovable_file_keeps_reads_available() {
        let f = fixture();
        let id = enabled(&f);
        let retired = path(f.data.path())
            .unwrap()
            .with_file_name("wallet-signin-bindings.json");
        let protected = f.data.path().join("protected-projection");
        write_secret_bytes_atomic(&protected, b"retired projection").unwrap();
        std::fs::hard_link(&protected, &retired).unwrap();
        assert!(remove_stale_projection(f.data.path()).is_err());
        for _ in 0..2 {
            assert_eq!(read(f.data.path()).unwrap().methods[0].proof_binding_id, id);
            assert_eq!(
                list(f.data.path(), &f.actor).unwrap()["methods"][0]["proof_binding_id"],
                id
            );
            assert_eq!(signin(&f).proof_binding_id, id);
            let (auth, _) = loaded(f.data.path()).unwrap();
            assert!(!sessions(f.data.path(), &auth).unwrap().is_empty());
        }
        assert_eq!(std::fs::read(&protected).unwrap(), b"retired projection");
        assert_eq!(std::fs::read(&retired).unwrap(), b"retired projection");
    }

    #[cfg(unix)]
    #[test]
    fn wallet_signin_names_cleanup_preserves_links_and_directories() {
        let f = fixture();
        let id = enabled(&f);
        let file = path(f.data.path()).unwrap();
        let before = std::fs::read(&file).unwrap();
        let retired = file.with_file_name("wallet-signin-bindings.json");
        std::os::unix::fs::symlink(&file, &retired).unwrap();
        assert_eq!(
            list(f.data.path(), &f.actor).unwrap()["methods"][0]["proof_binding_id"],
            id
        );
        assert!(std::fs::symlink_metadata(&retired)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read(&file).unwrap(), before);
        std::fs::remove_file(&retired).unwrap();
        std::fs::create_dir(&retired).unwrap();
        list(f.data.path(), &f.actor).unwrap();
        assert!(retired.is_dir());
    }

    #[test]
    fn wallet_signin_names_rejects_unknown_stored_connectors() {
        let f = fixture();
        enabled(&f);
        let file = path(f.data.path()).unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        for pending in [false, true] {
            let mut bad = saved.clone();
            if pending {
                bad["pending"][0]["method"]["connector"] = "unknown-wallet".into();
            } else {
                bad["methods"][0]["connector"] = "unknown-wallet".into();
            }
            write_secret_bytes_atomic(&file, &serde_json::to_vec(&bad).unwrap()).unwrap();
            assert!(read(f.data.path()).is_err());
            assert!(list(f.data.path(), &f.actor).is_err());
        }
    }

    #[test]
    fn wallet_signin_names_aliases_reject_duplicate_identity_fields() {
        let f = fixture();
        enabled(&f);
        let file = path(f.data.path()).unwrap();
        let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        for (old, new) in [
            ("account_id", "principal_id"),
            ("method_id", "proof_binding_id"),
        ] {
            let mut duplicate = saved.clone();
            duplicate["methods"][0][new] = duplicate["methods"][0][old].clone();
            write_secret_bytes_atomic(&file, &serde_json::to_vec(&duplicate).unwrap()).unwrap();
            assert!(read(f.data.path()).is_err());
        }
    }

    #[test]
    fn wallet_inventory_signin_snapshot_is_account_scoped_after_removal() {
        let f = fixture();
        let id = enabled(&f);
        let other = add_account(f.data.path(), "bob", "bob-key");
        assert!(list(f.data.path(), &other).unwrap()["methods"]
            .as_array()
            .unwrap()
            .is_empty());
        assert_eq!(
            list(f.data.path(), &f.actor).unwrap()["methods"][0]["proof_binding_id"],
            id
        );
        change(&f, "remove", &id);
        assert!(list(f.data.path(), &f.actor).unwrap()["methods"]
            .as_array()
            .unwrap()
            .is_empty());
        assert!(list(f.data.path(), &other).unwrap()["methods"]
            .as_array()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn wallet_metamask_does_not_admit_anonymous_phone_pairing() {
        let f = fixture();
        enabled(&f);
        let (available, relay, connectors) = availability(f.data.path()).unwrap();
        assert!(available);
        assert!(!relay);
        assert_eq!(connectors, vec!["wallet-metamask"]);
        let mut req = input("signin", "", "");
        req.connector = "wallet-walletconnect".into();
        req.chain_id = 0;
        req._retired_allow_temporary_internet = true;
        assert!(begin(f.data.path(), ORIGIN, "home-test", req, None).is_err());
    }
    #[test]
    fn wallet_one_state_add_is_live_and_retired_actions_are_refused() {
        let f = fixture();
        let id = change(&f, "add", "");
        assert!(principal(f.data.path(), &id).is_ok());
        assert_eq!(signin(&f).proof_binding_id, id);
        for action in ["add_signin", "enable", "disable"] {
            assert!(begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                input(action, &id, &f.address),
                Some(f.actor.clone())
            )
            .is_err());
        }
    }
    #[test]
    fn wallet_round3_earlier_file_loads_but_other_unknown_fields_fail() {
        let f = fixture();
        enabled(&f);
        let file = path(f.data.path()).unwrap();
        let current = read(f.data.path()).unwrap();
        // Stored serializer at 343a7b9a9; values are isolated fixture data.
        let mut saved: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/wallet-signin-trial-v1.json"
        ))
        .unwrap();
        saved["methods"][0]["account_id"] = serde_json::json!(f.actor.principal_id);
        saved["methods"][0]["witnesses"] = serde_json::json!(current.methods[0].witnesses);
        saved["audit_sequence"] = serde_json::json!(current.audit_sequence);
        saved["audit_hash"] = serde_json::json!(current.audit_hash);
        saved["pending"][0]["method"] = saved["methods"][0].clone();
        write_secret_bytes_atomic(&file, &serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(
            list(f.data.path(), &f.actor).unwrap()["methods"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(read(f.data.path())
            .unwrap()
            .pending
            .iter()
            .all(|p| p.contract_version != CONTRACT_VERSION));
        let (_, loaded) = loaded(f.data.path()).unwrap();
        assert!(loaded.pending.iter().all(Pending::cancelled));
        saved["methods"][0]["unexpected_authority"] = serde_json::json!(true);
        write_secret_bytes_atomic(&file, &serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(read(f.data.path()).is_err());
        saved["methods"][0]
            .as_object_mut()
            .unwrap()
            .remove("unexpected_authority");
        let duplicate = format!(
            "{{\"schema\":\"ignored\",{}",
            serde_json::to_string(&saved)
                .unwrap()
                .trim_start_matches('{')
        );
        write_secret_bytes_atomic(&file, duplicate.as_bytes()).unwrap();
        assert!(read(f.data.path()).is_err());
    }

    #[test]
    fn wallet_round3_begin_cancel_rate_window() {
        let f = fixture();
        enabled(&f);
        let mut store = read(f.data.path()).unwrap();
        for p in &mut store.pending {
            p.issued_at = now_ts() - 61;
        }
        write(f.data.path(), &store).unwrap();
        for _ in 0..32 {
            let b = begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                input("signin", "", &f.address),
                None,
            )
            .unwrap();
            cancel(f.data.path(), &b.ceremony_id, BROWSER, ORIGIN).unwrap();
        }
        assert!(
            matches!(begin(f.data.path(), ORIGIN, "home-test", input("signin", "", &f.address), None), Err(e) if e.is::<Capacity>())
        );
        let mut store = read(f.data.path()).unwrap();
        for p in &mut store.pending {
            p.issued_at = now_ts() - 61;
        }
        write(f.data.path(), &store).unwrap();
        assert!(begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("signin", "", &f.address),
            None
        )
        .is_ok());
    }

    #[test]
    fn wallet_signed_resources_mean_the_same_for_all_signers() {
        for action in ["add", "signin"] {
            let f = fixture();
            let b = begin(
                f.data.path(),
                ORIGIN,
                "did:key:home-test",
                input(action, "", &f.address),
                (action == "add").then(|| f.actor.clone()),
            )
            .unwrap();
            let mut p = read(f.data.path()).unwrap().pending[0].clone();
            let evm = message(&p).unwrap();
            p.method.connector = "wallet-walletconnect".into();
            assert_eq!(message(&p).unwrap(), evm);
            p.method.connector = "wallet-unisat".into();
            p.method.chain_id = 0;
            p.method.address = "1BgGZ9tcN4rm9KBzDn7KprQz87SZ26SAMH".into();
            p.method.network = "bitcoin".into();
            let btc = message(&p).unwrap();
            assert_eq!(
                evm.split("Resources:\n").nth(1),
                btc.split("Resources:\n").nth(1)
            );
            assert_eq!(evm.split("\n\n").nth(1), btc.split("\n\n").nth(1));
            assert!(btc.contains("elastos://auth/home/did:key:home-test"));
            assert!(btc.contains(&format!("elastos://auth/ceremony/{}", b.ceremony_id)));
            assert!(!btc.contains("Account:"));
        }
    }
    #[test]
    fn wallet_signin_audits_the_grant_once_including_a_lost_reply_retry() {
        let f = fixture();
        enabled(&f);
        let b = begin(
            f.data.path(),
            ORIGIN,
            "did:key:home-test",
            input("signin", "", &f.address),
            None,
        )
        .unwrap();
        assert!(b.ceremony_id.starts_with("ceremony:"));
        assert!(!b.ceremony_id.starts_with("wallet:"));
        assert!(b.message.contains("elastos://auth/home/did:key:home-test"));
        assert!(b
            .message
            .contains(&format!("elastos://auth/ceremony/{}", b.ceremony_id)));
        assert!(!b.message.contains("Account:"));
        let c = completion(&f, &b);
        let result = complete(f.data.path(), ORIGIN, &c, None, |_| {
            panic!("sign-in has no approval")
        })
        .unwrap();
        assert_eq!(
            complete(f.data.path(), ORIGIN, &c, None, |_| panic!("replay")).unwrap(),
            result
        );
        let auth = load_auth_state_with_identity(f.data.path()).unwrap().0;
        let events: Vec<_> = auth
            .audit
            .iter()
            .filter(|event| event.session_id.as_deref() == result["session_id"].as_str())
            .collect();
        assert_eq!(events.len(), 1);
        let event = events[0];
        assert_eq!(event.event_type, "auth.session.granted");
        assert_eq!(
            event.principal_id.as_deref(),
            result["principal_id"].as_str()
        );
        assert_eq!(
            event.proof_binding_id.as_deref(),
            result["proof_binding_id"].as_str()
        );
        assert_eq!(event.challenge_id.as_deref(), Some(b.ceremony_id.as_str()));
        assert!(event.signature.is_some());
    }
    /// The record says "refreshed" only for a sign-in that was refreshed.
    #[cfg(unix)]
    #[test]
    fn wallet_refresh_has_its_row_only_when_it_happened() {
        let f = fixture();
        enabled(&f);
        let mut grant = signin(&f);
        let session = grant.session_id.clone();
        let data = f.data.path();
        let refresh = |grant: &AuthSessionGrantV1| {
            let event = RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.into(),
                event_id: format!("audit:{}", random_secret_hex()),
                event_type: "auth.session.refreshed".into(),
                principal_id: Some(grant.principal_id.clone()),
                proof_binding_id: Some(grant.proof_binding_id.clone()),
                session_id: Some(grant.session_id.clone()),
                challenge_id: None,
                capsule_id: None,
                result: "ok".into(),
                reason: "test".into(),
                occurred_at: now_ts(),
                signer_did: None,
                signature: None,
            };
            renew_session_grant_with_audit(data, grant.clone(), event)
        };
        let rows = || {
            let audit = load_auth_state_with_identity(data).unwrap().0.audit;
            let rows = audit.iter();
            rows.filter(|event| event.event_type == "auth.session.refreshed")
                .count()
        };
        let ends = || {
            let live = load_active_session_grant(data, &session, now_ts());
            live.unwrap().expires_at
        };
        grant.expires_at -= 60;
        refresh(&grant).unwrap();
        assert_eq!(ends(), grant.expires_at);
        assert_eq!(rows(), 1);

        // The file of the wallet sign-ins cannot be read.
        let file = path(data).unwrap();
        let sound = std::fs::read(&file).unwrap();
        write_secret_bytes_atomic(&file, b"broken-json").unwrap();
        refresh(&grant).unwrap_err();
        write_secret_bytes_atomic(&file, &sound).unwrap();
        assert_eq!(rows(), 1);
        // The grant is not the one of this sign-in.
        let mut other = grant.clone();
        other.grant_id = "grant:other".into();
        refresh(&other).unwrap_err();
        assert_eq!(rows(), 1);
        // The row cannot be saved: the sign-in ends when it did before. The
        // person asks again.
        let before = ends();
        grant.expires_at += 30;
        inject_recovery_reassignment_test_fault(data, RecoveryReassignmentTestFault::AuthStateSave);
        refresh(&grant).unwrap_err();
        assert_eq!((rows(), ends()), (1, before));
        refresh(&grant).unwrap();
        assert_eq!((rows(), ends()), (2, grant.expires_at));
        // The row is saved and an error comes after it: both stay.
        grant.expires_at += 30;
        inject_recovery_reassignment_test_fault(
            data,
            RecoveryReassignmentTestFault::AfterAuthStateWrite,
        );
        refresh(&grant).unwrap_err();
        assert_eq!((rows(), ends()), (3, grant.expires_at));
        // The sign-in ended between the look and the refresh.
        update_session(data, &session, None, Some(now_ts())).unwrap();
        refresh(&grant).unwrap_err();
        assert_eq!(rows(), 3);
    }
    #[test]
    fn wallet_one_state_legacy_pending_and_completed_ceremonies_are_invalid() {
        for action in ["add", "remove", "signin"] {
            for completed in [false, true] {
                let f = fixture();
                let id = enabled(&f);
                let mut req = input(action, &id, &f.address);
                if action == "add" {
                    req.chain_id = 8453;
                }
                let actor = (action != "signin").then_some(&f.actor);
                let b = begin(f.data.path(), ORIGIN, "home-test", req, actor.cloned()).unwrap();
                let proof = completion(&f, &b);
                if completed {
                    complete(f.data.path(), ORIGIN, &proof, actor, |_| Ok(())).unwrap();
                }
                let file = path(f.data.path()).unwrap();
                let mut saved: Value =
                    serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                for pending in saved["pending"].as_array_mut().unwrap() {
                    pending.as_object_mut().unwrap().remove("contract_version");
                }
                write_secret_bytes_atomic(&file, &serde_json::to_vec(&saved).unwrap()).unwrap();
                assert!(
                    complete(f.data.path(), ORIGIN, &proof, actor, |_| panic!(
                        "legacy ceremony cannot consume approval"
                    ))
                    .is_err(),
                    "{action}, completed={completed}"
                );
                assert!(
                    list(f.data.path(), &f.actor).is_ok(),
                    "passkey account remains available"
                );
            }
        }
    }
    #[test]
    fn wallet_one_state_removing_final_compatible_method_ends_unselected_pairing() {
        let f = fixture();
        let id = enabled_relay(&f);
        let mut second = input("add", "", &f.address);
        second.chain_id = 8453;
        second.connector = "wallet-walletconnect".into();
        second._retired_allow_temporary_internet = true;
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            second,
            Some(f.actor.clone()),
        )
        .unwrap();
        let second = complete(
            f.data.path(),
            ORIGIN,
            &completion(&f, &b),
            Some(&f.actor),
            |_| Ok(()),
        )
        .unwrap();
        let mut req = input("signin", "", "");
        req.connector = "wallet-walletconnect".into();
        req.chain_id = 0;
        req._retired_allow_temporary_internet = true;
        let pair = begin(f.data.path(), ORIGIN, "home-test", req, None).unwrap();
        change(&f, "remove", &id);
        assert!(
            attempt_context(
                f.data.path(),
                pair.attempt_token.as_deref().unwrap(),
                &pair.instance_id,
                now_ts()
            )
            .is_ok(),
            "the remaining compatible method keeps pairing live"
        );
        change(&f, "remove", second["proof_binding_id"].as_str().unwrap());
        assert!(attempt_context(
            f.data.path(),
            pair.attempt_token.as_deref().unwrap(),
            &pair.instance_id,
            now_ts()
        )
        .is_err());
        assert!(select(
            f.data.path(),
            &pair.ceremony_id,
            BROWSER,
            ORIGIN,
            f.address.clone(),
            20
        )
        .is_err());
        assert!(inactive_attempts(f.data.path())
            .unwrap()
            .contains(&pair.ceremony_id));
    }
    #[test]
    fn wallet_add_signin_completes_enabled_atomically() {
        let f = fixture();
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("add", "", &f.address),
            Some(f.actor.clone()),
        )
        .unwrap();
        assert!(list(f.data.path(), &f.actor).unwrap()["methods"]
            .as_array()
            .unwrap()
            .is_empty());
        let expected = b.approval.as_ref().unwrap()["request"].clone();
        assert_eq!(expected["action"], "add");
        assert_eq!(
            expected["authorizes_short_public_walletconnect"],
            Value::Null
        );
        assert_ne!(b.approval.as_ref().unwrap()["notice"], RELAY_NOTICE);
        assert_eq!(
            approval_intent(f.data.path(), &b.ceremony_id, &f.actor).unwrap(),
            expected
        );
        let proof = completion(&f, &b);
        assert!(
            complete(f.data.path(), ORIGIN, &proof, Some(&f.actor), |request| {
                assert_eq!(request, &expected);
                Err(Refused.into())
            })
            .is_err()
        );
        assert!(read(f.data.path()).unwrap().methods.is_empty());
        assert!(!read(f.data.path()).unwrap().pending[0].proof_consumed);
        let out = complete(f.data.path(), ORIGIN, &proof, Some(&f.actor), |request| {
            assert_eq!(request, &expected);
            Ok(())
        })
        .unwrap();
        assert_eq!(out["status"], "complete");
        assert_eq!(out["sign_in_enabled"], true);
        let saved = read(f.data.path()).unwrap();
        assert_eq!(saved.methods.len(), 1);
        assert!(saved.pending[0].proof_consumed);
        // A lost reply returns the original result without another approval/effect.
        assert_eq!(
            complete(f.data.path(), ORIGIN, &proof, Some(&f.actor), |_| {
                panic!("an identical retry returns its committed result")
            })
            .unwrap(),
            out
        );
        assert_eq!(signin(&f).principal_id, f.actor.principal_id);
    }
    #[test]
    fn wallet_add_signin_and_add_proofs_are_disjoint_and_single_use() {
        for (action, other) in [("add", "legacy_add"), ("add", "signin")] {
            let f = fixture();
            let b = begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                input(action, "", &f.address),
                Some(f.actor.clone()),
            )
            .unwrap();
            // Keep nonce, wallet, browser and ceremony equal: only the action changes.
            let mut changed = read(f.data.path()).unwrap().pending[0].clone();
            changed.action = other.into();
            let other = begin_result(&changed, None).unwrap();
            assert_ne!(b.message, other.message);
            assert!(complete(
                f.data.path(),
                ORIGIN,
                &completion(&f, &other),
                Some(&f.actor),
                |_| { panic!("a cross-purpose proof cannot consume approval") }
            )
            .is_err());
            let proof = completion(&f, &b);
            complete(f.data.path(), ORIGIN, &proof, Some(&f.actor), |_| Ok(())).unwrap();
            let fresh = begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                input(action, "", &f.address),
                Some(f.actor.clone()),
            )
            .unwrap();
            let mut replay = proof;
            replay.ceremony_id = fresh.ceremony_id;
            assert!(
                complete(f.data.path(), ORIGIN, &replay, Some(&f.actor), |_| {
                    panic!("a replay cannot consume approval")
                })
                .is_err()
            );
            assert_eq!(read(f.data.path()).unwrap().methods.len(), 1);
        }
    }
    #[test]
    fn wallet_add_signin_requires_live_admin_at_begin_and_completion() {
        for demote_before_begin in [true, false] {
            let f = fixture();
            add_account(f.data.path(), "bob", "bob-key");
            let b = if demote_before_begin {
                None
            } else {
                Some(
                    begin(
                        f.data.path(),
                        ORIGIN,
                        "home-test",
                        input("add", "", &f.address),
                        Some(f.actor.clone()),
                    )
                    .unwrap(),
                )
            };
            crate::agents::demote_passkey_and_stop_owner(
                f.data.path(),
                &f.actor.proof_binding_id,
                now_ts(),
            )
            .unwrap();
            assert!(begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                input("add", "", &f.address),
                Some(f.actor.clone()),
            )
            .is_err());
            if let Some(b) = b {
                assert!(intent(f.data.path(), &b.ceremony_id, BROWSER, ORIGIN, &f.actor).is_err());
                assert!(approval_intent(f.data.path(), &b.ceremony_id, &f.actor).is_err());
                assert!(complete(
                    f.data.path(),
                    ORIGIN,
                    &completion(&f, &b),
                    Some(&f.actor),
                    |_| { panic!("a demoted actor cannot consume approval") }
                )
                .is_err());
            }
            assert!(read(f.data.path()).unwrap().methods.is_empty());
        }
    }
    #[test]
    fn wallet_metamask_add_keeps_relay_permission_off_on_every_chain() {
        for chain in [20, 8453, 1] {
            let f = fixture();
            let mut req = input("add", "", &f.address);
            req.chain_id = chain;
            let b = begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                req,
                Some(f.actor.clone()),
            )
            .unwrap();
            assert!(b
                .message
                .contains("Add this wallet as a way to sign in to this Home."));
            assert!(b.message.contains(&format!(
                "elastos://auth/intent/add-signin:{}:",
                hex::encode(&f.actor.principal_id)
            )));
            let approval = b.approval.as_ref().unwrap();
            assert_eq!(
                approval["request"]["authorizes_short_public_walletconnect"],
                Value::Null
            );
            assert_ne!(approval["notice"], RELAY_NOTICE);
            complete(
                f.data.path(),
                ORIGIN,
                &completion(&f, &b),
                Some(&f.actor),
                |_| Ok(()),
            )
            .unwrap();
        }
    }
    #[test]
    fn walletconnect_add_pairs_selects_and_ignores_client_internet_flag() {
        let f = fixture();
        let request = |consent| {
            let mut req = input("add", "", "");
            req.connector = "wallet-walletconnect".into();
            req.chain_id = 0;
            req._retired_allow_temporary_internet = consent;
            req
        };
        assert!(
            begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                request(false),
                Some(f.actor.clone())
            )
            .is_ok(),
            "the retired client flag owns no authority; the gateway checks the Inbox grant"
        );
        let pair = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            request(true),
            Some(f.actor.clone()),
        )
        .unwrap();
        assert!(pair.message.is_empty());
        let token = pair.attempt_token.as_ref().unwrap();
        assert!(attempt_context(f.data.path(), token, &pair.instance_id, now_ts()).is_ok());
        let selected = select(
            f.data.path(),
            &pair.ceremony_id,
            BROWSER,
            ORIGIN,
            f.address.clone(),
            8453,
        )
        .unwrap();
        let expected = selected.approval.as_ref().unwrap()["request"].clone();
        assert_eq!(expected["action"], "add");
        assert_eq!(expected["chain_id"], 8453);
        assert_eq!(
            expected["authorizes_short_public_walletconnect"],
            Value::Null
        );
        assert_eq!(selected.approval.as_ref().unwrap()["notice"], RELAY_NOTICE);
        let out = complete(
            f.data.path(),
            ORIGIN,
            &completion(&f, &selected),
            Some(&f.actor),
            |request| {
                assert_eq!(request, &expected);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(out["sign_in_enabled"], true);
        assert!(attempt_context(f.data.path(), token, &pair.instance_id, now_ts()).is_err());
        let mut req = input("signin", "", &f.address);
        req.chain_id = 8453;
        let signin = begin(f.data.path(), ORIGIN, "home-test", req, None).unwrap();
        let session = complete(
            f.data.path(),
            ORIGIN,
            &completion(&f, &signin),
            None,
            |_| panic!("sign-in cannot consume approval"),
        )
        .unwrap();
        assert_eq!(session["principal_id"], f.actor.principal_id);
    }
    pub(crate) fn signin(f: &Fixture) -> AuthSessionGrantV1 {
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("signin", "", &f.address),
            None,
        )
        .unwrap();
        serde_json::from_value(
            complete(f.data.path(), ORIGIN, &completion(f, &b), None, |_| {
                panic!("sign-in never consumes approval")
            })
            .unwrap(),
        )
        .unwrap()
    }
    pub(crate) fn enabled_session_for_actor(
        data: &Path,
        actor: &AuthSessionGrantV1,
    ) -> AuthSessionGrantV1 {
        let key = SigningKey::from_bytes((&[7u8; 32]).into()).unwrap();
        let point = key.verifying_key().to_encoded_point(false);
        let address = format!(
            "0x{}",
            hex::encode(&sha3::Keccak256::digest(&point.as_bytes()[1..])[12..])
        );
        let mut id = String::new();
        for action in ["add", "signin"] {
            let owner = (action != "signin").then_some(actor);
            let b = begin(
                data,
                ORIGIN,
                "home-test",
                input(action, &id, &address),
                owner.cloned(),
            )
            .unwrap();
            let proof = Complete {
                ceremony_id: b.ceremony_id,
                browser_secret: BROWSER.into(),
                signature: signed(&key, &b.message),
                signature_type: "personal_sign".into(),
                public_key: String::new(),
                step_up_token: String::new(),
            };
            let out = complete(data, ORIGIN, &proof, owner, |_| Ok(())).unwrap();
            if action == "signin" {
                return serde_json::from_value(out).unwrap();
            }
            id = out["proof_binding_id"].as_str().unwrap().into();
        }
        unreachable!()
    }
    #[test]
    fn wallet_remove_requires_an_owned_proof_binding_id() {
        let f = fixture();
        enabled(&f);
        for id in ["", "proof:signin-wallet:unknown"] {
            assert!(begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                input("remove", id, &f.address),
                Some(f.actor.clone())
            )
            .is_err());
        }
        let bob = add_account(f.data.path(), "bob", "bob-key");
        let id = list(f.data.path(), &f.actor).unwrap()["methods"][0]["proof_binding_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("remove", &id, &f.address),
            Some(bob)
        )
        .is_err());
    }
    #[test]
    fn wallet_completed_changes_leave_live_approval_capacity_available() {
        let f = fixture();
        let mut id = enabled(&f);
        for _ in 0..4 {
            change(&f, "remove", &id);
            id = change(&f, "add", "");
        }
        for _ in 0..4 {
            begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                input("remove", &id, ""),
                Some(f.actor.clone()),
            )
            .unwrap();
        }
        let refused = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("remove", &id, ""),
            Some(f.actor.clone()),
        );
        assert!(matches!(refused, Err(err) if err.is::<Capacity>()));
    }
    #[test]
    fn wallet_round3_committed_replay_ends_at_deadline_session_survives() {
        let f = fixture();
        enabled_relay(&f);
        let mut req = input("signin", "", &f.address);
        req.connector = "wallet-walletconnect".into();
        req._retired_allow_temporary_internet = true;
        let b = begin(f.data.path(), ORIGIN, "home-test", req, None).unwrap();
        let proof = completion(&f, &b);
        let result = complete(f.data.path(), ORIGIN, &proof, None, |_| panic!("signin")).unwrap();
        expire_attempt(f.data.path(), &b.ceremony_id, &b.instance_id).unwrap();
        assert_eq!(
            complete(f.data.path(), ORIGIN, &proof, None, |_| panic!("retry")).unwrap(),
            result
        );
        let mut store = read(f.data.path()).unwrap();
        store
            .pending
            .iter_mut()
            .find(|p| p.id == b.ceremony_id)
            .unwrap()
            .expires_at = now_ts() - 1;
        write(f.data.path(), &store).unwrap();
        expire_attempt(f.data.path(), &b.ceremony_id, &b.instance_id).unwrap();
        assert!(complete(f.data.path(), ORIGIN, &proof, None, |_| panic!(
            "late retry"
        ))
        .is_err());
        let (auth, store) = loaded(f.data.path()).unwrap();
        assert!(store
            .sessions
            .iter()
            .any(
                |s| Some(s.grant.session_id.as_str()) == result["session_id"].as_str()
                    && session_active(&store, &auth, s, now_ts())
            ));
    }

    #[test]
    fn wallet_retained_signin_receipts_do_not_hold_the_attempt_quota() {
        let f = fixture();
        enabled(&f);
        for _ in 0..32 {
            signin(&f);
        }
        assert!(
            matches!(begin(f.data.path(), ORIGIN, "home-test", input("signin", "", &f.address), None), Err(err) if err.is::<Capacity>())
        );
        let mut store = read(f.data.path()).unwrap();
        for p in &mut store.pending {
            if p.action == "signin" {
                p.expires_at = now_ts() - 1;
                p.issued_at = now_ts() - 181;
            }
        }
        write(f.data.path(), &store).unwrap();
        assert!(begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("signin", "", &f.address),
            None
        )
        .is_ok());
        assert!(
            read(f.data.path()).unwrap().pending.len() > 32,
            "committed receipts are still retained"
        );
    }

    #[test]
    fn wallet_method_snapshot_owns_open_change_outcomes() {
        let f = fixture();
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("add", "", &f.address),
            Some(f.actor.clone()),
        )
        .unwrap();
        assert_eq!(
            list(f.data.path(), &f.actor).unwrap()["open_changes"],
            serde_json::json!([b.ceremony_id])
        );
        let mut store = read(f.data.path()).unwrap();
        store.pending[0].expires_at = now_ts() - 1;
        write(f.data.path(), &store).unwrap();
        assert_eq!(
            list(f.data.path(), &f.actor).unwrap()["open_changes"],
            serde_json::json!([])
        );
        assert!(complete(
            f.data.path(),
            ORIGIN,
            &completion(&f, &b),
            Some(&f.actor),
            |_| panic!("retired")
        )
        .is_err());
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("add", "", &f.address),
            Some(f.actor.clone()),
        )
        .unwrap();
        cancel(f.data.path(), &b.ceremony_id, BROWSER, ORIGIN).unwrap();
        assert_eq!(
            list(f.data.path(), &f.actor).unwrap()["open_changes"],
            serde_json::json!([])
        );
    }

    #[test]
    fn wallet_cancelled_attempts_release_the_session_quota() {
        let f = fixture();
        for _ in 0..8 {
            let b = begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                input("add", "", &f.address),
                Some(f.actor.clone()),
            )
            .unwrap();
            cancel(f.data.path(), &b.ceremony_id, BROWSER, ORIGIN).unwrap();
        }
        assert!(begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("add", "", &f.address),
            Some(f.actor.clone())
        )
        .is_ok());
    }
    #[test]
    fn wallet_activation_stamps_current_passkeys_after_rotation_during_approval() {
        let f = fixture();
        enabled(&f);
        let actor = signin(&f);
        let mut request = input("add", "", &f.address);
        request.chain_id = 8453;
        let add = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            request,
            Some(actor.clone()),
        )
        .unwrap();
        let b = add;
        let second = add_account(f.data.path(), "alice", "rotated-approver");
        revoke_passkey_for_actor(
            f.data.path(),
            &second.principal_id,
            &second.proof_binding_id,
            &f.actor.proof_binding_id,
            now_ts(),
        )
        .unwrap();
        let out = complete(
            f.data.path(),
            ORIGIN,
            &completion(&f, &b),
            Some(&actor),
            |_| Ok(()),
        )
        .unwrap();
        let method = principal(f.data.path(), out["proof_binding_id"].as_str().unwrap()).unwrap();
        assert_eq!(method.principal_id, actor.principal_id);
    }
    #[test]
    fn wallet_add_signs_into_same_account_with_same_root_and_metadata() {
        let f = fixture();
        let old =
            load_principal_for_proof_binding(f.data.path(), &f.actor.proof_binding_id).unwrap();
        set_passkey_added_from(
            f.data.path(),
            &f.actor.proof_binding_id,
            Some("Safari on Mac"),
        )
        .unwrap();
        let id = change(&f, "add", "");
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("signin", "", &f.address),
            None,
        )
        .unwrap();
        assert!(complete(f.data.path(), ORIGIN, &completion(&f, &b), None, |_| Ok(())).is_ok());
        let session = signin(&f);
        assert_eq!(session.principal_id, f.actor.principal_id);
        assert_eq!(
            principal(f.data.path(), &id).unwrap().localhost_root,
            old.localhost_root
        );
        assert_eq!(
            load_principal_for_proof_binding(f.data.path(), &f.actor.proof_binding_id)
                .unwrap()
                .passkey_added_from
                .as_deref(),
            Some("Safari on Mac")
        );
        assert!(load_active_session_grant(f.data.path(), &session.session_id, now_ts()).is_ok());
    }
    #[test]
    fn wallet_ownership_conflict_and_cross_account_completion_refused() {
        let f = fixture();
        enabled(&f);
        let bob = add_account(f.data.path(), "bob", "bob-key");
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("add", "", &f.address),
            Some(bob.clone()),
        )
        .unwrap();
        assert!(complete(
            f.data.path(),
            ORIGIN,
            &completion(&f, &b),
            Some(&bob),
            |_| panic!("ownership is checked before approval")
        )
        .is_err());
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("add", "", "0x0000000000000000000000000000000000000001"),
            Some(f.actor.clone()),
        )
        .unwrap();
        assert!(complete(
            f.data.path(),
            ORIGIN,
            &completion(&f, &b),
            Some(&bob),
            |_| Ok(())
        )
        .is_err());
    }
    #[test]
    fn wallet_remove_revokes_sessions_pending_and_old_signatures_after_readd() {
        let f = fixture();
        let id = enabled(&f);
        let session = signin(&f);
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("signin", "", &f.address),
            None,
        )
        .unwrap();
        let proof = completion(&f, &b);
        change(&f, "remove", &id);
        assert!(load_active_session_grant(f.data.path(), &session.session_id, now_ts()).is_err());
        assert!(renew_session_grant(f.data.path(), session.clone()).is_err());
        let replacement = change(&f, "add", "");
        assert!(complete(f.data.path(), ORIGIN, &proof, None, |_| Ok(())).is_err());
        assert!(principal(f.data.path(), &id).is_err());
        assert!(principal(f.data.path(), &replacement).is_ok());
    }
    #[test]
    fn wallet_remove_revokes_sessions_and_pending_method_approvals() {
        let f = fixture();
        let id = enabled(&f);
        let session = signin(&f);
        let pending = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("remove", &id, &f.address),
            Some(f.actor.clone()),
        )
        .unwrap();
        change(&f, "remove", &id);
        assert!(load_active_session_grant(f.data.path(), &session.session_id, now_ts()).is_err());
        assert!(complete(
            f.data.path(),
            ORIGIN,
            &completion(&f, &pending),
            Some(&f.actor),
            |_| panic!("removed method consumes no approval")
        )
        .is_err());
    }
    #[test]
    fn wallet_proofs_require_browser_origin_purpose_and_wallet_signature() {
        let f = fixture();
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("add", "", &f.address),
            Some(f.actor.clone()),
        )
        .unwrap();
        let mut c = completion(&f, &b);
        c.browser_secret = "22".repeat(32);
        assert!(complete(f.data.path(), ORIGIN, &c, Some(&f.actor), |_| Ok(())).is_err());
        c.browser_secret = BROWSER.into();
        assert!(complete(
            f.data.path(),
            "https://elsewhere.test",
            &c,
            Some(&f.actor),
            |_| Ok(())
        )
        .is_err());
        let key = SigningKey::from_bytes((&[8u8; 32]).into()).unwrap();
        c.signature = signed(&key, &b.message);
        assert!(complete(f.data.path(), ORIGIN, &c, Some(&f.actor), |_| Ok(())).is_err());
        c = completion(&f, &b);
        assert!(complete(f.data.path(), ORIGIN, &c, None, |_| Ok(())).is_err());
        assert!(
            complete(f.data.path(), ORIGIN, &c, Some(&f.actor), |_| Err(anyhow!(
                "passkey refused"
            )))
            .is_err()
        );
        assert!(list(f.data.path(), &f.actor).unwrap()["methods"]
            .as_array()
            .unwrap()
            .is_empty());
    }
    #[test]
    fn wallet_lost_completion_response_retries_exact_session_once_and_respects_revocation() {
        let f = fixture();
        let id = enabled(&f);
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("signin", "", &f.address),
            None,
        )
        .unwrap();
        let c = completion(&f, &b);
        let first = complete(f.data.path(), ORIGIN, &c, None, |_| Ok(())).unwrap();
        assert_eq!(
            complete(f.data.path(), ORIGIN, &c, None, |_| Ok(())).unwrap(),
            first
        );
        assert_eq!(read(f.data.path()).unwrap().sessions.len(), 1);
        // A wallet sign-in that ran out was not taken back.
        let grant = read(f.data.path()).unwrap().sessions[0].grant.clone();
        let asked = [(grant.session_id, grant.grant_id)];
        let look = |now| {
            let answer =
                super::super::reads::sign_ins(f.data.path(), &grant.principal_id, &asked, now);
            answer.unwrap().1[0]
        };
        use super::super::reads::SignIn;
        assert_eq!(look(now_ts()), SignIn::ActiveUntil(grant.expires_at));
        let mut store = read(f.data.path()).unwrap();
        store.sessions[0].grant.expires_at = now_ts();
        write(f.data.path(), &store).unwrap();
        assert_eq!(look(now_ts()), SignIn::Over);
        store.sessions[0].revoked_at = Some(now_ts());
        write(f.data.path(), &store).unwrap();
        assert_eq!(look(now_ts()), SignIn::Gone);
        change(&f, "remove", &id);
        assert!(complete(f.data.path(), ORIGIN, &c, None, |_| Ok(())).is_err());
    }
    #[test]
    fn wallet_interrupted_approval_commits_neither_proof_nor_method() {
        let f = fixture();
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("add", "", &f.address),
            Some(f.actor.clone()),
        )
        .unwrap();
        let c = completion(&f, &b);
        assert!(
            complete(f.data.path(), ORIGIN, &c, Some(&f.actor), |_| Err(anyhow!(
                "approval consumed; write interrupted"
            )))
            .is_err()
        );
        assert!(read(f.data.path()).unwrap().methods.is_empty());
        assert!(!read(f.data.path()).unwrap().pending[0].proof_consumed);
        assert!(complete(f.data.path(), ORIGIN, &c, Some(&f.actor), |_| Ok(())).is_ok());
    }
    #[test]
    fn wallet_cancel_clears_transport_and_denies_completion() {
        let f = fixture();
        enabled_relay(&f);
        let mut request = input("signin", "", "");
        request.connector = "wallet-walletconnect".into();
        request._retired_allow_temporary_internet = true;
        request.chain_id = 0;
        let b = begin(f.data.path(), ORIGIN, "home-test", request, None).unwrap();
        assert!(attempt_context(
            f.data.path(),
            b.attempt_token.as_ref().unwrap(),
            &b.instance_id,
            now_ts()
        )
        .is_ok());
        cancel(f.data.path(), &b.ceremony_id, BROWSER, ORIGIN).unwrap();
        cancel(f.data.path(), &b.ceremony_id, BROWSER, ORIGIN).unwrap();
        assert!(attempt_context(
            f.data.path(),
            b.attempt_token.as_ref().unwrap(),
            &b.instance_id,
            now_ts()
        )
        .is_err());
        assert!(select(
            f.data.path(),
            &b.ceremony_id,
            BROWSER,
            ORIGIN,
            f.address.clone(),
            20
        )
        .is_err());
    }
    #[test]
    fn wallet_signed_out_ceremonies_verify_before_method_lookup() {
        for chain in [20, 8453] {
            let f = fixture();
            enabled_relay(&f);
            let mut store = read(f.data.path()).unwrap();
            store.methods[0].chain_id = chain;
            let address_for = |key: &SigningKey| {
                let point = key.verifying_key().to_encoded_point(false);
                format!(
                    "0x{}",
                    hex::encode(&sha3::Keccak256::digest(&point.as_bytes()[1..])[12..])
                )
            };
            let unknown_key = SigningKey::from_bytes((&[8u8; 32]).into()).unwrap();
            let unknown = address_for(&unknown_key);
            write(f.data.path(), &store).unwrap();
            for connector in ["wallet-metamask", "wallet-walletconnect"] {
                for (address, signing_key) in [
                    (f.address.as_str(), &f.key),
                    (unknown.as_str(), &unknown_key),
                ] {
                    let b = begin(
                        f.data.path(),
                        ORIGIN,
                        "home-test",
                        serde_json::from_value(serde_json::json!({
                            "connector":connector,
                            "address":if connector == "wallet-walletconnect" { "" } else { address },
                            "chain_id":chain,"browser_secret":BROWSER,
                            "allow_temporary_internet":true
                        }))
                        .unwrap(),
                        None,
                    )
                    .unwrap();
                    let challenge = if connector == "wallet-walletconnect" {
                        let selected = select(
                            f.data.path(),
                            &b.ceremony_id,
                            BROWSER,
                            ORIGIN,
                            address.into(),
                            chain,
                        )
                        .unwrap();
                        assert!(attempt_context(
                            f.data.path(),
                            b.attempt_token.as_deref().unwrap(),
                            &b.instance_id,
                            now_ts()
                        )
                        .is_ok());
                        selected
                    } else {
                        b
                    };
                    let (_, store) = loaded(f.data.path()).unwrap();
                    assert!(!store
                        .pending
                        .iter()
                        .find(|p| p.id == challenge.ceremony_id)
                        .unwrap()
                        .cancelled());
                    let mut response = completion(&f, &challenge);
                    // A well-sized invalid signature reaches cryptographic verification
                    // for added and unknown wallets alike.
                    response.signature = "00".repeat(65);
                    let err = complete(f.data.path(), ORIGIN, &response, None, |_| {
                        panic!("sign-in cannot approve")
                    })
                    .unwrap_err();
                    assert_eq!(
                        err.downcast_ref::<WalletProofError>(),
                        Some(&WalletProofError::InvalidSignature),
                        "{connector} {chain}: {err}"
                    );
                    response.signature = signed(signing_key, &challenge.message);
                    let result = complete(f.data.path(), ORIGIN, &response, None, |_| {
                        panic!("sign-in cannot approve")
                    });
                    if address == f.address {
                        assert_eq!(result.unwrap()["principal_id"], f.actor.principal_id);
                    } else {
                        assert!(
                            result.unwrap_err().is::<Refused>(),
                            "valid proof still needs an enabled method"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn wallet_unisat_unknown_and_enabled_ceremonies_stay_live() {
        let f = fixture();
        enabled(&f);
        let mut store = read(f.data.path()).unwrap();
        store.methods[0].connector = "wallet-unisat".into();
        store.methods[0].network = "bitcoin".into();
        store.methods[0].chain_id = 0;
        store.methods[0].address = "1BgGZ9tcN4rm9KBzDn7KprQz87SZ26SAMH".into();
        write(f.data.path(), &store).unwrap();
        for address in [
            "1BgGZ9tcN4rm9KBzDn7KprQz87SZ26SAMH",
            "1cMh228HTCiwS8ZsaakH8A8wze1JR5ZsP",
        ] {
            let b = begin(f.data.path(), ORIGIN, "home-test", serde_json::from_value(serde_json::json!({"connector":"wallet-unisat","address":address,"network":"bitcoin","browser_secret":BROWSER})).unwrap(), None).unwrap();
            let (_, store) = loaded(f.data.path()).unwrap();
            assert!(!store
                .pending
                .iter()
                .find(|p| p.id == b.ceremony_id)
                .unwrap()
                .cancelled());
        }
    }

    #[test]
    fn wallet_reads_preserve_file_identity_and_real_changes_are_saved() {
        let f = fixture();
        let id = enabled_relay(&f);
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("remove", &id, &f.address),
            Some(f.actor.clone()),
        )
        .unwrap();
        let file_path = path(f.data.path()).unwrap();
        let held = File::open(&file_path).unwrap();
        let before =
            regular_file_identity_from_metadata(&held.metadata().unwrap(), "wallet state").unwrap();
        for _ in 0..3 {
            list(f.data.path(), &f.actor).unwrap();
            intent(f.data.path(), &b.ceremony_id, BROWSER, ORIGIN, &f.actor).unwrap();
            assert_eq!(
                observe_optional_regular_file_identity(&file_path, "wallet state").unwrap(),
                Some(before)
            );
        }
        let pair = begin(f.data.path(), ORIGIN, "home-test", serde_json::from_value(serde_json::json!({"connector":"wallet-walletconnect","address":"","chain_id":0,"browser_secret":BROWSER,"allow_temporary_internet":true})).unwrap(), None).unwrap();
        select(
            f.data.path(),
            &pair.ceremony_id,
            BROWSER,
            ORIGIN,
            f.address.clone(),
            20,
        )
        .unwrap();
        assert_eq!(
            read(f.data.path())
                .unwrap()
                .pending
                .iter()
                .find(|p| p.id == pair.ceremony_id)
                .unwrap()
                .method
                .address,
            f.address
        );
        let selected = File::open(&file_path).unwrap();
        let selected_identity =
            regular_file_identity_from_metadata(&selected.metadata().unwrap(), "wallet state")
                .unwrap();
        assert!(select(
            f.data.path(),
            &pair.ceremony_id,
            BROWSER,
            ORIGIN,
            f.address.clone(),
            20
        )
        .is_err());
        assert_eq!(
            observe_optional_regular_file_identity(&file_path, "wallet state").unwrap(),
            Some(selected_identity)
        );
        // Reconciliation is a real change even on list: expired pending state
        // must be removed and persisted, rather than skipped as a read.
        let mut store = read(f.data.path()).unwrap();
        store.pending[0].expires_at = 0;
        write(f.data.path(), &store).unwrap();
        list(f.data.path(), &f.actor).unwrap();
        assert!(read(f.data.path())
            .unwrap()
            .pending
            .iter()
            .all(|p| p.expires_at > 0));
    }

    #[test]
    fn wallet_undo_session_revocation_clears_only_affected_account_after_checkpoint() {
        for (result, observe_with_commit) in [("ok", false), ("ok", true), ("denied", false)] {
            let f = fixture();
            let id = enabled(&f);
            let old = signin(&f);
            let other = add_account(f.data.path(), "bob", "bob-key");
            let mut store = read(f.data.path()).unwrap();
            let mut other_method = store.methods[0].clone();
            other_method.proof_binding_id = format!("proof:signin-wallet:{}", random_secret_hex());
            other_method.address = "0x000000000000000000000000000000000000beef".into();
            other_method.principal_id = other.principal_id.clone();
            let auth = load_auth_state_with_identity(f.data.path()).unwrap().0;
            other_method.witnesses = witnesses(&auth, &other.principal_id);
            other_method.root_key = root_key(&auth, &other.principal_id);
            let mut other_session = old.clone();
            other_session.session_id = format!("auth:wallet:{}", random_secret_hex());
            other_session.principal_id = other.principal_id.clone();
            other_session.proof_binding_id = other_method.proof_binding_id.clone();
            store.methods.push(other_method);
            store.sessions.push(StoredAuthSession {
                grant: other_session.clone(),
                revoked_at: None,
            });
            write(f.data.path(), &store).unwrap();
            let event = sign_audit_event(
                f.data.path(),
                RuntimeAuditEventV1 {
                    schema: RuntimeAuditEventV1::SCHEMA.into(),
                    event_id: format!("audit:{}", random_secret_hex()),
                    event_type: "auth.session.revoked".into(),
                    principal_id: Some(f.actor.principal_id.clone()),
                    proof_binding_id: Some(f.actor.proof_binding_id.clone()),
                    session_id: Some(f.actor.session_id.clone()),
                    challenge_id: None,
                    capsule_id: None,
                    result: result.into(),
                    reason: "legacy session revocation".into(),
                    occurred_at: now_ts(),
                    signer_did: None,
                    signature: None,
                },
            )
            .unwrap();
            let mut legacy = load_auth_state_with_identity(f.data.path()).unwrap().0;
            push_audit_event(f.data.path(), &mut legacy, event).unwrap();
            save_auth_state(f.data.path(), &legacy, None).unwrap();
            if observe_with_commit {
                // Forward may first write passkey state. Its observer must
                // replay the legacy revocation before advancing the checkpoint.
                store_session_grant(f.data.path(), f.actor.clone()).unwrap();
            }
            assert_eq!(
                load_active_session_grant(f.data.path(), &old.session_id, now_ts()).is_err(),
                result == "ok"
            );
            assert!(
                load_active_session_grant(f.data.path(), &other_session.session_id, now_ts())
                    .is_ok()
            );
            assert!(
                principal(f.data.path(), &id).is_ok(),
                "session revocation keeps the method"
            );
            // Persist the new checkpoint. The same historical event must leave
            // a subsequent wallet sign-in usable.
            list(f.data.path(), &f.actor).unwrap();
            let fresh = signin(&f);
            assert!(load_active_session_grant(f.data.path(), &fresh.session_id, now_ts()).is_ok());
            let store = read(f.data.path()).unwrap();
            assert_eq!(
                store
                    .sessions
                    .iter()
                    .any(|s| s.grant.session_id == old.session_id),
                result != "ok"
            );
        }
    }

    #[test]
    fn wallet_undo_legacy_writer_preserves_additive_records_forward_signin_works() {
        let f = fixture();
        let id = enabled(&f);
        let before = std::fs::read(path(f.data.path()).unwrap()).unwrap();
        // AuthState is byte-for-byte the rc.1 schema: the old writer knows only
        // this file. Exercise its serialization/write without the new observer.
        let mut legacy = load_auth_state_with_identity(f.data.path()).unwrap().0;
        legacy.guest_registration_enabled = true;
        save_auth_state(f.data.path(), &legacy, None).unwrap();
        assert_eq!(std::fs::read(path(f.data.path()).unwrap()).unwrap(), before);
        assert_eq!(signin(&f).proof_binding_id, id);
        let legacy: Value = serde_json::from_slice(
            &std::fs::read(auth_state_path(f.data.path()).unwrap()).unwrap(),
        )
        .unwrap();
        assert!(legacy.get("wallets").is_none());
        assert!(legacy["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| !s["grant"]["session_id"]
                .as_str()
                .unwrap()
                .starts_with("auth:wallet:")));
    }
    #[test]
    fn wallet_undo_recovery_retaining_account_root_and_passkey_invalidates_wallet() {
        let f = fixture();
        let id = enabled(&f);
        let session = signin(&f);
        let event = sign_audit_event(
            f.data.path(),
            RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.into(),
                event_id: format!("audit:{}", random_secret_hex()),
                event_type: "auth.recovery_kit.reassigned".into(),
                principal_id: Some(f.actor.principal_id.clone()),
                proof_binding_id: Some(f.actor.proof_binding_id.clone()),
                session_id: None,
                challenge_id: None,
                capsule_id: None,
                result: "ok".into(),
                reason: "Kit reassignment retaining the importer passkey".into(),
                occurred_at: now_ts(),
                signer_did: None,
                signature: None,
            },
        )
        .unwrap();
        // Simulate rc.1: no new observer, same account/root/key; signed recovery event.
        let pending_add = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("add", "", &f.address),
            Some(f.actor.clone()),
        )
        .unwrap();
        let mut legacy = load_auth_state_with_identity(f.data.path()).unwrap().0;
        push_audit_event(f.data.path(), &mut legacy, event).unwrap();
        save_auth_state(f.data.path(), &legacy, None).unwrap();
        assert!(principal(f.data.path(), &id).is_err());
        assert!(
            complete(
                f.data.path(),
                ORIGIN,
                &completion(&f, &pending_add),
                Some(&f.actor),
                |_| Ok(())
            )
            .is_err(),
            "pre-recovery activation survived"
        );

        assert!(load_active_session_grant(f.data.path(), &session.session_id, now_ts()).is_err());
    }
    #[test]
    fn wallet_undo_missing_audit_continuation_fails_closed() {
        let f = fixture();
        let id = enabled(&f);
        let mut store = read(f.data.path()).unwrap();
        store.audit_sequence = u64::MAX;
        store.audit_hash = "sha256:lost-continuation".into();
        write(f.data.path(), &store).unwrap();
        assert!(principal(f.data.path(), &id).is_err());
    }
    #[test]
    fn wallet_signin_refuses_a_quarantined_or_non_human_account() {
        let f = fixture();
        let id = enabled(&f);
        let (auth, store) = loaded(f.data.path()).unwrap();
        assert!(live_method(&store, &auth, &id).is_some());
        require_actor(&auth, &store, &f.actor, false).unwrap();
        let mut non_human = auth.clone();
        for p in &mut non_human.principals {
            if p.principal_id == f.actor.principal_id {
                p.kind = PrincipalKind::Agent;
            }
        }
        let mut quarantined = auth.clone();
        quarantined
            .quarantined
            .push((f.actor.principal_id.clone(), "test quarantine"));
        for state in [&non_human, &quarantined] {
            assert!(witnesses(state, &f.actor.principal_id).is_empty());
            assert!(live_method(&store, state, &id).is_none());
            assert!(require_actor(state, &store, &f.actor, false).is_err());
        }
    }
    #[test]
    fn wallet_last_passkey_removal_clears_only_that_accounts_wallet_access() {
        let f = fixture();
        enabled(&f);
        let session = signin(&f);
        let other = add_account(f.data.path(), "bob", "bob-key");
        revoke_passkey_for_actor_approved(
            f.data.path(),
            &other.principal_id,
            &other.proof_binding_id,
            PasskeyRemovalTarget {
                proof_binding_id: &f.actor.proof_binding_id,
                account_id: &f.actor.principal_id,
                remove_account: true,
            },
            now_ts(),
            || Ok(()),
        )
        .unwrap();
        assert!(load_active_session_grant(f.data.path(), &session.session_id, now_ts()).is_err());
        assert!(active_passkey_principals(f.data.path())
            .unwrap()
            .iter()
            .any(|p| p.principal_id == other.principal_id));
    }
    #[test]
    fn wallet_ordinary_removals_race_keeps_each_accounts_last_passkey() {
        let f = fixture();
        enabled(&f);
        let second = add_account(f.data.path(), "alice", "alice-second");
        add_account(f.data.path(), "bob", "bob-key");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        std::thread::scope(|scope| {
            let mut workers = Vec::new();
            for key in [&f.actor, &second] {
                let ready = barrier.clone();
                let data = f.data.path();
                workers.push(scope.spawn(move || {
                    ready.wait();
                    revoke_passkey_for_actor(
                        data,
                        &key.principal_id,
                        &key.proof_binding_id,
                        &key.proof_binding_id,
                        now_ts(),
                    )
                    .is_ok()
                }));
            }
            assert_eq!(
                workers
                    .into_iter()
                    .map(|w| w.join().unwrap())
                    .filter(|ok| *ok)
                    .count(),
                1
            );
        });
        assert_eq!(
            active_passkey_principals(f.data.path())
                .unwrap()
                .iter()
                .filter(|p| p.principal_id == f.actor.principal_id)
                .count(),
            1
        );
        assert_eq!(signin(&f).principal_id, f.actor.principal_id);
    }
    #[test]
    fn wallet_guest_can_remove_own_wallet_but_cannot_add_one() {
        for use_wallet_session in [false, true] {
            let mut f = fixture();
            let id = enabled(&f);
            let session = signin(&f);
            add_account(f.data.path(), "bob", "bob-key");
            crate::agents::demote_passkey_and_stop_owner(
                f.data.path(),
                &f.actor.proof_binding_id,
                now_ts(),
            )
            .unwrap();
            if use_wallet_session {
                f.actor = session.clone();
            }
            assert!(begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                input("add", "", &f.address),
                Some(f.actor.clone())
            )
            .is_err());
            change(&f, "remove", &id);
            assert!(
                load_active_session_grant(f.data.path(), &session.session_id, now_ts()).is_err()
            );
        }
    }
    #[test]
    fn wallet_explicit_account_removals_race_leaves_one_home_admin() {
        let f = fixture();
        let b = add_account(f.data.path(), "bob", "bob-key");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        std::thread::scope(|scope| {
            let a = f.actor.clone();
            let data = f.data.path();
            let ready = barrier.clone();
            let first = scope.spawn(move || {
                ready.wait();
                revoke_passkey_for_actor_approved(
                    data,
                    &a.principal_id,
                    &a.proof_binding_id,
                    PasskeyRemovalTarget {
                        proof_binding_id: &a.proof_binding_id,
                        account_id: &a.principal_id,
                        remove_account: true,
                    },
                    now_ts(),
                    || Ok(()),
                )
                .is_ok()
            });
            let data = f.data.path();
            let ready = barrier.clone();
            let second = scope.spawn(move || {
                ready.wait();
                revoke_passkey_for_actor_approved(
                    data,
                    &b.principal_id,
                    &b.proof_binding_id,
                    PasskeyRemovalTarget {
                        proof_binding_id: &b.proof_binding_id,
                        account_id: &b.principal_id,
                        remove_account: true,
                    },
                    now_ts(),
                    || Ok(()),
                )
                .is_ok()
            });
            assert_ne!(first.join().unwrap(), second.join().unwrap());
        });
        assert_eq!(
            active_admin_passkey_principal_count(f.data.path()).unwrap(),
            1
        );
    }
    #[test]
    fn wallet_remove_racing_signin_never_leaves_a_live_wallet_session() {
        let f = fixture();
        let id = enabled(&f);
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("signin", "", &f.address),
            None,
        )
        .unwrap();
        let c = completion(&f, &b);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| complete(f.data.path(), ORIGIN, &c, None, |_| Ok(())));
            let second = scope.spawn(|| change(&f, "remove", &id));
            let _ = first.join().unwrap();
            second.join().unwrap();
        });
        let auth = load_auth_state(f.data.path()).unwrap();
        assert!(auth
            .sessions
            .iter()
            .all(|s| !s.grant.session_id.starts_with("auth:wallet:")));
    }
    #[test]
    fn wallet_survives_same_account_passkey_rotation() {
        let f = fixture();
        let id = enabled(&f);
        let second = add_account(f.data.path(), "alice", "alice-second");
        revoke_passkey_for_actor(
            f.data.path(),
            &second.principal_id,
            &second.proof_binding_id,
            &f.actor.proof_binding_id,
            now_ts(),
        )
        .unwrap();
        assert_eq!(signin(&f).proof_binding_id, id);
    }
    #[test]
    fn wallet_survives_first_root_protection_and_kit_export() {
        let f = fixture();
        let id = enabled(&f);
        store_test_principal_root_protection(f.data.path(), &f.actor.principal_id);
        append_audit_event(
            f.data.path(),
            RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.into(),
                event_id: format!("audit:{}", random_secret_hex()),
                event_type: "auth.full_recovery_bundle.exported".into(),
                principal_id: Some(f.actor.principal_id.clone()),
                proof_binding_id: Some(f.actor.proof_binding_id.clone()),
                session_id: None,
                challenge_id: None,
                capsule_id: None,
                result: "ok".into(),
                reason: "ordinary Kit export".into(),
                occurred_at: now_ts(),
                signer_did: None,
                signature: None,
            },
        )
        .unwrap();
        assert_eq!(signin(&f).proof_binding_id, id);
    }
    #[test]
    fn wallet_undo_coalesced_passkey_rotation_retains_ownership() {
        let f = fixture();
        let id = enabled(&f);
        let original = std::fs::read(path(f.data.path()).unwrap()).unwrap();
        let second = add_account(f.data.path(), "alice", "alice-second");
        let mut legacy = load_auth_state_with_identity(f.data.path()).unwrap().0;
        let event = sign_audit_event(
            f.data.path(),
            RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.into(),
                event_id: format!("audit:{}", random_secret_hex()),
                event_type: "auth.passkey.added".into(),
                principal_id: Some(second.principal_id.clone()),
                proof_binding_id: Some(second.proof_binding_id.clone()),
                session_id: None,
                challenge_id: None,
                capsule_id: None,
                result: "ok".into(),
                reason: "legacy passkey add".into(),
                occurred_at: now_ts(),
                signer_did: None,
                signature: None,
            },
        )
        .unwrap();
        push_audit_event(f.data.path(), &mut legacy, event).unwrap();
        revoke_binding_in_state(&mut legacy, &f.actor.proof_binding_id, now_ts()).unwrap();
        save_auth_state(f.data.path(), &legacy, None).unwrap();
        write_secret_bytes_atomic(&path(f.data.path()).unwrap(), &original).unwrap();
        assert_eq!(signin(&f).proof_binding_id, id);
    }

    /// Home reads the accounts and then the wallet sign-ins. A change that is
    /// saved between the two ends nobody's sign-in.
    #[test]
    fn a_change_between_two_readings_ends_no_wallet_sign_in() {
        let f = fixture();
        enabled(&f);
        let session = signin(&f);
        let data = f.data.path();
        let changes = |now: u64| {
            let event = RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.into(),
                event_id: format!("audit:{}", hex::encode(rand::random::<[u8; 16]>())),
                event_type: "auth.home.locked".into(),
                principal_id: Some(f.actor.principal_id.clone()),
                proof_binding_id: None,
                session_id: None,
                challenge_id: None,
                capsule_id: None,
                result: "ok".into(),
                reason: "something else".into(),
                occurred_at: now,
                signer_did: None,
                signature: None,
            };
            append_audit_event(data, event).unwrap();
        };
        let mut before = super::super::reads::verify_ready(data).unwrap();
        changes(now_ts());
        let found = sessions_beside(data, &mut before).unwrap();
        assert_eq!(found.len(), 1, "one reading of the accounts was older");
        assert_eq!(found[0].grant.session_id, session.session_id);

        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                (0..150).for_each(|_| changes(now_ts()));
                done.store(true, std::sync::atomic::Ordering::Release);
            });
            while !done.load(std::sync::atomic::Ordering::Acquire) {
                let id = &session.session_id;
                assert!(is_auth_session_active(data, id, now_ts()).unwrap());
                load_active_session_grant(data, id, now_ts()).unwrap();
            }
        });
    }

    fn corrupt_store_with_active_wallet_session() -> (Fixture, AuthSessionGrantV1) {
        let f = fixture();
        enabled(&f);
        let session = signin(&f);
        let data = f.data.path();
        assert!(is_auth_session_active(data, &session.session_id, now_ts()).unwrap());
        assert_eq!(
            load_active_session_grant(data, &session.session_id, now_ts())
                .unwrap()
                .grant_id,
            session.grant_id
        );
        write_secret_bytes_atomic(&path(data).unwrap(), b"broken-json").unwrap();
        (f, session)
    }

    fn assert_wallet_store_refused<T: std::fmt::Debug>(result: anyhow::Result<T>) {
        let error = result.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("failed to read the wallet sign-in store"),
            "{error:#}"
        );
    }

    #[test]
    fn wallet_malformed_sidecar_fails_only_wallet_session_activity_checks() {
        let (f, session) = corrupt_store_with_active_wallet_session();
        let active = |id: &str| is_auth_session_active(f.data.path(), id, now_ts());
        assert_wallet_store_refused(active(&session.session_id));
        assert!(active(&f.actor.session_id).unwrap());
        // Apps: what the passkey opened goes on, and the wallet sign-in is over.
        use super::super::reads::{sign_ins, SignIn};
        let asked = [&f.actor, &session].map(|g| (g.session_id.clone(), g.grant_id.clone()));
        let looked = sign_ins(f.data.path(), &f.actor.principal_id, &asked, now_ts());
        let goes_on = SignIn::ActiveUntil(f.actor.expires_at);
        assert_eq!(looked.unwrap(), (true, vec![goes_on, SignIn::Over]));
        // The passkey session still ends with its passkey.
        revoke_passkey_binding(f.data.path(), &f.actor.proof_binding_id, now_ts()).unwrap();
        assert!(!active(&f.actor.session_id).unwrap());
    }

    #[test]
    fn wallet_malformed_sidecar_fails_only_wallet_grant_lookups() {
        let (f, session) = corrupt_store_with_active_wallet_session();
        let grant = |id: &str| load_active_session_grant(f.data.path(), id, now_ts());
        assert_wallet_store_refused(grant(&session.session_id));
        let kept = grant(&f.actor.session_id).unwrap();
        assert_eq!(kept.grant_id, f.actor.grant_id);
    }

    #[test]
    fn wallet_malformed_sidecar_blocks_profile_confirmation_only_for_wallets() {
        let (f, session) = corrupt_store_with_active_wallet_session();
        let confirmed = |grant| confirmed_initial_profile_name(f.data.path(), grant);
        assert_wallet_store_refused(confirmed(&session));
        assert_eq!(confirmed(&f.actor).unwrap(), None);
        assert!(!owner_setup_pending(f.data.path()).unwrap());
    }

    #[test]
    fn wallet_malformed_sidecar_refuses_wallets_and_preserves_passkey_access() {
        let f = fixture();
        let id = enabled(&f);
        let session = signin(&f);
        let file = path(f.data.path()).unwrap();
        let original = std::fs::read(&file).unwrap();
        write_secret_bytes_atomic(&file, b"broken-json").unwrap();
        assert!(principal(f.data.path(), &id).is_err());
        assert!(load_active_session_grant(f.data.path(), &session.session_id, now_ts()).is_err());
        assert!(load_active_session_grant(f.data.path(), &f.actor.session_id, now_ts()).is_ok());
        assert!(load_auth_state(f.data.path())
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.grant.grant_id == f.actor.grant_id));
        assert!(renew_session_grant(f.data.path(), f.actor.clone()).is_ok());
        write_secret_bytes_atomic(&file, &original).unwrap();
        assert!(load_active_session_grant(f.data.path(), &f.actor.session_id, now_ts()).is_ok());
    }
    #[test]
    fn wallet_unisat_add_signin_binds_account_and_enables_without_relay_permission() {
        let f = fixture();
        let mut bytes = [0u8; 32];
        bytes[31] = 1;
        let key = SigningKey::from_bytes((&bytes).into()).unwrap();
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            serde_json::from_value(serde_json::json!({
                "action":"add", "connector":"wallet-unisat",
                "address":"1BgGZ9tcN4rm9KBzDn7KprQz87SZ26SAMH",
                "network":"bitcoin", "browser_secret":BROWSER
            }))
            .unwrap(),
            Some(f.actor.clone()),
        )
        .unwrap();
        assert!(b
            .message
            .contains("Add this wallet as a way to sign in to this Home."));
        assert!(b.message.contains(&format!(
            "elastos://auth/intent/add-signin:{}:",
            hex::encode(&f.actor.principal_id)
        )));
        assert_eq!(
            b.approval.as_ref().unwrap()["request"]["authorizes_short_public_walletconnect"],
            Value::Null
        );
        assert_ne!(b.approval.as_ref().unwrap()["notice"], RELAY_NOTICE);
        let sign = |message: &str| {
            let (sig, id) = key
                .sign_prehash_recoverable(&bitcoin::bitcoin_signed_message_hash(message.as_bytes()))
                .unwrap();
            let mut raw = vec![31 + id.to_byte()];
            raw.extend_from_slice(&sig.to_bytes());
            base64::engine::general_purpose::STANDARD.encode(raw)
        };
        let mut proof = Complete {
            ceremony_id: b.ceremony_id.clone(),
            browser_secret: BROWSER.into(),
            signature: String::new(),
            signature_type: "bitcoin_signed_message".into(),
            public_key: hex::encode(key.verifying_key().to_encoded_point(true).as_bytes()),
            step_up_token: String::new(),
        };
        for sentence in [
            "Sign in to this Home.",
            "Remove this wallet from the ways to sign in to this Home.",
            "Connect this wallet to Wallet on this Home.",
            "Sign in to ElastOS.",
            "Add this wallet so it can sign in to this Home.",
            "Add this wallet as a way to sign in to another Home.",
        ] {
            proof.signature = sign(&b.message.replace(
                "Add this wallet as a way to sign in to this Home.",
                sentence,
            ));
            assert!(
                complete(f.data.path(), ORIGIN, &proof, Some(&f.actor), |_| panic!(
                    "wrong action"
                ))
                .is_err()
            );
        }
        let mut add = read(f.data.path()).unwrap().pending[0].clone();
        add.action = "legacy_add".into();
        proof.signature = sign(&message(&add).unwrap());
        assert!(
            complete(f.data.path(), ORIGIN, &proof, Some(&f.actor), |_| {
                panic!("a Bitcoin add proof cannot enable sign-in")
            })
            .is_err()
        );
        proof.signature = sign(&b.message);
        let out = complete(f.data.path(), ORIGIN, &proof, Some(&f.actor), |_| Ok(())).unwrap();
        assert_eq!(out["sign_in_enabled"], true);
        assert!(principal(f.data.path(), out["proof_binding_id"].as_str().unwrap()).is_ok());
    }
    #[test]
    fn wallet_unisat_fresh_bitcoin_proof_add_and_signin() {
        let f = fixture();
        let mut bytes = [0u8; 32];
        bytes[31] = 1;
        let key = SigningKey::from_bytes((&bytes).into()).unwrap();
        let address = "1BgGZ9tcN4rm9KBzDn7KprQz87SZ26SAMH";
        for network in ["testnet", "signet", "regtest"] {
            let unsupported: Begin = serde_json::from_value(serde_json::json!({"action":"add","connector":"wallet-unisat","address":address,"network":network,"browser_secret":BROWSER})).unwrap();
            assert!(begin(
                f.data.path(),
                ORIGIN,
                "home-test",
                unsupported,
                Some(f.actor.clone())
            )
            .is_err());
        }
        let make = |b: &BeginResult| {
            let (sig, id) = key
                .sign_prehash_recoverable(&bitcoin::bitcoin_signed_message_hash(
                    b.message.as_bytes(),
                ))
                .unwrap();
            let mut raw = vec![31 + id.to_byte()];
            raw.extend_from_slice(&sig.to_bytes());
            Complete {
                ceremony_id: b.ceremony_id.clone(),
                browser_secret: BROWSER.into(),
                signature: base64::engine::general_purpose::STANDARD.encode(raw),
                signature_type: "bitcoin_signed_message".into(),
                public_key: hex::encode(key.verifying_key().to_encoded_point(true).as_bytes()),
                step_up_token: String::new(),
            }
        };
        let input: Begin=serde_json::from_value(serde_json::json!({"action":"add","connector":"wallet-unisat","address":address,"network":"bitcoin","browser_secret":BROWSER})).unwrap();
        let added = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input,
            Some(f.actor.clone()),
        )
        .unwrap();
        let result = complete(f.data.path(), ORIGIN, &make(&added), Some(&f.actor), |_| {
            Ok(())
        })
        .unwrap();
        assert_eq!(result["sign_in_enabled"], true);
        let signin=begin(f.data.path(),ORIGIN,"home-test",serde_json::from_value(serde_json::json!({"connector":"wallet-unisat","address":address,"network":"bitcoin","browser_secret":BROWSER})).unwrap(),None).unwrap();
        for sentence in [
            ADD_SIGNIN_STATEMENT,
            "Connect this wallet to Wallet on this Home.",
            "Remove this wallet from the ways to sign in to this Home.",
            "Sign in to ElastOS.",
            "Sign in to another Home.",
        ] {
            let mut changed = begin_result(
                &read(f.data.path())
                    .unwrap()
                    .pending
                    .iter()
                    .find(|p| p.id == signin.ceremony_id)
                    .unwrap()
                    .clone(),
                None,
            )
            .unwrap();
            changed.message = changed.message.replace(SIGNIN_STATEMENT, sentence);
            assert!(
                complete(f.data.path(), ORIGIN, &make(&changed), None, |_| panic!(
                    "wrong sentence"
                ))
                .is_err()
            );
        }
        let result = complete(f.data.path(), ORIGIN, &make(&signin), None, |_| {
            panic!("Bitcoin signs in, never approves")
        })
        .unwrap();
        assert_eq!(result["principal_id"], f.actor.principal_id);
    }
    #[test]
    fn walletconnect_add_pairs_before_address_selection() {
        let f = fixture();
        let mut request = input("add", "", "");
        request.connector = "wallet-walletconnect".into();
        request._retired_allow_temporary_internet = true;
        request.chain_id = 0;
        let pair = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            request,
            Some(f.actor.clone()),
        )
        .unwrap();
        assert!(pair.message.is_empty());
        assert!(pair.attempt_token.is_some());
        let selected = select(
            f.data.path(),
            &pair.ceremony_id,
            BROWSER,
            ORIGIN,
            f.address.clone(),
            20,
        )
        .unwrap();
        assert!(!selected.message.is_empty());
        let result = complete(
            f.data.path(),
            ORIGIN,
            &completion(&f, &selected),
            Some(&f.actor),
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(result["sign_in_enabled"], true);
        let remove = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("remove", result["proof_binding_id"].as_str().unwrap(), ""),
            Some(f.actor.clone()),
        )
        .unwrap();
        assert!(
            remove.attempt_token.is_none(),
            "removal owns no relay authority"
        );
    }
    #[test]
    fn walletconnect_requires_enabled_method_and_ignores_retired_consent_flag() {
        let f = fixture();
        let mut req = input("signin", "", "");
        req.connector = "wallet-walletconnect".into();
        req.chain_id = 0;
        req._retired_allow_temporary_internet = true;
        assert!(begin(f.data.path(), ORIGIN, "home-test", req, None).is_err());
        let id = enabled_relay(&f);
        let mut req = input("signin", "", "");
        req.connector = "wallet-walletconnect".into();
        req.chain_id = 0;
        assert!(begin(f.data.path(), ORIGIN, "home-test", req, None).is_ok());
        let mut req = input("signin", "", "");
        req.connector = "wallet-walletconnect".into();
        req.chain_id = 0;
        req._retired_allow_temporary_internet = true;
        let attempt = begin(f.data.path(), ORIGIN, "home-test", req, None).unwrap();
        assert!(attempt_context(
            f.data.path(),
            attempt.attempt_token.as_ref().unwrap(),
            &attempt.instance_id,
            now_ts()
        )
        .is_ok());
        change(&f, "remove", &id);
        assert!(attempt_context(
            f.data.path(),
            attempt.attempt_token.as_ref().unwrap(),
            &attempt.instance_id,
            now_ts()
        )
        .is_err());
        assert!(inactive_attempts(f.data.path())
            .unwrap()
            .contains(&attempt.ceremony_id));
    }
    #[test]
    fn wallet_add_approval_discloses_relay_without_granting_internet() {
        let f = fixture();
        let mut input = input("add", "", &f.address);
        input.connector = "wallet-walletconnect".into();
        input._retired_allow_temporary_internet = true;
        let request = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input,
            Some(f.actor.clone()),
        )
        .unwrap();
        let approval = request.approval.unwrap();
        assert_eq!(
            approval["request"]["authorizes_short_public_walletconnect"],
            Value::Null
        );
        assert_eq!(approval["notice"], RELAY_NOTICE);
    }
    #[test]
    fn wallet_session_refresh_keeps_pending_approval_identity() {
        let f = fixture();
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            input("add", "", &f.address),
            Some(f.actor.clone()),
        )
        .unwrap();
        let mut renewed = f.actor.clone();
        renewed.expires_at += 60;
        renew_session_grant(f.data.path(), renewed.clone()).unwrap();
        assert!(complete(
            f.data.path(),
            ORIGIN,
            &completion(&f, &b),
            Some(&renewed),
            |_| Ok(())
        )
        .is_ok());
    }
}

#[cfg(test)]
mod review_probe {
    use super::tests::*;
    use super::*;
    const ORIGIN: &str = "http://localhost:4100";
    const BROWSER: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    fn wc_selected_is_live(f: &Fixture, address: &str) -> bool {
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            serde_json::from_value(serde_json::json!({"connector":"wallet-walletconnect","address":"","chain_id":0,"browser_secret":BROWSER,"allow_temporary_internet":true})).unwrap(),
            None,
        )
        .unwrap();
        select(
            f.data.path(),
            &b.ceremony_id,
            BROWSER,
            ORIGIN,
            address.into(),
            20,
        )
        .unwrap();
        attempt_context(
            f.data.path(),
            b.attempt_token.as_deref().unwrap(),
            &b.instance_id,
            now_ts(),
        )
        .is_ok()
    }
    fn metamask_pending_cancelled(f: &Fixture, address: &str) -> bool {
        let b = begin(
            f.data.path(),
            ORIGIN,
            "home-test",
            serde_json::from_value(serde_json::json!({"connector":"wallet-metamask","address":address,"chain_id":20,"browser_secret":BROWSER})).unwrap(),
            None,
        )
        .unwrap();
        let (_, store) = loaded(f.data.path()).unwrap();
        store
            .pending
            .iter()
            .find(|p| p.id == b.ceremony_id)
            .unwrap()
            .cancelled()
    }
    #[test]
    fn review_probe_signed_out_wallet_oracle() {
        let f = fixture();
        enabled_relay(&f);
        let unknown = "0x000000000000000000000000000000000000dead";
        let wc_known = wc_selected_is_live(&f, &f.address);
        let wc_unknown = wc_selected_is_live(&f, unknown);
        let mm_known = metamask_pending_cancelled(&f, &f.address);
        let mm_unknown = metamask_pending_cancelled(&f, unknown);
        println!("PROBE wc_transport_live known={wc_known} unknown={wc_unknown}; metamask_pending_cancelled known={mm_known} unknown={mm_unknown}");
        assert_eq!(wc_known, wc_unknown);
        assert_eq!(mm_known, mm_unknown);
    }
}
