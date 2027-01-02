//! Passkey approval and one-time delivery of an exported Home CLI grant. These
//! tests use the real routes. The software passkey is the same in-process p256
//! authenticator the identity crate uses. The request table is process memory.
// Every test here with an owner writes auth state, which Windows refuses (P2-11
// step 6), so it is cfg(unix); the helpers only they use are unused on Windows.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use super::*;
use axum::response::IntoResponse;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

pub(super) const SECRET: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefg";
const ORIGIN: &str = "http://localhost:61180";
const RP_ID: &str = "localhost";
const CREDENTIAL_ID: &str = "cli-mint-owner";
const REQUEST_SCHEMA: &str = "elastos.home.cli-mint.request/v1";
const BEGIN_SCHEMA: &str = "elastos.home.cli-mint.begin/v1";
const APPROVE_SCHEMA: &str = "elastos.home.cli-mint.approve/v1";
const CLAIM_SCHEMA: &str = "elastos.home.cli-mint.claim/v1";
const CANCEL_SCHEMA: &str = "elastos.home.cli-mint.cancel/v1";
const OPERATION: &str = "home-cli.export-grant";
const LAUNCH_TOKEN: &str = "elastos.home.launch-token";
const WRONG_SECRET: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRS";
const EXPORT_TTL_SECS: u64 = 5 * 60;

struct EnvGuard {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let previous = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

fn cose_es256_public_key() -> String {
    let signing_key = p256::ecdsa::SigningKey::from_slice(&[7u8; 32]).unwrap();
    let point = signing_key.verifying_key().to_encoded_point(false);
    let x = point.x().unwrap();
    let y = point.y().unwrap();
    let mut cose = Vec::with_capacity(77);
    cose.push(0xa5);
    cose.extend_from_slice(&[0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
    cose.extend_from_slice(x);
    cose.extend_from_slice(&[0x22, 0x58, 0x20]);
    cose.extend_from_slice(y);
    URL_SAFE_NO_PAD.encode(cose)
}

pub(super) fn install_credential(
    data_dir: &std::path::Path,
    credential_id: &str,
    public_key: &str,
) {
    let mut store = elastos_identity::IdentityStore::new(data_dir).unwrap();
    store.load().unwrap();
    store.add_credential(elastos_identity::StoredCredential {
        credential_id: credential_id.to_string(),
        public_key: public_key.to_string(),
        sign_count: 0,
        rp_id: RP_ID.to_string(),
    });
    store.save().unwrap();
}

pub(super) fn software_owner(data_dir: &std::path::Path) -> TestPasskeyAuthority {
    let admin = crate::auth::RuntimePrincipalRole::Admin;
    software_person(data_dir, CREDENTIAL_ID, admin)
}

/// Somebody with a software passkey, signed in with Home open.
pub(super) fn software_person(
    data_dir: &std::path::Path,
    credential_id: &str,
    role: crate::auth::RuntimePrincipalRole,
) -> TestPasskeyAuthority {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let public_key = cose_es256_public_key();
    install_credential(data_dir, credential_id, &public_key);
    let now = crate::auth::now_ts();
    let binding = ProofBinding::passkey_webauthn(PasskeyWebAuthnBinding {
        credential_id: credential_id.to_string(),
        public_key,
        sign_count: 0,
        user_verified: true,
        origin: ORIGIN.to_string(),
        rp_id: RP_ID.to_string(),
        created_at: now,
        last_used_at: now,
        revoked_at: None,
    });
    let principal_id = crate::auth::passkey_credential_principal_id(RP_ID, credential_id).unwrap();
    let principal = crate::auth::upsert_principal_for_binding_as_role_named(
        data_dir,
        binding,
        principal_id,
        role,
        Some(credential_id),
        now,
    )
    .unwrap();
    let grant = AuthSessionGrantV1 {
        schema: AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: format!("grant:{}", uuid_like_token()),
        session_id: format!("auth:{}", uuid_like_token()),
        principal_did: None,
        principal_id: principal.principal_id.clone(),
        proof_binding_id: principal.proof_binding_id.clone(),
        issued_at: now,
        expires_at: now + 12 * 60 * 60,
        apps: vec![HOME_CAPSULE_ID.to_string()],
    };
    crate::auth::store_session_grant(data_dir, grant.clone()).unwrap();
    TestPasskeyAuthority {
        home_token: issue_home_launch_token_for_auth_grant(data_dir, HOME_CAPSULE_ID, &grant)
            .unwrap(),
        people_token: String::new(),
        system_token: String::new(),
        principal_id: principal.principal_id,
        proof_binding_id: principal.proof_binding_id,
        session_id: grant.session_id,
        grant_id: grant.grant_id,
    }
}

/// The server gives each call its sender. Here a program on this computer calls.
pub(super) fn app(data_dir: &std::path::Path) -> Router {
    gateway_router(test_state(data_dir)).layer(axum::Extension(sender("127.0.0.1")))
}

fn sender(address: &str) -> axum::extract::ConnectInfo<std::net::SocketAddr> {
    axum::extract::ConnectInfo((address.parse::<std::net::IpAddr>().unwrap(), 50_000).into())
}

pub(super) async fn post_json(
    app: &Router,
    request: axum::http::request::Builder,
    body: Value,
) -> (StatusCode, String) {
    let request = request
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

pub(super) fn terminal_request() -> axum::http::request::Builder {
    Request::builder()
        .method("POST")
        .uri("/api/home/cli-mint/request")
        .header(HOST, "localhost:61180")
}

pub(super) fn admin_post(uri: &str, token: &str) -> axum::http::request::Builder {
    test_browser_request("localhost:61180", ORIGIN)
        .method("POST")
        .uri(uri)
        .header("x-elastos-home-token", token)
}

async fn register(app: &Router, secret: &str) -> (StatusCode, String) {
    post_json(
        app,
        terminal_request(),
        json!({
            "schema": REQUEST_SCHEMA,
            "requester_secret": secret,
        }),
    )
    .await
}

pub(super) async fn mint_test_guard() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    let guard = LOCK
        .get_or_init(|| tokio::sync::Mutex::new(()))
        .lock()
        .await;
    super::super::gateway_home_cli_mint::clear_cli_mint_for_test();
    guard
}

fn record_text(request_id: &str) -> String {
    super::super::gateway_home_cli_mint::cli_mint_record_json_for_test(request_id)
        .unwrap_or_else(|| panic!("missing cli mint request {request_id}"))
}

fn rewrite_record(request_id: &str, field: &str, value: &str) {
    super::super::gateway_home_cli_mint::cli_mint_rewrite_for_test(request_id, field, value);
}

pub(super) fn assertion(challenge: &str, signature_ok: bool) -> Value {
    assertion_at(challenge, signature_ok, 1)
}

/// A passkey counts its uses. Home refuses a count that does not rise.
pub(super) fn assertion_at(challenge: &str, signature_ok: bool, count: u32) -> Value {
    let client = serde_json::json!({
        "challenge": challenge,
        "origin": ORIGIN,
        "type": "webauthn.get",
    });
    let client_bytes = serde_json::to_vec(&client).unwrap();
    let mut auth = Sha256::digest(RP_ID.as_bytes()).to_vec();
    auth.push(0x05);
    auth.extend_from_slice(&count.to_be_bytes());
    let mut signed = auth.clone();
    signed.extend_from_slice(&Sha256::digest(&client_bytes));
    let signature = if signature_ok {
        use p256::ecdsa::signature::Signer as _;
        let signature: p256::ecdsa::Signature = p256::ecdsa::SigningKey::from_slice(&[7u8; 32])
            .unwrap()
            .sign(&signed);
        URL_SAFE_NO_PAD.encode(signature.to_der().as_bytes())
    } else {
        URL_SAFE_NO_PAD.encode(b"not-a-der-signature")
    };
    json!({
        "id": CREDENTIAL_ID,
        "rawId": CREDENTIAL_ID,
        "type": "public-key",
        "response": {
            "clientDataJson": URL_SAFE_NO_PAD.encode(client_bytes),
            "authenticatorData": URL_SAFE_NO_PAD.encode(auth),
            "signature": signature,
            "userHandle": null,
        }
    })
}

async fn begin(app: &Router, token: &str, request_id: &str) -> (StatusCode, String) {
    begin_shown(app, token, request_id, None).await
}

/// The owner answers at a page that showed this sentence, or none.
async fn begin_shown(
    app: &Router,
    token: &str,
    request_id: &str,
    shown: Option<&str>,
) -> (StatusCode, String) {
    let mut body = json!({
        "schema": BEGIN_SCHEMA,
        "request_id": request_id,
    });
    if let Some(shown) = shown {
        body["shown"] = json!(shown);
    }
    post_json(app, admin_post("/api/home/cli-mint/begin", token), body).await
}

async fn approve(
    app: &Router,
    token: &str,
    request_id: &str,
    response: Value,
) -> (StatusCode, String) {
    post_json(
        app,
        admin_post("/api/home/cli-mint/approve", token),
        json!({
            "schema": APPROVE_SCHEMA,
            "request_id": request_id,
            "response": response,
        }),
    )
    .await
}

fn dummy_assertion() -> Value {
    json!({
        "id": "x",
        "rawId": "x",
        "type": "public-key",
        "response": {
            "clientDataJson": "e30",
            "authenticatorData": "e30",
            "signature": "e30",
            "userHandle": null,
        }
    })
}

fn terminal_claim() -> axum::http::request::Builder {
    Request::builder()
        .method("POST")
        .uri("/api/home/cli-mint/claim")
        .header(HOST, "localhost:61180")
}

pub(super) async fn claim(app: &Router, request_id: &str, secret: &str) -> (StatusCode, String) {
    post_json(
        app,
        terminal_claim(),
        json!({
            "schema": CLAIM_SCHEMA,
            "request_id": request_id,
            "requester_secret": secret,
        }),
    )
    .await
}

async fn cancel(app: &Router, token: &str, request_id: &str) -> (StatusCode, String) {
    post_json(
        app,
        admin_post("/api/home/cli-mint/cancel", token),
        json!({
            "schema": CANCEL_SCHEMA,
            "request_id": request_id,
        }),
    )
    .await
}

async fn approved_request(app: &Router, token: &str) -> String {
    approved_request_at(app, token, 1).await
}

pub(super) async fn approved_request_at(app: &Router, token: &str, count: u32) -> String {
    let asked = register(app, SECRET).await;
    approved_after(app, token, count, asked, None).await
}

async fn register_change(app: &Router, change: Value) -> (StatusCode, String) {
    let body = json!({"schema": REQUEST_SCHEMA, "requester_secret": SECRET, "change": change});
    post_json(app, terminal_request(), body).await
}

/// The questions that a page hears of which looks with this body.
async fn waiting_for(app: &Router, token: &str, look: Value) -> Vec<Value> {
    let waiting = admin_post("/api/home/cli-mint/waiting", token);
    let (status, body) = post_json(app, waiting, look).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let told: Value = serde_json::from_str(&body).unwrap();
    told["requests"].as_array().unwrap().clone()
}

/// The sentence that Home's page shows for this request.
async fn sentence_of(app: &Router, token: &str, request_id: &str) -> String {
    let look = json!({"schema": WAITING_SCHEMA, "shows_changes": true});
    let waiting = waiting_for(app, token, look).await;
    let asked = waiting.iter().find(|row| row["request_id"] == request_id);
    asked.unwrap()["summary"].as_str().unwrap().to_string()
}

fn asked_id(body: &str) -> String {
    let asked: Value = serde_json::from_str(body).unwrap();
    asked["request_id"].as_str().unwrap().to_string()
}

/// The same for a terminal that asks for this one change.
#[cfg(all(unix, feature = "passphrase-unlock"))]
pub(super) async fn approved_change_at(
    app: &Router,
    token: &str,
    count: u32,
    change: Value,
) -> String {
    let asked = register_change(app, change).await;
    assert_eq!(asked.0, StatusCode::OK, "{}", asked.1);
    let shown = sentence_of(app, token, &asked_id(&asked.1)).await;
    approved_after(app, token, count, asked, Some(&shown)).await
}

async fn approved_after(
    app: &Router,
    token: &str,
    count: u32,
    (status, body): (StatusCode, String),
    shown: Option<&str>,
) -> String {
    assert_eq!(status, StatusCode::OK, "{body}");
    let request_id = asked_id(&body);
    let (status, body) = begin_shown(app, token, &request_id, shown).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let challenge = serde_json::from_str::<Value>(&body).unwrap()["options"]["publicKey"]
        ["challenge"]
        .as_str()
        .unwrap()
        .to_string();
    let response = assertion_at(&challenge, true, count);
    let (status, body) = approve(app, token, &request_id, response).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    request_id
}

fn token_life(token: &str) -> (u64, u64) {
    let payload = decode_home_launch_token_payload_for_test(token);
    (
        payload["iat"].as_u64().unwrap(),
        payload["exp"].as_u64().unwrap(),
    )
}

pub(super) fn grant_text(body: &str) -> String {
    serde_json::from_str::<Value>(body).unwrap()["grant"]
        .as_str()
        .unwrap()
        .to_string()
}

fn signature_calls(dir: &std::path::Path) -> u64 {
    super::super::gateway_home_token::home_launch_signature_calls_for_test(dir)
}

#[cfg(unix)]
#[tokio::test]
async fn exported_grant_refuses_environment_mint() {
    let _lock = super::home_system::HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let _terminal = EnvGuard::set(crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV, "1");
    let _principal = EnvGuard::set(HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV, &owner.principal_id);
    let _session = EnvGuard::set(HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV, &owner.session_id);
    let _proof = EnvGuard::set(
        HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
        &owner.proof_binding_id,
    );
    let _grant = EnvGuard::set(HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV, &owner.grant_id);
    let error = issue_gateway_owned_home_cli_launch_grant(dir.path())
        .expect_err("environment is not a mint");
    assert_eq!(
        error.to_string(),
        "exported home cli grant requires a fresh passkey approval"
    );
}

#[tokio::test]
async fn request_stores_the_secret_hash_only() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let (status, body) = register(&app, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parsed: Value = serde_json::from_str(&body).unwrap();
    let request_id = parsed["request_id"].as_str().unwrap();
    let record = record_text(request_id);
    let hash = hex::encode(Sha256::digest(SECRET.as_bytes()));
    assert!(
        record.contains(OPERATION)
            && record.contains(&hash)
            && !record.contains(SECRET)
            && !body.contains(SECRET)
    );
    assert!(!dir.path().join("home-cli-mint").exists());
}

#[tokio::test]
async fn request_refuses_a_short_secret() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let (status, body) = register(&app, "shortkey").await;
    assert_eq!(
        body,
        "cli mint requester secret is not a 43 to 128 character base64url value"
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[cfg(unix)]
#[tokio::test]
async fn begin_refuses_a_guest() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let app = app(dir.path());
    let (registered, body) = register(&app, SECRET).await;
    assert_eq!(registered, StatusCode::OK, "{body}");
    let request_id = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = begin(&app, &guest.home_token, &request_id).await;
    assert_eq!(body, "admin passkey required");
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[cfg(unix)]
#[tokio::test]
async fn begin_refuses_an_agent_home_token() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let token = agent_home_token(dir.path());
    let app = app(dir.path());
    let (registered, body) = register(&app, SECRET).await;
    assert_eq!(registered, StatusCode::OK, "{body}");
    let request_id = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = begin(&app, &token, &request_id).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, "Gateway request requires an admitted host and caller");
}

#[cfg(unix)]
#[tokio::test]
async fn approve_refuses_a_different_owner_session() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let other = passkey_authority(dir.path());
    let app = app(dir.path());
    let (registered, body) = register(&app, SECRET).await;
    assert_eq!(registered, StatusCode::OK, "{body}");
    let request_id = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = begin(&app, &owner.home_token, &request_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = approve(&app, &other.home_token, &request_id, dummy_assertion()).await;
    assert_eq!(body, "cli mint owner session mismatch");
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[cfg(unix)]
#[tokio::test]
async fn bad_signature_does_not_approve() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let (registered, body) = register(&app, SECRET).await;
    assert_eq!(registered, StatusCode::OK, "{body}");
    let request_id = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = begin(&app, &owner.home_token, &request_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let challenge = serde_json::from_str::<Value>(&body).unwrap()["options"]["publicKey"]
        ["challenge"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = approve(
        &app,
        &owner.home_token,
        &request_id,
        assertion(&challenge, false),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("Signature verification failed"), "{body}");
    let record: Value = serde_json::from_str(&record_text(&request_id)).unwrap();
    assert_eq!(record["state"], "refused");
}

#[cfg(unix)]
#[tokio::test]
async fn fresh_assertion_approves_without_a_launch_grant() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let (registered, body) = register(&app, SECRET).await;
    assert_eq!(registered, StatusCode::OK, "{body}");
    let request_id = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = begin(&app, &owner.home_token, &request_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let challenge = serde_json::from_str::<Value>(&body).unwrap()["options"]["publicKey"]
        ["challenge"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = approve(
        &app,
        &owner.home_token,
        &request_id,
        assertion(&challenge, true),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["status"], "approved");
    let record = record_text(&request_id);
    assert!(!body.contains(LAUNCH_TOKEN) && !record.contains(LAUNCH_TOKEN));
}

/// The mint and the part of it that waits in the terminal.
fn mint_source() -> String {
    let api = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/api");
    ["gateway_home_cli_mint.rs", "gateway_home_cli_mint_wait.rs"]
        .map(|file| std::fs::read_to_string(api.join(file)).unwrap())
        .concat()
}

#[test]
fn cli_mint_source_calls_the_existing_signer_once() {
    let source = mint_source();
    assert_eq!(source.matches("issue_home_launch_token_at(").count(), 1);
    let hash_fn = source
        .split_once("fn secret_hash_matches")
        .expect("secret hash compare")
        .1
        .split_once("\nstruct ")
        .expect("secret hash compare ends")
        .0;
    assert!(
        hash_fn.contains(".ct_eq("),
        "secret hash compare is not constant time"
    );
    assert!(
        !hash_fn.contains("!="),
        "secret hash compare uses a variable-time operator"
    );
    assert!(!source.contains("issue_home_cli_launch_grant"));
    assert!(!source.contains("issue_home_projection_launch_token"));
    assert!(!source.contains("issue_home_launch_token_with_context"));
    assert!(!source.contains("issue_home_launch_token_for_"));
    assert!(!source.contains("issue_local_runtime_home_launch_token"));
}

/// The rule at the top of this file, for the next test too.
#[test]
fn every_test_with_an_owner_is_for_unix() {
    let owners = [
        ["software_", "owner("],
        ["software_", "person("],
        ["passkey_", "authority"],
    ]
    .map(|name| name.concat());
    // A checkout on Windows may end its lines with CRLF.
    let windows = include_str!("cli_mint.rs")
        .replace("\r\n", "\n")
        .replace('\n', "\r\n");
    let source = windows.replace("\r\n", "\n");
    let (mut kept, mut without) = (0, Vec::<&str>::new());
    for item in source.split("\n}\n") {
        let is = |start: &str| item.lines().any(|line| line.starts_with(start));
        if !(is("#[test") || is("#[tokio::test")) || !owners.iter().any(|name| item.contains(name))
        {
            continue;
        }
        if is("#[cfg(unix)]") {
            kept += 1;
        } else {
            without.extend(item.lines().find(|line| line.contains("fn ")));
        }
    }
    assert!(without.is_empty(), "write #[cfg(unix)] over {without:?}");
    assert!(kept > 30, "this test no longer finds the others: {kept}");
}

#[cfg(unix)]
#[tokio::test]
async fn second_approve_is_already_decided() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let (registered, body) = register(&app, SECRET).await;
    assert_eq!(registered, StatusCode::OK, "{body}");
    let request_id = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = begin(&app, &owner.home_token, &request_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let challenge = serde_json::from_str::<Value>(&body).unwrap()["options"]["publicKey"]
        ["challenge"]
        .as_str()
        .unwrap()
        .to_string();
    let response = assertion(&challenge, true);
    let (status, body) = approve(&app, &owner.home_token, &request_id, response.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = approve(&app, &owner.home_token, &request_id, response).await;
    assert_eq!(body, "cli mint request is already decided");
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[cfg(unix)]
#[tokio::test]
async fn begin_refuses_an_expired_request() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let (registered, body) = register(&app, SECRET).await;
    assert_eq!(registered, StatusCode::OK, "{body}");
    let request_id = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    super::super::gateway_home_cli_mint::cli_mint_expire_for_test(&request_id);
    let (status, body) = begin(&app, &owner.home_token, &request_id).await;
    assert_eq!(body, "cli mint request expired");
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn request_refuses_a_null_origin() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let request = Request::builder()
        .method("POST")
        .uri("/api/home/cli-mint/request")
        .header(HOST, "localhost:61180")
        .header("origin", "null");
    let (status, body) = post_json(
        &app,
        request,
        json!({
            "schema": REQUEST_SCHEMA,
            "requester_secret": SECRET,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

/// A terminal says nothing about a page, and Home's own page names Home. What
/// comes from any other page puts no question on the owner's screen and gets no
/// answer, whichever way the browser says so.
#[cfg(unix)]
#[tokio::test]
async fn a_page_of_another_site_asks_the_owner_nothing() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let ask = json!({"schema": REQUEST_SCHEMA, "requester_secret": SECRET});
    let claim = json!({
        "schema": CLAIM_SCHEMA, "request_id": "0".repeat(32), "requester_secret": SECRET,
    });
    // A session of the owner changes nothing here.
    for session in [None, Some(owner.home_token.as_str())] {
        for from in [
            ("referer", "https://a.example/"),
            ("referer", "http://localhost:61181/"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-site", "same-site"),
        ] {
            for (request, body) in [(terminal_request(), &ask), (terminal_claim(), &claim)] {
                let mut request = request.header(from.0, from.1);
                if let Some(token) = session {
                    request = request.header("x-elastos-home-token", token);
                }
                let (status, text) = post_json(&app, request, body.clone()).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{from:?}: {text}");
            }
        }
    }
    let waiting = async || {
        let request = admin_post("/api/home/cli-mint/waiting", &owner.home_token);
        let (_, text) = post_json(&app, request, json!({"schema": WAITING_SCHEMA})).await;
        let list: Value = serde_json::from_str(&text).unwrap();
        list["requests"].as_array().unwrap().len()
    };
    assert_eq!(waiting().await, 0);
    let own = ("referer", "http://localhost:61180/home/");
    for request in [terminal_request(), terminal_request().header(own.0, own.1)] {
        let (status, text) = post_json(&app, request, ask.clone()).await;
        assert_eq!(status, StatusCode::OK, "{text}");
    }
    assert_eq!(waiting().await, 2);
}

/// Home puts a question on its owner's screen only for a program on this
/// computer, and hands the answer only to such a program.
#[cfg(unix)]
#[tokio::test]
async fn only_a_program_on_this_computer_asks_the_owner() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    // The owner gave this Home an address of its own.
    std::fs::write(
        dir.path().join("config.toml"),
        "gateway_allowed_hosts = [\"home.example.com\"]\n",
    )
    .unwrap();
    let app = gateway_router(test_state(dir.path()));
    let key = ed25519_dalek::SigningKey::from_bytes(&[41; 32]).verifying_key();
    let did = crate::crypto::encode_did_key(&key).unwrap();
    let id = "0".repeat(32);
    let calls = [
        (
            "/api/home/cli-mint/request",
            json!({"schema": REQUEST_SCHEMA, "requester_secret": SECRET}),
        ),
        (
            "/api/home/publisher-trust/request",
            json!({"requester_secret": SECRET, "did": did, "app_name": "Notes"}),
        ),
        (
            "/api/home/cli-mint/claim",
            json!({"schema": CLAIM_SCHEMA, "request_id": id, "requester_secret": SECRET}),
        ),
        (
            "/api/home/publisher-trust/claim",
            json!({"request_id": id, "requester_secret": SECRET}),
        ),
    ];
    let waiting = async || {
        let mut found = 0;
        for (path, body) in [
            (
                "/api/home/cli-mint/waiting",
                json!({"schema": WAITING_SCHEMA}),
            ),
            ("/api/home/publisher-trust/waiting", json!({})),
        ] {
            let request = admin_post(path, &owner.home_token);
            let (status, body) = post_json(&app, request, body).await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            let body: Value = serde_json::from_str(&body).unwrap();
            found += body["requests"].as_array().unwrap().len();
        }
        found
    };
    let public = ("host", "home.example.com");
    let here = ("host", "localhost:61180");
    type Sent<'a> = &'a [(&'a str, &'a str)];
    let elsewhere: [(Option<&str>, Sent); 7] = [
        (Some("203.0.113.7"), &[here]),
        (Some("203.0.113.7"), &[public]),
        // A server on this computer passes calls on to Home.
        (Some("127.0.0.1"), &[public]),
        (
            Some("127.0.0.1"),
            &[here, ("x-forwarded-for", "203.0.113.7")],
        ),
        (
            Some("127.0.0.1"),
            &[public, ("referer", "http://localhost:61180/")],
        ),
        // A session of the owner does not make another computer this one.
        (
            Some("203.0.113.7"),
            &[
                here,
                ("origin", ORIGIN),
                ("x-elastos-home-token", owner.home_token.as_str()),
            ],
        ),
        (None, &[here]),
    ];
    let send = async |path: &str, body: &Value, peer: Option<&str>, headers: &[(&str, &str)]| {
        let mut request = Request::builder().method("POST").uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if let Some(peer) = peer {
            request = request.extension(sender(peer));
        }
        post_json(&app, request, body.clone()).await
    };
    for (path, body) in &calls {
        for (peer, headers) in elsewhere {
            let (status, text) = send(path, body, peer, headers).await;
            assert_eq!(
                (status, text.as_str()),
                (
                    StatusCode::FORBIDDEN,
                    "Ask for this on the computer that runs Home."
                ),
                "{path} {peer:?} {headers:?}"
            );
        }
    }
    assert_eq!(waiting().await, 0, "nothing reached the owner's screen");
    // The same calls from this computer, over each form of its own address.
    for peer in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
        for (path, body) in &calls[..2] {
            let (status, text) = send(path, body, Some(peer), &[here]).await;
            assert_eq!(status, StatusCode::OK, "{path} {peer}: {text}");
        }
        for (path, body) in &calls[2..] {
            let (_, text) = send(path, body, Some(peer), &[here]).await;
            assert!(
                text.contains("is not waiting for approval") || text.contains("unavailable"),
                "{path} {peer}: {text}"
            );
        }
    }
    // One question for each terminal, and one for the publisher.
    assert_eq!(waiting().await, 4);
}

#[tokio::test]
async fn request_refuses_past_capacity() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    for index in 0..32 {
        let (status, body) = register(&app, SECRET).await;
        assert_eq!(status, StatusCode::OK, "{index} {body}");
    }
    let (status, body) = register(&app, SECRET).await;
    assert!(status == StatusCode::TOO_MANY_REQUESTS && body.contains("capacity"));
}

#[cfg(unix)]
#[tokio::test]
async fn approve_before_begin_is_not_waiting() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let (registered, body) = register(&app, SECRET).await;
    assert_eq!(registered, StatusCode::OK, "{body}");
    let request_id = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = approve(&app, &owner.home_token, &request_id, dummy_assertion()).await;
    assert_eq!(body, "cli mint request is not waiting for approval");
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[cfg(unix)]
#[tokio::test]
async fn second_begin_is_already_waiting() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let (registered, body) = register(&app, SECRET).await;
    assert_eq!(registered, StatusCode::OK, "{body}");
    let request_id = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = begin(&app, &owner.home_token, &request_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = begin(&app, &owner.home_token, &request_id).await;
    assert_eq!(body, "cli mint request is already waiting for approval");
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[cfg(unix)]
#[tokio::test]
async fn disk_record_cannot_make_a_request_approved() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let (status, body) = register(&app, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let request_id = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let root = dir.path().join("home-cli-mint");
    assert!(!root.exists(), "cli mint state must not be a directory");
    let now = crate::auth::now_ts();
    let forged_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let record = |id: &str| {
        json!({
            "schema": "elastos.home.cli-mint.record/v1",
            "request_id": id,
            "secret_sha256": hex::encode(Sha256::digest(SECRET.as_bytes())),
            "operation": OPERATION,
            "created_at": now,
            "expires_at": now.saturating_add(120),
            "principal_id": owner.principal_id,
            "session_id": owner.session_id,
            "proof_binding_id": owner.proof_binding_id,
            "grant_id": owner.grant_id,
            "ceremony_id": "cli-mint:forged",
            "state": "approved",
        })
    };
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join(format!("{request_id}.json")),
        serde_json::to_vec(&record(&request_id)).unwrap(),
    )
    .unwrap();
    std::fs::write(
        root.join(format!("{forged_id}.json")),
        serde_json::to_vec(&record(forged_id)).unwrap(),
    )
    .unwrap();
    let stored: Value = serde_json::from_str(&record_text(&request_id)).unwrap();
    assert_eq!(stored["state"], "pending");
    let (status, body) = begin(&app, &owner.home_token, &request_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let stored: Value = serde_json::from_str(&record_text(&request_id)).unwrap();
    assert_eq!(stored["state"], "begun");
    let (status, body) = begin(&app, &owner.home_token, forged_id).await;
    assert_eq!(body, "cli mint request is not waiting for approval");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = claim(&app, forged_id, SECRET).await;
    assert_eq!(body, "cli mint request is not waiting for approval");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!body.contains(LAUNCH_TOKEN));
}

#[cfg(unix)]
#[tokio::test]
async fn request_refuses_a_capsule_token_with_a_null_origin() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let token = issue_home_launch_token(dir.path(), "assistant").unwrap();
    let request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri("/api/home/cli-mint/request")
        .header("x-elastos-home-token", token);
    let (status, body) = post_json(
        &app,
        request,
        json!({
            "schema": REQUEST_SCHEMA,
            "requester_secret": SECRET,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "cli mint request origin is refused");
    assert!(!dir.path().join("home-cli-mint").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn claim_after_approve_returns_a_grant_that_verifies() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let before = signature_calls(dir.path());
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(signature_calls(dir.path()), before + 1);
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["status"], "delivered");
    assert!(!body.contains(SECRET));
    let grant = grant_text(&body);
    let verified = require_carried_home_launch_token(dir.path(), &grant, &["home-cli"]).unwrap();
    assert_eq!(verified.launch_context.selected_resource, "home-launch");
    assert_eq!(verified.launch_context.executable_actor, "home-cli");
    assert_eq!(verified.context.principal_id(), owner.principal_id.as_str());
    let (iat, exp) = token_life(&grant);
    assert_eq!(verified.expires_at, exp);
    assert!(
        exp > iat && exp - iat <= EXPORT_TTL_SECS,
        "grant lifetime {} seconds",
        exp - iat
    );
    let record = record_text(&request_id);
    assert!(record.contains("delivered") && !record.contains(SECRET) && !record.contains(&grant));
    assert!(!dir.path().join("home-cli-mint").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn second_claim_fails() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let before = signature_calls(dir.path());
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(body, "cli mint grant was already delivered");
    assert_eq!(signature_calls(dir.path()), before);
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[cfg(unix)]
#[tokio::test]
async fn claim_refuses_a_wrong_secret() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let before = signature_calls(dir.path());
    let (status, body) = claim(&app, &request_id, WRONG_SECRET).await;
    assert_eq!(body, "cli mint requester secret does not match");
    assert_eq!(signature_calls(dir.path()), before);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let record: Value = serde_json::from_str(&record_text(&request_id)).unwrap();
    assert_eq!(record["state"], "approved");
}

#[cfg(unix)]
#[tokio::test]
async fn claim_refuses_a_mismatched_session() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    rewrite_record(&request_id, "session_id", "auth:mismatched-session");
    let before = signature_calls(dir.path());
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, "cli mint owner session mismatch");
    assert_eq!(
        signature_calls(dir.path()),
        before,
        "signer ran before the bound session match"
    );
    let record: Value = serde_json::from_str(&record_text(&request_id)).unwrap();
    assert_eq!(record["state"], "approved");
}

#[cfg(unix)]
#[tokio::test]
async fn claim_before_approve_fails() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    rewrite_record(&request_id, "state", "pending");
    let before = signature_calls(dir.path());
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(body, "cli mint request is not approved");
    assert_eq!(signature_calls(dir.path()), before);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (registered, body) = register(&app, SECRET).await;
    assert_eq!(registered, StatusCode::OK, "{body}");
    let pending = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = claim(&app, &pending, SECRET).await;
    assert_eq!(body, "cli mint request is not approved");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = begin(&app, &owner.home_token, &pending).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = claim(&app, &pending, SECRET).await;
    assert_eq!(body, "cli mint request is not approved");
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[cfg(unix)]
#[tokio::test]
async fn grant_older_than_five_minutes_fails_the_existing_expiry_check() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let _skew = super::super::gateway_home_cli_mint::set_cli_mint_signature_skew_for_test(
        dir.path(),
        -((EXPORT_TTL_SECS + 1) as i64),
    );
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let grant = grant_text(&body);
    let (iat, exp) = token_life(&grant);
    assert!(exp > iat && exp - iat <= EXPORT_TTL_SECS);
    assert!(crate::auth::now_ts().saturating_sub(iat) > EXPORT_TTL_SECS);
    let error = require_carried_home_launch_token(dir.path(), &grant, &["home-cli"])
        .expect_err("a grant older than 5 minutes is expired");
    assert_eq!(error.to_string(), "home launch token expired");
}

#[cfg(unix)]
#[tokio::test]
async fn cancel_then_claim_fails() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let before = signature_calls(dir.path());
    let (status, body) = cancel(&app, &owner.home_token, &request_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["status"], "cancelled");
    assert!(!body.contains(LAUNCH_TOKEN));
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(body, "cli mint request was cancelled");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(signature_calls(dir.path()), before);
    let record = record_text(&request_id);
    assert!(record.contains("cancelled") && !record.contains(LAUNCH_TOKEN));
}

#[cfg(unix)]
#[tokio::test]
async fn claim_refuses_an_expired_request() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    super::super::gateway_home_cli_mint::cli_mint_expire_for_test(&request_id);
    let before = signature_calls(dir.path());
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(body, "cli mint request expired");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(signature_calls(dir.path()), before);
    let record: Value = serde_json::from_str(&record_text(&request_id)).unwrap();
    assert_eq!(record["state"], "approved");
}

#[cfg(unix)]
#[tokio::test]
async fn claim_refuses_a_mismatched_principal_proof_or_grant() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let other = passkey_authority(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let saved: Value = serde_json::from_str(&record_text(&request_id)).unwrap();
    let replacements = [
        (
            "principal_id",
            other.principal_id.as_str(),
            saved["principal_id"].as_str().unwrap(),
        ),
        (
            "proof_binding_id",
            other.proof_binding_id.as_str(),
            saved["proof_binding_id"].as_str().unwrap(),
        ),
        (
            "grant_id",
            other.grant_id.as_str(),
            saved["grant_id"].as_str().unwrap(),
        ),
    ];
    for (field, value, original) in replacements {
        rewrite_record(&request_id, field, value);
        let before = signature_calls(dir.path());
        let (status, body) = claim(&app, &request_id, SECRET).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{field} {body}");
        assert_eq!(body, "cli mint owner session mismatch", "{field}");
        assert_eq!(signature_calls(dir.path()), before, "{field}");
        let record: Value = serde_json::from_str(&record_text(&request_id)).unwrap();
        assert_eq!(record["state"], "approved", "{field}");
        rewrite_record(&request_id, field, original);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn claim_checks_the_secret_before_the_state() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let (status, body) = register(&app, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let pending = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = claim(&app, &pending, WRONG_SECRET).await;
    assert_eq!(body, "cli mint requester secret does not match");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    super::super::gateway_home_cli_mint::cli_mint_expire_for_test(&pending);
    let (status, body) = claim(&app, &pending, WRONG_SECRET).await;
    assert_eq!(body, "cli mint requester secret does not match");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let request_id = approved_request(&app, &owner.home_token).await;
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let before = signature_calls(dir.path());
    let (status, body) = claim(&app, &request_id, WRONG_SECRET).await;
    assert_eq!(body, "cli mint requester secret does not match");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(signature_calls(dir.path()), before);
}

#[cfg(unix)]
#[tokio::test]
async fn cancel_by_another_admin_session_is_refused() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let other = passkey_authority(dir.path());
    let app = app(dir.path());
    let approved = approved_request(&app, &owner.home_token).await;
    let before = signature_calls(dir.path());
    let (status, body) = cancel(&app, &other.home_token, &approved).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "cli mint owner session mismatch");
    assert_eq!(signature_calls(dir.path()), before);
    let record: Value = serde_json::from_str(&record_text(&approved)).unwrap();
    assert_eq!(record["state"], "approved");
    let (status, body) = register(&app, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let begun = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = begin(&app, &owner.home_token, &begun).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = cancel(&app, &other.home_token, &begun).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "cli mint owner session mismatch");
    let record: Value = serde_json::from_str(&record_text(&begun)).unwrap();
    assert_eq!(record["state"], "begun");
}

#[cfg(unix)]
#[tokio::test]
async fn claim_refuses_a_null_origin_with_a_launch_token() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let token = issue_home_launch_token(dir.path(), "assistant").unwrap();
    let before = signature_calls(dir.path());
    let request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri("/api/home/cli-mint/claim")
        .header("x-elastos-home-token", token);
    let (status, body) = post_json(
        &app,
        request,
        json!({
            "schema": CLAIM_SCHEMA,
            "request_id": request_id,
            "requester_secret": SECRET,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "cli mint request origin is refused");
    assert_eq!(signature_calls(dir.path()), before);
    let record: Value = serde_json::from_str(&record_text(&request_id)).unwrap();
    assert_eq!(record["state"], "approved");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_concurrent_claims_sign_once() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let before = signature_calls(dir.path());
    let _overlap = super::super::gateway_home_cli_mint::arm_cli_mint_overlap_for_test(&request_id);
    let app_left = app.clone();
    let app_right = app.clone();
    let id_left = request_id.clone();
    let id_right = request_id.clone();
    let mut left = tokio::spawn(async move { claim(&app_left, &id_left, SECRET).await });
    let mut right = tokio::spawn(async move { claim(&app_right, &id_right, SECRET).await });
    let started = std::time::Instant::now();
    loop {
        let arrived = super::super::gateway_home_cli_mint::cli_mint_overlap_arrived_for_test();
        assert!(arrived < 2, "two claims reached the signer");
        if arrived == 1 || started.elapsed() > std::time::Duration::from_secs(5) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        super::super::gateway_home_cli_mint::cli_mint_overlap_arrived_for_test(),
        1,
        "one claim should be waiting at the signer"
    );
    let (which, loser) = tokio::select! {
        result = &mut left => ("left", result.expect("left claim")),
        result = &mut right => ("right", result.expect("right claim")),
        _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {
            panic!("the second claim did not finish while the first waited at the signer");
        }
    };
    assert_eq!(
        super::super::gateway_home_cli_mint::cli_mint_overlap_arrived_for_test(),
        1,
        "two claims reached the signer"
    );
    assert_ne!(loser.0, StatusCode::OK, "{}", loser.1);
    assert!(!loser.1.contains(LAUNCH_TOKEN), "{}", loser.1);
    super::super::gateway_home_cli_mint::release_cli_mint_overlap_for_test();
    let winner = if which == "left" {
        right.await.expect("winning claim")
    } else {
        left.await.expect("winning claim")
    };
    assert_eq!(winner.0, StatusCode::OK, "{}", winner.1);
    assert_eq!(signature_calls(dir.path()), before + 1);
    let record: Value = serde_json::from_str(&record_text(&request_id)).unwrap();
    assert_eq!(record["state"], "delivered");
}

const WAITING_SCHEMA: &str = "elastos.home.cli-mint.waiting/v1";

fn production_without_cfg_test(source: &str) -> String {
    let mut kept = String::new();
    let mut rest = source;
    while let Some(start) = rest.find("#[cfg(test)]") {
        kept.push_str(&rest[..start]);
        let after = &rest[start + "#[cfg(test)]".len()..];
        let trimmed = after.trim_start();
        let skipped = after.len() - trimmed.len();
        rest = &after[skipped + cfg_test_item_end(trimmed)..];
    }
    kept.push_str(rest);
    kept
}

fn cfg_test_item_end(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut depth = 0i32;
    let mut saw_brace = false;
    while index < bytes.len() {
        match bytes[index] {
            b'{' => {
                depth += 1;
                saw_brace = true;
                index += 1;
            }
            b'}' => {
                depth -= 1;
                index += 1;
                if depth == 0 && saw_brace {
                    return index;
                }
            }
            b';' if depth == 0 && !saw_brace => return index + 1,
            b'"' => {
                index += 1;
                while index < bytes.len() && bytes[index] != b'"' {
                    if bytes[index] == b'\\' {
                        index = index.saturating_add(2);
                    } else {
                        index += 1;
                    }
                }
                index = index.saturating_add(1);
            }
            _ => index += 1,
        }
    }
    bytes.len()
}

fn command_text(
    result: Result<String, super::super::gateway_home_cli_mint::CliMintWaitError>,
) -> (String, String, i32) {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = super::super::gateway_home_cli_mint::write_cli_launch_token_command(
        result,
        &mut stdout,
        &mut stderr,
    );
    (
        String::from_utf8(stdout).unwrap(),
        String::from_utf8(stderr).unwrap(),
        code,
    )
}

async fn serve_app(data_dir: &std::path::Path) -> (Router, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // The test router admits localhost:61180. A real client also sends the
    // listen host, so that authority has to be admitted before the router loads.
    std::fs::write(
        data_dir.join("config.toml"),
        format!("gateway_allowed_hosts = [\"127.0.0.1:{}\"]\n", addr.port()),
    )
    .unwrap();
    let router = app(data_dir);
    let served = router.clone();
    tokio::spawn(async move {
        axum::serve(listener, served).await.unwrap();
    });
    (router, format!("http://{addr}"))
}

async fn raw_exchange(
    app: &Router,
    request: axum::http::request::Builder,
    body: Option<&str>,
) -> (StatusCode, String) {
    let request = match body {
        Some(body) => request.body(Body::from(body.to_string())).unwrap(),
        None => request.body(Body::empty()).unwrap(),
    };
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

fn headless(uri: &str, token: &str) -> axum::http::request::Builder {
    Request::builder()
        .method("POST")
        .uri(uri)
        .header(HOST, "localhost:61180")
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
}

async fn approve_id(app: &Router, token: &str, request_id: &str) {
    let (status, body) = begin(app, token, request_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let challenge = serde_json::from_str::<Value>(&body).unwrap()["options"]["publicKey"]
        ["challenge"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = approve(app, token, request_id, assertion(&challenge, true)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[test]
fn lock_owner_tracking_stays_out_of_production() {
    let source = mint_source();
    let production = production_without_cfg_test(&source);
    assert!(
        !production.contains("TABLE_OWNER"),
        "lock-owner tracking is in the production build"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn claim_reads_the_principal_root_once() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let before = super::super::gateway_home_cli_mint::principal_root_reads_for_test();
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        super::super::gateway_home_cli_mint::principal_root_reads_for_test(),
        before + 1,
        "the claim resolved the principal root more than once"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refused_cancel_keeps_another_claims_hold() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let other = passkey_authority(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let before = signature_calls(dir.path());
    let _pause =
        super::super::gateway_home_cli_mint::arm_cli_mint_checking_pause_for_test(&request_id);
    let app_claim = app.clone();
    let id_claim = request_id.clone();
    let claimer = tokio::spawn(async move { claim(&app_claim, &id_claim, SECRET).await });
    let started = std::time::Instant::now();
    loop {
        if super::super::gateway_home_cli_mint::cli_mint_checking_pause_arrived_for_test() == 1
            || started.elapsed() > std::time::Duration::from_secs(5)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        super::super::gateway_home_cli_mint::cli_mint_checking_pause_arrived_for_test(),
        1,
        "the claim did not reach its hold"
    );
    let hold = super::super::gateway_home_cli_mint::cli_mint_claim_hold_for_test(&request_id);
    assert!(hold.is_some(), "the claim did not keep a hold");
    super::super::gateway_home_cli_mint::drop_foreign_claim_ticket_for_test(&request_id);
    assert_eq!(
        super::super::gateway_home_cli_mint::cli_mint_claim_hold_for_test(&request_id),
        hold,
        "a claim cleanup removed another claim's hold"
    );
    let (status, body) = cancel(&app, &other.home_token, &request_id).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "cli mint owner session mismatch");
    assert_eq!(
        super::super::gateway_home_cli_mint::cli_mint_claim_hold_for_test(&request_id),
        hold,
        "a refused cancel cleared the in-flight hold"
    );
    let record: Value = serde_json::from_str(&record_text(&request_id)).unwrap();
    assert_eq!(record["state"], "approved");
    super::super::gateway_home_cli_mint::release_cli_mint_checking_pause_for_test();
    let (status, body) = claimer.await.expect("parked claim");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(signature_calls(dir.path()), before + 1);
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(body, "cli mint grant was already delivered");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(signature_calls(dir.path()), before + 1);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_during_commit_still_delivers_when_the_signer_succeeds() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let before = signature_calls(dir.path());
    let _overlap = super::super::gateway_home_cli_mint::arm_cli_mint_overlap_for_test(&request_id);
    let app_claim = app.clone();
    let id_claim = request_id.clone();
    let claimer = tokio::spawn(async move { claim(&app_claim, &id_claim, SECRET).await });
    let started = std::time::Instant::now();
    loop {
        if super::super::gateway_home_cli_mint::cli_mint_overlap_arrived_for_test() == 1
            || started.elapsed() > std::time::Duration::from_secs(5)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        super::super::gateway_home_cli_mint::cli_mint_overlap_arrived_for_test(),
        1
    );
    let (status, body) = cancel(&app, &owner.home_token, &request_id).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body, "cli mint request is already decided");
    super::super::gateway_home_cli_mint::release_cli_mint_overlap_for_test();
    let (status, body) = claimer.await.expect("committed claim");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(signature_calls(dir.path()), before + 1);
    let record: Value = serde_json::from_str(&record_text(&request_id)).unwrap();
    assert_eq!(record["state"], "delivered");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_during_commit_is_kept_when_the_signer_fails() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let before = signature_calls(dir.path());
    let _overlap = super::super::gateway_home_cli_mint::arm_cli_mint_overlap_for_test(&request_id);
    let app_claim = app.clone();
    let id_claim = request_id.clone();
    let claimer = tokio::spawn(async move { claim(&app_claim, &id_claim, SECRET).await });
    let started = std::time::Instant::now();
    loop {
        if super::super::gateway_home_cli_mint::cli_mint_overlap_arrived_for_test() == 1
            || started.elapsed() > std::time::Duration::from_secs(5)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        super::super::gateway_home_cli_mint::cli_mint_overlap_arrived_for_test(),
        1
    );
    let (status, body) = cancel(&app, &owner.home_token, &request_id).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body, "cli mint request is already decided");
    let _fail = super::super::gateway_home_cli_mint::fail_next_cli_mint_signature_for_test();
    super::super::gateway_home_cli_mint::release_cli_mint_overlap_for_test();
    let (status, body) = claimer.await.expect("signer failure");
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(LAUNCH_TOKEN), "{body}");
    assert_eq!(signature_calls(dir.path()), before);
    let record: Value = serde_json::from_str(&record_text(&request_id)).unwrap();
    assert_eq!(record["state"], "cancelled");
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(body, "cli mint request was cancelled");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(signature_calls(dir.path()), before);
}

/// Home's page hears of a waiting request through its events, so it need not ask again and again. A guest, whom
/// nobody asks, hears nothing of it.
#[cfg(unix)]
#[tokio::test]
async fn the_events_of_an_admin_tell_that_a_request_waits() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let app = app(dir.path());
    let look = |token: String, cursor: String| {
        let app = app.clone();
        async move {
            let request = test_browser_request("localhost:61180", ORIGIN)
                .uri(format!("/api/apps/home/events?wait_ms=0&cursor={cursor}"))
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap();
            let answer = app.oneshot(request).await.unwrap();
            assert_eq!(answer.status(), StatusCode::OK);
            let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await;
            let body: Value = serde_json::from_slice(&body.unwrap()).unwrap();
            let told = body["events"].as_array().unwrap().iter();
            let told = told.filter(|event| event["kind"] == "home.prompts.changed");
            (told.count(), body["cursor"].as_str().unwrap().to_string())
        }
    };
    let (_, owner_saw) = look(owner.home_token.clone(), String::new()).await;
    let (_, guest_saw) = look(guest.home_token.clone(), String::new()).await;
    let (status, body) = register(&app, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let request_id = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (told, owner_saw) = look(owner.home_token.clone(), owner_saw).await;
    assert_eq!(told, 1, "the request came");
    assert_eq!(look(guest.home_token.clone(), guest_saw).await.0, 0);
    let (told, owner_saw) = look(owner.home_token.clone(), owner_saw).await;
    assert_eq!(told, 0, "the same request is told once");
    let (status, body) = cancel(&app, &owner.home_token, &request_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(look(owner.home_token, owner_saw).await.0, 1, "it is gone");
}

#[cfg(unix)]
#[tokio::test]
async fn waiting_list_names_a_pending_request_without_the_secret() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let app = app(dir.path());
    let (status, body) = register(&app, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let request_id = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = post_json(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/home/cli-mint/waiting")
            .header(HOST, "localhost:61180"),
        json!({ "schema": WAITING_SCHEMA }),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(SECRET), "{body}");
    let (status, body) = post_json(
        &app,
        admin_post("/api/home/cli-mint/waiting", &guest.home_token),
        json!({ "schema": WAITING_SCHEMA }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "admin passkey required");
    let (status, body) = post_json(
        &app,
        admin_post("/api/home/cli-mint/waiting", &owner.home_token),
        json!({ "schema": WAITING_SCHEMA }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(SECRET), "{body}");
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["schema"], "elastos.home.cli-mint.waiting.result/v1");
    let requests = parsed["requests"].as_array().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["request_id"], request_id);
    assert_eq!(requests[0]["status"], "pending");
    assert_eq!(requests[0]["operation"], OPERATION);
    assert!(requests[0].get("requester_secret").is_none());
    assert!(requests[0].get("secret_sha256").is_none());
    let (status, body) = begin(&app, &owner.home_token, &request_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = post_json(
        &app,
        admin_post("/api/home/cli-mint/waiting", &owner.home_token),
        json!({ "schema": WAITING_SCHEMA }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert!(parsed["requests"].as_array().unwrap().is_empty());
}

/// A page from before an update is still open. It shows each terminal as one
/// that starts apps, so it hears nothing of a question that it cannot show, and
/// its yes counts for none. The page that shows the sentence can answer.
#[cfg(unix)]
#[tokio::test]
async fn a_page_answers_only_the_question_that_it_shows() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let token = software_owner(dir.path()).home_token;
    let app = app(dir.path());
    let (status, body) = register(&app, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let starts_apps = asked_id(&body);
    let (status, body) = register_change(&app, json!({"keys": "replace_passphrase"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let passphrase = asked_id(&body);

    let before = waiting_for(&app, &token, json!({"schema": WAITING_SCHEMA})).await;
    assert_eq!(before.len(), 1, "{before:?}");
    assert_eq!(before[0]["request_id"], starts_apps);
    let sentence = sentence_of(&app, &token, &passphrase).await;
    let lock = "Lock Home and stop its running apps.";
    assert!(sentence != lock);
    for (request, shown) in [
        (&passphrase, None),
        (&passphrase, Some("")),
        (&passphrase, Some(lock)),
        (&starts_apps, Some(&*sentence)),
    ] {
        let (status, body) = begin_shown(&app, &token, request, shown).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{shown:?}: {body}");
        assert_eq!(
            body,
            "cli mint request asks for something that this page does not show"
        );
        // The question waits as before, for a page that shows it.
        let record: Value = serde_json::from_str(&record_text(request)).unwrap();
        assert_eq!(record["state"], "pending", "{shown:?}");
    }
    let (status, body) = begin_shown(&app, &token, &passphrase, Some(&sentence)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = begin(&app, &token, &starts_apps).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// Home looks at its key file before the passkey counts. What it cannot read
/// uses up no yes, and the same answer is good when the file is right again.
#[cfg(unix)]
#[tokio::test]
async fn a_key_file_that_home_cannot_use_uses_up_no_yes() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let token = software_owner(dir.path()).home_token;
    let app = app(dir.path());
    let (status, body) = register_change(&app, json!({"keys": "replace_passphrase"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let request = asked_id(&body);
    let sentence = sentence_of(&app, &token, &request).await;
    let (status, body) = begin_shown(&app, &token, &request, Some(&sentence)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let begun: Value = serde_json::from_str(&body).unwrap();
    let challenge = begun["options"]["publicKey"]["challenge"].as_str().unwrap();
    let yes = assertion(challenge, true);

    let keys = dir
        .path()
        .join("ElastOS/System/Auth/recovery-archive.key.enc");
    std::fs::create_dir_all(keys.parent().unwrap()).unwrap();
    let mut file = crate::auth_state_files::open_new_secret_file(&keys).unwrap();
    std::io::Write::write_all(&mut file, &[b' '; 8193]).unwrap();
    let (status, body) = approve(&app, &token, &request, yes.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body, "the wrapped key file is too large");
    let record: Value = serde_json::from_str(&record_text(&request)).unwrap();
    assert_eq!(record["state"], "begun");
    std::fs::remove_file(&keys).unwrap();
    let (status, body) = approve(&app, &token, &request, yes).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[cfg(unix)]
#[tokio::test]
async fn command_prints_one_grant_after_approval() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let (app, url) = serve_app(dir.path()).await;
    let token = owner.home_token.clone();
    let approver = app.clone();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let seen_for_wait = seen.clone();
    let mut notice = Vec::new();
    let result = super::super::gateway_home_cli_mint::request_and_wait_observed_for_test(
        &url,
        std::time::Duration::from_millis(20),
        std::time::Duration::from_secs(5),
        &mut notice,
        move |request_id| {
            *seen_for_wait.lock().unwrap() = request_id.clone();
            let approver = approver.clone();
            let token = token.clone();
            async move {
                approve_id(&approver, &token, &request_id).await;
            }
        },
    )
    .await;
    let request_id = seen.lock().unwrap().clone();
    let code = super::super::gateway_home_cli_mint::terminal_request_code(&request_id)
        .expect("request code");
    let notice = String::from_utf8(notice).unwrap();
    assert_eq!(notice, format!("Approve terminal request {code} in Home\n"));
    assert_eq!(code, home_terminal_request_code(&request_id));
    assert!(!notice.contains(&request_id), "{notice}");
    assert!(code.chars().count() >= 8, "{code}");
    let (stdout, stderr, exit) = command_text(result);
    assert_eq!(exit, 0, "{stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    let grant = stdout.trim_end().to_string();
    assert_eq!(stdout, format!("{grant}\n"));
    assert_eq!(stdout.lines().count(), 1);
    let verified = require_carried_home_launch_token(dir.path(), &grant, &["home-cli"]).unwrap();
    assert_eq!(verified.launch_context.selected_resource, "home-launch");
    assert_eq!(verified.launch_context.executable_actor, "home-cli");
    let (issued, expires) = token_life(&grant);
    assert!(expires > issued && expires - issued <= EXPORT_TTL_SECS);
    let records = super::super::gateway_home_cli_mint::cli_mint_records_json_for_test();
    assert!(
        records
            .iter()
            .any(|record| record.contains("\"delivered\"")),
        "{records:?}"
    );
    assert!(records.iter().all(|record| !record.contains(&grant)));
}

/// Nobody has answered at the first look, nor at the next ones. The terminal goes on waiting.
#[cfg(unix)]
#[tokio::test]
async fn command_waits_until_the_owner_answers() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let (app, url) = serve_app(dir.path()).await;
    let token = owner.home_token.clone();
    let result =
        super::super::gateway_home_cli_mint::request_and_wait_for_exported_home_cli_grant_for_test(
            &url,
            std::time::Duration::from_millis(20),
            move |request_id| async move {
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    approve_id(&app, &token, &request_id).await;
                });
            },
        )
        .await;
    let (stdout, stderr, code) = command_text(result);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout.lines().count(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn command_timeout_prints_no_grant() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let _owner = software_owner(dir.path());
    let (_app, url) = serve_app(dir.path()).await;
    let result =
        super::super::gateway_home_cli_mint::request_and_wait_for_exported_home_cli_grant_for_test(
            &url,
            std::time::Duration::from_millis(20),
            |request_id| async move {
                super::super::gateway_home_cli_mint::cli_mint_expire_for_test(&request_id);
            },
        )
        .await;
    let (stdout, stderr, code) = command_text(result);
    assert!(stdout.is_empty(), "{stdout}");
    assert_eq!(stderr, "cli mint request timed out\n");
    assert_eq!(code, 1);
    assert!(!stderr.contains(LAUNCH_TOKEN));
}

#[cfg(unix)]
#[tokio::test]
async fn command_cancel_prints_no_grant() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let (app, url) = serve_app(dir.path()).await;
    let token = owner.home_token.clone();
    let canceller = app.clone();
    let result =
        super::super::gateway_home_cli_mint::request_and_wait_for_exported_home_cli_grant_for_test(
            &url,
            std::time::Duration::from_millis(20),
            move |request_id| {
                let canceller = canceller.clone();
                let token = token.clone();
                async move {
                    let (status, body) = cancel(&canceller, &token, &request_id).await;
                    assert_eq!(status, StatusCode::OK, "{body}");
                }
            },
        )
        .await;
    let (stdout, stderr, code) = command_text(result);
    assert!(stdout.is_empty(), "{stdout}");
    assert_eq!(stderr, "cli mint request was cancelled\n");
    assert_eq!(code, 1);
    assert!(!stderr.contains(LAUNCH_TOKEN));
}

#[cfg(unix)]
#[tokio::test]
async fn command_mismatch_prints_no_grant() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let (app, url) = serve_app(dir.path()).await;
    let token = owner.home_token.clone();
    let approver = app.clone();
    let result =
        super::super::gateway_home_cli_mint::request_and_wait_for_exported_home_cli_grant_for_test(
            &url,
            std::time::Duration::from_millis(20),
            move |request_id| {
                let approver = approver.clone();
                let token = token.clone();
                async move {
                    approve_id(&approver, &token, &request_id).await;
                    rewrite_record(&request_id, "session_id", "auth:mismatched-session");
                }
            },
        )
        .await;
    let (stdout, stderr, code) = command_text(result);
    assert!(stdout.is_empty(), "{stdout}");
    assert_eq!(stderr, "cli mint request mismatch\n");
    assert_eq!(code, 1);
    assert!(!stderr.contains(LAUNCH_TOKEN));
}

#[cfg(unix)]
#[tokio::test]
async fn short_grant_reaches_only_the_two_headless_routes() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let grant = grant_text(&body);
    let (status, body) = raw_exchange(
        &app,
        headless("/api/apps/home/launch", &grant),
        Some(r#"{"target":""}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("invalid Home target"), "{body}");
    let (status, body) = raw_exchange(
        &app,
        headless("/api/home/launch/content", &grant),
        Some(r#"{"cid":"bafy-good"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    for path in [
        "/api/apps/home/summary",
        "/api/apps/home/state",
        "/api/apps/home/appearance/preferences",
        "/api/apps/home/shared-content/get",
    ] {
        let (status, body) = raw_exchange(
            &app,
            Request::builder()
                .uri(path)
                .header(HOST, "localhost:61180")
                .header("x-elastos-home-token", grant.as_str()),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path} {body}");
    }
    let new = r#"{"passphrase":"test Home passphrase"}"#;
    let no_kit = r#"{"passphrase":"test Home passphrase","without_recovery_kit":true}"#;
    let forgotten = r#"{"forgotten":true,"new_passphrase":"test Home passphrase"}"#;
    for (door, body) in [
        ("lock", "{}"),
        ("later", "{}"),
        ("unlock", new),
        ("wrap-keys", no_kit),
        ("change-passphrase", forgotten),
        ("key-store", "{}"),
        ("key-store/turn-on", new),
        ("key-store/turn-off", new),
        ("key-store/unlock", "{}"),
        ("stay-locked", "{}"),
        ("open-by-itself", "{}"),
    ] {
        let path = format!("/api/auth/home/{door}");
        let (status, body) = raw_exchange(&app, headless(&path, &grant), Some(body)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path} {body}");
    }
    let (status, body) = raw_exchange(
        &app,
        test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri("/api/apps/home/launch")
            .header("x-elastos-home-token", grant.as_str())
            .header(CONTENT_TYPE, "application/json"),
        Some("{}"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let mut headers = HeaderMap::new();
    headers.insert("x-elastos-home-token", grant.parse().unwrap());
    let error =
        gateway_home_system::require_home_active_shell_wallet_authority(dir.path(), &headers)
            .expect_err("wallet authority refuses the short grant");
    assert_eq!(error.to_string(), "home_cli_launch_grant_scope_mismatch");
    crate::auth::revoke_session_grant(dir.path(), &owner.session_id, crate::auth::now_ts())
        .unwrap();
    let inactive = require_carried_home_launch_token(dir.path(), &grant, &["home-cli"])
        .expect_err("revocation refuses the grant");
    assert_eq!(
        inactive.to_string(),
        "home launch token auth session is not active"
    );
    let (status, body) = raw_exchange(
        &app,
        headless("/api/apps/home/launch", &grant),
        Some(r#"{"target":"people"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("home_page_only"), "{body}");
}

#[cfg(unix)]
#[tokio::test]
async fn short_grant_is_refused_by_a_headless_route_after_five_minutes() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let request_id = approved_request(&app, &owner.home_token).await;
    let _skew = super::super::gateway_home_cli_mint::set_cli_mint_signature_skew_for_test(
        dir.path(),
        -((EXPORT_TTL_SECS + 1) as i64),
    );
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let grant = grant_text(&body);
    let expired = require_carried_home_launch_token(dir.path(), &grant, &["home-cli"])
        .expect_err("a grant older than 5 minutes is expired");
    assert_eq!(expired.to_string(), "home launch token expired");
    let (status, body) = raw_exchange(
        &app,
        headless("/api/apps/home/launch", &grant),
        Some(r#"{"target":""}"#),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(!body.contains("invalid Home target"), "{body}");
}

#[tokio::test]
async fn cli_mint_api_url_reads_the_loopback_home() {
    let _lock = super::home_system::HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runtime-coords.json");
    let _env = EnvGuard::set("ELASTOS_RUNTIME_COORDS_FILE", path.to_str().unwrap());
    let missing = super::super::gateway_home_cli_mint::cli_mint_api_url(dir.path())
        .expect_err("missing coords");
    assert_eq!(
        missing.to_string(),
        "Home is not running. Start Home, then request the terminal grant again."
    );
    std::fs::write(
        &path,
        serde_json::to_vec(&json!({
            "api_url": "http://example.com:9",
            "attach_secret": "secret",
            "pid": 1
        }))
        .unwrap(),
    )
    .unwrap();
    let mismatch =
        super::super::gateway_home_cli_mint::cli_mint_api_url(dir.path()).expect_err("remote home");
    assert_eq!(mismatch.to_string(), "cli mint request mismatch");
    std::fs::write(
        &path,
        serde_json::to_vec(&json!({
            "api_url": "http://127.0.0.1:9",
            "attach_secret": "secret",
            "pid": 1
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        super::super::gateway_home_cli_mint::cli_mint_api_url(dir.path()).unwrap(),
        "http://127.0.0.1:9"
    );
}

fn home_terminal_request_code(request_id: &str) -> String {
    use elastos_common::test_process::TestCommand as _;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let script = r#"
globalThis.document = {
  body: { dataset: {} },
  querySelector() { return null; },
  getElementById() { return null; },
  createElement() { return { dataset: {}, style: {}, classList: { add() {}, remove() {} } }; },
};
globalThis.location = new URL("http://127.0.0.1/home/");
globalThis.window = {
  location: globalThis.location,
  sessionStorage: { getItem() { return null; }, setItem() {}, removeItem() {} },
  matchMedia() { return { matches: false }; },
  setTimeout, clearTimeout,
  setInterval() { return 1; },
  clearInterval() {},
  addEventListener() {},
};
const mod = await import("./capsules/home/browser/shell-auth.js");
process.stdout.write(mod.terminalRequestCode(process.env.REQUEST_ID));
"#;
    let output = std::process::Command::new("node")
        .current_dir(root)
        .env("REQUEST_ID", request_id)
        .arg("--input-type=module")
        .arg("-e")
        .arg(script)
        .test_output()
        .expect("node");
    assert!(
        output.status.success(),
        "node: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[cfg(unix)]
#[test]
fn terminal_request_code_matches_home() {
    let request_id = "0123456789abcdef0123456789abcdef";
    let code = super::super::gateway_home_cli_mint::terminal_request_code(request_id)
        .expect("request code");
    assert_eq!(code, home_terminal_request_code(request_id));
    assert_eq!(code, "0123-4567");
    assert!(code.chars().count() >= 8);
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[derive(Clone)]
struct ClaimStub {
    request_id: String,
    expires_at: u64,
    claim_request_id: String,
    grant: String,
    /// Hang this many claim attempts, then deliver. `usize::MAX` hangs every claim.
    hang_first: usize,
    /// The claims that hang have taken the grant, as in Home.
    taken: bool,
    claims: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

async fn stub_request(
    axum::extract::State(stub): axum::extract::State<ClaimStub>,
    axum::Json(_body): axum::Json<Value>,
) -> axum::Json<Value> {
    axum::Json(json!({
        "schema": "elastos.home.cli-mint.request.result/v1",
        "request_id": stub.request_id,
        "expires_at": stub.expires_at,
        "status": "pending",
    }))
}

async fn stub_claim(
    axum::extract::State(stub): axum::extract::State<ClaimStub>,
) -> axum::response::Response {
    let seen = stub
        .claims
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    if seen < stub.hang_first {
        std::future::pending::<()>().await;
    }
    if stub.taken {
        let taken = "cli mint grant was already delivered";
        return (StatusCode::BAD_REQUEST, taken).into_response();
    }
    axum::Json(json!({
        "schema": "elastos.home.cli-mint.claim.result/v1",
        "request_id": stub.claim_request_id,
        "status": "delivered",
        "grant": stub.grant,
    }))
    .into_response()
}

async fn serve_claim_stub(stub: ClaimStub) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = axum::Router::new()
        .route(
            "/api/home/cli-mint/request",
            axum::routing::post(stub_request),
        )
        .route("/api/home/cli-mint/claim", axum::routing::post(stub_claim))
        .with_state(stub);
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    wait_until_accepts(addr).await;
    format!("http://{addr}")
}

async fn wait_until_accepts(addr: std::net::SocketAddr) {
    let started = std::time::Instant::now();
    loop {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return;
        }
        if started.elapsed() > std::time::Duration::from_secs(2) {
            panic!("stub server did not accept connections");
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn command_refusal_reaches_the_terminal() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let _owner = software_owner(dir.path());
    let (_app, url) = serve_app(dir.path()).await;
    let started = std::time::Instant::now();
    let waited = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        super::super::gateway_home_cli_mint::request_and_wait_for_exported_home_cli_grant_for_test(
            &url,
            std::time::Duration::from_millis(20),
            |request_id| async move {
                super::super::gateway_home_cli_mint::cli_mint_rewrite_for_test(
                    &request_id,
                    "state",
                    "refused",
                );
            },
        ),
    )
    .await
    .expect("a refused approval kept the terminal waiting");
    assert!(started.elapsed() < std::time::Duration::from_secs(3));
    let (stdout, stderr, code) = command_text(waited);
    assert!(stdout.is_empty(), "{stdout}");
    assert_eq!(stderr, "cli mint request was refused\n");
    assert_eq!(code, 1);
    assert!(!stderr.contains("timed out"), "{stderr}");
}

#[cfg(unix)]
#[tokio::test]
async fn claim_after_a_bad_passkey_is_refused() {
    let _mint = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = software_owner(dir.path());
    let app = app(dir.path());
    let (registered, body) = register(&app, SECRET).await;
    assert_eq!(registered, StatusCode::OK, "{body}");
    let request_id = serde_json::from_str::<Value>(&body).unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = begin(&app, &owner.home_token, &request_id).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let challenge = serde_json::from_str::<Value>(&body).unwrap()["options"]["publicKey"]
        ["challenge"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = approve(
        &app,
        &owner.home_token,
        &request_id,
        assertion(&challenge, false),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "{body}");
    let (status, body) = claim(&app, &request_id, SECRET).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body, "cli mint request was refused");
    assert!(!body.contains(LAUNCH_TOKEN), "{body}");
}

#[tokio::test]
async fn command_lost_reply_does_not_ask_for_another_approval() {
    let request_id = "0123456789abcdef0123456789abcdef".to_string();
    let claims = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let url = serve_claim_stub(ClaimStub {
        request_id: request_id.clone(),
        expires_at: unix_now() + 6,
        claim_request_id: request_id.clone(),
        grant: "granttoken".to_string(),
        hang_first: usize::MAX,
        taken: false,
        claims: claims.clone(),
    })
    .await;
    let mut notice = Vec::new();
    let result = super::super::gateway_home_cli_mint::request_and_wait_observed_for_test(
        &url,
        std::time::Duration::from_millis(30),
        std::time::Duration::from_millis(200),
        &mut notice,
        |_| async {},
    )
    .await;
    assert!(
        claims.load(std::sync::atomic::Ordering::SeqCst) >= 2,
        "a transport timeout ended the wait on the first claim"
    );
    let (stdout, stderr, code) = command_text(result);
    assert!(stdout.is_empty(), "{stdout}");
    assert_eq!(
        stderr,
        "Home did not answer the terminal. A grant may already have been delivered. Do not approve again.\n"
    );
    assert!(!stderr.contains("Home is not running"), "{stderr}");
    assert!(
        !stderr
            .to_ascii_lowercase()
            .contains("request the terminal grant again"),
        "{stderr}"
    );
    assert_eq!(code, 1);
    let notice = String::from_utf8(notice).unwrap();
    assert_eq!(notice, "Approve terminal request 0123-4567 in Home\n");
}

#[tokio::test]
async fn command_says_that_the_answer_with_the_grant_was_lost() {
    let lost = "Home did not answer the terminal. A grant may already have been delivered. Do not approve again.\n";
    // Nothing was lost on the way here, so somebody else took it.
    for (hang_first, says) in [(1, lost), (0, "cli mint request mismatch\n")] {
        let request_id = "0123456789abcdef0123456789abcdef".to_string();
        let url = serve_claim_stub(ClaimStub {
            request_id: request_id.clone(),
            expires_at: unix_now() + 10,
            claim_request_id: request_id,
            grant: "granttoken".to_string(),
            hang_first,
            taken: true,
            claims: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        })
        .await;
        let result = super::super::gateway_home_cli_mint::request_and_wait_observed_for_test(
            &url,
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(200),
            &mut Vec::new(),
            |_| async {},
        )
        .await;
        let (stdout, stderr, code) = command_text(result);
        assert_eq!((stdout.as_str(), stderr.as_str(), code), ("", says, 1));
    }
}

#[tokio::test]
async fn command_retries_a_lost_claim_and_prints_one_grant() {
    let request_id = "0123456789abcdef0123456789abcdef".to_string();
    let url = serve_claim_stub(ClaimStub {
        request_id: request_id.clone(),
        expires_at: unix_now() + 10,
        claim_request_id: request_id,
        grant: "granttoken".to_string(),
        hang_first: 1,
        taken: false,
        claims: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    })
    .await;
    let mut notice = Vec::new();
    let result = super::super::gateway_home_cli_mint::request_and_wait_observed_for_test(
        &url,
        std::time::Duration::from_millis(20),
        std::time::Duration::from_millis(200),
        &mut notice,
        |_| async {},
    )
    .await;
    let (stdout, stderr, code) = command_text(result);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "granttoken\n");
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(
        String::from_utf8(notice).unwrap(),
        "Approve terminal request 0123-4567 in Home\n"
    );
}

#[tokio::test]
async fn command_rejects_a_claim_for_a_different_request() {
    let request_id = "0123456789abcdef0123456789abcdef".to_string();
    let url = serve_claim_stub(ClaimStub {
        request_id: request_id.clone(),
        expires_at: unix_now() + 10,
        claim_request_id: "ffffffffffffffffffffffffffffffff".to_string(),
        grant: "granttoken".to_string(),
        hang_first: 0,
        taken: false,
        claims: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
    })
    .await;
    let mut notice = Vec::new();
    let result = super::super::gateway_home_cli_mint::request_and_wait_observed_for_test(
        &url,
        std::time::Duration::from_millis(20),
        std::time::Duration::from_secs(1),
        &mut notice,
        |_| async {},
    )
    .await;
    let (stdout, stderr, code) = command_text(result);
    assert!(stdout.is_empty(), "{stdout}");
    assert_eq!(stderr, "cli mint request mismatch\n");
    assert!(!stderr.contains("granttoken"), "{stderr}");
    assert_eq!(code, 1);
}

#[cfg(unix)]
#[tokio::test]
async fn command_names_home_when_nothing_is_listening() {
    let mut notice = Vec::new();
    let result = super::super::gateway_home_cli_mint::request_and_wait_observed_for_test(
        // No test and no connection is ever given port 1.
        "http://127.0.0.1:1",
        std::time::Duration::from_millis(20),
        std::time::Duration::from_millis(200),
        &mut notice,
        |_| async {},
    )
    .await;
    let (stdout, stderr, code) = command_text(result);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(notice.is_empty(), "{notice:?}");
    assert_eq!(
        stderr,
        "Home is not running. Start Home, then request the terminal grant again.\n"
    );
    assert_eq!(code, 1);
}

#[tokio::test]
async fn command_unanswered_registration_asks_again_without_blaming_a_stopped_home() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            if let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    drop(socket);
                });
            }
        }
    });
    wait_until_accepts(addr).await;
    let mut notice = Vec::new();
    let result = super::super::gateway_home_cli_mint::request_and_wait_observed_for_test(
        &format!("http://{addr}"),
        std::time::Duration::from_millis(20),
        std::time::Duration::from_millis(200),
        &mut notice,
        |_| async {},
    )
    .await;
    let (stdout, stderr, code) = command_text(result);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(notice.is_empty(), "{notice:?}");
    assert_eq!(
        stderr,
        "Home did not answer. Request the terminal grant again.\n"
    );
    assert!(!stderr.contains("Home is not running"), "{stderr}");
    assert_eq!(code, 1);
}

/// A terminal grant for an app change works for that change only, and only
/// while it lives. No other terminal grant can install or remove an app.
#[cfg(unix)]
#[tokio::test]
async fn an_app_change_grant_covers_exactly_one_approved_change() {
    let _guard = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let token = software_owner(dir.path()).home_token;
    let app = app(dir.path());
    let change = json!({"publisher_did":"did:key:zNotes", "app_name":"notes", "install_number":0});
    let request = async |change: Option<&Value>| {
        let mut body = json!({"schema": REQUEST_SCHEMA, "requester_secret": SECRET});
        if let Some(change) = change {
            body["change"] = json!({"remove": change});
        }
        let (status, body) = post_json(&app, terminal_request(), body).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let parsed = serde_json::from_str::<Value>(&body).unwrap();
        parsed["request_id"].as_str().unwrap().to_string()
    };
    let question = "Remove notes and keep its saved data.";
    let approve_and_claim = async |id: &str, count: u32, shown: Option<&str>| {
        let (status, body) = begin_shown(&app, &token, id, shown).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let begun = serde_json::from_str::<Value>(&body).unwrap();
        let challenge = begun["options"]["publicKey"]["challenge"].as_str().unwrap();
        let (status, body) = approve(&app, &token, id, assertion_at(challenge, true, count)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = claim(&app, id, SECRET).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        grant_text(&body)
    };
    let send = async |path: &str, grant: &str, body: Value| {
        let request = terminal_request()
            .uri(path)
            .header("x-elastos-home-token", grant);
        post_json(&app, request, body).await.0
    };
    let remove = "/api/home/apps/remove";

    // Not approved yet: the owner reads what it is, and there is no grant.
    let id = request(Some(&change)).await;
    let waiting = json!({"schema": WAITING_SCHEMA, "shows_changes": true});
    let (_, body) = post_json(
        &app,
        admin_post("/api/home/cli-mint/waiting", &token),
        waiting,
    )
    .await;
    assert!(body.contains(question), "{body}");
    let (status, body) = claim(&app, &id, SECRET).await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert_eq!(
        send(remove, "", change.clone()).await,
        StatusCode::FORBIDDEN
    );

    // Approved: this change passes the owner check. The app is not installed.
    let grant = approve_and_claim(&id, 1, Some(question)).await;
    assert_eq!(
        send(remove, &grant, change.clone()).await,
        StatusCode::NOT_FOUND
    );
    // Another change is refused, and so is everything a terminal grant can do.
    for (field, value) in [
        ("publisher_did", json!("did:key:zOther")),
        ("app_name", json!("tasks")),
        ("install_number", json!(1)),
    ] {
        let mut other = change.clone();
        other[field] = value;
        assert_eq!(
            send(remove, &grant, other).await,
            StatusCode::FORBIDDEN,
            "{field}"
        );
    }
    let cid = json!({"cid": "bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy"});
    for (path, body) in [
        ("/api/home/apps/install", cid.clone()),
        ("/api/apps/home/launch/resident", cid),
        ("/api/auth/home/lock", json!({})),
        ("/api/browser/session/request", json!({})),
        (
            "/api/home/cli-mint/waiting",
            json!({"schema": "elastos.home.cli-mint.waiting/v1"}),
        ),
    ] {
        let status = send(path, &grant, body).await;
        assert!(status.is_client_error(), "{path} {status}");
    }

    // The general terminal grant did not grow.
    let general = approve_and_claim(&request(None).await, 2, None).await;
    assert_eq!(
        send(remove, &general, change.clone()).await,
        StatusCode::FORBIDDEN
    );

    // The same grant, signed more than five minutes ago.
    let skew =
        super::super::gateway_home_cli_mint::set_cli_mint_signature_skew_for_test(dir.path(), -400);
    let id = request(Some(&change)).await;
    let old = approve_and_claim(&id, 3, Some(question)).await;
    drop(skew);
    assert_eq!(send(remove, &old, change).await, StatusCode::FORBIDDEN);
}

/// The owner removes one service from a terminal and keeps the others.
#[cfg(unix)]
#[tokio::test]
async fn a_terminal_removes_exactly_the_service_its_owner_approved_for_removal() {
    use crate::bundle_admission::tests::CID_A as UPDATE;
    use crate::provider_install::{self as install, Grant, InstallRequest};
    const OTHER: &str = "bafybeihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";
    let _guard = mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let token = software_owner(dir.path()).home_token;
    let app = app(dir.path());
    let files = |cid: &str| {
        let cid = cid.parse().unwrap();
        let slot = crate::bundle_admission::bundle_slot(dir.path(), &cid);
        let signature = crate::bundle_admission::bundle_signature_path(dir.path(), &cid);
        [slot, signature]
    };
    for (cid, scheme) in [(TEST_CIDV1, "example"), (OTHER, "other")] {
        let request = InstallRequest {
            bundle_cid: cid.into(),
            publisher_did: "did:key:publisher".into(),
            scheme: scheme.into(),
            operations: vec!["get".into()],
            asks: vec![],
            rights: vec![],
        };
        let grant = Grant {
            request,
            granted_by_principal_id: "owner".into(),
            proof_binding_id: "proof".into(),
            granted_at: 1,
            signed_approval: None,
        };
        install::with_store(dir.path(), true, |store| {
            store.grants.insert(cid.into(), grant);
            Ok(((), true))
        })
        .unwrap();
        let [slot, signature] = files(cid);
        std::fs::create_dir_all(&slot).unwrap();
        std::fs::write(slot.join("capsule.json"), b"{}").unwrap();
        std::fs::write(signature, b"{}").unwrap();
    }
    let saved = dir.path().join("provider-data-0/note");
    std::fs::create_dir_all(saved.parent().unwrap()).unwrap();
    std::fs::write(&saved, b"saved").unwrap();
    let approved = || {
        let list = |store: &mut install::Store| Ok((store.grants.keys().cloned().collect(), false));
        install::with_store::<Vec<String>>(dir.path(), false, list).unwrap()
    };
    let request = async |change: Option<Value>| {
        let mut body = json!({"schema": REQUEST_SCHEMA, "requester_secret": SECRET});
        if let Some(change) = change {
            body["change"] = change;
        }
        post_json(&app, terminal_request(), body).await
    };
    let approve_and_claim = async |body: &str, count: u32, shown: Option<&str>| {
        let asked = serde_json::from_str::<Value>(body).unwrap();
        let id = asked["request_id"].as_str().unwrap();
        let (status, body) = begin_shown(&app, &token, id, shown).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let begun = serde_json::from_str::<Value>(&body).unwrap();
        let challenge = begun["options"]["publicKey"]["challenge"].as_str().unwrap();
        let (status, body) = approve(&app, &token, id, assertion_at(challenge, true, count)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = claim(&app, id, SECRET).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        grant_text(&body)
    };
    let send = async |path: &str, grant: &str, body: Value| {
        let request = terminal_request()
            .uri(path)
            .header("x-elastos-home-token", grant);
        post_json(&app, request, body).await
    };
    let remove = "/api/home/provider-bundles/uninstall";
    let removal = |cid: &str| json!({"remove_service_bundle": {"cid": cid}});

    // The owner reads what it is. A service that nobody approved is no question.
    let unknown = "bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy";
    let (status, body) = request(Some(removal(unknown))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("This service is not installed."), "{body}");
    // Nor is an update that waits in Inbox. The service it updates still runs.
    install::with_store(dir.path(), false, |store| {
        let mut update = store.grants[TEST_CIDV1].request.clone();
        update.bundle_cid = UPDATE.into();
        store.pending.insert(UPDATE.into(), update);
        store.replacements.insert(UPDATE.into(), TEST_CIDV1.into());
        Ok(((), true))
    })
    .unwrap();
    let (status, body) = request(Some(removal(UPDATE))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("This service is not installed."), "{body}");
    let (status, asked) = request(Some(removal(TEST_CIDV1))).await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    let (_, waiting) = post_json(
        &app,
        admin_post("/api/home/cli-mint/waiting", &token),
        json!({"schema": WAITING_SCHEMA, "shows_changes": true}),
    )
    .await;
    let question = "Remove the service example and keep its saved data.";
    assert!(waiting.contains(question), "{waiting}");

    // Neither no grant, nor the general one, nor this one for something else.
    let this = json!({"cid": TEST_CIDV1});
    let grant = approve_and_claim(&asked, 1, Some(question)).await;
    let (_, asked) = request(None).await;
    let general = approve_and_claim(&asked, 2, None).await;
    let app_change =
        json!({"publisher_did":"did:key:zNotes", "app_name":"notes", "install_number":0});
    for (path, grant, body) in [
        (remove, "", this.clone()),
        (remove, general.as_str(), this.clone()),
        (remove, grant.as_str(), json!({"cid": OTHER})),
        ("/api/home/apps/remove", grant.as_str(), app_change),
    ] {
        let (status, body) = send(path, grant, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path} {body}");
    }
    assert_eq!(approved().len(), 2);

    // The update takes over after the owner approved this removal.
    let take_over = |old: &str, new: &str| {
        install::with_store(dir.path(), false, |store| {
            let grant = store.grants.remove(old).unwrap();
            store.grants.insert(new.into(), grant);
            Ok(((), true))
        })
        .unwrap();
    };
    take_over(TEST_CIDV1, UPDATE);
    let (status, body) = send(remove, &grant, this.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let changed = "This service changed since this was asked. Nothing was removed.";
    assert!(body.contains(changed), "{body}");
    assert!(approved().contains(&UPDATE.to_string()));
    assert!(files(TEST_CIDV1).iter().all(|path| path.exists()));
    take_over(UPDATE, TEST_CIDV1);

    let (status, body) = send(remove, &grant, this).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("The service is removed."), "{body}");
    assert_eq!(approved(), [OTHER]);
    assert!(files(TEST_CIDV1).iter().all(|path| !path.exists()));
    assert!(files(OTHER).iter().all(|path| path.exists()));
    assert_eq!(std::fs::read(saved).unwrap(), b"saved");
}
