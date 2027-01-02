//! Verified Auth snapshots for readiness, principals, sessions, owner setup and audit reads.

use std::path::Path;

use anyhow::anyhow;

use super::*;

mod audit_check;
mod cut_saves;
mod protection_note;
pub(super) use audit_check::has_no_folder;
#[cfg(unix)]
pub(crate) use audit_check::start_refusal;
pub use audit_check::{check_home_audit, not_intact, HomeAuditRecord};
pub(crate) use audit_check::{has_saved_state, saved_record};
pub(crate) use cut_saves::{is_second_file, remove_cut_saves};
pub(super) use protection_note::{
    note_protection_finished, note_protection_started, protection_is_noted,
};

// The synchronous raw handler runs on one thread. Count attempted lookups
// even if the caller discards a failed open. Debug providers run the same check.
#[cfg(any(debug_assertions, test))]
thread_local! {
    pub(crate) static AUTH_LOOKUPS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

#[cfg(any(debug_assertions, test))]
pub(super) fn note_lookup(state: bool) {
    let (a, b) = AUTH_LOOKUPS.get();
    AUTH_LOOKUPS.set(if state { (a + 1, b) } else { (a, b + 1) });
}

/// Auth state that has already passed the audit-chain and activation checks.
pub(crate) struct VerifiedAuth {
    state: AuthState,
}

impl VerifiedAuth {
    pub(crate) fn state(&self) -> &AuthState {
        &self.state
    }

    pub(crate) fn protections(&self) -> &[PrincipalRootProtectionV1] {
        &self.state.principal_root_protections
    }

    pub(crate) fn owner_setup_completed(&self) -> bool {
        super::setup_lifecycle::setup_closed(&self.state)
    }
}

thread_local! {
    static AS_SAVED: std::cell::RefCell<Option<(PathBuf, AuthState)>> =
        const { std::cell::RefCell::new(None) };
}

/// While this is held, every read of the sign-in records on this thread gets
/// the state that was judged once, without a write. The scan of a person's
/// files reads those records again and again, and each such read would
/// otherwise renew their end mark.
struct AsSaved;

impl AsSaved {
    fn hold(data_dir: &Path) -> anyhow::Result<(Self, VerifiedAuth)> {
        let state = audit_check::state_as_saved(data_dir)?;
        let held = (super::auth_state_cache_key(data_dir), state.clone());
        AS_SAVED.set(Some(held));
        Ok((Self, VerifiedAuth { state }))
    }

    fn of(data_dir: &Path) -> Option<AuthState> {
        AS_SAVED.with_borrow(|held| {
            let (key, state) = held.as_ref()?;
            (*key == super::auth_state_cache_key(data_dir)).then(|| state.clone())
        })
    }
}

impl Drop for AsSaved {
    fn drop(&mut self) {
        AS_SAVED.set(None);
    }
}

tokio::task_local! {
    static ONE_LOOK: std::cell::RefCell<Option<(PathBuf, AuthState)>>;
}

/// Answers all that `look` asks of the sign-in records from one read. Home's
/// open page is looked at once a second, and one look asks about twenty times.
///
/// Only for a look that decides nothing: whoever uses its answer checks the
/// session after it, outside, with a read of its own. A change that this task
/// saves itself is seen at once, one of anybody else at the next look.
pub(crate) async fn in_one_look<T>(look: impl std::future::Future<Output = T>) -> T {
    ONE_LOOK.scope(Default::default(), look).await
}

/// A change was saved: what this look had read is over.
pub(super) fn forget_look() {
    let _ = ONE_LOOK.try_with(|seen| seen.take());
}

/// The records as this look read them, or read now.
pub(super) fn seen_in_this_look(data_dir: &Path) -> anyhow::Result<AuthState> {
    let key = super::auth_state_cache_key(data_dir);
    let seen = ONE_LOOK.try_with(|seen| {
        let seen = seen.borrow();
        let (of, state) = seen.as_ref()?;
        (*of == key).then(|| state.clone())
    });
    if let Ok(Some(state)) = seen {
        return Ok(state);
    }
    // A look makes nothing. A computer can hold a maker's key and no Home, and a
    // command that asks there whether Home has a passphrase leaves no folder behind.
    if matches!(has_no_folder(data_dir), Ok(true)) {
        return Ok(AuthState::default());
    }
    let (state, _) = super::load_auth_state_with_identity(data_dir)?;
    let _ = ONE_LOOK.try_with(|seen| seen.replace(Some((key, state.clone()))));
    Ok(state)
}

/// Read and check Auth once. The device key is read only when a chain or an
/// activation record needs the Runtime DID, and a missing key is not created.
pub(crate) fn verify_ready(data_dir: &Path) -> anyhow::Result<VerifiedAuth> {
    if let Some(state) = AsSaved::of(data_dir) {
        return Ok(VerifiedAuth { state });
    }
    let state = seen_in_this_look(data_dir)?;
    Ok(VerifiedAuth { state })
}

/// For a start of Home. A look makes nothing, but a Home that runs has its sign-in
/// folder from the first moment: the fences of its helpers name what is there.
pub(super) fn verify_ready_with_folder(data_dir: &Path) -> anyhow::Result<()> {
    super::open_audit_chain_activation_lock(data_dir)?;
    verify_ready(data_dir).map(|_| ())
}

/// Stored principals and guest policy from one verified Auth read.
pub(crate) struct PrincipalView {
    verified: VerifiedAuth,
}

impl PrincipalView {
    pub(crate) fn read(data_dir: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            verified: verify_ready(data_dir)?,
        })
    }

    pub(crate) fn by_id(&self, id: &str) -> Option<&PrincipalRecord> {
        self.verified
            .state
            .principals
            .iter()
            .find(|p| p.principal_id == id)
    }

    /// Presence matches a stored binding. A live-person check also requires
    /// the quarantine check in `load_principal_for_proof_binding`.
    pub(crate) fn by_proof_binding(&self, id: &str) -> Option<&PrincipalRecord> {
        self.verified
            .state
            .principals
            .iter()
            .find(|p| p.proof_binding_id == id)
    }

    pub(crate) fn into_principals(self) -> Vec<PrincipalRecord> {
        self.verified.state.principals
    }

    fn into_passkeys(self) -> impl Iterator<Item = PrincipalRecord> {
        self.into_principals()
            .into_iter()
            .filter(|principal| principal.proof_binding.passkey.is_some())
    }

    fn guest_registration_enabled(&self) -> bool {
        self.verified.state.guest_registration_enabled
    }
}

/// Agent code receives only the owner's principals from the sign-in file.
pub(crate) fn load_owner_principals(data_dir: &Path) -> anyhow::Result<Vec<PrincipalRecord>> {
    Ok(PrincipalView::read(data_dir)?.into_principals())
}

pub fn list_passkey_principals(data_dir: &Path) -> anyhow::Result<Vec<PrincipalRecord>> {
    Ok(PrincipalView::read(data_dir)?.into_passkeys().collect())
}

pub fn active_passkey_principals(data_dir: &Path) -> anyhow::Result<Vec<PrincipalRecord>> {
    Ok(PrincipalView::read(data_dir)?
        .into_passkeys()
        .filter(active_passkey)
        .collect())
}

/// Whether another active passkey opens the account of this one.
pub(crate) fn another_passkey(state: &AuthState, proof_binding_id: &str) -> bool {
    let (own, others): (Vec<_>, Vec<_>) =
        (state.principals.iter()).partition(|person| person.proof_binding_id == proof_binding_id);
    let own = own.first().map(|person| &person.principal_id);
    (others.into_iter()).any(|other| Some(&other.principal_id) == own && active_passkey(other))
}

pub fn guest_registration_enabled(data_dir: &Path) -> anyhow::Result<bool> {
    Ok(PrincipalView::read(data_dir)?.guest_registration_enabled())
}

/// Receiving belongs to the person, not to the passkey that was in use when it
/// was set up: it goes on while any passkey of the same person is active. It
/// ends when they finished a move to another Home.
pub(crate) fn ensure_person_still_receives(
    data_dir: &Path,
    principal_id: &str,
    proof_binding_id: &str,
) -> anyhow::Result<()> {
    #[cfg(unix)]
    crate::person_move::ensure_here(data_dir, principal_id)?;
    let holds = |proof_binding_id: &str| {
        let principal = load_principal_for_proof_binding(data_dir, proof_binding_id)?;
        ensure_proof_binding_not_revoked(&principal)?;
        anyhow::ensure!(
            principal.principal_id == principal_id,
            "this passkey belongs to another person"
        );
        Ok(())
    };
    let Err(first) = holds(proof_binding_id) else {
        return Ok(());
    };
    active_passkey_principals(data_dir)?
        .iter()
        .find(|other| other.principal_id == principal_id)
        .map_or(Err(first), |other| holds(&other.proof_binding_id))
}

pub fn load_principal_for_proof_binding(
    data_dir: &Path,
    proof_binding_id: &str,
) -> anyhow::Result<PrincipalRecord> {
    if proof_binding_id.starts_with("proof:signin-wallet:") {
        return wallet_signin::principal(data_dir, proof_binding_id);
    }
    let view = PrincipalView::read(data_dir)?;
    let principal = view
        .by_proof_binding(proof_binding_id)
        .ok_or_else(|| anyhow!("proof binding not found"))?;
    refuse_named_quarantine(view.verified.state(), &principal.principal_id)?;
    Ok(principal.clone())
}

/// Passkey sessions are in the verified Auth snapshot, wallet sessions in a
/// store of their own. Only a wallet session depends on that store.
struct SessionGrantView {
    verified: VerifiedAuth,
    wallet_sessions: Vec<StoredAuthSession>,
}

impl SessionGrantView {
    /// For the decision about one session.
    fn read(data_dir: &Path, session_id: &str) -> anyhow::Result<Self> {
        let mut verified = verify_ready(data_dir)?;
        let wallet_sessions = if session_id.starts_with("auth:wallet:") {
            wallet_signin::sessions_beside(data_dir, &mut verified)
                .context("failed to read the wallet sign-in store")?
        } else {
            Vec::new()
        };
        Ok(Self {
            verified,
            wallet_sessions,
        })
    }

    /// Everybody who is signed in. A wallet store that cannot be read signs in
    /// nobody, and the passkey sessions count as before.
    fn read_all(data_dir: &Path) -> anyhow::Result<Self> {
        let mut verified = verify_ready(data_dir)?;
        let wallet_sessions =
            wallet_signin::sessions_beside(data_dir, &mut verified).unwrap_or_default();
        Ok(Self {
            verified,
            wallet_sessions,
        })
    }

    fn sessions(&self) -> impl Iterator<Item = &StoredAuthSession> {
        self.verified
            .state
            .sessions
            .iter()
            .chain(&self.wallet_sessions)
    }
}

/// Only a current Home owner can keep custody open. Wallet sign-in has
/// already checked its method against this same verified Auth snapshot.
/// Sign-in and person come from ONE reading: a Recovery Kit gives the owner another
/// person and another sign-in in one step, and between two readings nobody
/// would be there, so Home would lock in the middle of it.
#[cfg(unix)]
pub(crate) fn owner_session_remains(
    data_dir: &Path,
    within_idle: impl Fn(&StoredAuthSession, u64) -> bool,
) -> bool {
    let Ok(view) = SessionGrantView::read_all(data_dir) else {
        return false;
    };
    let now = now_ts();
    // Every page refuses a sign-in from more than a minute ahead of the clock.
    // Such a sign-in ends later than a new one could and keeps nothing open.
    let latest_end = now.saturating_add(AUTH_SESSION_TTL_SECS + 60);
    let state = view.verified.state();
    let live = |stored: &StoredAuthSession, wallet: bool| {
        let grant = &stored.grant;
        stored.revoked_at.is_none()
            && grant.expires_at > now
            && grant.expires_at <= latest_end
            && within_idle(stored, now)
            && grant.apps.iter().any(|app| app == "home")
            && quarantine_reason(state, &grant.principal_id).is_none()
            && state
                .principals
                .iter()
                .find(|person| {
                    person.principal_id == grant.principal_id
                        && (wallet || person.proof_binding_id == grant.proof_binding_id)
                        && person.kind == PrincipalKind::Human
                        && active_passkey(person)
                })
                .is_some_and(|person| person.retired_at.is_none() && is_admin(person))
    };
    now != 0
        && (state.sessions.iter().any(|s| live(s, false))
            || view.wallet_sessions.iter().any(|s| live(s, true)))
}

pub fn load_active_session_grant(
    data_dir: &Path,
    session_id: &str,
    now: u64,
) -> anyhow::Result<AuthSessionGrantV1> {
    let view = SessionGrantView::read(data_dir, session_id)?;
    let stored = view
        .sessions()
        .find(|stored| stored.grant.session_id == session_id)
        .ok_or_else(|| anyhow!("auth session not found"))?;
    if stored.revoked_at.is_some() || stored.grant.expires_at <= now {
        anyhow::bail!("auth session is not active");
    }
    refuse_named_quarantine(view.verified.state(), &stored.grant.principal_id)?;
    if stored
        .grant
        .proof_binding_id
        .starts_with("proof:signin-wallet:")
    {
        let owner = wallet_signin::principal(data_dir, &stored.grant.proof_binding_id)?;
        if owner.principal_id != stored.grant.principal_id {
            anyhow::bail!("wallet session account changed");
        }
    }
    Ok(stored.grant.clone())
}

/// Whether this stored sign-in counts now.
fn is_active(view: &SessionGrantView, dir: &Path, stored: &StoredAuthSession, now: u64) -> bool {
    let grant = &stored.grant;
    let by_wallet = grant.proof_binding_id.starts_with("proof:signin-wallet:");
    stored.revoked_at.is_none()
        && grant.expires_at > now
        && quarantine_reason(view.verified.state(), &grant.principal_id).is_none()
        && (!by_wallet
            || wallet_signin::principal(dir, &grant.proof_binding_id)
                .is_ok_and(|owner| owner.principal_id == grant.principal_id))
}

pub fn is_auth_session_active(data_dir: &Path, session_id: &str, now: u64) -> anyhow::Result<bool> {
    let view = SessionGrantView::read(data_dir, session_id)?;
    let mut named = (view.sessions()).filter(|stored| stored.grant.session_id == session_id);
    Ok(named.any(|stored| is_active(&view, data_dir, stored, now)))
}

/// What the sign-in record says of one sign-in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SignIn {
    ActiveUntil(u64),
    /// The person signed out in that window, or the sign-in ran out.
    Over,
    /// Somebody took it back.
    Gone,
}

/// Whether this person is signed in somewhere, and what became of each of
/// these sign-ins of theirs, by session and grant.
pub(crate) fn sign_ins(
    data_dir: &Path,
    principal_id: &str,
    asked: &[(String, String)],
    now: u64,
) -> anyhow::Result<(bool, Vec<SignIn>)> {
    let view = SessionGrantView::read_all(data_dir)?;
    let active: Vec<_> = view
        .sessions()
        .filter(|stored| stored.grant.principal_id == principal_id)
        .filter(|stored| is_active(&view, data_dir, stored, now))
        .map(|stored| &stored.grant)
        .collect();
    let audit = &view.verified.state().audit;
    let of = |(session, grant): &(String, String)| {
        let mut here = active.iter();
        if let Some(found) = here.find(|a| a.session_id == *session && a.grant_id == *grant) {
            return SignIn::ActiveUntil(found.expires_at);
        }
        let mut kept = view.sessions().filter(|s| s.grant.session_id == *session);
        let ran_out = kept.any(|s| s.revoked_at.is_none() && s.grant.expires_at <= now)
            || wallet_signin::ran_out(data_dir, session, now);
        let left = audit.iter().any(|row| {
            row.event_type == "auth.session.signed_out"
                && row.session_id.as_deref() == Some(session)
        });
        match ran_out || left {
            true => SignIn::Over,
            false => SignIn::Gone,
        }
    };
    Ok((!active.is_empty(), asked.iter().map(of).collect()))
}

/// Owner enrollment and recovery depend only on the verified Auth record.
pub(super) struct OwnerSetupView {
    verified: VerifiedAuth,
}

impl OwnerSetupView {
    pub(super) fn read(data_dir: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            verified: verify_ready(data_dir)?,
        })
    }

    /// Only a wrong code for a live record counts toward the failure limit.
    pub(super) fn refused_digest(
        &self,
        client: &OwnerRecoveryClient<'_>,
        now: u64,
    ) -> anyhow::Result<Option<[u8; 32]>> {
        let state = self.verified.state();
        let armed = state.owner_recovery.as_ref().ok_or(OwnerEnrollmentDenied)?;
        if armed.expires_at <= now {
            return enrollment_denied();
        }
        if require_owner_recovery(state, client, now).is_ok() {
            return Ok(None);
        }
        Ok(Some(armed.secret_digest))
    }

    fn pending(&self) -> bool {
        self.verified
            .state
            .owner_enrollment
            .as_ref()
            .is_some_and(|record| matches!(record.phase, OwnerEnrollmentPhase::Verified { .. }))
    }
}

pub(crate) fn owner_setup_pending(data_dir: &Path) -> anyhow::Result<bool> {
    Ok(OwnerSetupView::read(data_dir)?.pending())
}

pub(crate) fn confirmed_initial_profile_name(
    data_dir: &Path,
    grant: &AuthSessionGrantV1,
) -> anyhow::Result<Option<String>> {
    let view = SessionGrantView::read(data_dir, &grant.session_id)?;
    if !view.sessions().any(|s| {
        s.grant.grant_id == grant.grant_id
            && s.grant.session_id == grant.session_id
            && s.grant.principal_id == grant.principal_id
            && s.grant.proof_binding_id == grant.proof_binding_id
            && s.revoked_at.is_none()
            && s.grant.expires_at > now_ts()
    }) {
        return enrollment_denied();
    }
    let state = view.verified.state();
    let principal = state
        .principals
        .iter()
        .find(|p| {
            p.principal_id == grant.principal_id && p.proof_binding_id == grant.proof_binding_id
        })
        .ok_or(OwnerEnrollmentDenied)?;
    refuse_named_quarantine(state, &grant.principal_id)?;
    ensure_proof_binding_not_revoked(principal)?;
    Ok(principal.initial_profile_display_name.clone())
}

/// Root decisions use the verified principal store. A child Runtime can read
/// its parent's store, but the device identity always belongs to the Runtime.
struct PrincipalRootView<'a> {
    data_dir: &'a Path,
    auth_data_dir: &'a Path,
    principals: PrincipalView,
}

impl<'a> PrincipalRootView<'a> {
    fn read(data_dir: &'a Path) -> anyhow::Result<Self> {
        Self::read_from(data_dir, data_dir)
    }

    fn read_from(data_dir: &'a Path, auth_data_dir: &'a Path) -> anyhow::Result<Self> {
        Ok(Self {
            data_dir,
            auth_data_dir,
            principals: PrincipalView::read(auth_data_dir)?,
        })
    }

    fn record(&self, principal_id: &str) -> Option<&PrincipalRecord> {
        self.principals.by_id(principal_id)
    }

    fn refuse_quarantine(&self, principal_id: &str) -> anyhow::Result<()> {
        refuse_named_quarantine(self.principals.verified.state(), principal_id)
    }

    fn protection(
        &self,
        principal_id: &str,
        localhost_root: &str,
    ) -> anyhow::Result<Option<PrincipalRootProtectionV1>> {
        let verified = &self.principals.verified;
        authorize_principal_protection(verified.state(), principal_id)?;
        let Some(protection) = verified.protections().iter().find(|stored| {
            stored.principal_id == principal_id && stored.localhost_root == localhost_root
        }) else {
            // Agent protections live in the agent records file.
            return crate::agents::stored_protection(
                self.auth_data_dir,
                principal_id,
                localhost_root,
            );
        };
        validate_sign_in_file_protection(protection)?;
        ensure_users_ai_protection_owner(verified.state(), protection)?;
        Ok(Some(protection.clone()))
    }

    fn check_reassignment(
        self,
        proof_binding_id: &str,
        principal_id: &str,
        localhost_root: &str,
        data_key_id: &str,
    ) -> anyhow::Result<()> {
        let mut state = self.principals.verified.state;
        normalize_principal_records(&mut state);
        ensure_recovered_root_reassignable_in_state(
            &state,
            proof_binding_id,
            principal_id,
            localhost_root,
            data_key_id,
        )
    }

    fn stored_root(&self, principal_id: &str) -> anyhow::Result<Option<(String, PrincipalKind)>> {
        self.refuse_quarantine(principal_id)?;
        let Some(record) = self.record(principal_id) else {
            return Ok(None);
        };
        let root = match record.kind {
            PrincipalKind::Human if record.localhost_root.starts_with("localhost://Users/") => {
                record.localhost_root.clone()
            }
            PrincipalKind::Human => anyhow::bail!("stored human principal root is invalid"),
            PrincipalKind::Agent => principal_kind_localhost_root(principal_id, record.kind),
        };
        Ok(Some((root, record.kind)))
    }

    fn validate_object_binding(
        &self,
        principal_id: &str,
        localhost_root: &str,
        object_uri: &str,
    ) -> anyhow::Result<()> {
        self.refuse_quarantine(principal_id)?;
        if let Some(record) = self.record(principal_id) {
            if record.kind == PrincipalKind::Human {
                if !record.localhost_root.starts_with("localhost://Users/")
                    || localhost_root != record.localhost_root
                    || !object_uri_is_under_root(localhost_root, object_uri)
                {
                    anyhow::bail!("principal localhost root must be the stored human root");
                }
                return Ok(());
            }
            return validate_principal_root_object_binding_for_kind(
                principal_id,
                localhost_root,
                object_uri,
                record.kind,
            );
        }
        if !principal_id.starts_with("device:") {
            anyhow::bail!("principal has no stored record; its kind cannot be chosen");
        }
        let resolved = ResolvedPrincipalRoot::from_view(self, principal_id)?;
        if localhost_root != resolved.localhost_root()
            || !object_uri_is_under_root(localhost_root, object_uri)
        {
            anyhow::bail!("principal localhost root must be the verified device root");
        }
        Ok(())
    }

    /// The same for the run that protects plain files. The import of a Recovery
    /// Kit leaves the importer's own protection behind without a record. Its
    /// files go on under the address it names, as the check at a start reads it.
    fn validate_migration_binding(
        &self,
        principal_id: &str,
        localhost_root: &str,
        object_uri: &str,
    ) -> anyhow::Result<()> {
        let left_by_an_import = self.record(principal_id).is_none()
            && !principal_id.starts_with("device:")
            && localhost_root.starts_with("localhost://Users/")
            && object_uri_is_under_root(localhost_root, object_uri)
            && self.protection(principal_id, localhost_root)?.is_some();
        if left_by_an_import {
            return Ok(());
        }
        self.validate_object_binding(principal_id, localhost_root, object_uri)
    }
}

/// Hold parent activation off until the child has finished the operation.
/// Only the launch Runtime can create the lifecycle file.
pub(crate) fn guard_child_root(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<Option<LifecycleReader>> {
    let parent = crate::api::gateway::home_launch_auth_data_dir(data_dir);
    if parent == data_dir {
        return Ok(None);
    }
    let guard =
        share_principal_root_lifecycle(&parent, false).map_err(|_| ProtectedRecordKeptElsewhere)?;
    if principal_root_protected_elsewhere(&parent, principal_id, localhost_root) {
        return Err(ProtectedRecordKeptElsewhere.into());
    }
    Ok(Some(guard))
}

pub fn load_principal_root_protection(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<Option<PrincipalRootProtectionV1>> {
    PrincipalRootView::read(data_dir)?.protection(principal_id, localhost_root)
}

pub fn ensure_recovered_root_reassignable(
    data_dir: &Path,
    proof_binding_id: &str,
    recovered_principal_id: &str,
    recovered_localhost_root: &str,
    recovered_data_key_id: &str,
) -> anyhow::Result<()> {
    PrincipalRootView::read(data_dir)?.check_reassignment(
        proof_binding_id,
        recovered_principal_id,
        recovered_localhost_root,
        recovered_data_key_id,
    )
}

/// The root a principal owns. Human records retain their stored root, including
/// a migrated root; Agent records use the root of their minted kind (A5-S3).
/// A legacy record with no kind field reads as
/// Human. A missing record or unreadable state refuses.
pub(crate) fn principal_stored_localhost_root(
    data_dir: Option<&Path>,
    principal_id: &str,
) -> Result<String, String> {
    let data_dir = data_dir.ok_or("principal roots require a local runtime data directory")?;
    PrincipalRootView::read(data_dir)
        .and_then(|view| view.stored_root(principal_id))
        .map_err(|err| err.to_string())?
        .map(|(root, _)| root)
        .ok_or_else(|| {
            format!("principal '{principal_id}' has no stored record; its root cannot be chosen")
        })
}

impl ResolvedPrincipalRoot {
    /// Stored records take their stored kind and root. Without a record, only
    /// this Runtime's own device DID takes the device arm.
    pub(crate) fn resolve(
        data_dir: &Path,
        auth_data_dir: &Path,
        principal_id: &str,
    ) -> anyhow::Result<Self> {
        let view = PrincipalRootView::read_from(data_dir, auth_data_dir)?;
        Self::from_view(&view, principal_id)
    }

    fn from_view(view: &PrincipalRootView<'_>, principal_id: &str) -> anyhow::Result<Self> {
        if let Some((root, kind)) = view.stored_root(principal_id)? {
            return Ok(Self {
                principal_id: principal_id.to_string(),
                arm: RootArm::Local(root),
                kind: Some(kind),
                record_store: Some(view.auth_data_dir.to_path_buf()),
            });
        }
        let device =
            crate::collaboration_profile_authority::load_existing_device_did(view.data_dir)?;
        if let Some(did) =
            device.filter(|did| PrincipalId::device_did(did).as_str() == principal_id)
        {
            return Ok(Self {
                principal_id: principal_id.to_string(),
                arm: RootArm::Local(verified_device_localhost_root(&did)),
                kind: None,
                record_store: None,
            });
        }
        anyhow::bail!("principal '{principal_id}' has no stored record; its root cannot be chosen")
    }

    pub(super) fn refuse_if_quarantined(&self, data_dir: &Path) -> anyhow::Result<()> {
        PrincipalRootView::read(data_dir)?.refuse_quarantine(&self.principal_id)
    }
}

/// The stored record for `principal_id`, or None when none is stored.
pub(crate) fn stored_principal_record(
    data_dir: &Path,
    principal_id: &str,
) -> anyhow::Result<Option<PrincipalRecord>> {
    let view = PrincipalRootView::read(data_dir)?;
    Ok(view.record(principal_id).cloned())
}

#[cfg(all(test, unix))]
/// The kind the stored record for `principal_id` was minted with.
pub(super) fn stored_principal_kind(
    data_dir: &Path,
    principal_id: &str,
) -> anyhow::Result<PrincipalKind> {
    stored_principal_record(data_dir, principal_id)?
        .map(|principal| principal.kind)
        .ok_or_else(|| anyhow!("principal has no stored record; its kind cannot be chosen"))
}

/// Binds an object URI to its stored kind and root, or this Runtime's device.
pub(crate) fn validate_principal_root_object_binding_in_state(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
) -> anyhow::Result<()> {
    PrincipalRootView::read(data_dir)?.validate_object_binding(
        principal_id,
        localhost_root,
        object_uri,
    )
}

/// The binding for a plan, a journal or a cleanup of the run that protects
/// plain files. It opens nothing for a person.
pub(super) fn validate_migration_object_binding_in_state(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    object_uri: &str,
) -> anyhow::Result<()> {
    PrincipalRootView::read(data_dir)?.validate_migration_binding(
        principal_id,
        localhost_root,
        object_uri,
    )
}

/// Retained rows and their boundary from one verified read.
pub(crate) struct AuditChainView {
    verified: VerifiedAuth,
}

impl AuditChainView {
    pub(crate) fn read(data_dir: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            verified: verify_ready(data_dir)?,
        })
    }

    pub(crate) fn rows(&self) -> &[RuntimeAuditEventV1] {
        &self.verified.state.audit
    }

    pub(crate) fn into_rows(self) -> Vec<RuntimeAuditEventV1> {
        self.verified.state.audit
    }

    /// Resolve a failed stop's actor from the same snapshot as the chain.
    pub(crate) fn stop_principal(&self, id: &str) -> Option<&PrincipalRecord> {
        self.verified
            .state
            .principals
            .iter()
            .find(|principal| principal.principal_id == id)
    }

    pub(crate) fn chain_rolled_off(&self, at: u64) -> bool {
        row_rolled_off(self.verified.state(), at)
    }

    pub(crate) fn landed(
        &self,
        at: u64,
        matches: impl FnMut(&RuntimeAuditEventV1) -> bool,
    ) -> bool {
        self.rows().iter().any(matches) || self.chain_rolled_off(at)
    }
}

// With an anchor, only a strictly older retained event proves coverage.
fn row_rolled_off(state: &AuthState, at: u64) -> bool {
    let oldest = state.audit.first().map(|event| event.occurred_at);
    !(state.audit_chain_anchor.is_none() || oldest.is_some_and(|oldest| oldest < at))
}

#[cfg(unix)]
pub(crate) use elastos_runtime::provider::bridge::LifecycleReader;
#[cfg(not(unix))]
pub(crate) type LifecycleReader = FileLock;

/// Only the parent creates its lock. Both readers and activation try the
/// validated inode once (0 ms), after the local object mutex if held.
#[cfg(unix)]
pub(crate) fn share_principal_root_lifecycle(
    dir: &Path,
    create: bool,
) -> anyhow::Result<LifecycleReader> {
    lock_principal_root_lifecycle_file(dir, create, LifecycleReader::try_shared)
}

#[cfg(not(unix))]
pub(crate) fn share_principal_root_lifecycle(_: &Path, _: bool) -> anyhow::Result<LifecycleReader> {
    Err(unsupported_on_this_platform())
}

/// Library did not finish reading in time.
#[derive(Debug)]
struct StillReading;

impl std::fmt::Display for StillReading {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(say!("server.library_is_still_reading_your_files_try_again"))
    }
}

impl std::error::Error for StillReading {}

/// How long a Recovery Kit or a new Profile waits for Library.
pub(crate) const READERS_TAKE_AT_MOST: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether the lifecycle lock was not free, and nothing else is wrong.
fn readers_are_there(error: &anyhow::Error) -> bool {
    (error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>()))
    .any(|cause| cause.kind() == ErrorKind::WouldBlock)
}

/// The lifecycle lock alone. A request of the file helper shares it until the
/// helper has answered, so this waits for those, and not for ever. The object
/// mutex comes after it: nobody waits for this lock while they hold that one.
pub(crate) fn lock_lifecycle_after_readers(
    data_dir: &Path,
    at_most: std::time::Duration,
) -> anyhow::Result<FileLock> {
    #[cfg(test)]
    let at_most = after_readers_test::limit(data_dir).unwrap_or(at_most);
    let deadline = std::time::Instant::now() + at_most;
    loop {
        match super::lock_principal_root_lifecycle(data_dir) {
            Err(error) if readers_are_there(&error) => {}
            answer => return answer,
        }
        #[cfg(test)]
        after_readers_test::waits(data_dir);
        if std::time::Instant::now() >= deadline {
            return Err(StillReading.into());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Tells a test when something waits for the readers of its Home.
#[cfg(test)]
pub(crate) mod after_readers_test {
    use std::{collections::HashMap, path::Path, path::PathBuf, sync::LazyLock, sync::Mutex};
    use tokio::sync::mpsc::UnboundedSender;

    type Watched = (Option<std::time::Duration>, UnboundedSender<()>);
    static WATCHED: LazyLock<Mutex<HashMap<PathBuf, Watched>>> = LazyLock::new(Default::default);
    type Act = Box<dyn FnOnce() + Send>;
    static BEFORE_PROTECTION: LazyLock<Mutex<HashMap<PathBuf, Act>>> =
        LazyLock::new(Default::default);

    #[cfg(unix)]
    pub(crate) fn watch(
        data_dir: &Path,
        limit: Option<std::time::Duration>,
    ) -> tokio::sync::mpsc::UnboundedReceiver<()> {
        let (tell, told) = tokio::sync::mpsc::unbounded_channel();
        let mut watched = WATCHED.lock().unwrap();
        watched.insert(data_dir.to_owned(), (limit, tell));
        told
    }
    pub(super) fn limit(data_dir: &Path) -> Option<std::time::Duration> {
        WATCHED.lock().unwrap().get(data_dir)?.0
    }
    pub(super) fn waits(data_dir: &Path) {
        if let Some((_, tell)) = WATCHED.lock().unwrap().get(data_dir) {
            let _ = tell.send(());
        }
    }

    /// What happens once the files are counted, just before their protection
    /// starts.
    #[cfg(unix)]
    pub(crate) fn before_protection(data_dir: &Path, act: impl FnOnce() + Send + 'static) {
        let mut acts = BEFORE_PROTECTION.lock().unwrap();
        acts.insert(data_dir.to_owned(), Box::new(act));
    }
    pub(crate) fn protection_starts(data_dir: &Path) {
        let act = BEFORE_PROTECTION.lock().unwrap().remove(data_dir);
        if let Some(act) = act {
            act();
        }
    }
}

/// Protection for a test that has nobody to wait for.
#[cfg(all(test, unix))]
pub(crate) fn begin_declarative_principal_root_protection_activation_migrating_plaintext(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    inventory: &[super::PrincipalRootProtectedObjectDeclarationV1],
) -> anyhow::Result<super::PrincipalRootProtectionActivationWithPlaintext> {
    let lifecycle = super::lock_principal_root_lifecycle(data_dir)?;
    super::begin_principal_root_protection_activation_alone(
        lifecycle,
        data_dir,
        principal_id,
        localhost_root,
        inventory,
    )
}

#[cfg(all(test, not(unix)))]
#[test]
fn non_unix_admission_refuses_before_creating_a_lock() {
    let home = tempfile::tempdir().unwrap();
    for create in [true, false] {
        let error = share_principal_root_lifecycle(home.path(), create)
            .err()
            .expect("unsupported lifecycle must refuse");
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::Unsupported
        );
    }
    assert_eq!(home.path().read_dir().unwrap().count(), 0);
}

fn with_verified_snapshot<T>(
    data_dir: &Path,
    body: impl FnOnce(&VerifiedAuth) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let _object_guard = super::principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    let _lifecycle = share_principal_root_lifecycle(data_dir, true)?;
    super::require_no_principal_root_migration_journal(data_dir)?;
    let verified = verify_ready(data_dir)?;
    body(&verified)
}

pub(super) fn declared_principal_roots_ready(
    data_dir: &Path,
    declarations: &[PrincipalRootUpgradeDeclarationV1],
) -> anyhow::Result<Vec<String>> {
    with_verified_snapshot(data_dir, |verified| {
        readiness_from_snapshot(data_dir, declarations, verified)
    })
}

pub(crate) fn configured_principal_roots_ready(
    data_dir: &Path,
    declarations_from: impl FnOnce(
        &[PrincipalRootProtectionV1],
    ) -> anyhow::Result<Vec<PrincipalRootUpgradeDeclarationV1>>,
) -> anyhow::Result<Vec<String>> {
    #[cfg(unix)]
    if protection_waits_for_unlock(data_dir)? {
        // The sign-in records are still checked in full.
        verify_ready(data_dir)?;
        return Ok(vec![what_unlock_protects(data_dir).into()]);
    }
    with_verified_snapshot(data_dir, |verified| {
        let declarations = declarations_from(verified.protections())?;
        let notices = readiness_from_snapshot(data_dir, &declarations, verified)?;
        // Every file has its protection, however the last run ended.
        note_protection_finished(data_dir)?;
        Ok(notices)
    })
}

/// The same question before an update activates anything. An update that is
/// refused must leave every file as it was, so this reads and writes nothing:
/// not the checkpoint of the sign-in records, and no lock file.
pub(crate) fn configured_principal_roots_allow_update(
    data_dir: &Path,
    declarations_from: impl FnOnce(
        &[PrincipalRootProtectionV1],
    ) -> anyhow::Result<Vec<PrincipalRootUpgradeDeclarationV1>>,
) -> anyhow::Result<Vec<String>> {
    let _object_guard = super::principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    // Without the lock file nobody has ever changed these files.
    let _lifecycle = match share_principal_root_lifecycle(data_dir, false) {
        Ok(held) => Some(held),
        Err(error) if is_missing(&error) => None,
        Err(error) => return Err(error),
    };
    super::require_no_principal_root_migration_journal(data_dir)?;
    let (_as_saved, verified) = AsSaved::hold(data_dir)?;
    let declarations = declarations_from(verified.protections())?;
    readiness_from_snapshot(data_dir, &declarations, &verified)
}

/// Home compares these two files at every start, so one of them alone from a
/// backup does not open.
pub(super) const PUT_BACK_BOTH: &str = "auth-state.json and audit-chain-required.json in ElastOS/System/Auth belong together. From a backup, put both back from the same copy";

/// What a person reads who put saved files into a Home before it had an owner.
pub(crate) const USERS_FOLDER_IS_FILLED: &str =
    say!("server.this_home_has_no_owner_yet_but_there_is");

/// A Home without an owner has nothing in its Users folder.
pub(super) fn require_empty_users_folder(data_dir: &Path) -> anyhow::Result<()> {
    let users = rooted_localhost_fs_path(data_dir, "Users").ok_or(OwnerEnrollmentDenied)?;
    let first = match std::fs::read_dir(users) {
        Ok(mut entries) => entries.next().transpose()?,
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    match first {
        Some(_) => Err(anyhow::Error::from(OwnerEnrollmentDenied).context(USERS_FOLDER_IS_FILLED)),
        None => Ok(()),
    }
}

/// The program that a person can run again. Home itself can run from a private
/// copy that is gone when Home ends.
pub(super) fn lasting_program(data_dir: &Path) -> PathBuf {
    crate::update_controller::rollback_binary(data_dir)
        .filter(|installed| installed.is_file())
        .or_else(|| std::env::current_exe().ok())
        .unwrap_or_else(|| "elastos".into())
}

fn is_missing(error: &anyhow::Error) -> bool {
    (error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>()))
    .any(|cause| cause.kind() == ErrorKind::NotFound)
}

#[cfg(any(unix, test))]
pub(crate) struct ArchiveKeyState {
    pub(crate) locked: bool,
}

/// The strict check, for whoever opens protected files: it reads the sign-in
/// records and writes their checkpoint. Do not join it with
/// [`locked_for_an_update`], which must write nothing.
#[cfg(unix)]
pub(crate) fn archive_key_state(data_dir: &Path) -> anyhow::Result<ArchiveKeyState> {
    use crate::home_key_custody::HomeKeyState;
    Ok(ArchiveKeyState {
        locked: matches!(
            crate::HomeKeyVault::inspect(data_dir)?,
            HomeKeyState::LockedWrapped(_)
        ),
    })
}

#[cfg(unix)]
pub(crate) const KEY_BROKEN: &str = say!("server.home_cannot_use_its_wrapped_key_file_elastos");

/// The light question of an update and of Undo: is a passphrase set, and is Home
/// closed? A broken file, a link or loose rights in the key's place is neither
/// yes nor no, and the update refuses. It looks at the files and writes nothing,
/// because an update that is refused or taken back must leave every file as it
/// was. Do not join it with [`archive_key_state`], which writes a checkpoint.
#[cfg(unix)]
pub(crate) fn locked_for_an_update(data_dir: &Path) -> anyhow::Result<bool> {
    use crate::home_key_custody::WrappedHomeKeyEnvelopeV1;
    if !crate::wallet_key_custody::passphrase_set(data_dir) {
        anyhow::ensure!(
            !crate::wallet_key_custody::only_wrapped(data_dir),
            crate::auth::archive_custody::KEY_LOST
        );
        return Ok(false);
    }
    let path = super::recovery_archive_key_path(data_dir)?.with_extension("key.enc");
    let sound = WrappedHomeKeyEnvelopeV1::read(&path, "recovery-archive")
        .and_then(|key| key.validate_structure());
    if let Err(error) = sound {
        tracing::warn!(%error, "the wrapped Home key is not usable");
        return Err(anyhow!(KEY_BROKEN));
    }
    Ok(!crate::HomeKeyVault::is_unlocked(data_dir))
}

/// Every file below a folder with its bytes.
#[cfg(all(test, unix))]
fn files_below(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(files_below(&path));
        } else {
            files.insert(path.clone(), std::fs::read(&path).unwrap());
        }
    }
    files
}

#[cfg(all(test, unix))]
#[test]
fn the_update_question_writes_nothing_even_beside_damaged_records() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    assert!(!locked_for_an_update(dir).unwrap());
    assert!(files_below(dir).is_empty() && std::fs::read_dir(dir).unwrap().next().is_none());
    crate::auth::archive_custody::unlock_fixture(dir);
    assert!(!locked_for_an_update(dir).unwrap());
    crate::HomeKeyVault::lock(dir);
    let records = super::auth_state_path(dir).unwrap();
    std::fs::write(&records, b"damaged").unwrap();
    let before = files_below(dir);
    assert!(locked_for_an_update(dir).unwrap());
    assert_eq!(files_below(dir), before);
}

#[cfg(all(test, unix))]
#[test]
fn an_update_refuses_beside_a_broken_wrapped_key() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    crate::auth::archive_custody::unlock_fixture(dir);
    crate::HomeKeyVault::lock(dir);
    let key = super::recovery_archive_key_path(dir)
        .unwrap()
        .with_extension("key.enc");
    let sound = std::fs::read(&key).unwrap();
    let mode = |mode| std::fs::set_permissions(&key, std::fs::Permissions::from_mode(mode));
    let refused = |what: &str| {
        let before = files_below(dir);
        let error = locked_for_an_update(dir).expect_err(what);
        assert_eq!(error.to_string(), KEY_BROKEN, "{what}");
        assert_eq!(files_below(dir), before, "{what}");
    };
    for (what, bytes) in [("empty", &b""[..]), ("cut", &sound[..sound.len() / 2])] {
        std::fs::write(&key, bytes).unwrap();
        refused(what);
    }
    std::fs::write(&key, &sound).unwrap();
    mode(0o644).unwrap();
    refused("loose rights");
    mode(0o600).unwrap();
    assert!(locked_for_an_update(dir).unwrap());
    let aside = key.with_extension("aside");
    std::fs::rename(&key, &aside).unwrap();
    std::os::unix::fs::symlink(&aside, &key).unwrap();
    refused("a link");
}

/// The installer asks before it replaces Runtime, also for a Home without any
/// protected folder: the step after the replacement would stop at this key.
#[cfg(all(test, unix))]
#[test]
fn the_installer_stops_before_it_replaces_anything_beside_a_broken_wrapped_key() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    crate::auth::archive_custody::unlock_fixture(dir);
    crate::HomeKeyVault::lock(dir);
    let ask = || protection_can_finish(dir, |_| Ok(Vec::new()));
    ask().unwrap();
    let key = super::recovery_archive_key_path(dir)
        .unwrap()
        .with_extension("key.enc");
    std::fs::write(&key, b"").unwrap();
    assert_eq!(ask().unwrap_err().to_string(), KEY_BROKEN);
}

#[cfg(all(test, not(unix)))]
pub(crate) fn archive_key_state(_: &Path) -> anyhow::Result<ArchiveKeyState> {
    Err(unsupported_on_this_platform())
}

#[cfg(not(unix))]
fn readiness_scan_mode(_: &Path) -> anyhow::Result<PrincipalRootScanMode> {
    Err(unsupported_on_this_platform())
}

/// Validate the Home key once per snapshot, including Homes with no objects.
/// Only startup readiness can defer opening a root's recovery archive.
#[cfg(unix)]
fn readiness_scan_mode(data_dir: &Path) -> anyhow::Result<PrincipalRootScanMode> {
    use crate::home_key_custody::HomeKeyState;
    match crate::HomeKeyVault::inspect(data_dir)? {
        HomeKeyState::FreshUninitialized => Ok(PrincipalRootScanMode::Readiness),
        HomeKeyState::LockedWrapped(_) => {
            anyhow::ensure!(
                crate::home_key_custody::passphrase_unlock_compiled(),
                crate::home_key_custody::PASSPHRASE_UNLOCK_DISABLED
            );
            Ok(PrincipalRootScanMode::LockedReadiness)
        }
        HomeKeyState::Unlocked(_) | HomeKeyState::NoPassphrase(_) | HomeKeyState::Kept { .. } => {
            Ok(PrincipalRootScanMode::Readiness)
        }
    }
}

/// The command that protects old files needs the key, which a locked Home has not.
#[cfg(unix)]
pub(crate) fn explain_locked_home(error: anyhow::Error) -> anyhow::Error {
    if error.is::<super::PrincipalRootMigrationRequiredV1>() {
        return anyhow!(say!(
            "server.this_home_is_locked_and_some_of_its_files_are_2"
        ));
    }
    error
}

/// What an update or an Undo still has to protect. Either can run from a
/// terminal, in a process of its own that has no passphrase. Files that are all
/// protected already need no key, so a locked Home goes on when nothing is left
/// to do. The question whether it is locked writes nothing.
pub(super) fn roots_to_protect(
    data_dir: &Path,
    declarations: &[PrincipalRootUpgradeDeclarationV1],
) -> anyhow::Result<(Vec<String>, Vec<PrincipalRootMigrationPlanV1>)> {
    let mut mode = PrincipalRootScanMode::Plan;
    #[cfg(unix)]
    if locked_for_an_update(data_dir)? {
        mode = PrincipalRootScanMode::LockedReadiness;
    }
    let preflight = super::preflight_declared_principal_root_upgrade(data_dir, declarations, mode)?;
    #[cfg(unix)]
    if mode == PrincipalRootScanMode::LockedReadiness {
        if let Some(unencrypted) = preflight.unencrypted {
            return Err(explain_locked_home(unencrypted.into()));
        }
    }
    let notices = preflight.notices.iter().map(ToString::to_string).collect();
    Ok((notices, preflight.plans))
}

/// What the owner of a Home with a passphrase reads after such a stop.
#[cfg(unix)]
pub(crate) const FINISHES_ON_UNLOCK: &str =
    say!("server.home_was_stopped_while_it_protected_some_of");

/// What the owner reads when files wait that somebody put into a folder.
#[cfg(unix)]
pub(crate) const PROTECTS_ON_UNLOCK: &str =
    say!("server.some_files_in_your_folders_are_not_protected");

/// What stands in the note when no run was stopped.
#[cfg(unix)]
const PUT_THERE_BY_HAND: &[u8] = b"put there by hand";

/// The one sentence that is true while the protection waits for the unlock.
#[cfg(unix)]
pub(crate) fn what_unlock_protects(data_dir: &Path) -> &'static str {
    let note = protection_note::path(data_dir).and_then(|path| Ok(std::fs::read(path)?));
    if note.is_ok_and(|note| note == PUT_THERE_BY_HAND) {
        PROTECTS_ON_UNLOCK
    } else {
        FINISHES_ON_UNLOCK
    }
}

/// A Home with a passphrase has no key when it starts, so it cannot protect a
/// file that somebody put into a person's folder. This notes that such files
/// wait: Home then starts locked, and the unlock protects them. It holds for the
/// folders that a person sees and for what one run can protect. Any other file
/// is named with what to do, and the check goes on refusing.
#[cfg(unix)]
pub(crate) fn plain_files_wait_for_unlock(
    data_dir: &Path,
    declarations_from: impl FnOnce(
        &[PrincipalRootProtectionV1],
    ) -> anyhow::Result<Vec<PrincipalRootUpgradeDeclarationV1>>,
) -> anyhow::Result<()> {
    with_verified_snapshot(data_dir, |verified| {
        let (mut roots, mut kept_by_home) = (0, Vec::new());
        for declaration in declarations_from(verified.protections())? {
            let root = &declaration.localhost_root;
            let protection = verified.protections().iter().find(|stored| {
                stored.principal_id == declaration.principal_id && stored.localhost_root == *root
            });
            let scan = |mode| {
                scan_principal_root_with_protection(
                    data_dir,
                    &declaration.principal_id,
                    root,
                    &declaration.inventory,
                    protection,
                    mode,
                )
            };
            // The run's limits are asked before the key that is not here yet.
            if let Err(error) = scan(PrincipalRootScanMode::Plan) {
                if !error.is::<crate::home_key_custody::HomeLockedError>() {
                    return Err(error);
                }
            }
            let mut found = scan(PrincipalRootScanMode::LockedReadiness)?;
            take_empty_files(data_dir, &mut found);
            roots += usize::from(!found.plaintext.is_empty());
            kept_by_home.extend(
                (found.plaintext.iter())
                    .map(|uri| super::principal_root_home_relative_path(root, uri))
                    .filter(|path| path.starts_with('.')),
            );
        }
        anyhow::ensure!(
            kept_by_home.is_empty(),
            say!("server.kept_by_home_file_s_that_home_and_its_apps"),
            kept_by_home = kept_by_home.len(),
            kept_by_home_2 = kept_by_home[..kept_by_home.len().min(3)].join(", ")
        );
        super::require_principal_root_migration_capacity(data_dir, roots)?;
        super::atomic_write(&protection_note::path(data_dir)?, PUT_THERE_BY_HAND)
    })
}

/// The note, or the journal of a run that stopped before there was a note. This
/// takes no lock, so a caller may hold the one of the key folder.
#[cfg(unix)]
pub(crate) fn protection_was_stopped(data_dir: &Path) -> anyhow::Result<bool> {
    let journal = super::principal_root_migration_journal_path(data_dir)?;
    for path in [protection_note::path(data_dir)?, journal] {
        match path.symlink_metadata() {
            Ok(file) if file.is_file() => return Ok(true),
            Ok(_) => anyhow::bail!("the record of a protection run is not a regular file"),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(false)
}

/// A locked Home gives nothing away, so it may start and wait for its key. A
/// Home without a passphrase has its key and is told to finish at once.
#[cfg(unix)]
pub(crate) fn protection_waits_for_unlock(data_dir: &Path) -> anyhow::Result<bool> {
    Ok(protection_was_stopped(data_dir)?
        && readiness_scan_mode(data_dir)? == PrincipalRootScanMode::LockedReadiness)
}

/// Runs with the opened key, before Home counts as unlocked. It takes back or
/// keeps what a stopped run left and then protects every file that still needs
/// it. The note goes last, so a stop at any step starts this again. `go_on`
/// answers with an error when the person no longer waits; one root's run, once
/// begun, is still finished.
#[cfg(unix)]
pub(crate) fn finish_stopped_protection(
    data_dir: &Path,
    go_on: &dyn Fn() -> anyhow::Result<()>,
    declarations_from: impl FnOnce(
        &[PrincipalRootProtectionV1],
    ) -> anyhow::Result<Vec<PrincipalRootUpgradeDeclarationV1>>,
) -> anyhow::Result<()> {
    if !protection_was_stopped(data_dir)? {
        return Ok(());
    }
    let _object_guard = super::principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    let _lifecycle = super::lock_principal_root_lifecycle(data_dir)?;
    go_on()?;
    note_protection_started(data_dir)?;
    go_on()?;
    super::recover_principal_root_migration_journal(data_dir)?;
    let verified = verify_ready(data_dir)?;
    let declarations = declarations_from(verified.protections())?;
    let plans = preflight_declared_principal_root_upgrade_with_state(
        data_dir,
        &declarations,
        PrincipalRootScanMode::Plan,
        verified.state(),
    )?
    .plans;
    if !plans.is_empty() {
        super::require_principal_root_migration_capacity(data_dir, plans.len())?;
        let backups = data_dir.join("backups");
        go_on()?;
        super::ensure_safe_backup_parent(&backups)?;
        let backup = backups.join(format!(
            "principal-root-upgrade-{}-{:016x}",
            super::now_ts(),
            rand::random::<u64>()
        ));
        super::create_owner_only_dir(&backup)?;
        for (index, plan) in plans.iter().enumerate() {
            let digest = super::sha256_label(&serde_json::to_vec_pretty(plan)?);
            let folder = backup.join(format!("root-{index:03}"));
            go_on()?;
            super::migrate_principal_root_objects_plan_locked(data_dir, plan, &digest, &folder)?;
        }
    }
    go_on()?;
    note_protection_finished(data_dir)
}

/// Whether an installer that replaces Runtime now can protect older files
/// afterwards. A protection run that was interrupted is finished or taken back
/// first: Home does not start beside it, and the installer would stop at it.
/// Everything else is only read, so a refusal leaves every file as it was.
#[cfg(unix)]
pub(crate) fn protection_can_finish(
    data_dir: &Path,
    declarations_from: impl FnOnce(
        &[PrincipalRootProtectionV1],
    ) -> anyhow::Result<Vec<PrincipalRootUpgradeDeclarationV1>>,
) -> anyhow::Result<()> {
    if super::principal_root_migration_journal_path(data_dir)?
        .symlink_metadata()
        .is_ok()
    {
        // This process has no passphrase; the Home that is installed finishes.
        anyhow::ensure!(!locked_for_an_update(data_dir)?, FINISHES_ON_UNLOCK);
        let _host = crate::host_lock::acquire_host_process_lock(
            data_dir,
            "principal-root-upgrade",
            "offline",
        )?;
        let _object_guard = super::principal_root_object_mutation_lock(data_dir)
            .lock()
            .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
        let _lifecycle = super::lock_principal_root_lifecycle(data_dir)?;
        super::recover_principal_root_migration_journal(data_dir)?;
    }
    let _object_guard = super::principal_root_object_mutation_lock(data_dir)
        .lock()
        .map_err(|_| anyhow!("principal-root object mutation lock poisoned"))?;
    let _lifecycle = match share_principal_root_lifecycle(data_dir, false) {
        Ok(held) => Some(held),
        Err(error) if is_missing(&error) => None,
        Err(error) => return Err(error),
    };
    let (_as_saved, verified) = AsSaved::hold(data_dir)?;
    let declarations = declarations_from(verified.protections())?;
    // A broken key file stops the later step also where nothing is protected.
    let mode = if locked_for_an_update(data_dir)? {
        PrincipalRootScanMode::LockedReadiness
    } else {
        PrincipalRootScanMode::Plan
    };
    if declarations.is_empty() {
        return Ok(());
    }
    let preflight = preflight_declared_principal_root_upgrade_with_state(
        data_dir,
        &declarations,
        mode,
        verified.state(),
    )?;
    if let Some(unencrypted) = preflight.unencrypted {
        return Err(explain_locked_home(unencrypted.into()));
    }
    let retained = match std::fs::read_dir(super::principal_root_migration_cleanup_dir(data_dir)?) {
        Ok(entries) => entries
            .take(super::MAX_MIGRATION_CLEANUP_RECORDS + 1)
            .try_fold(0usize, |count, entry| entry.map(|_| count + 1))?,
        Err(error) if error.kind() == ErrorKind::NotFound => 0,
        Err(error) => return Err(error).context("failed to read the kept protection runs"),
    };
    if !preflight.plans.is_empty()
        && retained + preflight.plans.len() > super::MAX_MIGRATION_CLEANUP_RECORDS
    {
        return Err(super::MigrationCleanupCapacityReached.into());
    }
    Ok(())
}

fn readiness_from_snapshot(
    data_dir: &Path,
    declarations: &[PrincipalRootUpgradeDeclarationV1],
    verified: &VerifiedAuth,
) -> anyhow::Result<Vec<String>> {
    let preflight = preflight_declared_principal_root_upgrade_with_state(
        data_dir,
        declarations,
        readiness_scan_mode(data_dir)?,
        verified.state(),
    )?;
    if let Some(unencrypted) = preflight.unencrypted {
        return Err(unencrypted.into());
    }
    Ok(preflight.notices.iter().map(ToString::to_string).collect())
}

pub(super) fn recovery_kit_archive(
    protection: &PrincipalRootProtectionV1,
) -> anyhow::Result<&PrincipalRootRecoveryArchiveV1> {
    protection
        .protectors
        .iter()
        .find(|protector| protector.kind == PrincipalRootProtectorKind::RecoveryKit)
        .and_then(|protector| protector.archive.as_ref())
        .ok_or_else(|| anyhow!("principal-root protection has no recoverable data key archive"))
}

pub(super) fn scan_principal_root_with_protection(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    inventory: &[PrincipalRootProtectedObjectDeclarationV1],
    protection: Option<&PrincipalRootProtectionV1>,
    mode: PrincipalRootScanMode,
) -> anyhow::Result<PrincipalRootScan> {
    let declared_kind = match protection {
        Some(stored) if stored_principal_record(data_dir, principal_id)?.is_none() => {
            if stored.principal_id != principal_id
                || stored.localhost_root != localhost_root
                || !stored.localhost_root.starts_with("localhost://Users/")
            {
                anyhow::bail!(
                    "record-less stored protection requires its own localhost://Users/ root"
                );
            }
            Some(PrincipalKind::Human)
        }
        _ => None,
    };
    let scan = scan_declared_principal_root_objects(
        data_dir,
        principal_id,
        localhost_root,
        inventory,
        protection.map(|protection| protection.data_key_id.as_str()),
        mode,
        declared_kind,
    )?;
    if let Some(protection) = protection.filter(|_| scan.encrypted > 0) {
        #[cfg(unix)]
        if mode == PrincipalRootScanMode::LockedReadiness {
            anyhow::ensure!(
                protection.crypto.cipher == DEFAULT_PRINCIPAL_ROOT_CIPHER,
                "unsupported principal-root cipher"
            );
            let archive = recovery_kit_archive(protection)?;
            anyhow::ensure!(
                archive.cipher == DEFAULT_PRINCIPAL_ROOT_CIPHER,
                "unsupported recovery kit archive cipher"
            );
            anyhow::ensure!(
                b64_url_decode(&archive.nonce)?.len() == 12
                    && b64_url_decode(&archive.encrypted_recovery_kit)?.len() > 16,
                "invalid recovery kit archive"
            );
            return Ok(scan);
        }
        principal_root_data_key_from_protection(data_dir, protection)?;
    }
    Ok(scan)
}

/// A stop during a write can leave an empty file. It holds nothing that needs
/// protection, so a start names it and goes on. An upgrade still seals it.
fn name_empty_files(data_dir: &Path, root: &str, scan: &mut super::PrincipalRootScan) {
    for uri in take_empty_files(data_dir, scan) {
        let damage = super::PrincipalRootObjectDamage::Empty;
        let notice = super::PrincipalRootObjectNotice::new(data_dir, root, &uri, damage);
        scan.notices.push(notice);
    }
}

pub(super) fn take_empty_files(
    data_dir: &Path,
    scan: &mut super::PrincipalRootScan,
) -> Vec<String> {
    let (empty, other) = std::mem::take(&mut scan.plaintext)
        .into_iter()
        .partition(|uri| {
            super::rooted_localhost_fs_path(data_dir, uri)
                .and_then(|path| held_path::look(&path).ok())
                .is_some_and(|found| found == (NameKind::File, 0))
        });
    scan.plaintext = other;
    empty
}

pub(super) fn preflight_declared_principal_root_upgrade_with_state(
    data_dir: &Path,
    declarations: &[PrincipalRootUpgradeDeclarationV1],
    mode: PrincipalRootScanMode,
    state: &AuthState,
) -> anyhow::Result<super::PrincipalRootUpgradePreflight> {
    let mut protections = std::collections::BTreeMap::new();
    for protection in &state.principal_root_protections {
        super::validate_sign_in_file_protection(protection)?;
        let key = (
            protection.principal_id.clone(),
            protection.localhost_root.clone(),
        );
        if protections.insert(key, protection.clone()).is_some() {
            anyhow::bail!("configured principal-root protections contain a duplicate binding");
        }
    }
    let mut declared = std::collections::BTreeMap::new();
    for declaration in declarations {
        let key = (
            declaration.principal_id.clone(),
            declaration.localhost_root.clone(),
        );
        if declared.insert(key, declaration).is_some() {
            anyhow::bail!("principal-root upgrade declarations contain a duplicate binding");
        }
    }
    if protections.keys().ne(declared.keys()) {
        anyhow::bail!(
            "principal-root upgrade declarations must exactly match configured protections"
        );
    }

    let mut preflight = super::PrincipalRootUpgradePreflight::default();
    for (key, protection) in protections {
        let declaration = declared
            .get(&key)
            .ok_or_else(|| anyhow!("principal-root upgrade declaration disappeared"))?;
        let mut scan = scan_principal_root_with_protection(
            data_dir,
            &declaration.principal_id,
            &declaration.localhost_root,
            &declaration.inventory,
            Some(&protection),
            mode,
        )?;
        if mode != PrincipalRootScanMode::Plan {
            name_empty_files(data_dir, &declaration.localhost_root, &mut scan);
        }
        preflight.notices.extend(scan.notices);
        if !scan.selections.is_empty() {
            let plan = PrincipalRootMigrationPlanV1 {
                schema: PRINCIPAL_ROOT_MIGRATION_PLAN_SCHEMA.to_string(),
                principal_id: declaration.principal_id.clone(),
                localhost_root: declaration.localhost_root.clone(),
                objects: scan.selections,
            };
            super::validate_principal_root_migration_plan(data_dir, &plan)?;
            preflight.plans.push(plan);
        }
        if preflight.unencrypted.is_none() {
            preflight.unencrypted = super::principal_root_migration_required(
                data_dir,
                &declaration.principal_id,
                &declaration.localhost_root,
                &scan.plaintext,
            )
            .filter(|_| mode != PrincipalRootScanMode::Plan);
        }
    }
    Ok(preflight)
}

/// Open the archive key that already seals a recovery kit. Never creates one.
pub(crate) fn load_existing_recovery_archive_key(
    dir: &Path,
) -> anyhow::Result<crate::home_key_custody::SecretKey32> {
    super::archive_custody::load_existing_recovery_archive_key(dir)
}

#[cfg(test)]
#[test]
fn recovery_kit_from_archive_loads_archive_key_on_every_target() {
    let home = tempfile::tempdir().unwrap();
    let error = load_existing_recovery_archive_key(home.path()).unwrap_err();
    assert!(
        error.is::<crate::home_key_custody::HomeLockedError>()
            || error.to_string().contains("unsupported")
            || error.to_string().contains("Home key custody"),
        "{error}"
    );
}

/// Home still refuses one of the two files without the other, and names both.
#[cfg(all(test, unix))]
#[test]
fn a_sign_in_file_from_a_backup_names_the_file_that_belongs_to_it() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    let files = [
        auth_state_path(dir).unwrap(),
        super::audit_chain_activation_path(dir).unwrap(),
    ];
    set_guest_registration_enabled(dir, true, 20).unwrap();
    let backup = files.clone().map(|path| std::fs::read(path).unwrap());
    set_guest_registration_enabled(dir, false, 30).unwrap();
    let refused = |what: &str| {
        let error = format!("{:#}", verify_auth_audit_chain_ready(dir).unwrap_err());
        assert!(error.contains(what), "{error}");
        assert!(
            error.contains("auth-state.json and audit-chain-required.json")
                && error.contains("put both back from the same copy"),
            "{error}"
        );
    };
    std::fs::write(&files[0], b"damaged").unwrap();
    refused("failed to parse auth state");
    std::fs::write(&files[0], &backup[0]).unwrap();
    refused("audit chain rollback detected");
    std::fs::write(&files[1], &backup[1]).unwrap();
    assert!(load_auth_state(dir).unwrap().guest_registration_enabled);
}

/// One look is answered from one read, a change of its own is seen in it, and
/// one of somebody else at the next read outside.
#[cfg(all(test, unix))]
#[tokio::test]
async fn one_look_reads_the_sign_in_records_once() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    let guests = || {
        let state = verify_ready(dir).unwrap().state;
        assert_eq!(
            state.guest_registration_enabled,
            load_auth_state(dir).unwrap().guest_registration_enabled
        );
        state.guest_registration_enabled
    };
    let by_another = |enabled| {
        let set = || set_guest_registration_enabled(dir, enabled, 20).unwrap();
        std::thread::scope(|scope| scope.spawn(set).join().unwrap());
    };
    by_another(true);
    in_one_look(async {
        assert!(guests());
        let (reads, _) = AUTH_LOOKUPS.get();
        by_another(false);
        assert!(verify_ready(dir).unwrap().state.guest_registration_enabled);
        assert_eq!(AUTH_LOOKUPS.get().0, reads, "the look read again");
        assert!(guests());
    })
    .await;
    assert!(
        !guests(),
        "a change of somebody else is seen after the look"
    );
    in_one_look(async {
        assert!(!guests());
        set_guest_registration_enabled(dir, true, 21).unwrap();
        assert!(guests(), "its own change is seen");
        let elsewhere = tempfile::tempdir().unwrap();
        let other = load_auth_state(elsewhere.path()).unwrap();
        assert!(!other.guest_registration_enabled);
    })
    .await;
}

#[cfg(all(test, unix))]
#[test]
fn device_object_binding_uses_one_verified_auth_snapshot() {
    let home = tempfile::tempdir().unwrap();
    let data_dir = home.path();
    set_guest_registration_enabled(data_dir, true, 20).unwrap();
    let did = crate::collaboration_profile_authority::load_existing_device_did(data_dir)
        .unwrap()
        .unwrap();
    let device_id = format!("device:{did}");
    let root = verified_device_localhost_root(&did);
    let uri = format!("{root}/Documents/a.txt");

    invalidate_verified_auth_state_cache(data_dir);
    let (hit, resume) = install_verified_auth_state_cache_hit_hook(data_dir);
    let result = std::thread::scope(|scope| {
        let binding = scope.spawn(|| {
            validate_principal_root_object_binding_in_state(data_dir, &device_id, &root, &uri)
        });
        // The first read fills the cache. Only a second read can reach the hook.
        if hit
            .recv_timeout(std::time::Duration::from_millis(500))
            .is_ok()
        {
            std::fs::write(auth_state_path(data_dir).unwrap(), b"invalid Auth").unwrap();
            resume.send(()).unwrap();
        }
        binding.join().unwrap()
    });
    VERIFIED_AUTH_STATE_CACHE_HIT_HOOKS
        .get()
        .unwrap()
        .lock()
        .unwrap()
        .remove(&auth_state_cache_key(data_dir));
    assert!(result.is_ok(), "{result:?}");
}

#[cfg(all(test, unix, not(feature = "passphrase-unlock")))]
#[test]
fn locked_startup_requires_passphrase_support() -> anyhow::Result<()> {
    use crate::home_key_custody::{Key, WrappedHomeKeyEnvelopeV1, PASSPHRASE_UNLOCK_DISABLED};

    let home = tempfile::tempdir()?;
    let dir = home.path();
    let did = elastos_identity::load_or_create_did(dir)?.1;
    let key = Key::new([7; 32]);
    std::fs::create_dir_all(recovery_archive_key_path(dir)?.parent().unwrap())?;
    crate::gateway_cmd::verify_ready_after_prepare(dir)?;
    let envelope = WrappedHomeKeyEnvelopeV1::wrap(
        ("recovery-archive", &did),
        [5; 16],
        &Key::new([9; 32]),
        &key,
    )?;
    crate::auth_state_files::write_secret_json_atomic(
        &recovery_archive_key_path(dir)?.with_extension("key.enc"),
        &envelope,
    )?;
    let error = crate::gateway_cmd::verify_ready_after_prepare(dir)
        .expect_err("a wrapped Home requires passphrase unlock");
    assert_eq!(error.to_string(), PASSPHRASE_UNLOCK_DISABLED);
    Ok(())
}

#[cfg(all(test, unix, feature = "passphrase-unlock"))]
pub(crate) mod locked_startup {
    use super::*;
    use crate::gateway_cmd::verify_ready_after_prepare;
    use crate::home_key_custody::HomeKeyVault;

    pub(crate) fn locked_root(
        dir: &Path,
    ) -> anyhow::Result<(PrincipalRootUpgradeDeclarationV1, PathBuf)> {
        let id = "person:local:locked-startup";
        let root = store_test_principal_root_protection(dir, id).localhost_root;
        let uri = format!("{root}/Documents/secret.md");
        let path = rooted_localhost_fs_path(dir, &uri).unwrap();
        write_principal_root_object(dir, id, &root, &uri, &path, b"protected")?;
        HomeKeyVault::unlock_for_test(dir)?;
        HomeKeyVault::lock(dir);
        let declaration = PrincipalRootUpgradeDeclarationV1 {
            inventory: crate::api::auth_gateway::principal_root_protected_object_inventory(
                dir, &root,
            ),
            principal_id: id.into(),
            localhost_root: root,
        };
        Ok((declaration, path))
    }

    /// Makes [`locked_root`] a Home without a passphrase and without a trace of
    /// one, as an older version left it. Returns its only key file.
    fn without_a_passphrase(dir: &Path) -> anyhow::Result<PathBuf> {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;

        HomeKeyVault::unlock_for_test(dir)?;
        let archive = HomeKeyVault::archive_key(dir)?;
        HomeKeyVault::lock(dir);
        let plain = recovery_archive_key_path(dir)?;
        let enc = plain.with_extension("key.enc");
        std::fs::remove_file(&enc)?;
        crate::auth_state_files::open_new_secret_file(&plain)?.write_all(archive.as_ref())?;
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o600))?;
        assert!(plain.is_file() && !enc.exists());
        assert!(
            matches!(
                HomeKeyVault::inspect(dir)?,
                crate::home_key_custody::HomeKeyState::NoPassphrase(_)
            ),
            "an updated Home works with its existing key"
        );
        Ok(plain)
    }

    #[test]
    fn a_locked_home_updates_only_when_every_file_is_protected() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path().canonicalize()?;
        let (declaration, path) = locked_root(&dir)?;
        std::fs::create_dir_all(dir.join("backups"))?;
        let update = |name: &str| {
            super::super::migrate_declared_principal_roots_offline(
                &dir,
                &dir.join("backups").join(name),
                || Ok(vec![declaration.clone()]),
            )
        };
        assert_eq!(update("first")?.status, "already_ready");
        std::fs::write(path.with_file_name("plain.md"), b"not protected")?;
        let error = update("second").unwrap_err();
        assert!(error.to_string().contains("not protected yet"), "{error:#}");
        assert!(!HomeKeyVault::is_unlocked(&dir));
        assert_eq!(std::fs::read_dir(dir.join("backups"))?.count(), 0);
        Ok(())
    }

    /// The end mark is how the owner's check notices a shortened record. An
    /// update that is refused, or only looks, may not write a missing one.
    #[test]
    fn the_check_before_an_update_leaves_every_file() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path().canonicalize()?;
        let (declaration, path) = locked_root(&dir)?;
        std::fs::remove_file(super::super::audit_chain_activation_path(&dir)?)?;
        let ask =
            || configured_principal_roots_allow_update(&dir, |_| Ok(vec![declaration.clone()]));
        let before = files_below(&dir);
        ask()?;
        assert_eq!(files_below(&dir), before);
        std::fs::write(path.with_file_name("plain.md"), b"not protected")?;
        let before = files_below(&dir);
        let error = explain_locked_home(ask().unwrap_err());
        assert!(error.to_string().contains("not protected yet"), "{error:#}");
        assert_eq!(files_below(&dir), before);
        assert!(check_home_audit(&dir).is_err(), "the owner still sees it");
        // The check of a start is the one that writes a new mark.
        assert!(configured_principal_roots_ready(&dir, |_| Ok(vec![declaration])).is_err());
        assert_ne!(files_below(&dir), before);
        Ok(())
    }

    #[test]
    fn locked_home_passes_configured_and_gateway_readiness() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let (declaration, _) = locked_root(dir)?;
        let ready = configured_principal_roots_ready(dir, |_| Ok(vec![declaration]));
        let startup = verify_ready_after_prepare(dir);
        assert!(
            startup.is_ok() && ready.is_ok(),
            "gateway {startup:?}, roots {ready:?}"
        );
        assert!(ready?.is_empty());
        assert!(!HomeKeyVault::is_unlocked(dir));
        Ok(())
    }

    #[test]
    fn gateway_reports_locked_start_without_paths() -> anyhow::Result<()> {
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "auth::reads::locked_startup::locked_home_passes_configured_and_gateway_readiness",
                "--nocapture",
            ])
            .output()?;
        let stderr = String::from_utf8(output.stderr)?;
        assert!(output.status.success(), "{stderr}");
        assert_eq!(
            stderr.trim(),
            "[gateway] Home is locked. Unlock Home to open protected files."
        );
        Ok(())
    }

    fn assert_locked_start_rejected(
        change: impl FnOnce(&mut PrincipalRootProtectionV1),
        expected: &str,
    ) -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        locked_root(dir)?;
        verify_ready_after_prepare(dir)?;
        mutate_auth_state(dir, |state| {
            change(&mut state.principal_root_protections[0]);
            Ok(())
        })?;
        let error = verify_ready_after_prepare(dir).expect_err(expected);
        assert_eq!(error.to_string(), expected);
        assert!(!HomeKeyVault::is_unlocked(dir));
        Ok(())
    }

    #[test]
    fn locked_start_rejects_missing_archive() -> anyhow::Result<()> {
        assert_locked_start_rejected(
            |root| root.protectors[0].archive = None,
            "principal-root protection has no recoverable data key archive",
        )
    }

    #[test]
    fn locked_start_rejects_bad_archive_nonce() -> anyhow::Result<()> {
        assert_locked_start_rejected(
            |root| root.protectors[0].archive.as_mut().unwrap().nonce = b64_url(&[1; 11]),
            "invalid recovery kit archive",
        )
    }

    #[test]
    fn locked_start_rejects_tag_only_archive() -> anyhow::Result<()> {
        assert_locked_start_rejected(
            |root| {
                let archive = root.protectors[0].archive.as_mut().unwrap();
                archive.encrypted_recovery_kit = b64_url(&[1; 16]);
            },
            "invalid recovery kit archive",
        )
    }

    #[test]
    fn locked_start_rejects_unsupported_root_cipher() -> anyhow::Result<()> {
        assert_locked_start_rejected(
            |root| root.crypto.cipher = "chacha20-poly1305".into(),
            "unsupported principal-root cipher",
        )
    }

    #[test]
    fn locked_start_rejects_unsupported_archive_cipher() -> anyhow::Result<()> {
        assert_locked_start_rejected(
            |root| root.protectors[0].archive.as_mut().unwrap().cipher = "chacha20-poly1305".into(),
            "unsupported recovery kit archive cipher",
        )
    }

    #[test]
    fn locked_startup_checks_object_key_and_plaintext() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let (declaration, path) = locked_root(dir)?;
        let mut object: PrincipalRootObjectEnvelopeV1 =
            serde_json::from_slice(&std::fs::read(&path)?)?;
        object.data_key_id = principal_data_key_id(&[7; 32]);
        std::fs::write(&path, serde_json::to_vec_pretty(&object)?)?;
        let notices = configured_principal_roots_ready(dir, |_| Ok(vec![declaration]))?;
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains(&object.data_key_id));
        std::fs::write(&path, b"plaintext")?;
        assert!(verify_ready_after_prepare(dir).is_err());
        Ok(())
    }

    #[test]
    fn locked_start_rejects_invalid_ciphertext_encoding() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        locked_root(dir)?;
        let path = recovery_archive_key_path(dir)?.with_extension("key.enc");
        let mut envelope: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        envelope["ciphertext"] = "!".into();
        std::fs::write(path, serde_json::to_vec(&envelope)?)?;
        let error = verify_ready_after_prepare(dir).unwrap_err();
        assert_eq!(
            error.root_cause().to_string(),
            "invalid wrapped key encoding"
        );
        Ok(())
    }

    /// The check's own reason stays, and the sentence above it names the file.
    #[test]
    fn a_start_names_the_key_or_sign_in_file_that_stops_it() -> anyhow::Result<()> {
        type Change = fn(&Path) -> anyhow::Result<()>;
        fn auth(dir: &Path, name: &str) -> PathBuf {
            auth_state_path(dir).unwrap().with_file_name(name)
        }
        fn record(dir: &Path, id: &str) -> anyhow::Result<()> {
            let event = serde_json::json!({
                "schema": RuntimeAuditEventV1::SCHEMA, "event_id": id, "event_type": "auth.test",
                "result": "ok", "reason": "test", "occurred_at": now_ts(),
            });
            append_audit_event(dir, serde_json::from_value(event)?)
        }
        use crate::gateway_cmd::A_NEW_HOME;
        let cases: [(Change, &str, &str); 4] = [
            (
                |dir| Ok(std::fs::write(auth(dir, "recovery-archive.key.enc"), b"{")?),
                "invalid wrapped key",
                "ElastOS/System/Auth/recovery-archive.key.enc is damaged. Put that file back",
            ),
            (
                |dir| {
                    let key = without_a_passphrase(dir)?;
                    verify_ready_after_prepare(dir)?;
                    Ok(std::fs::remove_file(key)?)
                },
                crate::auth_state_files::RECOVERY_ARCHIVE_KEY_MISSING,
                "ElastOS/System/Auth/recovery-archive.key, or recovery-archive.key.enc on a Home with a passphrase, is missing. Put that file back",
            ),
            (
                |dir| Ok(std::fs::write(dir.join("identity/credentials.json"), b"{}")?),
                "identity credentials cannot be verified with device.key",
                "identity/device.key and identity/credentials.json do not belong together. Put both",
            ),
            (
                |dir| {
                    std::fs::write(dir.join("identity/credentials.json"), b"{}")?;
                    Ok(std::fs::remove_file(dir.join("identity/device.key"))?)
                },
                "identity credentials exist but device.key is missing",
                "identity/device.key is missing. Put that file back",
            ),
        ];
        // The sign-in file holds the audit record. A start that stops there says
        // it in the words of the owner's own check.
        let records: [(Change, &str); 2] = [
            (
                |dir| Ok(std::fs::remove_file(auth(dir, "auth-state.json"))?),
                "The audit record is gone, but its signed end mark is still there.",
            ),
            (
                |dir| {
                    let before = std::fs::read(auth(dir, "auth-state.json"))?;
                    record(dir, "audit:test:second")?;
                    Ok(std::fs::write(auth(dir, "auth-state.json"), before)?)
                },
                "An older copy was put back.",
            ),
        ];
        let stopped = |change: Change, reason: &str| -> anyhow::Result<anyhow::Error> {
            let home = tempfile::tempdir()?;
            let dir = home.path();
            locked_root(dir)?;
            record(dir, "audit:test:first")?;
            verify_ready_after_prepare(dir)?;
            change(dir)?;
            // A new start remembers nothing of the last one.
            invalidate_verified_auth_state_cache_for_test(dir);
            Ok(verify_ready_after_prepare(dir).expect_err(reason))
        };
        for (change, reason) in records {
            let said = stopped(change, reason)?.to_string();
            assert!(said.starts_with("Home did not start. "), "{said}");
            for words in [
                reason,
                "ElastOS/System/Auth/auth-state.json",
                "put back a complete backup of its folder",
            ] {
                assert!(said.contains(words), "{said}");
            }
            assert!(said.ends_with(A_NEW_HOME), "{said}");
        }
        for (change, reason, named) in cases {
            let error = stopped(change, reason)?;
            assert_eq!(error.root_cause().to_string(), reason);
            let said = error.to_string();
            assert!(said.starts_with("Home cannot start: "), "{said}");
            assert!(said.contains(named), "{said}");
            assert!(said.ends_with(A_NEW_HOME), "{said}");
        }
        Ok(())
    }

    #[test]
    fn startup_rejects_invalid_wrapped_key_even_without_objects() -> anyhow::Result<()> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let (_, path) = locked_root(dir)?;
        std::fs::remove_file(path)?;
        verify_ready_after_prepare(dir)?;
        let enc = recovery_archive_key_path(dir)?.with_extension("key.enc");
        let mut bytes = std::fs::read(&enc)?;
        for (field, bad) in [
            ("schema", "elastos.home.wrapped-key/v2"),
            ("key_purpose", "different"),
            ("ciphertext", "broken"),
            ("key_fingerprint", "broken"),
        ] {
            let mut value: Value = serde_json::from_slice(&bytes)?;
            value[field] = bad.into();
            std::fs::write(&enc, serde_json::to_vec(&value)?)?;
            assert!(verify_ready_after_prepare(dir).is_err(), "{field}");
        }
        std::fs::write(&enc, b"{")?;
        assert!(verify_ready_after_prepare(dir).is_err());
        let len = bytes.len();
        bytes.resize(8193, b' ');
        std::fs::write(&enc, &bytes)?;
        let error = verify_ready_after_prepare(dir).unwrap_err();
        assert_eq!(
            error.root_cause().to_string(),
            "the wrapped key file is too large"
        );
        std::fs::write(&enc, &bytes[..len])?;
        std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o640))?;
        assert!(verify_ready_after_prepare(dir).is_err());
        std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o600))?;
        let target = dir.join("wrapped");
        std::fs::rename(&enc, &target)?;
        symlink(target, &enc)?;
        assert!(verify_ready_after_prepare(dir).is_err());
        Ok(())
    }

    #[test]
    fn upgrade_and_unlocked_readiness_open_the_archive() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let (declaration, _) = locked_root(dir)?;
        let plan = preflight_declared_principal_root_upgrade(
            dir,
            &[declaration],
            PrincipalRootScanMode::Plan,
        );
        assert!(plan
            .unwrap_err()
            .is::<crate::home_key_custody::HomeLockedError>());
        mutate_auth_state(dir, |state| {
            let protector = &mut state.principal_root_protections[0].protectors[0];
            protector.archive.as_mut().unwrap().encrypted_recovery_kit = b64_url(&[1; 64]);
            Ok(())
        })?;
        verify_ready_after_prepare(dir)?;
        HomeKeyVault::unlock_for_test(dir)?;
        let ready = verify_ready_after_prepare(dir);
        HomeKeyVault::lock(dir);
        assert!(ready.is_err());
        Ok(())
    }

    /// The updater runs beside a locked Home and has no passphrase.
    #[test]
    fn an_update_goes_on_when_every_file_is_already_protected() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path().canonicalize()?;
        let (declaration, _) = locked_root(&dir)?;
        std::fs::create_dir_all(dir.join("backups"))?;
        let update = |name: &str| {
            super::super::migrate_declared_principal_roots_offline(
                &dir,
                &dir.join("backups").join(name),
                || Ok(vec![declaration.clone()]),
            )
        };
        assert_eq!(update("first")?.status, "already_ready");
        assert!(!HomeKeyVault::is_unlocked(&dir));
        assert!(!dir.join("backups/first").exists());
        Ok(())
    }

    #[test]
    fn a_home_without_a_passphrase_starts_and_reads_its_files() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let (declaration, path) = locked_root(dir)?;
        let plain = without_a_passphrase(dir)?;
        let enc = plain.with_extension("key.enc");
        let ready = configured_principal_roots_ready(dir, |_| Ok(vec![declaration]));
        let startup = verify_ready_after_prepare(dir);
        assert!(
            startup.is_ok() && ready.is_ok(),
            "gateway {startup:?}, roots {ready:?}"
        );
        let uri = format!(
            "{}/Documents/secret.md",
            principal_localhost_root("person:local:locked-startup")
        );
        let reply = crate::library::test_object_request(
            dir,
            &serde_json::json!({
                "op": "read",
                "principal_id": "person:local:locked-startup",
                "uri": uri,
            }),
        );
        assert_ne!(reply["message"], "home_locked", "{reply}");
        assert!(path.is_file() && plain.is_file() && !enc.exists());
        Ok(())
    }

    #[cfg(feature = "passphrase-unlock")]
    #[test]
    fn unlocked_readiness_fails_when_the_envelope_is_deleted_or_replaced() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let _ = locked_root(dir)?;
        HomeKeyVault::unlock_for_test(dir)?;
        crate::gateway_cmd::verify_ready_after_prepare(dir)?;
        let enc = recovery_archive_key_path(dir)?.with_extension("key.enc");
        let saved = std::fs::read(&enc)?;
        std::fs::remove_file(&enc)?;
        assert!(
            crate::gateway_cmd::verify_ready_after_prepare(dir).is_err(),
            "deleted envelope passed unlocked readiness"
        );
        std::fs::write(&enc, &saved)?;
        std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o600))?;
        HomeKeyVault::unlock_for_test(dir)?;
        let mut replaced = saved.clone();
        replaced[0] ^= 1;
        std::fs::write(&enc, &replaced)?;
        std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o600))?;
        assert!(
            crate::gateway_cmd::verify_ready_after_prepare(dir).is_err(),
            "replaced envelope passed unlocked readiness"
        );
        HomeKeyVault::lock(dir);
        Ok(())
    }

    #[test]
    fn lifecycle_and_migration_files_reject_special_and_executable_modes() -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir()?;
        let dir = home.path();
        let _ = locked_root(dir)?;
        crate::auth::prepare_principal_root_lifecycle(dir)?;
        let lock =
            crate::auth::auth_state_path(dir)?.with_file_name("principal-root-lifecycle.lock");
        // macOS can strip set-ID bits. Always check the requested bits and
        // exercise the descriptor check for every mode the volume retains.
        let unsafe_mode = |path: &std::path::Path, mode| -> std::io::Result<bool> {
            assert!(!crate::auth_state_files::is_exact_private_file_mode(mode));
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
            let actual = std::fs::metadata(path)?.permissions().mode() & 0o7777;
            if matches!(mode, 0o2600 | 0o4600) && actual == 0o600 {
                return Ok(false);
            }
            assert_eq!(actual, mode);
            Ok(true)
        };
        for mode in [0o1600, 0o2600, 0o4600, 0o700] {
            if !unsafe_mode(&lock, mode)? {
                continue;
            }
            let error = crate::auth::lock_principal_root_lifecycle(dir)
                .expect_err("lifecycle lock accepted a non-0600 mode");
            assert_eq!(
                error.to_string(),
                "principal-root lifecycle lock must be owner-only with one link",
                "{mode:o}: {error}"
            );
        }
        std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o600))?;
        drop(crate::auth::lock_principal_root_lifecycle(dir)?);

        let journal = crate::auth::auth_state_path(dir)?
            .with_file_name("principal-root-migration-journal.json");
        std::fs::write(&journal, b"{}")?;
        std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o600))?;
        let owner_only = super::super::recover_principal_root_migration_journal(dir)
            .expect_err("a 0600 journal still has to parse");
        assert!(
            !owner_only.to_string().contains("owner-only"),
            "0600 journal failed the permission check: {owner_only}"
        );
        for mode in [0o1600, 0o2600, 0o4600, 0o700] {
            if !unsafe_mode(&journal, mode)? {
                continue;
            }
            let error = super::super::recover_principal_root_migration_journal(dir)
                .expect_err("migration journal accepted a non-0600 mode");
            assert_eq!(
                error.to_string(),
                "principal-root migration journal must be owner-only",
                "{mode:o}: {error}"
            );
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
#[test]
fn readiness_shares_child_admission_but_excludes_activation() -> anyhow::Result<()> {
    let parent = tempfile::tempdir()?;
    let child = tempfile::tempdir()?;
    let dir = parent.path();
    let principal = "person:local:ada";
    let root = store_test_human_principal(child.path(), principal).localhost_root;
    let uri = format!("{root}/Documents/file.txt");
    let path = rooted_localhost_fs_path(child.path(), &uri).unwrap();
    let _launch = crate::api::gateway::set_test_home_launch_auth_data_dir(dir);
    let write = || write_principal_root_object(child.path(), principal, &root, &uri, &path, b"ok");
    prepare_principal_root_lifecycle(dir)?;
    let reader = open_principal_root_lifecycle_file(dir, false)?;
    reader.try_lock_shared()?;
    let ready = configured_principal_roots_ready(dir, |_| {
        reader.unlock()?;
        let error = lock_principal_root_lifecycle(dir).unwrap_err();
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            ErrorKind::WouldBlock
        );
        assert!(write().is_ok(), "a child save can share readiness");
        Ok(vec![])
    });
    assert!(
        ready.is_ok(),
        "readiness must share the lifecycle lock: {ready:?}"
    );
    let activation = lock_principal_root_lifecycle(dir)?;
    let error = configured_principal_roots_ready(dir, |_| Ok(vec![])).unwrap_err();
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().kind(),
        ErrorKind::WouldBlock
    );
    assert!(write().is_err_and(|error| error.is::<ProtectedRecordKeptElsewhere>()));
    drop(activation);
    assert_eq!(std::fs::read(path)?, b"ok");
    Ok(())
}
