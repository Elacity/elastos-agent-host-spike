use std::path::Path;

#[cfg(unix)]
pub(crate) mod person_left;

use elastos_runtime::auth::{AuthSessionGrantV1, RuntimeAuditEventV1};
use zeroize::Zeroize;

use super::{
    append_audit_event, grant_passkey_session_in_state, guest_registration_capacity_error,
    mutate_auth_state, now_ts, push_audit_event, random_secret_hex, revoke_session_grant,
    save_auth_state, sign_audit_event, wallet_signin, AuthState, OwnerEnrollmentPhase,
    PasskeySessionRequest, PrincipalKind, RuntimePrincipalRole, MAX_GUEST_REGISTRATIONS,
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
                .filter(|session| {
                    session.revoked_at.is_none()
                        && owner.is_some_and(|p| p.principal_id == session.grant.principal_id)
                })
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

/// In `household.rs`, each Home belongs to one person before it has a
/// passkey. Only a browser on this computer that brings the answered claim can
/// make the first one, for so many seconds. After that nobody can, until the
/// next claim, which ends the one before. None: this Home has its owner.
#[cfg(unix)]
pub(crate) fn claim_for_its_person(
    data_dir: &Path,
    origin: &str,
    seconds: u64,
) -> anyhow::Result<Option<zeroize::Zeroizing<String>>> {
    let claim = zeroize::Zeroizing::new(random_secret_hex());
    let secret_digest = super::claimant_digest(&claim)?;
    let runtime_id = elastos_identity::runtime_did(data_dir)?;
    mutate_auth_state(data_dir, |state| {
        if setup_closed(state) {
            return Ok(None);
        }
        let phase = match state.owner_enrollment.take().map(|before| before.phase) {
            // The passkey exists. Only the last step after it is missing.
            Some(phase @ OwnerEnrollmentPhase::Verified { .. }) => phase,
            _ => OwnerEnrollmentPhase::Issued,
        };
        state.owner_enrollment = Some(super::OwnerEnrollment {
            runtime_id,
            purpose: "first-owner".into(),
            origin: origin.into(),
            rp_id: "localhost".into(),
            secret_digest,
            expires_at: now_ts() + seconds,
            public: true,
            phase,
        });
        Ok(Some(claim))
    })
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

/// Drops the sign-ups whose time is over. In a full list one that was cut off
/// makes room, because it has no end of its own: this names the one that was
/// cut off first. It is never one that still runs, which holds the lock of the
/// sign-in file from its first write to its end.
pub(super) fn guest_registration_room(
    state: &mut AuthState,
    now: u64,
) -> anyhow::Result<Option<usize>> {
    let records = &mut state.guest_registrations;
    records.retain(|record| {
        let terminal = record.terminal.as_ref();
        terminal.is_none_or(|terminal| terminal.expires_at > now)
    });
    if records.len() < MAX_GUEST_REGISTRATIONS {
        return Ok(None);
    }
    match records.iter().position(|record| record.terminal.is_none()) {
        Some(cut_off) => Ok(Some(cut_off)),
        None => Err(guest_registration_capacity_error(state, now)),
    }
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

pub(super) fn scrub_expired_owner_recovery(data_dir: &Path) -> anyhow::Result<()> {
    let now = super::now_ts();
    super::mutate_auth_state(data_dir, |state| {
        // Another request may have cleared the code, or the operator replaced it.
        destroy_expired_owner_recovery(data_dir, state, now)?;
        super::enrollment_denied()
    })
}

#[cfg(all(test, unix))]
pub(crate) fn expire_owner_recovery_for_test(data_dir: &Path) {
    super::mutate_auth_state(data_dir, |state| {
        state.owner_recovery.as_mut().unwrap().expires_at = 1;
        Ok(())
    })
    .unwrap();
}

#[cfg(all(test, unix))]
pub(super) fn assert_setup_key_absent_for_test(root: &Path, secret: &str) {
    use sha2::Digest;
    let file = std::fs::read_to_string(super::auth_state_path(root).unwrap()).unwrap();
    let digest_hex = hex::encode(sha2::Sha256::digest(secret.as_bytes()));
    assert!(!file.contains("owner_enrollment"), "{file}");
    assert!(!file.contains("secret_digest"), "{file}");
    assert!(!file.contains(&digest_hex), "{file}");
    assert!(file.contains("owner_setup_completed_at"), "{file}");
    assert!(file.contains("auth.setup_key.destroyed"), "{file}");
    assert!(
        super::arm_owner_enrollment(root, "https://home.example", "home.example", 300).is_err()
    );
}

#[cfg(all(test, unix))]
pub(super) fn assert_saved_recovery_for_test(root: &Path, before: &[u8], case: &str) {
    let saved = std::fs::read(super::auth_state_path(root).unwrap()).unwrap();
    if case != "expired" {
        assert_eq!(saved, before, "{case}");
        return;
    }
    let mut expected: serde_json::Value = serde_json::from_slice(before).unwrap();
    expected.as_object_mut().unwrap().remove("owner_recovery");
    let actual: serde_json::Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(actual, expected, "{case}");
}

#[cfg(all(test, unix))]
pub(super) fn assert_one_owner_grant_for_test<T>(grants: &[anyhow::Result<Option<T>>]) {
    assert_eq!(
        grants
            .iter()
            .filter(|result| matches!(result, Ok(Some(_))))
            .count(),
        1
    );
}

#[cfg(all(test, unix))]
fn recovery_client(code: &str) -> super::OwnerRecoveryClient<'_> {
    super::OwnerRecoveryClient {
        origin: "http://localhost:61180",
        rp_id: "localhost",
        code,
    }
}

#[cfg(all(test, unix))]
pub(super) fn assert_expired_recovery_scrubbed_for_test(root: &Path, code: &str) {
    expire_owner_recovery_for_test(root);
    let read = || std::fs::read(super::auth_state_path(root).unwrap()).unwrap();
    let deny = |presented: &str| {
        super::check_owner_recovery_code(root, &recovery_client(presented)).is_err()
    };
    assert!(deny(code));
    let after = read();
    assert!(!String::from_utf8_lossy(&after).contains("owner_recovery"));
    let wrong = super::random_secret_hex();
    assert!(deny(&wrong));
    assert_eq!(read(), after, "expired");
}

#[cfg(all(test, unix))]
pub(super) fn assert_concurrent_expiry_for_test(root: &Path) {
    let arm =
        || super::arm_owner_recovery(root, "http://localhost:61180", "localhost", 300).unwrap();
    let _expired = arm();
    expire_owner_recovery_for_test(root);
    let both_read = std::sync::Barrier::new(2);
    let request = || {
        let snapshot = super::load_auth_state(root);
        both_read.wait();
        assert!(snapshot.unwrap().owner_recovery.unwrap().expires_at <= now_ts());
        scrub_expired_owner_recovery(root)
    };
    std::thread::scope(|scope| {
        let other = scope.spawn(request);
        for result in [request(), other.join().unwrap()] {
            assert!(result.unwrap_err().is::<super::OwnerEnrollmentDenied>());
        }
    });
    assert!(super::load_auth_state(root)
        .unwrap()
        .owner_recovery
        .is_none());

    // A delayed scrub must also refuse after the operator replaces the code.
    let fresh = arm();
    let path = super::auth_state_path(root).unwrap();
    let before = std::fs::read(&path).unwrap();
    assert!(scrub_expired_owner_recovery(root)
        .unwrap_err()
        .is::<super::OwnerEnrollmentDenied>());
    assert_eq!(std::fs::read(path).unwrap(), before);
    super::check_owner_recovery_code(root, &recovery_client(&fresh)).unwrap();
}

#[cfg(all(test, unix))]
mod tests {
    use super::super::*;

    fn owner_completion() -> OwnerEnrollmentCompletion<'static> {
        OwnerEnrollmentCompletion {
            intent: None,
            names: OwnerEnrollmentNames {
                display_name: Some("Owner"),
                profile_display_name: None,
            },
        }
    }

    #[test]
    fn setup_key_is_destroyed_when_first_owner_onboarding_completes() {
        let root = tempfile::tempdir().unwrap();
        let secret =
            arm_owner_enrollment(root.path(), "https://home.example", "home.example", 300).unwrap();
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
        let mut complete = || {
            complete_owner_enrollment_with_intent(
                root.path(),
                &mut identity,
                &admission,
                &ceremony,
                Some(&response),
                owner_completion(),
                now_ts(),
            )
        };
        let grant = complete().unwrap().unwrap();
        super::assert_setup_key_absent_for_test(root.path(), &secret);
        assert!(
            complete().is_err(),
            "setup secret replayed after destruction"
        );
        assert!(arm_owner_enrollment(root.path(), admission.origin, admission.rp_id, 300).is_err());

        let saved = load_auth_state(root.path()).unwrap();
        let event = saved.audit.last().unwrap();
        assert_eq!(event.event_type, "auth.setup_key.destroyed");
        assert_eq!(event.session_id.as_ref(), Some(&grant.session_id));

        // A legacy Home can still have an armed key when a guest signs in last.
        let legacy = tempfile::tempdir().unwrap();
        let path = legacy.path();
        arm_owner_enrollment(path, admission.origin, admission.rp_id, 300).unwrap();
        let guest = store_test_human_principal(path, "person:guest");
        mutate_auth_state(path, |state| {
            state.principals.extend(saved.principals);
            state.sessions = saved.sessions;
            state.sessions[0].grant.principal_id = guest.principal_id;
            state.sessions[0].grant.proof_binding_id = guest.proof_binding_id;
            Ok(())
        })
        .unwrap();
        mutate_auth_state(path, |_| Ok(())).unwrap();
        let migrated = load_auth_state(path).unwrap();
        let event = migrated.audit.last().unwrap();
        assert_eq!(event.event_type, "auth.setup_key.destroyed");
        assert!(event.session_id.is_none());
    }

    #[test]
    fn tombstone_only_refuses_arm_and_begin() {
        let root = tempfile::tempdir().unwrap();
        arm_owner_enrollment(root.path(), "https://home.example", "home.example", 300).unwrap();
        mutate_auth_state(root.path(), |state| {
            state.owner_enrollment = None;
            state.owner_setup_completed_at = Some(1);
            Ok(())
        })
        .unwrap();
        assert!(
            arm_owner_enrollment(root.path(), "https://home.example", "home.example", 300).is_err()
        );
        let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
        let secret = "ab".repeat(32);
        assert!(begin_owner_enrollment_with_intent(
            root.path(),
            &mut identity,
            &OwnerAdmission {
                origin: "http://127.0.0.1:61180",
                rp_id: "127.0.0.1",
                claimant: &secret,
                loopback: true,
            },
            "tombstone",
            None,
            now_ts(),
        )
        .is_err());
    }

    #[test]
    fn a_home_of_a_household_waits_for_its_person_only() {
        let root = tempfile::tempdir().unwrap();
        let mut identity = elastos_identity::IdentityManager::new(root.path().into()).unwrap();
        let origin = "http://localhost:8122";
        let mut begin = |claimant: &str, at: u64| {
            let admission = OwnerAdmission {
                origin,
                rp_id: "localhost",
                claimant,
                loopback: true,
            };
            let begun = begin_owner_enrollment_with_intent(
                root.path(),
                &mut identity,
                &admission,
                &format!("first-{at}-{}", &claimant[..8]),
                None,
                at,
            );
            begun.map(|begun| begun.unwrap())
        };
        let claim = |seconds| super::claim_for_its_person(root.path(), origin, seconds).unwrap();
        let somebody = random_secret_hex();
        // Made and not claimed yet: nobody, now or in a year.
        claim(0).unwrap();
        for at in [now_ts(), now_ts() + 365 * 24 * 3600] {
            assert!(begin(&somebody, at).is_err());
        }
        let first = claim(900).unwrap();
        assert!(begin(&somebody, now_ts()).is_err());
        begin(&first, now_ts()).unwrap();
        assert!(begin(&first, now_ts() + 901).is_err());
        // The person comes back later, perhaps with another browser.
        let second = claim(900).unwrap();
        assert!(begin(&first, now_ts()).is_err());
        let (ceremony, options) = begin(&second, now_ts()).unwrap();
        let response =
            owner_attestation_for_test(&options.unwrap().public_key.challenge, "localhost", origin);
        let mut complete = |claimant: &str, response: Option<&_>| {
            complete_owner_enrollment_with_intent(
                root.path(),
                &mut identity,
                &OwnerAdmission {
                    origin,
                    rp_id: "localhost",
                    claimant,
                    loopback: true,
                },
                &ceremony,
                response,
                owner_completion(),
                now_ts(),
            )
        };
        assert!(complete(&somebody, Some(&response)).is_err());
        // A stop after the passkey was saved: the next claim finishes with it.
        fail_owner_enrollment_once_for_test(root.path(), OwnerEnrollmentTestFault::AfterCredential);
        assert!(complete(&second, Some(&response)).is_err());
        let third = claim(900).unwrap();
        assert!(complete(&second, None).is_err());
        complete(&third, None).unwrap().unwrap();
        // It has its owner, and no claim makes another one.
        assert!(claim(900).is_none());
        super::assert_setup_key_absent_for_test(root.path(), &third);
    }

    fn plant_consumed(root: &std::path::Path) -> String {
        let secret = arm_owner_enrollment(root, "https://home.example", "home.example", 300)
            .unwrap()
            .to_string();
        mutate_auth_state(root, |state| {
            let mut value = serde_json::to_value(state.owner_enrollment.take().unwrap()).unwrap();
            value["phase"] = serde_json::from_str(concat!(
                "{\"phase\":\"Consumed\",\"session_id\":\"auth:legacy\",",
                "\"verification\":{\"ceremony_id\":\"legacy\",\"response_digest\":",
                "[9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9],",
                "\"candidate\":{\"credential\":{\"credential_id\":\"c\",\"public_key\":\"k\",",
                "\"sign_count\":1,\"rp_id\":\"home.example\"},",
                "\"origin\":\"https://home.example\",\"user_verified\":true}}}"
            ))
            .unwrap();
            state.owner_enrollment = serde_json::from_value(value).unwrap();
            Ok(())
        })
        .unwrap();
        secret
    }

    #[test]
    fn legacy_consumed_is_scrubbed_on_the_next_save_and_on_replay() {
        let root = tempfile::tempdir().unwrap();
        plant_consumed(root.path());
        assert!(load_auth_state(root.path())
            .unwrap()
            .owner_enrollment
            .is_some());
        mutate_auth_state(root.path(), |_| Ok(())).unwrap();
        let saved = load_auth_state(root.path()).unwrap();
        assert!(saved.owner_enrollment.is_none());
        assert!(saved.owner_setup_completed_at.is_some());

        let replay = tempfile::tempdir().unwrap();
        let secret = plant_consumed(replay.path());
        let mut identity = elastos_identity::IdentityManager::new(replay.path().into()).unwrap();
        assert!(complete_owner_enrollment_with_intent(
            replay.path(),
            &mut identity,
            &OwnerAdmission {
                origin: "https://home.example",
                rp_id: "home.example",
                claimant: &secret,
                loopback: false,
            },
            "legacy",
            None,
            OwnerEnrollmentCompletion {
                intent: None,
                names: OwnerEnrollmentNames {
                    display_name: None,
                    profile_display_name: None,
                },
            },
            now_ts(),
        )
        .is_err());
        let saved = load_auth_state(replay.path()).unwrap();
        assert!(saved.owner_enrollment.is_none());
        assert!(saved.principals.is_empty());
    }
}

/// A sign-out: the session ends, and one row says that the person did that.
/// Apps tell it from a removed sign-in by the row, so both are one write.
pub(crate) fn sign_out(
    data_dir: &Path,
    session_id: &str,
    now: u64,
    row: RuntimeAuditEventV1,
) -> anyhow::Result<()> {
    if session_id.starts_with("auth:wallet:") {
        // These sessions have a file of their own. Without the row the
        // session has ended all the same.
        revoke_session_grant(data_dir, session_id, now)?;
        if let Err(error) = append_audit_event(data_dir, row) {
            tracing::warn!(%error, "a sign-out has no row in the audit record");
        }
        return Ok(());
    }
    mutate_auth_state(data_dir, |state| {
        end_in_state(data_dir, state, Some((session_id, row)), now)
    })
}

/// A passkey sign-in. `before` is the session this browser had until now, with
/// the row of its sign-out: it ends in the write that begins the new one.
pub(crate) fn sign_in(
    data_dir: &Path,
    request: PasskeySessionRequest<'_>,
    before: Option<(&str, RuntimeAuditEventV1)>,
) -> anyhow::Result<AuthSessionGrantV1> {
    mutate_auth_state(data_dir, |state| {
        let now = now_ts();
        let grant = grant_passkey_session_in_state(data_dir, state, request, now)?;
        end_in_state(data_dir, state, before, now)?;
        Ok(grant)
    })
}

/// Whoever wants to make room on a full disk signs in first, and that is saved.
/// Home gives up its reserve for a passkey that [`sign_in`] lets in, and for no
/// other. The passkey has proved itself, and nothing of this is saved yet. A
/// sign-in on a disk with room makes the reserve again for the next full one.
pub(crate) fn make_room_to_sign_in(
    data_dir: &Path,
    credential: &elastos_identity::StoredCredential,
    origin: &str,
) {
    crate::disk_reserve::give_up_when_full_for(data_dir, || {
        let request = PasskeySessionRequest {
            credential,
            origin,
            user_verified: true,
            display_name: None,
            profile_display_name: None,
            reason: "only a look",
            purpose: super::PasskeySessionPurpose::SignIn,
        };
        super::load_auth_state(data_dir)
            .and_then(|mut state| {
                grant_passkey_session_in_state(data_dir, &mut state, request, now_ts())
            })
            .is_ok()
    });
    crate::disk_reserve::keep(data_dir);
}

/// Ends the session a browser had, with the row of its sign-out. One that has
/// ended in the meantime is over already. A wallet session ends in its own file
/// just before the write of `state`, so a stop between the two leaves neither.
pub(super) fn end_in_state(
    data_dir: &Path,
    state: &mut AuthState,
    before: Option<(&str, RuntimeAuditEventV1)>,
    now: u64,
) -> anyhow::Result<()> {
    let Some((session_id, row)) = before else {
        return Ok(());
    };
    if session_id.starts_with("auth:wallet:") {
        if !wallet_signin::end_session(data_dir, session_id, now)? {
            return Ok(());
        }
    } else {
        let mut sessions = state.sessions.iter_mut();
        let Some(live) = sessions
            .find(|stored| stored.grant.session_id == session_id && stored.revoked_at.is_none())
        else {
            return Ok(());
        };
        live.revoked_at = Some(now);
    }
    push_audit_event(data_dir, state, sign_audit_event(data_dir, row)?)
}
