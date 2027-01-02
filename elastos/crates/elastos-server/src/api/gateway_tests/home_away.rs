//! Home and the people who are away: its last word to the open pages, a look
//! from another device, and the owner's switch for the sleep of the computer.
use super::*;
use crate::computer_sleep::ComputerSleep;
use futures_util::StreamExt as _;

const STREAM: &str = "/api/apps/home/events/stream";
const SLEEP: &str = "/api/apps/system/sleep";

/// The page of Home at this computer, and at its public name.
const HERE: (&str, &str) = ("localhost:61180", "http://localhost:61180");
const AWAY: (&str, &str) = ("home.example.com", "http://home.example.com");
/// System is a page in a frame of its own, so it has no origin.
const SYSTEM: (&str, &str) = ("localhost:61180", "null");

async fn ask(
    app: &axum::Router,
    (host, origin): (&'static str, &'static str),
    method: &str,
    path: &str,
    token: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut request = test_browser_request(host, origin).method(method).uri(path);
    if !token.is_empty() {
        request = request.header("x-elastos-home-token", token);
    }
    if body.is_some() {
        request = request.header(CONTENT_TYPE, "application/json");
    }
    let body = body.map(|body| body.to_string()).unwrap_or_default();
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

#[tokio::test]
async fn an_open_page_hears_why_home_leaves_and_the_stream_is_over() {
    let dir = tempfile::tempdir().unwrap();
    let word = super::super::gateway_home_sleep::LastWord::default();
    let app = gateway_router(test_state(dir.path())).layer(axum::Extension(word.clone()));
    let owner = passkey_authority_with_name(dir.path(), Some("away"));
    let open = |token: String| {
        let app = app.clone();
        async move {
            let request = test_browser_request("localhost:61180", "http://localhost:61180")
                .uri(STREAM)
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap();
            let response = app.oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            response.into_body().into_data_stream()
        }
    };
    let mut page = open(owner.home_token.clone()).await;
    let mut late = open(owner.home_token.clone()).await;
    let first = tokio::spawn(async move { (page.next().await, page.next().await) });
    word.say("update");
    let (said, after) = first.await.unwrap();
    let said = String::from_utf8(said.unwrap().unwrap().to_vec()).unwrap();
    assert!(said.contains("event: home-leaving\n"), "{said}");
    assert!(said.contains(r#""reason":"update""#), "{said}");
    assert!(said.contains(r#""schema":"elastos.home.leaving/v1""#));
    assert!(after.is_none(), "nothing follows the last word");
    // A page that reads later hears it, too.
    let said = late.next().await.unwrap().unwrap();
    assert!(String::from_utf8(said.to_vec())
        .unwrap()
        .contains("home-leaving"));
}

/// The whole way: a Home that serves is asked to stop, and the open page reads
/// why before the line is cut.
#[tokio::test]
async fn a_home_that_is_stopped_says_so_on_the_open_line() {
    let dir = tempfile::tempdir().unwrap();
    let _ = test_state(dir.path());
    let owner = passkey_authority_with_name(dir.path(), Some("away"));
    let address = {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap().to_string()
    };
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let (home, listens) = (dir.path().to_path_buf(), address.clone());
    let server = tokio::spawn(async move {
        super::super::gateway_server::start_gateway_server_with_shutdown(
            &listens,
            Some(Arc::new(ProviderRegistry::new())),
            GatewayCollaborationContext::default(),
            home.join("cache"),
            home,
            None,
            async {
                let _ = stopped.await;
            },
        )
        .await
    });
    let browser = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut answer = loop {
        assert!(!server.is_finished(), "Home did not start");
        let asked = browser
            .get(format!("http://{address}{STREAM}"))
            .header("origin", format!("http://{address}"))
            .header("sec-fetch-site", "same-origin")
            .header("x-elastos-home-token", &owner.home_token)
            .send()
            .await;
        match asked {
            Ok(answer) => break answer,
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
        }
    };
    assert_eq!(answer.status(), StatusCode::OK);
    stop.send(()).unwrap();
    let mut heard = String::new();
    while let Ok(Some(part)) = answer.chunk().await {
        heard.push_str(&String::from_utf8_lossy(&part));
    }
    assert!(heard.contains("event: home-leaving"), "{heard}");
    assert!(heard.contains(r#""reason":"stop""#), "{heard}");
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn only_a_signed_in_look_from_another_device_keeps_the_computer_awake() {
    const LOOK: &str = "/api/auth/passkeys";
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "gateway_allowed_hosts = ['home.example.com', 'localhost:61180']",
    )
    .unwrap();
    let sleep = ComputerSleep::with_a_plain_program();
    let app = gateway_router(test_state(dir.path())).layer(axum::middleware::from_fn_with_state(
        (sleep.clone(), Arc::<std::path::Path>::from(dir.path())),
        super::super::gateway_home_sleep::note_looks_from_elsewhere,
    ));
    let owner = passkey_authority_with_name(dir.path(), Some("away"));
    let token = owner.home_token.as_str();
    for (who, page, path, token, status) in [
        ("this computer", HERE, LOOK, token, StatusCode::OK),
        ("a stranger", AWAY, LOOK, "", StatusCode::UNAUTHORIZED),
        (
            "a false token",
            AWAY,
            LOOK,
            "invented",
            StatusCode::UNAUTHORIZED,
        ),
    ] {
        let (answered, _) = ask(&app, page, "GET", path, token, None).await;
        assert_eq!(
            answered.is_success(),
            status.is_success(),
            "{who}: {answered}"
        );
        assert!(!sleep.stays_awake(), "{who}");
    }
    // A page that is open in the background keeps this line, and nothing more.
    let line = test_browser_request(AWAY.0, AWAY.1)
        .uri(STREAM)
        .header("x-elastos-home-token", token)
        .body(Body::empty())
        .unwrap();
    let line = app.clone().oneshot(line).await.unwrap();
    assert_eq!(line.status(), StatusCode::OK);
    assert!(!sleep.stays_awake(), "an open line alone");
    let (answered, _) = ask(&app, AWAY, "GET", LOOK, token, None).await;
    assert_eq!(answered, StatusCode::OK);
    assert!(sleep.stays_awake());
    sleep.end().await;
}

#[tokio::test]
async fn the_sleep_of_this_computer_is_its_owners_choice() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    std::fs::write(
        home.join("config.toml"),
        "gateway_allowed_hosts = ['localhost:61180']\n",
    )
    .unwrap();
    let bare = gateway_router(test_state(home));
    let sleep = ComputerSleep::with_a_plain_program();
    let app = bare.clone().layer(axum::Extension(sleep.clone()));
    let owner = passkey_authority(home);
    let guest = passkey_authority_with_name_role(
        home,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let yes = || Some(json!({"on": true}));
    for (who, token) in [
        ("nobody", ""),
        ("a guest", guest.system_token.as_str()),
        ("another app", owner.home_token.as_str()),
    ] {
        for (method, body) in [("GET", None), ("POST", yes())] {
            let (status, _) = ask(&app, SYSTEM, method, SLEEP, token, body).await;
            assert!(
                [StatusCode::FORBIDDEN, StatusCode::UNAUTHORIZED].contains(&status),
                "{who} {method}: {status}"
            );
        }
        assert!(!crate::computer_sleep::wanted(home), "{who}");
    }
    let token = owner.system_token.as_str();
    let (status, view) = ask(&app, SYSTEM, "GET", SLEEP, token, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["on"], false);
    assert!(view["message"].as_str().unwrap().starts_with("Asleep,"));
    for wrong in [
        json!({}),
        json!({"on": "yes"}),
        json!({"on": true, "more": 1}),
    ] {
        let (status, _) = ask(&app, SYSTEM, "POST", SLEEP, token, Some(wrong)).await;
        assert!(status.is_client_error(), "{status}");
    }
    let (status, view) = ask(&app, SYSTEM, "POST", SLEEP, token, yes()).await;
    assert_eq!((status, &view["on"]), (StatusCode::OK, &json!(true)));
    assert!(crate::computer_sleep::wanted(home));
    let config = crate::config_file::read(home).unwrap();
    assert!(
        config.contains_key("gateway_allowed_hosts"),
        "nothing else changed"
    );
    let no = Some(json!({"on": false}));
    let (status, _) = ask(&app, SYSTEM, "POST", SLEEP, token, no).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!crate::computer_sleep::wanted(home));
    // A gateway that is no person's Home has no computer to speak of.
    let (status, _) = ask(&bare, SYSTEM, "GET", SLEEP, token, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
