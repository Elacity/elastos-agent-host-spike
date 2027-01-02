use super::*;

#[cfg(unix)]
mod kit_and_clock;
mod recovery_kit_roundtrip;
#[cfg(all(
    feature = "passphrase-unlock",
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
mod wallets_after_the_update;
#[cfg(unix)]
mod what_a_kit_gave;

#[cfg(unix)]
#[test]
fn protected_library_write_keeps_recovery_and_startup_ready() {
    let dir = tempfile::tempdir().unwrap();
    let id = "did:key:z6MkLibraryRecovery";
    let root = crate::auth::store_test_principal_root_protection(dir.path(), id).localhost_root;
    let saved = crate::library::test_object_request(
        dir.path(),
        &json!({
            "op": "write", "principal_id": id,
            "uri": format!("{root}/Documents/note.txt"), "data": "eA=="
        }),
    );
    assert_eq!(saved["status"], "ok", "{saved}");
    let status = crate::api::auth_gateway::principal_root_recovery_status_for_verified_principal(
        dir.path(),
        id,
        &root,
    )
    .unwrap();
    let notices =
        crate::api::auth_gateway::verify_configured_principal_roots_ready(dir.path()).unwrap();
    assert!(
        status.root_encrypted,
        "{:?}, {notices:?}",
        status.required_actions
    );
    assert!(notices.is_empty(), "{notices:?}");
}

fn decode_recorded_wallet_requests(requests: &[serde_json::Value]) -> Vec<WalletProviderRequestV2> {
    requests
        .iter()
        .filter(|request| request.get("op").and_then(Value::as_str) == Some(WALLET_BUS_OPERATION))
        .map(|request| {
            WalletProviderRequestV2::decode_at(
                &serde_json::to_vec(
                    request
                        .get("request")
                        .expect("recorded Wallet Bus request envelope"),
                )
                .unwrap(),
                crate::auth::now_ts(),
            )
            .unwrap()
        })
        .collect()
}

fn assert_wallet_authority(request: &WalletProviderRequestV2, expected: &RuntimeWalletAuthority) {
    let expected = expected.verified_context();
    assert_eq!(request.authority.principal_id, expected.principal_id());
    assert_eq!(request.authority.session_id, expected.session_id());
    assert_eq!(
        request.authority.proof_binding_id.as_deref(),
        expected.proof_binding_id()
    );
    assert_eq!(request.authority.grant_id, expected.grant_id());
    assert_eq!(request.authority.actor, expected.actor());
    assert_eq!(request.authority.launch_id, expected.launch_id());
}

pub(super) async fn export_full_recovery_bundle_response(
    app: &axum::Router,
    data_dir: &std::path::Path,
    authority: &TestPasskeyAuthority,
    principal: &crate::auth::PrincipalRecord,
) -> Response {
    export_kit_with(app, data_dir, authority, principal, json!({})).await
}

/// `more` goes into what the person approves and into the request.
async fn export_kit_with(
    app: &axum::Router,
    data_dir: &std::path::Path,
    authority: &TestPasskeyAuthority,
    principal: &crate::auth::PrincipalRecord,
    more: Value,
) -> Response {
    export_kit_approving(app, data_dir, authority, principal, &more, &more).await
}

async fn export_full_recovery_with_name(
    app: &axum::Router,
    data_dir: &std::path::Path,
    authority: &TestPasskeyAuthority,
    principal: &crate::auth::PrincipalRecord,
    approved_name: Option<&str>,
    submitted_name: Option<&str>,
) -> Response {
    let named =
        |name: Option<&str>| name.map_or(json!({}), |name| json!({"profile_display_name": name}));
    let (approved, submitted) = (named(approved_name), named(submitted_name));
    export_kit_approving(app, data_dir, authority, principal, &approved, &submitted).await
}

/// `approved` goes into what the person approves, `submitted` into the request.
async fn export_kit_approving(
    app: &axum::Router,
    data_dir: &std::path::Path,
    authority: &TestPasskeyAuthority,
    principal: &crate::auth::PrincipalRecord,
    approved: &Value,
    submitted: &Value,
) -> Response {
    let asked = |more: &Value| {
        let mut body = json!({
            "principal_id": authority.principal_id,
            "localhost_root": principal.localhost_root,
            "label": "Recovery test",
            "download_password": null,
        });
        for (name, value) in more.as_object().unwrap() {
            body[name] = value.clone();
        }
        body
    };
    let step_up = step_up_token_for_app_context(
        data_dir,
        SYSTEM_CAPSULE_ID,
        &authority.system_token,
        "auth.full-recovery-bundle.export",
        &asked(approved),
    );
    let mut request = asked(submitted);
    request["schema"] = json!("elastos.full-recovery-bundle.export.request/v1");
    request["step_up_token"] = json!(step_up);
    app.clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/auth/recovery/full-export")
                .header("x-elastos-home-token", authority.system_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(request.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

/// "I have the file", for a kit that this Home gave out.
pub(super) async fn have_recovery_kit_file(
    app: &axum::Router,
    token: &str,
    bundle_id: &Value,
) -> (StatusCode, String) {
    let request = json!({
        "schema": "elastos.full-recovery-bundle.saved.request/v1",
        "bundle_id": bundle_id,
    });
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/auth/recovery/kit-saved")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(request.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

/// A person saves their kit: Home gives it out, and they say that they have it.
pub(super) async fn save_full_recovery_bundle_response(
    app: &axum::Router,
    data_dir: &std::path::Path,
    authority: &TestPasskeyAuthority,
    principal: &crate::auth::PrincipalRecord,
) -> Response {
    let (head, body) = export_full_recovery_bundle_response(app, data_dir, authority, principal)
        .await
        .into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    if head.status == StatusCode::OK {
        let kit: Value = serde_json::from_slice(&body).unwrap();
        let said = have_recovery_kit_file(app, &authority.system_token, &kit["bundle_id"]).await;
        assert_eq!(said.0, StatusCode::OK, "{}", said.1);
    }
    Response::from_parts(head, Body::from(body))
}

#[tokio::test]
async fn full_recovery_export_binds_optional_profile_and_exports_that_identity() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("alex"));
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    elastos_identity::load_or_create_did(dir.path()).unwrap();
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let app = gateway_router(wallet_test_state(dir.path()).await);
    for (approved, submitted) in [
        (None, Some("Alex")),
        (Some("Alex"), None),
        (Some("Alex"), Some("Other")),
        (Some(" "), Some(" ")),
    ] {
        let response = export_full_recovery_with_name(
            &app,
            dir.path(),
            &authority,
            &principal,
            approved,
            submitted,
        )
        .await;
        assert!(response.status().is_client_error());
        assert!(crate::auth::load_principal_root_protection(
            dir.path(),
            &principal.principal_id,
            &principal.localhost_root
        )
        .unwrap()
        .is_none());
    }
    for name in [Some("Alex"), None, Some("Other")] {
        let response =
            export_full_recovery_with_name(&app, dir.path(), &authority, &principal, name, name)
                .await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let bundle: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            bundle["people_identity"]["profile_authority_bundle"]["signed_profile"]["payload"]
                ["display_name"],
            "Alex"
        );
    }
}

async fn create_and_export_raw_full_recovery_bundle(
    app: &axum::Router,
    data_dir: &std::path::Path,
    authority: &TestPasskeyAuthority,
    principal: &crate::auth::PrincipalRecord,
) -> Value {
    let wallet_token = app_token_for_authority(data_dir, WALLET_CAPSULE_ID, authority);
    let create = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/wallet/wallet/managed")
                .header("x-elastos-home-token", wallet_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "chain_namespace": "eip155:20",
                        "label": "Recovery test",
                        "create_new": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create.status(), StatusCode::OK);

    let export = export_full_recovery_bundle_response(app, data_dir, authority, principal).await;
    assert_eq!(export.status(), StatusCode::OK);
    let body = axum::body::to_bytes(export.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn full_recovery_export_marks_handoff_only_after_the_complete_bundle_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("alex"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();

    let unavailable = gateway_router(
        wallet_test_state_with_shared_provider(
            dir.path(),
            Arc::new(RejectingFullRecoveryWalletProvider),
        )
        .await,
    );
    let failed =
        export_full_recovery_bundle_response(&unavailable, dir.path(), &authority, &principal)
            .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let retained = crate::auth::load_principal_root_protection(
        dir.path(),
        &principal.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .expect("System retains the exact staged Recovery Kit after later export failure");
    let retained_protector = retained.protectors.first().unwrap();
    assert!(retained_protector.verified_at.is_none());
    let retained_protector_id = retained_protector.protector_id.clone();
    let retained_archive = retained_protector.archive.clone();

    let ready = gateway_router(wallet_test_state(dir.path()).await);
    let exported =
        export_full_recovery_bundle_response(&ready, dir.path(), &authority, &principal).await;
    assert_eq!(exported.status(), StatusCode::OK);

    let exported: Value = serde_json::from_slice(
        &axum::body::to_bytes(exported.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let protection = || {
        crate::auth::load_principal_root_protection(
            dir.path(),
            &principal.principal_id,
            &principal.localhost_root,
        )
        .unwrap()
        .expect("successful System export keeps root protection")
    };
    // The browser may not have saved the file, and nobody told Home.
    assert!(protection().protectors[0].verified_at.is_none());
    let (readiness, actions) = kit_answers(&ready, &authority).await;
    assert_eq!(readiness["status"], "setup_required", "{readiness}");
    assert_eq!(actions, ["verify_recovery_before_public_guest_hosting"]);
    // Another file, or another person's word, does not make it count.
    let other = passkey_authority_with_profile_role_credential(
        dir.path(),
        "Other",
        crate::auth::RuntimePrincipalRole::Admin,
        "other-person",
    );
    for (token, bundle_id) in [
        (&authority.system_token, &json!("bundle:unknown")),
        (&other.system_token, &exported["bundle_id"]),
    ] {
        let (status, text) = have_recovery_kit_file(&ready, token, bundle_id).await;
        assert_eq!(status, StatusCode::CONFLICT, "{text}");
        assert!(text.ends_with("Save the kit again."), "{text}");
    }
    let (status, text) =
        have_recovery_kit_file(&ready, &authority.people_token, &exported["bundle_id"]).await;
    assert!(status.is_client_error(), "{status} {text}");
    assert!(protection().protectors[0].verified_at.is_none());
    // A second word for the same file is no error.
    for _ in 0..2 {
        let (status, text) =
            have_recovery_kit_file(&ready, &authority.system_token, &exported["bundle_id"]).await;
        assert_eq!(status, StatusCode::OK, "{text}");
    }

    let handed = protection();
    let handed_protector = handed.protectors.first().unwrap();
    assert_eq!(handed_protector.protector_id, retained_protector_id);
    assert_eq!(handed_protector.archive, retained_archive);
    assert!(handed_protector.verified_at.is_some());

    let restarted = gateway_router(test_state(dir.path()));
    let status = restarted
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/auth/recovery/status")
                .header("x-elastos-home-token", authority.system_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status.status(), StatusCode::OK);
    let body = axum::body::to_bytes(status.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["recovery_configured"], true);
    assert!(payload["required_actions"].as_array().unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn full_recovery_setup_preserves_identity_and_requires_successful_profile_coverage() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("alex"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    let _ = elastos_identity::load_or_create_did(dir.path()).unwrap();
    let ready = gateway_router(wallet_test_state(dir.path()).await);
    // An older, verified kit remains useful for the root, but contains no Profile.
    let old = save_full_recovery_bundle_response(&ready, dir.path(), &authority, &principal).await;
    assert_eq!(old.status(), StatusCode::OK);
    let old: Value = serde_json::from_slice(
        &axum::body::to_bytes(old.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(old["included"]["people_identity"], false);
    let (status, _) = super::home_system::home_test_post_json(
        &ready,
        "/api/apps/people/profile",
        &authority.people_token,
        "null",
        json!({"display_name": "Edited Name"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let unavailable = gateway_router(
        wallet_test_state_with_shared_provider(
            dir.path(),
            Arc::new(RejectingFullRecoveryWalletProvider),
        )
        .await,
    );
    let failed =
        export_full_recovery_bundle_response(&unavailable, dir.path(), &authority, &principal)
            .await;
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let profile = crate::collaboration_profile_authority::load_profile_authority(
        dir.path(),
        &principal.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .expect("Profile exists before Wallet export");
    assert_eq!(profile.document().display_name, "Edited Name");
    let status = crate::api::auth_gateway::principal_root_recovery_status_for_verified_principal(
        dir.path(),
        &principal.principal_id,
        &principal.localhost_root,
    )
    .unwrap();
    assert!(status.root_encrypted && status.recovery_configured);
    assert!(status
        .required_actions
        .iter()
        .any(|action| action == "download_recovery_kit_with_profile"));
    let protector_created_at = crate::auth::load_principal_root_protection(
        dir.path(),
        &principal.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .expect("the older Recovery Kit has root protection")
    .protectors
    .first()
    .expect("the older Recovery Kit has a protector")
    .created_at;
    // Profile coverage is rejected if its export time precedes this stored
    // protector. A backward wall-clock step can temporarily cause that case.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        let now = crate::auth::now_ts();
        if now >= protector_created_at {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "wall clock did not reach Recovery Kit protector creation time within 120 seconds: now={now}, created_at={protector_created_at}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let restarted = gateway_router(wallet_test_state(dir.path()).await);
    let (first, second) = tokio::join!(
        save_full_recovery_bundle_response(&restarted, dir.path(), &authority, &principal),
        save_full_recovery_bundle_response(&restarted, dir.path(), &authority, &principal),
    );
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(second.status(), StatusCode::OK);
    let after = crate::collaboration_profile_authority::load_profile_authority(
        dir.path(),
        &principal.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        profile, after,
        "retry never renames or revises an existing Profile"
    );
    let status = crate::api::auth_gateway::principal_root_recovery_status_for_verified_principal(
        dir.path(),
        &principal.principal_id,
        &principal.localhost_root,
    )
    .unwrap();
    assert!(status.required_actions.is_empty());
}

/// "Create Profile and save kit" makes the Profile with the confirmed name. A
/// new Home has no key before its passphrase, so it says `home_locked`, which
/// System shows as "Set a Home passphrase first".
#[cfg(unix)]
#[tokio::test]
async fn full_recovery_setup_makes_the_first_profile_with_the_confirmed_name() {
    let dir = tempfile::tempdir().unwrap();
    let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(dir.path());
    let authority = passkey_authority_with_name(dir.path(), Some("alex"));
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    let _ = elastos_identity::load_or_create_did(dir.path()).unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let export = |confirmed: &'static str, sent: &'static str| {
        let mut request = json!({"principal_id": principal.principal_id, "localhost_root": principal.localhost_root,
            "label": "Recovery Kit", "download_password": null, "profile_display_name": confirmed});
        let step_up = step_up_token_for_app_context(
            dir.path(),
            SYSTEM_CAPSULE_ID,
            &authority.system_token,
            "auth.full-recovery-bundle.export",
            &request,
        );
        request["schema"] = json!("elastos.full-recovery-bundle.export.request/v1");
        request["step_up_token"] = json!(step_up);
        request["profile_display_name"] = json!(sent);
        let request = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri("/api/auth/recovery/full-export")
            .header("x-elastos-home-token", authority.system_token.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(request.to_string()))
            .unwrap();
        let app = app.clone();
        async move {
            let response = app.oneshot(request).await.unwrap();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX);
            (
                status,
                String::from_utf8(body.await.unwrap().to_vec()).unwrap(),
            )
        }
    };
    let name = || {
        crate::collaboration_profile_authority::load_profile_authority(
            dir.path(),
            &principal.principal_id,
            &principal.localhost_root,
        )
        .unwrap()
        .map(|profile| profile.document().display_name.clone())
    };
    let (status, body) = export("Alex", "Alex").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body, "home_locked");
    assert_eq!(name(), None);

    crate::auth::archive_custody::unlock_fixture(dir.path());
    let (status, body) = export("Alex", "Another name").await;
    assert!(
        !status.is_success(),
        "a name the passkey did not confirm: {body}"
    );
    assert_eq!(name(), None);
    let (status, body) = export("Alex", "Alex").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let kit: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(kit["included"]["people_identity"], true);
    assert_eq!(name().as_deref(), Some("Alex"));
    let now = crate::auth::now_ts();
    let session = crate::auth::load_active_session_grant(dir.path(), &authority.session_id, now);
    let person = session.unwrap().principal_did;
    assert!(person.is_some(), "the session knows its person");

    // A Profile that is there already keeps its name.
    let (status, body) = export("Other", "Other").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(name().as_deref(), Some("Alex"));
}

#[cfg(unix)]
#[test]
fn full_recovery_setup_concurrent_initial_profile_keeps_one_key() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("alex"));
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    let _ = elastos_identity::load_or_create_did(dir.path()).unwrap();
    crate::auth::store_test_principal_root_protection(dir.path(), &principal.principal_id);
    let before = crate::api::gateway::gateway_home_runtime::home_state(dir.path());
    let barrier = std::sync::Barrier::new(2);
    let profiles = std::thread::scope(|scope| {
        let create = || {
            barrier.wait();
            crate::collaboration_profile_authority::ensure_initial_profile_authority(
                dir.path(),
                &principal.principal_id,
                &principal.localhost_root,
                &authority.proof_binding_id,
                "Alex",
                crate::auth::now_ts(),
            )
            .unwrap()
        };
        let first = scope.spawn(create);
        let second = scope.spawn(create);
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_eq!(profiles.0, profiles.1);
    assert_eq!(profiles.0.document().revision, 1);
    let after = crate::api::gateway::gateway_home_runtime::home_state(dir.path());
    assert_eq!(
        serde_json::to_value(before.people).unwrap(),
        serde_json::to_value(after.people).unwrap()
    );
}

/// A new Home saves its first kit from the sheet of the passphrase, with the
/// page's own session. There too the kit needs a passkey check for exactly this
/// kit, and one check gives one kit.
#[cfg(unix)]
#[tokio::test]
async fn the_home_page_saves_the_first_kit_only_with_its_own_check() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("alex"));
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let kit = json!({"principal_id": principal.principal_id, "localhost_root": principal.localhost_root,
        "label": "Recovery Kit", "download_password": "under the blue lamp"});
    let mut without_password = kit.clone();
    without_password["download_password"] = Value::Null;
    let check = |capsule: &str, token: &str, kit: &Value| {
        let operation = "auth.full-recovery-bundle.export";
        step_up_token_for_app_context(dir.path(), capsule, token, operation, kit)
    };
    let save = |check: String| {
        let mut request = kit.clone();
        request["schema"] = json!("elastos.full-recovery-bundle.export.request/v1");
        request["step_up_token"] = json!(check);
        app.clone().oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/auth/recovery/full-export")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(request.to_string()))
                .unwrap(),
        )
    };
    for wrong in [
        String::new(),
        check(HOME_CAPSULE_ID, &authority.home_token, &without_password),
        check(SYSTEM_CAPSULE_ID, &authority.system_token, &kit),
    ] {
        assert!(!save(wrong).await.unwrap().status().is_success());
        let made = crate::auth::load_principal_root_protection(
            dir.path(),
            &principal.principal_id,
            &principal.localhost_root,
        );
        assert!(made.unwrap().is_none(), "a refused kit leaves nothing");
    }
    let right = check(HOME_CAPSULE_ID, &authority.home_token, &kit);
    let saved = save(right.clone()).await.unwrap();
    assert_eq!(saved.status(), StatusCode::OK);
    let saved = axum::body::to_bytes(saved.into_body(), usize::MAX).await;
    let saved: Value = serde_json::from_slice(&saved.unwrap()).unwrap();
    assert_eq!(saved["schema"], "elastos.full-recovery-bundle.package/v1");
    assert!(!save(right).await.unwrap().status().is_success());
}

#[cfg(unix)]
#[tokio::test]
async fn full_recovery_export_rejects_changed_intent_and_wrong_actor_before_effects() {
    for wrong_actor in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority_with_name(dir.path(), Some("alex"));
        let principal =
            crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
                .unwrap();
        let _ = elastos_identity::load_or_create_did(dir.path()).unwrap();
        let app = gateway_router(wallet_test_state(dir.path()).await);
        let mut intent = json!({"principal_id": principal.principal_id, "localhost_root": principal.localhost_root,
            "label": "Recovery test", "download_password": null});
        let step_up = step_up_token_for_app_context(
            dir.path(),
            SYSTEM_CAPSULE_ID,
            &authority.system_token,
            "auth.full-recovery-bundle.export",
            &intent,
        );
        if !wrong_actor {
            intent["label"] = json!("Changed");
        }
        intent["schema"] = json!("elastos.full-recovery-bundle.export.request/v1");
        intent["step_up_token"] = json!(step_up);
        let token = if wrong_actor {
            app_token_for_authority(dir.path(), PEOPLE_CAPSULE_ID, &authority)
        } else {
            authority.system_token.clone()
        };
        let response = app
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/auth/recovery/full-export")
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(intent.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(!response.status().is_success());
        assert!(crate::auth::load_principal_root_protection(
            dir.path(),
            &principal.principal_id,
            &principal.localhost_root
        )
        .unwrap()
        .is_none());
        assert!(
            crate::collaboration_profile_authority::load_profile_authority(
                dir.path(),
                &principal.principal_id,
                &principal.localhost_root
            )
            .unwrap()
            .is_none()
        );
    }
}

struct RejectingFullRecoveryWalletProvider;

#[async_trait::async_trait]
impl Provider for RejectingFullRecoveryWalletProvider {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider(
            "rejecting recovery test provider supports only raw requests".into(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }

    fn name(&self) -> &'static str {
        "rejecting-full-recovery-wallet-provider"
    }

    async fn send_raw(
        &self,
        _request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        Err(ProviderError::Provider(
            "simulated Wallet recovery export failure".into(),
        ))
    }
}

/// The passkey approves these exact bytes, then they are sent.
async fn post_full_recovery_bundle_import(
    app: &axum::Router,
    data_dir: &std::path::Path,
    token: &str,
    body_json: Value,
    terminal_retry_token: Option<&str>,
) -> Response {
    let body_bytes = body_json.to_string();
    let intent =
        crate::api::auth_gateway::full_recovery_bundle_import_intent(body_bytes.as_bytes());
    let step_up = step_up_token_for_app_context(
        data_dir,
        SYSTEM_CAPSULE_ID,
        token,
        "auth.full-recovery-bundle.import",
        &intent,
    );
    let mut request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri("/api/auth/recovery/full-import")
        .header("x-elastos-home-token", token)
        .header("x-elastos-step-up-token", step_up)
        .header(CONTENT_TYPE, "application/json");
    if let Some(terminal_retry_token) = terminal_retry_token {
        request = request.header("x-elastos-recovery-terminal", terminal_retry_token);
    }
    app.clone()
        .oneshot(request.body(Body::from(body_bytes)).unwrap())
        .await
        .unwrap()
}

async fn import_raw_full_recovery_bundle(
    app: &axum::Router,
    data_dir: &std::path::Path,
    token: &str,
    principal_id: &str,
    localhost_root: &str,
    bundle: &Value,
    reassign: bool,
) -> (StatusCode, Value) {
    import_raw_full_recovery_bundle_with_terminal_retry(
        app,
        data_dir,
        token,
        (principal_id, localhost_root),
        bundle,
        reassign,
        None,
    )
    .await
}

#[tokio::test]
async fn full_recovery_import_rebuilds_profile_contexts_without_restart() {
    use super::home_system::{home_test_get_json, home_test_post_json};

    for register_sync_before_import in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority_with_profile(dir.path(), "Saved Name");
        let principal =
            crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
                .unwrap();
        let mut state = wallet_test_state(dir.path()).await;
        let (key, _) = elastos_identity::load_or_create_did(dir.path()).unwrap();
        let (trusted_key, _) = elastos_runtime::signature::generate_keypair();
        let service = crate::collaboration_discovery_runtime::CollaborationDiscoveryService::new(
            ed25519_dalek::SigningKey::from_bytes(&key.to_bytes()),
            super::home_system::configured_discovery_network_profile_for_test(
                &trusted_key,
                "kit-import-profile",
            ),
            state.provider_registry.clone().unwrap(),
        )
        .await
        .unwrap();
        state.collaboration_discovery_service = Some(service.clone());
        let app = gateway_router(state);
        let exported =
            export_full_recovery_bundle_response(&app, dir.path(), &authority, &principal).await;
        assert_eq!(exported.status(), StatusCode::OK);
        let exported: Value = serde_json::from_slice(
            &axum::body::to_bytes(exported.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let bundle = &exported;
        assert_eq!(exported["included"]["people_identity"], true);
        let (status, body) = home_test_post_json(
            &app,
            "/api/apps/people/profile",
            &authority.people_token,
            "null",
            json!({"display_name": "Changed Name"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            service.register_runtime_owned_contexts(dir.path()).unwrap(),
            1
        );
        if register_sync_before_import {
            let (status, body) = home_test_post_json(
                &app,
                "/api/apps/home/launch",
                &authority.home_token,
                "http://localhost:61180",
                json!({"target": "people"}),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        let before = service.registered_context_snapshot_for_test();
        assert_eq!(before["direct"][0]["profile_revision"], 2);
        assert_eq!(before["profile_updates"][0]["profile_revision"], 2);
        let stale_revision = crate::collaboration_profile_authority::load_profile_authority(
            dir.path(),
            &principal.principal_id,
            &principal.localhost_root,
        )
        .unwrap()
        .unwrap();
        assert_eq!(stale_revision.document().revision, 2);
        // The stored Profile is lost, so the Kit's older one is all there is and
        // comes back while memory still holds the newer one.
        std::fs::remove_file(
            crate::collaboration_profile_authority::profile_authority_path(
                dir.path(),
                &principal.localhost_root,
            )
            .unwrap(),
        )
        .unwrap();

        let (status, body) = import_raw_full_recovery_bundle(
            &app,
            dir.path(),
            &authority.system_token,
            &principal.principal_id,
            &principal.localhost_root,
            bundle,
            false,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["people_identity_restore"]["status"], "restored",
            "{body}"
        );
        // This is the tester's first failure after System reports success.
        for target in [INBOX_CAPSULE_ID, "people"] {
            let (status, body) = home_test_post_json(
                &app,
                "/api/apps/home/launch",
                &authority.home_token,
                "http://localhost:61180",
                json!({"target": target}),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{target}: {body}");
        }
        let (status, body) = home_test_get_json(
            &app,
            "/api/apps/people/summary",
            &authority.people_token,
            "null",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["identity"]["profile"]["display_name"], "Saved Name");
        let after = service.registered_context_snapshot_for_test();
        for kind in ["sync", "direct", "profile_updates"] {
            assert_eq!(after[kind][0]["profile_revision"], 1, "{after}");
        }
        // The revision 2 Profile is the one the import replaced. Registration
        // must refuse it, and the owner must still be able to rename.
        let device = crate::collaboration_profile_authority::load_existing_device_did(dir.path())
            .unwrap()
            .unwrap();
        let stale_store = std::sync::Arc::new(
            crate::collaboration_contact_store::CollaborationContactStore::new(
                dir.path(),
                &principal.principal_id,
                &principal.localhost_root,
                service.network_profile(),
                &stale_revision,
                &device,
            )
            .unwrap(),
        );
        let refuse = |label: &str, result: Result<(), anyhow::Error>| match result {
            Ok(()) => panic!("{label} accepted revision 2 after import"),
            Err(error) => {
                let text = error.to_string();
                assert!(
                    text.contains("Profile context no longer matches disk authority"),
                    "{label} refused with {text}"
                );
            }
        };
        refuse(
            "direct message map",
            service
                .direct_message_service()
                .register_runtime_owned_context(
                    stale_store.clone(),
                    stale_revision.clone(),
                    &authority.proof_binding_id,
                ),
        );
        refuse(
            "profile update map",
            service
                .profile_update_service()
                .register_runtime_owned_context(
                    stale_store.clone(),
                    stale_revision.clone(),
                    &authority.proof_binding_id,
                ),
        );
        refuse(
            "profile update session map",
            service.profile_update_service().register_context(
                stale_store,
                stale_revision,
                Some(&authority.proof_binding_id),
            ),
        );
        let after_refusal = service.registered_context_snapshot_for_test();
        for kind in ["sync", "direct", "profile_updates"] {
            assert_eq!(
                after_refusal[kind][0]["profile_revision"], 1,
                "{after_refusal}"
            );
        }
        let (status, body) = home_test_post_json(
            &app,
            "/api/apps/people/profile",
            &authority.people_token,
            "null",
            json!({"display_name": "Renamed After Import"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        for target in [INBOX_CAPSULE_ID, "people"] {
            let (status, body) = home_test_post_json(
                &app,
                "/api/apps/home/launch",
                &authority.home_token,
                "http://localhost:61180",
                json!({"target": target}),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{target}: {body}");
        }
        let after_rename = service.registered_context_snapshot_for_test();
        for kind in ["sync", "direct", "profile_updates"] {
            assert_eq!(
                after_rename[kind][0]["profile_revision"], 2,
                "{after_rename}"
            );
        }
    }
}

/// A Kit is a copy from an earlier day. Importing it on the Home where the
/// Profile and contacts went on keeps what was changed since.
#[tokio::test]
async fn an_older_recovery_kit_keeps_the_newer_profile_and_contacts() {
    import_an_older_kit(false).await;
}

/// Contacts that are gone come back from the Kit, and Home says so.
#[tokio::test]
async fn an_older_recovery_kit_brings_lost_contacts_back() {
    import_an_older_kit(true).await;
}

async fn import_an_older_kit(contacts_lost: bool) {
    use crate::collaboration_contact_store::{
        export_contact_store_state_for_recovery, CollaborationContactStore,
    };
    use crate::collaboration_profile_authority::load_profile_authority;
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let authority = passkey_authority_with_profile(dir, "Saved Name");
    let principal =
        crate::auth::load_principal_for_proof_binding(dir, &authority.proof_binding_id).unwrap();
    let (id, root) = (&principal.principal_id, &principal.localhost_root);
    let app = gateway_router(wallet_test_state(dir).await);
    let (_, device) = elastos_identity::load_or_create_did(dir).unwrap();
    let (trusted_key, _) = elastos_runtime::signature::generate_keypair();
    let network = super::home_system::configured_discovery_network_profile_for_test(
        &trusted_key,
        "older-kit",
    );
    let profile = || load_profile_authority(dir, id, root).unwrap().unwrap();
    let contacts = || export_contact_store_state_for_recovery(dir, id, root).unwrap();
    let store = |profile| {
        CollaborationContactStore::new(dir, id, root, network.clone(), &profile, &device).unwrap()
    };
    let now = now_ts();
    store(profile()).set_discovery_enabled(true, now).unwrap();
    let saved = create_and_export_raw_full_recovery_bundle(&app, dir, &authority, &principal).await;
    let bundle = saved.get("bundle").unwrap_or(&saved);
    assert!(bundle["people_identity"]["contact_store_state"].is_object());

    crate::collaboration_profile_authority::update_profile_authority(
        dir,
        id,
        root,
        &authority.proof_binding_id,
        "Changed Name",
        None,
        now_ts(),
    )
    .unwrap();
    store(profile()).set_discovery_enabled(false, now).unwrap();
    let newer = contacts();
    assert_ne!(
        newer.as_ref(),
        bundle["people_identity"].get("contact_store_state")
    );

    if contacts_lost {
        let uri = format!("{root}/.AppData/ElastOS/People/contact-state.json");
        let path = elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).unwrap();
        std::fs::remove_file(path).unwrap();
    }

    let (status, body) = import_raw_full_recovery_bundle(
        &app,
        dir,
        &authority.system_token,
        id,
        root,
        bundle,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["people_identity_restore"]["status"], "restored",
        "{body}"
    );
    let told = body["people_identity_restore"]["reason"].as_str().unwrap();
    let of_contacts = match contacts_lost {
        true => "so it stayed. Your contacts came from the Recovery Kit.",
        false => "so it stayed. Your contacts stayed too.",
    };
    assert!(told.ends_with(of_contacts), "{told}");
    assert_eq!(profile().document().display_name, "Changed Name");
    assert_eq!(profile().document().revision, 2);
    let expected = match contacts_lost {
        true => bundle["people_identity"]
            .get("contact_store_state")
            .cloned(),
        false => newer,
    };
    assert_eq!(contacts(), expected);
}

/// The person's own Home: a Profile, a kit saved from it, and what they did
/// after they saved it.
struct HomeWithKit {
    dir: tempfile::TempDir,
    app: axum::Router,
    authority: TestPasskeyAuthority,
    root: String,
    kit: Value,
}

impl HomeWithKit {
    async fn new(contact_in_kit: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority_with_profile(dir.path(), "Name In The Kit");
        let principal =
            crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
                .unwrap();
        let app = gateway_router(wallet_test_state(dir.path()).await);
        let mut home = Self {
            dir,
            app,
            authority,
            root: principal.localhost_root.clone(),
            kit: Value::Null,
        };
        if contact_in_kit {
            home.add_contact();
        }
        let exported = save_full_recovery_bundle_response(
            &home.app,
            home.dir.path(),
            &home.authority,
            &principal,
        )
        .await;
        assert_eq!(exported.status(), StatusCode::OK);
        let exported = axum::body::to_bytes(exported.into_body(), usize::MAX)
            .await
            .unwrap();
        home.kit = serde_json::from_slice(&exported).unwrap();
        home
    }

    fn profile(
        &self,
    ) -> crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument {
        load_profile_for_authority(self.dir.path(), &self.authority)
    }

    fn contacts(&self) -> crate::collaboration_contact_store::CollaborationContactStore {
        let (trusted_key, _) = elastos_runtime::signature::generate_keypair();
        crate::collaboration_contact_store::CollaborationContactStore::new(
            self.dir.path(),
            &self.authority.principal_id,
            &self.root,
            super::home_system::configured_discovery_network_profile_for_test(
                &trusted_key,
                super::remote_model::NETWORK,
            ),
            &self.profile(),
            &elastos_identity::load_or_create_did(self.dir.path())
                .unwrap()
                .1,
        )
        .unwrap()
    }

    fn contact_count(&self) -> usize {
        self.contacts().snapshot().unwrap().contacts().len()
    }

    fn add_contact(&self) {
        let contact = tempfile::tempdir().unwrap();
        let (owner_key, _) = elastos_identity::load_or_create_did(self.dir.path()).unwrap();
        let (contact_key, contact_did) =
            elastos_identity::load_or_create_did(contact.path()).unwrap();
        super::remote_model::accept_seed_contact(
            &self.contacts(),
            &owner_key,
            &self.profile(),
            &contact_key,
            &contact_did,
        );
    }

    fn rename(&self, name: &str) {
        crate::collaboration_profile_authority::update_profile_authority(
            self.dir.path(),
            &self.authority.principal_id,
            &self.root,
            &self.authority.proof_binding_id,
            name,
            None,
            now_ts(),
        )
        .unwrap();
    }

    fn profile_path(&self) -> std::path::PathBuf {
        crate::collaboration_profile_authority::profile_authority_path(self.dir.path(), &self.root)
            .unwrap()
    }

    /// `reassign` is what the sign-in screen sends after a lost passkey; System
    /// sends the import without it.
    async fn recover(&self, reassign: bool) -> Value {
        let (status, body) = import_raw_full_recovery_bundle(
            &self.app,
            self.dir.path(),
            &self.authority.system_token,
            &self.authority.principal_id,
            &self.root,
            &self.kit,
            reassign,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let people = body["people_identity_restore"].clone();
        assert_eq!(people["status"], "restored", "{body}");
        people
    }
}

/// The owner saves a kit in January, adds a contact and a new name until June,
/// loses the passkey and recovers with the January kit on the same Home.
#[tokio::test]
async fn recovery_keeps_a_profile_and_contacts_the_kit_is_not_newer_than() {
    for reassign in [true, false] {
        let home = HomeWithKit::new(false).await;
        home.rename("Name Since The Kit");
        home.add_contact();
        let before = home.profile();

        let people = home.recover(reassign).await;

        assert_eq!(home.profile(), before, "reassign={reassign}");
        assert_eq!(home.contact_count(), 1, "reassign={reassign}");
        assert_eq!(people["profile_kept"], true, "{people}");
        assert_eq!(people["contact_store_kept"], true, "{people}");
        assert_eq!(people["contact_store_restored"], false, "{people}");
        assert_eq!(people["rebound_device"], false, "{people}");
    }
    // The same revision: a contact made after the kit was saved stays too.
    let home = HomeWithKit::new(false).await;
    home.add_contact();
    let people = home.recover(true).await;
    assert_eq!(home.contact_count(), 1);
    assert_eq!(people["profile_kept"], true, "{people}");
}

/// A kit whose Profile does not verify is not called restored, and the Profile
/// and contacts of this Home stay as they are.
#[tokio::test]
async fn recovery_refuses_an_unusable_profile_in_the_kit_beside_a_good_one() {
    let home = HomeWithKit::new(true).await;
    let before = home.profile();
    let signed = "/signed_profile/payload/revision";
    for (field, value) in [
        (signed, Value::Null),
        (signed, json!("1")),
        ("/signed_profile/signature", json!("00".repeat(64))),
        ("/profile_signing_seed_hex", json!("11".repeat(32))),
    ] {
        let mut kit = home.kit.clone();
        *kit.pointer_mut(&format!("/people_identity/profile_authority_bundle{field}"))
            .unwrap() = value;
        let (status, body) = import_raw_full_recovery_bundle(
            &home.app,
            home.dir.path(),
            &home.authority.system_token,
            &home.authority.principal_id,
            &home.root,
            &kit,
            false,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{field}: {body}");
        let people = &body["people_identity_restore"];
        assert_eq!(people["status"], "incomplete", "{field}: {body}");
        assert_eq!(
            people["reason"], "the Profile in this Recovery Kit cannot be used",
            "{field}: {body}"
        );
        assert_eq!(home.profile(), before, "{field}");
        assert_eq!(home.contact_count(), 1, "{field}");
    }
}

/// A later version can give a kit a part that this one does not know. This version
/// says so every time, and never records that import as a whole one: the later
/// version then takes the part from the same kit.
#[tokio::test]
async fn a_kit_with_an_unknown_part_is_never_called_complete() {
    let mut home = HomeWithKit::new(true).await;
    let whole = home.kit.clone();
    home.kit["of_tomorrow"] = json!([{ "id": "aa".repeat(32), "key": "AAAA" }]);
    let import = |kit: Value| {
        let home = &home;
        async move {
            let (status, body) = import_raw_full_recovery_bundle(
                &home.app,
                home.dir.path(),
                &home.authority.system_token,
                &home.authority.principal_id,
                &home.root,
                &kit,
                false,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body
        }
    };
    let outcomes = |kind: &str| {
        let kind = format!("auth.full_recovery_bundle.{kind}");
        crate::auth::load_auth_state(home.dir.path())
            .unwrap()
            .audit
            .into_iter()
            .filter(|event| event.event_type == kind)
            .count()
    };
    for _ in 0..2 {
        let body = import(home.kit.clone()).await;
        let left = body["left_in_kit"]
            .as_str()
            .expect("what stayed in the kit");
        assert!(
            left.starts_with("Not everything in this Recovery Kit came back.")
                && left.contains("a part that this version of Home does not know. Keep this kit"),
            "{left}"
        );
        assert_eq!(body["wallet_restore"]["status"], "complete", "{body}");
        assert_eq!(body["runtime_audit"]["status"], "complete", "{body}");
        assert_eq!(
            (outcomes("imported"), outcomes("import_incomplete")),
            (0, 1)
        );
    }

    // The empty list that 2.1 writes for everybody else is nothing to tell, and
    // such a kit is the same kit: its import is on record already.
    let mut empty = whole.clone();
    empty["creator_recovery_wraps"] = json!([]);
    for kit in [whole, empty] {
        let body = import(kit).await;
        assert!(body.get("left_in_kit").is_none(), "{body}");
    }
    assert_eq!(
        (outcomes("imported"), outcomes("import_incomplete")),
        (1, 1)
    );

    // Without the record of this import nothing asks for its end alone: the whole
    // kit is read again.
    let mut another = home.kit.clone();
    another["bundle_id"] = json!("bundle:another");
    crate::auth::inject_recovery_reassignment_test_fault(
        home.dir.path(),
        crate::auth::RecoveryReassignmentTestFault::PostCommitOutcomeAudit,
    );
    let body = import(another).await;
    assert_eq!(body["runtime_audit"]["status"], "incomplete", "{body}");
    assert!(body["runtime_audit"].get("retry_token").is_none(), "{body}");
}

/// A Recovery Kit that 2.1.0-rc.4 saved brings the account and the keys of what its
/// owner published into a new Home, whole, and a second time without a word.
#[cfg(unix)]
#[tokio::test]
async fn a_kit_of_2_1_brings_creators_keys_back() {
    let old = crate::home_of_2_1_fixture::HomeOf21::open("kit");
    let kit: Value =
        serde_json::from_slice(&std::fs::read(old.dir.join("the-kit.json")).unwrap()).unwrap();
    let names = old.names("protected-content/creator-recovery-wraps");
    let [name] = names.as_slice() else {
        panic!("one key: {names:?}");
    };
    let wrap = format!("protected-content/creator-recovery-wraps/{name}");
    let key = std::fs::read(old.dir.join(&wrap)).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let admin = passkey_authority_with_name_role_credential(
        dir.path(),
        Some("Anna"),
        crate::auth::RuntimePrincipalRole::Admin,
        "kit-of-2-1",
    );
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let here =
        crate::auth::load_principal_for_proof_binding(dir.path(), &admin.proof_binding_id).unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let (status, body) = import_raw_full_recovery_bundle(
        &app,
        dir.path(),
        &admin.system_token,
        &here.principal_id,
        &here.localhost_root,
        &kit,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["principal_id"], kit["principal_id"], "{body}");
    assert_eq!(body["localhost_root"], kit["localhost_root"], "{body}");
    assert_eq!(body["wallet_restore"]["status"], "complete", "{body}");
    assert_eq!(body["runtime_audit"]["status"], "complete", "{body}");
    assert!(body.get("left_in_kit").is_none(), "{body}");
    assert_eq!(std::fs::read(dir.path().join(&wrap)).unwrap(), key);
}

/// What did not come back once may come back later from the same kit, also in the
/// same session.
#[tokio::test]
async fn an_unfinished_import_does_not_stand_in_the_way_of_the_next_one() {
    let home = HomeWithKit::new(true).await;
    let mut kit = home.kit.clone();
    *kit.pointer_mut("/people_identity/profile_authority_bundle/signed_profile/signature")
        .unwrap() = json!("00".repeat(64));
    for _ in 0..2 {
        let (status, body) = import_raw_full_recovery_bundle(
            &home.app,
            home.dir.path(),
            &home.authority.system_token,
            &home.authority.principal_id,
            &home.root,
            &kit,
            false,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["people_identity_restore"]["status"], "incomplete",
            "{body}"
        );
        assert_eq!(body["runtime_audit"]["status"], "complete", "{body}");
    }
}

/// The label of a protected file stays whole; its contents no longer open.
fn make_unreadable(path: &std::path::Path) {
    let text = std::fs::read_to_string(path).unwrap();
    let file: Value = serde_json::from_str(&text).unwrap();
    let body = file["ciphertext"].as_str().unwrap();
    let first = if body.starts_with('A') { 'B' } else { 'A' };
    let text = text.replacen(body, &format!("{first}{}", &body[1..]), 1);
    std::fs::write(path, text).unwrap();
}

/// Only what this Home no longer has, or can no longer read, comes from the kit.
#[tokio::test]
async fn recovery_takes_from_the_kit_only_what_is_missing_or_damaged() {
    for damaged in [false, true] {
        let lose = |path: &std::path::Path| {
            if !damaged {
                return std::fs::remove_file(path).unwrap();
            }
            make_unreadable(path);
        };
        // The contacts are lost, the Profile is not.
        let home = HomeWithKit::new(true).await;
        home.rename("Name Since The Kit");
        let before = home.profile();
        let contacts = elastos_common::localhost::rooted_localhost_fs_path(
            home.dir.path(),
            &format!("{}/.AppData/ElastOS/People/contact-state.json", home.root),
        )
        .unwrap();
        lose(&contacts);
        let people = home.recover(true).await;
        assert_eq!(home.profile(), before);
        assert_eq!(home.contact_count(), 1, "{people}");
        assert_eq!(people["profile_kept"], true, "{people}");
        assert_eq!(people["contact_store_kept"], false, "{people}");
        assert_eq!(people["contact_store_restored"], true, "{people}");

        // The Profile is lost, the contacts are not.
        let home = HomeWithKit::new(false).await;
        home.add_contact();
        let before = home.profile();
        lose(&home.profile_path());
        let people = home.recover(true).await;
        assert_eq!(home.profile(), before);
        assert_eq!(home.contact_count(), 1, "{people}");
        assert_eq!(people["profile_kept"], false, "{people}");
        assert_eq!(people["contact_store_kept"], true, "{people}");
    }
    // This Home is older than the kit, so the kit's Profile and contacts come back.
    let home = HomeWithKit::new(false).await;
    let older = std::fs::read(home.profile_path()).unwrap();
    home.rename("Name In The Later Kit");
    home.add_contact();
    let later = home.profile();
    let principal = crate::auth::load_principal_for_proof_binding(
        home.dir.path(),
        &home.authority.proof_binding_id,
    )
    .unwrap();
    let kit = export_full_recovery_bundle_response(
        &home.app,
        home.dir.path(),
        &home.authority,
        &principal,
    )
    .await;
    let kit = axum::body::to_bytes(kit.into_body(), usize::MAX)
        .await
        .unwrap();
    let home = HomeWithKit {
        kit: serde_json::from_slice(&kit).unwrap(),
        ..home
    };
    std::fs::write(home.profile_path(), older).unwrap();
    let people = home.recover(true).await;
    assert_eq!(home.profile(), later);
    assert_eq!(home.contact_count(), 1);
    assert_eq!(people["profile_kept"], false, "{people}");
    assert_eq!(people["contact_store_restored"], true, "{people}");
}

/// This Home is older than the kit: its Profile, and its contacts. Power goes at
/// every write of the import, and the next import still brings the kit's contacts.
#[cfg(unix)]
#[tokio::test]
async fn an_import_goes_on_after_a_stop_at_any_of_its_writes() {
    use elastos_common::durable_file::stop_after;
    let home = HomeWithKit::new(true).await;
    let dir = home.dir.path().to_path_buf();
    let contacts_path = elastos_common::localhost::rooted_localhost_fs_path(
        &dir,
        &format!("{}/.AppData/ElastOS/People/contact-state.json", home.root),
    )
    .unwrap();
    let older: Vec<_> = [home.profile_path(), contacts_path]
        .into_iter()
        .map(|path| (std::fs::read(&path).unwrap(), path))
        .collect();
    let contacts = || {
        crate::collaboration_contact_store::export_contact_store_state_for_recovery(
            &dir,
            &home.authority.principal_id,
            &home.root,
        )
        .unwrap()
        .unwrap()
    };
    let older_contacts = contacts();
    home.rename("Name In The Later Kit");
    home.contacts()
        .set_discovery_enabled(older_contacts["discovery_enabled"] != true, now_ts())
        .unwrap();
    let (later, later_contacts) = (home.profile(), contacts());
    assert_ne!(older_contacts, later_contacts);
    let principal =
        crate::auth::load_principal_for_proof_binding(&dir, &home.authority.proof_binding_id)
            .unwrap();
    let kit =
        export_full_recovery_bundle_response(&home.app, &dir, &home.authority, &principal).await;
    let kit = axum::body::to_bytes(kit.into_body(), usize::MAX)
        .await
        .unwrap();
    let kit: Value = serde_json::from_slice(&kit).unwrap();
    assert_eq!(
        kit["people_identity"]["contact_store_state"],
        later_contacts
    );
    let import = || {
        crate::api::auth_gateway::restore_people_identity_for_test(
            &dir,
            &kit,
            &home.authority.principal_id,
            &home.root,
            &home.authority.proof_binding_id,
        )
    };
    for steps in 0.. {
        assert!(steps < 40, "the import has no place to stop it");
        for (bytes, path) in &older {
            std::fs::write(path, bytes).unwrap();
        }
        assert_eq!(contacts(), older_contacts);
        let done = stop_after(steps, import);
        // In between, Home opens the contacts beside the Profile that is there.
        assert_eq!(home.contact_count(), 1, "step {steps}");
        let people = import();
        assert_eq!(people["status"], "restored", "step {steps}: {people}");
        assert_eq!(home.profile(), later, "step {steps}");
        assert_eq!(contacts(), later_contacts, "step {steps}: {people}");
        if done.is_some() {
            assert!(steps >= 8, "both files were written in {steps} steps");
            break;
        }
    }
}

/// Contacts in a kit that Home cannot read do not hold the kit's Profile back.
#[cfg(unix)]
#[tokio::test]
async fn unreadable_contacts_in_a_later_kit_still_leave_its_profile() {
    let mut home = HomeWithKit::new(true).await;
    let older = std::fs::read(home.profile_path()).unwrap();
    home.rename("Name In The Later Kit");
    let later = home.profile();
    let principal = crate::auth::load_principal_for_proof_binding(
        home.dir.path(),
        &home.authority.proof_binding_id,
    )
    .unwrap();
    let kit = export_full_recovery_bundle_response(
        &home.app,
        home.dir.path(),
        &home.authority,
        &principal,
    )
    .await;
    let kit = axum::body::to_bytes(kit.into_body(), usize::MAX)
        .await
        .unwrap();
    home.kit = serde_json::from_slice(&kit).unwrap();
    home.kit["people_identity"]["contact_store_state"]["schema"] = json!("another/v9");
    std::fs::write(home.profile_path(), older).unwrap();
    let people = crate::api::auth_gateway::restore_people_identity_for_test(
        home.dir.path(),
        &home.kit,
        &home.authority.principal_id,
        &home.root,
        &home.authority.proof_binding_id,
    );
    assert_eq!(people["status"], "incomplete", "{people}");
    assert_eq!(home.profile(), later);
    assert_eq!(home.contact_count(), 1);
}

/// What Home and System say about the kit: the summary's readiness and the
/// status route's actions.
async fn kit_answers(app: &axum::Router, authority: &TestPasskeyAuthority) -> (Value, Vec<String>) {
    kit_answers_for(app, &authority.home_token, &authority.system_token).await
}

async fn kit_answers_for(
    app: &axum::Router,
    home_token: &str,
    system_token: &str,
) -> (Value, Vec<String>) {
    let (status, summary) = super::home_system::home_test_get_json(
        app,
        "/api/apps/home/summary",
        home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    let (status, recovery) = super::home_system::home_test_get_json(
        app,
        "/api/auth/recovery/status",
        system_token,
        "null",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{recovery}");
    (
        summary["identity"]["recovery_readiness"].clone(),
        serde_json::from_value(recovery["required_actions"].clone()).unwrap(),
    )
}

fn kit_ready() -> (Value, Vec<String>) {
    let ready = json!({"schema": "elastos.recovery.readiness/v1", "status": "ready"});
    (ready, Vec::new())
}

fn kit_lacks_a_wallet_key() -> (Value, Vec<String>) {
    (
        json!({
            "schema": "elastos.recovery.readiness/v1",
            "status": "setup_required",
            "reason": "recovery_kit_outdated",
        }),
        vec!["download_recovery_kit_with_wallet_keys".to_string()],
    )
}

/// Home has no list of what the last kit holds, so the person reads that it asks once, and
/// not that something was made since.
fn kit_has_no_list() -> (Value, Vec<String>) {
    let (readiness, mut actions) = kit_lacks_a_wallet_key();
    actions.push("name_wallet_keys_of_recovery_kit".to_string());
    (readiness, actions)
}

/// The rows Wallet keeps for its keys: whose, made or imported when, deleted when.
#[cfg(unix)]
fn write_wallet_keys(dir: &std::path::Path, keys: &[(&str, u64, Option<u64>)]) {
    let wallet = dir.join("ElastOS/SystemServices/Wallet");
    std::fs::create_dir_all(&wallet).unwrap();
    let keys: Vec<Value> = keys
        .iter()
        .map(|(principal_id, created_at, revoked_at)| {
            let mut key = json!({"principal_id": principal_id, "created_at": created_at});
            if let Some(revoked_at) = revoked_at {
                key["revoked_at"] = json!(revoked_at);
            }
            key
        })
        .collect();
    std::fs::write(
        wallet.join("wallet-state.json"),
        json!({ "managed_wallets": keys }).to_string(),
    )
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_kit_without_every_wallet_key_is_out_of_date() {
    let home = HomeWithKit::new(false).await;
    let (dir, person) = (home.dir.path(), home.authority.principal_id.as_str());
    let protection = crate::auth::load_principal_root_protection(dir, person, &home.root)
        .unwrap()
        .unwrap();
    let saved = protection.protectors[0]
        .profile_coverage
        .as_ref()
        .unwrap()
        .exported_at;
    assert_eq!(kit_answers(&home.app, &home.authority).await, kit_ready());
    // In the kit, deleted since, or somebody else's: the kit is still current.
    let covered = [
        (person, saved - 1, None),
        (person, saved + 1, Some(saved + 2)),
        ("person:local:somebody-else", saved + 1, None),
    ];
    write_wallet_keys(dir, &covered);
    assert_eq!(kit_answers(&home.app, &home.authority).await, kit_ready());
    // Made after the kit, or too close to it to tell.
    for made in [saved + 1, saved] {
        write_wallet_keys(dir, &[covered[0], (person, made, None)]);
        assert_eq!(
            kit_answers(&home.app, &home.authority).await,
            kit_lacks_a_wallet_key()
        );
    }
    // A new kit has the key. The word for the earlier file, said again after
    // that, takes nothing away.
    while now_ts() <= saved {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let principal =
        crate::auth::load_principal_for_proof_binding(dir, &home.authority.proof_binding_id)
            .unwrap();
    let kit = save_full_recovery_bundle_response(&home.app, dir, &home.authority, &principal).await;
    assert_eq!(kit.status(), StatusCode::OK);
    assert_eq!(kit_answers(&home.app, &home.authority).await, kit_ready());
    let earlier = &home.kit["bundle_id"];
    let said = have_recovery_kit_file(&home.app, &home.authority.system_token, earlier).await;
    assert_eq!(said.0, StatusCode::OK, "{}", said.1);
    assert_eq!(kit_answers(&home.app, &home.authority).await, kit_ready());
    // Home does not call a kit ready when it cannot read which keys there are.
    std::fs::write(
        dir.join("ElastOS/SystemServices/Wallet/wallet-state.json"),
        "damaged",
    )
    .unwrap();
    let (readiness, actions) = kit_answers(&home.app, &home.authority).await;
    assert_eq!(readiness["status"], "unavailable");
    assert_eq!(actions, ["check_wallet_keys"]);
}

/// Without a Profile, Home has no record of when a kit left it, so it does not
/// say that the kit has the Wallet keys.
#[cfg(unix)]
#[tokio::test]
async fn a_kit_saved_without_a_profile_is_not_ready_beside_a_wallet_key() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    assert_eq!(kit_answers(&app, &authority).await, kit_ready());
    write_wallet_keys(dir.path(), &[(&authority.principal_id, 1, None)]);
    assert_eq!(kit_answers(&app, &authority).await, kit_has_no_list());
}

fn recovery_unfinished() -> (Value, Vec<String>) {
    (
        json!({
            "schema": "elastos.recovery.readiness/v1",
            "status": "setup_required",
            "reason": "recovery_unfinished",
        }),
        vec!["finish_recovery_import".to_string()],
    )
}

async fn json_of(response: Response) -> (StatusCode, Value) {
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let value = serde_json::from_slice(&body)
        .unwrap_or_else(|_| json!(String::from_utf8_lossy(&body).into_owned()));
    (status, value)
}

/// A new computer: the account and Profile come back, and Wallet does not
/// answer. Only the old kit has the Wallet keys, so Home asks for that kit and for
/// no new one, also after a new one was saved.
#[cfg(unix)]
#[tokio::test]
async fn a_recovery_without_its_wallet_part_asks_for_the_same_kit_again() {
    use std::os::unix::fs::PermissionsExt;
    let old = tempfile::tempdir().unwrap();
    let owner = passkey_authority_with_profile(old.path(), "Alex");
    let principal =
        crate::auth::load_principal_for_proof_binding(old.path(), &owner.proof_binding_id).unwrap();
    let old_app = gateway_router(wallet_test_state(old.path()).await);
    let kit =
        create_and_export_raw_full_recovery_bundle(&old_app, old.path(), &owner, &principal).await;
    let account = kit["wallet_recovery_keys"][0]["account_id"]
        .as_str()
        .unwrap();

    let new = tempfile::tempdir().unwrap();
    let dir = new.path();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    crate::auth::archive_custody::unlock_fixture(dir);
    let arrived = passkey_authority_with_name(dir, Some("arrived"));
    let temporary =
        crate::auth::load_principal_for_proof_binding(dir, &arrived.proof_binding_id).unwrap();
    let silent = Arc::new(RejectingFullRecoveryWalletProvider);
    let silent = gateway_router(wallet_test_state_with_shared_provider(dir, silent).await);
    let (status, first) = import_raw_full_recovery_bundle(
        &silent,
        dir,
        &arrived.system_token,
        &temporary.principal_id,
        &temporary.localhost_root,
        &kit,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["wallet_restore"]["status"], "incomplete", "{first}");
    assert_eq!(first["people_identity_restore"]["status"], "restored");
    let home_token = first["home_token"].as_str().unwrap().to_string();
    let system_token = first["system_token"].as_str().unwrap().to_string();
    let app = gateway_router(wallet_test_state(dir).await);
    let answers = || kit_answers_for(&app, &home_token, &system_token);
    assert_eq!(answers().await, recovery_unfinished());

    // A new kit has no Wallet keys, so it finishes nothing.
    let person = TestPasskeyAuthority {
        home_token: home_token.clone(),
        system_token: system_token.clone(),
        principal_id: principal.principal_id.clone(),
        ..arrived
    };
    let poorer = save_full_recovery_bundle_response(&app, dir, &person, &principal).await;
    let (status, poorer) = json_of(poorer).await;
    assert_eq!(status, StatusCode::OK, "{poorer}");
    assert_eq!(poorer["wallet_recovery_keys"], json!([]));
    assert_eq!(answers().await, recovery_unfinished());

    // Wallet writes down when a key came here, as the installed program does.
    let wallet = dir.join("ElastOS/SystemServices/Wallet");
    std::fs::create_dir_all(&wallet).unwrap();
    let keys_here = |accounts: &[&str]| {
        let keys: Vec<Value> = (accounts.iter())
            .map(|account| {
                json!({
                    "principal_id": principal.principal_id,
                    "account_id": account,
                    "created_at": now_ts(),
                })
            })
            .collect();
        let state = json!({ "managed_wallets": keys }).to_string();
        std::fs::write(wallet.join("wallet-state.json"), state).unwrap();
    };
    keys_here(&[account]);
    let (status, again) = import_raw_full_recovery_bundle(
        &app,
        dir,
        &system_token,
        &principal.principal_id,
        &principal.localhost_root,
        &kit,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["wallet_restore"]["status"], "complete", "{again}");
    // The kit has everything that is on this Home, so Home asks for no other.
    assert_eq!(answers().await, kit_ready());
    // An address that is not in the kit still asks for a new one.
    keys_here(&[account, "account:made-here"]);
    assert_eq!(answers().await, kit_lacks_a_wallet_key());
}

/// A kit that is refused changes nothing, and it leaves nothing to finish.
#[cfg(unix)]
#[tokio::test]
async fn a_refused_import_leaves_no_recovery_to_finish() {
    let home = HomeWithKit::new(false).await;
    let mut kit = home.kit.clone();
    kit["wallet_recovery_keys"] = json!([{
        "schema": "elastos.wallet.recovery-key/v1",
        "account_id": "wallet:eip155:20:0x1111111111111111111111111111111111111111",
        "chain_namespace": "eip155:20",
        "address": "0x1111111111111111111111111111111111111111",
        "secret_type": "secp256k1_private_key_hex",
        "private_key_hex": "11".repeat(32),
    }]);
    let plain = elastos_common::localhost::rooted_localhost_fs_path(
        home.dir.path(),
        &format!("{}/Documents/plain.txt", home.root),
    )
    .unwrap();
    std::fs::create_dir_all(plain.parent().unwrap()).unwrap();
    std::fs::write(&plain, b"not protected").unwrap();
    let (status, refused) = import_raw_full_recovery_bundle(
        &home.app,
        home.dir.path(),
        &home.authority.system_token,
        &home.authority.principal_id,
        &home.root,
        &kit,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    std::fs::remove_file(&plain).unwrap();
    assert_eq!(kit_answers(&home.app, &home.authority).await, kit_ready());
}

/// The person has their kit imported already and then loses something. The same
/// kit brings back what is gone, and only that.
#[cfg(unix)]
#[tokio::test]
async fn importing_the_same_kit_again_brings_back_what_was_lost_since() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let owner = passkey_authority_with_profile(dir, "Alex");
    let principal =
        crate::auth::load_principal_for_proof_binding(dir, &owner.proof_binding_id).unwrap();
    let (state, wallet) = wallet_test_state_with_observer(dir).await;
    let app = gateway_router(state);
    create_and_export_raw_full_recovery_bundle(&app, dir, &owner, &principal).await;
    let kit = create_and_export_raw_full_recovery_bundle(&app, dir, &owner, &principal).await;
    let account = |index: usize| {
        kit["wallet_recovery_keys"][index]["account_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let import = || async {
        let (status, body) = import_raw_full_recovery_bundle(
            &app,
            dir,
            &owner.system_token,
            &principal.principal_id,
            &principal.localhost_root,
            &kit,
            false,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["wallet_restore"]["status"], "complete", "{body}");
        assert_eq!(body["wallet_restore"]["imported_count"], 2, "{body}");
        assert_eq!(body["runtime_audit"]["status"], "complete", "{body}");
        assert_eq!(body["people_identity_restore"]["status"], "restored");
    };
    let ask = |op: &str, more: Value| {
        let mut request = json!({"op": op, "principal_id": principal.principal_id});
        for (name, value) in more.as_object().unwrap() {
            request[name] = value.clone();
        }
        let wallet = wallet.clone();
        async move { wallet.provider.send_raw(&request).await.unwrap() }
    };
    let labels = || async {
        let listed = ask("accounts", json!({})).await;
        let mut labels: Vec<String> = (listed["data"]["accounts"].as_array().unwrap().iter())
            .map(|account| account["label"].as_str().unwrap().to_string())
            .collect();
        labels.sort();
        labels
    };
    import().await;
    assert_eq!(labels().await, ["Recovery test", "Recovery test"]);

    let renamed = json!({"account_id": account(0), "label": "Savings"});
    ask("rename_account", renamed).await;
    ask("revoke_account", json!({"account_id": account(1)})).await;
    assert_eq!(labels().await, ["Savings"]);
    import().await;
    assert_eq!(labels().await, ["Recovery test", "Savings"]);

    let profile = crate::collaboration_profile_authority::profile_authority_path(
        dir,
        &principal.localhost_root,
    )
    .unwrap();
    let whole = load_profile_for_authority(dir, &owner);
    make_unreadable(&profile);
    import().await;
    assert_eq!(load_profile_for_authority(dir, &owner), whole);

    // Nothing is gone: Home gives its earlier answer and imports nothing.
    wallet.clear_requests().await;
    import().await;
    assert_eq!(
        wallet.recorded_v2_operation_kinds().await,
        [WalletOperationKind::ListAccounts]
    );
}

/// Wallet or the contacts cannot be read. Home says which, and saves the rest only
/// when the person agrees to exactly that. Such a kit is never the current one.
#[cfg(unix)]
#[tokio::test]
async fn a_kit_without_a_part_is_saved_only_when_the_person_agrees() {
    let home = HomeWithKit::new(true).await;
    let dir = home.dir.path();
    let principal =
        crate::auth::load_principal_for_proof_binding(dir, &home.authority.proof_binding_id)
            .unwrap();
    assert_eq!(kit_answers(&home.app, &home.authority).await, kit_ready());
    let closed = Arc::new(RejectingFullRecoveryWalletProvider);
    let closed = gateway_router(wallet_test_state_with_shared_provider(dir, closed).await);
    let save = |app: axum::Router, more: Value| {
        let (authority, principal) = (&home.authority, &principal);
        async move {
            let kit = export_kit_with(&app, dir, authority, principal, more).await;
            let (status, kit) = json_of(kit).await;
            if status == StatusCode::OK {
                let token = &authority.system_token;
                let said = have_recovery_kit_file(&app, token, &kit["bundle_id"]).await;
                assert_eq!(said.0, StatusCode::OK, "{}", said.1);
            }
            (status, kit)
        }
    };
    let out_of_date = || async {
        let (readiness, actions) = kit_answers(&home.app, &home.authority).await;
        assert_eq!(readiness["reason"], "recovery_kit_outdated", "{readiness}");
        assert_eq!(actions, ["download_complete_recovery_kit"]);
    };

    let (status, asked) = save(closed.clone(), json!({})).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        asked,
        "Home cannot read your Wallet keys now, so this Recovery Kit would not have them. You can save it without them."
    );
    assert_eq!(kit_answers(&home.app, &home.authority).await, kit_ready());
    let without_keys = json!({"leave_out": ["wallet_keys"]});
    let (status, partial) = save(closed.clone(), without_keys.clone()).await;
    assert_eq!(status, StatusCode::OK, "{partial}");
    assert_eq!(partial["wallet_recovery_keys"], json!([]));
    assert_eq!(partial["included"]["left_out"], json!(["wallet_keys"]));
    assert!(partial["instructions"][0]
        .as_str()
        .unwrap()
        .starts_with("This Recovery Kit was saved without your Wallet keys,"));
    assert_eq!(partial["data_kit"], home.kit["data_kit"]);
    out_of_date().await;

    // The contacts are damaged too: agreeing to one part is not agreeing to both.
    let contacts = elastos_common::localhost::rooted_localhost_fs_path(
        dir,
        &format!("{}/.AppData/ElastOS/People/contact-state.json", home.root),
    )
    .unwrap();
    let whole = std::fs::read(&contacts).unwrap();
    make_unreadable(&contacts);
    let (status, asked) = save(closed.clone(), without_keys).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        asked
            .as_str()
            .unwrap()
            .starts_with("Home cannot read your Wallet keys and contacts now,"),
        "{asked}"
    );
    let with_password = json!({
        "leave_out": ["contacts"],
        "download_password": "a password",
    });
    let (status, partial) = save(home.app.clone(), with_password).await;
    assert_eq!(status, StatusCode::OK, "{partial}");
    assert_eq!(partial["included"]["left_out"], json!(["contacts"]));
    out_of_date().await;
    // Importing it does not make it a whole kit.
    let (status, imported) = import_kit_request(
        &home.app,
        dir,
        &home.authority.system_token,
        json!({
            "principal_id": principal.principal_id,
            "localhost_root": principal.localhost_root,
            "package": partial,
            "password": "a password",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    let (readiness, actions) = kit_answers(&home.app, &home.authority).await;
    assert_eq!(readiness["reason"], "recovery_kit_outdated", "{readiness}");
    assert_eq!(
        actions,
        [
            "download_complete_recovery_kit",
            "download_recovery_kit_with_profile"
        ]
    );

    // Everything can be read again: the next kit is whole, and the current one.
    std::fs::write(&contacts, whole).unwrap();
    let (status, kit) = save(home.app.clone(), json!({"leave_out": ["contacts"]})).await;
    assert_eq!(status, StatusCode::OK, "{kit}");
    assert!(
        kit["included"].get("left_out").is_none(),
        "{}",
        kit["included"]
    );
    assert!(kit["people_identity"]["contact_store_state"].is_object());
    assert_eq!(kit_answers(&home.app, &home.authority).await, kit_ready());
    // The word for the earlier, poorer file, said again, takes nothing away.
    let token = &home.authority.system_token;
    let said = have_recovery_kit_file(&home.app, token, &partial["bundle_id"]).await;
    assert_eq!(said.0, StatusCode::OK, "{}", said.1);
    assert_eq!(kit_answers(&home.app, &home.authority).await, kit_ready());
}

async fn import_kit_request(
    app: &axum::Router,
    data_dir: &std::path::Path,
    token: &str,
    mut request: Value,
) -> (StatusCode, Value) {
    request["schema"] = json!("elastos.full-recovery-bundle.import.request/v1");
    let response = post_full_recovery_bundle_import(app, data_dir, token, request, None).await;
    json_of(response).await
}

/// Home takes back every kit that it saves: a full contact file, with a password.
#[cfg(unix)]
#[tokio::test]
async fn a_kit_with_a_full_contact_file_is_saved_and_recovers() {
    use crate::api::auth_gateway::MAX_RECOVERY_KIT_FILE_BYTES;
    use crate::collaboration_contact_store::{
        export_contact_store_state_for_recovery, MAX_CONTACT_STORE_STATE_BYTES,
    };
    // Both contact files at their limit, in the letters of a password's envelope.
    let largest = (2 * MAX_CONTACT_STORE_STATE_BYTES + 512 * 1024) * 4 / 3;
    assert!(largest < MAX_RECOVERY_KIT_FILE_BYTES);

    let home = HomeWithKit::new(true).await;
    let dir = home.dir.path();
    let (person, root) = (home.authority.principal_id.as_str(), home.root.as_str());
    let principal =
        crate::auth::load_principal_for_proof_binding(dir, &home.authority.proof_binding_id)
            .unwrap();
    let uri = format!("{root}/.AppData/ElastOS/People/contact-state.json");
    let path = elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).unwrap();
    let mut full = home.kit["people_identity"]["contact_store_state"].clone();
    let filler = "f".repeat(64);
    let room = MAX_CONTACT_STORE_STATE_BYTES - full.to_string().len();
    full["revoked_request_hashes"] = json!(vec![filler; room / 67]);
    let bytes = serde_json::to_vec(&full).unwrap();
    assert!(
        (MAX_CONTACT_STORE_STATE_BYTES - 4096..=MAX_CONTACT_STORE_STATE_BYTES)
            .contains(&bytes.len())
    );
    crate::auth::write_principal_root_object(dir, person, root, &uri, &path, &bytes).unwrap();
    let password = json!({"download_password": "a password"});
    let saved = export_kit_with(&home.app, dir, &home.authority, &principal, password).await;
    let (status, package) = json_of(saved).await;
    assert_eq!(status, StatusCode::OK, "{package}");
    let size = serde_json::to_vec_pretty(&package).unwrap().len();
    assert!(
        (2 * 1024 * 1024..MAX_RECOVERY_KIT_FILE_BYTES).contains(&size),
        "{size}"
    );
    std::fs::remove_file(&path).unwrap();
    let request = |package: Value| {
        json!({
            "principal_id": person,
            "localhost_root": root,
            "package": package,
            "password": "a password",
            "reassign_to_current_principal": true,
        })
    };
    let token = &home.authority.system_token;
    let (status, body) = import_kit_request(&home.app, dir, token, request(package.clone())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["people_identity_restore"]["contact_store_restored"],
        true
    );
    let back = export_contact_store_state_for_recovery(dir, person, root).unwrap();
    assert_eq!(back, Some(full));

    // The limit itself still stands.
    let token = body["system_token"].as_str().unwrap();
    let mut larger = package;
    larger["more"] = json!("x".repeat(MAX_RECOVERY_KIT_FILE_BYTES));
    let (status, _) = import_kit_request(&home.app, dir, token, request(larger)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

/// Somebody copies their saved files into a new Home first. Home says which folder
/// is in the way. Without it the first account is set up.
#[cfg(unix)]
#[tokio::test]
async fn a_new_home_names_the_users_folder_that_is_in_the_way() {
    use std::os::unix::fs::PermissionsExt;
    let new = tempfile::tempdir().unwrap();
    let dir = new.path();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let app = gateway_router(wallet_test_state(dir).await);
    let saved = dir.join("Users/81c212b19cae993c1b378f12/Documents");
    std::fs::create_dir_all(&saved).unwrap();
    std::fs::write(saved.join("letter.txt"), b"saved").unwrap();
    let begin = || {
        app.clone().oneshot(
            axum::http::Request::builder()
                .method("POST")
                .uri("/api/auth/passkey/register/begin")
                .header("host", "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header(CONTENT_TYPE, "application/json")
                .extension(axum::extract::ConnectInfo(
                    "127.0.0.1:1234".parse::<std::net::SocketAddr>().unwrap(),
                ))
                .body(Body::from(r#"{"intent":{"purpose":"recover"}}"#))
                .unwrap(),
        )
    };
    let (status, told) = json_of(begin().await.unwrap()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(told, crate::auth::reads::USERS_FOLDER_IS_FILLED);
    assert!(told
        .as_str()
        .unwrap()
        .contains("something in its Users folder"));
    assert_eq!(std::fs::read(saved.join("letter.txt")).unwrap(), b"saved");
    std::fs::rename(dir.join("Users"), dir.join("Users aside")).unwrap();
    let (status, body) = json_of(begin().await.unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// The same with the installed Wallet program: the owner saves a kit, makes an
/// address, and Home asks for a new kit.
#[cfg(all(
    feature = "passphrase-unlock",
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[tokio::test]
async fn an_address_made_after_the_kit_asks_for_a_new_kit() {
    use super::wallet_migration::{confined, home, register, router};
    let (_dir, root) = home();
    let owner = passkey_authority_with_profile(&root, "Owner");
    let principal =
        crate::auth::load_principal_for_proof_binding(&root, &owner.proof_binding_id).unwrap();
    let mut running = confined::spawn_wallet(&root).await;
    let (app, registry) = router(&root);
    register(&registry, running.provider.take().unwrap()).await;
    let unlocked = crate::test_support::on_provider_runtime(running.bridge.send_raw(&json!({
        "op": "unlock",
        "storage_key_hex": "11".repeat(32),
    })))
    .await
    .unwrap();
    assert_eq!(unlocked["status"], "ok", "{unlocked}");
    let save_kit = || save_full_recovery_bundle_response(&app, &root, &owner, &principal);
    assert_eq!(save_kit().await.status(), StatusCode::OK);
    assert_eq!(kit_answers(&app, &owner).await, kit_ready());

    let wallet_token = app_token_for_authority(&root, WALLET_CAPSULE_ID, &owner);
    let (status, made) = super::home_system::home_test_post_json(
        &app,
        "/api/apps/wallet/wallet/managed",
        &wallet_token,
        "null",
        json!({"chain_namespace": "eip155:20", "label": "Savings", "create_new": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert_eq!(kit_answers(&app, &owner).await, kit_lacks_a_wallet_key());

    assert_eq!(save_kit().await.status(), StatusCode::OK);
    assert_eq!(kit_answers(&app, &owner).await, kit_ready());
    crate::test_support::on_provider_runtime(running.bridge.shutdown())
        .await
        .unwrap();
}

/// What Anna's account on this Home has when she finds the kit of her old one.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq)]
enum Holds {
    Profile,
    File,
    WalletAddress,
}

/// Anna uses this Home with one passkey, and imports the Recovery Kit of her
/// earlier account. While nothing else leads to the account she uses now, Home
/// asks her to save its kit first. After that both kits open both accounts.
#[cfg(unix)]
#[tokio::test]
async fn an_account_in_use_is_left_only_when_its_own_kit_is_saved() {
    for holds in [Holds::Profile, Holds::File, Holds::WalletAddress] {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let app = gateway_router(wallet_test_state(dir).await);
        let admin = crate::auth::RuntimePrincipalRole::Admin;
        let named = passkey_authority_with_name_role_credential;
        let old = named(dir, Some("Old"), admin, "anna-old-passkey");
        crate::auth::archive_custody::unlock_fixture(dir);
        let old_record =
            crate::auth::load_principal_for_proof_binding(dir, &old.proof_binding_id).unwrap();
        let old_kit =
            create_and_export_raw_full_recovery_bundle(&app, dir, &old, &old_record).await;
        let word = have_recovery_kit_file(&app, &old.system_token, &old_kit["bundle_id"]).await;
        assert_eq!(word.0, StatusCode::OK, "{}", word.1);

        let anna = named(dir, Some("Anna"), admin, "anna-daily-passkey");
        let record =
            crate::auth::load_principal_for_proof_binding(dir, &anna.proof_binding_id).unwrap();
        match holds {
            Holds::Profile => {
                let context = crate::api::auth_gateway::initialize_local_profile(
                    &test_state(dir),
                    &record,
                    &anna.session_id,
                    "Anna",
                );
                context.unwrap();
            }
            Holds::File => {
                let uri = format!("{}/Documents/diary.txt", record.localhost_root);
                let path = rooted_localhost_fs_path(dir, &uri).unwrap();
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b"Dear diary").unwrap();
            }
            Holds::WalletAddress => {
                let wallet = app_token_for_authority(dir, WALLET_CAPSULE_ID, &anna);
                let request = test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/wallet/wallet/managed")
                    .header("x-elastos-home-token", wallet)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"chain_namespace":"eip155:20","create_new":true}"#,
                    ))
                    .unwrap();
                let made = app.clone().oneshot(request).await.unwrap();
                assert_eq!(made.status(), StatusCode::OK);
            }
        }
        let account = || {
            crate::auth::load_principal_for_proof_binding(dir, &anna.proof_binding_id)
                .unwrap()
                .principal_id
        };
        let token = anna.system_token.as_str();
        let (id, root) = (&record.principal_id, &record.localhost_root);

        let (status, body) =
            import_raw_full_recovery_bundle(&app, dir, token, id, root, &old_kit, true).await;
        assert_eq!(status, StatusCode::CONFLICT, "{holds:?}: {body}");
        assert_eq!(
            body["error"],
            "Save this account's Recovery Kit first. Without it you cannot come back to its files and Wallet.",
        );
        // The same when Wallet does not answer.
        let silent = gateway_router(test_state(dir));
        let (status, body) =
            import_raw_full_recovery_bundle(&silent, dir, token, id, root, &old_kit, true).await;
        assert_eq!(status, StatusCode::CONFLICT, "{holds:?}: {body}");
        if holds == Holds::WalletAddress {
            // Days later the audit record has lost the row about the address.
            for _ in 0..crate::auth::AUDIT_RETENTION_LIMIT {
                let row = "auth.session.refreshed";
                crate::home_key_custody::record_home_audit(dir, row, None, "later", "ok").unwrap();
            }
            let (status, body) =
                import_raw_full_recovery_bundle(&silent, dir, token, id, root, &old_kit, true)
                    .await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
        }
        assert_eq!(&account(), id, "{holds:?}: her passkey opens her account");
        assert!(
            crate::auth::load_principal_for_proof_binding(dir, &old.proof_binding_id).is_ok(),
            "{holds:?}: nothing changed for the other account"
        );

        let saved = export_full_recovery_bundle_response(&app, dir, &anna, &record).await;
        assert_eq!(saved.status(), StatusCode::OK);
        let saved = axum::body::to_bytes(saved.into_body(), usize::MAX)
            .await
            .unwrap();
        let saved: Value = serde_json::from_slice(&saved).unwrap();
        // Home gave the file out, and nobody said yet that the browser kept it.
        let (status, body) =
            import_raw_full_recovery_bundle(&app, dir, token, id, root, &old_kit, true).await;
        assert_eq!(status, StatusCode::CONFLICT, "{holds:?}: {body}");
        assert_eq!(&account(), id, "{holds:?}: her passkey opens her account");
        let word = have_recovery_kit_file(&app, token, &saved["bundle_id"]).await;
        assert_eq!(word.0, StatusCode::OK, "{}", word.1);
        let (status, body) =
            import_raw_full_recovery_bundle(&app, dir, token, id, root, &old_kit, true).await;
        assert_eq!(status, StatusCode::OK, "{holds:?}: {body}");
        assert_eq!(account(), old.principal_id);

        // The saved kit brings her back, and she leaves nothing behind: the
        // kit of the account she leaves now is saved as well.
        let token = body["system_token"].as_str().unwrap();
        let (id, root) = (&old_record.principal_id, &old_record.localhost_root);
        let (status, body) =
            import_raw_full_recovery_bundle(&app, dir, token, id, root, &saved, true).await;
        assert_eq!(status, StatusCode::OK, "{holds:?}: {body}");
        assert_eq!(account(), record.principal_id);
    }
}

/// With a second passkey the account stays open, and an account that has
/// nothing yet is left at once: that is how somebody comes to a new Home.
#[cfg(unix)]
#[tokio::test]
async fn an_account_with_another_passkey_or_without_anything_is_left_at_once() {
    for another in [true, false] {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        let app = gateway_router(wallet_test_state(dir).await);
        let admin = crate::auth::RuntimePrincipalRole::Admin;
        let named = passkey_authority_with_name_role_credential;
        let old = named(dir, Some("Old"), admin, "anna-old-passkey");
        crate::auth::archive_custody::unlock_fixture(dir);
        let old_record =
            crate::auth::load_principal_for_proof_binding(dir, &old.proof_binding_id).unwrap();
        let old_kit =
            create_and_export_raw_full_recovery_bundle(&app, dir, &old, &old_record).await;
        let anna = named(dir, Some("Anna"), admin, "anna-daily-passkey");
        let record =
            crate::auth::load_principal_for_proof_binding(dir, &anna.proof_binding_id).unwrap();
        if another {
            let state = test_state(dir);
            let made = crate::api::auth_gateway::initialize_local_profile;
            made(&state, &record, &anna.session_id, "Anna").unwrap();
            add_second_active_passkey(dir, &anna.principal_id, admin);
        }
        let (status, body) = import_raw_full_recovery_bundle(
            &app,
            dir,
            &anna.system_token,
            &record.principal_id,
            &record.localhost_root,
            &old_kit,
            true,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "another {another}: {body}");
        assert_eq!(body["principal_id"], old.principal_id);
        let left = crate::auth::active_passkey_principals(dir).unwrap();
        let left = left.iter().any(|one| one.principal_id == anna.principal_id);
        assert_eq!(left, another);
    }
}

/// Anna removes her other passkey while Home imports the kit of her old account.
/// The passkey she imports with is then the only way into the account in use.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_passkey_removed_during_an_import_leaves_the_last_one_with_its_account() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    let app = gateway_router(wallet_test_state(dir).await);
    let admin = crate::auth::RuntimePrincipalRole::Admin;
    let named = passkey_authority_with_name_role_credential;
    let old = named(dir, Some("Old"), admin, "anna-old-passkey");
    crate::auth::archive_custody::unlock_fixture(dir);
    let old_record =
        crate::auth::load_principal_for_proof_binding(dir, &old.proof_binding_id).unwrap();
    let old_kit = create_and_export_raw_full_recovery_bundle(&app, dir, &old, &old_record).await;
    let anna = named(dir, Some("Anna"), admin, "anna-daily-passkey");
    let record =
        crate::auth::load_principal_for_proof_binding(dir, &anna.proof_binding_id).unwrap();
    let made = crate::api::auth_gateway::initialize_local_profile;
    made(&test_state(dir), &record, &anna.session_id, "Anna").unwrap();
    add_second_active_passkey(dir, &anna.principal_id, admin);
    let people = crate::auth::active_passkey_principals(dir).unwrap();
    let other = people.iter().find(|one| {
        one.principal_id == anna.principal_id && one.proof_binding_id != anna.proof_binding_id
    });

    let pause = crate::agents::arm_agent_writer_pause(dir, crate::agents::PAUSE_BEFORE_STORE);
    let (token, asking) = (anna.system_token.clone(), record.clone());
    let folder = dir.to_path_buf();
    let import = tokio::spawn(async move {
        let (id, root) = (&asking.principal_id, &asking.localhost_root);
        import_raw_full_recovery_bundle(&app, &folder, &token, id, root, &old_kit, true).await
    });
    while !crate::agents::agent_writer_pause_arrived(dir) {
        assert!(!import.is_finished(), "the import takes the writer");
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    crate::auth::revoke_passkey_for_actor(
        dir,
        &anna.principal_id,
        &anna.proof_binding_id,
        &other.unwrap().proof_binding_id,
        crate::auth::now_ts(),
    )
    .unwrap();
    drop(pause);
    let (status, body) = import.await.unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"],
        "Save this account's Recovery Kit first. Without it you cannot come back to its files and Wallet.",
    );
    let still = crate::auth::load_principal_for_proof_binding(dir, &anna.proof_binding_id).unwrap();
    assert_eq!(still.principal_id, anna.principal_id);
}

/// Someone signed in while their Profile could not be read. Their own Recovery
/// Kit gives the open session its identity at once.
#[tokio::test]
async fn full_recovery_into_the_same_account_gives_the_session_its_identity() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let authority = passkey_authority_with_profile(dir, "Saved Name");
    let principal =
        crate::auth::load_principal_for_proof_binding(dir, &authority.proof_binding_id).unwrap();
    let app = gateway_router(wallet_test_state(dir).await);
    let saved = create_and_export_raw_full_recovery_bundle(&app, dir, &authority, &principal).await;
    let bundle = saved.get("bundle").unwrap_or(&saved);
    let session = || {
        crate::auth::load_active_session_grant(dir, &authority.session_id, now_ts())
            .unwrap()
            .principal_did
    };
    let person = bundle["people_identity"]
        .pointer("/profile_authority_bundle/signed_profile/payload/profile_did")
        .and_then(Value::as_str)
        .unwrap()
        .to_string();
    let path = crate::collaboration_profile_authority::profile_authority_path(
        dir,
        &principal.localhost_root,
    )
    .unwrap();
    std::fs::write(&path, b"damaged").unwrap();
    // What a sign-in with the damaged Profile leaves.
    crate::principal_did::bind_active(dir, &authority.session_id).unwrap();
    assert_eq!(session(), None);
    std::fs::remove_file(&path).unwrap();
    let (status, imported) = import_raw_full_recovery_bundle(
        &app,
        dir,
        &authority.system_token,
        &authority.principal_id,
        &principal.localhost_root,
        bundle,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{imported}");
    assert_eq!(session(), Some(person));
}

/// Home, its apps and its Inbox open with a damaged Profile, also with
/// discovery switched on. The person has no identity until it is back.
#[cfg(unix)]
#[tokio::test]
async fn home_and_its_apps_open_with_a_damaged_profile_and_discovery_on() {
    use super::home_system::{home_test_get_json, home_test_post_json};
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let owner = passkey_authority_with_profile(dir, "Saved Name");
    let other = passkey_authority_with_profile_role_credential(
        dir,
        "Other",
        crate::auth::RuntimePrincipalRole::Guest,
        "other-person",
    );
    let principal =
        crate::auth::load_principal_for_proof_binding(dir, &owner.proof_binding_id).unwrap();
    let mut state = wallet_test_state(dir).await;
    let (key, _) = elastos_identity::load_or_create_did(dir).unwrap();
    let (trusted_key, _) = elastos_runtime::signature::generate_keypair();
    let service = crate::collaboration_discovery_runtime::CollaborationDiscoveryService::new(
        ed25519_dalek::SigningKey::from_bytes(&key.to_bytes()),
        super::home_system::configured_discovery_network_profile_for_test(
            &trusted_key,
            "damaged-profile",
        ),
        state.provider_registry.clone().unwrap(),
    )
    .await
    .unwrap();
    state.collaboration_discovery_service = Some(service.clone());
    let app = gateway_router(state);
    let path = crate::collaboration_profile_authority::profile_authority_path(
        dir,
        &principal.localhost_root,
    )
    .unwrap();
    std::fs::write(&path, b"not a Profile").unwrap();
    // What signing in with it leaves.
    let session = crate::principal_did::bind_active(dir, &owner.session_id).unwrap();
    assert_eq!(session.principal_did, None);

    let page = "http://localhost:61180";
    let summary = "/api/apps/home/summary";
    let (status, home) = home_test_get_json(&app, summary, &owner.home_token, page).await;
    assert_eq!(status, StatusCode::OK, "{home}");
    assert_eq!(home["authority"]["signed_in"], true);
    assert_eq!(
        home["identity"]["profile_readiness"]["status"],
        "unavailable"
    );
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let _runtime = start_fake_runtime(dir, bus, "damaged-profile").await;
    let mut opened = std::collections::BTreeMap::new();
    for (target, reads, started) in [
        ("people", "/api/apps/people/summary", json!("launched")),
        ("inbox", "/api/apps/inbox/summary", json!("launched")),
        ("system", "/api/auth/recovery/status", json!("launched")),
    ] {
        let (status, launched) = home_test_post_json(
            &app,
            "/api/apps/home/launch",
            &owner.home_token,
            page,
            json!({ "target": target }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{target}: {launched}");
        assert_eq!(launched["launch_status"], started, "{target}: {launched}");
        // Home draws the screen of the program it started, and it has no address.
        assert_eq!(launched["route"], "", "{target}: {launched}");
        let token = home_system::launched_or_issued(&launched, dir, target, &owner);
        let payload = decode_home_launch_token_payload_for_test(&token);
        assert!(payload["principal_did"].is_null(), "{target}: {payload}");
        // The page works with exactly what this launch gave it.
        let (status, shown) = home_test_get_json(&app, reads, &token, "null").await;
        assert_eq!(status, StatusCode::OK, "{target}: {shown}");
        assert!(shown["profile_id"].is_null(), "{target}: {shown}");
        opened.insert(target, token);
    }
    // An answer in Inbox does not need the Profile either.
    let (status, answer) = home_test_post_json(
        &app,
        "/api/apps/inbox/actions",
        &opened["inbox"],
        "null",
        json!({ "action_id": "notification-dismiss:none" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // The other person on this Home stays reachable.
    assert_eq!(service.register_runtime_owned_contexts(dir).unwrap(), 1);
    assert!(!other.principal_id.is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), b"not a Profile");
}

/// Home and its Inbox open while the notifications or a Chat file cannot be
/// read. The file stays as it is, and everything is back once it is whole.
#[cfg(unix)]
#[tokio::test]
async fn home_and_its_inbox_open_with_damaged_notifications_or_chat_files() {
    use super::home_system::{configured_discovery_network_profile_for_test, home_test_get_json};
    const NETWORK: (&str, &str) = ("damaged-files", "community");
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let owner = passkey_authority_with_profile(dir, "Owner");
    let mut state = wallet_test_state(dir).await;
    let (key, _) = elastos_identity::load_or_create_did(dir).unwrap();
    let (trusted_key, _) = elastos_runtime::signature::generate_keypair();
    state.collaboration_discovery_service = Some(
        crate::collaboration_discovery_runtime::CollaborationDiscoveryService::new(
            ed25519_dalek::SigningKey::from_bytes(&key.to_bytes()),
            configured_discovery_network_profile_for_test(&trusted_key, NETWORK.0),
            state.provider_registry.clone().unwrap(),
        )
        .await
        .unwrap(),
    );
    let port = crate::collaboration_product::test_chat_product_port(dir, NETWORK.0, NETWORK.1);
    let sender = port.test_person_profile("Carol", None);
    let sender = sender.document();
    crate::room_service::project_collaboration_text(
        dir,
        NETWORK,
        &format!("sha256:{}", "a".repeat(64)),
        &crate::room_service::RoomProfileCardView {
            schema: "elastos.profile-card/v1".to_string(),
            profile_id: sender.profile_did.clone(),
            display_name: sender.display_name.clone(),
            handle: None,
            updated_at: sender.updated_at,
        },
        "hello",
        now_ts(),
        crate::room_service::CollaborationTextOrigin::Incoming,
    )
    .unwrap();
    state.collaboration_chat_product_port = Some(port);
    let app = gateway_router(state);
    let inbox = app_token_for_authority(dir, INBOX_CAPSULE_ID, &owner);
    let opened = || async {
        let mut shown = Vec::new();
        for (uri, token, page) in [
            (
                "/api/apps/home/summary",
                &owner.home_token,
                "http://localhost:61180",
            ),
            ("/api/apps/inbox/summary", &inbox, "null"),
        ] {
            let (status, answer) = home_test_get_json(&app, uri, token, page).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
            let entries = answer["notifications"]["entries"].as_array().unwrap();
            shown.push(
                entries
                    .iter()
                    .any(|entry| entry["kind"] == "community_message"),
            );
        }
        shown
    };
    assert_eq!(opened().await, [true, true], "the message is announced");

    let file = |name: &str| {
        let mut folders = vec![dir.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.file_name().is_some_and(|found| found == name) {
                    return path;
                }
            }
        }
        panic!("{name} is not on this Home");
    };
    for (name, announced) in [
        ("notifications.json", false),
        ("objects.json", true),
        ("sessions.json", true),
    ] {
        let path = file(name);
        let whole = std::fs::read(&path).unwrap();
        for damage in ["{", ""] {
            std::fs::write(&path, damage).unwrap();
            assert_eq!(opened().await, [announced, announced], "{name}");
            let left = std::fs::read_to_string(&path).unwrap();
            assert_eq!(left, damage, "{name} is left alone");
        }
        std::fs::write(&path, whole).unwrap();
        assert_eq!(opened().await, [true, true], "{name} is whole again");
    }
}

/// Home keeps places for the messages of 32 people. The next person's apps
/// open all the same, and that person gets the place of an account that was
/// removed.
#[cfg(unix)]
#[tokio::test]
async fn the_next_person_opens_apps_when_every_message_place_is_taken() {
    use super::home_system::home_test_post_json;
    const PLACES: usize = 32;
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let earlier = (0..PLACES)
        .map(|number| {
            passkey_authority_with_profile_role_credential(
                dir,
                &format!("Person {number}"),
                crate::auth::RuntimePrincipalRole::Admin,
                &format!("person-{number}"),
            )
        })
        .collect::<Vec<_>>();
    let mut state = wallet_test_state(dir).await;
    let (key, _) = elastos_identity::load_or_create_did(dir).unwrap();
    let (trusted_key, _) = elastos_runtime::signature::generate_keypair();
    let service = crate::collaboration_discovery_runtime::CollaborationDiscoveryService::new(
        ed25519_dalek::SigningKey::from_bytes(&key.to_bytes()),
        super::home_system::configured_discovery_network_profile_for_test(
            &trusted_key,
            "every-place-taken",
        ),
        state.provider_registry.clone().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(
        service.register_runtime_owned_contexts(dir).unwrap(),
        PLACES
    );
    state.collaboration_discovery_service = Some(service.clone());
    let app = gateway_router(state);
    let next = passkey_authority_with_profile_role_credential(
        dir,
        "Next Person",
        crate::auth::RuntimePrincipalRole::Admin,
        "next-person",
    );
    let next_did = crate::collaboration_profile_authority::load_profile_authority(
        dir,
        &next.principal_id,
        &crate::auth::principal_localhost_root(&next.principal_id),
    )
    .unwrap()
    .unwrap()
    .document()
    .profile_did
    .clone();
    let has_a_place = || {
        let contexts = service.registered_context_snapshot_for_test();
        ["direct", "profile_updates"].map(|kind| {
            let places = contexts[kind].as_array().unwrap();
            assert_eq!(places.len(), PLACES, "{kind}");
            places.iter().any(|place| place["profile_did"] == next_did)
        })
    };

    let _runtime = start_fake_runtime(
        dir,
        Arc::new(TokioMutex::new(FakePeerBus::default())),
        "every-place-taken",
    )
    .await;
    let app = &app;
    let open_as = |home_token: String, target: &'static str| async move {
        home_test_post_json(
            app,
            "/api/apps/home/launch",
            &home_token,
            "http://localhost:61180",
            json!({ "target": target }),
        )
        .await
    };
    let open = |target: &'static str| open_as(next.home_token.clone(), target);
    for target in ["people", "inbox", "system"] {
        let (status, launched) = open(target).await;
        assert_eq!(status, StatusCode::OK, "{target}: {launched}");
        // Home draws the screen of the program it started.
        assert_eq!(launched["route"], "", "{target}: {launched}");
        assert!(!launched["capsule_id"].is_null(), "{target}: {launched}");
    }
    assert_eq!(has_a_place(), [false, false]);

    // The first 32 use their apps too, so each also has a place in the
    // worker's passes. The next person's apps still open.
    for person in &earlier {
        let (status, launched) = open_as(person.home_token.clone(), "people").await;
        assert_eq!(status, StatusCode::OK, "{launched}");
    }
    let in_the_passes = || {
        let contexts = service.registered_context_snapshot_for_test();
        let places = contexts["sync"].as_array().unwrap();
        assert_eq!(places.len(), PLACES);
        places
            .iter()
            .any(|place| place["key"]["profile_did"] == next_did)
    };
    assert!(!in_the_passes());
    let (status, launched) = open("people").await;
    assert_eq!(status, StatusCode::OK, "{launched}");
    assert_eq!(has_a_place(), [false, false]);
    assert!(!in_the_passes());

    // No pass runs here: the first app the next person opens after the
    // removal gives that person every place.
    crate::auth::revoke_passkey_binding(dir, &earlier[0].proof_binding_id, crate::auth::now_ts())
        .unwrap();
    let (status, launched) = open("people").await;
    assert_eq!(status, StatusCode::OK, "{launched}");
    assert_eq!(has_a_place(), [true, true]);
    assert!(in_the_passes());
}

async fn import_raw_full_recovery_bundle_with_terminal_retry(
    app: &axum::Router,
    data_dir: &std::path::Path,
    token: &str,
    (principal_id, localhost_root): (&str, &str),
    bundle: &Value,
    reassign: bool,
    terminal_retry_token: Option<&str>,
) -> (StatusCode, Value) {
    let response = post_full_recovery_bundle_import(
        app,
        data_dir,
        token,
        json!({
            "schema": "elastos.full-recovery-bundle.import.request/v1",
            "principal_id": principal_id,
            "localhost_root": localhost_root,
            "bundle": bundle,
            "reassign_to_current_principal": reassign,
        }),
        terminal_retry_token,
    )
    .await;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&body).unwrap_or_else(|_| {
            json!({
                "error": String::from_utf8_lossy(&body),
            })
        }),
    )
}
#[cfg(unix)]
#[tokio::test]
async fn test_legacy_recovery_kit_routes_are_absent() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));

    for path in [
        "/api/auth/recovery/create",
        "/api/auth/recovery/export",
        "/api/auth/recovery/import",
    ] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "http://localhost:61180")
                    .method("POST")
                    .uri(path)
                    .header("x-elastos-home-token", &authority.home_token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            matches!(
                response.status(),
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
            ),
            "{path} unexpectedly resolved with {}",
            response.status()
        );
    }
}
#[cfg(unix)]
#[tokio::test]
async fn test_full_recovery_bundle_prevents_admin_exporting_guest_root() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let admin = passkey_authority_with_name(dir.path(), Some("admin"));
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let guest_principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &guest.proof_binding_id).unwrap();
    let intent = json!({
        "principal_id": guest.principal_id,
        "localhost_root": guest_principal.localhost_root,
        "label": "Guest root",
        "download_password": null,
    });
    let fresh_token = step_up_token_for_app_context(
        dir.path(),
        SYSTEM_CAPSULE_ID,
        &admin.system_token,
        "auth.full-recovery-bundle.export",
        &intent,
    );

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/auth/recovery/full-export")
                .header("x-elastos-home-token", admin.system_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "schema": "elastos.full-recovery-bundle.export.request/v1",
                        "principal_id": intent["principal_id"],
                        "localhost_root": intent["localhost_root"],
                        "label": intent["label"],
                        "step_up_token": fresh_token,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("principal binding mismatch"));
}

#[cfg(unix)]
#[tokio::test]
async fn test_full_recovery_bundle_exports_and_restores_wallet_keys() {
    let dir = tempfile::tempdir().unwrap();
    let (state, wallet_provider) = wallet_chain_test_state_with_observer(dir.path()).await;
    let app = gateway_router(state);
    let authority = passkey_authority_with_name(dir.path(), Some("alex"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    let wallet_token = app_token_for_authority(dir.path(), WALLET_CAPSULE_ID, &authority);

    let create_account = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/wallet/wallet/managed")
                .header("x-elastos-home-token", wallet_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "chain_namespace": "eip155:20",
                        "label": "Spending",
                        "create_new": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_account.status(), StatusCode::OK);
    let create_body = axum::body::to_bytes(create_account.into_body(), usize::MAX)
        .await
        .unwrap();
    let create_json: serde_json::Value = serde_json::from_slice(&create_body).unwrap();
    let account_id = create_json["accounts"][0]["account_id"]
        .as_str()
        .unwrap()
        .to_string();

    let export_intent = json!({
        "principal_id": authority.principal_id,
        "localhost_root": principal.localhost_root,
        "label": "Everything",
        "download_password": "test password",
    });
    let fresh_token = step_up_token_for_app_context(
        dir.path(),
        SYSTEM_CAPSULE_ID,
        &authority.system_token,
        "auth.full-recovery-bundle.export",
        &export_intent,
    );
    let export = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/auth/recovery/full-export")
                .header("x-elastos-home-token", authority.system_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "schema": "elastos.full-recovery-bundle.export.request/v1",
                        "principal_id": export_intent["principal_id"],
                        "localhost_root": export_intent["localhost_root"],
                        "label": export_intent["label"],
                        "step_up_token": fresh_token,
                        "download_password": "test password"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(export.status(), StatusCode::OK);
    let export_body = axum::body::to_bytes(export.into_body(), usize::MAX)
        .await
        .unwrap();
    let export_json: serde_json::Value = serde_json::from_slice(&export_body).unwrap();
    assert_eq!(
        export_json["schema"],
        "elastos.full-recovery-bundle.package/v1"
    );
    assert!(
        export_json["protection"]["encrypted_full_recovery_bundle"]
            .as_str()
            .unwrap_or_default()
            .len()
            > 32
    );
    assert!(!export_json.to_string().contains("private_key_hex"));

    let delete_token = step_up_token_for_app_context(
        dir.path(),
        WALLET_CAPSULE_ID,
        &wallet_token,
        "wallet.account.delete",
        &json!({ "account_id": account_id }),
    );
    let delete = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("DELETE")
                .uri(format!("/api/apps/wallet/wallet/accounts/{account_id}"))
                .header("x-elastos-home-token", wallet_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "step_up_token": delete_token }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(delete.status(), StatusCode::OK);

    let import = post_full_recovery_bundle_import(
        &app,
        dir.path(),
        authority.system_token.as_str(),
        json!({
            "schema": "elastos.full-recovery-bundle.import.request/v1",
            "principal_id": authority.principal_id,
            "localhost_root": principal.localhost_root,
            "package": export_json,
            "password": "test password"
        }),
        None,
    )
    .await;
    assert_eq!(import.status(), StatusCode::OK);
    let import_body = axum::body::to_bytes(import.into_body(), usize::MAX)
        .await
        .unwrap();
    let import_json: serde_json::Value = serde_json::from_slice(&import_body).unwrap();
    assert_eq!(
        import_json["schema"],
        "elastos.full-recovery-bundle.import.response/v2"
    );
    assert_eq!(import_json["wallet_restore"]["status"], "complete");
    assert_eq!(import_json["wallet_restore"]["expected_count"], 1);
    assert_eq!(import_json["wallet_restore"]["imported_count"], 1);
    assert_eq!(import_json["wallet_restore"]["reason_code"], "none");
    assert_eq!(import_json["runtime_audit"]["status"], "complete");
    assert_eq!(import_json["runtime_audit"]["reason_code"], "none");

    let summary = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/wallet/wallet/summary")
                .header("x-elastos-home-token", wallet_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let summary_body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary_json: serde_json::Value = serde_json::from_slice(&summary_body).unwrap();
    let restored_account = summary_json["wallet_accounts"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|account| account["account_id"] == account_id)
        .expect("restored wallet account");
    assert_eq!(restored_account["signing_available"], true);
    assert_eq!(restored_account["signing_status"], "managed_key_available");
    assert_eq!(restored_account["label"], "Spending");

    let expected_system_authority = runtime_wallet_authority_for_app_token(
        dir.path(),
        SYSTEM_CAPSULE_ID,
        &authority.system_token,
    );
    let requests = wallet_provider.requests.lock().await;
    let requests = decode_recorded_wallet_requests(&requests);
    let export_request = requests
        .iter()
        .find(|request| request.operation.kind() == WalletOperationKind::ExportManagedRecoverySet)
        .expect("typed managed recovery-set export");
    let import_request = requests
        .iter()
        .find(|request| request.operation.kind() == WalletOperationKind::ImportManagedRecoverySet)
        .expect("typed managed recovery-set import");
    assert_wallet_authority(export_request, &expected_system_authority);
    assert_wallet_authority(import_request, &expected_system_authority);
    assert_eq!(
        import_request.operation.kind(),
        WalletOperationKind::ImportManagedRecoverySet
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_full_recovery_activation_migrates_existing_plaintext_gba_save() {
    // First-run reality: the shell (and here a GBA save) writes declared
    // plaintext before a person can reach Recovery, while the offline
    // migration path demands protection that cannot exist yet. Activation
    // therefore migrates surviving plaintext under its own guard: the export
    // succeeds, and the object and retained backup become bound encrypted
    // envelopes that can recover the original bytes.
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let authority = passkey_authority_with_name(dir.path(), Some("alex"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    let save_uri = format!(
        "{}/.AppData/LocalHost/GBA/ucity/rom-id.sav",
        principal.localhost_root
    );
    let save_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &save_uri).unwrap();
    std::fs::create_dir_all(save_path.parent().unwrap()).unwrap();
    std::fs::write(&save_path, b"existing uCity save").unwrap();
    let export_intent = json!({
        "principal_id": authority.principal_id,
        "localhost_root": principal.localhost_root,
        "label": "Everything",
        "download_password": null,
    });
    let fresh_token = step_up_token_for_app_context(
        dir.path(),
        SYSTEM_CAPSULE_ID,
        &authority.system_token,
        "auth.full-recovery-bundle.export",
        &export_intent,
    );

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/auth/recovery/full-export")
                .header("x-elastos-home-token", authority.system_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "schema": "elastos.full-recovery-bundle.export.request/v1",
                        "principal_id": export_intent["principal_id"],
                        "localhost_root": export_intent["localhost_root"],
                        "label": export_intent["label"],
                        "step_up_token": fresh_token,
                        "download_password": null
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let migrated = std::fs::read(&save_path).unwrap();
    assert_ne!(migrated, b"existing uCity save");
    let envelope: Value = serde_json::from_slice(&migrated).expect("migrated object is JSON");
    assert_eq!(envelope["schema"], "elastos.principal-root.object/v1");

    assert!(crate::auth::load_principal_root_protection(
        dir.path(),
        &authority.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .is_some());

    let backups_root = dir.path().join("backups");
    let backup_entry = std::fs::read_dir(&backups_root)
        .expect("backups directory exists")
        .filter_map(Result::ok)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("principal-root-migration-")
        })
        .expect("migration backup directory exists");
    let backup_path = std::fs::read_dir(backup_entry.path())
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .ends_with(".encrypted.backup")
                && std::fs::read(entry.path()).unwrap() == migrated
        })
        .expect("backup must retain the bound encrypted save envelope")
        .path();
    let backup_bytes = std::fs::read(&backup_path).unwrap();
    assert!(!backup_bytes
        .windows(b"existing uCity save".len())
        .any(|window| window == b"existing uCity save"));
    for path in [&save_path, &backup_path] {
        assert_eq!(
            crate::auth::read_principal_root_object(
                dir.path(),
                &authority.principal_id,
                &principal.localhost_root,
                &save_uri,
                path,
            )
            .unwrap(),
            b"existing uCity save"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_full_recovery_fresh_export_rejects_envelope_shaped_data_before_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let authority = passkey_authority_with_name(dir.path(), Some("alex"));
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    let save_uri = format!(
        "{}/.AppData/LocalHost/GBA/ucity/rom-id.sav",
        principal.localhost_root
    );
    let save_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &save_uri).unwrap();
    std::fs::create_dir_all(save_path.parent().unwrap()).unwrap();
    // The canonical layout every ElastOS writer emits (pretty, fields in
    // envelope order, ciphertext last), bound to a key this Home never had.
    let envelope_bytes = format!(
        "{{\n  \"schema\": \"elastos.principal-root.object/v1\",\n  \"principal_id\": \"{}\",\n  \
         \"localhost_root\": \"{}\",\n  \"data_key_id\": \"pdek:unbound-envelope\",\n  \
         \"object_uri\": \"{save_uri}\",\n  \"cipher\": \"aes-256-gcm\",\n  \
         \"nonce\": \"AAAAAAAAAAAAAAAA\",\n  \"ciphertext\": \"AQIDBAUGBwgJCgsMDQ4PEA\"\n}}",
        authority.principal_id, principal.localhost_root,
    )
    .into_bytes();
    std::fs::write(&save_path, &envelope_bytes).unwrap();
    let export_intent = json!({
        "principal_id": authority.principal_id,
        "localhost_root": principal.localhost_root,
        "label": "Everything",
        "download_password": null,
    });
    let fresh_token = step_up_token_for_app_context(
        dir.path(),
        SYSTEM_CAPSULE_ID,
        &authority.system_token,
        "auth.full-recovery-bundle.export",
        &export_intent,
    );
    let auth_state_path = crate::auth::auth_state_path(dir.path()).unwrap();
    let auth_state_before = std::fs::read(&auth_state_path).unwrap();
    let archive_key_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), "ElastOS/System/Auth")
            .unwrap()
            .join("recovery-archive.key");
    assert!(!archive_key_path.exists());

    // The approval is used before the scan; the replay is refused as used.
    for (expected_status, expected_text) in [
        (
            StatusCode::CONFLICT,
            ".AppData/LocalHost/GBA/ucity/rom-id.sav is encrypted, but this Home has no key yet.",
        ),
        // A replayed approval is refused like other step-up refusals.
        (StatusCode::FORBIDDEN, "already been used"),
    ] {
        let response =
            post_full_recovery_export(&app, &authority.system_token, &export_intent, &fresh_token)
                .await;
        assert_eq!(response.status(), expected_status);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = String::from_utf8_lossy(&body);
        assert!(body.contains(expected_text), "{body}");
        if expected_status == StatusCode::CONFLICT {
            assert!(body.starts_with("Home could not prepare your Recovery Kit: "));
            assert!(body.ends_with(
                ". After that, select Download Recovery Kit again; you will approve with your passkey again."
            ));
        }
    }

    assert_eq!(std::fs::read(&save_path).unwrap(), envelope_bytes);
    assert_eq!(std::fs::read(auth_state_path).unwrap(), auth_state_before);
    assert!(!archive_key_path.exists());
    assert!(crate::auth::load_principal_root_protection(
        dir.path(),
        &authority.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .is_none());
}

async fn post_full_recovery_export(
    app: &axum::Router,
    system_token: &str,
    intent: &Value,
    step_up_token: &str,
) -> Response {
    let mut request = intent.clone();
    request["schema"] = json!("elastos.full-recovery-bundle.export.request/v1");
    request["step_up_token"] = json!(step_up_token);
    app.clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/auth/recovery/full-export")
                .header("x-elastos-home-token", system_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(request.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn export_consumes_approval_before_scan_and_survives_long_scan() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let authority = passkey_authority_with_name(dir.path(), Some("alex"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    let damaged_uri = format!(
        "{}/.AppData/LocalHost/GBA/ucity/damaged.sav",
        principal.localhost_root
    );
    let damaged_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &damaged_uri).unwrap();
    std::fs::create_dir_all(damaged_path.parent().unwrap()).unwrap();
    let damaged = b"{\n  \"sche\xffma\": \"elastos.principal-root.object/v1\"".to_vec();
    std::fs::write(&damaged_path, &damaged).unwrap();
    let intent = json!({
        "principal_id": authority.principal_id,
        "localhost_root": principal.localhost_root,
        "label": "Recovery test",
        "download_password": null,
    });
    let token = step_up_token_for_app_context(
        dir.path(),
        SYSTEM_CAPSULE_ID,
        &authority.system_token,
        "auth.full-recovery-bundle.export",
        &intent,
    );
    let auth_state_path = crate::auth::auth_state_path(dir.path()).unwrap();
    let auth_state_before = std::fs::read(&auth_state_path).unwrap();
    let archive_key_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), "ElastOS/System/Auth")
            .unwrap()
            .join("recovery-archive.key");

    let refused = post_full_recovery_export(&app, &authority.system_token, &intent, &token).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(refused.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(
        body.starts_with(
            "Home could not prepare your Recovery Kit: .AppData/LocalHost/GBA/ucity/damaged.sav \
             does not carry the label"
        ),
        "{body}"
    );
    assert!(body.ends_with(
        "upload it again in Library. After that, select Download Recovery Kit again; you will \
         approve with your passkey again."
    ));
    let replay = post_full_recovery_export(&app, &authority.system_token, &intent, &token).await;
    assert_eq!(replay.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(replay.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("already been used"));
    assert_eq!(std::fs::read(&auth_state_path).unwrap(), auth_state_before);
    assert!(!archive_key_path.exists());
    assert!(crate::auth::load_principal_root_protection(
        dir.path(),
        &authority.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .is_none());
    assert_eq!(std::fs::read(&damaged_path).unwrap(), damaged);

    // After the person moves the file out, a fresh approval succeeds even
    // when the scan outlasts the approval's 180 s lifetime.
    std::fs::remove_file(&damaged_path).unwrap();
    crate::api::auth_gateway::delay_next_full_recovery_scan_for_test(dir.path());
    let exported =
        export_full_recovery_bundle_response(&app, dir.path(), &authority, &principal).await;
    assert_eq!(exported.status(), StatusCode::OK);
    assert!(crate::auth::load_principal_root_protection(
        dir.path(),
        &authority.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .is_some());
}

/// Library asks for the files at the last moment, when they are counted and
/// their protection starts. What it is told comes here; if it gets them, it
/// reads for as long as the test runs.
#[cfg(unix)]
fn library_comes_late(
    dir: &std::path::Path,
) -> std::sync::mpsc::Receiver<anyhow::Result<crate::auth::reads::LifecycleReader>> {
    let (tell, told) = std::sync::mpsc::channel();
    let home = dir.to_owned();
    crate::auth::reads::after_readers_test::before_protection(dir, move || {
        let _ = tell.send(crate::auth::reads::share_principal_root_lifecycle(
            &home, true,
        ));
    });
    told
}

/// A new Profile needs the files alone too. It waits for Library, and then
/// nobody comes in until the files have their protection.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_profile_waits_for_library_and_then_has_the_files_alone() {
    use crate::auth::reads::{after_readers_test::watch, share_principal_root_lifecycle};
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("alex"));
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let _ = elastos_identity::load_or_create_did(dir.path()).unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let late = library_comes_late(dir.path());
    let mut waits = watch(dir.path(), None);
    let reading = share_principal_root_lifecycle(dir.path(), true).unwrap();
    let made = tokio::spawn(async move {
        super::home_system::home_test_post_json(
            &app,
            "/api/apps/people/profile",
            &authority.people_token,
            "null",
            json!({"display_name": "Alex"}),
        )
        .await
    });
    waits.recv().await.unwrap();
    assert!(!made.is_finished(), "the Profile did not wait");
    drop(reading);
    let (status, answer) = made.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{answer}");
    let told = late.try_recv().expect("the protection has started");
    assert!(told.is_err(), "Library came in before the protection");
}

/// Library shares the files while it reads. The kit waits for that. When it has
/// waited long enough, the approval is still there for the next try. After the
/// approval nobody comes in until the files have their protection.
#[cfg(unix)]
#[tokio::test]
async fn export_waits_for_library_with_one_approval() {
    use crate::auth::reads::{after_readers_test::watch, share_principal_root_lifecycle};
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let authority = passkey_authority_with_name(dir.path(), Some("alex"));
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    let intent = json!({
        "principal_id": authority.principal_id,
        "localhost_root": principal.localhost_root,
        "label": "Recovery test",
        "download_password": null,
    });
    let approval = step_up_token_for_app_context(
        dir.path(),
        SYSTEM_CAPSULE_ID,
        &authority.system_token,
        "auth.full-recovery-bundle.export",
        &intent,
    );
    let export = || post_full_recovery_export(&app, &authority.system_token, &intent, &approval);
    let reading = share_principal_root_lifecycle(dir.path(), true).unwrap();

    let _no_patience = watch(dir.path(), Some(std::time::Duration::ZERO));
    let refused = export().await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(refused.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&body),
        "Home could not prepare your Recovery Kit: Library is still reading your files. Try \
         again when it has finished. After that, select Download Recovery Kit again."
    );

    let mut waits = watch(dir.path(), None);
    let late = library_comes_late(dir.path());
    let exported = export();
    tokio::pin!(exported);
    tokio::select! {
        answer = &mut exported => panic!("the kit did not wait: {}", answer.status()),
        told = waits.recv() => told.unwrap(),
    }
    drop(reading);
    let exported = exported.await;
    let status = exported.status();
    let body = axum::body::to_bytes(exported.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let told = late.try_recv().expect("the protection has started");
    assert!(told.is_err(), "Library came in after the approval");
}

#[cfg(unix)]
#[tokio::test]
async fn export_with_protection_returns_kit_despite_damaged_file() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let authority = passkey_authority_with_name(dir.path(), Some("alex"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    let first =
        export_full_recovery_bundle_response(&app, dir.path(), &authority, &principal).await;
    assert_eq!(first.status(), StatusCode::OK);
    let protection = crate::auth::load_principal_root_protection(
        dir.path(),
        &authority.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .expect("the first export creates protection");

    // With protection in place, export only returns the archived kit: a
    // damaged file does not stop it and is left as it is.
    let damaged_uri = format!(
        "{}/.AppData/LocalHost/GBA/ucity/damaged.sav",
        principal.localhost_root
    );
    let damaged_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &damaged_uri).unwrap();
    std::fs::create_dir_all(damaged_path.parent().unwrap()).unwrap();
    let damaged = b"{\n  \"sche\xffma\": \"elastos.principal-root.object/v1\"".to_vec();
    std::fs::write(&damaged_path, &damaged).unwrap();
    let again =
        export_full_recovery_bundle_response(&app, dir.path(), &authority, &principal).await;
    let status = again.status();
    let body = axum::body::to_bytes(again.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(std::fs::read(&damaged_path).unwrap(), damaged);
    assert_eq!(
        crate::auth::load_principal_root_protection(
            dir.path(),
            &authority.principal_id,
            &principal.localhost_root,
        )
        .unwrap()
        .unwrap()
        .data_key_id,
        protection.data_key_id
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_full_recovery_bundle_recovers_existing_account_under_new_passkey() {
    let dir = tempfile::tempdir().unwrap();
    let (state, wallet_provider) = wallet_chain_test_state_with_observer(dir.path()).await;
    let app = gateway_router(state);
    let original = passkey_authority_with_name(dir.path(), Some("original"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let original_principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &original.proof_binding_id)
            .unwrap();
    let original_wallet_token = app_token_for_authority(dir.path(), WALLET_CAPSULE_ID, &original);

    let create_account = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/wallet/wallet/managed")
                .header("x-elastos-home-token", original_wallet_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "chain_namespace": "eip155",
                        "label": "Recovered Spending",
                        "create_new": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_account.status(), StatusCode::OK);

    let export_intent = json!({
        "principal_id": original.principal_id,
        "localhost_root": original_principal.localhost_root,
        "label": "Everything",
        "download_password": "test password",
    });
    let fresh_token = step_up_token_for_app_context(
        dir.path(),
        SYSTEM_CAPSULE_ID,
        &original.system_token,
        "auth.full-recovery-bundle.export",
        &export_intent,
    );
    let export = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/auth/recovery/full-export")
                .header("x-elastos-home-token", original.system_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "schema": "elastos.full-recovery-bundle.export.request/v1",
                        "principal_id": export_intent["principal_id"],
                        "localhost_root": export_intent["localhost_root"],
                        "label": export_intent["label"],
                        "step_up_token": fresh_token,
                        "download_password": "test password"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(export.status(), StatusCode::OK);
    let export_body = axum::body::to_bytes(export.into_body(), usize::MAX)
        .await
        .unwrap();
    let export_json: serde_json::Value = serde_json::from_slice(&export_body).unwrap();

    let replacement = passkey_authority_with_name_role_credential(
        dir.path(),
        Some("replacement"),
        crate::auth::RuntimePrincipalRole::Admin,
        "gateway-test-replacement-passkey",
    );
    let replacement_principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &replacement.proof_binding_id)
            .unwrap();
    let replacement_session_id = replacement.session_id.clone();

    let import = post_full_recovery_bundle_import(
        &app,
        dir.path(),
        replacement.system_token.as_str(),
        json!({
            "schema": "elastos.full-recovery-bundle.import.request/v1",
            "principal_id": replacement.principal_id,
            "localhost_root": replacement_principal.localhost_root,
            "package": export_json,
            "password": "test password",
            "reassign_to_current_principal": true
        }),
        None,
    )
    .await;
    let import_status = import.status();
    let import_body = axum::body::to_bytes(import.into_body(), usize::MAX)
        .await
        .unwrap();
    let import_text = String::from_utf8(import_body.to_vec()).unwrap();
    assert_eq!(
        import_status,
        StatusCode::OK,
        "unexpected recovery response: {import_text}"
    );
    let import_json: serde_json::Value = serde_json::from_str(&import_text).unwrap();
    assert_eq!(import_json["status"], "reassigned");
    assert_eq!(import_json["principal_id"], original_principal.principal_id);
    assert_eq!(
        import_json["localhost_root"],
        original_principal.localhost_root
    );
    assert_eq!(
        import_json["previous_principal_id"],
        replacement_principal.principal_id
    );
    assert_eq!(import_json["wallet_restore"]["status"], "complete");
    assert_eq!(import_json["wallet_restore"]["expected_count"], 1);
    assert_eq!(import_json["wallet_restore"]["imported_count"], 1);
    assert_eq!(import_json["runtime_audit"]["status"], "complete");
    assert!(import_json["home_token"]
        .as_str()
        .is_some_and(|value| !value.is_empty()));
    assert!(
        crate::auth::load_principal_for_proof_binding(dir.path(), &original.proof_binding_id)
            .is_err()
    );
    let recovered =
        crate::auth::load_principal_for_proof_binding(dir.path(), &replacement.proof_binding_id)
            .unwrap();
    assert_eq!(recovered.principal_id, original_principal.principal_id);
    assert_eq!(recovered.localhost_root, original_principal.localhost_root);
    assert!(!crate::auth::is_auth_session_active(
        dir.path(),
        &original.session_id,
        crate::auth::now_ts()
    )
    .unwrap());

    let replacement_system_token = import_json["system_token"].as_str().unwrap();
    let post_recovery_authority = runtime_wallet_authority_for_app_token(
        dir.path(),
        SYSTEM_CAPSULE_ID,
        replacement_system_token,
    );
    assert_eq!(
        post_recovery_authority.verified_context().principal_id(),
        original_principal.principal_id
    );
    assert_eq!(
        post_recovery_authority
            .verified_context()
            .proof_binding_id(),
        Some(replacement.proof_binding_id.as_str())
    );
    assert_ne!(
        post_recovery_authority.verified_context().session_id(),
        replacement_session_id
    );
    let requests = wallet_provider.requests.lock().await;
    let requests = decode_recorded_wallet_requests(&requests);
    let import_request = requests
        .iter()
        .find(|request| request.operation.kind() == WalletOperationKind::ImportManagedRecoverySet)
        .expect("post-reassignment typed managed recovery-set import");
    assert_wallet_authority(import_request, &post_recovery_authority);
}

/// A Full Recovery Bundle carries the signed People identity, and importing
/// it on a genuinely fresh machine — a different data root with a different
/// device key — restores the same Profile DID and authorizes the new device
/// through the normal signed-revision path, reported honestly in the response.
#[cfg(unix)]
#[tokio::test]
async fn test_full_recovery_bundle_restores_people_identity_on_a_fresh_machine() {
    assert_fresh_machine_full_recovery(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn test_full_recovery_after_real_enrollment_preserves_single_profile() {
    assert_fresh_machine_full_recovery(true).await;
}

async fn enroll_recovering_device_with_current_flow(app: &axum::Router) -> Value {
    enroll_owner_with_intent(app, json!({"purpose": "recover"})).await
}

async fn enroll_owner_with_intent(app: &axum::Router, intent: Value) -> Value {
    let request = |path: &str, cookie: &str, body: Value| {
        axum::http::Request::builder()
            .method("POST")
            .uri(path)
            .header("host", "localhost:61180")
            .header("origin", "http://localhost:61180")
            .header("cookie", cookie)
            .header(CONTENT_TYPE, "application/json")
            .extension(axum::extract::ConnectInfo(
                "127.0.0.1:1234".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let begin = app
        .clone()
        .oneshot(request(
            "/api/auth/passkey/register/begin",
            "",
            json!({"intent": intent}),
        ))
        .await
        .unwrap();
    assert_eq!(begin.status(), StatusCode::OK);
    let cookie = begin.headers()[axum::http::header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let begin: Value = serde_json::from_slice(
        &axum::body::to_bytes(begin.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    let attestation = crate::auth::owner_attestation_for_test(
        begin["options"]["publicKey"]["challenge"].as_str().unwrap(),
        "localhost",
        "http://localhost:61180",
    );
    let complete = app
        .clone()
        .oneshot(request(
            "/api/auth/passkey/register/complete",
            &cookie,
            json!({
                "ceremony_id": begin["ceremony_id"],
                "response": attestation,
                "intent": intent
            }),
        ))
        .await
        .unwrap();
    assert_eq!(complete.status(), StatusCode::OK);
    serde_json::from_slice(
        &axum::body::to_bytes(complete.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap()
}

async fn assert_fresh_machine_full_recovery(real_enrollment: bool) {
    let original_dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(original_dir.path(), std::fs::Permissions::from_mode(0o700))
            .unwrap();
    }
    let (original_state, _original_provider) =
        wallet_chain_test_state_with_observer(original_dir.path()).await;
    let original_app = gateway_router(original_state);
    let original = passkey_authority_with_name(original_dir.path(), Some("original"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(original_dir.path());
    let original_principal = crate::auth::load_principal_for_proof_binding(
        original_dir.path(),
        &original.proof_binding_id,
    )
    .unwrap();
    let _ = elastos_identity::load_or_create_did(original_dir.path()).unwrap();
    let (status, _) = super::home_system::home_test_post_json(
        &original_app,
        "/api/apps/people/profile",
        &original.people_token,
        "null",
        json!({"display_name": "Original Person"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let export_intent = json!({
        "principal_id": original.principal_id,
        "localhost_root": original_principal.localhost_root,
        "label": "Everything",
        "download_password": "test password",
    });
    let fresh_token = step_up_token_for_app_context(
        original_dir.path(),
        SYSTEM_CAPSULE_ID,
        &original.system_token,
        "auth.full-recovery-bundle.export",
        &export_intent,
    );
    let export = original_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/auth/recovery/full-export")
                .header("x-elastos-home-token", original.system_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "schema": "elastos.full-recovery-bundle.export.request/v1",
                        "principal_id": export_intent["principal_id"],
                        "localhost_root": export_intent["localhost_root"],
                        "label": export_intent["label"],
                        "step_up_token": fresh_token,
                        "download_password": "test password"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(export.status(), StatusCode::OK);
    let export_body = axum::body::to_bytes(export.into_body(), usize::MAX)
        .await
        .unwrap();
    let export_json: serde_json::Value = serde_json::from_slice(&export_body).unwrap();
    let saved = crate::collaboration_profile_authority::load_profile_authority(
        original_dir.path(),
        &original.principal_id,
        &original_principal.localhost_root,
    )
    .unwrap()
    .expect("first setup exports its new Profile");
    let profile_did = saved.document().profile_did.clone();
    assert_eq!(saved.document().display_name, "Original Person");
    assert_eq!(saved.document().revision, 1);

    // The fresh machine: a different data root whose device key cannot be the
    // original's.
    let fresh_dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(fresh_dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let (fresh_state, _fresh_provider) =
        wallet_chain_test_state_with_observer(fresh_dir.path()).await;
    let fresh_app = gateway_router(fresh_state);
    let replacement = if real_enrollment {
        enroll_recovering_device_with_current_flow(&fresh_app).await
    } else {
        let authority = passkey_authority_with_name(fresh_dir.path(), Some("replacement"));
        json!({
            "principal_id": authority.principal_id,
            "proof_binding_id": authority.proof_binding_id,
            "system_token": authority.system_token
        })
    };
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(fresh_dir.path());
    let replacement_principal = crate::auth::load_principal_for_proof_binding(
        fresh_dir.path(),
        replacement["proof_binding_id"].as_str().unwrap(),
    )
    .unwrap();
    let replacement_profile = crate::collaboration_profile_authority::load_profile_authority(
        fresh_dir.path(),
        &replacement_principal.principal_id,
        &replacement_principal.localhost_root,
    )
    .unwrap();

    let import = post_full_recovery_bundle_import(
        &fresh_app,
        fresh_dir.path(),
        replacement["system_token"].as_str().unwrap(),
        json!({
            "schema": "elastos.full-recovery-bundle.import.request/v1",
            "principal_id": replacement["principal_id"],
            "localhost_root": replacement_principal.localhost_root,
            "package": export_json,
            "password": "test password",
            "reassign_to_current_principal": true
        }),
        None,
    )
    .await;
    let import_status = import.status();
    let import_body = axum::body::to_bytes(import.into_body(), usize::MAX)
        .await
        .unwrap();
    let import_text = String::from_utf8(import_body.to_vec()).unwrap();
    assert_eq!(
        import_status,
        StatusCode::OK,
        "unexpected recovery response: {import_text}"
    );
    let import_json: serde_json::Value = serde_json::from_str(&import_text).unwrap();
    assert_eq!(import_json["status"], "reassigned");
    let people = &import_json["people_identity_restore"];
    assert_eq!(
        people["status"], "restored",
        "People restore status={} reason={}",
        people["status"], people["reason"]
    );
    assert_eq!(people["profile_did"], profile_did);
    assert_eq!(people["rebound_device"], true);
    assert_eq!(people["contact_store_restored"], false);
    // The session here has the person's identity from the other Home at once,
    // and it is not this computer's.
    for token in ["home_token", "system_token"] {
        let token = import_json[token].as_str().unwrap();
        let payload = decode_home_launch_token_payload_for_test(token);
        assert_eq!(payload["principal_did"], profile_did.as_str());
        let session = payload["session_id"].as_str().unwrap();
        let stored =
            crate::auth::load_active_session_grant(fresh_dir.path(), session, now_ts()).unwrap();
        assert_eq!(stored.principal_did, Some(profile_did.clone()));
    }
    let here = elastos_identity::load_or_create_did(fresh_dir.path())
        .unwrap()
        .1;
    assert_ne!(here, profile_did);

    // The recovered head on the fresh machine is the next signed revision,
    // keeps the person's name, and authorizes exactly this machine's device.
    let recovered_head = crate::collaboration_profile_authority::load_profile_authority(
        fresh_dir.path(),
        &original_principal.principal_id,
        &original_principal.localhost_root,
    )
    .unwrap()
    .expect("recovered profile authority present");
    assert_eq!(recovered_head.document().profile_did, profile_did);
    assert_eq!(
        recovered_head.document().revision,
        saved.document().revision + 1
    );
    assert_eq!(recovered_head.document().display_name, "Original Person");
    let summary = fresh_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header(
                    "x-elastos-home-token",
                    import_json["home_token"].as_str().unwrap(),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let summary_body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary_json: serde_json::Value = serde_json::from_slice(&summary_body).unwrap();
    assert_eq!(summary_json["authority"]["signed_in"], true);
    assert_eq!(
        summary_json["identity"]["profile_readiness"]["status"],
        "ready"
    );
    assert_eq!(
        summary_json["identity"]["profile"]["display_name"],
        "Original Person"
    );
    let (_, fresh_device_did) = elastos_identity::load_or_create_did(fresh_dir.path()).unwrap();
    assert!(recovered_head.authorizes_endpoint(&fresh_device_did));
    assert!(
        replacement_profile.is_none(),
        "recovery entry created an extra public Profile before restoring the original identity"
    );
}

struct MalformedFullRecoveryWalletProvider;

#[async_trait::async_trait]
impl Provider for MalformedFullRecoveryWalletProvider {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider(
            "malformed recovery test provider supports only raw requests".into(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }

    fn name(&self) -> &'static str {
        "malformed-full-recovery-wallet-provider"
    }

    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        assert_eq!(
            request.get("op").and_then(Value::as_str),
            Some(WALLET_BUS_OPERATION)
        );
        let wallet_request = WalletProviderRequestV2::decode_at(
            &serde_json::to_vec(request.get("request").unwrap()).unwrap(),
            crate::auth::now_ts(),
        )
        .unwrap();
        Ok(json!({
            "status": "ok",
            "data": WalletProviderResponseV2::for_request(
                &wallet_request,
                WalletResultV2::Ok {
                    data: json!({
                        "imported": true,
                        "account_count": 1,
                        "accounts": [],
                    }),
                },
            ),
        }))
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_full_recovery_bundle_returns_committed_root_and_retries_wallet_restore() {
    let dir = tempfile::tempdir().unwrap();
    let export_app = gateway_router(wallet_chain_test_state(dir.path()).await);
    let original = passkey_authority_with_name(dir.path(), Some("original"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let original_principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &original.proof_binding_id)
            .unwrap();
    let bundle = create_and_export_raw_full_recovery_bundle(
        &export_app,
        dir.path(),
        &original,
        &original_principal,
    )
    .await;
    assert_eq!(bundle["schema"], "elastos.full-recovery-bundle/v1");
    assert_eq!(bundle["wallet_recovery_keys"].as_array().unwrap().len(), 1);

    let replacement = passkey_authority_with_name_role_credential(
        dir.path(),
        Some("replacement"),
        crate::auth::RuntimePrincipalRole::Admin,
        "gateway-test-replacement-passkey",
    );
    let replacement_principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &replacement.proof_binding_id)
            .unwrap();
    let unavailable_app = gateway_router(test_state(dir.path()));
    let (status, incomplete) = import_raw_full_recovery_bundle(
        &unavailable_app,
        dir.path(),
        &replacement.system_token,
        &replacement_principal.principal_id,
        &replacement_principal.localhost_root,
        &bundle,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{incomplete}");
    assert_eq!(
        incomplete["schema"],
        "elastos.full-recovery-bundle.import.response/v2"
    );
    assert_eq!(incomplete["status"], "reassigned");
    assert_eq!(incomplete["wallet_restore"]["status"], "incomplete");
    assert_eq!(incomplete["wallet_restore"]["expected_count"], 1);
    assert_eq!(incomplete["wallet_restore"]["imported_count"], 0);
    assert_eq!(
        incomplete["wallet_restore"]["reason_code"],
        "wallet_provider_unavailable"
    );
    assert_eq!(incomplete["runtime_audit"]["status"], "complete");
    assert!(!incomplete.to_string().contains("private_key_hex"));
    let home_token = incomplete["home_token"].as_str().unwrap().to_string();
    let system_token = incomplete["system_token"].as_str().unwrap().to_string();

    let retry_app = gateway_router(wallet_chain_test_state(dir.path()).await);
    for (token, origin) in [
        (&home_token, "http://localhost:61180"),
        (&system_token, "null"),
    ] {
        let usable = retry_app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", origin)
                    .uri("/api/auth/recovery/status")
                    .header("x-elastos-home-token", token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(usable.status(), StatusCode::OK);
    }
    let old_token = retry_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/auth/recovery/status")
                .header("x-elastos-home-token", replacement.system_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        matches!(
            old_token.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ),
        "old pre-reassignment token remained usable: {}",
        old_token.status()
    );

    let (retry_status, complete) = import_raw_full_recovery_bundle(
        &retry_app,
        dir.path(),
        &system_token,
        incomplete["principal_id"].as_str().unwrap(),
        incomplete["localhost_root"].as_str().unwrap(),
        &bundle,
        false,
    )
    .await;
    assert_eq!(retry_status, StatusCode::OK, "{complete}");
    assert_eq!(complete["status"], "imported");
    assert_eq!(complete["wallet_restore"]["status"], "complete");
    assert_eq!(complete["wallet_restore"]["expected_count"], 1);
    assert_eq!(complete["wallet_restore"]["imported_count"], 1);
    assert_eq!(complete["wallet_restore"]["reason_code"], "none");
    assert_eq!(complete["runtime_audit"]["status"], "complete");

    let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    let incomplete_audit = auth_state
        .audit
        .iter()
        .find(|event| event.event_type == "auth.full_recovery_bundle.import_incomplete")
        .expect("incomplete Wallet restore audit");
    assert_eq!(incomplete_audit.result, "incomplete");
    assert!(incomplete_audit
        .reason
        .contains("reason_code=wallet_provider_unavailable"));
    assert!(incomplete_audit.reason.contains("expected_count=1"));
    assert!(incomplete_audit.reason.contains("imported_count=0"));
    let complete_audit = auth_state
        .audit
        .iter()
        .rev()
        .find(|event| event.event_type == "auth.full_recovery_bundle.imported")
        .expect("complete Wallet restore audit");
    assert_eq!(complete_audit.result, "ok");
    assert!(complete_audit.reason.contains("expected_count=1"));
    assert!(complete_audit.reason.contains("imported_count=1"));
    let audit_json = serde_json::to_string(&auth_state.audit).unwrap();
    assert!(!audit_json.contains("private_key_hex"));
    assert!(
        !audit_json.contains("1111111111111111111111111111111111111111111111111111111111111111")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_full_recovery_bundle_returns_tokens_when_outcome_audit_needs_retry() {
    let dir = tempfile::tempdir().unwrap();
    let export_app = gateway_router(wallet_chain_test_state(dir.path()).await);
    let original = passkey_authority_with_name(dir.path(), Some("original"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let original_principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &original.proof_binding_id)
            .unwrap();
    let bundle = create_and_export_raw_full_recovery_bundle(
        &export_app,
        dir.path(),
        &original,
        &original_principal,
    )
    .await;
    let replacement = passkey_authority_with_name_role_credential(
        dir.path(),
        Some("replacement"),
        crate::auth::RuntimePrincipalRole::Admin,
        "gateway-test-replacement-passkey",
    );
    let replacement_principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &replacement.proof_binding_id)
            .unwrap();
    let (import_state, wallet_provider) = wallet_chain_test_state_with_observer(dir.path()).await;
    let import_app = gateway_router(import_state);
    crate::auth::inject_recovery_reassignment_test_fault(
        dir.path(),
        crate::auth::RecoveryReassignmentTestFault::PostCommitOutcomeAudit,
    );

    let (status, incomplete) = import_raw_full_recovery_bundle(
        &import_app,
        dir.path(),
        &replacement.system_token,
        &replacement_principal.principal_id,
        &replacement_principal.localhost_root,
        &bundle,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{incomplete}");
    assert_eq!(incomplete["status"], "reassigned");
    assert_eq!(incomplete["wallet_restore"]["status"], "complete");
    assert_eq!(incomplete["runtime_audit"]["status"], "incomplete");
    assert_eq!(
        incomplete["runtime_audit"]["reason_code"],
        "runtime_audit_unavailable"
    );
    let terminal_retry_token = incomplete["runtime_audit"]["retry_token"]
        .as_str()
        .expect("signed non-secret terminal retry token")
        .to_string();
    assert!(!incomplete.to_string().contains("private_key_hex"));
    let home_token = incomplete["home_token"].as_str().unwrap();
    let system_token = incomplete["system_token"].as_str().unwrap();
    for (token, origin) in [
        (home_token, "http://localhost:61180"),
        (system_token, "null"),
    ] {
        let usable = import_app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", origin)
                    .uri("/api/auth/recovery/status")
                    .header("x-elastos-home-token", token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(usable.status(), StatusCode::OK);
    }
    let old_session = import_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/auth/recovery/status")
                .header("x-elastos-home-token", replacement.system_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        matches!(
            old_session.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ),
        "old pre-reassignment token remained usable: {}",
        old_session.status()
    );

    let mut same_id_same_count_substitution = bundle.clone();
    same_id_same_count_substitution["created_at"] =
        json!(bundle["created_at"].as_u64().unwrap() + 1);
    let mut kit_substitution = bundle.clone();
    kit_substitution["data_kit"]["instructions"][0] =
        json!("Substituted Recovery Kit instructions.");
    let mut wallet_key_substitution = bundle.clone();
    wallet_key_substitution["wallet_recovery_keys"][0]["private_key_hex"] =
        json!("2222222222222222222222222222222222222222222222222222222222222222");
    for (case, substituted) in [
        ("same-id same-count bundle", same_id_same_count_substitution),
        ("Recovery Kit", kit_substitution),
        ("Wallet key", wallet_key_substitution),
    ] {
        for reassign in [false, true] {
            let (substitution_status, substitution_response) =
                import_raw_full_recovery_bundle_with_terminal_retry(
                    &import_app,
                    dir.path(),
                    system_token,
                    (
                        incomplete["principal_id"].as_str().unwrap(),
                        incomplete["localhost_root"].as_str().unwrap(),
                    ),
                    &substituted,
                    reassign,
                    Some(&terminal_retry_token),
                )
                .await;
            assert_eq!(
                substitution_status,
                StatusCode::FORBIDDEN,
                "{case} substitution (reassign={reassign}) reused terminal evidence: {substitution_response}"
            );
        }
    }

    // A session whose principal holds another root cannot use the retry to
    // reassign anything.
    let other_root = passkey_authority_with_name_role_credential(
        dir.path(),
        Some("other-root"),
        crate::auth::RuntimePrincipalRole::Admin,
        "gateway-test-other-root-passkey",
    );
    let other_root_principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &other_root.proof_binding_id)
            .unwrap();
    let (other_root_status, other_root_response) =
        import_raw_full_recovery_bundle_with_terminal_retry(
            &import_app,
            dir.path(),
            &other_root.system_token,
            (
                &other_root_principal.principal_id,
                &other_root_principal.localhost_root,
            ),
            &bundle,
            true,
            Some(&terminal_retry_token),
        )
        .await;
    assert_eq!(
        other_root_status,
        StatusCode::FORBIDDEN,
        "terminal retry reassigned another root: {other_root_response}"
    );

    // Home retries exactly as it first imported (reassign mode). The root is
    // already this Kit's root, so the retry only completes the outcome record.
    let (reassign_retry_status, reassign_retry) =
        import_raw_full_recovery_bundle_with_terminal_retry(
            &import_app,
            dir.path(),
            system_token,
            (
                incomplete["principal_id"].as_str().unwrap(),
                incomplete["localhost_root"].as_str().unwrap(),
            ),
            &bundle,
            true,
            Some(&terminal_retry_token),
        )
        .await;
    assert_eq!(reassign_retry_status, StatusCode::OK, "{reassign_retry}");
    assert_eq!(reassign_retry["principal_id"], incomplete["principal_id"]);
    assert_eq!(
        reassign_retry["localhost_root"],
        incomplete["localhost_root"]
    );
    assert_eq!(reassign_retry["wallet_restore"]["status"], "complete");
    assert_eq!(reassign_retry["runtime_audit"]["status"], "complete");
    assert!(
        matches!(
            reassign_retry["people_identity_restore"]["status"].as_str(),
            Some("restored" | "absent")
        ),
        "{reassign_retry}"
    );

    let now = crate::auth::now_ts();
    let cross_session_grant = AuthSessionGrantV1 {
        schema: AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: format!("grant:{}", uuid_like_token()),
        session_id: format!("auth:{}", uuid_like_token()),
        principal_did: None,
        principal_id: incomplete["principal_id"].as_str().unwrap().to_string(),
        proof_binding_id: replacement.proof_binding_id.clone(),
        issued_at: now,
        expires_at: now + 12 * 60 * 60,
        apps: vec![SYSTEM_CAPSULE_ID.to_string()],
    };
    crate::auth::store_session_grant(dir.path(), cross_session_grant.clone()).unwrap();
    let cross_session_token =
        issue_home_launch_token_for_auth_grant(dir.path(), SYSTEM_CAPSULE_ID, &cross_session_grant)
            .unwrap();
    let (cross_session_status, cross_session_response) =
        import_raw_full_recovery_bundle_with_terminal_retry(
            &import_app,
            dir.path(),
            &cross_session_token,
            (
                incomplete["principal_id"].as_str().unwrap(),
                incomplete["localhost_root"].as_str().unwrap(),
            ),
            &bundle,
            false,
            Some(&terminal_retry_token),
        )
        .await;
    assert_eq!(
        cross_session_status,
        StatusCode::FORBIDDEN,
        "cross-session terminal replay succeeded: {cross_session_response}"
    );

    let (retry_status, complete) = import_raw_full_recovery_bundle_with_terminal_retry(
        &import_app,
        dir.path(),
        system_token,
        (
            incomplete["principal_id"].as_str().unwrap(),
            incomplete["localhost_root"].as_str().unwrap(),
        ),
        &bundle,
        false,
        Some(&terminal_retry_token),
    )
    .await;
    assert_eq!(retry_status, StatusCode::OK, "{complete}");
    assert_eq!(complete["wallet_restore"]["status"], "complete");
    assert_eq!(complete["runtime_audit"]["status"], "complete");
    assert_eq!(complete["runtime_audit"]["reason_code"], "none");

    let (repeat_status, repeated) = import_raw_full_recovery_bundle(
        &import_app,
        dir.path(),
        system_token,
        incomplete["principal_id"].as_str().unwrap(),
        incomplete["localhost_root"].as_str().unwrap(),
        &bundle,
        false,
    )
    .await;
    assert_eq!(repeat_status, StatusCode::OK, "{repeated}");
    assert_eq!(repeated["wallet_restore"]["status"], "complete");
    assert_eq!(repeated["runtime_audit"]["status"], "complete");

    let (new_session_status, new_session_repeat) = import_raw_full_recovery_bundle(
        &import_app,
        dir.path(),
        &cross_session_token,
        incomplete["principal_id"].as_str().unwrap(),
        incomplete["localhost_root"].as_str().unwrap(),
        &bundle,
        false,
    )
    .await;
    assert_eq!(new_session_status, StatusCode::OK, "{new_session_repeat}");
    assert_eq!(new_session_repeat["runtime_audit"]["status"], "complete");

    let (old_retry_status, _) = import_raw_full_recovery_bundle_with_terminal_retry(
        &import_app,
        dir.path(),
        &cross_session_token,
        (
            incomplete["principal_id"].as_str().unwrap(),
            incomplete["localhost_root"].as_str().unwrap(),
        ),
        &bundle,
        false,
        Some(&terminal_retry_token),
    )
    .await;
    assert_eq!(old_retry_status, StatusCode::FORBIDDEN);

    let unrelated = passkey_authority_with_name_role(
        dir.path(),
        Some("unrelated"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    for (token, root) in [
        (
            unrelated.system_token.as_str(),
            incomplete["localhost_root"].as_str().unwrap(),
        ),
        (cross_session_token.as_str(), "localhost://wrong-root"),
    ] {
        let (status, response) = import_raw_full_recovery_bundle(
            &import_app,
            dir.path(),
            token,
            incomplete["principal_id"].as_str().unwrap(),
            root,
            &bundle,
            false,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{response}");
    }

    let requests = wallet_provider.requests.lock().await;
    let import_count = decode_recorded_wallet_requests(&requests)
        .iter()
        .filter(|request| request.operation.kind() == WalletOperationKind::ImportManagedRecoverySet)
        .count();
    assert_eq!(
        import_count, 1,
        "terminal retry repeated a completed Wallet import"
    );
    let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    assert_eq!(
        auth_state
            .audit
            .iter()
            .filter(|event| event.event_type == "auth.recovery_kit.reassigned")
            .count(),
        1
    );
    assert_eq!(
        auth_state
            .audit
            .iter()
            .filter(|event| event.event_type == "auth.full_recovery_bundle.imported")
            .count(),
        1
    );
    assert!(!serde_json::to_string(&auth_state.audit)
        .unwrap()
        .contains("private_key_hex"));
}

#[cfg(unix)]
#[tokio::test]
async fn test_full_recovery_bundle_sanitizes_malformed_wallet_restore_after_reassignment() {
    let dir = tempfile::tempdir().unwrap();
    let export_app = gateway_router(wallet_chain_test_state(dir.path()).await);
    let original = passkey_authority_with_name(dir.path(), Some("original"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let original_principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &original.proof_binding_id)
            .unwrap();
    let bundle = create_and_export_raw_full_recovery_bundle(
        &export_app,
        dir.path(),
        &original,
        &original_principal,
    )
    .await;
    let replacement = passkey_authority_with_name_role_credential(
        dir.path(),
        Some("replacement"),
        crate::auth::RuntimePrincipalRole::Admin,
        "gateway-test-replacement-passkey",
    );
    let replacement_principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &replacement.proof_binding_id)
            .unwrap();
    let malformed_state = wallet_chain_test_state_with_shared_wallet_provider(
        dir.path(),
        Arc::new(MalformedFullRecoveryWalletProvider),
    )
    .await;
    let malformed_app = gateway_router(malformed_state);
    let (status, response) = import_raw_full_recovery_bundle(
        &malformed_app,
        dir.path(),
        &replacement.system_token,
        &replacement_principal.principal_id,
        &replacement_principal.localhost_root,
        &bundle,
        true,
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["status"], "reassigned");
    assert_eq!(response["wallet_restore"]["status"], "incomplete");
    assert_eq!(response["wallet_restore"]["expected_count"], 1);
    assert_eq!(response["wallet_restore"]["imported_count"], 0);
    assert_eq!(
        response["wallet_restore"]["reason_code"],
        "wallet_provider_invalid_response"
    );
    assert_eq!(response["runtime_audit"]["status"], "complete");
    assert!(response["home_token"]
        .as_str()
        .is_some_and(|token| !token.is_empty()));
    assert!(response["system_token"]
        .as_str()
        .is_some_and(|token| !token.is_empty()));
    let serialized = response.to_string();
    assert!(!serialized.contains("missing status"));
    assert!(!serialized.contains("invalid Wallet provider"));
    assert!(!serialized.contains("private_key_hex"));
}

/// A completed outcome recorded before ids bound the attempt (v1 id) still
/// answers a repeat import, so an upgraded Home does not restore over newer data.
#[cfg(unix)]
#[tokio::test]
async fn test_full_recovery_repeat_import_honours_v1_completed_outcome() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let owner = passkey_authority_with_name(dir.path(), Some("owner"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let owner_principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &owner.proof_binding_id).unwrap();
    let export =
        export_full_recovery_bundle_response(&app, dir.path(), &owner, &owner_principal).await;
    let export_status = export.status();
    let export_bytes = axum::body::to_bytes(export.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        export_status,
        StatusCode::OK,
        "full-export failed: {}",
        String::from_utf8_lossy(&export_bytes)
    );
    let bundle: Value = serde_json::from_slice(&export_bytes).unwrap();
    let imported_outcomes = || {
        crate::auth::load_auth_state(dir.path())
            .unwrap()
            .audit
            .into_iter()
            .filter(|event| event.event_type == "auth.full_recovery_bundle.imported")
            .collect::<Vec<_>>()
    };
    // The first import's outcome is held back (fault) and recorded instead
    // under the v1 id an older runtime wrote, through the normal append.
    crate::auth::inject_recovery_reassignment_test_fault(
        dir.path(),
        crate::auth::RecoveryReassignmentTestFault::PostCommitOutcomeAudit,
    );
    let (status, first) = import_raw_full_recovery_bundle(
        &app,
        dir.path(),
        &owner.system_token,
        &owner_principal.principal_id,
        &owner_principal.localhost_root,
        &bundle,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["runtime_audit"]["status"], "incomplete", "{first}");
    assert!(imported_outcomes().is_empty());
    let held: elastos_runtime::auth::RuntimeAuditEventV1 = serde_json::from_slice(
        &base64::Engine::decode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            first["runtime_audit"]["retry_token"].as_str().unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    let field = |name: &str| {
        held.reason
            .split(&format!("{name}="))
            .nth(1)
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string()
    };
    let expected_count: usize = field("expected_count").parse().unwrap();
    let bundle_sha256 = field("bundle_sha256");
    let mut v1 = held.clone();
    v1.event_id = crate::api::auth_gateway::full_recovery_outcome_audit_id(
        bundle["bundle_id"].as_str().unwrap(),
        &owner_principal.principal_id,
        "complete",
        "none",
        expected_count,
        expected_count,
        &bundle_sha256,
        None,
    );
    crate::auth::append_signed_full_recovery_outcome_audit_event(
        dir.path(),
        crate::auth::sign_audit_event(dir.path(), v1).unwrap(),
    )
    .unwrap();
    assert_eq!(imported_outcomes().len(), 1);

    let (status, repeated) = import_raw_full_recovery_bundle(
        &app,
        dir.path(),
        &owner.system_token,
        &owner_principal.principal_id,
        &owner_principal.localhost_root,
        &bundle,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{repeated}");
    assert_eq!(
        repeated["runtime_audit"]["status"], "complete",
        "{repeated}"
    );
    assert_eq!(
        imported_outcomes().len(),
        1,
        "the repeat import restored again instead of reading the v1 outcome"
    );
}

/// The owner lost every passkey and guest registration is off. The operator
/// arms a code on this computer; the sign-in screen registers a new passkey
/// bound to the owner's Recovery Kit, and the usual full import then restores.
#[cfg(unix)]
#[tokio::test]
async fn test_owner_recovery_restores_same_home_after_every_passkey_is_lost() {
    assert_owner_recovery_restores_same_home(false, false, false).await;
}

/// The same Kit was already imported on this Home (an earlier recovery or a
/// check). Recovering with it again is a new attempt with its own signed
/// outcome, not a collision that leaves the record incomplete.
#[cfg(unix)]
#[tokio::test]
async fn test_owner_recovery_with_a_kit_imported_here_before_records_its_outcome() {
    assert_owner_recovery_restores_same_home(true, false, false).await;
}

/// The recovery's auth file is written, then its save fails. The sessions the
/// written file revoked have ended, so their people's frame shells go even
/// though the route answers an error.
#[cfg(unix)]
#[tokio::test]
async fn owner_recovery_drops_frame_shells_when_its_save_fails_after_writing() {
    assert_owner_recovery_restores_same_home(false, true, false).await;
}

/// Recovery needs the passkey and the Recovery Kit, and no wallet. A wallet
/// sign-in file that cannot be read stops neither it nor the import after it.
#[cfg(unix)]
#[tokio::test]
async fn owner_recovery_goes_through_beside_a_damaged_wallet_sign_in_file() {
    assert_owner_recovery_restores_same_home(false, false, true).await;
}

async fn assert_owner_recovery_restores_same_home(
    kit_imported_before: bool,
    fail_after_write: bool,
    wallet_file_damaged: bool,
) {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let owner = passkey_authority_with_name(dir.path(), Some("owner"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let owner_principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &owner.proof_binding_id).unwrap();
    store_owner_passkey(dir.path(), &owner_principal);
    let export =
        export_full_recovery_bundle_response(&app, dir.path(), &owner, &owner_principal).await;
    let export_status = export.status();
    let export_bytes = axum::body::to_bytes(export.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        export_status,
        StatusCode::OK,
        "full-export failed: {}",
        String::from_utf8_lossy(&export_bytes)
    );
    let bundle: Value = serde_json::from_slice(&export_bytes).unwrap();
    assert!(!crate::auth::guest_registration_enabled(dir.path()).unwrap());
    if kit_imported_before {
        let (status, earlier) = import_raw_full_recovery_bundle(
            &app,
            dir.path(),
            &owner.system_token,
            &owner_principal.principal_id,
            &owner_principal.localhost_root,
            &bundle,
            false,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{earlier}");
        assert_eq!(earlier["runtime_audit"]["status"], "complete", "{earlier}");
    }

    // The Home restarted since, so it is locked while the owner recovers.
    #[cfg(unix)]
    crate::HomeKeyVault::lock(dir.path());
    let code =
        crate::auth::arm_owner_recovery(dir.path(), "http://localhost:61180", "localhost", 300)
            .unwrap();
    if wallet_file_damaged {
        let file = crate::auth::auth_state_path(dir.path())
            .unwrap()
            .with_file_name("wallet-signin.json");
        crate::auth_state_files::write_secret_bytes_atomic(&file, b"damaged").unwrap();
    }
    // In one case a guest is signed in at the browser where the owner recovers.
    let guest = fail_after_write.then(|| {
        let role = crate::auth::RuntimePrincipalRole::Guest;
        passkey_authority_with_name_role_credential(dir.path(), None, role, "recovery-guest")
    });
    let cookie = guest.as_ref().map_or(String::new(), |guest| {
        let headers = kit_import_headers(&guest.home_token);
        let name = super::super::gateway_home_token::home_session_cookie_name(&headers).unwrap();
        format!("{name}={}", guest.home_token)
    });
    let request = |path: &str, body: Value| {
        axum::http::Request::builder()
            .method("POST")
            .uri(path)
            .header("host", "localhost:61180")
            .header("origin", "http://localhost:61180")
            .header("cookie", &cookie)
            .header("x-elastos-owner-recovery", code.as_str())
            .header(CONTENT_TYPE, "application/json")
            .extension(axum::extract::ConnectInfo(
                "127.0.0.1:1234".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let begin = app
        .clone()
        .oneshot(request("/api/auth/owner-recovery/begin", json!({})))
        .await
        .unwrap();
    assert_eq!(begin.status(), StatusCode::OK);
    let begin: Value = serde_json::from_slice(
        &axum::body::to_bytes(begin.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    let attestation = crate::auth::passkey_attestation_with_id_for_test(
        begin["options"]["publicKey"]["challenge"].as_str().unwrap(),
        "localhost",
        "http://localhost:61180",
        b"replacement-owner-passkey",
    );
    // Recovery revokes the sessions of every record under the Kit's principal or
    // root, here also an older record of the same root under another id. A frame
    // shell cached for any of them must not outlive them; another person's stays.
    let sharer = "person:local:owner-root-sharer";
    root_sharing_principal(dir.path(), sharer, &owner_principal.localhost_root);
    let seed = super::super::gateway_home_system::seed_frame_shell_for_test;
    let replaced_shell = seed(&owner_principal.principal_id).await;
    let sharer_shell = seed(sharer).await;
    let bystander_shell = seed("person:local:owner-bystander").await;
    if fail_after_write {
        crate::auth::inject_recovery_reassignment_test_fault(
            dir.path(),
            crate::auth::RecoveryReassignmentTestFault::AfterAuthStateWrite,
        );
    }
    let complete = app
        .clone()
        .oneshot(request(
            "/api/auth/owner-recovery/complete",
            json!({"ceremony_id": begin["ceremony_id"], "response": attestation, "bundle": bundle}),
        ))
        .await
        .unwrap();
    let status = complete.status();
    let body = axum::body::to_bytes(complete.into_body(), 65536)
        .await
        .unwrap();
    if fail_after_write {
        assert!(!status.is_success(), "{}", String::from_utf8_lossy(&body));
        let keys = super::super::gateway_home_system::frame_shell_keys().await;
        assert!(
            !keys.contains(&replaced_shell),
            "the replaced owner's shell"
        );
        assert!(
            !keys.contains(&sharer_shell),
            "the root-sharing record's shell"
        );
        assert!(
            keys.contains(&bystander_shell),
            "another person's shell stays"
        );
        // The owner's session began in that file, and the guest's ended in it.
        let guest = guest.unwrap();
        let now = crate::auth::now_ts();
        assert!(!crate::auth::is_auth_session_active(dir.path(), &guest.session_id, now).unwrap());
        return;
    }
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let complete: Value = serde_json::from_slice(&body).unwrap();
    let keys = super::super::gateway_home_system::frame_shell_keys().await;
    assert!(
        !keys.contains(&replaced_shell),
        "owner recovery left the replaced owner's frame shell cached"
    );
    assert!(
        !keys.contains(&sharer_shell),
        "owner recovery left a root-sharing record's frame shell cached"
    );
    assert!(
        keys.contains(&bystander_shell),
        "another person's shell stays"
    );

    let recovered = crate::auth::load_principal_for_proof_binding(
        dir.path(),
        complete["proof_binding_id"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(recovered.principal_id, owner_principal.principal_id);
    assert_eq!(recovered.role, crate::auth::RuntimePrincipalRole::Admin);
    assert!(
        crate::auth::load_principal_for_proof_binding(dir.path(), &owner.proof_binding_id).is_err()
    );
    assert_eq!(
        crate::auth::active_admin_passkey_principal_count(dir.path()).unwrap(),
        1
    );

    // The replacement passkey opens Home with the passphrase the owner knows.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    {
        assert!(!crate::HomeKeyVault::is_unlocked(dir.path()));
        let unlock = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "http://localhost:61180")
                    .method("POST")
                    .uri("/api/auth/home/unlock")
                    .header(
                        "x-elastos-home-token",
                        complete["home_token"].as_str().unwrap(),
                    )
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"passphrase":"test Home passphrase"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unlock.status(), StatusCode::OK);
    }
    #[cfg(all(unix, not(feature = "passphrase-unlock")))]
    crate::auth::archive_custody::unlock_fixture(dir.path());

    // The new session restores the rest exactly as the sign-in screen does.
    let import = post_full_recovery_bundle_import(
        &app,
        dir.path(),
        complete["system_token"].as_str().unwrap(),
        json!({
            "schema": "elastos.full-recovery-bundle.import.request/v1",
            "principal_id": recovered.principal_id,
            "localhost_root": recovered.localhost_root,
            "bundle": bundle,
            "reassign_to_current_principal": true
        }),
        None,
    )
    .await;
    let import_status = import.status();
    let import: Value = serde_json::from_slice(
        &axum::body::to_bytes(import.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(import_status, StatusCode::OK, "{import}");
    assert_eq!(import["wallet_restore"]["status"], "complete", "{import}");
    assert_eq!(import["runtime_audit"]["status"], "complete", "{import}");

    // The code was used once; it opens nothing now.
    let reused = app
        .clone()
        .oneshot(request("/api/auth/owner-recovery/begin", json!({})))
        .await
        .unwrap();
    assert_eq!(reused.status(), StatusCode::FORBIDDEN);
}

fn store_owner_passkey(data_dir: &std::path::Path, owner_principal: &crate::auth::PrincipalRecord) {
    // A real Home keeps the owner's (now lost) passkey in its identity store.
    let owner_passkey = owner_principal.proof_binding.passkey.as_ref().unwrap();
    let mut store = elastos_identity::IdentityStore::new(data_dir).unwrap();
    store.load().unwrap();
    store.add_credential(elastos_identity::StoredCredential {
        credential_id: owner_passkey.credential_id.clone(),
        public_key: owner_passkey.public_key.clone(),
        sign_count: owner_passkey.sign_count,
        rp_id: owner_passkey.rp_id.clone(),
    });
    store.save().unwrap();
}

async fn replace_owner_passkey_from_kit(
    app: &axum::Router,
    data_dir: &std::path::Path,
    previous: &crate::auth::PrincipalRecord,
    file: &Value,
    credential_id: &[u8],
) -> (Value, axum::http::Request<Body>) {
    let (request, replay) = owner_recovery_requests(app, data_dir, file, credential_id).await;
    let complete = app.clone().oneshot(request).await.unwrap();
    let status = complete.status();
    let body = axum::body::to_bytes(complete.into_body(), 65536)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let complete: Value = serde_json::from_slice(&body).unwrap();

    let recovered = crate::auth::load_principal_for_proof_binding(
        data_dir,
        complete["proof_binding_id"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(recovered.principal_id, previous.principal_id);
    assert_eq!(recovered.localhost_root, previous.localhost_root);
    assert_eq!(recovered.role, crate::auth::RuntimePrincipalRole::Admin);
    assert!(
        crate::auth::load_principal_for_proof_binding(data_dir, &previous.proof_binding_id)
            .is_err()
    );
    assert_eq!(
        crate::auth::active_admin_passkey_principal_count(data_dir).unwrap(),
        1
    );

    (complete, replay)
}

async fn owner_recovery_requests(
    app: &axum::Router,
    data_dir: &std::path::Path,
    file: &Value,
    credential_id: &[u8],
) -> (axum::http::Request<Body>, axum::http::Request<Body>) {
    let code =
        crate::auth::arm_owner_recovery(data_dir, "http://localhost:61180", "localhost", 300)
            .unwrap();
    let request = |path: &str, body: Value| {
        axum::http::Request::builder()
            .method("POST")
            .uri(path)
            .header("host", "localhost:61180")
            .header("origin", "http://localhost:61180")
            .header("x-elastos-owner-recovery", code.as_str())
            .header(CONTENT_TYPE, "application/json")
            .extension(axum::extract::ConnectInfo(
                "127.0.0.1:1234".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let begin = app
        .clone()
        .oneshot(request("/api/auth/owner-recovery/begin", json!({})))
        .await
        .unwrap();
    assert_eq!(begin.status(), StatusCode::OK);
    let begin: Value = serde_json::from_slice(
        &axum::body::to_bytes(begin.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    let attestation = crate::auth::passkey_attestation_with_id_for_test(
        begin["options"]["publicKey"]["challenge"].as_str().unwrap(),
        "localhost",
        "http://localhost:61180",
        credential_id,
    );
    let mut input = file.clone();
    input["ceremony_id"] = begin["ceremony_id"].clone();
    input["response"] = serde_json::to_value(attestation).unwrap();
    (
        request("/api/auth/owner-recovery/complete", input),
        request("/api/auth/owner-recovery/begin", json!({})),
    )
}

fn write_protected_test_object(
    data_dir: &std::path::Path,
    principal_id: &str,
    localhost_root: &str,
    relative: &str,
    plaintext: &[u8],
) -> std::path::PathBuf {
    let uri = format!("{localhost_root}/{relative}");
    let path = elastos_common::localhost::rooted_localhost_fs_path(data_dir, &uri).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    crate::auth::write_principal_root_object(
        data_dir,
        principal_id,
        localhost_root,
        &uri,
        &path,
        plaintext,
    )
    .unwrap();
    path
}

#[cfg(unix)]
#[test]
fn recovery_status_reports_pending_journal_and_damage() {
    // A clean root, with one body-flipped envelope: status reads headers only,
    // so body damage is not listed, and the JSON has exactly today's fields.
    let dir = tempfile::tempdir().unwrap();
    let principal_id = "person:local:status-clean";
    let protection = crate::auth::store_test_principal_root_protection(dir.path(), principal_id);
    let root = protection.localhost_root.clone();
    let flipped_path =
        write_protected_test_object(dir.path(), principal_id, &root, "Documents/a.txt", b"body");
    let mut envelope: Value =
        serde_json::from_slice(&std::fs::read(&flipped_path).unwrap()).unwrap();
    let ciphertext = envelope["ciphertext"].as_str().unwrap().to_string();
    let replacement = if ciphertext.starts_with('A') {
        "B"
    } else {
        "A"
    };
    envelope["ciphertext"] = json!(format!("{replacement}{}", &ciphertext[1..]));
    let pretty = format!(
        "{{\n  \"schema\": {},\n  \"principal_id\": {},\n  \"localhost_root\": {},\n  \
         \"data_key_id\": {},\n  \"object_uri\": {},\n  \"cipher\": {},\n  \"nonce\": {},\n  \
         \"ciphertext\": {}\n}}",
        envelope["schema"],
        envelope["principal_id"],
        envelope["localhost_root"],
        envelope["data_key_id"],
        envelope["object_uri"],
        envelope["cipher"],
        envelope["nonce"],
        envelope["ciphertext"],
    );
    std::fs::write(&flipped_path, pretty).unwrap();
    let status = crate::api::auth_gateway::principal_root_recovery_status_for_verified_principal(
        dir.path(),
        principal_id,
        &root,
    )
    .unwrap();
    assert!(status.root_encrypted);
    assert!(status.objects_needing_attention.is_empty());
    let value = serde_json::to_value(&status).unwrap();
    let keys: std::collections::BTreeSet<String> =
        value.as_object().unwrap().keys().cloned().collect();
    let mut expected: std::collections::BTreeSet<String> = [
        "schema",
        "principal_id",
        "localhost_root",
        "root_encrypted",
        "recovery_configured",
        "recovery_download_available",
        "protection_configured",
        "required_actions",
        "crypto",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    // agents_built is left out when false. A reader still accepts that JSON.
    if status.agents_built {
        expected.insert("agents_built".to_string());
    }
    assert_eq!(keys, expected);
    assert_eq!(
        value.get("agents_built").is_some(),
        crate::agents::build_allows()
    );
    let sent: elastos_runtime::auth::PrincipalRootRecoveryStatusV1 =
        serde_json::from_value(value.clone()).unwrap();
    assert_eq!(sent.agents_built, status.agents_built);
    let mut without = value;
    without.as_object_mut().unwrap().remove("agents_built");
    let reread: elastos_runtime::auth::PrincipalRootRecoveryStatusV1 =
        serde_json::from_value(without).expect("a reader accepts agents_built left out");
    assert!(!reread.agents_built);

    // A damaged label is listed with its problem and action.
    let dir = tempfile::tempdir().unwrap();
    let principal_id = "person:local:status-damaged";
    let protection = crate::auth::store_test_principal_root_protection(dir.path(), principal_id);
    let root = protection.localhost_root.clone();
    let damaged_path =
        write_protected_test_object(dir.path(), principal_id, &root, "Documents/b.txt", b"body");
    let mut damaged = std::fs::read(&damaged_path).unwrap();
    damaged[9] = 0xff;
    std::fs::write(&damaged_path, &damaged).unwrap();
    let status = crate::api::auth_gateway::principal_root_recovery_status_for_verified_principal(
        dir.path(),
        principal_id,
        &root,
    )
    .unwrap();
    assert!(!status.root_encrypted);
    assert_eq!(status.objects_needing_attention_count, 1);
    assert_eq!(status.objects_needing_attention[0].path, "Documents/b.txt");
    assert_eq!(
        status.objects_needing_attention[0].problem,
        "label_unreadable"
    );
    assert!(status.objects_needing_attention[0]
        .action
        .starts_with("Documents/b.txt does not carry the label"));
    assert!(!status
        .required_actions
        .iter()
        .any(|action| action == "migrate_declared_plaintext_objects"));

    // A journal left by an interrupted migration is reported.
    let dir = tempfile::tempdir().unwrap();
    let principal_id = "person:local:status-journal";
    let protection = crate::auth::store_test_principal_root_protection(dir.path(), principal_id);
    let root = protection.localhost_root.clone();
    let legacy_uri = format!("{root}/Documents/legacy.txt");
    let legacy_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &legacy_uri).unwrap();
    std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
    std::fs::write(&legacy_path, b"legacy plaintext").unwrap();
    let inventory =
        crate::api::auth_gateway::principal_root_protected_object_inventory(dir.path(), &root);
    let activation =
        crate::auth::reads::begin_declarative_principal_root_protection_activation_migrating_plaintext(
            dir.path(),
            principal_id,
            &root,
            &inventory,
        )
        .unwrap_or_else(|error| panic!("{error}"));
    crate::auth::inject_principal_root_migration_test_fault(
        dir.path(),
        crate::auth::PrincipalRootMigrationTestFault::JournalPrepared,
    );
    assert!(
        crate::auth::migrate_principal_root_plaintext_objects_under_activation(
            &activation.guard,
            dir.path(),
            principal_id,
            &root,
            activation.plaintext_objects.clone(),
        )
        .is_err()
    );
    drop(activation);
    let status = crate::api::auth_gateway::principal_root_recovery_status_for_verified_principal(
        dir.path(),
        principal_id,
        &root,
    )
    .unwrap();
    assert!(!status.root_encrypted);
    assert!(status
        .required_actions
        .iter()
        .any(|action| action == "finish_interrupted_principal_root_migration"));
}

/// A new Home sets its passphrase after the passkey, so Wallet is closed while
/// the owner signs up. The default wallet comes with the first unlock, once,
/// and never in a Home that is being restored.
#[cfg(unix)]
#[tokio::test]
async fn the_default_wallet_of_a_new_home_waits_for_its_passphrase() {
    use std::sync::atomic::Ordering;
    for (intent, expected) in [
        (
            json!({"purpose": "create", "public_name": "Fresh Owner"}),
            2,
        ),
        (json!({"purpose": "recover"}), 0),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(dir.path(), mode).unwrap();
        let (state, wallet) = wallet_chain_test_state_with_observer(dir.path()).await;
        let app = gateway_router(state.clone());
        wallet.provider.closed.store(true, Ordering::Relaxed);
        let owner = enroll_owner_with_intent(&app, intent).await;
        let session = owner["session_id"].as_str().unwrap();
        let accounts = async || wallet.provider.accounts.lock().await.len();
        assert_eq!(accounts().await, 0, "Wallet is closed");
        // An unlock that did not open Wallet leaves the note for the next one.
        provision_deferred_default_evm_wallet(&state, session).await;
        assert_eq!(accounts().await, 0);
        wallet.provider.closed.store(false, Ordering::Relaxed);
        for _ in 0..2 {
            provision_deferred_default_evm_wallet(&state, session).await;
            assert_eq!(accounts().await, expected);
        }
        let asked = wallet.requests.lock().await.len();
        provision_deferred_default_evm_wallet(&state, session).await;
        assert_eq!(
            wallet.requests.lock().await.len(),
            asked,
            "it is asked once"
        );
    }
}

#[tokio::test]
async fn test_initial_owner_enrollment_provisions_default_evm_wallet_for_recovery_kit() {
    let request = |path: &str, cookie: &str, body: Value| {
        axum::http::Request::builder()
            .method("POST")
            .uri(path)
            .header("host", "localhost:61180")
            .header("origin", "http://localhost:61180")
            .header("cookie", cookie)
            .header(CONTENT_TYPE, "application/json")
            .extension(axum::extract::ConnectInfo(
                "127.0.0.1:1234".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::from(body.to_string()))
            .unwrap()
    };

    let original_dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(original_dir.path(), std::fs::Permissions::from_mode(0o700))
            .unwrap();
    }
    let (original_state, wallet_provider) =
        wallet_chain_test_state_with_observer(original_dir.path()).await;
    let original_app = gateway_router(original_state);

    let begin = original_app
        .clone()
        .oneshot(request(
            "/api/auth/passkey/register/begin",
            "",
            json!({"intent": {"purpose": "create", "public_name": "Fresh Owner"}}),
        ))
        .await
        .unwrap();
    assert_eq!(begin.status(), StatusCode::OK);
    let cookie = begin.headers()[axum::http::header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let begin: Value = serde_json::from_slice(
        &axum::body::to_bytes(begin.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    let attestation = crate::auth::owner_attestation_for_test(
        begin["options"]["publicKey"]["challenge"].as_str().unwrap(),
        "localhost",
        "http://localhost:61180",
    );
    let complete_payload = json!({
        "ceremony_id": begin["ceremony_id"],
        "response": attestation,
        "intent": {"purpose": "create", "public_name": "Fresh Owner"}
    });
    let complete = original_app
        .clone()
        .oneshot(request(
            "/api/auth/passkey/register/complete",
            &cookie,
            complete_payload.clone(),
        ))
        .await
        .unwrap();
    let complete_status = complete.status();
    let complete_bytes = axum::body::to_bytes(complete.into_body(), 65536)
        .await
        .unwrap();
    assert_eq!(
        complete_status,
        StatusCode::OK,
        "register/complete failed: {}",
        String::from_utf8_lossy(&complete_bytes)
    );
    let enrolled: Value = serde_json::from_slice(&complete_bytes).unwrap();
    // One address on two chains has one name, whichever chain is the default.
    let made = wallet_provider.provider.accounts.lock().await.clone();
    let named: Vec<_> = made
        .iter()
        .map(|account| (&account["chain_namespace"], &account["label"]))
        .collect();
    let name = json!("ELA Wallet");
    assert_eq!(
        named,
        [(&json!("eip155:20"), &name), (&json!("eip155:8453"), &name)]
    );
    // A finished setup is not repeated: it is refused, and never touches wallet-provider.
    let requests_before_replay = wallet_provider.requests.lock().await.len();
    let replay = original_app
        .clone()
        .oneshot(request(
            "/api/auth/passkey/register/complete",
            &cookie,
            complete_payload,
        ))
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        wallet_provider.requests.lock().await.len(),
        requests_before_replay,
        "enrollment replay must make zero wallet-provider calls"
    );
    let system_token = enrolled["system_token"].as_str().unwrap().to_string();
    let principal_id = enrolled["principal_id"].as_str().unwrap().to_string();
    let proof_binding_id = enrolled["proof_binding_id"].as_str().unwrap().to_string();
    let principal =
        crate::auth::load_principal_for_proof_binding(original_dir.path(), &proof_binding_id)
            .unwrap();

    // Default EVM wallet accounts (ESC + Base) are present immediately after fresh enrollment.
    let accounts_resp = original_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("GET")
                .uri("/api/apps/system/summary")
                .header("x-elastos-home-token", system_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let accounts_status = accounts_resp.status();
    let accounts_bytes = axum::body::to_bytes(accounts_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        accounts_status,
        StatusCode::OK,
        "system summary failed: {}",
        String::from_utf8_lossy(&accounts_bytes)
    );
    let accounts_json: Value = serde_json::from_slice(&accounts_bytes).unwrap();
    let accounts = accounts_json["wallet_accounts"]["accounts"]
        .as_array()
        .unwrap();
    assert_eq!(
        accounts.len(),
        2,
        "expected ESC + Base default accounts: {accounts_json}"
    );
    let esc_addr = accounts
        .iter()
        .find(|a| a["chain_namespace"] == "eip155:20")
        .and_then(|a| a["address"].as_str())
        .unwrap()
        .to_string();
    let base_addr = accounts
        .iter()
        .find(|a| a["chain_namespace"] == "eip155:8453")
        .and_then(|a| a["address"].as_str())
        .unwrap()
        .to_string();
    assert!(esc_addr.starts_with("0x"));
    assert_eq!(
        esc_addr.to_ascii_lowercase(),
        base_addr.to_ascii_lowercase()
    );

    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(original_dir.path());
    // The very first Recovery Kit download already carries the auto-generated wallet key.
    let export_intent = json!({
        "principal_id": principal_id,
        "localhost_root": principal.localhost_root,
        "label": "Initial Kit",
        "download_password": Value::Null,
    });
    let fresh_token = step_up_token_for_app_context(
        original_dir.path(),
        SYSTEM_CAPSULE_ID,
        &system_token,
        "auth.full-recovery-bundle.export",
        &export_intent,
    );
    let export = original_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/auth/recovery/full-export")
                .header("x-elastos-home-token", system_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "schema": "elastos.full-recovery-bundle.export.request/v1",
                        "principal_id": export_intent["principal_id"],
                        "localhost_root": export_intent["localhost_root"],
                        "label": export_intent["label"],
                        "step_up_token": fresh_token
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let export_status = export.status();
    let export_bytes = axum::body::to_bytes(export.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        export_status,
        StatusCode::OK,
        "full-export failed: {}",
        String::from_utf8_lossy(&export_bytes)
    );
    let bundle: Value = serde_json::from_slice(&export_bytes).unwrap();
    assert_eq!(
        bundle["included"]["wallet_recovery_key_count"]
            .as_u64()
            .unwrap_or(0),
        2,
        "initial recovery kit must include both auto-created EVM accounts: {bundle}"
    );

    // Enrolling with `purpose: "recover"` must NOT create an unrelated default wallet before restore.
    let recover_dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(recover_dir.path(), std::fs::Permissions::from_mode(0o700))
            .unwrap();
    }
    let (recover_state, _recover_provider) =
        wallet_chain_test_state_with_observer(recover_dir.path()).await;
    let recover_app = gateway_router(recover_state);
    let recovered_enrollment = enroll_recovering_device_with_current_flow(&recover_app).await;
    let recover_system_token = recovered_enrollment["system_token"].as_str().unwrap();
    let recover_principal_id = recovered_enrollment["principal_id"].as_str().unwrap();
    let recover_principal = crate::auth::load_principal_for_proof_binding(
        recover_dir.path(),
        recovered_enrollment["proof_binding_id"].as_str().unwrap(),
    )
    .unwrap();
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(recover_dir.path());
    let recover_accounts_resp = recover_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("GET")
                .uri("/api/apps/system/summary")
                .header("x-elastos-home-token", recover_system_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let recover_accounts_status = recover_accounts_resp.status();
    let recover_accounts_bytes =
        axum::body::to_bytes(recover_accounts_resp.into_body(), usize::MAX)
            .await
            .unwrap();
    assert_eq!(
        recover_accounts_status,
        StatusCode::OK,
        "recover summary failed: {}",
        String::from_utf8_lossy(&recover_accounts_bytes)
    );
    let recover_accounts_json: Value = serde_json::from_slice(&recover_accounts_bytes).unwrap();
    assert_eq!(
        recover_accounts_json["wallet_accounts"]["accounts"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "recover enrollment must start with zero local wallets before importing the Recovery Kit: {recover_accounts_json}"
    );

    // Importing that first Recovery Kit restores the auto-generated EVM wallet address.
    let import = post_full_recovery_bundle_import(
        &recover_app,
        recover_dir.path(),
        recover_system_token,
        json!({
            "schema": "elastos.full-recovery-bundle.import.request/v1",
            "principal_id": recover_principal_id,
            "localhost_root": recover_principal.localhost_root,
            "bundle": bundle,
            "reassign_to_current_principal": true
        }),
        None,
    )
    .await;
    let import_status = import.status();
    let import_bytes = axum::body::to_bytes(import.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        import_status,
        StatusCode::OK,
        "full-import failed: {}",
        String::from_utf8_lossy(&import_bytes)
    );
    let restored_json: Value = serde_json::from_slice(&import_bytes).unwrap();
    let restored_system_token = restored_json["system_token"].as_str().unwrap();
    let restored_accounts_resp = recover_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("GET")
                .uri("/api/apps/system/summary")
                .header("x-elastos-home-token", restored_system_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let restored_accounts_status = restored_accounts_resp.status();
    let restored_accounts_bytes =
        axum::body::to_bytes(restored_accounts_resp.into_body(), usize::MAX)
            .await
            .unwrap();
    assert_eq!(
        restored_accounts_status,
        StatusCode::OK,
        "restored summary failed: {}",
        String::from_utf8_lossy(&restored_accounts_bytes)
    );
    let restored_accounts: Value = serde_json::from_slice(&restored_accounts_bytes).unwrap();
    let restored_list = restored_accounts["wallet_accounts"]["accounts"]
        .as_array()
        .unwrap();
    assert_eq!(
        restored_list.len(),
        2,
        "restored accounts must recover both eip155:20 and eip155:8453: {restored_accounts}"
    );
    for namespace in ["eip155:20", "eip155:8453"] {
        let addr = restored_list
            .iter()
            .find(|a| a["chain_namespace"] == namespace)
            .and_then(|a| a["address"].as_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        assert_eq!(
            addr,
            esc_addr.to_ascii_lowercase(),
            "restored accounts must recover {namespace} -> {esc_addr}: {restored_accounts}"
        );
    }
}

#[cfg(unix)]
#[test]
fn recovery_status_reads_headers_only() {
    let _heavy = crate::test_support::enter_heavy_test_blocking();
    let dir = tempfile::tempdir().unwrap();
    let principal_id = "person:local:status-headers";
    let protection = crate::auth::store_test_principal_root_protection(dir.path(), principal_id);
    let root = protection.localhost_root.clone();
    write_protected_test_object(
        dir.path(),
        principal_id,
        &root,
        "Documents/film.mov",
        &vec![0x44; 100 * 1024 * 1024],
    );
    for index in 0..1_100 {
        write_protected_test_object(
            dir.path(),
            principal_id,
            &root,
            &format!("Documents/notes/{index:04}.txt"),
            b"note",
        );
    }
    let before = crate::auth::principal_root_scan_probes(dir.path());
    let status = crate::api::auth_gateway::principal_root_recovery_status_for_verified_principal(
        dir.path(),
        principal_id,
        &root,
    )
    .unwrap();
    let after = crate::auth::principal_root_scan_probes(dir.path());
    assert!(status.root_encrypted);
    assert_eq!(after.file_opens - before.file_opens, 1_101);
    // Heads only: no body is read, so nothing is decrypted.
    assert!(after.bytes_read - before.bytes_read <= 1_101 * (4 * 1024 + 3));
}

#[cfg(unix)]
#[test]
fn recovery_status_reports_agents_built_on_an_unprotected_root() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority_with_name(dir.path(), Some("unprotected"));
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &owner.proof_binding_id).unwrap();
    let status = crate::api::auth_gateway::principal_root_recovery_status_for_verified_principal(
        dir.path(),
        &principal.principal_id,
        &principal.localhost_root,
    )
    .unwrap();
    assert!(!status.protection_configured);
    assert_eq!(status.agents_built, crate::agents::build_allows());
}

#[cfg(unix)]
#[test]
fn recovery_status_reports_agents_built_on_a_protected_root() {
    let dir = tempfile::tempdir().unwrap();
    let principal_id = "person:local:agents-built-protected";
    let protection = crate::auth::store_test_principal_root_protection(dir.path(), principal_id);
    let status = crate::api::auth_gateway::principal_root_recovery_status_for_verified_principal(
        dir.path(),
        principal_id,
        &protection.localhost_root,
    )
    .unwrap();
    assert!(status.protection_configured);
    assert_eq!(status.agents_built, crate::agents::build_allows());
}

/// The headers a Home's own Recovery Kit import carries.
fn kit_import_headers(home_token: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-elastos-home-token", home_token.parse().unwrap());
    headers.insert("host", "localhost:61180".parse().unwrap());
    headers.insert("origin", "http://localhost:61180".parse().unwrap());
    headers
}

/// A Recovery Kit for `principal_id`'s freshly stored root protection.
fn stored_kit(dir: &std::path::Path, principal_id: &str) -> elastos_runtime::auth::RecoveryKitV1 {
    let stored = crate::auth::store_test_principal_root_protection(dir, principal_id);
    crate::auth::recovery_kit_from_archive(dir, stored.protectors[0].archive.as_ref().unwrap())
        .unwrap()
}

/// Gives another principal id a record under `root`, as an older record of
/// the same account can have.
fn root_sharing_principal(dir: &std::path::Path, principal_id: &str, root: &str) {
    crate::auth::store_test_human_principal(dir, principal_id);
    crate::auth::mutate_auth_state_for_test(dir, |state| {
        let record = state
            .principals
            .iter_mut()
            .find(|record| record.principal_id == principal_id)
            .unwrap();
        record.localhost_root = root.to_string();
    });
}

async fn import_kit_as(
    state: &GatewayState,
    importer: &TestPasskeyAuthority,
    kit: elastos_runtime::auth::RecoveryKitV1,
    reassign: bool,
) -> anyhow::Result<crate::api::auth_gateway::RecoveryKitImportResponse> {
    let record =
        crate::auth::load_principal_for_proof_binding(&state.data_dir, &importer.proof_binding_id)
            .unwrap();
    crate::api::auth_gateway::recovery_kit_import_inner(
        state,
        &kit_import_headers(&importer.home_token),
        crate::api::auth_gateway::RecoveryKitMaterialImport {
            principal_id: record.principal_id,
            localhost_root: record.localhost_root,
            kit,
            did_recovery_proof: None,
            reassign_to_current_principal: reassign,
        },
    )
    .await
}

/// A reassignment onto another account's Kit revokes the importer's former
/// identity and every record under the Kit's root. Frame shells cached for
/// each of them go; another person's stays.
#[tokio::test]
async fn kit_reassignment_drops_every_ended_persons_frame_shell() {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let importer = passkey_authority(dir.path());
    crate::auth::store_test_principal_root_protection(dir.path(), &importer.principal_id);
    let other = passkey_authority_with_name_role_credential(
        dir.path(),
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "kit-reassignment-other",
    );
    let other_record =
        crate::auth::load_principal_for_proof_binding(dir.path(), &other.proof_binding_id).unwrap();
    let kit = stored_kit(dir.path(), &other.principal_id);
    let sharer = "person:local:kit-root-sharer";
    root_sharing_principal(dir.path(), sharer, &other_record.localhost_root);
    let bystander = "person:local:kit-bystander";
    let seed = super::super::gateway_home_system::seed_frame_shell_for_test;
    let importer_shell = seed(&importer.principal_id).await;
    let other_shell = seed(&other.principal_id).await;
    let sharer_shell = seed(sharer).await;
    let bystander_shell = seed(bystander).await;

    let response = import_kit_as(&state, &importer, kit, true)
        .await
        .expect("the reassignment commits");
    assert_eq!(response.status, "reassigned");
    assert_eq!(response.principal_id, other.principal_id);
    assert_eq!(
        response.previous_principal_id.as_deref(),
        Some(importer.principal_id.as_str())
    );
    let keys = super::super::gateway_home_system::frame_shell_keys().await;
    assert!(
        !keys.contains(&importer_shell),
        "the importer's former shell"
    );
    assert!(!keys.contains(&other_shell), "the replaced account's shell");
    assert!(
        !keys.contains(&sharer_shell),
        "the root-sharing record's shell"
    );
    assert!(
        keys.contains(&bystander_shell),
        "another person's shell stays"
    );
}

/// The reassignment's auth file is written, then its save fails. Home finds the
/// written change and finishes it. The sessions that it revoked have ended, so
/// every ended person's frame shell goes.
#[cfg(unix)]
#[tokio::test]
async fn kit_reassignment_drops_frame_shells_when_its_save_fails_after_writing() {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let importer = passkey_authority(dir.path());
    crate::auth::store_test_principal_root_protection(dir.path(), &importer.principal_id);
    let other = passkey_authority_with_name_role_credential(
        dir.path(),
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "kit-reassignment-fault-other",
    );
    let other_record =
        crate::auth::load_principal_for_proof_binding(dir.path(), &other.proof_binding_id).unwrap();
    let kit = stored_kit(dir.path(), &other.principal_id);
    let sharer = "person:local:kit-fault-root-sharer";
    root_sharing_principal(dir.path(), sharer, &other_record.localhost_root);
    let seed = super::super::gateway_home_system::seed_frame_shell_for_test;
    let importer_shell = seed(&importer.principal_id).await;
    let other_shell = seed(&other.principal_id).await;
    let sharer_shell = seed(sharer).await;
    let bystander_shell = seed("person:local:kit-fault-bystander").await;
    crate::auth::inject_recovery_reassignment_test_fault(
        dir.path(),
        crate::auth::RecoveryReassignmentTestFault::AfterAuthStateWrite,
    );

    let response = import_kit_as(&state, &importer, kit, true)
        .await
        .expect("Home finishes the change that it wrote");
    assert_eq!(response.status, "reassigned");
    assert_eq!(response.principal_id, other.principal_id);
    let keys = super::super::gateway_home_system::frame_shell_keys().await;
    assert!(
        !keys.contains(&importer_shell),
        "the importer's former shell"
    );
    assert!(!keys.contains(&other_shell), "the replaced account's shell");
    assert!(
        !keys.contains(&sharer_shell),
        "the root-sharing record's shell"
    );
    assert!(
        keys.contains(&bystander_shell),
        "another person's shell stays"
    );
}

/// A same-account import ends the account's wallet sign-in sessions; its frame
/// shells go, and another person's stays.
#[tokio::test]
async fn same_account_kit_import_drops_the_persons_frame_shell() {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let owner = passkey_authority(dir.path());
    let kit = stored_kit(dir.path(), &owner.principal_id);
    let seed = super::super::gateway_home_system::seed_frame_shell_for_test;
    let owner_shell = seed(&owner.principal_id).await;
    let bystander_shell = seed("person:local:import-bystander").await;
    let response = import_kit_as(&state, &owner, kit, false)
        .await
        .expect("the import commits");
    assert_eq!(response.status, "imported");
    let keys = super::super::gateway_home_system::frame_shell_keys().await;
    assert!(!keys.contains(&owner_shell), "the person's frame shell");
    assert!(
        keys.contains(&bystander_shell),
        "another person's shell stays"
    );
}

/// A same-account import with a new root key ends the account's wallet sign-in
/// sessions when the key commits. When its audit row then fails, the person's
/// frame shells must still be gone.
#[tokio::test]
async fn kit_import_drops_the_persons_frame_shell_when_its_audit_fails() {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let owner = passkey_authority(dir.path());
    let record =
        crate::auth::load_principal_for_proof_binding(dir.path(), &owner.proof_binding_id).unwrap();
    let current =
        crate::auth::store_test_principal_root_protection(dir.path(), &owner.principal_id);
    let kit = stored_kit(dir.path(), &owner.principal_id);
    assert_ne!(kit.data_key_id, current.data_key_id);
    crate::auth::store_principal_root_protection(dir.path(), current).unwrap();
    let seed = super::super::gateway_home_system::seed_frame_shell_for_test;
    let owner_shell = seed(&owner.principal_id).await;
    let bystander_shell = seed("person:local:audit-bystander").await;
    crate::api::auth_gateway::fail_next_recovery_import_audit(dir.path());

    let error = import_kit_as(&state, &owner, kit.clone(), false)
        .await
        .expect_err("the audit row fails after the key commits")
        .to_string();
    assert!(
        error.contains("injected recovery import audit failure"),
        "{error}"
    );
    let stored = crate::auth::load_principal_root_protection(
        dir.path(),
        &owner.principal_id,
        &record.localhost_root,
    )
    .unwrap()
    .unwrap();
    assert_eq!(stored.data_key_id, kit.data_key_id, "the new key committed");
    let keys = super::super::gateway_home_system::frame_shell_keys().await;
    assert!(!keys.contains(&owner_shell), "the person's frame shell");
    assert!(
        keys.contains(&bystander_shell),
        "another person's shell stays"
    );
}

/// The open session alone does not import a kit: the passkey answers again, for
/// exactly this file, and a refused import leaves this Home as it was.
#[cfg(unix)]
#[tokio::test]
async fn full_recovery_import_waits_for_the_passkey_of_the_person_who_is_signed_in() {
    let home = HomeWithKit::new(true).await;
    std::fs::remove_file(home.profile_path()).unwrap();
    let request = json!({
        "schema": "elastos.full-recovery-bundle.import.request/v1",
        "principal_id": home.authority.principal_id,
        "localhost_root": home.root,
        "bundle": home.kit,
        "reassign_to_current_principal": false,
    });
    let send = |content_type: &'static str| {
        home.app.clone().oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/auth/recovery/full-import")
                .header("x-elastos-home-token", home.authority.system_token.as_str())
                .header(CONTENT_TYPE, content_type)
                .body(Body::from(request.to_string()))
                .unwrap(),
        )
    };
    let plain = send("text/plain").await.unwrap();
    assert_eq!(plain.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let (status, told) = json_of(send("application/json").await.unwrap()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{told}");
    assert!(
        told.as_str()
            .is_some_and(|told| told.contains("missing passkey step-up token")),
        "{told}"
    );
    assert!(!home.profile_path().exists());
}
