//! Home's service `inbox` on a whole Home: every operation, every refusal, an
//! empty Home, thousands of entries, and data that 2.0.2 and 3.0 wrote.
use super::gateway_inbox_service::{self as service, Kind, Refusal};
use super::*;
use crate::provider_install::{self as install, InstallRequest};

const PRICES: &str = "external-http-request:wallet-prices";

struct Home {
    dir: tempfile::TempDir,
    state: GatewayState,
    owner: HomeLaunchTokenContext,
    authority: TestPasskeyAuthority,
}

fn context_of(authority: &TestPasskeyAuthority) -> HomeLaunchTokenContext {
    HomeLaunchTokenContext::for_test(
        authority.principal_id.clone(),
        authority.session_id.clone(),
        Some(authority.proof_binding_id.clone()),
        authority.grant_id.clone(),
        crate::auth::PrincipalKind::Human,
    )
}

impl Home {
    /// Nobody has asked for anything yet, and Browser may not open websites.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority(dir.path());
        let mut state = test_state(dir.path());
        let person = (&authority.principal_id, &authority.proof_binding_id);
        state.browser_internet =
            gateway_browser_internet::granted_fixture(dir.path(), person.0, person.1);
        for record in ["browser-internet.json", "browser-internet-token.json"] {
            std::fs::remove_file(dir.path().join(record)).unwrap();
        }
        Self {
            owner: context_of(&authority),
            dir,
            state,
            authority,
        }
    }

    async fn call(&self, operation: &str, params: Value) -> Result<Value, Refusal> {
        service::answer(&self.state, &self.owner, operation, &params).await
    }

    async fn list(&self) -> Vec<Value> {
        let list = self.call("list", json!({})).await.unwrap();
        list["entries"].as_array().unwrap().clone()
    }

    async fn entry(&self, id: &str) -> Value {
        let entries = self.list().await;
        let found = entries.iter().find(|entry| entry["id"] == id);
        found
            .unwrap_or_else(|| panic!("no {id} in {entries:?}"))
            .clone()
    }

    fn ask_for_prices(&self) {
        crate::notifications::upsert_external_http_request(
            self.dir.path(),
            WALLET_PRICE_HTTP_REQUEST_ID,
            "wallet",
            "Wallet wants to show prices",
            "Wallet asks to read market prices from CoinGecko.",
            WALLET_PRICE_HTTP_APPROVE_ACTION_ID,
            1_700_000_000,
        )
        .unwrap();
    }

    fn ask_to_install(&self) -> Value {
        let request = InstallRequest {
            bundle_cid: TEST_CIDV1.into(),
            publisher_did: "did:key:publisher".into(),
            scheme: "example".into(),
            operations: vec!["get".into()],
            asks: vec!["elastos://photos/* (read)".into()],
            rights: vec!["storage".into()],
        };
        install::plant_pending_install_for_test(self.dir.path(), request.clone());
        serde_json::to_value(request).unwrap()
    }

    /// The store as an earlier version left it.
    fn keep(&self, entries: Value) {
        let store = "localhost://Local/Shared/System/Notifications/notifications.json";
        let path = rooted_localhost_fs_path(self.dir.path(), store).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let store = json!({ "schema": "elastos.notifications/v1", "entries": entries });
        std::fs::write(path, serde_json::to_vec_pretty(&store).unwrap()).unwrap();
    }

    async fn ask(&self, id: &str, answer: &str) -> Result<Arc<service::Question>, Refusal> {
        let params = json!({ "id": id, "answer": answer });
        service::question(&self.state, &self.owner, &params).await
    }

    /// What the person's passkey brings: the step over the request on the
    /// screen, made with a launch of Inbox.
    fn passkey(&self, question: &service::Question) -> Value {
        let step = question.passkey.as_ref().unwrap();
        let (dir, app) = (self.dir.path(), INBOX_CAPSULE_ID);
        let page = projection_launch_token_for_authority_context(dir, app, &self.authority);
        let proof = step_up_token_for_app_context(dir, app, &page, step.operation, &step.request);
        json!({ "token": proof, "launch": page })
    }

    async fn yes(&self, id: &str, answer: &str, consent: Value) -> Result<service::Done, Refusal> {
        let params = json!({ "id": id, "answer": answer });
        service::settle(&self.state, &self.owner, &params, proof(&consent)).await
    }
}

fn proof(consent: &Value) -> Option<service::Proof<'_>> {
    let (token, launch) = (consent["token"].as_str()?, consent["launch"].as_str()?);
    Some(service::Proof { token, launch })
}

fn kind<T>(result: Result<T, Refusal>) -> &'static str {
    match result {
        Ok(_) => "done",
        Err(refusal) => refusal.kind,
    }
}

fn news(id: &str, at: u64) -> Value {
    json!({
        "id": id, "source_app": "wallet", "kind": "wallet_note", "title": format!("News {id}"),
        "body": "Something happened.", "created_at": at, "severity": "info",
    })
}

#[tokio::test]
async fn an_empty_home_has_an_empty_inbox() {
    let home = Home::new();
    let list = home.call("list", json!({})).await.unwrap();
    assert_eq!(list["entries"], json!([]), "{list}");
    for count in ["total", "unread", "attention", "pending"] {
        assert_eq!(list[count], 0, "{count}");
    }
    assert!(list.get("next").is_none());
    let nothing = json!({ "id": "something", "answer": "approve" });
    assert_eq!(
        kind(home.call("dismiss", json!({ "id": "something" })).await),
        "not-found"
    );
    assert_eq!(
        kind(home.call("refuse", nothing.clone()).await),
        "not-found"
    );
    assert_eq!(
        kind(service::question(&home.state, &home.owner, &nothing).await),
        "not-found"
    );
    assert_eq!(
        kind(home.yes("something", "approve", json!({})).await),
        "not-found"
    );
    assert_eq!(
        kind(home.call("seen", json!({ "id": "something" })).await),
        "not-found"
    );
    // Of many that were shown, some may be gone by then.
    assert_eq!(
        home.call("seen", json!({ "ids": ["something"] }))
            .await
            .unwrap(),
        json!({})
    );
}

#[tokio::test]
async fn only_the_named_operations_exist_and_their_fields_are_checked() {
    let home = Home::new();
    assert_eq!(kind(home.call("approve", json!({})).await), "not-found");
    // A yes has its own way through Home's question.
    assert_eq!(
        kind(
            home.call("answer", json!({ "id": "x", "answer": "y" }))
                .await
        ),
        "denied"
    );
    for (operation, params) in [
        ("list", json!([])),
        ("list", json!({ "max": 0 })),
        ("list", json!({ "from": -1 })),
        ("seen", json!({})),
        ("seen", json!({ "id": "a", "ids": ["b"] })),
        ("seen", json!({ "ids": [1] })),
        ("seen", json!({ "ids": vec!["x"; 501] })),
        ("dismiss", json!({})),
        ("dismiss", json!({ "id": "" })),
        ("refuse", json!({ "id": "a".repeat(1025) })),
        ("refuse", json!({ "id": "a", "mark": 7 })),
    ] {
        let refused = home.call(operation, params.clone()).await;
        assert_eq!(kind(refused), "invalid", "{operation} {params}");
    }
    // Every other field is ignored: an app cannot name a person or a proof.
    home.ask_for_prices();
    let other = json!({ "person": "somebody", "session": "s", "consent": { "yes": true } });
    let list = home.call("list", other).await.unwrap();
    assert_eq!(list["entries"][0]["id"], PRICES);
    let yes = json!({ "id": PRICES, "answer": "approve", "consent": { "yes": true } });
    assert_eq!(kind(home.call("refuse", yes).await), "denied");
    let reads = service::KINDS
        .iter()
        .filter(|(_, kind)| *kind == Kind::Read);
    assert_eq!(reads.map(|(name, _)| *name).collect::<Vec<_>>(), ["list"]);
    let asks = service::KINDS
        .iter()
        .filter(|(_, kind)| *kind == Kind::Asks);
    assert_eq!(asks.map(|(name, _)| *name).collect::<Vec<_>>(), ["answer"]);
}

/// The person says no in the app and yes in Home's question.
#[tokio::test]
async fn a_no_goes_through_the_app_and_a_yes_through_homes_question() {
    let home = Home::new();
    home.ask_for_prices();
    let entry = home.entry(PRICES).await;
    assert_eq!(entry["title"], "Wallet wants to show prices");
    assert_eq!(entry["answers"][0]["says"], "yes");
    // An app cannot say yes for the person.
    let yes = json!({ "id": PRICES, "answer": "approve" });
    let refused = home.call("refuse", yes).await.unwrap_err();
    assert_eq!(refused.kind, "denied", "{refused:?}");
    let unknown = json!({ "id": PRICES, "answer": "maybe" });
    assert_eq!(kind(home.call("refuse", unknown).await), "invalid");
    let stale = json!({ "id": PRICES, "mark": "0000" });
    assert_eq!(kind(home.call("refuse", stale).await), "conflict");
    assert_eq!(
        kind(home.call("dismiss", json!({ "id": PRICES })).await),
        "denied"
    );

    let no = json!({ "id": PRICES, "mark": entry["mark"] });
    let done = home.call("refuse", no.clone()).await.unwrap();
    assert_eq!(done["message"], "Rejected Wallet market-price source.");
    assert!(home.list().await.is_empty());
    assert_eq!(kind(home.call("refuse", no).await), "not-found");

    home.ask_for_prices();
    let question = home.ask(PRICES, "approve").await.unwrap();
    assert_eq!((question.yes.as_str(), question.no), ("Approve", "Not now"));
    assert_eq!(question.title, "Wallet wants to show prices");
    assert_eq!(
        question.body,
        "Wallet asks to read market prices from CoinGecko."
    );
    assert!(question.passkey.is_none() && !question.danger);
    let page = question.for_the_page();
    assert_eq!(page["yes"], "Approve");
    assert_eq!(page["passkey"], Value::Null);
    let done = home.yes(PRICES, "approve", json!({})).await.unwrap();
    assert_eq!(done.message, "Open Wallet to allow market prices.");
    // The same question is good for one answer.
    assert_eq!(
        kind(home.yes(PRICES, "approve", json!({})).await),
        "not-found"
    );
    home.ask_for_prices();
    assert_eq!(
        kind(home.yes(PRICES, "approve", json!({})).await),
        "conflict"
    );
}

/// A chat has one entry for all its messages. What is read or put away is the
/// message that the person had in front of them, also when the computer's clock
/// was put back since then.
#[tokio::test]
async fn a_newer_message_stays_new_when_the_one_before_is_read_or_put_away() {
    let home = Home::new();
    let message = |words: &str, at: u64| {
        let mut entry = news("chat-1", at);
        entry["body"] = words.into();
        home.keep(json!([entry]));
    };
    for later in [1_700_000_060, 1_699_999_000] {
        message("The first one.", 1_700_000_000);
        let shown = home.entry("chat-1").await;
        message("The second one.", later);
        let seen = json!({ "ids": ["chat-1"], "marks": [shown["mark"]] });
        let answer = home.call("seen", seen).await.unwrap();
        assert_eq!(answer, json!({ "changed": ["chat-1"] }));
        assert_eq!(home.entry("chat-1").await["read"], false);
        let away = json!({ "id": "chat-1", "mark": shown["mark"] });
        assert_eq!(kind(home.call("dismiss", away).await), "conflict");

        let now = home.entry("chat-1").await;
        assert_eq!(now["body"], "The second one.");
        let seen = json!({ "ids": ["chat-1", "gone"], "marks": [now["mark"], "x"] });
        assert_eq!(home.call("seen", seen).await.unwrap(), json!({}));
        assert_eq!(home.entry("chat-1").await["read"], true);
        let away = json!({ "id": "chat-1", "mark": now["mark"] });
        home.call("dismiss", away).await.unwrap();
        assert!(home.list().await.is_empty());
    }
    for marks in [json!(["a", "b"]), json!([5]), json!("a")] {
        let seen = json!({ "ids": ["chat-1"], "marks": marks });
        assert_eq!(kind(home.call("seen", seen).await), "invalid");
    }
}

/// An app hears which of its questions stand for nothing any more, and never
/// of one whose yes is on its way.
#[tokio::test]
async fn a_question_is_over_when_its_request_is_gone_or_another_one() {
    let home = Home::new();
    let over = |list: Value| list["over"].clone();
    home.ask_for_prices();
    home.ask(PRICES, "approve").await.unwrap();
    let list = home.call("list", json!({})).await.unwrap();
    assert_eq!(over(list), Value::Null, "it can be answered");
    // Somebody else said no to it.
    home.call("refuse", json!({ "id": PRICES })).await.unwrap();
    let list = home.call("list", json!({})).await.unwrap();
    let gone = json!([{ "id": PRICES, "answer": "approve" }]);
    assert_eq!(over(list), gone);
    // It is asked again, and that is another request.
    home.ask_for_prices();
    let list = home.call("list", json!({})).await.unwrap();
    let again = over(list);
    let refused = kind(home.yes(PRICES, "approve", json!({})).await);
    match again.is_null() {
        // The same words at the same time are the same request.
        true => assert_eq!(refused, "done"),
        false => assert_eq!((again, refused), (gone, "conflict")),
    }

    // A yes takes the question away before anything is done.
    let id = format!("provider-install-request:{TEST_CIDV1}");
    let request = home.ask_to_install();
    let question = home.ask(&id, "approve").await.unwrap();
    let mut other: InstallRequest = serde_json::from_value(request).unwrap();
    other.rights = vec!["keys".into()];
    install::plant_pending_install_for_test(home.dir.path(), other);
    let list = home.call("list", json!({})).await.unwrap();
    assert_eq!(over(list), json!([{ "id": id, "answer": "approve" }]));
    let passkey = home.passkey(&question);
    assert_eq!(kind(home.yes(&id, "approve", passkey).await), "conflict");
    let list = home.call("list", json!({})).await.unwrap();
    assert_eq!(over(list), Value::Null);
}

/// The question is about the request as the person sees it. Another request
/// in its place is not answered, and the proof of the passkey is not used.
#[tokio::test]
async fn a_yes_answers_exactly_the_request_that_was_shown() {
    let home = Home::new();
    let request = home.ask_to_install();
    let id = format!("provider-install-request:{TEST_CIDV1}");
    let entry = home.entry(&id).await;
    assert_eq!(entry["outside"], json!(["example"]));
    let labels: Vec<_> = entry["facts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|fact| fact["label"].clone())
        .collect();
    assert_eq!(
        json!(labels),
        json!([
            "Scheme",
            "Operations",
            "Asks",
            "Rights",
            "Bundle CID",
            "Publisher"
        ])
    );

    let question = home.ask(&id, "approve").await.unwrap();
    let step = question.passkey.as_ref().unwrap();
    assert_eq!(
        (step.operation, &step.request),
        (install::APPROVE, &request)
    );
    let page = question.for_the_page();
    assert_eq!(page["passkey"]["operation"], install::APPROVE);
    assert_eq!(page["passkey"]["request"], request);
    // The facts stand on the page in place of the body, so it comes once.
    assert_eq!(page["request"]["facts"], entry["facts"]);
    assert_eq!(page["request"]["body"], "");
    assert_eq!(
        kind(home.yes(&id, "approve", json!({})).await),
        "denied",
        "no passkey, no yes"
    );
    let question = home.ask(&id, "approve").await.unwrap();
    let passkey = home.passkey(&question);

    // The publisher changes the request while the question stands.
    let mut other: InstallRequest = serde_json::from_value(request.clone()).unwrap();
    other.rights = vec!["storage".into(), "keys".into()];
    install::plant_pending_install_for_test(home.dir.path(), other.clone());
    let refused = home.yes(&id, "approve", passkey.clone()).await.unwrap_err();
    assert_eq!(refused.kind, "conflict", "{refused:?}");
    assert!(refused.text.contains("changed after it was shown"));
    assert!(!step_up_was_spent(home.dir.path()));
    let marked = json!({ "id": id, "answer": "approve", "mark": entry["mark"] });
    let refused = service::question(&home.state, &home.owner, &marked).await;
    assert_eq!(
        kind(refused),
        "conflict",
        "the app shows the earlier request"
    );

    // The new one gets its own question, its own passkey step and its own yes.
    let question = home.ask(&id, "approve").await.unwrap();
    assert_eq!(
        question.passkey.as_ref().unwrap().request,
        serde_json::to_value(&other).unwrap()
    );
    assert_eq!(
        kind(home.yes(&id, "approve", passkey).await),
        "denied",
        "the proof was for the other one"
    );
    let question = home.ask(&id, "approve").await.unwrap();
    let passkey = home.passkey(&question);
    let done = home.yes(&id, "approve", passkey).await.unwrap();
    assert_eq!(done.message, "Install request approved.");
    assert!(home.list().await.is_empty());
    install::with_store(home.dir.path(), false, |store| {
        assert_eq!(store.grants[TEST_CIDV1].request, other);
        Ok(((), false))
    })
    .unwrap();
}

#[tokio::test]
async fn browser_is_allowed_turned_off_and_asked_for_again() {
    let home = Home::new();
    let id = "browser-internet:permission";
    gateway_browser_internet::ask_again(&home.state, &home.owner)
        .await
        .unwrap();
    let entry = home.entry(id).await;
    assert_eq!(entry["title"], "Allow Browser to open websites?");
    assert_eq!(entry["severity"], "attention");
    let done = home
        .call("refuse", json!({ "id": id, "answer": "deny" }))
        .await
        .unwrap();
    assert_eq!(done["message"], "Not allowed.");

    // The refusal is shown, and a yes to it asks for a new request first.
    let refused = home.entry(id).await;
    assert_eq!(
        refused["body"],
        "Browser cannot open websites. Not allowed."
    );
    assert_eq!(refused["on"], refused["at"]);
    let question = home.ask(id, "allow").await.unwrap();
    assert_eq!(question.title, "Allow Browser to open websites?");
    assert_eq!(
        question.passkey.as_ref().unwrap().operation,
        "browser.internet.grant"
    );
    let text = question.passkey.as_ref().unwrap().request["text"]
        .as_str()
        .unwrap();
    assert_eq!(
        question.body, text,
        "the passkey approves the text that is shown"
    );
    let passkey = home.passkey(&question);
    let done = home.yes(id, "allow", passkey).await.unwrap();
    assert!(
        done.message.starts_with("Browser can open websites."),
        "{}",
        done.message
    );
    assert_eq!(done.opens.unwrap().app, "browser");

    // Taking it away asks first, and needs the passkey too.
    let off = json!({ "id": id, "answer": "off" });
    assert_eq!(kind(home.call("refuse", off).await), "denied");
    let question = home.ask(id, "off").await.unwrap();
    assert!(
        question.danger
            && question
                .sure
                .unwrap()
                .starts_with("Turn off web access for Browser?")
    );
    assert_eq!(
        (question.yes.as_str(), question.no),
        ("Turn off web access", "Cancel")
    );
    assert_eq!(
        question.passkey.as_ref().unwrap().operation,
        "browser.internet.revoke"
    );
    let passkey = home.passkey(&question);
    let done = home.yes(id, "off", passkey).await.unwrap();
    assert_eq!(done.message, "Browser cannot open websites. Turned off.");
    assert_eq!(home.entry(id).await["answers"][0]["id"], "allow");
}

#[tokio::test]
async fn walletconnect_is_allowed_and_turned_off() {
    let home = Home::new();
    let id = "walletconnect-internet:permission";
    gateway_walletconnect::ask_again(&home.state, &home.owner)
        .await
        .unwrap();
    assert_eq!(
        home.entry(id).await["title"],
        "Allow WalletConnect to connect wallets?"
    );
    let question = home.ask(id, "allow").await.unwrap();
    let passkey = home.passkey(&question);
    let done = home.yes(id, "allow", passkey).await.unwrap();
    assert_eq!(done.opens.unwrap().app, "wallet-walletconnect");
    let question = home.ask(id, "off").await.unwrap();
    assert!(question.sure.is_some());
    let passkey = home.passkey(&question);
    let done = home.yes(id, "off", passkey).await.unwrap();
    assert_eq!(done.message, "WalletConnect is off on this Home.");
    // A no to it, after a new request.
    let question = home.ask(id, "allow").await.unwrap();
    assert_eq!(
        question.passkey.as_ref().unwrap().operation,
        "walletconnect.internet.grant"
    );
    home.call("refuse", json!({ "id": id })).await.unwrap();
    assert_eq!(kind(home.yes(id, "allow", json!({})).await), "conflict");
}

/// Parts of a long Inbox come from one look at it, inside the limit of an
/// answer, and thousands become read with one call for each 500.
#[tokio::test]
async fn thousands_of_entries_come_in_parts_and_are_read_together() {
    let home = Home::new();
    let many: Vec<_> = (0..3_000u64)
        .map(|at| {
            let mut entry = news(&format!("note-{at}"), 1_700_000_000 + at);
            entry["body"] = "Something happened, and this is what it was. "
                .repeat(20)
                .into();
            entry
        })
        .collect();
    home.keep(many.into());
    let (mut from, mut seen, mut parts) = (0, Vec::new(), 0);
    let mut at = Value::Null;
    loop {
        let part = home
            .call("list", json!({ "from": from, "at": at }))
            .await
            .unwrap();
        assert!(
            part.to_string().len() <= 1024 * 1024,
            "one answer is at most 1 MiB"
        );
        assert_eq!(
            (&part["total"], &part["unread"]),
            (&json!(3_000), &json!(3_000))
        );
        let entries = part["entries"].as_array().unwrap();
        assert!(!entries.is_empty() && entries.len() <= 500);
        seen.extend(
            entries
                .iter()
                .map(|entry| entry["id"].as_str().unwrap().to_string()),
        );
        parts += 1;
        at = part["at"].clone();
        match part["next"].as_u64() {
            Some(next) => from = next,
            None => break,
        }
    }
    let newest_first: Vec<_> = (0..3_000).rev().map(|at| format!("note-{at}")).collect();
    assert_eq!(seen, newest_first);
    assert!(parts >= 6, "{parts} parts");

    for ids in seen.chunks(500) {
        home.call("seen", json!({ "ids": ids })).await.unwrap();
    }
    let read = home.call("list", json!({ "max": 1 })).await.unwrap();
    assert_eq!((&read["unread"], &read["next"]), (&json!(0), &json!(1)));
    assert_eq!(read["entries"][0]["read"], true);
    // What the app holds is an earlier look, and a later part of it is not mixed in.
    let stale = home.call("list", json!({ "from": 500, "at": at })).await;
    assert_eq!(kind(stale), "conflict");
    home.call("dismiss", json!({ "id": "note-7" }))
        .await
        .unwrap();
    assert_eq!(
        home.call("list", json!({ "max": 1 })).await.unwrap()["total"],
        2_999
    );
}

/// News in the place of what the app shows was not seen, and is not put away.
#[tokio::test]
async fn a_newer_entry_in_the_same_place_stays_new() {
    let home = Home::new();
    home.keep(json!([news("messages", 5)]));
    let shown = home.call("list", json!({})).await.unwrap()["entries"][0].take();
    let mark = shown["mark"].clone();
    home.keep(json!([news("messages", 9)]));
    let one = json!({ "id": "messages", "mark": mark });
    home.call("seen", one.clone()).await.unwrap();
    home.call("seen", json!({ "ids": ["messages"], "marks": [mark] }))
        .await
        .unwrap();
    home.call("dismiss", one).await.ok();
    let now = home.call("list", json!({})).await.unwrap();
    assert_eq!((&now["total"], &now["unread"]), (&json!(1), &json!(1)));
    for wrong in [
        json!({ "ids": ["messages"], "marks": [] }),
        json!({ "ids": ["messages"], "marks": 1 }),
        json!({ "id": "messages", "mark": 5 }),
    ] {
        assert_eq!(kind(home.call("seen", wrong).await), "invalid");
    }
    let newest = now["entries"][0]["mark"].clone();
    home.call("seen", json!({ "ids": ["messages"], "marks": [newest] }))
        .await
        .unwrap();
    assert_eq!(home.call("list", json!({})).await.unwrap()["unread"], 0);
}

/// One very long request keeps nobody from the others, and Home asks about all
/// of it.
#[tokio::test]
async fn a_very_long_request_stands_beside_the_others_and_is_asked_whole() {
    let home = Home::new();
    home.keep(json!([news("before", 1), news("after", 1_800_000_000)]));
    let body = format!("{}The last word.", "a \"right\"\n".repeat(150_000));
    crate::notifications::upsert_external_http_request(
        home.dir.path(),
        WALLET_PRICE_HTTP_REQUEST_ID,
        "wallet",
        "Wallet wants to show prices",
        &body,
        WALLET_PRICE_HTTP_APPROVE_ACTION_ID,
        1_700_000_000,
    )
    .unwrap();
    let (mut from, mut told) = (Some(0), Vec::new());
    while let Some(next) = from {
        let part = home.call("list", json!({ "from": next })).await.unwrap();
        assert!(part.to_string().len() <= 1024 * 1024, "over 1 MiB");
        told.extend(part["entries"].as_array().unwrap().iter().cloned());
        from = part["next"].as_u64();
    }
    let names: Vec<_> = told.iter().map(|entry| entry["id"].clone()).collect();
    assert_eq!(names, ["after", PRICES, "before"]);
    let of = |entry: &Value| (entry["cut"].clone(), entry["body"].as_str().unwrap().len());
    assert_eq!(of(&told[0]), (Value::Null, "Something happened.".len()));
    let (cut, length) = of(&told[1]);
    assert!(cut == true && (100_000..body.len()).contains(&length));

    let page = home.ask(PRICES, "approve").await.unwrap().for_the_page();
    assert_eq!(page["request"]["body"], body.as_str());
    assert!(
        page.to_string().len() < 2 * 1024 * 1024 - 1024,
        "one message of Home carries the whole question"
    );
    home.yes(PRICES, "approve", json!({})).await.unwrap();
}

/// A request to use a hosted AI provider is a record of the owner and no
/// notification. It stands in the same list, and Home asks about it the same way.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn a_hosted_request_is_approved_and_ended_in_homes_question() {
    use crate::api::model_provider_egress_decision::{self as egress, EgressScope};
    let home = Home::new();
    crate::api::seed_model_provider_operator_offers_for_test(home.dir.path(), vec![]).unwrap();
    let scope = EgressScope {
        offer_id: "validation:openrouter".into(),
        effect: "validate_models".into(),
        method: "GET".into(),
        url: "http://127.0.0.1:9999/models".into(),
        origin: "http://127.0.0.1:9999".into(),
        recipient: "127.0.0.1".into(),
        payer: "this Home".into(),
        provider: "OpenRouter".into(),
        purpose: "Load hosted model choices".into(),
        configuration_id: "a".repeat(64),
    };
    let owner = Some(home.authority.proof_binding_id.as_str());
    let id = egress::request(home.dir.path(), &scope, owner).unwrap();
    let id = format!("external-http-request:{id}");
    let state = |word: &str| format!("OpenRouter route · {word}");
    let entry = home.entry(&id).await;
    assert_eq!(entry["title"], state("Pending"));
    assert_eq!(entry["waits"], true);

    let question = home.ask(&id, "approve").await.unwrap().for_the_page();
    assert_eq!(question["request"]["facts"], entry["facts"]);
    home.yes(&id, "approve", json!({})).await.unwrap();
    let entry = home.entry(&id).await;
    assert_eq!(entry["title"], state("Approved"));
    assert_eq!(entry["can_refuse"], false);
    for answer in [json!({ "id": id }), json!({ "id": id, "answer": "end" })] {
        assert_eq!(kind(home.call("refuse", answer).await), "denied");
    }
    assert_eq!(home.entry(&id).await["title"], state("Approved"));
    assert!(home.ask(&id, "end").await.unwrap().sure.is_some());
    home.yes(&id, "end", json!({})).await.unwrap();
    let entry = home.entry(&id).await;
    assert_eq!(entry["title"], state("Ended"));
    assert_eq!(entry["answers"], json!([]));

    // A start of Home ends what was allowed. The next question says so first, and one yes
    // is enough.
    let scope = EgressScope {
        configuration_id: "b".repeat(64),
        ..scope
    };
    let sentence = json!({ "label": "", "value": "Home was started again. Allow it once more." });
    let first = egress::request(home.dir.path(), &scope, owner).unwrap();
    egress::approve(home.dir.path(), &first, &home.authority.proof_binding_id).unwrap();
    egress::home_starts(home.dir.path());
    let over = home.entry(&format!("external-http-request:{first}")).await;
    assert_eq!(over["title"], state("Expired"));
    assert_eq!(over["answers"], json!([]));
    let lines = over["facts"].as_array().unwrap();
    assert!(
        lines.iter().all(|line| line["label"] != "Expires"),
        "{over}"
    );
    let id = egress::request(home.dir.path(), &scope, owner).unwrap();
    assert_ne!(id, first);
    let id = format!("external-http-request:{id}");
    let entry = home.entry(&id).await;
    assert_eq!(entry["title"], state("Pending"));
    assert_eq!(entry["facts"][0], sentence);
    let lines = entry["facts"].as_array().unwrap();
    assert!(
        lines.iter().any(|line| line["label"] == "Expires"),
        "{entry}"
    );
    let question = home.ask(&id, "approve").await.unwrap().for_the_page();
    assert_eq!(question["request"]["facts"], entry["facts"]);
    home.yes(&id, "approve", json!({})).await.unwrap();
    let entry = home.entry(&id).await;
    assert_eq!(entry["title"], state("Approved"));
    assert_ne!(entry["facts"][0], sentence);
}

/// What 2.0.2 and 3.0 stored is shown as it was: read or new, put away or not.
#[tokio::test]
async fn entries_of_earlier_versions_are_all_there() {
    let home = Home::new();
    home.keep(json!([
        // 2.0.2 wrote every one of these fields and no other.
        {
            "id": "wallet-note-1", "source_app": "wallet", "kind": "wallet_note", "title": "Read before",
            "body": "From 2.0.2.", "action_ref": null, "created_at": 1_700_000_001u64, "expires_at": null,
            "severity": "info", "read": true, "acted": false, "dismissed": false,
        },
        {
            "id": PRICES, "source_app": "wallet", "kind": "external_http_request", "title": "Show prices",
            "body": "From 2.0.2 as well.", "created_at": 1_700_000_002u64, "severity": "attention",
            "action_ref": { "app": "wallet", "action_id": WALLET_PRICE_HTTP_APPROVE_ACTION_ID },
            "expires_at": null, "read": false, "acted": false, "dismissed": false,
        },
        {
            "id": "wallet-note-2", "source_app": "wallet", "kind": "wallet_note", "title": "Put away",
            "body": "x", "created_at": 1_700_000_003u64, "severity": "info", "dismissed": true,
        },
        // 3.0 also keeps whose it is and what was put away when.
        {
            "id": "direct-message:c1", "source_app": "chat-room", "kind": "direct_message", "title": "Mona",
            "body": "Mona sent you a message.", "created_at": 1_700_000_004u64, "severity": "info",
            "owner_profile_did": "did:key:somebody-else", "message_seq": 4, "dismissed_at": null,
        },
    ]));
    let entries = home.list().await;
    let shown: Vec<_> = entries
        .iter()
        .map(|entry| {
            (
                entry["id"].as_str().unwrap(),
                entry["read"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(shown, [(PRICES, false), ("wallet-note-1", true)]);
    home.call("seen", json!({ "ids": [PRICES, "direct-message:c1"] }))
        .await
        .unwrap();
    assert_eq!(home.entry(PRICES).await["read"], true);
    assert_eq!(
        home.entry(PRICES).await["waits"],
        true,
        "read is not answered"
    );
    let store = "localhost://Local/Shared/System/Notifications/notifications.json";
    let kept = std::fs::read(rooted_localhost_fs_path(home.dir.path(), store).unwrap()).unwrap();
    let kept: Value = serde_json::from_slice(&kept).unwrap();
    assert_eq!(
        kept["entries"].as_array().unwrap().len(),
        4,
        "nothing is lost"
    );
    assert_eq!(
        kept["entries"][3]["read"], false,
        "another person's message stays new"
    );
}

/// Another account of this Home sees none of the owner's requests, and cannot
/// answer one whose name it knows.
#[tokio::test]
async fn a_guest_has_an_inbox_of_their_own() {
    let mut home = Home::new();
    home.ask_for_prices();
    home.ask_to_install();
    assert_eq!(home.list().await.len(), 2);
    let guest = passkey_authority_with_name_role_credential(
        home.dir.path(),
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "guest-passkey",
    );
    home.owner = context_of(&guest);
    assert!(home.list().await.is_empty());
    assert_eq!(
        kind(home.call("refuse", json!({ "id": PRICES })).await),
        "not-found"
    );
    let install = format!("provider-install-request:{TEST_CIDV1}");
    assert_eq!(kind(home.ask(&install, "approve").await), "not-found");
}

/// Sign-out ends every operation, also a question that already stands.
#[tokio::test]
async fn nothing_is_answered_after_sign_out() {
    let home = Home::new();
    home.ask_for_prices();
    home.ask(PRICES, "approve").await.unwrap();
    let list = home.call("list", json!({ "max": 1 })).await.unwrap();
    let now = crate::auth::now_ts();
    crate::auth::revoke_session_grant(home.dir.path(), &home.authority.session_id, now).unwrap();
    for (operation, params) in [
        ("list", json!({})),
        ("list", json!({ "at": list["at"] })),
        ("seen", json!({ "id": PRICES })),
        ("dismiss", json!({ "id": PRICES })),
        ("refuse", json!({ "id": PRICES })),
    ] {
        assert_eq!(
            kind(home.call(operation, params).await),
            "denied",
            "{operation}"
        );
    }
    assert_eq!(kind(home.ask(PRICES, "approve").await), "denied");
    assert_eq!(kind(home.yes(PRICES, "approve", json!({})).await), "denied");
    let policy = crate::notifications::load_summary(home.dir.path()).unwrap();
    assert_eq!(policy.entries.len(), 1, "the request still waits");
}

/// The passkey step is made with a launch of Inbox of this sign-in. A launch of
/// another sign-in, of another app, or none at all is refused.
#[tokio::test]
async fn the_passkey_step_counts_for_the_same_sign_in() {
    let home = Home::new();
    let request = home.ask_to_install();
    let id = format!("provider-install-request:{TEST_CIDV1}");
    let dir = home.dir.path();
    let of = |app: &str, authority: &TestPasskeyAuthority| {
        let page = projection_launch_token_for_authority_context(dir, app, authority);
        let proof = step_up_token_for_app_context(dir, app, &page, install::APPROVE, &request);
        json!({ "token": proof, "launch": page })
    };
    let params = json!({ "id": id, "answer": "approve" });
    let other = passkey_authority(dir);
    let mut forged = of(INBOX_CAPSULE_ID, &home.authority);
    forged["launch"] = "not a launch".into();
    for wrong in [
        of(INBOX_CAPSULE_ID, &other),
        of(WALLET_CAPSULE_ID, &home.authority),
        forged,
    ] {
        home.ask(&id, "approve").await.unwrap();
        let refused = service::settle(&home.state, &home.owner, &params, proof(&wrong)).await;
        assert_eq!(kind(refused), "denied");
    }
    let question = home.ask(&id, "approve").await.unwrap();
    let step = question.passkey.as_ref().unwrap();
    let standing = json!({ "operation": step.operation, "request": step.request });
    let of_question = service::step_of(&home.state, &home.owner, &params);
    assert_eq!(of_question, Some(standing));
    assert_eq!(
        service::step_of(&home.state, &context_of(&other), &params),
        None
    );
    let consent = of(INBOX_CAPSULE_ID, &home.authority);
    let done = service::settle(&home.state, &home.owner, &params, proof(&consent)).await;
    assert_eq!(done.unwrap().message, "Install request approved.");
}

/// A question belongs to the session it was asked in.
#[tokio::test]
async fn a_question_is_not_for_another_session() {
    let home = Home::new();
    home.ask_for_prices();
    home.ask(PRICES, "approve").await.unwrap();
    let other = passkey_authority(home.dir.path());
    assert_ne!(other.session_id, home.authority.session_id);
    let params = json!({ "id": PRICES, "answer": "approve" });
    let refused = service::settle(&home.state, &context_of(&other), &params, None).await;
    assert_eq!(kind(refused), "conflict");
    assert_eq!(home.list().await.len(), 1);
}
