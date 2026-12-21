//! Test-only host of the frozen 2.0.2-rc.1 wallet sign-in fixture
//! (`tests/fixtures/wallet_signin_rc1.rs`). It lives here, not in `auth.rs`,
//! because `auth.rs` is on the trusted-code list and that counter refuses a
//! `#[path]` that leaves the file's folder. The fixture's `use super::*;`
//! reaches `auth`'s items through this module's own glob import.

use super::*;

// Undo runs the frozen reader with its original grant schema. Decode current
// sessions through that schema so the fixture tests the actual wire format.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AuthSessionGrantV1 {
    schema: String,
    grant_id: String,
    session_id: String,
    principal_id: String,
    proof_binding_id: String,
    issued_at: u64,
    expires_at: u64,
    apps: Vec<String>,
}

impl AuthSessionGrantV1 {
    const SCHEMA: &'static str = super::AuthSessionGrantV1::SCHEMA;
}

#[derive(Serialize, Deserialize)]
struct StoredAuthSession {
    grant: AuthSessionGrantV1,
    revoked_at: Option<u64>,
}

struct AuthState {
    current: super::AuthState,
    sessions: Vec<StoredAuthSession>,
}

impl AuthState {
    fn read(current: super::AuthState) -> anyhow::Result<Self> {
        let sessions = serde_json::from_value(serde_json::to_value(&current.sessions)?)?;
        Ok(Self { current, sessions })
    }
}

impl std::ops::Deref for AuthState {
    type Target = super::AuthState;
    fn deref(&self) -> &Self::Target {
        &self.current
    }
}

fn load_auth_state_with_identity(
    data: &Path,
) -> anyhow::Result<(AuthState, Option<RegularFileIdentity>)> {
    let (state, identity) = super::load_auth_state_with_identity(data)?;
    Ok((AuthState::read(state)?, identity))
}

// The legacy sign-in transaction appends only an audit event.
fn mutate_auth_state<T>(
    data: &Path,
    update: impl FnOnce(&mut AuthState) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    super::mutate_auth_state(data, |state| {
        let mut legacy = AuthState::read(state.clone())?;
        let result = update(&mut legacy)?;
        *state = legacy.current;
        Ok(result)
    })
}

fn push_audit_event(
    data: &Path,
    state: &mut AuthState,
    event: RuntimeAuditEventV1,
) -> anyhow::Result<()> {
    super::push_audit_event(data, &mut state.current, event)
}

/// rc.1 took one process-wide auth mutation lock; the fork keys it per Home
/// (`auth_state_files::auth_state_mutation_lock`). The pinned fixture keeps its
/// verbatim zero-argument call, so this test-only host gives it a process-wide
/// lock of its own; the auth file lock it takes next still serialises it with
/// every other writer of that Home.
fn auth_state_mutation_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    &LOCK
}

#[rustfmt::skip]
#[path = "../../tests/fixtures/wallet_signin_rc1.rs"]
pub(in crate::auth) mod wallet_signin_rc1;
