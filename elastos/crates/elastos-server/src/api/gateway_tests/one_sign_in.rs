//! Signing in as a person does it: a real passkey answer over Home's own routes,
//! in a browser that keeps the one session cookie it was last given.

use super::wallet_key_custody::TrackingWallet;
use super::wallet_migration::{home, phrase_body, register, router, wrap_home, PHRASE};
use super::wallet_signin::{install_real_approver, new_passkey_response, signed_assertion};
use axum::body::Body;
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tower::ServiceExt;

const OWNER: &str = "person:local:alice";
const SIGN_OUT: &str = "/api/auth/sessions/sign-out";
/// Answers only a signed-in person.
const PASSKEYS: &str = "/api/auth/passkeys";

/// Home's page in one browser: the cookie, and the token the page got with it.
struct Browser {
    app: axum::Router,
    cookie: String,
    token: String,
}

impl Browser {
    fn new(app: axum::Router) -> Self {
        let (cookie, token) = Default::default();
        Self { app, cookie, token }
    }

    async fn call(&mut self, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = super::test_browser_request("localhost:61180", "http://localhost:61180")
            .method(if body.is_some() { "POST" } else { "GET" })
            .uri(path)
            .header("cookie", &self.cookie)
            .header("content-type", "application/json")
            .extension(axum::extract::ConnectInfo(
                "127.0.0.1:49152".parse::<std::net::SocketAddr>().unwrap(),
            ));
        // The sign-in picture knows no session.
        let picture = ["/api/auth/passkey/", "/api/auth/wallet/signin/"];
        if !self.token.is_empty() && !picture.iter().any(|one| path.starts_with(one)) {
            request = request.header("x-elastos-home-token", &self.token);
        }
        let request = request
            .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let cookies = response.headers().get_all("set-cookie").iter();
        for cookie in cookies.map(|value| value.to_str().unwrap().split(';').next().unwrap()) {
            let (name, value) = cookie.split_once('=').unwrap();
            let kept = self.cookie.split("; ").filter(|had| {
                !had.is_empty() && had.split_once('=').is_some_and(|(had, _)| had != name)
            });
            let mut kept: Vec<_> = kept.map(str::to_owned).collect();
            if !value.is_empty() {
                kept.push(cookie.to_owned());
            }
            self.cookie = kept.join("; ");
        }
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let text = || json!(String::from_utf8_lossy(&bytes));
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or_else(|_| text()),
        )
    }

    async fn post(&mut self, path: &str, body: Value) -> Value {
        let (status, answer) = self.call(path, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        if let Some(token) = answer["home_token"].as_str() {
            self.token = token.to_owned();
        }
        answer
    }

    /// The session this browser has after signing in with that passkey.
    async fn sign_in(&mut self, credential: &str, count: u32) -> String {
        let begin = self
            .post("/api/auth/passkey/authenticate/begin", json!({}))
            .await;
        let challenge = &begin["options"]["publicKey"]["challenge"];
        let answer = json!({
            "ceremony_id": begin["ceremony_id"],
            "response": signed_assertion(challenge, credential, count),
        });
        let done = self
            .post("/api/auth/passkey/authenticate/complete", answer)
            .await;
        done["session_id"].as_str().unwrap().to_owned()
    }
}

fn unlocked(root: &Path) -> bool {
    crate::HomeKeyVault::is_unlocked(root)
}

fn active(root: &Path, session: &str) -> bool {
    crate::auth::is_auth_session_active(root, session, crate::auth::now_ts()).unwrap()
}

/// A Home with a passphrase whose owner signed in and opened it.
struct Opened {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    credential: String,
    browser: Browser,
    session: String,
    wallet: Arc<TrackingWallet>,
}

async fn opened() -> Opened {
    let (dir, root) = home();
    wrap_home(&root, PHRASE);
    let (_, credential) = install_real_approver(&root, OWNER, b"one-sign-in-owner");
    let (app, registry) = router(&root);
    let wallet = Arc::new(TrackingWallet {
        locked: true.into(),
    });
    register(&registry, wallet.clone()).await;
    let mut browser = Browser::new(app);
    // The first time the person closes the question for the passphrase.
    let locked = browser.sign_in(&credential, 1).await;
    let session = browser.sign_in(&credential, 2).await;
    assert!(locked != session && !unlocked(&root));
    let phrase = serde_json::from_str(&phrase_body()).unwrap();
    browser.post("/api/auth/home/unlock", phrase).await;
    assert!(unlocked(&root) && !wallet.locked.load(Ordering::SeqCst));
    Opened {
        _dir: dir,
        root,
        credential,
        browser,
        session,
        wallet,
    }
}

/// The owner signs in twice in one browser and then signs out: Home locks, and
/// nothing of the first session is left.
#[tokio::test]
async fn signing_in_again_leaves_one_session_and_sign_out_locks_home() {
    let mut home = opened().await;
    let mut before = Browser {
        app: home.browser.app.clone(),
        cookie: home.browser.cookie.clone(),
        token: home.browser.token.clone(),
    };
    let (status, body) = before.call(PASSKEYS, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let next = home.browser.sign_in(&home.credential, 3).await;
    assert_ne!(home.session, next);
    assert!(active(&home.root, &next));
    assert!(unlocked(&home.root), "the owner is still signed in");

    home.browser.post(SIGN_OUT, json!({})).await;
    assert!(
        !unlocked(&home.root),
        "Home locks when its last owner signs out"
    );
    assert!(home.wallet.locked.load(Ordering::SeqCst));
    let (status, body) = before.call(PASSKEYS, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // The apps of the person tell a sign-out from a removal by this row.
    let audit = crate::auth::load_auth_state(&home.root).unwrap().audit;
    for session in [&home.session, &next] {
        assert!(audit.iter().any(|row| {
            row.event_type == "auth.session.signed_out"
                && row.session_id.as_deref() == Some(session)
        }));
    }
}

/// Another browser of the same person keeps its own session.
#[tokio::test]
async fn signing_in_elsewhere_keeps_the_session_of_the_first_browser() {
    let mut home = opened().await;
    let mut other = Browser::new(home.browser.app.clone());
    let next = other.sign_in(&home.credential, 3).await;
    assert!(active(&home.root, &home.session) && active(&home.root, &next));
    other.post(SIGN_OUT, json!({})).await;
    assert!(
        unlocked(&home.root),
        "the owner is signed in at the first one"
    );
    let (status, body) = home.browser.call(PASSKEYS, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

/// A sign-in that Home refuses changes nothing for the person who is signed in.
#[tokio::test]
async fn a_refused_sign_in_keeps_the_session_the_browser_had() {
    let mut home = opened().await;
    let begin = "/api/auth/passkey/authenticate/begin";
    let begin = home.browser.post(begin, json!({})).await;
    let answer = json!({
        "ceremony_id": begin["ceremony_id"],
        "response": signed_assertion(&json!("AAAA"), &home.credential, 3),
    });
    let complete = "/api/auth/passkey/authenticate/complete";
    let (status, body) = home.browser.call(complete, Some(answer)).await;
    assert!(!status.is_success(), "{body}");
    assert!(active(&home.root, &home.session) && unlocked(&home.root));
}

/// A guest account that is made in the owner's browser takes the browser over,
/// so the owner is signed out there.
#[tokio::test]
async fn an_account_made_in_the_owners_browser_signs_the_owner_out() {
    let mut home = opened().await;
    crate::auth::set_guest_registration_enabled(&home.root, true, crate::auth::now_ts()).unwrap();
    let intent = json!({"purpose": "create", "public_name": "Guest"});
    let begin = "/api/auth/passkey/register/begin";
    let begin = home
        .browser
        .post(begin, json!({ "intent": intent.clone() }))
        .await;
    let challenge = &begin["options"]["publicKey"]["challenge"];
    let made = json!({
        "ceremony_id": begin["ceremony_id"], "intent": intent,
        "response": new_passkey_response(challenge.as_str().unwrap(), b"one-sign-in-guest"),
    });
    let complete = "/api/auth/passkey/register/complete";
    let guest = home.browser.post(complete, made.clone()).await;
    let guest = guest["session_id"].as_str().unwrap();
    assert!(!active(&home.root, &home.session) && active(&home.root, guest));
    assert!(!unlocked(&home.root), "no owner is signed in");
    // The same answer again gives the same session, which goes on.
    let again = home.browser.post(complete, made).await;
    assert_eq!(again["session_id"], guest);
    assert!(active(&home.root, guest));
}

/// The owner changes between the passkey and a wallet in one browser.
#[tokio::test]
async fn a_wallet_sign_in_and_a_passkey_sign_in_end_each_other() {
    use crate::auth::wallet_signin::{tests as wallet, BeginResult};
    let mut home = opened().await;
    let now = crate::auth::now_ts();
    let owner = crate::auth::load_active_session_grant(&home.root, &home.session, now).unwrap();
    // The wallet is added, and signed in nowhere.
    let elsewhere = wallet::enabled_session_for_actor(&home.root, &owner);
    crate::auth::revoke_session_grant(&home.root, &elsewhere.session_id, now).unwrap();
    let signer = wallet::fixture();
    let begin = json!({"connector": "wallet-metamask", "address": signer.address,
        "chain_id": 20, "browser_secret": "1".repeat(64)});
    let begin = home
        .browser
        .post("/api/auth/wallet/signin/begin", begin)
        .await;
    let begin: BeginResult = serde_json::from_value(begin).unwrap();
    let done = wallet::completion(&signer, &begin);
    let done = json!({"ceremony_id": done.ceremony_id, "browser_secret": done.browser_secret,
        "signature": done.signature, "signature_type": done.signature_type});
    let complete = "/api/auth/wallet/signin/complete";
    // Home looks for an owner before the change or after it, not in between.
    let deciding = crate::wallet_key_custody::operation(&home.root);
    let deciding = deciding.lock_owned().await;
    let waits = home.browser.call(complete, Some(done.clone()));
    let soon = std::time::Duration::from_millis(500);
    assert!(tokio::time::timeout(soon, waits).await.is_err());
    assert!(active(&home.root, &home.session));
    drop(deciding);
    let by_wallet = home.browser.post(complete, done.clone()).await;
    let by_wallet = by_wallet["session_id"].as_str().unwrap();
    assert!(!active(&home.root, &home.session) && active(&home.root, by_wallet));
    assert!(unlocked(&home.root), "the owner is signed in with a wallet");
    // They are in two files. The first session ended before the second began, so
    // a Home that stops in between keeps no session that the browser never got.
    let audit = crate::auth::load_auth_state(&home.root).unwrap().audit;
    let at = |event: &str, session: &str| {
        audit
            .iter()
            .position(|row| row.event_type == event && row.session_id.as_deref() == Some(session))
    };
    let ended = at("auth.session.signed_out", &home.session).unwrap();
    assert!(ended < at("auth.session.granted", by_wallet).unwrap());
    // The same answer again gives the same session, which goes on.
    let again = home.browser.post(complete, done).await;
    assert_eq!(again["session_id"], by_wallet);
    assert!(active(&home.root, by_wallet));

    let by_passkey = home.browser.sign_in(&home.credential, 3).await;
    assert!(!active(&home.root, by_wallet) && active(&home.root, &by_passkey));
    assert!(unlocked(&home.root));
    home.browser.post(SIGN_OUT, json!({})).await;
    assert!(!unlocked(&home.root));
}

/// The owner signs in with the passkey where a wallet session is. That one ends
/// in the same step, and one that ended a moment before stops no sign-in.
#[tokio::test]
async fn a_session_that_ended_meanwhile_stops_no_sign_in() {
    use crate::auth::wallet_signin::tests::enabled_session_for_actor;
    let home = opened().await;
    let root = &home.root;
    let now = crate::auth::now_ts();
    let owner = crate::auth::load_active_session_grant(root, &home.session, now).unwrap();
    let by_wallet = enabled_session_for_actor(root, &owner);
    let mut store = elastos_identity::IdentityStore::new(root).unwrap();
    store.load().unwrap();
    let credential = store.get_credentials().remove(0);
    let home_app = super::HOME_CAPSULE_ID;
    let token = super::issue_home_launch_token_for_auth_grant(root, home_app, &by_wallet).unwrap();
    let mut headers = super::HeaderMap::new();
    headers.insert("host", "localhost:61180".parse().unwrap());
    headers.insert("origin", "http://localhost:61180".parse().unwrap());
    let cookie = super::super::gateway_home_token::home_session_cookie_name(&headers).unwrap();
    let cookie = format!("{cookie}={token}");
    headers.insert("cookie", cookie.parse().unwrap());
    let state = super::test_state(root);
    let looked = crate::api::auth_gateway::browser_session(&state, &headers).unwrap();
    let sign_in = |before: &str| {
        let row = crate::auth::load_auth_state(root).unwrap().audit;
        let mut row = row.last().unwrap().clone();
        row.event_id = format!("audit:{before}:{}", crate::auth::random_secret_hex());
        let request = crate::auth::PasskeySessionRequest {
            credential: &credential,
            origin: "http://localhost:61180",
            user_verified: true,
            display_name: None,
            profile_display_name: None,
            reason: "sign-in",
            purpose: crate::auth::PasskeySessionPurpose::SignIn,
        };
        crate::auth::setup_lifecycle::sign_in(root, request, Some((before, row))).unwrap()
    };
    for before in [&by_wallet.session_id, &home.session] {
        assert!(active(root, before));
        assert!(active(root, &sign_in(before).session_id));
        assert!(!active(root, before));
        assert!(active(root, &sign_in(before).session_id));
    }

    // The same for a session that ends after Home looked at the browser's cookie.
    let next = sign_in("none").session_id;
    let end = crate::api::auth_gateway::end_browser_session;
    end(&state, Some(looked), &next).await.unwrap();
    assert!(active(root, &next));
}

/// Home could look for an owner just when one session of the browser has ended
/// and the next has not begun. It waits, and the sign-in waits for it.
#[tokio::test]
async fn a_sign_in_waits_while_home_decides_about_its_lock() {
    let mut home = opened().await;
    let deciding = crate::wallet_key_custody::operation(&home.root)
        .lock_owned()
        .await;
    let soon = std::time::Duration::from_millis(500);
    let sign_in = home.browser.sign_in(&home.credential, 3);
    tokio::pin!(sign_in);
    assert!(tokio::time::timeout(soon, &mut sign_in).await.is_err());
    assert!(active(&home.root, &home.session));
    drop(deciding);
    let next = sign_in.await;
    assert!(!active(&home.root, &home.session) && active(&home.root, &next));
    assert!(unlocked(&home.root));
}

/// Home writes the wallet sign-in file when somebody opens the list of accounts.
/// When it is damaged later, everybody with a passkey goes on as before.
#[tokio::test]
async fn a_damaged_wallet_sign_in_file_keeps_nobody_with_a_passkey_out() {
    let mut home = opened().await;
    let (status, body) = home.browser.call("/api/auth/wallet-methods", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let file = crate::auth::auth_state_path(&home.root)
        .unwrap()
        .with_file_name("wallet-signin.json");
    assert!(file.is_file());
    crate::auth_state_files::write_secret_bytes_atomic(&file, b"damaged").unwrap();

    // The open windows of the person, their next sign-in, and their sign-out.
    let (status, body) = home.browser.call(PASSKEYS, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let refresh = "/api/auth/sessions/refresh";
    home.browser.post(refresh, json!({})).await;
    assert!(crate::home_key_custody::active_session(
        &home.root, &home.root
    ));
    let asked = [(home.session.clone(), {
        let now = crate::auth::now_ts();
        let grant = crate::auth::load_active_session_grant(&home.root, &home.session, now);
        grant.unwrap().grant_id
    })];
    let now = crate::auth::now_ts();
    let (signed_in, found) =
        crate::auth::reads::sign_ins(&home.root, OWNER, &asked, now).expect("their apps go on");
    assert!(signed_in);
    assert!(matches!(
        found[..],
        [crate::auth::reads::SignIn::ActiveUntil(_)]
    ));

    let mut other = Browser::new(home.browser.app.clone());
    other.sign_in(&home.credential, 3).await;
    let (status, body) = other.call(PASSKEYS, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    other.post(SIGN_OUT, json!({})).await;
    home.browser.post(SIGN_OUT, json!({})).await;
    assert!(!unlocked(&home.root));
}

/// Somebody sits down at an owner's open Home. Opening guest creation and
/// making an account Admin each ask for the owner's passkey, once per change.
#[tokio::test]
async fn an_open_home_makes_nobody_admin_without_the_owners_passkey() {
    let home = opened().await;
    let root = &home.root;
    let guest = super::passkey_authority_with_name_role(
        root,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let now = crate::auth::now_ts();
    let session = crate::auth::load_active_session_grant(root, &home.session, now).unwrap();
    let system =
        super::issue_home_launch_token_for_auth_grant(root, super::SYSTEM_CAPSULE_ID, &session)
            .unwrap();
    let switch = "/api/apps/system/access/guest-registration";
    let promote = format!(
        "/api/auth/passkeys/{}/promote-admin",
        guest.proof_binding_id
    );
    let guest_id = guest.proof_binding_id.clone();
    let open = || crate::auth::guest_registration_enabled(root).unwrap();
    let admin = || {
        let person = crate::auth::load_principal_for_proof_binding(root, &guest_id).unwrap();
        crate::auth::is_admin(&person)
    };
    // What System sends: its own frame, its launch, and the approval if it has one.
    let send = |path: String, body: Value, approval: Option<String>| {
        let mut request = super::test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri(path)
            .header("x-elastos-home-token", &system)
            .header("content-type", "application/json");
        if let Some(approval) = approval {
            request = request.header("x-elastos-step-up-token", approval);
        }
        let request = request.body(Body::from(body.to_string())).unwrap();
        let app = home.browser.app.clone();
        async move { app.oneshot(request).await.unwrap().status() }
    };
    let approved = |operation: &str, request: &Value| {
        let app = super::SYSTEM_CAPSULE_ID;
        Some(super::step_up_token_for_app_context(
            root, app, &system, operation, request,
        ))
    };
    let on = json!({"enabled": true});
    let target = json!({"proof_binding_id": guest.proof_binding_id});

    let status = send(switch.into(), on.clone(), None).await;
    assert_eq!((status, open()), (StatusCode::FORBIDDEN, false));
    let status = send(promote.clone(), json!({}), None).await;
    assert_eq!((status, admin()), (StatusCode::FORBIDDEN, false));

    // An approval for one change allows no other one.
    let approval = approved("auth.account.guest-registration", &on);
    let status = send(promote.clone(), json!({}), approval.clone()).await;
    assert_eq!((status, admin()), (StatusCode::FORBIDDEN, false));
    let status = send(switch.into(), on.clone(), approval.clone()).await;
    assert_eq!((status, open()), (StatusCode::OK, true));
    // Turning it off takes no passkey, and the used approval opens nothing.
    let status = send(switch.into(), json!({"enabled": false}), None).await;
    assert_eq!((status, open()), (StatusCode::OK, false));
    let status = send(switch.into(), on, approval).await;
    assert_eq!((status, open()), (StatusCode::FORBIDDEN, false));

    let approval = approved("auth.account.promote", &target);
    let status = send(promote, json!({}), approval).await;
    assert_eq!((status, admin()), (StatusCode::OK, true));
}
