use super::*;
use crate::auth::RuntimePrincipalRole as Role;
use axum::{body::Body, http::Request as HttpRequest};
use elastos_photo::Picture;
use elastos_runtime::auth::{AuthSessionGrantV1, ProofBinding};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

struct Home {
    dir: tempfile::TempDir,
    router: axum::Router,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let state = GatewayState {
            provider_registry: None,
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(std::sync::OnceLock::new()),
            cache_dir: dir.path().to_path_buf(),
            data_dir: dir.path().to_path_buf(),
        };
        let router = gateway_router_with_api_url(state, "http://localhost:61180".into());
        Self { dir, router }
    }

    fn token(&self, role: Role, app: &str) -> String {
        let now = crate::auth::now_ts();
        let digit = if role == Role::Guest { "1" } else { "2" };
        let address = format!("0x{}", digit.repeat(40));
        let binding = ProofBinding::evm_account(20, &address, now);
        let id = format!("person:local:{digit}");
        let dir = self.dir.path();
        let person =
            crate::auth::upsert_principal_for_binding_as_role(dir, binding, id.clone(), role, now)
                .unwrap();
        let grant = AuthSessionGrantV1 {
            principal_did: None,
            schema: AuthSessionGrantV1::SCHEMA.into(),
            grant_id: format!("grant:{digit}:{app}"),
            session_id: format!("auth:{digit}:{app}"),
            principal_id: id,
            proof_binding_id: person.proof_binding_id,
            issued_at: now,
            expires_at: now + 600,
            apps: vec![app.into(), "home".into()],
        };
        crate::auth::store_session_grant(dir, grant.clone()).unwrap();
        issue_home_launch_token_for_auth_grant(dir, app, &grant).unwrap()
    }

    fn put(&self, person: &str, place: &str, bytes: &[u8]) -> String {
        let dir = self.dir.path();
        let root = crate::auth::ResolvedPrincipalRoot::resolve(dir, dir, person).unwrap();
        let uri = format!("{}/{place}", root.localhost_root());
        crate::library::handle_library_upload_bytes(dir, person, &uri, None, None, bytes).unwrap();
        uri
    }

    async fn ask(&self, token: &str, method: &str, path: &str, body: Value) -> Response {
        let request = HttpRequest::builder()
            .method(method)
            .uri(format!("/api/apps/library/photos{path}"))
            .header("host", "localhost:61180")
            .header("origin", "null")
            .header("content-type", "application/json")
            .header("x-elastos-home-token", token)
            .body(Body::from(body.to_string()))
            .unwrap();
        self.router.clone().oneshot(request).await.unwrap()
    }

    async fn get(&self, token: &str, path: &str) -> Response {
        self.ask(token, "GET", path, Value::Null).await
    }

    async fn settled(&self, token: &str) -> Value {
        let work = async {
            let mut since = String::new();
            loop {
                let months = json_of(self.get(token, &since).await).await;
                if months["waiting"] == 0 && months["looked"] == true {
                    return months;
                }
                since = format!("?at={}&made={}", months["at"], months["made"]);
            }
        };
        let limit = Duration::from_secs(120);
        tokio::time::timeout(limit, work)
            .await
            .expect("photos never settled")
    }
}

async fn bytes_of(answer: Response) -> Vec<u8> {
    let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX)
        .await
        .unwrap();
    bytes.to_vec()
}

async fn json_of(answer: Response) -> Value {
    serde_json::from_slice(&bytes_of(answer).await).unwrap()
}

/// The object of a bundle, and the pictures behind it.
fn unbundle(bytes: &[u8]) -> (Value, Vec<Vec<u8>>) {
    let length = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
    let part: Value = serde_json::from_slice(&bytes[4..4 + length]).unwrap();
    let mut at = 4 + length;
    let mut pictures = Vec::new();
    for photo in part["photos"].as_array().unwrap() {
        let length = photo["bytes"].as_u64().unwrap() as usize;
        pictures.push(bytes[at..at + length].to_vec());
        at += length;
    }
    assert_eq!(at, bytes.len());
    (part, pictures)
}

fn photo(colour: u8) -> Vec<u8> {
    Picture::from_rgb(200, 150, vec![colour; 90_000])
        .unwrap()
        .to_jpeg(90)
}

#[tokio::test]
async fn library_gets_its_photos_and_no_other_app_does() {
    let home = Home::new();
    let library = home.token(Role::Admin, "library");
    let first = home.put(
        "person:local:2",
        "Pictures/20261224_111005.jpg",
        &photo(200),
    );
    home.put("person:local:2", "Pictures/20260812_080000.jpg", &photo(20));
    let months = home.settled(&library).await;
    assert_eq!(months["months"], json!([["2026-12", 1], ["2026-08", 1]]));

    let answer = home
        .get(
            &library,
            &format!("/part?at={}&from=0&max=50", months["at"]),
        )
        .await;
    assert_eq!(answer.status(), StatusCode::OK);
    for (name, value) in [
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
    ] {
        assert_eq!(answer.headers()[name], value);
    }
    let (part, pictures) = unbundle(&bytes_of(answer).await);
    assert_eq!(part["photos"][0]["id"], first);
    assert!(pictures
        .iter()
        .all(|picture| elastos_photo::look(picture).is_ok()));

    let name = |kind: &str, id: &str| -> String {
        let name = format!("{kind}:{id}");
        let name: String = form_urlencoded::byte_serialize(name.as_bytes()).collect();
        format!("/picture?name={name}")
    };
    let small = home.get(&library, &name("photo", &first)).await;
    assert_eq!(small.headers()["content-type"], "image/jpeg");
    assert_eq!(bytes_of(small).await, pictures[0]);
    let large = home.get(&library, &name("photo-large", &first)).await;
    assert_eq!(large.headers()["cache-control"], "no-store");
    assert_eq!(bytes_of(large).await, photo(200));
    // The same by the names of the photos, as a folder asks.
    let id: String = form_urlencoded::byte_serialize(first.as_bytes()).collect();
    let named = home
        .get(&library, &format!("/part?id={id}&id=localhost%3A%2F%2Fno"))
        .await;
    assert_eq!(unbundle(&bytes_of(named).await).1, [pictures[0].clone()]);

    let place = json_of(home.get(&library, &format!("/place?id={id}")).await).await;
    assert_eq!(place, json!({"at": months["at"], "place": 0}));

    let turned = home
        .ask(
            &library,
            "POST",
            "/turn",
            json!({"id": first, "quarters": 1}),
        )
        .await;
    let turned = json_of(turned).await;
    assert_eq!(
        (&turned["photo"]["width"], &turned["photo"]["height"]),
        (&json!(150), &json!(200))
    );

    // What does not fit is refused by its name.
    for (path, status, code) in [
        ("/part?at=1&from=0&max=5".to_string(), 409, "conflict"),
        (
            name("photo", "localhost://Users/self/no.jpg"),
            404,
            "not-found",
        ),
        (name("file", &first), 404, "not-found"),
    ] {
        let answer = home.get(&library, &path).await;
        assert_eq!(answer.status().as_u16(), status, "{path}");
        assert_eq!(json_of(answer).await["code"], code, "{path}");
    }
    for body in [json!({"id": first, "quarters": 4}), json!({"quarters": 1})] {
        let answer = home.ask(&library, "POST", "/turn", body).await;
        assert_eq!(json_of(answer).await["code"], "invalid");
    }
    let chat = home.token(Role::Admin, "chat-room");
    for token in ["", &chat] {
        let place = format!("/place?id={id}");
        for path in ["", "/part", &place, &name("photo-large", &first)] {
            let answer = home.get(token, path).await;
            assert!(
                answer.status().is_client_error(),
                "{path}: {}",
                answer.status()
            );
        }
        let answer = home.ask(token, "POST", "/turn", json!({"id": first})).await;
        assert!(answer.status().is_client_error());
    }
    // Another person of the same Home has photos of their own.
    let other = home.token(Role::Guest, "library");
    assert_eq!(home.settled(&other).await["total"], 0);
    let answer = home.get(&other, &name("photo", &first)).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
}

/// A visitor saves nothing here, so nothing is made for one either.
#[tokio::test]
async fn a_visitor_has_no_photos_here() {
    let home = Home::new();
    crate::host_trust::seed_for_test(home.dir.path(), true);
    let visitor = home.token(Role::Guest, "library");
    let id = home.put("person:local:1", "Pictures/a.jpg", &photo(200));
    let months = json_of(home.get(&visitor, "").await).await;
    assert_eq!(
        (&months["total"], &months["looked"]),
        (&json!(0), &json!(true))
    );
    let (part, pictures) = unbundle(&bytes_of(home.get(&visitor, "/part").await).await);
    assert_eq!((part["photos"].clone(), pictures.len()), (json!([]), 0));
    let turned = home
        .ask(&visitor, "POST", "/turn", json!({"id": id, "quarters": 1}))
        .await;
    assert_eq!(turned.status(), StatusCode::FORBIDDEN);
    assert!(!crate::library::photos::is_known_for_test(
        home.dir.path(),
        "person:local:1"
    ));
}
