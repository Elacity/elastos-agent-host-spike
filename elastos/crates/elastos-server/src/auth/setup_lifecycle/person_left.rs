//! A person cleared this Home after a move. Their account goes from the sign-in
//! file, and with it their passkeys, sessions and the key of their folder.

use std::path::Path;

use elastos_runtime::auth::RuntimeAuditEventV1;

use super::super::{
    is_active_admin, load_auth_state, mutate_auth_state, principal_kind_localhost_root,
    push_audit_event, random_secret_hex, sign_audit_event, AuthState, PrincipalKind,
};

/// What goes with this account.
pub(crate) struct Left {
    /// The passkeys that opened only this account.
    pub(crate) credentials: Vec<String>,
    /// The person was the only owner of this Home. Their passkey still opens it,
    /// with a new and empty account.
    pub(crate) home_stays_theirs: bool,
}

/// Read before [`clear`]. Changes nothing.
pub(crate) fn left(data_dir: &Path, principal_id: &str) -> anyhow::Result<Left> {
    let state = load_auth_state(data_dir)?;
    let home_stays_theirs = only_owner(&state, principal_id);
    let theirs = state
        .principals
        .iter()
        .filter(|one| !home_stays_theirs && one.principal_id == principal_id);
    Ok(Left {
        credentials: theirs
            .filter_map(|one| Some(one.proof_binding.passkey.as_ref()?.credential_id.clone()))
            .collect(),
        home_stays_theirs,
    })
}

fn only_owner(state: &AuthState, principal_id: &str) -> bool {
    let mut owners = state.principals.iter().filter(|one| is_active_admin(one));
    let is_owner = owners.clone().any(|one| one.principal_id == principal_id);
    is_owner && owners.all(|one| one.principal_id == principal_id)
}

/// A Home always has an owner who can sign in. So the last owner keeps the
/// passkey and gets a fresh account; everybody else's account ends. Again for
/// somebody whose account ended, it changes nothing.
pub(crate) fn clear(data_dir: &Path, principal_id: &str, now: u64) -> anyhow::Result<()> {
    mutate_auth_state(data_dir, |state| {
        let theirs = |id: &str| id == principal_id;
        if !state.principals.iter().any(|one| theirs(&one.principal_id)) {
            return Ok(());
        }
        if only_owner(state, principal_id) {
            let fresh = format!("person:local:{}", &random_secret_hex()[..32]);
            state
                .principals
                .retain(|one| !theirs(&one.principal_id) || is_active_admin(one));
            for person in &mut state.principals {
                if theirs(&person.principal_id) {
                    person.localhost_root =
                        principal_kind_localhost_root(&fresh, PrincipalKind::Human);
                    person.principal_id.clone_from(&fresh);
                    person.display_name = String::new();
                    person.initial_profile_display_name = None;
                    person.updated_at = now;
                }
            }
        } else {
            state.principals.retain(|one| !theirs(&one.principal_id));
        }
        state
            .sessions
            .retain(|session| !theirs(&session.grant.principal_id));
        state
            .principal_root_protections
            .retain(|one| !theirs(&one.principal_id));
        let event = sign_audit_event(
            data_dir,
            RuntimeAuditEventV1 {
                schema: RuntimeAuditEventV1::SCHEMA.into(),
                event_id: format!("audit:{}", random_secret_hex()),
                event_type: "auth.person.moved_away".into(),
                principal_id: Some(principal_id.into()),
                proof_binding_id: None,
                session_id: None,
                challenge_id: None,
                capsule_id: None,
                result: "ok".into(),
                reason: "the person cleared this Home after moving to another one".into(),
                occurred_at: now,
                signer_did: None,
                signature: None,
            },
        )?;
        push_audit_event(data_dir, state, event)
    })
}
