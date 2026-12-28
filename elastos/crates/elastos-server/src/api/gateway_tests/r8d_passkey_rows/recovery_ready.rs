//! Row 8, recovery readiness. Entry: `recovery_readiness_for_context`
//! (gateway_home_system.rs:6482), which the identity summary and the Home
//! event stream call.

use super::*;

fn readiness(dir: &std::path::Path, ctx: &HomeLaunchTokenContext) -> Value {
    serde_json::to_value(recovery_readiness_for_context(dir, ctx)).unwrap()
}

#[cfg(unix)]
#[test]
fn r8d_child_recovery_readiness_is_answered_for_the_passkey_person() {
    let person = passkey_person(PEOPLE_CAPSULE_ID);
    // The child looks up the protection record in its own auth state
    // (auth_gateway.rs:1390-1393) and finds none.
    let on_child = readiness(person.child.path(), &person.ctx);
    assert_eq!(on_child["status"], "setup_required");
    assert_eq!(on_child["reason"], "recovery_kit_missing");
    // The parent stores the protection record for the same person and root.
    let stored =
        crate::auth::load_principal_root_protection(person.parent.path(), PERSON, ROOT).unwrap();
    assert!(stored.is_some(), "the parent stores the protection");
    person.assert_child_holds_only(&[]);
}

/// A Recovery Kit is imported where the sign-in file is. A child Runtime reads
/// its parent's sign-in file and holds none, so it refuses the import before
/// any session exists, with the person's own Kit and with somebody else's.
/// Recovery therefore never binds an identity to a session of another folder.
#[cfg(unix)]
#[tokio::test]
async fn r8d_child_refuses_a_recovery_kit_and_changes_no_session() {
    use axum::response::IntoResponse;
    let person = passkey_person("system");
    let kit = |dir: &std::path::Path, root: elastos_runtime::auth::PrincipalRootProtectionV1| {
        let archive = root.protectors[0].archive.as_ref().unwrap();
        crate::auth::recovery_kit_from_archive(dir, archive).unwrap()
    };
    let parent = person.parent.path();
    let own = crate::auth::load_principal_root_protection(parent, PERSON, ROOT);
    let own = kit(parent, own.unwrap().unwrap());
    let elsewhere = tempfile::tempdir().unwrap();
    let theirs =
        crate::auth::store_test_principal_root_protection(elsewhere.path(), "person:local:other");
    let theirs = kit(elsewhere.path(), theirs);
    let sessions = |dir: &std::path::Path| {
        serde_json::to_value(crate::auth::load_auth_state(dir).unwrap().sessions).unwrap()
    };
    let before = sessions(person.parent.path());
    let headers = person.route_headers("system");
    // Both say the same: the passkey is not one of this folder's.
    let own_refused = (StatusCode::CONFLICT, crate::agents::PASSKEY_NO_LONGER_NAMES);
    let theirs_refused = (
        StatusCode::FORBIDDEN,
        "recovery root reassignment failed: passkey proof binding not found",
    );
    for (kit, reassign, refused) in [(own, false, own_refused), (theirs, true, theirs_refused)] {
        let bundle = json!({
            "schema": "elastos.full-recovery-bundle/v1", "bundle_id": "bundle:child-recovery",
            "principal_id": kit.principal_id, "localhost_root": kit.localhost_root,
            "data_kit": kit, "wallet_recovery_keys": []
        });
        let body = json!({
            "schema": "elastos.full-recovery-bundle.import.request/v1",
            "principal_id": PERSON, "localhost_root": ROOT, "bundle": bundle,
            "reassign_to_current_principal": reassign,
        })
        .to_string();
        // A fresh approval of exactly this import, so that the refusal below is the
        // child's own and not a missing approval.
        let approval = issue_passkey_step_up_token_for_test(
            person.child.path(),
            headers["x-elastos-home-token"].to_str().unwrap(),
            "system",
            "auth.full-recovery-bundle.import",
            &crate::api::auth_gateway::full_recovery_bundle_import_intent(body.as_bytes()),
        )
        .unwrap();
        let mut headers = headers.clone();
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        headers.insert("x-elastos-step-up-token", approval.parse().unwrap());
        let answer = crate::api::auth_gateway::full_recovery_bundle_import(
            State(person.child_state()),
            headers,
            Bytes::from(body),
        )
        .await
        .into_response();
        let status = answer.status();
        let why = axum::body::to_bytes(answer.into_body(), 1 << 16)
            .await
            .unwrap();
        let why = String::from_utf8(why.to_vec()).unwrap();
        assert_eq!((status, why.as_str()), refused, "reassign {reassign}");
        assert_eq!(sessions(person.child.path()), json!([]));
        assert_eq!(sessions(person.parent.path()), before);
    }
}
