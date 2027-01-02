//! "Who may do what": each line is a right that stands, and ending it there
//! asks for what ending it asked for before.
use super::*;

const LIST: &str = "/api/apps/system/rights";
const TAKE_BACK: &str = "/api/apps/system/rights/take-back";

async fn rights(app: &Router, token: &str) -> Value {
    let (status, list) = home_system::home_test_get_json(app, LIST, token, "null").await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["schema"], "elastos.rights/v1");
    list
}

async fn send(app: &Router, path: &str, token: &str, body: Value) -> (StatusCode, String) {
    let request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri(path)
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let answer = app.clone().oneshot(request).await.unwrap();
    let status = answer.status();
    let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX);
    (
        status,
        String::from_utf8(bytes.await.unwrap().to_vec()).unwrap(),
    )
}

fn names(list: &Value) -> Vec<&str> {
    let rows = list["rows"].as_array().unwrap().iter();
    rows.map(|row| row["name"].as_str().unwrap()).collect()
}

fn row<'a>(list: &'a Value, name: &str) -> &'a Value {
    let mut rows = list["rows"].as_array().unwrap().iter();
    rows.find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("{name}: {list}"))
}

/// What the row says its passkey step is about, signed by the person.
fn signed(data: &std::path::Path, token: &str, row: &Value) -> Value {
    let step = &row["step_up"];
    let operation = step["operation"].as_str().unwrap();
    let proof = step_up_token_for_app_context(data, "system", token, operation, &step["request"]);
    json!({"id": row["id"], "step_up_token": proof})
}

/// Agents are on for this owner, and the one named Gardener is turned on. Only
/// tests that need Unix ask for it.
#[cfg(unix)]
pub(super) fn an_active_agent(data: &std::path::Path, owner: &HomeLaunchTokenContext) -> String {
    let caller = crate::agents::Caller {
        principal_id: owner.principal_id(),
        proof_binding_id: owner.proof_binding_id().unwrap(),
        session_id: owner.session_id(),
    };
    let now = crate::auth::now_ts();
    // An agent's folder is protected with its owner's key.
    crate::auth::store_test_principal_root_protection(data, owner.principal_id());
    crate::agents::set_enabled(data, &caller, true, now).unwrap();
    let asked = crate::agents::CreateRequest {
        display_name: "Gardener".into(),
        agent_host: "agent-host".into(),
        request_id: "request-1".into(),
    };
    let admit = |host: &str| {
        let (registry, bundle) = ("bafkreiregistry", "bafkreibundle");
        let host =
            crate::agent_admission::VerifiedAgentHost::unchecked_for_test(host, registry, bundle);
        Ok(host)
    };
    let agent = crate::agents::create(data, &caller, &asked, admit, now).unwrap();
    crate::agents::set_active(data, &caller, &agent.agent_id, true, now).unwrap();
    agent.agent_id
}

#[tokio::test]
async fn browser_stands_in_the_list_and_ends_there_with_the_owners_passkey() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let guest = passkey_authority_with_name_role(
        data,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let mut state = test_state(data);
    let app = gateway_router(state.clone());
    assert_eq!(rights(&app, &owner.system_token).await["rows"], json!([]));

    state.browser_internet = granted_browser_internet(data);
    let app = gateway_router(state);
    let list = rights(&app, &owner.system_token).await;
    assert_eq!(names(&list), ["Browser"]);
    let browser = row(&list, "Browser").clone();
    assert_eq!(browser["rights"][0]["says"], json!(["Opens websites."]));
    assert_eq!(browser["step_up"]["operation"], "browser.internet.revoke");
    // Somebody who does not own this Home sees and ends nothing of it.
    let theirs = rights(&app, &guest.system_token).await;
    assert_eq!(
        (&theirs["rows"], &theirs["can_change"]),
        (&json!([]), &json!(false))
    );
    let id = json!({"id": browser["id"]});
    let stands = async || names(&rights(&app, &owner.system_token).await) == ["Browser"];
    let (status, _) = send(&app, TAKE_BACK, &guest.system_token, id.clone()).await;
    assert_ne!(status, StatusCode::OK);
    assert!(stands().await);
    let (status, why) = send(&app, TAKE_BACK, &owner.system_token, id).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{why}");
    assert!(stands().await, "nothing ends without the passkey");
    // Another app of Home cannot use this page's way.
    let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    let body = signed(data, &owner.system_token, &browser);
    let (status, _) = send(&app, TAKE_BACK, &inbox, body.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, list) = send(&app, TAKE_BACK, &owner.system_token, body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert!(!stands().await, "ended");
    // A second press, from another page that still shows it, changes nothing.
    let (status, _) = send(&app, TAKE_BACK, &owner.system_token, body).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!stands().await, "what ended stays ended");
}

/// An owner with an agent reads of it, or that Home cannot show it to them now.
/// Agents that are off can do nothing, and nothing is missing.
#[cfg(unix)]
#[tokio::test]
async fn an_agent_is_never_missing_without_a_word() {
    if !crate::agents::build_allows() {
        // A Home without agents in its program has none to show.
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let app = gateway_router(test_state(data));
    let wallet = wallet_signed_owner::wallet_session(data, &owner);
    let system = SYSTEM_CAPSULE_ID;
    let by_wallet = projection_launch_token_for_authority_context(data, system, &wallet);
    for token in [&owner.system_token, &by_wallet] {
        let list = rights(&app, token).await;
        assert_eq!(list["unread"], json!([]), "agents are off");
    }
    let opened = require_carried_home_launch_token(data, &owner.system_token, &[system]);
    an_active_agent(data, &opened.unwrap().context);
    let list = rights(&app, &owner.system_token).await;
    assert_eq!(names(&list), ["Gardener"]);
    assert_eq!(list["unread"], json!([]));
    let list = rights(&app, &by_wallet).await;
    assert_eq!(list["rows"], json!([]));
    assert_eq!(list["unread"], json!(["agents_passkey"]));

    let file = crate::agents::agent_file_path(data).unwrap();
    let mut other: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    other["a field that Home does not know"] = json!(null);
    std::fs::write(&file, other.to_string()).unwrap();
    for token in [&owner.system_token, &by_wallet] {
        let list = rights(&app, token).await;
        assert_eq!(list["unread"], json!(["agents"]), "{list}");
    }
}

/// The records of Browser, WalletConnect and Community decide about a right
/// each. One that cannot be read is no right that nobody has.
#[tokio::test]
async fn a_record_of_homes_own_apps_that_cannot_be_read_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    provision_signed_profile(data, &owner, "Ada");
    let chat = crate::collaboration_product::test_chat_product_port(data, "rights", "community");
    let presence = crate::collaboration_presence::CollaborationPresenceProductPort::new(
        chat.test_core().clone(),
    );
    let mut state = test_state(data);
    state.collaboration_presence_product_port = Some(presence.unwrap());
    let app = gateway_router(state);
    let list = rights(&app, &owner.system_token).await;
    assert_eq!(
        (&list["rows"], &list["unread"]),
        (&json!([]), &json!([])),
        "a Home where nobody was asked yet"
    );

    std::fs::write(data.join("browser-internet.json"), b"{").unwrap();
    let phones = data.join("ElastOS/SystemServices/WalletConnect");
    std::fs::create_dir_all(&phones).unwrap();
    std::fs::write(phones.join("internet.json"), b"{").unwrap();
    home_system::write_home_principal_object_json_for_authority(
        data,
        &owner,
        "community-presence.json",
        json!({}),
    );
    let list = rights(&app, &owner.system_token).await;
    assert_eq!(
        list["unread"],
        json!(["browser", "walletconnect", "community"]),
        "{list}"
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn an_app_of_home_loses_only_its_own_addresses() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let app = gateway_router(test_state(data));
    let prices = url::Url::parse(WALLET_PRICE_API_URL).unwrap();
    let prices = prices.host_str().unwrap().to_owned();
    let listed = vec![prices.clone(), "publisher.example".into()];
    crate::carrier_www::set_policy(data, true, Some(listed)).unwrap();
    let list = rights(&app, &owner.system_token).await;
    assert_eq!(names(&list), ["Wallet", "Other apps of this Home"]);
    assert_eq!(
        row(&list, "Other apps of this Home")["rights"][0]["says"][1],
        json!({"name": "publisher.example"})
    );
    let wallet = row(&list, "Wallet").clone();
    assert_eq!(
        wallet["step_up"]["request"],
        json!({"enabled": true, "allowed_hosts": ["publisher.example"]})
    );
    let body = signed(data, &owner.system_token, &wallet);
    // The list changed since the passkey signed: nothing is written.
    let more = vec![
        prices.clone(),
        "publisher.example".into(),
        "a.example".into(),
    ];
    crate::carrier_www::set_policy(data, true, Some(more)).unwrap();
    let (status, _) = send(&app, TAKE_BACK, &owner.system_token, body).await;
    assert_ne!(status, StatusCode::OK);
    assert!(crate::carrier_www::allows_host(data, &prices));
    let list = rights(&app, &owner.system_token).await;
    let body = signed(data, &owner.system_token, row(&list, "Wallet"));
    let (status, why) = send(&app, TAKE_BACK, &owner.system_token, body).await;
    assert_eq!(status, StatusCode::OK, "{why}");
    assert!(!crate::carrier_www::allows_host(data, &prices));
    for stays in ["publisher.example", "a.example"] {
        assert!(crate::carrier_www::allows_host(data, stays), "{stays}");
    }
    // A Home that allows every address says so in one line.
    crate::carrier_www::set_policy(data, true, None).unwrap();
    let list = rights(&app, &owner.system_token).await;
    assert_eq!(names(&list), ["The apps of this Home"]);
    crate::carrier_www::set_policy(data, false, None).unwrap();
    assert_eq!(rights(&app, &owner.system_token).await["rows"], json!([]));
    // A list that cannot be read is no empty list.
    std::fs::write(data.join("carrier/www-policy.json"), b"{").unwrap();
    let list = rights(&app, &owner.system_token).await;
    assert_eq!(list["unread"], json!(["web"]));
}

/// Chain addresses as Home's own helper names them: those of one network, or
/// those that Marketplace compares.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Default)]
struct ChainAddresses {
    /// The Home whose owner takes `pub.example` off the list while Home waits
    /// for these addresses, once.
    meanwhile: std::sync::Mutex<Option<std::path::PathBuf>>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[async_trait::async_trait]
impl Provider for ChainAddresses {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("only addresses".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["chain"]
    }
    fn name(&self) -> &'static str {
        "chain-addresses"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        assert_eq!(request["op"], crate::chain_web_access::ADDRESSES_OP);
        if let Some(home) = self.meanwhile.lock().unwrap().take() {
            crate::carrier_www::set_policy(&home, true, Some(vec!["btc.example".into()])).unwrap();
        }
        let hosts = match request["network"].as_str() {
            Some("base-mainnet") => json!(["base.example"]),
            Some("btc-mainnet") => json!(["btc.example"]),
            Some(_) => json!([]),
            None => json!(["base.example", "compared.example"]),
        };
        Ok(json!({"status": "ok", "data": {"hosts": hosts}}))
    }
}

/// Each address stands in one line, also one that two apps need. So a press
/// ends what its line says, and no other line loses an address.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn an_address_that_two_apps_need_has_a_line_of_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let registry = Arc::new(ProviderRegistry::new());
    let chain = registry.register_sub_provider("chain", Arc::new(ChainAddresses::default()));
    chain.await.unwrap();
    let mut state = test_state(data);
    state.provider_registry = Some(registry);
    let app = gateway_router(state);
    let addresses = [
        ("Wallet", "btc.example"),
        ("Marketplace", "compared.example"),
        ("Wallet and Marketplace", "base.example"),
        ("Other apps of this Home", "publisher.example"),
    ];
    let listed = addresses.map(|(_, host)| host.to_owned()).to_vec();
    crate::carrier_www::set_policy(data, true, Some(listed)).unwrap();
    for (at, (name, host)) in addresses.iter().enumerate() {
        let list = rights(&app, &owner.system_token).await;
        assert_eq!(
            names(&list),
            addresses[at..].iter().map(|it| it.0).collect::<Vec<_>>()
        );
        let body = signed(data, &owner.system_token, row(&list, name));
        let (status, why) = send(&app, TAKE_BACK, &owner.system_token, body).await;
        assert_eq!(status, StatusCode::OK, "{why}");
        assert!(!crate::carrier_www::allows_host(data, host), "{host}");
        for (_, stays) in &addresses[at + 1..] {
            assert!(crate::carrier_www::allows_host(data, stays), "{stays}");
        }
    }
}

/// An address that the owner takes away while Home looks up another line does
/// not come back with that line, and the passkey's yes is not used up.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn an_address_taken_away_meanwhile_does_not_come_back() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let addresses = Arc::new(ChainAddresses::default());
    let registry = Arc::new(ProviderRegistry::new());
    let chain = registry.register_sub_provider("chain", addresses.clone());
    chain.await.unwrap();
    let mut state = test_state(data);
    state.provider_registry = Some(registry);
    let app = gateway_router(state);
    let both = || Some(vec!["btc.example".into(), "pub.example".into()]);
    let allowed = |host| crate::carrier_www::allows_host(data, host);
    crate::carrier_www::set_policy(data, true, both()).unwrap();
    let list = rights(&app, &owner.system_token).await;
    let body = signed(data, &owner.system_token, row(&list, "Wallet"));
    *addresses.meanwhile.lock().unwrap() = Some(data.to_path_buf());
    let (status, why) = send(&app, TAKE_BACK, &owner.system_token, body.clone()).await;
    assert!(!allowed("pub.example"), "taken away before: {why}");
    assert_ne!(status, StatusCode::OK);
    assert_eq!(why, "This changed meanwhile. Look at the list again.");
    assert!(allowed("btc.example"), "nothing was changed");
    crate::carrier_www::set_policy(data, true, both()).unwrap();
    let (status, why) = send(&app, TAKE_BACK, &owner.system_token, body).await;
    assert_eq!(status, StatusCode::OK, "{why}");
    assert!(!allowed("btc.example") && allowed("pub.example"));
}

/// A contact stands there with what they may use, and one press ends it as
/// "Revoke access" in Inbox does.
#[tokio::test]
async fn a_person_stands_in_the_list_until_their_access_ends() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let app = gateway_router(test_state(data));
    let now = crate::auth::now_ts();
    let request = |id: &str, name: &str, status: &str, ends_at: Option<u64>| {
        json!({
            "request_id": id, "offer_id": "offer:model", "service_uri": MODEL_SERVICE_URI,
            "service_kind": MODEL_SERVICE_KIND, "service_display_name": "AI model",
            "requester_peer_id": "peer", "requester_display_name": name,
            "created_at": now, "updated_at": now, "status": status, "grant_expires_at": ends_at,
            "authenticated_request": true,
        })
    };
    let ids = ["a", "b", "c"].map(|id| format!("services-request:{}", id.repeat(64)));
    let requests = json!({
        &ids[0]: request(&ids[0], "Jonas Berg", "approved", Some(now + 600)),
        &ids[1]: request(&ids[1], "Mira", "approved", Some(now - 1)),
        &ids[2]: request(&ids[2], "Ines", "pending", None),
    });
    home_system::write_home_principal_object_json_for_authority(
        data,
        &owner,
        "services-requests.json",
        json!({
            "schema": "elastos.services.requests/v1", "principal_id": owner.principal_id,
            "localhost_root": crate::auth::principal_localhost_root(&owner.principal_id),
            "updated_at": now, "requests": requests,
        }),
    );
    let list = rights(&app, &owner.system_token).await;
    assert_eq!(names(&list), ["Jonas Berg"], "{list}");
    let jonas = row(&list, "Jonas Berg");
    assert_eq!(jonas["ends_at"], now + 600);
    assert_eq!(jonas["rights"][0]["says"], json!(["Uses your AI model."]));
    assert!(jonas["step_up"].is_null());
    let id = json!({"id": jonas["id"]});
    // The contact's Home is away and hears nothing yet. The access has ended.
    let (status, why) = send(&app, TAKE_BACK, &owner.system_token, id.clone()).await;
    assert_eq!(status, StatusCode::OK, "{why}");
    assert_eq!(rights(&app, &owner.system_token).await["rows"], json!([]));
    let (status, _) = send(&app, TAKE_BACK, &owner.system_token, json!({"id": "x:y"})).await;
    assert_ne!(status, StatusCode::OK, "no such line");
}

/// The publisher of the app `recipes`.
#[cfg(unix)]
fn maker() -> String {
    crate::crypto::encode_signing_key_did(&crate::bundle_admission::tests::key(139))
}

/// A Runtime with the rights of two people's apps. It ends what it is asked to
/// end, except a right named `stuck`. One named `late` ended by itself before.
/// It gives no right that is asked for, and a request named `gone` is no longer
/// open after that. `slow` and `given` take a moment, so that another press can
/// come in between, and `given` gets its right.
#[cfg(unix)]
#[derive(Clone, Default)]
struct OpenApps {
    rights: Arc<std::sync::Mutex<Vec<Value>>>,
    asked_to_end: Arc<std::sync::Mutex<Vec<String>>>,
    waiting: Arc<std::sync::Mutex<Vec<Value>>>,
    /// So many looks at what waits get no answer, as on a computer that is too
    /// busy.
    silent: Arc<std::sync::atomic::AtomicUsize>,
    /// The Runtime is at work on `slow` or `given`.
    at_work: Arc<tokio::sync::Notify>,
    /// What an app does right after Home looked at the rights of running apps.
    after_look: Arc<std::sync::Mutex<Option<AfterLook>>>,
}

#[cfg(unix)]
type AfterLook = Box<dyn Fn() + Send>;

#[cfg(unix)]
impl OpenApps {
    async fn start(data: &std::path::Path) -> Self {
        let runtime = Self::default();
        let (listed, ended) = (runtime.clone(), runtime.clone());
        let (pending, granting) = (runtime.clone(), runtime.clone());
        let denying = runtime.clone();
        let app = Router::new()
            .route("/api/health", get(fake_runtime_health))
            .route(
                "/api/auth/attach",
                post(|| async { AxumJson(json!({"token": "shell-token"})) }),
            )
            .route(
                "/api/capability/apps",
                get(move || async move {
                    let seen = json!({"rights": *listed.rights.lock().unwrap()});
                    if let Some(then) = &*listed.after_look.lock().unwrap() {
                        then();
                    }
                    AxumJson(seen)
                }),
            )
            .route(
                "/api/capability/pending",
                get(move || async move {
                    use std::sync::atomic::Ordering::SeqCst;
                    let less = |left: usize| left.checked_sub(1);
                    if pending.silent.fetch_update(SeqCst, SeqCst, less).is_ok() {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    AxumJson(json!({"requests": *pending.waiting.lock().unwrap()})).into_response()
                }),
            )
            .route(
                "/api/capability/grant",
                post(move |AxumJson(asked): AxumJson<Value>| async move {
                    let id = asked["request_id"].as_str().unwrap();
                    if matches!(id, "slow" | "given") {
                        granting.at_work.notify_one();
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                    let mut waiting = granting.waiting.lock().unwrap();
                    if id == "given" {
                        let at = waiting.iter().position(|it| it["request_id"] == id);
                        let mut right = waiting.remove(at.unwrap());
                        right["duration"] = json!("session");
                        granting.rights.lock().unwrap().push(right);
                        return (StatusCode::OK, "{}");
                    }
                    if asked["request_id"] == "gone" {
                        waiting.retain(|request| request["request_id"] != "gone");
                    }
                    (StatusCode::INTERNAL_SERVER_ERROR, "no right was given")
                }),
            )
            .route(
                "/api/capability/deny",
                post(move |AxumJson(asked): AxumJson<Value>| async move {
                    let mut waiting = denying.waiting.lock().unwrap();
                    waiting.retain(|request| request["request_id"] != asked["request_id"]);
                    "{}"
                }),
            )
            .route(
                "/api/capability/:id",
                axum::routing::delete(
                    move |axum::extract::Path(id): axum::extract::Path<String>| async move {
                        ended.asked_to_end.lock().unwrap().push(id.clone());
                        if id == "stuck" {
                            return StatusCode::INTERNAL_SERVER_ERROR;
                        }
                        let mut rights = ended.rights.lock().unwrap();
                        rights.retain(|right| right["request_id"] != id);
                        match id.as_str() {
                            "late" => StatusCode::NOT_FOUND,
                            _ => StatusCode::OK,
                        }
                    },
                ),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        Self::name_runtime(data, &format!("http://{}", listener.local_addr().unwrap()));
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        runtime
    }

    fn name_runtime(data: &std::path::Path, api_url: &str) {
        use std::os::unix::fs::PermissionsExt;
        let file = crate::runtime_control::home_runtime_coord_path(data);
        let coords = json!({
            "api_url": api_url, "attach_secret": "secret", "pid": std::process::id(),
            "runtime_kind": crate::runtime_control::RUNTIME_KIND_OPERATOR,
            "binary_sha256": "", "policy_sha256": "",
        });
        std::fs::write(&file, coords.to_string()).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    fn hold(&self, id: &str, folder: &str, place: &str, inside: &str) {
        self.rights.lock().unwrap().push(json!({
            "request_id": id, "session_id": "run-1", "action": "write", "duration": "session",
            "resource": format!("localhost://Users/{folder}/{inside}/*"),
            "app": "recipes", "publisher_did": maker(), "place": place, "folder": folder,
        }));
    }

    /// The app `recipes` asks to write in the folder Cooking.
    fn ask(&self, id: &str, folder: &str) {
        self.waiting.lock().unwrap().push(json!({
            "request_id": id, "session_id": "run-1", "action": "write", "requested_at": 1,
            "resource": format!("localhost://Users/{folder}/Cooking/*"),
            "app": "recipes", "publisher_did": maker(), "folder": folder,
        }));
    }
}

/// What an open app can use now stands there too, for the person it runs for.
/// One press ends it in the Runtime, also when Home cannot read its answers.
#[cfg(unix)]
#[tokio::test]
async fn an_open_app_loses_what_it_can_use_now() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let folder = crate::principal_did::folder_of(Some(data), &owner.principal_id).unwrap();
    let runtime = OpenApps::start(data).await;
    let app = gateway_router(test_state(data));
    let ended = || std::mem::take(&mut *runtime.asked_to_end.lock().unwrap());
    let press = async |list: &Value| {
        let id = json!({"id": row(list, "recipes")["id"]});
        send(&app, TAKE_BACK, &owner.system_token, id).await
    };
    runtime.hold("own", &folder, "its own folder", ".AppData/recipes");
    runtime.hold("cooking", &folder, "", "Cooking");
    runtime.hold("theirs", "fedcba9876543210fedcba98", "", "Letters");
    let list = rights(&app, &owner.system_token).await;
    assert_eq!(names(&list), ["recipes"], "{list}");
    let own_files = json!({"says": ["Keeps its own files."], "until": "app_removed"});
    assert_eq!(
        row(&list, "recipes")["rights"],
        json!([
            {"says": ["Saves in your ", {"name": "Cooking"}, " folder."], "until": "app_ends"},
            own_files,
        ])
    );
    let (status, list) = press(&list).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(ended(), ["cooking"], "and nothing else");
    let list: Value = serde_json::from_str(&list).unwrap();
    assert_eq!(row(&list, "recipes")["rights"], json!([own_files]));
    assert_eq!(row(&list, "recipes")["can_end"], false);

    // One that ended by itself is no failure. One that stays is.
    runtime.hold("late", &folder, "", "Cooking");
    let list = rights(&app, &owner.system_token).await;
    let (status, why) = press(&list).await;
    assert_eq!(
        (status, ended()),
        (StatusCode::OK, vec!["late".into()]),
        "{why}"
    );
    runtime.hold("stuck", &folder, "", "Cooking");
    runtime.hold("letters", &folder, "", "Letters");
    let list = rights(&app, &owner.system_token).await;
    let (status, why) = press(&list).await;
    assert_ne!(status, StatusCode::OK);
    assert_eq!(why, "Home could not end everything. Try again.");
    assert_eq!(
        ended(),
        ["stuck", "letters"],
        "one failure does not spare the next"
    );
    runtime.rights.lock().unwrap().clear();

    let answers = data.join("ElastOS/System/Auth/app-answers.json");
    std::fs::create_dir_all(answers.parent().unwrap()).unwrap();
    std::fs::write(&answers, b"{").unwrap();
    runtime.hold("cooking", &folder, "", "Cooking");
    let list = rights(&app, &owner.system_token).await;
    assert_eq!(list["unread"], json!(["answers"]));
    let (status, why) = press(&list).await;
    assert_ne!(status, StatusCode::OK);
    assert!(why.starts_with("Ended for now."), "{why}");
    assert_eq!(ended(), ["cooking"]);
    std::fs::remove_file(&answers).unwrap();

    // A Runtime that is there and does not answer may run apps.
    OpenApps::name_runtime(data, "http://127.0.0.1:1");
    let list = rights(&app, &owner.system_token).await;
    assert_eq!(list["unread"], json!(["apps"]));
}

/// The app `recipes`, in a Home whose answers last.
#[cfg(unix)]
fn install_recipes(data: &std::path::Path) {
    crate::app_install::list_app_for_test(
        data,
        crate::app_install::InstalledAppRecord {
            publisher_did: maker(),
            app_name: "recipes".into(),
            active_cid: TEST_CIDV1.into(),
            active_version: "0.1.0".into(),
            wit_interfaces: None,
            access: None,
            approved_asks: Vec::new(),
            previous_cid: None,
            pending_update: None,
            declined_cid: None,
            publisher_ticket: None,
            install_number: 0,
            updated_at: 1,
        },
    )
    .unwrap();
    let lasts = crate::app_answers::Lasts::UntilTakenBack;
    crate::app_answers::set_lasts(data, lasts, now_ts()).unwrap();
}

/// While Home cannot read its answers, a press ends what the app uses now and
/// says that an "Always" can still count. The page states no choice of the
/// owner then. Once Home can read them, the line is there and ends for good.
#[cfg(unix)]
#[tokio::test]
async fn an_always_that_home_cannot_read_is_not_called_ended() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let folder = crate::principal_did::folder_of(Some(data), &owner.principal_id).unwrap();
    let runtime = OpenApps::start(data).await;
    let app = gateway_router(test_state(data));
    install_recipes(data);
    let resource = format!("localhost://Users/{folder}/Cooking/*");
    let publisher = maker();
    let ask = crate::app_answers::Ask {
        dir: data,
        person: &owner.principal_id,
        publisher_did: &publisher,
        app_name: "recipes",
        resource: &resource,
        action: "write",
    };
    crate::app_answers::keep(&ask, true, now_ts()).unwrap();
    runtime.hold("cooking", &folder, "", "Cooking");
    let answers = data.join("ElastOS/System/Auth/app-answers.json");
    let readable = std::fs::read(&answers).unwrap();
    std::fs::write(&answers, b"{").unwrap();

    let list = rights(&app, &owner.system_token).await;
    assert_eq!(list["unread"], json!(["answers"]));
    assert_eq!(list["lasts"], json!(null), "Home does not know it now");
    let id = json!({"id": row(&list, "recipes")["id"]});
    let (status, why) = send(&app, TAKE_BACK, &owner.system_token, id.clone()).await;
    assert_ne!(status, StatusCode::OK);
    assert_eq!(
        why,
        "Ended for now. Home cannot read what you answered this app before. If you said “Always”, the app can get this again, so take it back here again later."
    );
    assert_eq!(*runtime.asked_to_end.lock().unwrap(), ["cooking"]);

    std::fs::write(&answers, readable).unwrap();
    let list = rights(&app, &owner.system_token).await;
    assert_eq!(list["lasts"], "until_taken_back");
    assert_eq!(row(&list, "recipes")["rights"][0]["until"], "taken_back");
    let (status, why) = send(&app, TAKE_BACK, &owner.system_token, id).await;
    assert_eq!(status, StatusCode::OK, "{why}");
    let said = crate::app_answers::said(&ask, now_ts());
    assert_eq!(said, crate::app_answers::Said::Nothing);
}

/// An "Always" that the Runtime did not pass on is a refusal while the app
/// still waits, and nothing is kept. When the app stopped waiting, the answer
/// is there for the next time.
#[cfg(unix)]
#[tokio::test]
async fn an_always_counts_only_when_the_app_no_longer_waits_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let folder = crate::principal_did::folder_of(Some(data), &owner.principal_id).unwrap();
    let runtime = OpenApps::start(data).await;
    let app = gateway_router(test_state(data));
    install_recipes(data);
    for id in ["waits", "gone"] {
        runtime.ask(id, &folder);
    }
    let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    let always = async |id: &str| {
        let action = json!({"action_id": format!("capability-always-request:{id}")});
        send(&app, "/api/apps/inbox/actions", &inbox, action).await
    };
    let kept = || crate::app_answers::kept(data, &owner.principal_id, now_ts()).unwrap();
    let (status, why) = always("waits").await;
    assert_ne!(status, StatusCode::OK, "{why}");
    assert!(why.contains("no right was given"), "{why}");
    assert_eq!(kept().len(), 0, "the person can still answer otherwise");
    let (status, said) = always("gone").await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert!(
        said.contains("Saved. The app can use it when it asks again."),
        "{said}"
    );
    assert_eq!(kept().len(), 1);
}

/// What `recipes` was told about writing in one place of this person.
#[cfg(unix)]
fn answer_kept(data: &std::path::Path, person: &str, inside: &str, allowed: bool) {
    let folder = crate::principal_did::folder_of(Some(data), person).unwrap();
    let ask = crate::app_answers::Ask {
        dir: data,
        person,
        publisher_did: &maker(),
        app_name: "recipes",
        resource: &format!("localhost://Users/{folder}/{inside}/*"),
        action: "write",
    };
    crate::app_answers::keep(&ask, allowed, now_ts()).unwrap();
}

/// The app can ask at the very moment of the press. What it gets then from its
/// kept answer ends too.
#[cfg(unix)]
#[tokio::test]
async fn a_right_got_from_an_answer_at_the_last_moment_ends_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_path_buf();
    let owner = passkey_authority(&data);
    let person = owner.principal_id.clone();
    let folder = crate::principal_did::folder_of(Some(&data), &person).unwrap();
    let runtime = OpenApps::start(&data).await;
    let app = gateway_router(test_state(&data));
    install_recipes(&data);
    answer_kept(&data, &person, "Cooking", true);
    let list = rights(&app, &owner.system_token).await;
    let id = json!({"id": row(&list, "recipes")["id"]});
    // As the Runtime does it: the app gets a right while a yes is kept.
    let (asking, home) = (runtime.clone(), data.clone());
    *runtime.after_look.lock().unwrap() = Some(Box::new(move || {
        let kept = crate::app_answers::kept(&home, &person, now_ts()).unwrap();
        if kept.iter().any(|answer| answer.allowed) {
            asking.hold("cooking", &folder, "", "Cooking");
        }
    }));
    let (status, why) = send(&app, TAKE_BACK, &owner.system_token, id).await;
    assert_eq!(status, StatusCode::OK, "{why}");
    assert_eq!(*runtime.rights.lock().unwrap(), Vec::<Value>::new());
}

/// Two presses about one app count one after the other: what the person is
/// told is what is kept. An "Always" that was not given leaves the answers
/// before it as they were.
#[cfg(unix)]
#[tokio::test]
async fn two_presses_about_one_app_count_one_after_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let folder = crate::principal_did::folder_of(Some(data), &owner.principal_id).unwrap();
    let runtime = OpenApps::start(data).await;
    let app = gateway_router(test_state(data));
    install_recipes(data);
    let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    let press = async |answer: &str, id: &str| {
        let action = json!({"action_id": format!("capability-{answer}-request:{id}")});
        send(&app, "/api/apps/inbox/actions", &inbox, action).await
    };
    let kept = || {
        let kept = crate::app_answers::kept(data, &owner.principal_id, now_ts()).unwrap();
        let mut kept: Vec<_> = kept
            .into_iter()
            .map(|it| {
                (
                    it.resource.rsplit_once(&*folder).unwrap().1.to_owned(),
                    it.allowed,
                )
            })
            .collect();
        kept.sort();
        kept
    };
    answer_kept(data, &owner.principal_id, "Cooking/Cakes", false);
    runtime.ask("waits", &folder);
    let (status, why) = press("always", "waits").await;
    assert_ne!(status, StatusCode::OK, "{why}");
    assert_eq!(kept(), [("/Cooking/Cakes/*".to_owned(), false)]);

    // "Always" in the sheet, and "No" in Inbox while the Runtime is at work.
    runtime.ask("slow", &folder);
    let ((always, why), (no, said)) = tokio::join!(press("always", "slow"), async {
        runtime.at_work.notified().await;
        press("deny", "slow").await
    });
    assert_ne!(always, StatusCode::OK, "{why}");
    assert_eq!(no, StatusCode::OK, "{said}");
    assert_eq!(kept(), [("/Cooking/*".to_owned(), false)]);

    // "Always" in the sheet, and "Take back" meanwhile for what it had before.
    answer_kept(data, &owner.principal_id, "Letters", true);
    let list = rights(&app, &owner.system_token).await;
    let id = json!({"id": row(&list, "recipes")["id"]});
    runtime.ask("given", &folder);
    let ((always, why), (ended, said)) = tokio::join!(press("always", "given"), async {
        runtime.at_work.notified().await;
        send(&app, TAKE_BACK, &owner.system_token, id).await
    });
    assert_eq!(always, StatusCode::OK, "{why}");
    assert_eq!(ended, StatusCode::OK, "{said}");
    assert!(kept().is_empty());
    assert_eq!(*runtime.rights.lock().unwrap(), Vec::<Value>::new());
}

/// One look at the open apps gets no answer. Nobody is told that no app waits:
/// Inbox and the sheet over the app keep what they show, and Home's news send
/// everybody who looked then to look again, although nothing else changed.
#[cfg(unix)]
#[tokio::test]
async fn a_question_is_not_gone_because_one_look_got_no_answer() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let folder = crate::principal_did::folder_of(Some(data), &owner.principal_id).unwrap();
    let runtime = OpenApps::start(data).await;
    let registry = Arc::new(ProviderRegistry::new());
    let _door = crate::api::home_door::host(data, registry);
    let app = gateway_router(test_state(data));
    let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    let silent = |looks| {
        let left = &runtime.silent;
        left.store(looks, std::sync::atomic::Ordering::SeqCst)
    };
    let read = async |path: &str, token: &str| {
        // The frame of an app has no origin. Home's own page has one.
        let origin = match path.starts_with("/api/apps/home/") {
            true => "http://localhost:61180",
            false => "null",
        };
        let request = test_browser_request("localhost:61180", origin)
            .uri(path)
            .header("x-elastos-home-token", token)
            .body(Body::empty())
            .unwrap();
        let answer = app.clone().oneshot(request).await.unwrap();
        let status = answer.status();
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX).await;
        (status, String::from_utf8(bytes.unwrap().to_vec()).unwrap())
    };
    let news = async |cursor: &str| {
        let cursor: String = url::form_urlencoded::byte_serialize(cursor.as_bytes()).collect();
        let path = format!("/api/apps/home/events?wait_ms=0&cursor={cursor}");
        let (status, news) = read(&path, &owner.home_token).await;
        assert_eq!(status, StatusCode::OK, "{news}");
        let news: Value = serde_json::from_str(&news).unwrap();
        let of_inbox = news["events"].as_array().unwrap().iter();
        let of_inbox = of_inbox.filter(|event| event["scope"] == "inbox").count();
        (news["cursor"].as_str().unwrap().to_owned(), of_inbox)
    };
    let (list, question) = (
        "/api/apps/inbox/summary",
        "/api/apps/home/frame/question?app=recipes",
    );
    let waits = |(status, said): (StatusCode, String)| {
        assert_eq!(status, StatusCode::OK, "{said}");
        assert!(said.contains("waits"), "{said}");
    };
    runtime.ask("waits", &folder);
    let (known, _) = news("").await;
    assert_eq!(news(&known).await, (known.clone(), 0), "nothing is new");

    for (path, token) in [(list, &inbox), (question, &owner.home_token)] {
        waits(read(path, token).await);
        silent(1);
        let (status, said) = read(path, token).await;
        assert_ne!(status, StatusCode::OK, "{path} calls it empty: {said}");
        assert!(said.contains("Home did not answer. Try again."), "{said}");
        waits(read(path, token).await);
    }
    // Inbox is sent to look again once, and then it is quiet.
    let (after, of_inbox) = news(&known).await;
    assert_eq!(of_inbox, 1, "nobody tells Inbox to look again");
    assert_eq!(news(&after).await, (after.clone(), 0));

    // The page of Home counts what waits, and is sent to look again too.
    silent(1);
    let (status, _) = read("/api/apps/home/summary", &owner.home_token).await;
    assert_eq!(status, StatusCode::OK);
    let (counted, of_inbox) = news(&after).await;
    assert_eq!(of_inbox, 1, "nobody tells Home's page to look again");

    // A Runtime that is there and answers nothing at all is no empty list.
    let file = crate::runtime_control::home_runtime_coord_path(data);
    let there = std::fs::read(&file).unwrap();
    OpenApps::name_runtime(data, "http://127.0.0.1:1");
    let (status, said) = read(list, &inbox).await;
    assert_ne!(status, StatusCode::OK, "{said}");
    let (silence, of_inbox) = news(&counted).await;
    assert_eq!(of_inbox, 1);
    // Whoever looks meanwhile is not sent to look again and again.
    for path in [list, "/api/apps/home/summary", list] {
        let token = if path == list {
            &inbox
        } else {
            &owner.home_token
        };
        read(path, token).await;
        assert_eq!(news(&silence).await, (silence.clone(), 0), "{path}");
    }
    // It answers again, and everybody is sent to look once.
    std::fs::write(&file, there).unwrap();
    let (heard, of_inbox) = news(&silence).await;
    assert_eq!(of_inbox, 1, "nobody tells Inbox that there is an answer");
    waits(read(list, &inbox).await);
    assert_eq!(news(&heard).await.1, 0);
    // Where none runs, nobody asks.
    std::fs::remove_file(crate::runtime_control::home_runtime_coord_path(data)).unwrap();
    let (status, said) = read(list, &inbox).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert!(!said.contains("waits"), "{said}");
}

/// Home's page asks for the question of an open app when Home's news say so.
/// A new question is news, also while the Runtime does not say that it is well.
#[cfg(unix)]
#[tokio::test]
async fn a_new_question_of_an_open_app_is_news_of_home() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let folder = crate::principal_did::folder_of(Some(data), &owner.principal_id).unwrap();
    let runtime = OpenApps::start(data).await;
    let app = gateway_router(test_state(data));
    let mut cursor = String::new();
    home_inbox_changed(&app, &owner.home_token, &mut cursor).await;
    assert!(!home_inbox_changed(&app, &owner.home_token, &mut cursor).await);
    runtime.ask("first", &folder);
    assert!(home_inbox_changed(&app, &owner.home_token, &mut cursor).await);

    let waiting = runtime.waiting.clone();
    let unwell = Router::new()
        .route(
            "/api/auth/attach",
            post(|| async { AxumJson(json!({"token": "shell-token"})) }),
        )
        .route(
            "/api/capability/pending",
            get(move || async move { AxumJson(json!({"requests": *waiting.lock().unwrap()})) }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    OpenApps::name_runtime(data, &format!("http://{}", listener.local_addr().unwrap()));
    tokio::spawn(async move { axum::serve(listener, unwell).await.unwrap() });
    assert!(load_live_runtime_coords(data).await.is_none());
    home_inbox_changed(&app, &owner.home_token, &mut cursor).await;
    assert!(!home_inbox_changed(&app, &owner.home_token, &mut cursor).await);
    runtime.ask("second", &folder);
    assert!(home_inbox_changed(&app, &owner.home_token, &mut cursor).await);
    assert!(!home_inbox_changed(&app, &owner.home_token, &mut cursor).await);
}

/// News that began before the session had its identity still tell of a
/// question for that identity.
#[cfg(unix)]
#[tokio::test]
async fn news_of_home_tell_of_a_question_for_an_identity_that_came_later() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority_with_profile(data, "Ann");
    let folder = crate::principal_did::folder_of(Some(data), &owner.principal_id).unwrap();
    let session = crate::principal_did::bind_active(data, &owner.session_id).unwrap();
    let did = session.principal_did.unwrap();
    let launch = require_carried_home_launch_token(data, &owner.home_token, &[HOME_CAPSULE_ID]);
    let before = launch.unwrap().context.with_principal_did(None);
    let runtime = OpenApps::start(data).await;
    runtime.ask("who", &folder);
    {
        let mut waiting = runtime.waiting.lock().unwrap();
        waiting[0]["resource"] = json!(crate::principal_did::MESSAGING_SEND);
        waiting[0]["action"] = json!("message");
        waiting[0]["principal_did"] = json!(did);
    }
    let state = test_state(data);
    let mut notifications = HomeNotificationsSummary::default();
    let news =
        gateway_inbox::append_inbox_for_news(&state, &before, Vec::new(), &mut notifications);
    let (all_known, questions) = news.await;
    assert!(all_known);
    assert_eq!(questions, ["question:who:run-1:recipes"]);
}

/// Each look of Home's news at the open apps uses the client of the one before.
#[cfg(unix)]
#[tokio::test]
async fn the_news_of_home_make_no_new_client_for_each_look() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let _runtime = OpenApps::start(data).await;
    let app = gateway_router(test_state(data));
    let mut cursor = String::new();
    home_inbox_changed(&app, &owner.home_token, &mut cursor).await;
    let made = crate::tls_provider::LOOPBACK_CLIENTS.get();
    for _ in 0..10 {
        home_inbox_changed(&app, &owner.home_token, &mut cursor).await;
    }
    assert_eq!(crate::tls_provider::LOOPBACK_CLIENTS.get() - made, 0);
}

#[tokio::test]
async fn the_news_of_home_read_no_website() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let app = gateway_router(test_state(data));
    let reads = || {
        let sites = SITE_READS.lock().unwrap();
        sites.iter().filter(|read| *read == data).count()
    };
    let before = reads();
    let mut cursor = String::new();
    for _ in 0..10 {
        home_inbox_changed(&app, &owner.home_token, &mut cursor).await;
    }
    assert_eq!(reads() - before, 0);
    home_state(data);
    assert_eq!(reads() - before, 1, "Home's summary still reads it");
}
