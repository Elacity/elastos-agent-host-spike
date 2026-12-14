use std::path::Path;

use elastos_runtime::auth::RuntimeAuditEventV1;
use zeroize::Zeroize;

use super::{
    now_ts, push_audit_event, random_secret_hex, save_auth_state, sign_audit_event, AuthState,
    OwnerEnrollmentPhase, PrincipalKind, RuntimePrincipalRole,
};

pub(crate) fn setup_closed(state: &AuthState) -> bool {
    state.owner_setup_completed_at.is_some() || human_admin(state)
}

fn human_admin(state: &AuthState) -> bool {
    state.principals.iter().any(|principal| {
        principal.kind == PrincipalKind::Human && principal.role == RuntimePrincipalRole::Admin
    })
}
pub(super) fn close_setup_key(
    data_dir: &Path,
    state: &mut AuthState,
    now: u64,
) -> anyhow::Result<()> {
    if let Some(enrollment) = state.owner_enrollment.as_mut() {
        enrollment.secret_digest.zeroize();
    }
    state.owner_enrollment = None;
    if state.owner_setup_completed_at.is_none() {
        state.owner_setup_completed_at = Some(now);
    }
    if state
        .audit
        .iter()
        .any(|event| event.event_type == "auth.setup_key.destroyed")
    {
        return Ok(());
    }
    let owner = state.principals.iter().find(|principal| {
        principal.kind == PrincipalKind::Human && principal.role == RuntimePrincipalRole::Admin
    });
    let event = sign_audit_event(
        data_dir,
        RuntimeAuditEventV1 {
            schema: RuntimeAuditEventV1::SCHEMA.into(),
            event_id: format!("audit:{}", random_secret_hex()),
            event_type: "auth.setup_key.destroyed".into(),
            principal_id: owner.map(|principal| principal.principal_id.clone()),
            proof_binding_id: owner.map(|principal| principal.proof_binding_id.clone()),
            session_id: state
                .sessions
                .last()
                .map(|session| session.grant.session_id.clone()),
            challenge_id: None,
            capsule_id: None,
            result: "ok".into(),
            reason: "setup key destroyed after first owner".into(),
            occurred_at: now,
            signer_did: None,
            signature: None,
        },
    )?;
    push_audit_event(data_dir, state, event)
}

pub(super) fn legacy_setup_on_load(state: &AuthState) -> bool {
    let consumed = state.owner_enrollment.as_ref().is_some_and(|enrollment| {
        matches!(enrollment.phase, OwnerEnrollmentPhase::Consumed { .. })
    });
    consumed || (state.owner_enrollment.is_some() && human_admin(state))
}

pub(super) fn scrub_loaded_legacy_setup(
    data_dir: &Path,
    state: &mut AuthState,
    loaded_legacy: bool,
) -> anyhow::Result<()> {
    if loaded_legacy {
        close_setup_key(data_dir, state, now_ts())?;
    }
    Ok(())
}
pub(super) fn clear_owner_recovery(state: &mut AuthState) {
    if let Some(recovery) = state.owner_recovery.as_mut() {
        recovery.secret_digest.zeroize();
    }
    state.owner_recovery = None;
}

pub(super) fn destroy_expired_owner_recovery(
    data_dir: &Path,
    state: &mut AuthState,
    now: u64,
) -> anyhow::Result<bool> {
    if state
        .owner_recovery
        .as_ref()
        .is_none_or(|armed| armed.expires_at > now)
    {
        return Ok(false);
    }
    clear_owner_recovery(state);
    save_auth_state(data_dir, state, None)?;
    Ok(true)
}

pub(super) fn refuse_arm_if_setup_closed(data_dir: &Path) -> anyhow::Result<()> {
    if super::reads::verify_ready(data_dir).is_ok_and(|verified| verified.owner_setup_completed()) {
        return super::enrollment_denied();
    }
    Ok(())
}

pub(super) fn refuse_closed_setup(state: &AuthState) -> anyhow::Result<()> {
    if setup_closed(state) {
        return super::enrollment_denied();
    }
    Ok(())
}

pub(super) fn guard_closed_begin(state: &mut AuthState) -> anyhow::Result<()> {
    if !setup_closed(state) {
        return Ok(());
    }
    if state.principals.is_empty() {
        return super::enrollment_denied();
    }
    if let Some(enrollment) = state.owner_enrollment.as_mut() {
        enrollment.secret_digest.zeroize();
    }
    state.owner_enrollment = None;
    Ok(())
}

pub(super) fn refuse_setup_replay(
    state: &AuthState,
    claimant: &str,
    ceremony_id: &str,
) -> anyhow::Result<()> {
    if state.owner_setup_completed_at.is_some() && !claimant.is_empty() && !ceremony_id.is_empty() {
        return super::enrollment_denied();
    }
    Ok(())
}

pub(super) fn refuse_consumed_enrollment(
    data_dir: &Path,
    state: &mut AuthState,
    phase: &OwnerEnrollmentPhase,
    now: u64,
) -> anyhow::Result<()> {
    if !matches!(phase, OwnerEnrollmentPhase::Consumed { .. }) {
        return Ok(());
    }
    close_setup_key(data_dir, state, now)?;
    super::save_auth_state(data_dir, state, None)?;
    super::enrollment_denied()
}

pub(super) fn refuse_expired_owner_recovery(
    data_dir: &Path,
    state: &mut AuthState,
    now: u64,
) -> anyhow::Result<()> {
    if destroy_expired_owner_recovery(data_dir, state, now)? {
        return super::enrollment_denied();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::super::*;

    #[cfg(unix)]
    fn owner_completion() -> OwnerEnrollmentCompletion<'static> {
        OwnerEnrollmentCompletion {
            intent: None,
            names: OwnerEnrollmentNames {
                display_name: Some("Owner"),
                profile_display_name: None,
            },
        }
    }

    #[cfg(unix)]
    #[test]
    fn setup_key_is_destroyed_when_first_owner_onboarding_completes() {
        let root = tempfile::tempdir().unwrap();
        let secret =
            arm_owner_enrollment(root.path(), "https://home.example", "home.example", 300).unwrap();
        let digest_hex = hex::encode(Sha256::digest(secret.as_bytes()));
        let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
        let admission = OwnerAdmission {
            origin: "https://home.example",
            rp_id: "home.example",
            claimant: &secret,
            loopback: false,
        };
        let (ceremony, options) = begin_owner_enrollment_with_intent(
            root.path(),
            &mut identity,
            &admission,
            "setup-key",
            None,
            now_ts(),
        )
        .unwrap()
        .unwrap();
        let response = owner_attestation_for_test(
            &options.unwrap().public_key.challenge,
            admission.rp_id,
            admission.origin,
        );
        complete_owner_enrollment_with_intent(
            root.path(),
            &mut identity,
            &admission,
            &ceremony,
            Some(&response),
            owner_completion(),
            now_ts(),
        )
        .unwrap()
        .unwrap();
        let file = std::fs::read_to_string(auth_state_path(root.path()).unwrap()).unwrap();
        assert!(!file.contains("owner_enrollment"), "{file}");
        assert!(!file.contains("secret_digest"), "{file}");
        assert!(!file.contains(&digest_hex), "{file}");
        assert!(file.contains("owner_setup_completed_at"), "{file}");
        assert!(file.contains("auth.setup_key.destroyed"), "{file}");
        assert!(
            complete_owner_enrollment_with_intent(
                root.path(),
                &mut identity,
                &admission,
                &ceremony,
                Some(&response),
                owner_completion(),
                now_ts(),
            )
            .is_err(),
            "setup secret replayed after destruction"
        );
        assert!(arm_owner_enrollment(root.path(), admission.origin, admission.rp_id, 300).is_err());
    }
}
