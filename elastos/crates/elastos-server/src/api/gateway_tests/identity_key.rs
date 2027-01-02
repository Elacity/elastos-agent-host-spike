//! A person exchanges a stolen identity key in System, call by call.

#![cfg(unix)]

use super::*;

const KEY: &str = "/api/apps/system/identity-key";
const FILE: &str = "/api/apps/system/identity-key/file";
const KEEP: &str = "/api/apps/system/identity-key/keep";

struct Home {
    dir: tempfile::TempDir,
    app: Router,
    person: TestPasskeyAuthority,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let app = gateway_router(test_state(dir.path()));
        let person = passkey_authority_with_profile(dir.path(), "Alice");
        Self { dir, app, person }
    }

    async fn call(&self, token: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let method = if body.is_some() { "POST" } else { "GET" };
        let request = test_browser_request("localhost:61180", "null")
            .method(method)
            .uri(path)
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    async fn ask(&self, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.call(&self.person.system_token, path, body).await
    }

    async fn view(&self) -> Value {
        let (status, view) = self.ask(KEY, None).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        view
    }

    async fn file(&self, after_exchange: bool) -> String {
        let (status, made) = self
            .ask(FILE, Some(json!({ "after_exchange": after_exchange })))
            .await;
        assert_eq!(status, StatusCode::OK, "{made}");
        made["file"].as_str().unwrap().to_string()
    }

    fn yes(&self, operation: &str, request: Value) -> String {
        step_up_token_for_app_context(
            self.dir.path(),
            "system",
            &self.person.system_token,
            operation,
            &request,
        )
    }

    fn profile(
        &self,
    ) -> crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument {
        load_profile_for_authority(self.dir.path(), &self.person)
    }

    fn acts(&self) -> Vec<String> {
        crate::auth::load_auth_state(self.dir.path())
            .unwrap()
            .audit
            .into_iter()
            .map(|event| event.event_type)
            .filter(|kind| kind.starts_with("identity."))
            .collect()
    }
}

fn digest(file: &str) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(file.as_bytes()))
}

#[tokio::test]
async fn a_person_keeps_a_renewal_file_and_exchanges_their_key_with_it() {
    let home = Home::new();
    let first = home.profile();
    let view = home.view().await;
    assert_eq!(view["has_profile"], true);
    assert_eq!(view["renewal_file_kept"], false);
    assert_eq!(view["exchanges"], 0);
    assert_eq!(view["digits"], Value::Null);

    let file = home.file(false).await;
    assert_eq!(home.view().await["renewal_file_kept"], false);
    let keep = |yes: String| json!({ "file": file.clone(), "step_up_token": yes });
    // No yes, or one for another file: nothing is kept.
    let other = home.yes(
        "system.identity_key.keep_file",
        json!({ "file": digest("another file") }),
    );
    for yes in [String::new(), other] {
        let (status, refused) = home.ask(KEEP, Some(keep(yes))).await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert_eq!(home.view().await["renewal_file_kept"], false);
    }
    let yes = home.yes(
        "system.identity_key.keep_file",
        json!({ "file": digest(&file) }),
    );
    let (status, kept) = home.ask(KEEP, Some(keep(yes))).await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(kept["renewal_file_kept"], true);

    let next = home.file(true).await;
    let intent = |file: Option<&str>, next: &str| json!({ "file": file.map(digest), "next_file": digest(next) });
    let body = |file: Option<&str>, next: &str, yes: &str| json!({ "file": file, "next_file": next, "step_up_token": yes });
    // The yes is not used up by a refusal that comes before it.
    let yes = home.yes("system.identity_key.exchange", intent(Some(&file), &next));
    let (status, refused) = home.ask(KEY, Some(body(None, &next, &yes))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        refused["error"],
        "Choose your renewal file. Your contacts count on it."
    );
    assert_eq!(home.profile(), first);
    let (status, exchanged) = home.ask(KEY, Some(body(Some(&file), &next, &yes))).await;
    assert_eq!(status, StatusCode::OK, "{exchanged}");
    assert_eq!(exchanged["exchanges"], 1);
    assert_eq!(exchanged["renewal_file_kept"], true);
    assert_eq!(exchanged["digits"].as_str().unwrap().len(), 29);
    let renewed = home.profile();
    assert_eq!(renewed.document().profile_did, first.document().profile_did);
    assert_ne!(
        renewed.signed_envelope().signer_did(),
        first.signed_envelope().signer_did()
    );
    assert_eq!(
        home.acts(),
        ["identity.renewal_file.kept", "identity.key.exchanged"]
    );
    // Neither yes works a second time.
    assert_ne!(
        home.ask(KEY, Some(body(Some(&file), &next, &yes))).await.0,
        StatusCode::OK
    );
    assert_eq!(home.profile(), renewed);
}

#[tokio::test]
async fn the_calls_are_for_the_person_at_system_with_a_profile() {
    let home = Home::new();
    let calls = [
        (KEY, None),
        (FILE, Some(json!({ "after_exchange": false }))),
        (KEEP, Some(json!({ "file": "{}", "step_up_token": "" }))),
        (
            KEY,
            Some(json!({ "file": null, "next_file": "{}", "step_up_token": "" })),
        ),
    ];
    for token in [&home.person.home_token, &home.person.people_token] {
        for (path, body) in calls.clone() {
            assert_eq!(
                home.call(token, path, body).await.0,
                StatusCode::FORBIDDEN,
                "{path}"
            );
        }
    }
    // Every person of this Home has their own identity, not only an admin.
    let guest = passkey_authority_with_name_role(
        home.dir.path(),
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let (status, view) = home.call(&guest.system_token, KEY, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(view["has_profile"], false);
    let (status, refused) = home
        .call(
            &guest.system_token,
            FILE,
            Some(json!({ "after_exchange": false })),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(refused["error"], "Create your Profile in People first.");
}

/// Words that a person reads never name the parts of Home.
#[tokio::test]
async fn refusals_are_said_in_plain_words() {
    let home = Home::new();
    let file = home.file(false).await;
    for bad in ["", "{}", &file.replace("\"step\": 1", "\"step\": 4")] {
        let (status, refused) = home
            .ask(KEEP, Some(json!({ "file": bad, "step_up_token": "" })))
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        let words = refused["error"].as_str().unwrap();
        assert!(words.ends_with('.'), "{words}");
        for word in ["DID", "did:", "Carrier", "schema", "principal", "network"] {
            assert!(!words.contains(word), "{words}");
        }
    }
    let note = serde_json::from_str::<Value>(&file).unwrap()["note"].to_string();
    assert!(note.contains("apart from your Recovery Kit"));
}
