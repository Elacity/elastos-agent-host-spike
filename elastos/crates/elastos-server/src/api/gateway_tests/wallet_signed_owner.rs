//! An owner whose session came from a wallet. What takes a passkey session says
//! so; it never tells the owner that this Home belongs to somebody else.

use super::cli_mint::{admin_post, mint_test_guard, post_json, terminal_request};
use super::*;

const SIGN_IN: &str = "Sign in with your passkey to do this.";
const SECRET: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefg";

/// The same owner, with a session that a wallet opened instead of the passkey.
pub(super) fn wallet_session(
    data_dir: &std::path::Path,
    owner: &TestPasskeyAuthority,
) -> TestPasskeyAuthority {
    let now = crate::auth::now_ts();
    let passkey = crate::auth::load_active_session_grant(data_dir, &owner.session_id, now).unwrap();
    let grant = crate::auth::wallet_signin::tests::enabled_session_for_actor(data_dir, &passkey);
    assert_eq!(grant.principal_id, owner.principal_id);
    assert!(grant.proof_binding_id.starts_with("proof:signin-wallet:"));
    TestPasskeyAuthority {
        home_token: issue_home_launch_token_for_auth_grant(data_dir, HOME_CAPSULE_ID, &grant)
            .unwrap(),
        people_token: String::new(),
        system_token: String::new(),
        principal_id: grant.principal_id,
        proof_binding_id: grant.proof_binding_id,
        session_id: grant.session_id,
        grant_id: grant.grant_id,
    }
}

struct WalletSession {
    dir: tempfile::TempDir,
    owner: TestPasskeyAuthority,
}

impl WalletSession {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let owner = wallet_session(dir.path(), &passkey_authority(dir.path()));
        Self { dir, owner }
    }

    /// Home opened this app for the owner.
    fn token(&self, app: &str) -> String {
        projection_launch_token_for_authority_context(self.dir.path(), app, &self.owner)
    }
}

/// A page inside its frame, as Marketplace and System are.
async fn from_app(app: &Router, method: &str, path: &str, token: &str, body: Value) -> String {
    let call = test_browser_request("localhost:61180", "null")
        .method(method)
        .uri(path)
        .header("x-elastos-home-token", token);
    let (status, text) = post_json(app, call, body).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {text}");
    text
}

#[tokio::test]
async fn pages_tell_an_owner_with_a_wallet_session_to_use_the_passkey() {
    let session = WalletSession::new();
    let guest = passkey_authority_with_name_role(
        session.dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let app = gateway_router(test_state(session.dir.path()));
    let market = session.token(MARKETPLACE_CAPSULE_ID);
    let guest_market = app_token_for_authority(session.dir.path(), MARKETPLACE_CAPSULE_ID, &guest);
    for action in ["install", "remove"] {
        let path = format!("/api/apps/marketplace/capsules/{action}");
        let text = from_app(&app, "POST", &path, &market, json!({})).await;
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            body,
            json!({"code": "passkey_sign_in", "message": SIGN_IN}),
            "{path}"
        );
        let text = from_app(&app, "POST", &path, &guest_market, json!({})).await;
        assert_eq!(text, "admin passkey required", "a guest is no owner");
    }
    let system = session.token(SYSTEM_CAPSULE_ID);
    let off = json!({"enabled": false, "allowed_hosts": null});
    for (method, path, body) in [
        (
            "POST",
            "/api/apps/system/update-background",
            json!({"enabled": false}),
        ),
        (
            "POST",
            "/api/apps/system/community",
            json!({"joined": false}),
        ),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        ("GET", "/api/apps/system/www-policy", json!({})),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        ("POST", "/api/apps/system/www-policy", off),
    ] {
        let text = from_app(&app, method, path, &system, body.clone()).await;
        assert!(text.contains(SIGN_IN), "{path}: {text}");
        let text = from_app(&app, method, path, &guest.system_token, body).await;
        assert!(!text.contains(SIGN_IN), "{path}: {text}");
    }
}

#[tokio::test]
async fn home_tells_an_owner_with_a_wallet_session_that_a_question_waits() {
    let _mint = mint_test_guard().await;
    let session = WalletSession::new();
    let here = std::net::SocketAddr::from(([127, 0, 0, 1], 50_000));
    let app = gateway_router(test_state(session.dir.path()))
        .layer(Extension(axum::extract::ConnectInfo(here)));
    let home = session.owner.home_token.clone();
    let ask = async |path: &str, body: Value| {
        let (status, text) = post_json(&app, admin_post(path, &home), body).await;
        (
            status,
            serde_json::from_str::<Value>(&text).unwrap_or(json!(text)),
        )
    };
    let terminals = json!({"schema": "elastos.home.cli-mint.waiting/v1"});
    let lists = [
        ("/api/home/cli-mint/waiting", terminals),
        ("/api/home/publisher-trust/waiting", json!({})),
    ];
    for (path, body) in &lists {
        let (status, quiet) = ask(path, body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{path}: {quiet}");
        assert_eq!(quiet["requests"], json!([]), "{path}");
        assert!(quiet["sign_in"].is_null(), "nothing waits: {path}");
    }
    let key = ed25519_dalek::SigningKey::from_bytes(&[43; 32]).verifying_key();
    let did = crate::crypto::encode_did_key(&key).unwrap();
    let mut ids = Vec::new();
    for (path, body) in [
        (
            "/api/home/cli-mint/request",
            json!({"schema": "elastos.home.cli-mint.request/v1", "requester_secret": SECRET}),
        ),
        (
            "/api/home/publisher-trust/request",
            json!({"requester_secret": SECRET, "did": did, "app_name": "Notes"}),
        ),
    ] {
        let (status, text) = post_json(&app, terminal_request().uri(path), body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {text}");
        let asked: Value = serde_json::from_str(&text).unwrap();
        ids.push(asked["request_id"].as_str().unwrap().to_string());
    }
    for (path, body) in &lists {
        let (status, told) = ask(path, body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{path}: {told}");
        assert_eq!(told["sign_in"], SIGN_IN, "{path}");
        // It says that something waits, and not what.
        assert_eq!(told["requests"], json!([]), "{path}");
        for name in [&ids[0], &ids[1], &did] {
            assert!(!told.to_string().contains(name.as_str()), "{path}: {told}");
        }
    }
    // The answer itself takes a passkey session, also a No.
    for (path, body) in [
        (
            "/api/home/cli-mint/begin",
            json!({"schema": "elastos.home.cli-mint.begin/v1", "request_id": ids[0]}),
        ),
        (
            "/api/home/cli-mint/cancel",
            json!({"schema": "elastos.home.cli-mint.cancel/v1", "request_id": ids[0]}),
        ),
        (
            "/api/home/publisher-trust/approve",
            json!({"request_id": ids[1]}),
        ),
        (
            "/api/home/publisher-trust/cancel",
            json!({"request_id": ids[1]}),
        ),
        ("/api/home/publisher-trust/revoke", json!({"did": did})),
    ] {
        let (status, refused) = ask(path, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {refused}");
        assert!(refused.to_string().contains(SIGN_IN), "{path}: {refused}");
    }
}
