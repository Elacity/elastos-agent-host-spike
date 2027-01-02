use super::super::gateway_home_token::bind_device_session_grant;
use super::super::gateway_tests::{r8d_passkey_rows::passkey_person, with_a_node};
use super::*;
use elastos_compute::providers::screen::words::{self, Service};

const MODEL: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
const PUBLISHER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";

fn no_allowed() -> HashMap<(String, String), Allowed> {
    HashMap::new()
}

fn row(name: &str, title: &str, role: &str) -> Value {
    json!({
        "name": name, "title": title, "role": role, "description": format!("{title} helps you."),
        "version": "1.0.0", "installed": true, "launchable": true, "launch_target": name,
        "source": "installed", "trust_state": "local-dev", "signature_state": "no-manifest-signature",
        "payment_state": "not-declared", "drm_state": "not-declared", "type": "wasm",
        "install_path": "/Users/somebody/Library/x", "route": format!("/apps/{name}/"),
        "icon": [{"size": 128, "route": format!("/apps/{name}/icons/icon-128.png")}],
        "requires": [], "accepted_content": [],
    })
}

fn others_row() -> Value {
    let mut row = row("notes", "Notes", "app");
    row["source"] = json!("installed-app");
    row["active_cid"] = json!(MODEL);
    row["publisher_did"] = json!(PUBLISHER);
    row["publisher_key"] = json!("aaaa-bbbb-cccc-dddd");
    row["publisher_approved"] = json!(true);
    row["install_number"] = json!(7);
    row["icon"] = json!([]);
    row
}

#[test]
fn web_access_save_failure_names_storage_instead_of_asking_again() {
    let failure = access_refusal(StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(failure.kind, Why::Unavailable);
    assert!(failure.text.contains("Check Home storage and try again"));
    assert_eq!(
        access_refusal(StatusCode::FORBIDDEN),
        refused(Why::Denied, NOT_ALLOWED)
    );
}

#[test]
fn a_catalog_update_follows_only_the_installation_in_inbox() {
    let notice = crate::app_update_news::Told {
        id: "update".into(),
        app: serde_json::from_value(json!({
            "publisher_did": PUBLISHER, "app_name": "notes", "install_number": 7,
            "active_cid": MODEL, "active_version": "1.0.0", "approved_asks": [],
            "previous_cid": null, "pending_update": null, "updated_at": 1,
        }))
        .unwrap(),
        cid: "bafybei-new".into(),
        version: "1.1.0".into(),
        found_at: 2,
        read: false,
        load: None,
    };
    let mut again = others_row();
    again["install_number"] = json!(8);
    let catalog = json!({"capsules": [others_row(), again]});
    let mut apps = installed_apps(&catalog, &Value::Null, &no_allowed());
    show_updates(&mut apps, vec![notice]);
    assert_eq!(apps[0]["available_version"], "1.1.0");
    assert_eq!(apps[0]["notification_id"], "app-update-available:update");
    assert!(apps[1].get("available_version").is_none());
}

#[test]
fn withdrawal_reason_is_separate_from_the_description_filter() {
    for reason in ["It loses notes", "It did lose my notes"] {
        let mut notes = others_row();
        notes["trust_state"] = json!("revoked");
        notes["revoked"] = json!(true);
        notes["launchable"] = json!(false);
        notes["description"] = json!(format!("Revoked by publisher: {reason}"));
        notes["withdrawal_reason"] = json!(reason);
        let catalog = json!({"capsules": [notes]});
        let apps = installed_apps(&catalog, &Value::Null, &no_allowed());
        assert_eq!(apps[0]["withdrawal_reason"], reason);
        assert!(!apps[0]["about"].as_str().unwrap().contains(reason));
    }
}

#[test]
fn a_blank_withdrawal_reason_keeps_the_description() {
    let mut notes = others_row();
    notes["trust_state"] = json!("revoked");
    notes["withdrawal_reason"] = json!("   ");
    let apps = installed_apps(&json!({"capsules": [notes]}), &Value::Null, &no_allowed());
    assert!(apps[0].get("withdrawal_reason").is_none());
    assert_eq!(apps[0]["about"], "Notes helps you.");
}

#[test]
fn an_app_hears_what_a_person_may_see_and_no_place_no_address_and_no_key() {
    let mut library = row("library", "Library", "app");
    library["requires"] = json!([{"name": "object-provider", "kind": "capsule"}, {"name": "gone"}]);
    library["accepted_content"] = json!([{"name": "handbook"}]);
    let mut view = row("home-gui", "Home", "shell");
    view["role"] = json!("shell");
    let mut service = row("object-provider", "Storage", "provider");
    service["launchable"] = json!(false);
    let connector = row("wallet-walletconnect", "WalletConnect", "app");
    let mut technical = row("documents", "Documents", "viewer");
    technical["description"] = json!("Reads through the Runtime provider");
    let catalog = json!({"capsules": [library, view, service, connector, technical, others_row(),
        {"source": "signed-model-catalog", "name": "model"}, row("handbook", "Handbook", "content")]});
    let interfaces = json!({"interfaces": [{"capsule": "library",
        "interface": {"methods": [{"input_schema": {"accepts": [
            {"extensions": [".md", ".txt"]}, {"extensions": [".md"]},
            {"mode": "unsupported_family_diagnostic", "extensions": [".exe"]}]}}]},
        "bindings": [{"method": "capsule.open", "executable": true},
            {"method": "object.make_folder", "executable": true},
            {"method": "object.delete", "executable": false}]}]});
    let apps = installed_apps(&catalog, &interfaces, &no_allowed());
    let ids: Vec<_> = apps.iter().map(|app| app["id"].as_str().unwrap()).collect();
    let others = app_id(&others_row());
    assert_eq!(
        ids,
        [
            "library",
            "wallet-walletconnect",
            "documents",
            &others,
            "handbook"
        ]
    );
    let library = &apps[0];
    assert_eq!(library["needs"], json!(["Storage"]));
    assert_eq!(library["takes"], json!(["Handbook", ".md, .txt files"]));
    assert_eq!(library["can"], json!(["Open", "Make Folder"]));
    assert_eq!(library["opens"], json!({"app": "library", "start": {}}));
    assert_eq!(library["picture"], "catalog/icon/library");
    let through_wallet = json!({"app": "wallet", "start": {"connect": "wallet-walletconnect"}});
    assert_eq!(apps[1]["opens"], through_wallet);
    assert_eq!(
        apps[2]["about"],
        "Documents opens compatible files and content."
    );
    let others = &apps[3];
    assert_eq!(
        others["maker"],
        json!({"key": "aaaa-bbbb-cccc-dddd", "approved": true})
    );
    assert_eq!(
        (&others["removable"], others.get("picture")),
        (&json!(true), None)
    );
    let all = json!(apps).to_string();
    for hidden in ["/Users/", "/apps/", "did:key", "install_path", MODEL] {
        assert!(!all.contains(hidden), "{hidden}: {all}");
    }
}

#[test]
fn an_installation_and_an_offer_have_names_of_their_own() {
    let first = others_row();
    let mut again = others_row();
    again["install_number"] = json!(8);
    assert_ne!(app_id(&first), app_id(&again));
    let mut other = others_row();
    other["publisher_did"] = json!("did:key:other");
    assert_ne!(app_id(&first), app_id(&other));
    let offer = |did: &str, cid: &str| offer_id(&json!({"publisher_did": did, "bundle_cid": cid}));
    assert_ne!(offer("a", "x"), offer("b", "x"));
    assert_ne!(offer("a", "x"), offer("a", "y"));
    assert!(offer("a", "x").len() < 64 && app_id(&first).len() < 64);
}

#[test]
fn a_service_that_waits_is_not_installed_and_a_paid_offer_says_so() {
    let mut row = json!({"announcement": {}, "bundle_cid": MODEL, "publisher_did": PUBLISHER,
        "name": "notes", "access": {"item_id": "1"}});
    let paid = offer(&row).unwrap();
    assert_eq!(paid["paid"], true);
    row["screenshots"] = json!(["png data"]);
    let pictures = offer(&row).unwrap();
    assert_eq!(pictures["screenshots"], json!([screenshot_ref("png data")]));
    assert!(!pictures.to_string().contains("png data"));
    assert!(paid.get("access").is_none());
    row["access"] = Value::Null;
    row["service"] = json!({"name": "notes"});
    row["install_state"] = json!("waiting");
    let service = offer(&row).unwrap();
    assert_eq!(service["service"], true);
    assert_eq!(service["installed"], false);
    assert_eq!(service["paid"], false);
    let reply = json!({"service": "Notes", "waits": true});
    let result = install_result("Notes", &reply);
    assert_eq!(result["done"], false);
    assert_eq!(result["waiting"], true);
    assert!(result.get("said").is_none());
}

#[test]
fn an_offer_is_told_with_its_maker_and_every_ask_as_a_sentence() {
    let mut row = json!({"announcement": {}, "bundle_cid": MODEL, "publisher_did": PUBLISHER,
        "name": "notes", "version": "1.0.0", "description": " ", "trust_state": "asked",
        "publisher_fingerprint": "aaaa-bbbb-cccc-dddd", "install_state": "update",
        "human_asks": "• Read one file you choose.\n  - Save its own data.\n\n"});
    let told = offer(&row).unwrap();
    assert_eq!(
        told["asks"],
        json!(["Read one file you choose.", "Save its own data."])
    );
    assert_eq!(told["about"], "The publisher gave no description.");
    let maker = json!({"key": "aaaa-bbbb-cccc-dddd", "approved": false, "asked": true});
    assert_eq!((&told["maker"], &told["state"]), (&maker, &json!("update")));
    assert!(!told.to_string().contains("did:key"));
    row["human_asks"] = json!("");
    assert_eq!(
        offer(&row).unwrap()["asks"],
        json!(["It asks for nothing."])
    );
    // A list stays readable, and Home's own question has all of it.
    let many: Vec<_> = (1..=100).map(|n| format!("Ask {n}.")).collect();
    row["human_asks"] = json!(many.join("\n"));
    let told = offer(&row).unwrap();
    let told = told["asks"].as_array().unwrap();
    assert_eq!((told.len(), &told[59]), (61, &json!("Ask 60.")));
    assert_eq!(
        told[60],
        "And 40 more. Home shows all of them before it installs."
    );
    assert!(install_question(&row, &[]).says.ends_with(&many));
    row["human_asks"] = json!(vec!["x".repeat(1_500); 4].join("\n"));
    assert_eq!(offer(&row).unwrap()["asks"].as_array().unwrap().len(), 3);
    row["announcement"] = Value::Null;
    assert_eq!(offer(&row), None);

    let row = json!({"name": "notes", "version": "1.0.0",
        "publisher_fingerprint": "aaaa", "trust_state": "untrusted", "human_asks": "Read a file."});
    let question = install_question(&row, &[]);
    assert_eq!(
        (question.title.as_str(), question.yes.as_str()),
        ("Install “notes” 1.0.0?", "Install")
    );
    assert!(question.says[0].contains("Key: aaaa") && question.says[0].contains("new publisher"));
    assert_eq!(question.says[2], "Read a file.");
}

#[test]
fn a_model_that_home_did_not_check_is_not_told() {
    let model = json!({"source": "signed-model-catalog", "cid": MODEL, "title": "Qwen 3",
        "description": "The Runtime loads it", "publisher_did": PUBLISHER,
        "signature_state": "catalog-signature-verified", "content_size_bytes": 5,
        "model_memory_fit": "fits", "version": "1.0.0",
        "model_runtime": {"admitted": false, "kept": false, "dispatch_ready": false, "offer_id": null,
            "preparation": {"operation_id": "op-1", "cid": MODEL, "state": "preparing", "total_bytes": 9,
                "completed_bytes": 4, "cancel_requested": true, "admitted": false,
                "activation_pending": false, "failure_class": null}}});
    let catalog =
        |state: &str, model: &Value| json!({"model_catalog_state": state, "capsules": [model]});
    let told = models(&catalog("verified", &model)).unwrap();
    let first = &told["models"][0];
    assert_eq!(first["about"], "Language model for Assistant.");
    assert_eq!(first["runtime"]["work"]["done"], 4);
    assert_eq!(first["runtime"]["work"]["stopping"], true);
    let all = told.to_string();
    assert!(!all.contains("op-1") && !all.contains("did:key"), "{all}");
    for (state, field, wrong) in [
        ("unavailable", "title", json!("Qwen 3")),
        ("verified", "cid", json!("Qm1")),
        ("verified", "content_size_bytes", json!(0)),
        ("verified", "publisher_did", json!("somebody")),
    ] {
        let mut model = model.clone();
        model[field] = wrong;
        assert_eq!(
            models(&catalog(state, &model)).unwrap_err().text,
            MODELS_AWAY
        );
    }
    let none = models(&json!({"model_catalog_state": "unconfigured", "capsules": []})).unwrap();
    assert_eq!(none, json!({"state": "unconfigured", "models": []}));
}

#[test]
fn a_shared_model_says_who_gets_what_a_person_writes() {
    let offer = json!({"id": "remote:g:model:1", "title": "Large", "operation": "text.generate",
        "input_modalities": ["text/plain"], "output_modalities": ["text/plain"],
        "policy": {"concurrency_limit": 1, "input_bytes_limit": 100, "runtime_ms_limit": 30000},
        "remote_service": {"grant_id": "g", "peer_did": PUBLISHER, "display_name": "Ana", "expires_at": 200}});
    let mut hosted = offer.clone();
    hosted["id"] = json!("remote:g:model:2");
    hosted["hosted"] = json!({"requested_selector": "big-1", "backend_provider_label": "Venice", "payer": "this Home"});
    let mut over = offer.clone();
    over["remote_service"]["expires_at"] = json!(100);
    let mut local = offer.clone();
    local["remote_service"] = Value::Null;
    let reply = json!({"data": {"offers": [offer, offer, hosted, over, local],
        "remote_services": [{"status": "reachable"}, {"status": "unreachable"}]}});
    let told = shared_models(&reply, 100);
    assert_eq!(
        (
            told["models"].as_array().unwrap().len(),
            &told["unreachable"]
        ),
        (2, &json!(1))
    );
    let fact = |model: &Value, term: &str| {
        let facts = model["facts"].as_array().unwrap();
        let found = facts.iter().find(|fact| fact["term"] == term);
        found.map(|fact| fact["value"].as_str().unwrap().to_string())
    };
    let (plain, hosted) = (&told["models"][0], &told["models"][1]);
    assert_eq!(fact(plain, "What you write goes to").unwrap(), "Ana");
    assert_eq!(
        fact(plain, "Limits").unwrap(),
        "1 answer at a time; questions up to 100 bytes; 30 seconds"
    );
    assert_eq!(fact(plain, "Payer"), None);
    assert_eq!(
        fact(hosted, "What you write goes to").unwrap(),
        "Ana, then Venice"
    );
    assert_eq!(fact(hosted, "Payer").unwrap(), "The person at Ana");
    assert_eq!(fact(hosted, "Model").unwrap(), "big-1");
    assert!(!told.to_string().contains("did:key"));
}

#[test]
fn a_title_and_a_cover_are_all_that_a_document_gives() {
    let told = facts_of(
        "id",
        &json!({"name": format!(" {} ", "x".repeat(200)), "image": format!("ipfs://{MODEL}"),
        "price": "0"}),
    );
    let told = told.unwrap();
    assert_eq!(told["name"].as_str().unwrap().len(), MAX_TITLE_CHARS);
    assert_eq!(told["picture"], json!(format!("catalog/cover/{MODEL}")));
    assert_eq!(told.as_object().unwrap().len(), 3);
    assert_eq!(
        facts_of("id", &json!({"image": "https://example.com/x.png"})),
        None
    );
    assert_eq!(facts_of("id", &json!("text")), None);
    let answer = json!({"unavailable": true, "needsApproval": true, "channels": []});
    assert_eq!(channels(&answer)["state"], "needs-yes");
    assert_eq!(outside_state(&json!({"unavailable": true})), "unreachable");
}

#[test]
fn who_owns_this_home_is_not_told_that_somebody_else_does() {
    let reply = |status: StatusCode, body: Value| Reply { status, body };
    let own = "Sign in with your passkey first.";
    let wallet = json!({"code": "passkey_sign_in", "message": own});
    let told = install_refusal(&reply(StatusCode::FORBIDDEN, wallet));
    assert_eq!(told, refused(Why::Denied, own));
    let guest = json!({"error": "no"});
    let told = install_refusal(&reply(StatusCode::FORBIDDEN, guest));
    assert_eq!(told, refused(Why::Denied, OWNER_INSTALLS));
}

#[test]
fn a_service_has_another_name_when_its_apps_are_others() {
    let row = |apps: Value| {
        json!({"service": "x-1-weather", "word": "weather", "bundle_cid": MODEL,
        "publisher_did": PUBLISHER, "publisher_key": "aaaa", "state": "running", "about": null,
        "words": ["Read."], "saved_bytes": 5, "used_by": apps})
    };
    let app = |number: u64| json!([{"publisher_did": PUBLISHER, "app_name": "notes", "install_number": number}]);
    let told = |apps: Value| goods::services(&json!({"services": [row(apps)]})).remove(0);
    let (first, again, more) = (told(app(1)), told(app(1)), told(app(2)));
    assert_eq!(first, again);
    assert_ne!(first["id"], more["id"]);
    assert_eq!(first["used_by"], json!(["notes"]));
    assert_eq!(first["saved"], 5);
    let mut unseen = row(app(1));
    unseen["saved_bytes"] = Value::Null;
    let shown = goods::services(&json!({"services": [unseen]}));
    assert_eq!(shown[0].get("saved"), Some(&Value::Null));
    assert_eq!(first["about"], "The publisher gave no description.");
    assert!(!first.to_string().contains("did:key"));
    assert!(goods::services(&json!({})).is_empty());
}

/// A Home with the apps of the tests, and somebody who opened Marketplace there.
fn at_home() -> (tempfile::TempDir, GatewayState, HomeLaunchTokenContext) {
    let dir = tempfile::tempdir().unwrap();
    let state = super::super::gateway_tests::test_state(dir.path());
    let context = bind_device_session_grant(dir.path(), &[HOME_CAPSULE_ID]).unwrap();
    (dir, state, context)
}

#[tokio::test]
async fn installed_shows_the_inbox_update_to_both_owner_sessions_only() -> anyhow::Result<()> {
    use super::super::gateway_tests::resident_launch::{approve, signed_in_guest, signed_in_owner};
    use crate::bundle_admission::tests::{did, key, CID_A, CID_B};
    use crate::bundle_revocation::{record_revocations, sign_revocation, RevocationPayload};

    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let state = super::super::gateway_tests::test_state(home);
    let owner = signed_in_owner(home);
    let guest = signed_in_guest(home);
    let grant =
        crate::auth::load_active_session_grant(home, owner.session_id(), crate::auth::now_ts())?;
    let wallet = crate::auth::wallet_signin::tests::enabled_session_for_actor(home, &grant);
    let wallet = HomeLaunchTokenContext::for_test(
        wallet.principal_id,
        wallet.session_id,
        Some(wallet.proof_binding_id),
        wallet.grant_id,
        crate::auth::PrincipalKind::Human,
    );

    approve(home, true);
    let publisher = key(139); // The publisher approved by the resident launch fixture.
    let signer = did(&publisher.verifying_key());
    let app = serde_json::from_value(json!({
        "publisher_did": signer, "app_name": "notes", "active_cid": CID_A,
        "active_version": "1.0.0", "approved_asks": [], "updated_at": 1
    }))?;
    crate::app_install::list_app_for_test(home, app)?;
    let reason = "It did lose my notes";
    let withdrawal = RevocationPayload {
        schema: "elastos.capsule.revocation/v1".into(),
        publisher_did: signer.clone(),
        revoked_cid: CID_A.into(),
        sequence: 1,
        revoked_at: 2,
        reason: reason.into(),
    };
    record_revocations(home, &[sign_revocation(&publisher, &withdrawal)?])?;

    let before = gateway_marketplace_capsules::version(&state).await;
    crate::auth_state_files::write_secret_json_atomic(
        &home.join(crate::app_update_news::FILE),
        &json!({"schema": "elastos.apps.update-news/v1", "publishers": {
            (signer): [{"app_name": "notes", "version": "1.1.0", "cid": CID_B, "found_at": 3}]
        }}),
    )?;
    let after = gateway_marketplace_capsules::version(&state).await;
    assert_ne!(before, after);
    for (person, passkey_owner, sees_update) in [
        (&owner, true, true),
        (&guest, false, false),
        (&wallet, false, true),
    ] {
        let installed = answer(&state, person, "installed", json!({}), None)
            .await
            .unwrap();
        assert_eq!(installed["lists"], after);
        assert_eq!(installed["owner"], passkey_owner);
        let apps = installed["apps"].as_array().unwrap();
        let notes = apps.iter().find(|app| app["name"] == "Notes").unwrap();
        assert_eq!(notes["trust"], "revoked");
        assert_eq!(notes["withdrawal_reason"], reason);
        let cards = inbox_request_entries_for_test(
            home,
            person.principal_id(),
            person.proof_binding_id(),
            crate::auth::PrincipalKind::Human,
        )
        .await;
        let card = cards
            .iter()
            .find(|(_, kind, _)| kind == "app_update_available");
        assert_eq!(card.is_some(), sees_update);
        if let Some((id, _, _)) = card {
            assert_eq!(notes["available_version"], "1.1.0");
            assert_eq!(&notes["notification_id"], id);
        } else {
            assert!(notes.get("available_version").is_none());
            assert!(notes.get("notification_id").is_none());
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_removed_service_reports_files_that_could_not_be_deleted() -> anyhow::Result<()> {
    use crate::outside_services::{self, kept, tests::Pretended, Removal};
    let (dir, _, context) = at_home();
    let registry = ProviderRegistry::new();
    let home = dir.path();
    let service = Pretended::new(home, &registry, context.principal_id()).await;
    let row = outside_services::shown(home, |_| false)?.remove(0);
    let files = kept::ready(home, &service.name)?;
    // A link in place of the service folder is never a deletion target.
    let place = files.parent().unwrap();
    std::fs::rename(place, home.join("original"))?;
    std::os::unix::fs::symlink(home.join("original"), place)?;
    let asked = Removal {
        service: service.name,
        bundle_cid: row.bundle_cid,
        apps: vec![],
        delete_files: true,
    };
    let (status, answer) =
        gateway_marketplace_capsules::remove_service_answer(home.into(), asked).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(kept::here(home)?.is_empty());
    assert!(place.is_symlink() && home.join("original").is_dir());
    let told = answer["message"].as_str().unwrap();
    assert!(told.contains("is removed.") && told.contains("could not delete all"));
    Ok(())
}

#[tokio::test]
async fn lists_change_when_an_approved_service_stops_and_starts() -> anyhow::Result<()> {
    let (dir, mut state, context) = at_home();
    let registry = Arc::new(ProviderRegistry::new());
    let service = crate::outside_services::tests::Pretended::new(
        dir.path(),
        &registry,
        context.principal_id(),
    )
    .await;
    state.provider_registry = Some(registry.clone());
    let (owner, provider) = registry.get_with_owner(&service.name).await.unwrap();
    let running = gateway_marketplace_capsules::version(&state).await;
    registry.unregister(&owner, &service.name).await?;
    let stopped = gateway_marketplace_capsules::version(&state).await;
    assert_ne!(running, stopped);
    registry.register(&owner, provider, true).await?;
    assert_eq!(gateway_marketplace_capsules::version(&state).await, running);
    Ok(())
}

#[tokio::test]
async fn paid_app_operations_are_owner_only_and_pass_rows_omit_wallet_addresses() {
    use crate::app_pass_sale as sales;

    let person = passkey_person(MARKETPLACE_CAPSULE_ID);
    let home = person.parent.path();
    let state = GatewayState {
        data_dir: home.into(),
        cache_dir: home.into(),
        ..person.child_state()
    };
    let mut sale = sales::tests::sale("notes", "1");
    sale.principal_id = person.ctx.principal_id().into();
    sales::create(home, &sale).unwrap();
    let reply = answer(&state, &person.ctx, "passes", json!({}), None)
        .await
        .unwrap();
    let row = &reply["passes"][0];
    assert_eq!(row["app_name"], "notes");
    assert_eq!(row["mine"], true);
    assert_eq!(row["price"], sale.terms.price);
    assert!(row.get("address").is_none());

    crate::auth::mutate_auth_state_for_test(home, |auth| {
        let account = auth
            .principals
            .iter_mut()
            .find(|p| p.principal_id == person.ctx.principal_id())
            .unwrap();
        account.role = crate::auth::RuntimePrincipalRole::Guest;
    });
    for (operation, params) in [
        ("passes", json!({})),
        ("paid-apps", json!({"on":true})),
        ("sell-pass", json!({"app_name":"notes"})),
        ("pass-channels", json!({})),
    ] {
        let reply = answer(&state, &person.ctx, operation, params, None)
            .await
            .unwrap();
        assert_eq!(reply["state"], "refused", "{operation}");
        assert_eq!(reply["code"], "not_owner", "{operation}");
    }
}

#[tokio::test]
async fn every_operation_is_on_the_list_and_takes_only_its_own_words() {
    let (_dir, state, context) = at_home();
    for (operation, asks) in words::operations(Service::Catalog) {
        let strange = json!({"strange": 1});
        let told = answer(&state, &context, operation, strange.clone(), None).await;
        // These hand their words on, and the refusal comes back as data.
        match *operation {
            "item" => assert_eq!(told.unwrap()["code"], "invalid_start"),
            "buy" | "copy" => assert!(told.unwrap()["refused"]["code"].is_string()),
            _ => assert_eq!(told.unwrap_err().kind, Why::Invalid, "{operation}"),
        }
        let question = question(&state, &context, operation, strange)
            .await
            .unwrap_err();
        let expected = if *asks == words::Kind::HomeAsks {
            Why::Invalid
        } else {
            Why::NotFound
        };
        assert_eq!(question.kind, expected, "{operation}");
    }
    let unknown = answer(&state, &context, "wipe", json!({}), None)
        .await
        .unwrap_err();
    assert_eq!(unknown.text, "catalog has no operation named wipe");
    assert!(words::operation(Service::Catalog, "wipe").is_err());
}

#[tokio::test]
async fn a_home_answers_what_its_page_shows_and_is_kind_when_it_has_nothing() {
    let (_dir, state, context) = at_home();
    let (state, node) = with_a_node(state).await;
    let ask = |operation: &'static str| answer(&state, &context, operation, json!({}), None);
    let installed = ask("installed").await.unwrap();
    let apps = installed["apps"].as_array().unwrap();
    assert!(apps
        .iter()
        .any(|app| app["id"] == "library" && app["opens"]["app"] == "library"));
    assert_eq!(installed["protected_items"], false);
    let offers = ask("offers").await.unwrap();
    assert_eq!(offers["items"], json!([]));
    assert_eq!(offers["lists"], installed["lists"]);
    assert_eq!(offers["lists"].as_str().unwrap().len(), 64);
    assert_eq!(ask("models").await.unwrap()["models"], json!([]));
    // This Home has no chain that could name the coins.
    let prices = ask("prices").await.unwrap_err();
    assert_eq!(
        (prices.kind, prices.text.as_str()),
        (Why::Unavailable, COINS_AWAY)
    );
    assert!(ask("access").await.unwrap()["needs"].is_array());
    for (operation, params) in [
        ("install", json!({"id": "offer:none"})),
        ("remove", json!({"id": "app:none:1"})),
    ] {
        let refused = answer(&state, &context, operation, params.clone(), None)
            .await
            .unwrap_err();
        assert_eq!(refused.kind, Why::NotFound, "{operation}");
        assert_eq!(
            question(&state, &context, operation, params)
                .await
                .unwrap_err(),
            refused
        );
    }
    let model = answer(&state, &context, "model", json!({"id": "x"}), None)
        .await
        .unwrap_err();
    assert_eq!(model.kind, Why::NotFound);
    let facts = json!({"ids": vec!["x"; FACTS_AT_ONCE + 1]});
    let many = answer(&state, &context, "facts", facts, None)
        .await
        .unwrap_err();
    assert_eq!(many.kind, Why::Invalid);
    let icon = picture(&state, &context, "catalog/icon/library").await;
    assert!(icon.is_ok() || icon.unwrap_err().kind == Why::NotFound);
    for name in ["catalog/icon/../x", "catalog/cover/x", "somewhere/else", ""] {
        assert_eq!(
            picture(&state, &context, name).await.unwrap_err().kind,
            Why::NotFound
        );
    }
    node.shutdown().await;
}

/// While Home cannot look, nobody knows what is offered. So no list is empty
/// and no app is gone for that reason.
#[tokio::test]
async fn a_look_at_published_apps_that_failed_is_told_as_one() {
    let (_dir, never, context) = at_home();
    let (later, node) = with_a_node(never.clone()).await;
    let id = json!({"id": "offer:none"});
    let gone = question(&later, &context, "install", id.clone())
        .await
        .unwrap_err();
    assert_eq!((gone.kind, gone.text.as_str()), (Why::NotFound, GONE_OFFER));
    node.shutdown().await;
    for state in [&never, &later] {
        let away = || refused(Why::Unavailable, OFFERS_AWAY);
        let offers = answer(state, &context, "offers", json!({}), None).await;
        assert_eq!(offers.unwrap_err(), away());
        let asked = question(state, &context, "install", id.clone()).await;
        assert_eq!(asked.unwrap_err(), away());
        let done = answer(state, &context, "install", id.clone(), None).await;
        assert_eq!(done.unwrap_err(), away());
    }
}

/// Only Home's own launch gives a context. Without a live session there is no
/// answer at all.
#[tokio::test]
async fn a_person_who_signed_out_gets_no_answer() {
    let (dir, state, context) = at_home();
    crate::auth::revoke_session_grant(dir.path(), context.session_id(), now_ts()).unwrap();
    for (operation, _) in words::operations(Service::Catalog) {
        let refused = answer(&state, &context, operation, json!({}), None)
            .await
            .unwrap_err();
        assert_eq!(
            (refused.kind, refused.text.as_str()),
            (Why::Denied, NOT_SIGNED_IN)
        );
    }
}

#[tokio::test]
async fn the_owner_removes_the_installation_that_the_screen_shows_and_no_newer_one() {
    let (dir, state, context) = at_home();
    let (state, node) = with_a_node(state).await;
    let listed = || {
        let app = serde_json::from_value(json!({"publisher_did": PUBLISHER, "app_name": "notes",
            "active_cid": MODEL, "active_version": "1.0.0",
            "approved_asks": [{"resource": "localhost://people/self/identity", "actions": ["read"]}],
            "previous_cid": null, "pending_update": null, "updated_at": 1}));
        crate::app_install::list_app_for_test(dir.path(), app.unwrap()).unwrap()
    };
    let before = gateway_marketplace_capsules::version(&state).await;
    let offers = || answer(&state, &context, "offers", json!({}), None);
    assert_eq!(offers().await.unwrap()["lists"], json!(before));
    assert_eq!(gateway_marketplace_capsules::version(&state).await, before);
    listed();
    assert_ne!(gateway_marketplace_capsules::version(&state).await, before);
    assert_ne!(offers().await.unwrap()["lists"], json!(before));
    let told = answer(&state, &context, "installed", json!({}), None)
        .await
        .unwrap();
    let apps = told["apps"].as_array().unwrap();
    let app = apps.iter().find(|app| app["name"] == "Notes").unwrap();
    assert_eq!(
        (&app["removable"], &app["maker"]["approved"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(app["asks"].as_array().unwrap().len(), 1);
    let id = json!({"id": app["id"]});
    let asked = question(&state, &context, "remove", id.clone())
        .await
        .unwrap();
    assert_eq!(
        (asked.title.as_str(), asked.danger),
        ("Remove “Notes”?", true)
    );
    // The app was removed and installed again since the screen was drawn.
    let ledger = dir.path().join("ElastOS/System/Auth/installed-apps.json");
    let mut newer: Value = serde_json::from_slice(&std::fs::read(&ledger).unwrap()).unwrap();
    newer["apps"][0]["install_number"] = json!(2);
    newer["number"] = json!(2);
    std::fs::write(&ledger, newer.to_string()).unwrap();
    let refused = answer(&state, &context, "remove", id, None)
        .await
        .unwrap_err();
    assert_eq!(
        (refused.kind, refused.text.as_str()),
        (Why::NotFound, GONE_APP)
    );
    assert_eq!(
        crate::app_install::list_installed_apps(dir.path())
            .unwrap()
            .len(),
        1
    );
    node.shutdown().await;
}

#[tokio::test]
async fn an_answer_to_the_card_of_a_publisher_ends_the_wait_for_it() {
    use super::super::gateway_home_publisher_trust::{answer_for_test, ask_owner, decision};
    let dir = tempfile::tempdir().unwrap();
    for approve in [false, true] {
        let wait = decision(dir.path(), PUBLISHER);
        ask_owner(dir.path(), PUBLISHER, "notes").unwrap();
        let (approved, ()) = tokio::join!(wait.approved(), async {
            answer_for_test(dir.path(), PUBLISHER, approve);
        });
        assert_eq!(approved.unwrap(), approve);
    }
    // Nobody is asked any more: the answer is what Home accepts now.
    assert!(decision(dir.path(), PUBLISHER).approved().await.unwrap());
    assert!(!decision(dir.path(), "did:key:other")
        .approved()
        .await
        .unwrap());
}

/// Two Homes: one publishes, the owner of the other installs with one press.
#[tokio::test]
async fn an_offered_app_installs_after_the_owner_approved_its_publisher_and_can_be_removed(
) -> anyhow::Result<()> {
    use super::super::gateway_home_publisher_trust::{answer_for_test, waiting_publishers};
    use crate::carrier;
    use std::fs;

    // Each person signs in on a Home of their own. What stands for that sign-in
    // in a test ends with the function, before the next one.
    let person = || {
        let person = passkey_person(MARKETPLACE_CAPSULE_ID);
        let state = person.child_state();
        (person.parent, person.ctx, state)
    };
    let (publisher, ..) = person();
    let (home, context, state) = person();
    let (a, b) = (publisher.path(), home.path());
    let node = |home: &std::path::Path| {
        let home = home.to_path_buf();
        async move {
            let (key, did) = elastos_identity::load_existing_did(&home)?;
            carrier::start_isolated_carrier_node_with_registry(&key, &did, home, None).await
        }
    };
    let (first, second) = (node(a).await?, node(b).await?);
    let state = GatewayState {
        data_dir: b.into(),
        cache_dir: b.into(),
        carrier_endpoint: Some(second.endpoint.clone()),
        ..state
    };
    fs::write(
        b.join("components.json"),
        br#"{"external":{},"profiles":{}}"#,
    )?;
    let port = first.endpoint.bound_sockets()[0].port();
    second.memory_lookup.add_endpoint_info(
        iroh::EndpointAddr::new(first.endpoint.id()).with_ip_addr(([127, 0, 0, 1], port).into()),
    );
    let app = a.join("marketplace-drafts/app");
    fs::create_dir_all(&app)?;
    let mut manifest: Value =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json("notes"))?;
    elastos_common::name_app_interfaces_in(&mut manifest);
    manifest["asks"] = json!([{"resource": "elastos://acme-notes/*", "actions": ["read"]}]);
    fs::write(app.join("capsule.json"), manifest.to_string())?;
    let program = include_str!("../../../../../tests/fixtures/components/v2-resident.wat");
    fs::write(app.join("app.component.wasm"), wat::parse_str(program)?)?;
    let holder = carrier::public_key_to_did(&first.endpoint.id())?;
    let offer =
        crate::marketplace_capsule_publish::publish_signed_third_party_bundle(a, holder, &app)?;
    let publisher_did = offer.publisher_did().to_string();
    let rows = carrier::market(&second.endpoint).await?;
    rows.0
        .lock()
        .await
        .receive(&serde_json::to_string(&offer)?)?;

    let ask =
        |operation: &'static str, params: Value| answer(&state, &context, operation, params, None);
    let offers = ask("offers", json!({})).await.unwrap();
    let offer = &offers["items"][0];
    assert_eq!(
        offer["asks"],
        json!(["Read all of the acme-notes service."])
    );
    assert_eq!(
        (&offer["state"], &offer["maker"]["approved"]),
        (&json!("available"), &json!(false))
    );
    let id = json!({"id": offer["id"]});

    // The owner says no: nothing is installed. Then they say yes.
    for approve in [false, true] {
        let answer = async {
            while !waiting_publishers(b).unwrap().contains(&publisher_did) {
                tokio::task::yield_now().await;
            }
            answer_for_test(b, &publisher_did, approve);
        };
        let install = ask("install", id.clone());
        tokio::pin!(install);
        // Nobody waits for a card that an ended installation no longer brings.
        tokio::select! {
            told = &mut install => panic!("it ended before the owner was asked: {told:?}"),
            () = answer => {}
        }
        let told = install.await;
        match approve {
            false => assert_eq!(told.unwrap_err().text, NOT_APPROVED),
            true => assert_eq!(
                told.unwrap(),
                json!({"done": true, "said": "notes is installed."})
            ),
        }
        let count = crate::app_install::list_installed_apps(b)?.len();
        assert_eq!(count, usize::from(approve));
    }
    let offers = ask("offers", json!({})).await.unwrap();
    assert_eq!(offers["items"][0]["state"], "installed");
    let installed = ask("installed", json!({})).await.unwrap();
    let apps = installed["apps"].as_array().unwrap();
    let notes = apps.iter().find(|app| app["removable"] == true).unwrap();
    assert_eq!(
        (&notes["maker"]["approved"], &notes["opens"]["app"]),
        (&json!(true), &json!("notes"))
    );
    let removed = ask("remove", json!({"id": notes["id"]})).await.unwrap();
    assert!(removed["said"]
        .as_str()
        .unwrap()
        .contains("Your saved data stays"));
    assert!(crate::app_install::list_installed_apps(b)?.is_empty());
    tokio::join!(first.shutdown(), second.shutdown());
    Ok(())
}

#[tokio::test]
async fn a_large_market_lists_previews_and_reads_one_picture_and_offer() -> anyhow::Result<()> {
    use crate::bundle_admission::tests::{did, key, CID_A};
    use crate::marketplace_capsule_discovery::{sign_capsule_announcement, SCHEMA};
    use base64::Engine;

    let (_dir, state, context) = at_home();
    let (state, node) = with_a_node(state).await;
    let market = crate::carrier::market(&node.endpoint).await?;
    // As large as a picture may be, and whole: a market takes no damaged one.
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |name: &[u8], data: &[u8]| {
        let (body, mut sum) = ([name, data].concat(), flate2::Crc::new());
        sum.update(&body);
        png.extend((data.len() as u32).to_be_bytes());
        png.extend(body);
        png.extend(sum.sum().to_be_bytes());
    };
    chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0]);
    chunk(b"IDAT", &[0; 24 * 1024 - 57]);
    chunk(b"IEND", b"");
    assert_eq!(png.len(), 24 * 1024);
    let image = base64::engine::general_purpose::STANDARD.encode(&png);
    let mut last = Value::Null;
    // Even without the other fields, two copies of each picture fill 8 MiB.
    for seed in 1..=128 {
        let publisher = key(seed);
        let maker = did(&publisher.verifying_key());
        let listing = serde_json::from_value(json!({
            "schema": SCHEMA, "publisher_did": maker, "holder_did": maker,
            "publisher_fingerprint": crate::publisher_key::fingerprint(&publisher.verifying_key()),
            "published_at": now_ts(), "bundle_cid": CID_A, "detached_signature": "sample",
            "name": format!("notes-{seed}"), "version": "1.0.0", "asks": [],
            "wit_interfaces": elastos_common::app_interfaces(), "screenshots": [image]
        }))?;
        last = json!(sign_capsule_announcement(&publisher, listing)?);
        market.0.lock().await.receive(&last.to_string())?;
    }
    let ask = Asker::new(&state, &context).unwrap();
    let market = ask.market().await.unwrap();
    assert!(market.to_string().len() < MAX_BODY);
    assert!(!market.to_string().contains(&image));
    let offers = ask.offers().await.unwrap();
    let items = offers["items"].as_array().unwrap();
    assert_eq!(items.len(), 128);
    let item = items
        .iter()
        .find(|item| item["name"] == "notes-128")
        .unwrap();
    let id = item["id"].as_str().unwrap();
    assert_eq!(ask.offered(id).await.unwrap()["announcement"], last);
    let name = item["screenshots"][0].as_str().unwrap();
    assert_eq!(picture(&state, &context, name).await.unwrap(), png);
    node.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn offers_explain_why_a_service_cannot_run_here() -> anyhow::Result<()> {
    use crate::bundle_admission::tests::{did, key, CID_A, CID_B};
    use crate::marketplace_capsule_discovery::{sign_capsule_announcement, SCHEMA};

    let publisher = key(1);
    let maker = did(&publisher.verifying_key());
    let name = crate::outside_services::full_name(&maker, "weather")?;
    let other = if cfg!(target_os = "linux") {
        "darwin-arm64"
    } else {
        "linux-amd64"
    };
    let signed = |word: &str, cid: &str, service: Value, asks: Value| -> anyhow::Result<String> {
        let listing = serde_json::from_value(json!({
            "schema": SCHEMA, "publisher_did": maker, "holder_did": maker,
            "publisher_fingerprint": crate::publisher_key::fingerprint(&publisher.verifying_key()),
            "published_at": now_ts(), "bundle_cid": cid, "detached_signature": "sample",
            "name": word, "version": "1.0.0", "wit_interfaces": elastos_common::app_interfaces(),
            "service": service, "asks": asks
        }))?;
        let notice = sign_capsule_announcement(&publisher, listing)?;
        Ok(serde_json::to_string(&notice)?)
    };
    let service = json!({"name": name, "word": "weather", "version": "1.0.0", "publisher_did": maker,
        "reason": "Read the weather.", "operations": {}, "keeps_files": false,
        "computers": [other], "file": "weather"});
    let asks = json!([{"resource": format!("elastos://{name}/*"), "actions": ["read"]}]);
    let (_dir, state, context) = at_home();
    let (state, node) = with_a_node(state).await;
    let market = crate::carrier::market(&node.endpoint).await?;
    for notice in [
        signed("weather", CID_A, service, json!([]))?,
        signed("forecast", CID_B, Value::Null, asks)?,
    ] {
        market.0.lock().await.receive(&notice)?;
    }
    let offers = answer(&state, &context, "offers", json!({}), None)
        .await
        .unwrap();
    node.shutdown().await;
    let items = offers["items"].as_array().unwrap();
    let item = |name: &str| items.iter().find(|item| item["name"] == name).unwrap();
    let reason = item("weather")["incompatible"].as_str().unwrap();
    assert!(reason.contains("not made for this kind of computer"));
    assert!(reason.contains(crate::outside_services::computer_words(other)));
    let key = &item("forecast")["needs"][0]["key"];
    assert!(key.as_str().is_some_and(|key| !key.is_empty()));
    assert_eq!(
        item("forecast")["needs"],
        json!([{"word": "weather", "key": key, "here": false, "offered": false, "incompatible": reason}])
    );
    Ok(())
}

#[test]
fn an_app_names_only_the_offer_that_can_bring_its_service() {
    let app = json!({"name": "notes", "announcement": {}, "bundle_cid": "app",
        "needs": [{"word": "weather", "service": "x-weather", "here": false},
                  {"word": "stored", "service": "x-stored", "here": true}]});
    let other = json!({"name": "weather", "announcement": {}, "bundle_cid": "elsewhere",
        "service": {"name": "x-weather"}, "incompatible": "This service runs only on Linux."});
    let mut local = other.clone();
    local["bundle_cid"] = json!("local");
    local["incompatible"] = Value::Null;
    let offers = [app.clone(), other.clone(), local.clone()];
    let brought = offer_of_service(&offers, &json!("x-weather")).unwrap();
    assert_eq!(offer_id(brought), offer_id(&local));
    let shown = needs(&app, &offers);
    assert_eq!(shown[0]["offered"], true);
    assert_eq!(shown[0]["incompatible"], Value::Null);
    assert_eq!(shown[1]["here"], true);
    let shown = needs(&app, &[app.clone(), other.clone()]);
    assert_eq!(shown[0]["offered"], false);
    assert_eq!(shown[0]["incompatible"], other["incompatible"]);
}

#[tokio::test]
async fn a_maker_answer_changes_the_list_even_when_the_apps_stay_the_same() -> anyhow::Result<()> {
    let (dir, state, _context) = at_home();
    crate::config_file::update(dir.path(), |table| {
        table.insert(crate::lasting::ENABLED_CONFIG_KEY.into(), true.into());
        Ok(())
    })?;
    let before = gateway_marketplace_capsules::version(&state).await;
    crate::lasting::after_a_round(dir.path(), &[(PUBLISHER.into(), Some(false))]);
    let after = gateway_marketplace_capsules::version(&state).await;
    assert_ne!(before, after);
    assert_eq!(after, gateway_marketplace_capsules::version(&state).await);
    Ok(())
}

#[tokio::test]
async fn an_unreadable_app_list_does_not_mean_that_the_app_went_away() -> anyhow::Result<()> {
    let (dir, state, context) = at_home();
    let file = dir.path().join(crate::app_install::FILE);
    std::fs::create_dir_all(file.parent().unwrap())?;
    std::fs::write(&file, "{")?;
    let installed = || answer(&state, &context, "installed", json!({}), None);
    assert_eq!(installed().await.unwrap_err().kind, Why::Unavailable);
    let remove = question(&state, &context, "remove", json!({"id":"app:none:1"})).await;
    assert_eq!(remove.unwrap_err().kind, Why::Unavailable);
    assert!(answer(&state, &context, "models", json!({}), None)
        .await
        .is_ok());
    std::fs::remove_file(file)?;
    assert!(installed().await.unwrap()["apps"].is_array());
    Ok(())
}
