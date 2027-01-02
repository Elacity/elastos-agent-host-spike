//! KT3-e PR2: the gateway and child use the owner's CID grant and live parent trust.
use super::*;
use crate::bundle_admission::tests::{did, key, signed};
use crate::bundle_start_tests::{v2_manifest, v2_present_text_component};
use crate::runtime::Runtime;
use elastos_compute::providers::ComponentProvider;
use elastos_runtime::capability::pending::PendingRequestStore;
use elastos_runtime::capability::{CapabilityManager, CapabilityStore};
use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
use elastos_runtime::session::SessionRegistry;
use elastos_storage::providers::LocalFSProvider;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

const CHILD: &str = "api::gateway::gateway_tests::resident_launch::resident_route_child";

struct ChildHome(Child);
impl Drop for ChildHome {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A separate process with the production HTTP router, session middleware,
/// attach endpoint, and component provider. The parent changes trust after ready.
#[tokio::test]
async fn resident_route_child() {
    let Some(root) = std::env::var_os("ELASTOS_RESIDENT_ROUTE_FIXTURE") else {
        return;
    };
    let root = PathBuf::from(root);
    assert_eq!(
        crate::runtime::shared_home_bundle_and_trust_dir(&root.join("child")),
        root,
        "the child reads bundles and publisher trust from the parent Home"
    );
    let child = root.join("child");
    std::fs::create_dir_all(&child).unwrap();
    // Home gives its open key to the Runtime that it starts.
    if crate::home_key_custody::has_passphrase(&root) {
        crate::auth::archive_custody::unlock_fixture(&root);
    }
    let runtime = Arc::new(Runtime::with_providers_and_component(
        Arc::new(LocalFSProvider::new(child.join("storage")).await.unwrap()),
        vec![],
        Some(Arc::new(ComponentProvider::new())),
    ));
    runtime
        .configure_capsule_admission(&child, &[], false)
        .await
        .unwrap();
    let audit = Arc::new(AuditLog::new());
    let store = Arc::new(CapabilityStore::new());
    let manager = Arc::new(CapabilityManager::new(
        store.clone(),
        audit.clone(),
        Arc::new(MetricsManager::new()),
    ));
    let sessions = Arc::new(SessionRegistry::new(audit.clone()));
    // As the program does at its start: what an app asks reaches this Home.
    let pending = Arc::new(PendingRequestStore::new(audit.clone()));
    let providers = Arc::new(ProviderRegistry::new());
    runtime
        .set_provider_registry(
            providers.clone(),
            manager.clone(),
            pending.clone(),
            child.clone(),
        )
        .await;
    let app = crate::api::server::build_router(crate::api::server::ServerConfig {
        runtime,
        session_registry: sessions,
        capability_manager: manager,
        capability_store: store,
        pending_store: pending,
        audit_log: Some(audit),
        namespace_store: None,
        provider_registry: None,
        identity_state: None,
        docs_dir: None,
        addr: "127.0.0.1:0".into(),
        capsule_dir: None,
        data_dir: Some(child.clone()),
        local_apps_dir: Some(child),
        tls_config: None,
        supervisor: None,
        ready_tx: None,
        attach_secret: Some("resident-fixture-secret".into()),
        host_helpers: vec![],
        agents_only: false,
        listener: None,
    })
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let coords = json!({"api_url": format!("http://{}", listener.local_addr().unwrap()),
        "attach_secret": "resident-fixture-secret", "pid": std::process::id(),
        "runtime_kind": crate::runtime_control::RUNTIME_KIND_OPERATOR,
        "binary_sha256": "", "policy_sha256": ""});
    std::fs::write(
        crate::runtime_control::home_runtime_coord_path(&root),
        coords.to_string(),
    )
    .unwrap();
    std::fs::set_permissions(
        crate::runtime_control::home_runtime_coord_path(&root),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    axum::serve(listener, app).await.unwrap();
}

pub(in crate::api) fn approve(root: &Path, approved: bool) {
    let publisher = key(139);
    let config = if approved {
        format!("dev_mode = true\n[[trusted_publishers]]\ndid = {:?}\nfingerprint = {:?}\napproved_at = 1700000000\n",
            did(&publisher.verifying_key()), crate::publisher_key::fingerprint(&publisher.verifying_key()))
    } else {
        "dev_mode = true\n".into()
    };
    // The gateway's source-binary opt-in permits ensure_runtime_for_home to
    // reuse the fixture. The child's admission above explicitly keeps dev off.
    std::fs::write(root.join("config.toml"), config).unwrap();
}

/// The Home's first person, signed in with a passkey.
pub(in crate::api) fn signed_in_owner(root: &Path) -> HomeLaunchTokenContext {
    context_of(passkey_authority(root))
}

pub(in crate::api) fn signed_in_guest(root: &Path) -> HomeLaunchTokenContext {
    let role = crate::auth::RuntimePrincipalRole::Guest;
    context_of(passkey_authority_with_name_role(root, None, role))
}

fn context_of(person: TestPasskeyAuthority) -> HomeLaunchTokenContext {
    HomeLaunchTokenContext::for_test(
        person.principal_id,
        person.session_id,
        Some(person.proof_binding_id),
        person.grant_id,
        crate::auth::PrincipalKind::Human,
    )
}

/// An app of the release, as far as Home looks whether it is there.
pub(in crate::api) fn release_app(root: &Path, name: &str) {
    super::write_test_capsule_manifest(root, name);
}

pub(in crate::api) async fn stager(root: &Path) -> Runtime {
    let storage = LocalFSProvider::new(root.join("stage-storage")).await;
    let stager = Runtime::with_providers_and_component(Arc::new(storage.unwrap()), vec![], None);
    let publisher = hex::encode(key(139).verifying_key().to_bytes());
    stager
        .configure_capsule_admission(root, &[publisher], false)
        .await
        .unwrap();
    stager
}

pub(in crate::api) async fn stage(stager: &Runtime, root: &Path, name: &str, v2: bool) -> String {
    let manifest = if v2 {
        v2_manifest(name, json!([]))
    } else {
        crate::runtime::tests::component_manifest_json(name)
    };
    let bytes = if v2 {
        v2_present_text_component()
    } else {
        crate::runtime::tests::quiet_component()
    };
    stage_app(stager, root, manifest, bytes).await
}

pub(super) async fn stage_app(
    stager: &Runtime,
    root: &Path,
    manifest: String,
    bytes: Vec<u8>,
) -> String {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("capsule.json"), manifest).unwrap();
    std::fs::write(source.path().join("app.component.wasm"), bytes).unwrap();
    let cid = crate::stage_cmd::bundle_cid(source.path()).unwrap();
    // Keep the signature outside the walked tree, with a separate owned tempdir.
    let sigdir = tempfile::tempdir().unwrap();
    let signature = sigdir.path().join("signature.json");
    std::fs::write(&signature, signed(&cid, &key(139))).unwrap();
    crate::stage_cmd::stage_bundle(stager, root, source.path(), &signature)
        .await
        .unwrap();
    cid
}

/// Home does nothing more for an app that its owner removed or its publisher
/// withdrew, also when no Runtime says that its copies have stopped. An app of
/// another publisher with the same name is another app.
#[tokio::test]
async fn home_lets_go_of_a_removed_and_of_a_withdrawn_app_at_once() {
    use crate::api::home_door::{app_removed, goes_on, host, record_launch};
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let owner = signed_in_owner(dir);
    approve(dir, true);
    let stager = stager(dir).await;
    let mut cids = Vec::new();
    for name in ["chat", "notes"] {
        cids.push(stage(&stager, dir, name, true).await);
    }
    let _home = host(dir, Arc::new(ProviderRegistry::new()));
    let listed = || {
        let record = crate::app_install::InstalledAppRecord {
            publisher_did: did(&key(139).verifying_key()),
            app_name: "chat".into(),
            active_cid: cids[0].clone(),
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
        };
        crate::app_install::list_app_for_test(dir, record).unwrap()
    };
    let removal = listed();
    for (name, cid) in ["chat", "notes"].into_iter().zip(&cids) {
        record_launch(dir, &format!("run-{name}"), cid, &owner);
    }
    let open = || {
        let mut names = ["chat", "notes"].to_vec();
        names.retain(|name| {
            let cid = &cids[usize::from(*name == "notes")];
            goes_on(dir, &format!("run-{name}"), (name, Some(cid)), &owner)
        });
        names
    };
    app_removed(dir, "did:key:another", "chat");
    assert_eq!(open(), ["chat", "notes"]);
    // On a full disk the stop of its copies may have to save something too, so it
    // finds the room that Home kept. A stop that fails all the same removes nothing.
    let coords = crate::runtime_control::home_runtime_coord_path(dir);
    std::fs::write(&coords, "{}").unwrap();
    let reserve = crate::disk_reserve::tests::kept(dir);
    let full = crate::disk_reserve::tests::full(dir);
    let failed = gateway_home_runtime::remove_home_app(dir, removal.clone()).await;
    assert!(failed.is_err() && !reserve.exists());
    drop(full);
    std::fs::remove_file(&coords).unwrap();
    assert_eq!(open(), ["chat", "notes"]);
    // The list of apps is saved there too.
    let reserve = crate::disk_reserve::tests::kept(dir);
    let full = crate::disk_reserve::tests::full(dir);
    let removed = gateway_home_runtime::remove_home_app(dir, removal).await;
    assert!(removed.unwrap());
    assert!(!reserve.exists());
    drop(full);
    assert_eq!(open(), ["notes"]);
    // With room again the next removal keeps some for the next full disk.
    let again = gateway_home_runtime::remove_home_app(dir, listed()).await;
    assert!(again.unwrap() && reserve.exists());

    // The Runtime that runs the other one cannot be reached.
    let coords = crate::runtime_control::home_runtime_coord_path(dir);
    std::fs::write(&coords, "{}").unwrap();
    let notice = crate::bundle_start_tests::withdrawal(&key(139), &cids[1]);
    let told = crate::api::gateway::record_home_revocations(dir, &[notice]).await;
    assert!(told.is_err());
    assert!(open().is_empty());
}

// Exercise the documented curl headers against the real gateway admission path.
fn documented_owner_request(token: &str) -> axum::http::request::Builder {
    // Read at run time: product sources do not embed notes.
    let guide = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/CAPSULE_AUTHORING.md"),
    )
    .unwrap();
    let launch = guide
        .split("curl --fail-with-body -X POST ")
        .nth(1)
        .unwrap()
        .split("--data-raw")
        .next()
        .unwrap();
    let mut request = Request::builder().header(HOST, "localhost:61180");
    for header in launch.split("-H ").skip(1) {
        let quote = header.chars().next().unwrap();
        let header = header[1..].split(quote).next().unwrap();
        let (name, value) = header.split_once(": ").unwrap();
        let value = value
            .replace("$HOME_URL", "http://localhost:61180")
            .replace("$HOME_OWNER_TOKEN", token);
        request = request.header(name, value);
    }
    request
}

#[tokio::test]
async fn documented_owner_headers_pass_gateway_router() {
    let root = tempfile::tempdir().unwrap();
    let owner = passkey_authority(root.path());
    let app = gateway_router(test_state(root.path()));
    for page_context in [true, false] {
        let mut request = documented_owner_request(&owner.home_token)
            .method("POST")
            .uri("/api/apps/home/launch/resident")
            .body(Body::from(r#"{"cid":"bafy-invalid"}"#))
            .unwrap();
        if !page_context {
            request.headers_mut().remove("referer");
        }
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        if page_context {
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert_eq!(&bytes[..], b"cid_form_invalid");
        } else {
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(&bytes[..], b"home_page_only");
        }
    }
}

async fn post_gateway(
    app: &Router,
    path: &str,
    token: Option<&str>,
    cid: &str,
    cli: bool,
) -> (StatusCode, String) {
    let mut req = if cli {
        Request::builder()
            .header(HOST, "localhost:61180")
            .header(CONTENT_TYPE, "application/json")
    } else {
        let mut request = documented_owner_request(token.unwrap_or_default());
        request
            .headers_mut()
            .unwrap()
            .remove("x-elastos-home-token");
        request
    };
    req = req.method("POST").uri(path);
    if let Some(token) = token {
        req = req.header("x-elastos-home-token", token);
    }
    let headers = req.headers_ref().unwrap();
    assert_eq!(headers.get_all(CONTENT_TYPE).iter().count(), 1);
    assert_eq!(headers[CONTENT_TYPE], "application/json");
    let response = app
        .clone()
        .oneshot(
            req.body(Body::from(json!({"cid": cid}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let text = String::from_utf8(
        axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    (status, text)
}

/// A Home whose apps run in a second process, and a publisher it approved.
async fn two_process_home(
    root: &Path,
) -> (ChildHome, crate::runtime_control::RuntimeCoords, Runtime) {
    let signer = load_existing_gateway_runtime_did(root).unwrap();
    let child = ChildHome(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", CHILD, "--nocapture"])
            .env("ELASTOS_RESIDENT_ROUTE_FIXTURE", root)
            .env(HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR_ENV, root)
            .env(HOME_LAUNCH_TRUSTED_SIGNER_DID_ENV, &signer)
            .spawn()
            .unwrap(),
    );
    let coords = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Some(coords) = load_live_runtime_coords(root).await {
                break coords;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("child ready before publisher approval and staging");
    assert!(!root.join("capsules/by-cid").exists());
    approve(root, true);
    let stager = stager(root).await;
    (child, coords, stager)
}

/// A program that asks to read `right` as soon as it runs.
fn asks_for(right: &str) -> Vec<u8> {
    wat::parse_str(
        include_str!("../../../../../tests/fixtures/components/v2-grant.wat")
            .replace(
                "localhost://Local/SharedByLocalUsersAndBots/Home/note.txt",
                right,
            )
            .replace("i32.const 57", &format!("i32.const {}", right.len()))
            // Home takes a program's own calls only by the interface's names.
            .replace(
                "(import \"host\" ",
                "(import \"elastos:core/capabilities@0.1.0\" ",
            )
            .replace(
                "(with \"host\" ",
                "(with \"elastos:core/capabilities@0.1.0\" ",
            ),
    )
    .unwrap()
}

/// The owner of this Home has no Profile. An app of theirs, running in the
/// other process, asks for their conversations. The card is theirs, and their
/// yes ends the question.
#[tokio::test]
async fn an_app_can_ask_a_person_without_a_profile_for_their_conversations() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let owner = passkey_authority(root);
    let inbox = app_token_for_authority(root, INBOX_CAPSULE_ID, &owner);
    approve(root, false);
    std::fs::write(
        root.join("components.json"),
        r#"{"external":{},"capsules":{},"profiles":{}}"#,
    )
    .unwrap();
    let (_child, _coords, stager) = two_process_home(root).await;
    let right = crate::provider_resource::ASSISTANT_WORKSPACE;
    let manifest = v2_manifest("reader", json!([{"resource": right, "actions": ["read"]}]));
    let cid = stage_app(&stager, root, manifest, asks_for(right)).await;
    let app = gateway_router(test_state(root));
    let opened = "/api/apps/home/launch/resident";
    let (status, launched) = post_gateway(&app, opened, Some(&owner.home_token), &cid, false).await;
    assert_eq!(status, StatusCode::OK, "{launched}");
    let cards = async || -> Vec<Value> {
        let request = test_browser_request("localhost:61180", "null")
            .uri("/api/apps/inbox/summary")
            .header("x-elastos-home-token", &inbox)
            .body(Body::empty())
            .unwrap();
        let summary = app.clone().oneshot(request).await.unwrap().into_body();
        let summary = axum::body::to_bytes(summary, usize::MAX).await.unwrap();
        let mut summary: Value = serde_json::from_slice(&summary).unwrap();
        let entries = summary["notifications"]["entries"].take();
        let entries = entries.as_array().unwrap().iter();
        let cards = entries.filter(|entry| entry["kind"] == "capability_request");
        cards.cloned().collect()
    };
    let card = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(card) = cards().await.pop() {
                break card;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the person is asked");
    let key = crate::publisher_key::fingerprint(&key(139).verifying_key());
    let says = format!(
        "\"reader\" (publisher key {key}) wants to read your conversations with Assistant, \
         with your drafts and notes. This lasts until you take it back in System under Security, \
         the app ends, Home locks or you sign out \
         everywhere. Closing its window does not end it."
    );
    assert_eq!(card["body"], says);
    let answer = json!({"action_id": card["action_ref"]["action_id"]}).to_string();
    let request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri("/api/apps/inbox/actions")
        .header("x-elastos-home-token", &inbox)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(answer))
        .unwrap();
    let answered = app.clone().oneshot(request).await.unwrap();
    assert_eq!(answered.status(), StatusCode::OK);
    assert!(cards().await.is_empty(), "the question is answered");
}

/// One app asks for one folder. The person's yes lasts in the form that lasts:
/// the next run of the app is not asked about, the page "Who may do what" shows
/// one line, and one press there brings the question back. Two processes, as in
/// an installed Home.
#[tokio::test]
async fn a_yes_that_lasts_is_asked_once_and_ends_with_one_press() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let owner = passkey_authority(root);
    let inbox = app_token_for_authority(root, INBOX_CAPSULE_ID, &owner);
    let system = app_token_for_authority(root, SYSTEM_CAPSULE_ID, &owner);
    approve(root, false);
    std::fs::write(
        root.join("components.json"),
        r#"{"external":{},"capsules":{},"profiles":{}}"#,
    )
    .unwrap();
    let (_child, coords, stager) = two_process_home(root).await;
    let right = "localhost://Users/self/Cooking/*";
    let asks = json!([{"resource": right, "actions": ["read"]}]);
    let manifest = v2_manifest("recipes", asks.clone());
    let cid = stage_app(&stager, root, manifest, asks_for(right)).await;
    crate::app_install::list_app_for_test(
        root,
        crate::app_install::InstalledAppRecord {
            publisher_did: did(&key(139).verifying_key()),
            app_name: "recipes".into(),
            active_cid: cid.clone(),
            active_version: "0.1.0".into(),
            wit_interfaces: None,
            access: None,
            approved_asks: serde_json::from_value(asks).unwrap(),
            previous_cid: None,
            pending_update: None,
            declined_cid: None,
            publisher_ticket: None,
            install_number: 0,
            updated_at: 1,
        },
    )
    .unwrap();
    let app = gateway_router(test_state(root));
    let send = async |method: &str, path: &str, token: &str, body: Option<Value>| {
        let request = test_browser_request("localhost:61180", "null")
            .method(method)
            .uri(path)
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .unwrap();
        let answer = app.clone().oneshot(request).await.unwrap();
        let status = answer.status();
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX);
        let text = String::from_utf8(bytes.await.unwrap().to_vec()).unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    };
    let open = async || {
        let opened = "/api/apps/home/launch/resident";
        let (status, launched) =
            post_gateway(&app, opened, Some(&owner.home_token), &cid, false).await;
        assert_eq!(status, StatusCode::OK, "{launched}");
        let launched: Value = serde_json::from_str(&launched).unwrap();
        launched["id"].as_str().unwrap().to_owned()
    };
    // The page asks for the app that is on screen, and Home's page alone may.
    let question = async |id: &str| -> Value {
        let path = format!("/api/apps/home/frame/question?app={id}");
        let headers = documented_owner_request(&owner.home_token);
        let request = headers.uri(path).body(Body::empty()).unwrap();
        let answer = app.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX);
        let mut answer: Value = serde_json::from_slice(&bytes.await.unwrap()).unwrap();
        answer["question"].take()
    };
    // The next question of the app. A run that has its answer ends by itself,
    // and opening the app then starts another one, which asks again.
    let asked_after = async |before: &str| {
        let waiting = async {
            loop {
                let asked = question(&open().await).await;
                if !asked.is_null() && asked["id"] != before {
                    break asked;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), waiting)
            .await
            .expect("the app asks")
    };
    let answer = async |id: &str, answer: &str| {
        let request = documented_owner_request(&owner.home_token)
            .method("POST")
            .uri("/api/apps/home/frame/answer")
            .body(Body::from(json!({"id": id, "answer": answer}).to_string()))
            .unwrap();
        let answer = app.clone().oneshot(request).await.unwrap();
        let status = answer.status();
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX);
        (
            status,
            String::from_utf8(bytes.await.unwrap().to_vec()).unwrap(),
        )
    };
    let labels = |question: &Value| -> Vec<String> {
        let answers = question["answers"].as_array().unwrap().iter();
        answers
            .map(|answer| answer["label"].as_str().unwrap().to_owned())
            .collect()
    };

    // Today's form: the answers of today, and none that lasts.
    let today = asked_after("").await;
    assert_eq!(
        labels(&today),
        ["Until the app ends", "Only this time", "No"],
        "{today}"
    );
    assert_eq!(
        today["title"],
        json!(["Let ", {"name": "recipes"}, " open your ", {"name": "Cooking"}, " folder?"])
    );
    let request = today["id"].as_str().unwrap();
    let (status, why) = answer(request, "always").await;
    assert_ne!(status, StatusCode::OK, "{why}");
    assert!(
        why.contains("This answer does not fit this request."),
        "{why}"
    );
    let someone_else = question("another-app").await;
    assert!(someone_else.is_null(), "{someone_else}");
    let (status, why) = answer(request, "no").await;
    assert_eq!(status, StatusCode::OK, "{why}");
    let (status, rights) = send("GET", "/api/apps/system/rights", &system, None).await;
    assert_eq!(status, StatusCode::OK, "{rights}");
    assert_eq!(rights["lasts"], "app_run");
    assert_eq!(rights["refused"], json!([]), "today a no is not kept");

    // That answers last needs the owner's passkey.
    let longer = json!({"lasts": "until_taken_back"});
    let path = "/api/apps/system/rights/lasts";
    let (status, why) = send("POST", path, &system, Some(longer)).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{why}");
    crate::app_answers::set_lasts(root, crate::app_answers::Lasts::UntilTakenBack, now_ts())
        .unwrap();

    let lasting = asked_after(request).await;
    assert_eq!(
        labels(&lasting),
        ["Always, for this folder", "Only this time", "No"]
    );
    let (status, summary) = send("GET", "/api/apps/inbox/summary", &inbox, None).await;
    assert_eq!(status, StatusCode::OK);
    let entries = summary["notifications"]["entries"].as_array().unwrap();
    let card = entries
        .iter()
        .find(|entry| entry["kind"] == "capability_request")
        .expect("Inbox shows the same request");
    let request = lasting["id"].as_str().unwrap();
    assert_eq!(
        card["answers"][0],
        json!({"action_id": format!("capability-always-request:{request}"),
               "label": "Always, for this folder"})
    );
    let (status, why) = answer(request, "always").await;
    assert_eq!(status, StatusCode::OK, "{why}");

    let line = async || -> Value {
        let (_, mut rights) = send("GET", "/api/apps/system/rights", &system, None).await;
        assert_eq!(rights["unread"], json!([]), "{rights}");
        let row = rights["rows"].get_mut(0).map(Value::take);
        row.unwrap_or_default()
    };
    let row = line().await;
    assert_eq!(row["name"], "recipes", "{row}");
    assert_eq!(
        row["rights"][0]["says"],
        json!(["Opens your ", {"name": "Cooking"}, " folder."])
    );
    assert_eq!(row["rights"][0]["until"], "taken_back");
    // Two more runs come and go, and nobody is asked.
    let mut runs = std::collections::BTreeSet::new();
    let unasked = async {
        while runs.len() < 3 {
            let run = open().await;
            let asked = question(&run).await;
            assert!(asked.is_null(), "{asked}");
            runs.insert(run);
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), unasked)
        .await
        .expect("each run ends with its answer");

    // One press takes it back, and the app has to ask again.
    let id = row["id"].as_str().unwrap();
    let path = "/api/apps/system/rights/take-back";
    let (status, rights) = send("POST", path, &system, Some(json!({"id": id}))).await;
    assert_eq!(status, StatusCode::OK, "{rights}");
    assert_eq!(rights["rows"], json!([]), "{rights}");
    let again = asked_after(request).await;
    let request = again["id"].as_str().unwrap();
    let (status, why) = answer(request, "no").await;
    assert_eq!(status, StatusCode::OK, "{why}");

    // This no counts, and the person can change it.
    let (_, rights) = send("GET", "/api/apps/system/rights", &system, None).await;
    let no = rights["refused"][0]["id"].as_str().unwrap();
    let path = "/api/apps/system/rights/allow";
    let (status, rights) = send("POST", path, &system, Some(json!({"id": no}))).await;
    assert_eq!(status, StatusCode::OK, "{rights}");
    assert_eq!(rights["refused"], json!([]));
    assert_eq!(rights["rows"][0]["name"], "recipes");

    // The end of every permission is the end of this answer too.
    let shell = crate::runtime_control::attach_shell_to_runtime(&coords);
    let ended = reqwest::Client::new()
        .post(format!("{}/api/capability/revoke-all", coords.api_url))
        .bearer_auth(shell.await.unwrap())
        .json(&json!({}));
    assert_eq!(ended.send().await.unwrap().status(), StatusCode::OK);
    let ended = line().await;
    assert!(ended.is_null(), "{ended}");
}

/// From the signed-in person who opens two apps, through the process that runs
/// them, to the cards: each request carries the person's identity, and each
/// card names its app. Nothing here sets that identity by hand.
#[tokio::test]
async fn a_persons_apps_ask_in_their_name_and_each_card_names_its_app() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path();
    let owner = passkey_authority_with_profile(root, "Owner");
    let (person, inbox) = signed_in_app(root, INBOX_CAPSULE_ID, &owner);
    approve(root, false);
    std::fs::write(
        root.join("components.json"),
        r#"{"external":{},"capsules":{},"profiles":{}}"#,
    )
    .unwrap();
    let (_child, coords, stager) = two_process_home(root).await;
    let right = elastos_common::localhost::PERSON_IDENTITY_URI;
    let asks = asks_for(right);
    let app = gateway_router(test_state(root));
    let mut ids = Vec::new();
    for name in ["first-app", "second-app"] {
        let manifest = v2_manifest(name, json!([{"resource": right, "actions": ["read"]}]));
        let cid = stage_app(&stager, root, manifest, asks.clone()).await;
        let opened = "/api/apps/home/launch/resident";
        let (status, launched) =
            post_gateway(&app, opened, Some(&owner.home_token), &cid, false).await;
        assert_eq!(status, StatusCode::OK, "{launched}");
        let launched: Value = serde_json::from_str(&launched).unwrap();
        ids.push((launched["id"].as_str().unwrap().to_string(), name));
    }
    let shell = gateway_attach_runtime_token(
        &reqwest::Client::new(),
        &coords.api_url,
        &coords.attach_secret,
        "shell",
    )
    .await
    .unwrap();
    let rows = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let pending: Value = reqwest::Client::new()
                .get(format!("{}/api/capability/pending", coords.api_url))
                .bearer_auth(&shell)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            let rows = pending["requests"].as_array().unwrap().clone();
            if rows.len() == 2 {
                break rows;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("both apps ask");
    for row in &rows {
        assert_eq!(row["principal_did"], person.as_str(), "{row}");
        assert_eq!(row["resource"], right);
    }
    let summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/inbox/summary")
                .header("x-elastos-home-token", &inbox)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let summary = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary: Value = serde_json::from_slice(&summary).unwrap();
    let cards: Vec<_> = summary["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["kind"] == "capability_request")
        .collect();
    assert_eq!(cards.len(), 2, "{cards:?}");
    // From each app that was opened to its own request, and to the card that
    // answers exactly that request.
    let key = crate::publisher_key::fingerprint(&key(139).verifying_key());
    for (id, name) in &ids {
        let row = rows
            .iter()
            .find(|row| row["session_id"] == id.as_str())
            .unwrap_or_else(|| panic!("{name} did not ask: {rows:?}"));
        let answers = format!(
            "capability-approve-request:{}",
            row["request_id"].as_str().unwrap()
        );
        let card = cards
            .iter()
            .find(|card| card["action_ref"]["action_id"] == answers.as_str())
            .unwrap_or_else(|| panic!("no card answers {name}: {cards:?}"));
        let body = card["body"].as_str().unwrap();
        let who = format!("{name:?} (publisher key {key}) wants to know your public identity.");
        assert!(body.starts_with(&who), "{body}");
        // An app keeps what it learned, so this card names no end of the yes.
        assert!(body.ends_with("it is the same account."), "{body}");
    }
}

#[tokio::test]
async fn resident_owner_cid_route_two_process_journey_and_refusals() {
    // It reads a frame from another Runtime, which empties the shared shells.
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let owner = passkey_authority(root.path());
    approve(root.path(), false);
    std::fs::write(
        root.path().join("components.json"),
        r#"{"external":{},"capsules":{},"profiles":{}}"#,
    )
    .unwrap();
    let (_child, coords, stager) = two_process_home(root.path()).await;
    let cid = stage(&stager, root.path(), "owner-resident", true).await;
    let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    let _door = crate::api::home_door::host(root.path(), registry);
    let app = gateway_router(test_state(root.path()));
    // The front door rejects frame provenance before the JSON extractor.
    let opaque = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/home/launch/resident")
                .header("x-elastos-home-token", &owner.home_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from("broken JSON"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(opaque.status(), StatusCode::FORBIDDEN);
    let context = home_launch_token_context_from_parts(
        root.path(),
        &owner.principal_id,
        &owner.session_id,
        Some(&owner.proof_binding_id),
        &owner.grant_id,
    )
    .unwrap();
    let grant =
        gateway_home_token::issue_home_resident_launch_token(root.path(), &cid, &context).unwrap();
    let payload = decode_home_launch_token_payload_for_test(&grant);
    let (iat, exp) = (
        payload["iat"].as_u64().unwrap(),
        payload["exp"].as_u64().unwrap(),
    );
    assert!(exp > iat && exp - iat <= 60);
    let client = reqwest::Client::new();
    let shell =
        gateway_attach_runtime_token(&client, &coords.api_url, &coords.attach_secret, "shell")
            .await
            .unwrap();
    let (status, launched) = post_gateway(
        &app,
        "/api/apps/home/launch/resident",
        Some(&owner.home_token),
        &cid,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{launched}");
    let launched: Value = serde_json::from_str(&launched).unwrap();
    let id = launched["id"].as_str().unwrap();
    assert_eq!(launched["name"], "owner-resident");
    assert_eq!(launched["session_id"], id);
    use super::super::gateway_home_runtime::{prepare_home_apps, prepared_after_openings};
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            // Whatever waits for the picture of this app begins with it.
            prepare_home_apps(root.path(), &context, id);
            let response = app
                .clone()
                .oneshot(
                    test_browser_request("localhost:61180", "http://localhost:61180")
                        .uri(format!("/api/apps/home/frame?app={id}"))
                        .header("x-elastos-home-token", &owner.home_token)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let told = prepared_after_openings(root.path()).contains(&true);
            if told && String::from_utf8_lossy(&bytes).contains("v2-resident!") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("owner frame through gateway");
    let events = client
        .get(format!("{}/api/audit?limit=100", coords.api_url))
        .bearer_auth(&shell)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let events: Value = serde_json::from_str(&events).unwrap();
    let event = events["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["type"] == "capsule_launch" && event["capsule_id"] == id)
        .expect("one CID resident launch audit event");
    assert_eq!(event["cid"], cid);
    assert_eq!(event["signer_did"], did(&key(139).verifying_key()));
    assert_eq!(event["owner"], owner.principal_id);
    assert_eq!(event["session_id"], id);

    // System shows this open app to its person. Only System may, and a right
    // that the app does not have cannot be taken back.
    let rights = "/api/apps/system/app-rights";
    let ask = |path: String, token: &str, body: Option<Value>| {
        let request = test_browser_request("localhost:61180", "null")
            .method(if body.is_some() { "POST" } else { "GET" })
            .uri(path)
            .header(CONTENT_TYPE, "application/json")
            .header("x-elastos-home-token", token)
            .body(Body::from(
                body.map(|body| body.to_string()).unwrap_or_default(),
            ))
            .unwrap();
        app.clone().oneshot(request)
    };
    let shown = ask(rights.into(), &owner.system_token, None).await.unwrap();
    assert_eq!(shown.status(), StatusCode::OK);
    let shown = axum::body::to_bytes(shown.into_body(), 4096).await.unwrap();
    let shown: Value = serde_json::from_slice(&shown).unwrap();
    let open = json!({"launch": id, "app": "\"owner-resident\"",
        "opened_by_another": false, "rights": []});
    assert_eq!(shown, json!({"apps": [open]}));
    let withdraw = format!("{rights}/withdraw");
    let none = json!({"launch": id, "right": "never approved"});
    for (token, expected) in [
        (&owner.system_token, StatusCode::NOT_FOUND),
        (&owner.people_token, StatusCode::FORBIDDEN),
    ] {
        let answer = ask(withdraw.clone(), token, Some(none.clone()))
            .await
            .unwrap();
        assert_eq!(answer.status(), expected);
    }

    // The exported CLI grant reaches this same owner route.
    let cli = owner_cli_home_launch_grant(root.path(), &owner);
    let (status, text) = post_gateway(
        &app,
        "/api/apps/home/launch/resident",
        Some(&cli),
        &cid,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let direct = |cid: String, grant: Option<String>, shell: Option<String>| {
        let client = client.clone();
        let url = coords.api_url.clone();
        async move {
            let mut req = client
                .post(format!("{url}/api/launch/resident"))
                .json(&json!({"cid":cid}));
            if let Some(shell) = shell {
                req = req.bearer_auth(shell);
            }
            if let Some(grant) = grant {
                req = req.header("x-elastos-home-token", grant);
            }
            let response = req.send().await.unwrap();
            (response.status(), response.text().await.unwrap())
        }
    };
    let guest_shell =
        gateway_attach_runtime_token(&client, &coords.api_url, &coords.attach_secret, "capsule")
            .await
            .unwrap();
    assert_eq!(
        direct(cid.clone(), Some(grant.clone()), Some(guest_shell))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let invalid = post_gateway(
        &app,
        "/api/apps/home/launch/resident",
        Some(&owner.home_token),
        "bafy-invalid",
        false,
    )
    .await;
    assert_eq!(
        invalid,
        (StatusCode::BAD_REQUEST, "cid_form_invalid".into())
    );
    let v1 = stage(&stager, root.path(), "staged-v1", false).await;
    let wrong = direct(v1.clone(), Some(grant.clone()), Some(shell.clone())).await;
    assert_eq!(wrong.0, StatusCode::FORBIDDEN);
    assert!(
        wrong.1.contains("home_shell_resident_grant_mismatch"),
        "{}",
        wrong.1
    );
    let long_grant = issue_home_projection_launch_token_with_context(
        root.path(),
        &format!("elastos://bundle/{cid}"),
        "home-shell",
        &context,
    )
    .unwrap();
    let overlong = direct(cid.clone(), Some(long_grant), Some(shell.clone())).await;
    assert_eq!(overlong.0, StatusCode::FORBIDDEN);
    assert!(
        overlong.1.contains("home_shell_resident_grant_mismatch"),
        "{}",
        overlong.1
    );
    assert_eq!(
        direct(cid.clone(), None, Some(shell.clone())).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        direct(cid.clone(), Some(grant.clone()), None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let v1_grant =
        gateway_home_token::issue_home_resident_launch_token(root.path(), &v1, &context).unwrap();
    let v1_refusal = direct(v1.clone(), Some(v1_grant), Some(shell.clone())).await;
    assert_eq!(v1_refusal.0, StatusCode::BAD_REQUEST);
    assert!(
        v1_refusal
            .1
            .contains("a resident bundle start needs the interfaces of the app"),
        "{}",
        v1_refusal.1
    );
    for name in [
        "home",
        "home-extra",
        "system",
        "inbox",
        "shell",
        "people",
        "library",
        "documents",
        "wallet",
        "wallet-extra",
        "browser",
        "marketplace",
        "services",
        "chat-room",
        "assistant",
        "archive-manager",
        "gba-emulator",
        "installed-tool",
    ] {
        let reserved = stage(&stager, root.path(), name, true).await;
        if name == "installed-tool" {
            std::fs::create_dir_all(root.path().join("capsules/installed-tool")).unwrap();
            std::fs::write(root.path().join("components.json"), json!({"external":{"installed-tool":{
                "install_path":"capsules/installed-tool", "platforms":{}}},"capsules":{},"profiles":{}}).to_string()).unwrap();
        }
        let token =
            gateway_home_token::issue_home_resident_launch_token(root.path(), &reserved, &context)
                .unwrap();
        let refused = direct(reserved, Some(token), Some(shell.clone())).await;
        assert_eq!(
            refused,
            (StatusCode::FORBIDDEN, "resident_name_reserved".into()),
            "{name}"
        );
    }
    // A slot whose bytes walk to a different CID is refused before any start.
    let slot = crate::bundle_admission::bundle_slot(root.path(), &cid.parse().unwrap());
    let manifest_path = slot.join("capsule.json");
    let original = std::fs::read(&manifest_path).unwrap();
    std::fs::set_permissions(&manifest_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut changed: Value = serde_json::from_slice(&original).unwrap();
    changed["name"] = json!("walked-other-name");
    std::fs::write(&manifest_path, changed.to_string()).unwrap();
    let mismatch = direct(cid.clone(), Some(grant.clone()), Some(shell.clone())).await;
    assert_eq!(mismatch, (StatusCode::BAD_REQUEST, "cid_mismatch".into()));
    std::fs::write(&manifest_path, original).unwrap();
    std::fs::set_permissions(&manifest_path, std::fs::Permissions::from_mode(0o400)).unwrap();

    approve(root.path(), false);
    let refused = post_gateway(
        &app,
        "/api/apps/home/launch/resident",
        Some(&owner.home_token),
        &cid,
        false,
    )
    .await;
    assert_eq!(refused.0, StatusCode::BAD_REQUEST, "{}", refused.1);
    assert!(
        refused.1.starts_with("bundle_trust_set_empty:"),
        "{}",
        refused.1
    );
    // A complete accepted content closure proves that the later refusal
    // comes from revocation, rather than a content-shape or missing-pin error.
    approve(root.path(), true);
    let core = stage(&stager, root.path(), "content-core", false).await;
    let mut page = data_manifest("content-page", &[("content-core", &core)]);
    for (k, v) in [
        ("role", "viewer"),
        ("type", "wasm"),
        ("runtime_abi", "elastos.runtime-projection/v1"),
        ("bus_contract", "elastos.runtime-projection/v1"),
        ("execution", "web-projection"),
    ] {
        page[k] = json!(v);
    }
    page["projections"] = json!(["web"]);
    let page_cid = stage_data(&stager, root.path(), page).await;
    let content_cid = stage_data(
        &stager,
        root.path(),
        data_manifest("content-root", &[("content-page", &page_cid)]),
    )
    .await;
    let opened = post_gateway(
        &app,
        "/api/apps/home/launch/open",
        Some(&owner.home_token),
        &content_cid,
        false,
    )
    .await;
    assert_eq!(opened.0, StatusCode::OK, "{}", opened.1);
    let cli_opened = post_gateway(
        &app,
        "/api/apps/home/launch/open",
        Some(&cli),
        &content_cid,
        true,
    )
    .await;
    assert_eq!(cli_opened.0, StatusCode::OK, "{}", cli_opened.1);
    approve(root.path(), false);
    let refused = post_gateway(
        &app,
        "/api/apps/home/launch/open",
        Some(&owner.home_token),
        &content_cid,
        false,
    )
    .await;
    assert_eq!(refused.0, StatusCode::BAD_REQUEST, "{}", refused.1);
    assert!(
        refused.1.starts_with("bundle_trust_set_empty:"),
        "{}",
        refused.1
    );
    assert!(!root.path().join("child/capsules/by-cid").exists());
}

// This row reaches the CID parser without providers or a child Runtime. It
// catches an earlier front-door refusal of the owner's exported CLI grant.
#[tokio::test]
async fn resident_owner_cli_grant_reaches_launch_but_keeps_other_home_routes_fenced() {
    let root = tempfile::tempdir().unwrap();
    let owner = passkey_authority(root.path());
    let cli = owner_cli_home_launch_grant(root.path(), &owner);
    let app = gateway_router(test_state(root.path()));
    let invalid = post_gateway(
        &app,
        "/api/apps/home/launch/resident",
        Some(&cli),
        "bafy-invalid",
        true,
    )
    .await;
    assert_eq!(
        invalid,
        (StatusCode::BAD_REQUEST, "cid_form_invalid".into())
    );
    for path in [
        "/api/apps/home/frame",
        "/api/apps/home/launch/resident/other",
    ] {
        let refused = post_gateway(&app, path, Some(&cli), TEST_CIDV1, true).await;
        assert_eq!(refused.0, StatusCode::FORBIDDEN, "{path}: {}", refused.1);
    }
}

#[tokio::test]
async fn resident_route_refuses_non_owner_guest_agent_and_proofless_callers() {
    let root = tempfile::tempdir().unwrap();
    let guest = passkey_authority_with_name_role(
        root.path(),
        None,
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let agent = agent_home_token(root.path());
    let proofless = issue_local_runtime_home_launch_token(root.path(), "home").unwrap();
    let app = gateway_router(test_state(root.path()));
    for token in [
        Some(guest.home_token.as_str()),
        Some(agent.as_str()),
        Some(proofless.as_str()),
        None,
    ] {
        let refused = post_gateway(
            &app,
            "/api/apps/home/launch/resident",
            token,
            TEST_CIDV1,
            false,
        )
        .await;
        assert_eq!(refused.0, StatusCode::FORBIDDEN, "{}", refused.1);
    }
    let mut page_headers = HeaderMap::new();
    page_headers.insert("host", "localhost:61180".parse().unwrap());
    page_headers.insert("origin", "http://localhost:61180".parse().unwrap());
    page_headers.insert("x-elastos-home-token", agent.parse().unwrap());
    let agent_context = require_home_token_context(root.path(), &page_headers).unwrap();
    let agent_projection = issue_home_projection_launch_token_with_context(
        root.path(),
        &format!("elastos://bundle/{TEST_CIDV1}"),
        "home-shell",
        &agent_context,
    )
    .unwrap();
    let mut internal_headers = HeaderMap::new();
    internal_headers.insert("x-elastos-home-token", agent_projection.parse().unwrap());
    assert!(
        gateway_home_token::require_internal_shell_resident_principal(
            root.path(),
            &internal_headers,
            TEST_CIDV1
        )
        .is_err()
    );
    // A valid, signed projection from a non-owner also fails the child gate.
    let context = home_launch_token_context_from_parts(
        root.path(),
        &guest.principal_id,
        &guest.session_id,
        Some(&guest.proof_binding_id),
        &guest.grant_id,
    )
    .unwrap();
    let guest_cli = issue_home_projection_launch_token_with_context(
        root.path(),
        "home-launch",
        "home-cli",
        &context,
    )
    .unwrap();
    let refused = post_gateway(
        &app,
        "/api/apps/home/launch/resident",
        Some(&guest_cli),
        TEST_CIDV1,
        true,
    )
    .await;
    assert_eq!(refused.0, StatusCode::FORBIDDEN, "{}", refused.1);
    let token = issue_home_projection_launch_token_with_context(
        root.path(),
        &format!("elastos://bundle/{TEST_CIDV1}"),
        "home-shell",
        &context,
    )
    .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("x-elastos-home-token", token.parse().unwrap());
    assert!(
        gateway_home_token::require_internal_shell_resident_principal(
            root.path(),
            &headers,
            TEST_CIDV1
        )
        .is_err()
    );
}

#[test]
fn resident_gate_accepts_short_owner_grant_and_refuses_longer_projection() {
    let root = tempfile::tempdir().unwrap();
    let owner = passkey_authority(root.path());
    let context = home_launch_token_context_from_parts(
        root.path(),
        &owner.principal_id,
        &owner.session_id,
        Some(&owner.proof_binding_id),
        &owner.grant_id,
    )
    .unwrap();
    let short =
        gateway_home_token::issue_home_resident_launch_token(root.path(), TEST_CIDV1, &context)
            .unwrap();
    let mut short_headers = HeaderMap::new();
    short_headers.insert("x-elastos-home-token", short.parse().unwrap());
    let principal = gateway_home_token::require_internal_shell_resident_principal(
        root.path(),
        &short_headers,
        TEST_CIDV1,
    )
    .expect("short resident grant passes");
    assert_eq!(principal.principal_str(), owner.principal_id);

    let long = issue_home_projection_launch_token_with_context(
        root.path(),
        &format!("elastos://bundle/{TEST_CIDV1}"),
        "home-shell",
        &context,
    )
    .unwrap();
    let payload = decode_home_launch_token_payload_for_test(&long);
    let (iat, exp) = (
        payload["iat"].as_u64().unwrap(),
        payload["exp"].as_u64().unwrap(),
    );
    assert!(exp.saturating_sub(iat) > 60);
    let mut long_headers = HeaderMap::new();
    long_headers.insert("x-elastos-home-token", long.parse().unwrap());
    let refused = gateway_home_token::require_internal_shell_resident_principal(
        root.path(),
        &long_headers,
        TEST_CIDV1,
    )
    .expect_err("resident grant longer than 60s must be refused")
    .to_string();
    assert!(
        refused.contains("home_shell_resident_grant_mismatch"),
        "{refused}"
    );
}

fn data_manifest(name: &str, pins: &[(&str, &str)]) -> Value {
    json!({"schema":"elastos.capsule/v1", "name":name, "version":"0.1.0",
        "role":"content", "type":"data", "entrypoint":"app.component.wasm",
        "requires": pins.iter().map(|(name,cid)| json!({"name":name,"kind":"capsule","cid":cid})).collect::<Vec<_>>()})
}

async fn stage_data(stager: &Runtime, root: &Path, manifest: Value) -> String {
    let source = tempfile::tempdir().unwrap();
    std::fs::write(source.path().join("capsule.json"), manifest.to_string()).unwrap();
    std::fs::write(
        source.path().join("app.component.wasm"),
        b"a picture or page",
    )
    .unwrap();
    let cid = crate::stage_cmd::bundle_cid(source.path()).unwrap();
    let sigdir = tempfile::tempdir().unwrap();
    let signature = sigdir.path().join("signature.json");
    std::fs::write(&signature, signed(&cid, &key(139))).unwrap();
    crate::stage_cmd::stage_bundle(stager, root, source.path(), &signature)
        .await
        .unwrap();
    cid
}
