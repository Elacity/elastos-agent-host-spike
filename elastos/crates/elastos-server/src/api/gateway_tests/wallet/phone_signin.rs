//! The phone of a sign-in attempt. Home holds its talk, and Home's page looks at it.
use super::*;

const SECRET: &str = "1111111111111111111111111111111111111111111111111111111111111111";

struct Attempt<'a> {
    world: &'a World,
    begun: Value,
    /// Home's page before anybody signed in.
    signed_out: bool,
    address: String,
}

/// What Home's page asks before anybody signed in.
async fn signed_out(world: &World, path: &str, body: Value) -> (StatusCode, Value) {
    let f = &world.f;
    let request = Request::builder()
        .extension(axum::extract::ConnectInfo(
            "127.0.0.1:49152".parse::<std::net::SocketAddr>().unwrap(),
        ))
        .header(HOST, f.addr.as_str())
        .header("origin", format!("http://{}", f.addr))
        .header(CONTENT_TYPE, "application/json")
        .method("POST")
        .uri(path)
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = f.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&bytes);
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"text": text})),
    )
}

impl<'a> Attempt<'a> {
    async fn begin(world: &'a World) -> Self {
        let begin = json!({"action": "add", "connector": "wallet-walletconnect", "address": "",
            "chain_id": 20, "browser_secret": SECRET});
        let f = &world.f;
        let (status, begun) = f
            .route(&f.home, "/api/auth/wallet-methods/begin", Some(begin))
            .await;
        assert_eq!(status, StatusCode::OK, "{begun}");
        Self {
            world,
            begun,
            signed_out: false,
            address: ADDRESS.into(),
        }
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        if self.signed_out {
            return signed_out(self.world, path, body).await;
        }
        let f = &self.world.f;
        f.route(&f.home, path, Some(body)).await
    }

    fn body(&self, operation: &str, more: Value) -> Value {
        let mut body = json!({"attempt_token": self.begun["attempt_token"],
            "instance_id": self.begun["instance_id"], "operation": operation});
        for (key, value) in more.as_object().unwrap() {
            body[key] = value.clone();
        }
        body
    }

    async fn call(&self, operation: &str, more: Value) -> (StatusCode, Value) {
        let body = self.body(operation, more);
        self.post("/api/auth/wallet/signin/phone", body).await
    }

    async fn until(&self, what: &str, holds: impl Fn(&Value) -> bool) -> Value {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        let mut after = json!({});
        loop {
            let (status, view) = self.call("look", after).await;
            assert_eq!(status, StatusCode::OK, "{view}");
            if holds(&view) {
                return view;
            }
            assert!(std::time::Instant::now() < deadline, "{what}: {view}");
            after = json!({"after": view["news"]});
        }
    }

    async fn pair(&self) -> Phone {
        let world = self.world;
        let codes = world.count(1100);
        let (status, shown) = self.call("connect", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{shown}");
        assert_eq!(shown["stage"], "code");
        let qr = shown["qr"].as_str().unwrap();
        assert!(qr.starts_with("data:image/png;base64,iVBORw0KGgo"), "{qr}");
        world.posted(1100, codes + 1).await;
        let mut phone = Phone::scan(
            shown["uri"].as_str().unwrap(),
            &world.service.lock().unwrap().relay,
        );
        let yes = phone.yes();
        world
            .service
            .lock()
            .unwrap()
            .bring(&phone.pairing_topic(), &yes);
        let settled = phone.settle(
            json!({"eip155": {"accounts": [format!("eip155:20:{}", self.address)],
                "methods": ["personal_sign"], "events": ["accountsChanged", "chainChanged"]}}),
            now_ts() + 7 * DAY,
        );
        world.says(&phone, &settled);
        let view = self
            .until("connected", |view| view["stage"] == "connected")
            .await;
        assert_eq!(view["chain_id"], 20);
        assert!(view["address"]
            .as_str()
            .unwrap()
            .eq_ignore_ascii_case(&self.address));
        assert!(view.get("uri").is_none());
        phone
    }

    async fn select(&self) -> String {
        let body = json!({"ceremony_id": self.begun["ceremony_id"], "browser_secret": SECRET,
            "address": self.address, "chain_id": 20});
        let (status, chosen) = self.post("/api/auth/wallet/signin/select", body).await;
        assert_eq!(status, StatusCode::OK, "{chosen}");
        chosen["message"].as_str().unwrap().to_owned()
    }

    async fn cancel(&self) {
        let f = &self.world.f;
        let body = json!({"ceremony_id": self.begun["ceremony_id"], "browser_secret": SECRET});
        let (status, out) = f
            .route(&f.home, "/api/auth/wallet/cancel", Some(body))
            .await;
        assert_eq!(status, StatusCode::OK, "{out}");
    }
}

#[tokio::test]
async fn phone_signin_signs_only_the_words_of_its_attempt_once() {
    let world = World::new().await;
    world.f.allow().await;
    let attempt = Attempt::begin(&world).await;
    let f = &world.f;

    // Another caller than the session of the attempt gets nothing.
    let body = attempt.body("connect", json!({}));
    let (status, _) = f
        .route(&f.connector, "/api/auth/wallet/signin/phone", Some(body))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = attempt.call("look", json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "nothing to look at yet");

    let phone = attempt.pair().await;
    let (status, _) = attempt.call("connect", json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "one talk for each attempt");
    let (status, _) = attempt.call("sign", json!({"message": "anything"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "no words were chosen yet");

    let words = attempt.select().await;
    let other = json!({"message": format!("{words} and more")});
    let (status, _) = attempt.call("sign", other).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(world.count(1108), 0);

    let (status, view) = attempt.call("sign", json!({"message": words})).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    world.posted(1108, 1).await;
    let question = world.question(&phone);
    let request = &question["params"]["request"];
    assert_eq!(request["method"], "personal_sign");
    let sent = request["params"][0].as_str().unwrap();
    assert_eq!(hex::decode(&sent[2..]).unwrap(), words.as_bytes());
    let (status, _) = attempt.call("sign", json!({"message": words})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "the phone is asked once");

    let signature = format!("0x{}", "5a".repeat(65));
    let id = question["id"].as_u64().unwrap();
    world.says(&phone, &phone.answer(id, json!(signature)));
    let view = attempt
        .until("signed", |view| view["signature"].is_string())
        .await;
    assert_eq!(view["signature"], signature.as_str());

    attempt.cancel().await;
    let (status, _) = attempt.call("look", json!({})).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "the talk ends with its attempt"
    );
    assert!(!world.file().exists(), "a sign-in keeps no connection");
}

#[tokio::test]
async fn phone_signin_ends_when_the_phone_declines_or_changes_its_account() {
    let world = World::new().await;
    world.f.allow().await;

    let attempt = Attempt::begin(&world).await;
    let phone = attempt.pair().await;
    let words = attempt.select().await;
    let (status, view) = attempt.call("sign", json!({"message": words})).await;
    assert_eq!(status, StatusCode::OK, "{view}");
    world.posted(1108, 1).await;
    let id = world.question(&phone)["id"].as_u64().unwrap();
    world.says(&phone, &phone.error(id, 5000));
    let view = attempt
        .until("declined", |view| view["stage"] == "ended")
        .await;
    assert_eq!(view["code"], 4001);
    attempt.cancel().await;

    let attempt = Attempt::begin(&world).await;
    let mut phone = attempt.pair().await;
    let words = attempt.select().await;
    let changed = phone.request(
        "wc_sessionEvent",
        json!({"event": {"name": "accountsChanged", "data": [OTHER]}, "chainId": "eip155:20"}),
    );
    world.says(&phone, &changed);
    let view = attempt
        .until("changed", |view| view["stage"] == "ended")
        .await;
    assert_eq!(view["code"], "changed");
    let (_, view) = attempt.call("sign", json!({"message": words})).await;
    assert_eq!(view["stage"], "ended");
    assert_eq!(world.count(1108), 1);
    attempt.cancel().await;
}

#[tokio::test]
async fn phone_signin_signs_in_somebody_without_a_session_on_a_locked_home() {
    use crate::auth::wallet_signin::{tests as wallet, BeginResult, OPERATION};
    let world = World::new().await;
    let f = &world.f;
    f.allow().await;
    let key = wallet::fixture();
    let signature = |begun: &Value| {
        let begun: BeginResult = serde_json::from_value(begun.clone()).unwrap();
        wallet::completion(&key, &begun).signature
    };
    let begin = json!({"action": "add", "connector": "wallet-walletconnect",
        "address": key.address, "chain_id": 20, "browser_secret": SECRET});
    let (status, begun) = f
        .route(&f.home, "/api/auth/wallet-methods/begin", Some(begin))
        .await;
    assert_eq!(status, StatusCode::OK, "{begun}");
    let approval = issue_passkey_step_up_token_for_test(
        f.data.path(),
        &f.home,
        HOME_CAPSULE_ID,
        OPERATION,
        &begun["approval"]["request"],
    )
    .unwrap();
    let add = json!({"ceremony_id": begun["ceremony_id"], "browser_secret": SECRET,
        "signature": signature(&begun), "signature_type": "personal_sign",
        "step_up_token": approval});
    let (status, added) = f
        .route(&f.home, "/api/auth/wallet-methods/complete", Some(add))
        .await;
    assert_eq!(status, StatusCode::OK, "{added}");

    world.lock().await;
    assert!(gateway_frontdoor::is_locked(f.data.path()).await);
    let begin = json!({"connector": "wallet-walletconnect", "address": "", "chain_id": 20,
        "browser_secret": SECRET});
    let (status, begun) = signed_out(&world, "/api/auth/wallet/signin/begin", begin).await;
    assert_eq!(status, StatusCode::OK, "{begun}");
    let attempt = Attempt {
        world: &world,
        begun,
        signed_out: true,
        address: key.address.clone(),
    };
    let phone = attempt.pair().await;
    let body = json!({"ceremony_id": attempt.begun["ceremony_id"], "browser_secret": SECRET,
        "address": key.address, "chain_id": 20});
    let (status, chosen) = attempt.post("/api/auth/wallet/signin/select", body).await;
    assert_eq!(status, StatusCode::OK, "{chosen}");
    let (status, view) = attempt
        .call("sign", json!({"message": chosen["message"]}))
        .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    world.posted(1108, 1).await;
    let id = world.question(&phone)["id"].as_u64().unwrap();
    world.says(&phone, &phone.answer(id, json!(signature(&chosen))));
    let view = attempt
        .until("signed", |view| view["signature"].is_string())
        .await;
    let done = json!({"ceremony_id": chosen["ceremony_id"], "browser_secret": SECRET,
        "signature": view["signature"], "signature_type": "personal_sign"});
    let (status, session) = attempt.post("/api/auth/wallet/signin/complete", done).await;
    assert_eq!(status, StatusCode::OK, "{session}");
    assert_eq!(session["principal_id"], world.principal.as_str());
    let (status, _) = attempt.call("look", json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// The session of an attempt ends on the disk alone, and nobody tells the talk.
fn end_the_session(world: &World) {
    let session = world.session(&world.f.connector);
    crate::auth::revoke_session_grant(world.f.data.path(), &session, now_ts()).unwrap();
}

#[tokio::test]
async fn phone_signin_carries_nothing_after_its_session_ended() {
    let world = World::new().await;
    world.f.allow().await;
    let attempt = Attempt::begin(&world).await;
    attempt.pair().await;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !world.service.lock().unwrap().kept.is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "Home takes its frames"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    end_the_session(&world);
    // A frame that asks for no answer still ends the line.
    let line = world.service.lock().unwrap().lines.last().unwrap().clone();
    line.send(Some("{}".into())).unwrap();
    let closed = async {
        while !world
            .service
            .lock()
            .unwrap()
            .lines
            .iter()
            .all(|line| line.is_closed())
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), closed)
        .await
        .expect("the line ends with the session");
}

#[tokio::test]
async fn phone_signin_asks_nothing_when_its_session_ended_while_it_waited() {
    let world = World::new().await;
    world.f.allow().await;
    let attempt = Attempt::begin(&world).await;
    attempt.pair().await;
    let words = attempt.select().await;
    // The line breaks off, and the next one stays halfway open.
    world.server.abort();
    let path = world.f.data.path().join("relay.sock");
    std::fs::remove_file(&path).unwrap();
    let silent = UnixListener::bind(&path).unwrap();
    let (_held, _) = tokio::time::timeout(Duration::from_secs(10), silent.accept())
        .await
        .expect("Home tries again")
        .unwrap();
    let sign = attempt.call("sign", json!({"message": words}));
    let end = async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        end_the_session(&world);
    };
    let ((status, said), ()) = tokio::join!(sign, end);
    assert_eq!(status, StatusCode::FORBIDDEN, "{said}");
    assert_eq!(said["error"], "wallet_signin_refused");
    assert_eq!(world.count(1108), 0);
}
