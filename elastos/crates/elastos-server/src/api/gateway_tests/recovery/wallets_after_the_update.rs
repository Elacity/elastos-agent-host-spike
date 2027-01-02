//! An earlier Home had MetaMask and UniSat as apps of their own. The update takes
//! those apps away, and Wallet keeps every address, permission and entry of history.

use super::*;
use crate::api::gateway::gateway_tests::home_system::home_test_get_json;
use crate::api::gateway::gateway_tests::wallet_migration::{
    confined, private_dir, register, router,
};
use crate::api::gateway::gateway_tests::wallet_signed_owner::wallet_session;
use crate::home_of_2_1_fixture::HomeOf21;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const APPS: [&str; 3] = ["wallet", "wallet-metamask", "wallet-unisat"];
const STORE: &str = "ElastOS/SystemServices/Wallet/wallet-state.json";
const BITCOIN: &str = "bip122:000000000019d6689c085ae165831e93";

/// A session of the person who already lives in this Home.
fn owner_of(home: &Path, person: &str) -> TestPasskeyAuthority {
    let principals = crate::auth::list_passkey_principals(home).unwrap();
    let owner = principals
        .into_iter()
        .find(|owner| owner.principal_id == person)
        .unwrap_or_else(|| panic!("{person} lives in this Home"));
    let now = crate::auth::now_ts();
    let grant = AuthSessionGrantV1 {
        schema: AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: format!("grant:{}", uuid_like_token()),
        session_id: format!("auth:{}", uuid_like_token()),
        principal_did: None,
        principal_id: owner.principal_id,
        proof_binding_id: owner.proof_binding_id,
        issued_at: now,
        expires_at: now + 60 * 60,
        apps: vec![HOME_CAPSULE_ID.to_string()],
    };
    crate::auth::store_session_grant(home, grant.clone()).unwrap();
    TestPasskeyAuthority {
        home_token: issue_home_launch_token_for_auth_grant(home, HOME_CAPSULE_ID, &grant).unwrap(),
        people_token: String::new(),
        system_token: String::new(),
        principal_id: grant.principal_id,
        proof_binding_id: grant.proof_binding_id,
        session_id: grant.session_id,
        grant_id: grant.grant_id,
    }
}

fn sign_in_of(home: &Path, owner: &TestPasskeyAuthority) -> Value {
    let now = crate::auth::now_ts();
    let actor = crate::auth::load_active_session_grant(home, &owner.session_id, now).unwrap();
    let methods = crate::auth::wallet_signin::list(home, &actor).unwrap();
    methods["methods"][0].clone()
}

/// What Wallet of an earlier version saved: a MetaMask and a UniSat address, each
/// the default of its chain, and a finished request of each.
fn saved_wallets(person: &str, evm: &str) -> Value {
    let mut store = json!({"accounts": [], "default_accounts": [], "approval_requests": []});
    for (connector, chain, address, proof, intent) in [
        (
            "wallet-metamask",
            "eip155:20",
            evm,
            "siwe",
            "browser_personal_sign",
        ),
        (
            "wallet-unisat",
            BITCOIN,
            "bc1q9vza2e8x573nczrlzms0wvx3gsqjx7vavgkx0l",
            "bip322_simple",
            "bitcoin_bip322_proof",
        ),
    ] {
        let account = format!("wallet:{chain}:{address}");
        let binding = format!("proof:{chain}:{address}");
        let now = crate::auth::now_ts() - 600;
        let mut add = |list: &str, entry: Value| store[list].as_array_mut().unwrap().push(entry);
        add(
            "accounts",
            json!({"account_id": account, "principal_id": person, "proof_binding_id": binding,
                "chain_namespace": chain, "address": address, "proof_type": proof,
                "connector_id": connector, "linked_at": now}),
        );
        add(
            "default_accounts",
            json!({"schema": "elastos.wallet.default_account/v1", "principal_id": person,
                "chain_namespace": chain, "intent": intent, "account_id": account, "set_at": now}),
        );
        add(
            "approval_requests",
            json!({"schema": "elastos.wallet.approval_request/v1",
                "request_id": format!("before-the-update-{connector}"), "kind": "signature",
                "status": "rejected", "wallet_outcome": "declined", "principal_id": person,
                "account_id": account, "proof_binding_id": binding, "chain_namespace": chain,
                "address": address, "proof_type": proof, "connector_id": connector,
                "intent": intent, "session_id": "session:before", "launch_id": "launch:before",
                "requested_by_actor": "browser",
                "resource": format!("elastos://wallet/{chain}/sign/{intent}"),
                "reason": "A request before the update", "payload": {"message": "Hello"},
                "payload_hash": format!("0x{}", "ab".repeat(32)), "created_at": now,
                "expires_at": now + 300, "resolved_at": now + 10}),
        );
    }
    store
}

fn save(home: &Path, place: &str, value: &Value) {
    let path = home.join(place);
    private_dir(path.parent().unwrap());
    std::fs::write(&path, value.to_string()).unwrap();
    std::fs::set_permissions(&path, PermissionsExt::from_mode(0o600)).unwrap();
}

/// Connects a wallet of this browser as Wallet and Home's own page do it: Wallet
/// puts the question, Home's page reads it, and Home says what the wallet signs.
async fn still_connects(state: &GatewayState, owner: &TestPasskeyAuthority, saved: &Value) {
    let home = state.data_dir.as_path();
    let connector = saved["connector_id"].as_str().unwrap();
    let address = saved["address"].as_str().unwrap();
    let apps = [WALLET_CAPSULE_ID, HOME_CAPSULE_ID];
    let token = app_token_for_authority_apps(home, WALLET_CAPSULE_ID, owner, &apps);
    let launch = require_carried_home_launch_token(home, &token, &[WALLET_CAPSULE_ID]);
    let context = launch.unwrap().context;
    let page = issue_home_launch_token_with_context(home, HOME_CAPSULE_ID, &context).unwrap();
    let wallet = json!({"wallet": connector.trim_start_matches("wallet-")});
    let asked = gateway_wallet_service::put(state, &context, "connect", wallet)
        .await
        .unwrap();
    let app = gateway_router(state.clone());
    let post = async |path: String, body: Value| {
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri(path)
            .header("x-elastos-home-token", &page)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX);
        let bytes = bytes.await.unwrap();
        let said = String::from_utf8_lossy(&bytes);
        assert_eq!(status, StatusCode::OK, "{connector}: {said}");
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };
    let number = json!({"number": asked["passkey"]["wallet_question"]});
    let question = post("/api/apps/home/wallet-question".into(), number).await;
    let step = &question["wallet"];
    assert_eq!(step["connector"], connector, "{question}");
    let action = json!({"kind": "link", "known": [address]});
    assert_eq!(step["action"], action, "{question}");

    let mut wanted = json!({"schema": "elastos.home.wallet-connector.effect.request/v1",
        "connector_id": connector, "connector_token": step["token"], "address": address});
    let place = match connector {
        "wallet-metamask" => {
            wanted["chain_id"] = json!(20);
            "evm"
        }
        _ => {
            wanted["network"] = json!("bitcoin");
            "bitcoin"
        }
    };
    let path = format!("/api/apps/home/wallet-connector/{place}/link/challenge");
    let signs = post(path, wanted).await["challenge"]["message"].take();
    let signs = signs.as_str().unwrap().to_ascii_lowercase();
    assert!(signs.contains(&address.to_ascii_lowercase()), "{signs}");
}

/// Updates this Home and reads Wallet afterwards. `kept` are files of this Home
/// that the update leaves as they were.
async fn updates_and_keeps_wallets(home: &Path, version: &str, person: &str, kept: &[&Path]) {
    let owner = owner_of(home, person);
    let signed_in = wallet_session(home, &owner);
    let method = sign_in_of(home, &owner);
    assert_eq!(method["proof_binding_id"], signed_in.proof_binding_id);
    let store = saved_wallets(person, method["address"].as_str().unwrap());
    private_dir(&home.join("ElastOS"));
    private_dir(&home.join("ElastOS/SystemServices"));
    save(home, STORE, &store);
    let files: Vec<_> = kept.iter().copied().chain([Path::new(STORE)]).collect();
    let read = || -> Vec<Vec<u8>> {
        files
            .iter()
            .map(|file| std::fs::read(home.join(file)).unwrap())
            .collect()
    };
    let before = read();

    crate::update::tests::installer::updates_from_an_earlier_release(home, version, &APPS).await;
    assert!(home.join("capsules/wallet").is_dir());
    for app in &APPS[1..] {
        assert!(!home.join("capsules").join(app).exists(), "{app} is gone");
    }
    assert!(read() == before, "the update leaves what Wallet saved");
    crate::host_lock::authorize_host_process_start(home).unwrap();

    let mut running = confined::spawn_wallet(home).await;
    let (app, registry) = router(home);
    register(&registry, running.provider.take().unwrap()).await;
    let token = app_token_for_authority(home, WALLET_CAPSULE_ID, &owner);
    let (status, summary) =
        home_test_get_json(&app, "/api/apps/wallet/wallet/summary", &token, "null").await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    for kind in ["metamask", "unisat"] {
        assert_eq!(summary["approval_methods"][kind]["available"], true);
    }
    let accounts = &summary["wallet_accounts"];
    let history = &summary["wallet_approvals"];
    assert_eq!(accounts["available"], true, "{accounts}");
    assert_eq!(history["available"], true, "{history}");
    for (list, shown, key) in [
        ("accounts", &accounts["accounts"], "account_id"),
        (
            "default_accounts",
            &accounts["default_accounts"],
            "account_id",
        ),
        (
            "approval_requests",
            &history["approval_requests"],
            "request_id",
        ),
    ] {
        for saved in store[list].as_array().unwrap() {
            let found = shown
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry[key] == saved[key])
                .unwrap_or_else(|| panic!("{list} keeps {saved}: {shown}"));
            if list != "default_accounts" {
                assert_eq!(found["connector_id"], saved["connector_id"], "{found}");
                assert_eq!(found["address"], saved["address"], "{found}");
            }
        }
    }

    let (status, inventory) =
        home_test_get_json(&app, "/api/apps/wallet/wallet/inventory", &token, "null").await;
    assert_eq!(status, StatusCode::OK, "{inventory}");
    assert_eq!(inventory["apps_available"], true, "{inventory}");
    let entries = inventory["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{inventory}");
    assert_eq!(entries[0]["sign_in"], method, "{inventory}");
    for (entry, saved) in entries.iter().zip(store["accounts"].as_array().unwrap()) {
        assert_eq!(entry["accounts"][0]["account_id"], saved["account_id"]);
    }
    let mut state = test_state(home);
    state.provider_registry = Some(registry);
    for saved in store["accounts"].as_array().unwrap() {
        still_connects(&state, &owner, saved).await;
    }
    crate::test_support::on_provider_runtime(running.bridge.shutdown())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_home_of_2_1_0_rc_4_keeps_its_wallets_after_the_update() {
    let home = HomeOf21::open("paying");
    let recorded = home.files();
    let kept: Vec<_> = recorded
        .keys()
        .map(|file| file.as_path())
        .filter(|file| {
            file.starts_with("capability_store") || file.ends_with("transaction-effects-v2.json")
        })
        .collect();
    assert_eq!(kept.len(), 5, "{kept:?}");
    let buyer = "person:local:2084a2511a1954b534b8970ce5d9e655";
    updates_and_keeps_wallets(&home.dir, "2.1.0-rc.4", buyer, &kept).await;
}

#[tokio::test]
async fn a_home_of_2_0_2_keeps_its_wallets_after_the_update() {
    let made: Value = serde_json::from_str(include_str!(
        "../../../../tests/fixtures/kits-of-2.0.2.json"
    ))
    .unwrap();
    let kit = &made["without_a_password"];
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    private_dir(home);
    let app = gateway_router(wallet_test_state(home).await);
    let new_owner = passkey_authority_with_name(home, Some("New computer"));
    crate::auth::archive_custody::unlock_fixture(home);
    let here =
        crate::auth::load_principal_for_proof_binding(home, &new_owner.proof_binding_id).unwrap();
    let (status, body) = import_raw_full_recovery_bundle(
        &app,
        home,
        &new_owner.system_token,
        &here.principal_id,
        &here.localhost_root,
        kit,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let person = kit["principal_id"].as_str().unwrap();
    assert_eq!(body["principal_id"], person, "{body}");
    drop(app);
    // The stand-in apps of the import make room for those of 2.0.2.
    std::fs::remove_dir_all(home.join("capsules")).unwrap();

    let permission = "ElastOS/SystemServices/WalletConnect/internet.json";
    let owner = owner_of(home, person);
    private_dir(&home.join("ElastOS/SystemServices"));
    save(
        home,
        permission,
        &json!({"status": "granted", "id": "answered-before-the-update", "at": 1_700_000_000,
            "principal": person, "proof": owner.proof_binding_id,
            "capability": crate::saved_permission::fixture::saved("walletconnect"),
            "cleanup_pending": false}),
    );
    updates_and_keeps_wallets(home, "2.0.2", person, &[Path::new(permission)]).await;
}
