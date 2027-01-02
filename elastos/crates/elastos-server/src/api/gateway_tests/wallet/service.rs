//! The service `wallet` that the sealed Wallet app talks to.
#![cfg(unix)]

use super::super::*;
use elastos_compute::providers::screen::words::{
    operations, Kind, Refused, Service, Why, MAX_ANSWER,
};
use gateway_wallet_service::{
    age_for_test, answer, ended, finish_yes_for_test, hold_yes_for_test, put as put_question,
    question, settle, Done, Proof, Question,
};

const TO: &str = "0x2222222222222222222222222222222222222222";
const LINKED: &str = "0x3333333333333333333333333333333333333333";
const BITCOIN: &str = "bip122:000000000019d6689c085ae165831e93";

/// A Home with a wallet in memory, and the person who opened the app.
struct ServiceHome {
    dir: tempfile::TempDir,
    state: GatewayState,
    wallet: Arc<RecordingWalletProvider>,
    context: HomeLaunchTokenContext,
}

impl ServiceHome {
    async fn new() -> Self {
        Self::of(crate::auth::RuntimePrincipalRole::Admin).await
    }

    async fn of(role: crate::auth::RuntimePrincipalRole) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority_with_name_role(dir.path(), None, role);
        crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
        let apps = [WALLET_CAPSULE_ID, HOME_CAPSULE_ID];
        let token = app_token_for_authority_apps(dir.path(), WALLET_CAPSULE_ID, &authority, &apps);
        let launch = require_carried_home_launch_token(dir.path(), &token, &[WALLET_CAPSULE_ID]);
        let context = launch.unwrap().context;
        let (state, wallet) = wallet_chain_test_state_with_observer(dir.path()).await;
        Self {
            dir,
            state,
            wallet,
            context,
        }
    }

    /// A new sign-in on this Home, of the person whose passkey this is.
    fn sign_in(&self, passkey: &str) -> HomeLaunchTokenContext {
        let (dir, role) = (self.dir.path(), crate::auth::RuntimePrincipalRole::Admin);
        let authority = passkey_authority_with_name_role_credential(dir, None, role, passkey);
        let apps = [WALLET_CAPSULE_ID, HOME_CAPSULE_ID];
        let token = app_token_for_authority_apps(dir, WALLET_CAPSULE_ID, &authority, &apps);
        let launch = require_carried_home_launch_token(dir, &token, &[WALLET_CAPSULE_ID]);
        launch.unwrap().context
    }

    /// The same person in a second sign-in, and somebody else on this Home.
    fn later_and_second(&self) -> [HomeLaunchTokenContext; 2] {
        let later = self.sign_in("gateway-test-passkey");
        assert_eq!(later.principal_id(), self.context.principal_id());
        assert_ne!(later.session_id(), self.context.session_id());
        let second = self.sign_in("gateway-test-second-person");
        assert_ne!(second.principal_id(), self.context.principal_id());
        [later, second]
    }

    async fn ask(&self, operation: &str, params: Value) -> Result<Value, Refused> {
        answer(&self.state, &self.context, operation, params).await
    }

    async fn told(&self, operation: &str, params: Value) -> Value {
        let told = self.ask(operation, params).await;
        told.unwrap_or_else(|why| panic!("{operation}: {why:?}"))
    }

    async fn asked(&self, operation: &str, params: Value) -> Result<Question, Refused> {
        question(&self.state, &self.context, operation, params).await
    }

    /// The person says yes with their passkey.
    async fn yes(&self, question: Question) -> Result<Done, Refused> {
        let step = question.passkey.clone();
        let proof = Proof {
            step_up_token: step.map_or(String::new(), |step| {
                self.passkey(&question.app_token, step.operation, &step.request)
            }),
            ..Proof::default()
        };
        settle(&self.state, &self.context, question, proof).await
    }

    fn passkey(&self, token: &str, operation: &str, request: &Value) -> String {
        step_up_token_for_app_context(
            self.dir.path(),
            WALLET_CAPSULE_ID,
            token,
            operation,
            request,
        )
    }

    async fn create(&self, kind: &str, label: &str) -> Value {
        self.told("create", json!({"kind": kind, "label": label}))
            .await;
        let read = self.told("read", json!({})).await;
        read["accounts"].as_array().unwrap().last().unwrap().clone()
    }

    async fn link(&self, address: &str) {
        self.wallet.provider.accounts.lock().await.push(json!({
            "account_id": "linked", "principal_id": self.context.principal_id(),
            "chain_namespace": "eip155:20", "address": address, "proof_type": "siwe",
            "connector_id": "wallet-metamask", "wallet_display_name": "Rab\u{202e}by", "linked_at": 5,
            "proof_binding_id": "proof:wallet:siwe:eip155:20:0x3333333333333333333333333333333333333333",
        }));
    }

    async fn approval(&self, id: &str, more: Value) {
        let mut request = json!({
            "schema": "elastos.wallet.approval_request/v1",
            "request_id": id, "status": "pending", "intent": "browser_personal_sign",
            "capsule_id": "browser", "resource": "elastos://wallet/x", "reason": "Sign\u{202e} in",
            "account_id": "a", "address": LINKED, "proof_type": "managed_evm",
            "principal_id": self.context.principal_id(), "session_id": self.context.session_id(),
            "created_at": 10, "expires_at": u64::MAX,
        });
        request
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        if let Some(payload) = request
            .get("payload")
            .filter(|_| more.get("payload_hash").is_none())
        {
            let digest = Sha256::digest(serde_json::to_vec(payload).unwrap());
            request["payload_hash"] = json!(format!("0x{digest:x}"));
        }
        self.wallet.provider.approvals.lock().await.push(request);
    }

    async fn message(&self, id: &str, text: &str) {
        let payload = json!({"schema": "elastos.browser.wallet-signature-request/v1",
            "method": "personal_sign", "address": LINKED, "message": text});
        self.approval(id, json!({"payload": payload})).await;
    }
}

fn payment(account: &Value, amount: &str) -> Value {
    json!({"id": account["account_id"], "chain_namespace": "eip155:20", "to": TO, "amount": amount})
}

fn with(mut params: Value, field: &str, value: Value) -> Value {
    params[field] = value;
    params
}

fn kind_of<T>(result: Result<T, Refused>) -> Option<Why> {
    result.err().map(|refused| refused.why)
}

#[tokio::test]
async fn every_operation_has_one_way_and_unknown_ones_none() {
    let home = ServiceHome::new().await;
    for (name, which) in operations(Service::Wallet) {
        if name.starts_with("phone-") {
            continue;
        }
        // An app cannot do by itself what Home asks the person for.
        let refusal = home.ask(name, json!({"unknown": 1})).await.unwrap_err();
        let asks = *which == Kind::HomeAsks;
        assert_eq!(
            refusal.why,
            if asks { Why::Denied } else { Why::Invalid },
            "{name}"
        );
        let question = home.asked(name, json!({"unknown": 1})).await;
        assert_eq!(
            kind_of(question),
            Some(if asks { Why::Invalid } else { Why::NotFound }),
            "{name}"
        );
    }
    assert_eq!(
        kind_of(home.ask("export", json!({})).await),
        Some(Why::NotFound)
    );
}

/// What a visitor would leave behind is refused here as on the pages.
#[tokio::test]
async fn a_visitor_reads_and_changes_nothing() {
    let home = ServiceHome::of(crate::auth::RuntimePrincipalRole::Guest).await;
    crate::host_trust::seed_for_test(home.dir.path(), true);
    home.told("read", json!({})).await;
    for (name, which) in operations(Service::Wallet) {
        if name.starts_with("phone-") {
            continue;
        }
        let answers = match which {
            Kind::Read => continue,
            Kind::Change => home.ask(name, json!({})).await.err(),
            Kind::HomeAsks => home.asked(name, json!({})).await.err(),
        };
        let refused = answers.unwrap();
        assert_eq!(refused.why, Why::Denied, "{name}");
        assert_eq!(refused.said, "Guests cannot save on this Home.", "{name}");
    }
}

#[tokio::test]
async fn an_empty_wallet_is_ready_and_empty() {
    let home = ServiceHome::new().await;
    let read = home.told("read", json!({})).await;
    assert_eq!(read["ready"], true);
    assert_eq!(read["accounts"], json!([]));
    assert_eq!(read["view"], json!({"hidden": false, "currency": "usd"}));
    assert_eq!(read["connections"]["metamask"], true);
    let requests = home.told("requests", json!({})).await;
    assert_eq!(
        requests,
        json!({"ready": true, "total": 0, "waiting": [], "requests": []})
    );
    for (operation, params) in [
        ("receive", json!({"id": "a"})),
        ("default", json!({"id": "a"})),
        ("request", json!({"id": "a"})),
    ] {
        assert_eq!(
            kind_of(home.ask(operation, params).await),
            Some(Why::NotFound),
            "{operation}"
        );
    }
    assert_eq!(
        kind_of(home.asked("remove", json!({"id": "a"})).await),
        Some(Why::NotFound)
    );
}

#[tokio::test]
async fn addresses_are_made_named_and_received_on() {
    let home = ServiceHome::new().await;
    let account = home.create("evm", "Main").await;
    assert_eq!(
        (&account["label"], &account["chain_namespace"]),
        (&json!("Main"), &json!("eip155:20"))
    );
    let id = json!({"id": account["account_id"]});
    home.told("rename", with(id.clone(), "label", json!("Travel")))
        .await;
    home.told("default", id.clone()).await;
    let read = home.told("read", json!({})).await;
    assert_eq!(read["accounts"][0]["label"], "Travel");
    let intents: Vec<&Value> = read["default_accounts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["intent"])
        .collect();
    assert!(
        intents.contains(&&json!("transaction_intent")),
        "{intents:?}"
    );
    let receive = home.told("receive", id).await;
    assert_eq!(receive["address"], account["address"]);
    let code = receive["code"].as_array().unwrap();
    assert!(
        code.len() >= 21
            && code
                .iter()
                .all(|line| line.as_str().unwrap().len() == code.len())
    );
    assert_eq!(
        kind_of(
            home.ask("create", json!({"kind": "solana", "label": "x"}))
                .await
        ),
        Some(Why::Invalid)
    );
    // A name from another wallet cannot turn round the words beside it.
    home.link(LINKED).await;
    let read = home.told("read", json!({})).await;
    assert_eq!(read["accounts"][1]["wallet_display_name"], "Rab⟦U+202E⟧by");
}

#[tokio::test]
async fn thousands_of_addresses_come_in_answers_that_home_lets_through() {
    let home = ServiceHome::new().await;
    let many = |at: usize| {
        json!({
            "account_id": format!("many-{at}"), "principal_id": home.context.principal_id(),
            "chain_namespace": "eip155:20", "address": format!("0x{at:040x}"),
            "proof_type": "managed_evm", "label": format!("Customer {at}"), "linked_at": at,
        })
    };
    let accounts = &home.wallet.provider.accounts;
    accounts.lock().await.extend((0..7_000).map(many));
    let (mut names, mut parts, mut asks) = (Vec::new(), 0, json!({}));
    loop {
        let read = home.told("read", asks).await;
        assert!(
            read.to_string().len() <= MAX_ANSWER,
            "part {parts} is too long"
        );
        assert_eq!(read["ready"], true);
        let rows = read["accounts"].as_array().unwrap();
        names.extend(rows.iter().map(|row| row["account_id"].clone()));
        parts += 1;
        if read["more"] == false {
            break;
        }
        // One that goes meanwhile moves no other out of the list.
        accounts.lock().await.remove(0);
        asks = json!({"after": names.last()});
    }
    assert!(parts > 1, "one answer does not hold them");
    let whole: Vec<Value> = (0..7_000).map(|at| json!(format!("many-{at}"))).collect();
    assert_eq!(names, whole, "each of them once, in their order");
    // The end of the list, and an address that is not in it.
    let end = home.told("read", json!({"after": names.last()})).await;
    assert_eq!(
        (&end["accounts"], &end["more"]),
        (&json!([]), &json!(false))
    );
    let gone = home.ask("read", json!({"after": "many-0"})).await;
    assert_eq!(kind_of(gone), Some(Why::NotFound));
}

#[tokio::test]
async fn the_view_is_kept_for_its_person() {
    let home = ServiceHome::new().await;
    // What the person chose on the page of Wallet holds here, and the other way.
    let on_the_page = |change: Value| {
        let change = serde_json::from_value(change).unwrap();
        save_view(home.dir.path(), &home.context, change).unwrap();
    };
    on_the_page(json!({"hidden": true}));
    let read = home.told("read", json!({})).await;
    assert_eq!(read["view"], json!({"hidden": true, "currency": "usd"}));
    home.told("view", json!({"currency": "ela"})).await;
    let read = home.told("read", json!({})).await;
    assert_eq!(read["view"], json!({"hidden": true, "currency": "ela"}));
    let page = wallet_view_for_test(home.dir.path(), &home.context);
    assert_eq!(page, json!({"hidden": true, "currency": "ela"}));
    assert_eq!(
        kind_of(home.ask("view", json!({"currency": "gold"})).await),
        Some(Why::Unavailable)
    );
    // A file that cannot be read shows no balance to whoever hid them.
    let mut files = vec![home.dir.path().to_path_buf()];
    let mut found = 0;
    while let Some(path) = files.pop() {
        if path.is_dir() {
            files.extend(
                std::fs::read_dir(&path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
        } else if path.ends_with("Wallet/view.json") {
            std::fs::write(&path, b"damaged").unwrap();
            found += 1;
        }
    }
    assert_eq!(found, 1);
    assert_eq!(home.told("read", json!({})).await["view"]["hidden"], true);
    // Another currency does not show again what was hidden.
    let view = home.told("view", json!({"currency": "ela"})).await;
    assert_eq!(view["view"]["hidden"], true);
}

#[tokio::test]
async fn balances_are_read_only_for_own_addresses() {
    let home = ServiceHome::new().await;
    let account = home.create("evm", "Main").await;
    let of = |chain: &str, address: &Value| json!({"chain_namespace": chain, "address": address});
    let own = &account["address"];
    let told = home
        .told(
            "balances",
            json!({"of": [of("eip155:20", own), of("eip155:8453", own)]}),
        )
        .await;
    let rows = told["balances"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["state"], "known", "{rows:?}");
    assert!(rows[0]["units"]
        .as_str()
        .unwrap()
        .bytes()
        .all(|byte| byte.is_ascii_digit()));
    for (of, why) in [
        (json!([of("eip155:20", &json!(TO))]), Why::Denied),
        (json!([of(BITCOIN, own)]), Why::Denied),
        (json!([]), Why::Invalid),
        (json!(vec![of("eip155:20", own); 33]), Why::Invalid),
    ] {
        assert_eq!(
            kind_of(home.ask("balances", json!({"of": of})).await),
            Some(why)
        );
    }
}

#[tokio::test]
async fn a_payment_that_leaves_too_little_for_the_fee_shows_what_can_be_sent() {
    let home = ServiceHome::new().await;
    let account = home.create("evm", "Main").await;
    let refusal = home
        .ask("prepare", payment(&account, "1000"))
        .await
        .unwrap_err();
    assert_eq!(refusal.why, Why::Invalid);
    assert_eq!(
        refusal.said,
        "You have 1000 ELA. The fee can be up to 0.000021 ELA. You can send up to 999.999979 ELA."
    );
}

#[tokio::test]
async fn a_payment_is_asked_and_signed_as_it_was_prepared() {
    let home = ServiceHome::new().await;
    let account = home.create("evm", "Main").await;
    let words = payment(&account, "0.5");
    let shown = home.told("prepare", words.clone()).await;
    assert_eq!(shown["address"], account["address"]);
    assert!(shown["review"]["parts"].to_string().contains("0.5 ELA"));
    // As numbers too, for what it is worth: 21000 units at 1 gwei.
    assert_eq!(shown["units"], "500000000000000000");
    assert_eq!(
        (&shown["fee_units"], &shown["coin"]),
        (&json!("21000000000000"), &json!("ELA"))
    );
    let named = with(words.clone(), "review_hash", shown["review_hash"].clone());
    // Another amount, another receiver, another hash, none: Home asks nothing.
    for (field, value) in [
        ("amount", json!("5")),
        ("to", json!(LINKED)),
        ("review_hash", json!("0x00")),
        ("review_hash", Value::Null),
    ] {
        let asked = home.asked("send", with(named.clone(), field, value)).await;
        assert_eq!(kind_of(asked), Some(Why::Conflict), "{field}");
    }
    // Home shows its own copy of the payment, word for word the app's.
    let question = home.asked("send", named.clone()).await.unwrap();
    assert_eq!(json!(question.parts), shown["review"]["parts"]);
    // Without the passkey nothing is signed.
    let refused = settle(&home.state, &home.context, question, Proof::default()).await;
    assert_eq!(kind_of(refused), Some(Why::Denied));
    // A proof for another payment is none for this one.
    let question = home.asked("send", named.clone()).await.unwrap();
    let mut other = question.passkey.clone().unwrap().request;
    other["amount"] = json!("5");
    let step_up_token = home.passkey(&question.app_token, "wallet.send", &other);
    let proof = Proof {
        step_up_token,
        ..Proof::default()
    };
    let refused = settle(&home.state, &home.context, question, proof).await;
    assert_eq!(kind_of(refused), Some(Why::Denied));
    assert!(
        home.wallet.provider.approvals.lock().await.is_empty(),
        "nothing was signed so far"
    );

    let question = home.asked("send", named.clone()).await.unwrap();
    let done = home.yes(question).await.unwrap();
    assert!(
        ["sent", "pending"].contains(&done.answer["state"].as_str().unwrap()),
        "{}",
        done.answer
    );
    assert!(done.answer["transaction_hash"]
        .as_str()
        .unwrap()
        .starts_with("0x"));
    // A payment that was shown is signed once.
    assert_eq!(
        kind_of(home.asked("send", named).await),
        Some(Why::Conflict)
    );
    let requests = home.told("requests", json!({})).await;
    assert_eq!(requests["total"], 1, "{requests}");
}

#[tokio::test]
async fn a_request_is_asked_with_all_that_it_signs() {
    let home = ServiceHome::new().await;
    home.message("r1", "I agree\u{202e}").await;
    let listed = home.told("requests", json!({})).await;
    assert_eq!(listed["waiting"][0]["reason"], "Sign⟦U+202E⟧ in");
    assert!(
        listed["waiting"][0].get("review_hash").is_none()
            && listed["waiting"][0].get("resource").is_none()
    );
    let request = home.told("request", json!({"id": "r1"})).await["request"].clone();
    assert_eq!(
        request["review"]["parts"][1],
        json!({"long": "I agree⟦U+202E⟧"})
    );
    let approve = json!({"id": "r1", "review_hash": request["review_hash"]});
    let other = with(approve.clone(), "review_hash", json!("0x00"));
    assert_eq!(
        kind_of(home.asked("approve", other).await),
        Some(Why::Conflict)
    );
    let question = home.asked("approve", approve.clone()).await.unwrap();
    let parts = json!(question.parts).to_string();
    for part in request["review"]["parts"].as_array().unwrap() {
        assert!(
            parts.contains(&part.to_string()),
            "Home asks with the same words: {part}"
        );
    }
    assert!(parts.contains("Signs with"));
    // The request became another one while the person read it.
    home.wallet.provider.approvals.lock().await.clear();
    home.message("r1", "I pay everything").await;
    assert_eq!(kind_of(home.yes(question).await), Some(Why::Conflict));
    let request = home.told("request", json!({"id": "r1"})).await["request"].clone();
    let approve = json!({"id": "r1", "review_hash": request["review_hash"]});
    let question = home.asked("approve", approve.clone()).await.unwrap();
    home.yes(question).await.unwrap();
    let listed = home.told("requests", json!({})).await;
    assert_eq!(
        (
            listed["waiting"].as_array().unwrap().len(),
            &listed["total"]
        ),
        (0, &json!(1))
    );
    assert_eq!(
        kind_of(home.asked("approve", approve).await),
        Some(Why::NotFound)
    );
}

#[tokio::test]
async fn what_home_cannot_show_it_does_not_ask() {
    let home = ServiceHome::new().await;
    let payload = json!({"method": "personal_sign", "address": LINKED, "message": "x"});
    let changed = json!({"payload": payload, "payload_hash": format!("0x{}", "0".repeat(64))});
    home.approval("changed", changed).await;
    home.approval("odd", json!({"intent": "publish_envelope", "payload": {}}))
        .await;
    home.approval(
        "theirs",
        json!({"proof_type": "siwe", "connector_id": "wallet-metamask"}),
    )
    .await;
    for id in ["changed", "odd", "theirs"] {
        let request = home.told("request", json!({"id": id})).await["request"].clone();
        assert!(
            request.get("review").is_none() && request.get("payload_hash").is_none(),
            "{id}"
        );
        let approve = json!({"id": id, "review_hash": format!("0x{}", "0".repeat(64))});
        assert_eq!(
            kind_of(home.asked("approve", approve).await),
            Some(Why::Invalid),
            "{id}"
        );
        assert_eq!(
            home.told("reject", json!({"id": id})).await,
            json!({"outcome": "rejected"})
        );
    }
}

/// Typed data of the largest size that Browser takes. Its one field is told
/// whole; a thousand fields under a long name are more than one answer holds.
#[tokio::test]
async fn typed_data_is_told_whole_or_not_at_all() {
    let home = ServiceHome::new().await;
    let long = "n".repeat(1_100);
    let text = json!({"types": {"EIP712Domain": [], "Note": [{"name": "text", "type": "string"}]},
        "primaryType": "Note", "domain": {}, "message": {"text": "a".repeat(32_300)}});
    let list = json!({"types": {"EIP712Domain": [], "Note": [{"name": long, "type": "uint8[]"}]},
        "primaryType": "Note", "domain": {}, "message": {long.as_str(): vec![1; 1_000]}});
    for (id, data) in [("text", text), ("list", list)] {
        let canonical = data.to_string();
        assert!(canonical.len() <= 32 * 1024);
        let payload = json!({"address": LINKED, "typed_data_canonical": canonical});
        let more = json!({"intent": "browser_typed_data_sign", "payload": payload});
        home.approval(id, more).await;
    }
    let text = home.told("request", json!({"id": "text"})).await["request"].clone();
    assert_eq!(
        text["review"]["parts"][4]["facts"][0]["value"],
        "a".repeat(32_300)
    );
    let approve = json!({"id": "text", "review_hash": text["review_hash"]});
    home.asked("approve", approve).await.unwrap();

    let list = home.told("request", json!({"id": "list"})).await;
    assert!(list.to_string().len() <= MAX_ANSWER);
    assert!(list["request"]["review"].is_null() && list["request"]["review_hash"].is_null());
    let approve = json!({"id": "list", "review_hash": "0x00"});
    assert_eq!(
        kind_of(home.asked("approve", approve).await),
        Some(Why::Invalid)
    );
    let told = home.told("reject", json!({"id": "list"})).await;
    assert_eq!(told["outcome"], "rejected");
}

#[tokio::test]
async fn another_wallet_gets_only_what_is_its_own() {
    let home = ServiceHome::new().await;
    home.message("own", "Hello").await;
    let theirs = json!({"proof_type": "siwe", "connector_id": "wallet-metamask"});
    home.approval("theirs", theirs.clone()).await;
    let mut money = theirs.clone();
    money["intent"] = json!("transaction_intent");
    home.approval("money", money).await;
    let mut done = theirs;
    done["status"] = json!("completed");
    home.approval("done", done).await;
    for (id, why) in [
        ("own", Why::Invalid),
        ("done", Why::NotFound),
        ("money", Why::Conflict),
        ("no", Why::NotFound),
    ] {
        let asked = home
            .asked("hand-over", json!({"id": id, "payload_hash": "0x00"}))
            .await;
        assert_eq!(kind_of(asked), Some(why), "{id}");
    }
    let question = home
        .asked("hand-over", json!({"id": "theirs"}))
        .await
        .unwrap();
    let step = question.wallet.clone().unwrap();
    assert_eq!(step.connector, WALLET_METAMASK_CAPSULE_ID);
    assert_eq!(
        step.action,
        json!({"kind": "approve", "approvalRequestId": "theirs", "linkedAddress": LINKED})
    );
    assert!(step.confirms.is_none() && question.passkey.is_none());
    let connection = require_carried_home_launch_token(
        home.dir.path(),
        &step.token,
        &[WALLET_METAMASK_CAPSULE_ID],
    );
    assert_eq!(
        connection.unwrap().context.session_id(),
        home.context.session_id()
    );
    // The page came back and saw that the wallet had done nothing. It can be asked again.
    let proof = Proof {
        not_signed: true,
        ..Proof::default()
    };
    let nothing = settle(&home.state, &home.context, question, proof).await;
    assert_eq!(kind_of(nothing), Some(Why::Unavailable));

    let question = home
        .asked("connect", json!({"wallet": "metamask"}))
        .await
        .unwrap();
    assert_eq!(
        question.wallet.as_ref().unwrap().action,
        json!({"kind": "link"})
    );
    assert_eq!(kind_of(home.yes(question).await), Some(Why::Unavailable));
    home.link(LINKED).await;
    let question = home
        .asked("connect", json!({"wallet": "metamask"}))
        .await
        .unwrap();
    // One more address of it: the wallet asks which, and not for the same again.
    assert_eq!(
        question.wallet.as_ref().unwrap().action,
        json!({"kind": "link", "known": [LINKED]})
    );
    assert!(json!(question.parts)
        .to_string()
        .contains("that is not here yet"));
    // Home could not show the question. The address from before is no answer to it.
    let never_shown = Proof {
        not_signed: true,
        ..Proof::default()
    };
    let unseen = home.asked("connect", json!({"wallet": "metamask"})).await;
    let unseen = settle(&home.state, &home.context, unseen.unwrap(), never_shown).await;
    assert_eq!(kind_of(unseen), Some(Why::Unavailable));
    home.yes(question).await.unwrap();
    assert_eq!(
        kind_of(home.asked("connect", json!({"wallet": "other"})).await),
        Some(Why::Invalid)
    );
}

/// Home stopped before the other wallet showed its question. That is no "no" of
/// the wallet, and it is not unknown either.
#[tokio::test]
async fn a_wallet_that_was_not_asked_is_not_said_to_have_answered() {
    let home = ServiceHome::new().await;
    let theirs = json!({"proof_type": "siwe", "connector_id": "wallet-metamask"});
    home.approval("theirs", theirs).await;
    let hand_over = || home.asked("hand-over", json!({"id": "theirs"}));
    let mut said = Vec::new();
    for (status, reason) in [
        (
            "rejected",
            json!(elastos_wallet_contract::CONNECTOR_NOT_ASKED_REASON),
        ),
        (
            "rejected",
            json!(elastos_wallet_contract::CONNECTOR_DECLINED_REASON),
        ),
        ("approved", Value::Null),
    ] {
        let question = hand_over().await.unwrap();
        let change = async |status: Value, outcome: Value, reason: Value| {
            let mut approvals = home.wallet.provider.approvals.lock().await;
            approvals[0]["status"] = status;
            approvals[0]["wallet_outcome"] = outcome;
            approvals[0]["rejection_reason"] = reason;
        };
        let outcome = (status == "rejected").then_some("declined");
        change(json!(status), json!(outcome), reason).await;
        said.push(home.yes(question).await.err().unwrap());
        change(json!("pending"), Value::Null, Value::Null).await;
    }
    let whys: Vec<Why> = said.iter().map(|refused| refused.why).collect();
    assert_eq!(whys, [Why::Denied, Why::Denied, Why::Timeout]);
    assert!(said[0].said.contains("was not asked, so nothing was sent"));
    assert!(said[1].said.contains("said no"));

    // The person stopped waiting while the wallet still showed its question.
    let question = hand_over().await.unwrap();
    assert_eq!(kind_of(home.yes(question).await), Some(Why::Timeout));
    // Of a payment the record itself says that no wallet has it.
    let question = hand_over().await.unwrap();
    home.wallet.provider.approvals.lock().await[0]["intent"] = json!("transaction_intent");
    assert_eq!(kind_of(home.yes(question).await), Some(Why::Unavailable));
}

/// Two windows of Home asked about one request, and the other wallet got it from
/// the first. The second one signed nothing itself, and that is no word about the
/// first. A payment that was sent after its owner gave it up was sent.
#[tokio::test]
async fn a_request_that_another_window_gave_away_is_not_said_to_be_unsigned() {
    let home = ServiceHome::new().await;
    let theirs = json!({"proof_type": "siwe", "connector_id": "wallet-metamask"});
    home.approval("theirs", theirs).await;
    let settled = async |change: Value| {
        let question = home.asked("hand-over", json!({"id": "theirs"})).await;
        for (field, value) in change.as_object().unwrap() {
            home.wallet.provider.approvals.lock().await[0][field] = value.clone();
        }
        let proof = Proof {
            not_signed: true,
            ..Proof::default()
        };
        let ended = settle(&home.state, &home.context, question.unwrap(), proof).await;
        let mut approvals = home.wallet.provider.approvals.lock().await;
        for (field, _) in change.as_object().unwrap() {
            approvals[0][field] = Value::Null;
        }
        approvals[0]["status"] = json!("pending");
        ended
    };
    let given_away = json!({"status": "approved", "approved_at": 7});
    assert_eq!(kind_of(settled(given_away).await), Some(Why::Timeout));
    // It ran out of time and no wallet ever got it.
    let ran_out = json!({"status": "expired"});
    assert_eq!(kind_of(settled(ran_out).await), Some(Why::Invalid));
    let sent = json!({"status": "rejected", "approved_at": 7, "wallet_outcome": "declined",
        "rejection_reason": elastos_wallet_contract::OWNER_SAYS_NOT_SENT_REASON,
        "signed_result": {"transaction_hash": "0xaa"}});
    assert_eq!(settled(sent).await.unwrap().answer["state"], "done");
}

/// Home cannot read its record, the request is not in it, its owner put it away
/// while the wallet had it, or the person signed out. Then nobody knows what the
/// other wallet did, whatever Home's page saw. A connection that Home's page
/// never asked for is known.
/// Falsifier: hand on why the look failed, and Wallet takes it for a refusal.
#[tokio::test]
async fn a_look_that_failed_says_nothing_about_another_wallet() {
    let home = ServiceHome::new().await;
    let theirs = json!({"proof_type": "siwe", "connector_id": "wallet-metamask"});
    home.approval("theirs", theirs).await;
    let settled = async |question: Question, not_signed: bool| {
        let proof = Proof {
            not_signed,
            ..Proof::default()
        };
        let settled = settle(&home.state, &home.context, question, proof).await;
        kind_of(settled)
    };
    let hand_over = || home.asked("hand-over", json!({"id": "theirs"}));
    let connect = || home.asked("connect", json!({"wallet": "metamask"}));
    let provider = &home.wallet.provider;
    for not_signed in [true, false] {
        let question = hand_over().await.unwrap();
        *provider.approvals_unavailable.lock().await = true;
        assert_eq!(settled(question, not_signed).await, Some(Why::Timeout));
        *provider.approvals_unavailable.lock().await = false;

        let question = hand_over().await.unwrap();
        let kept = std::mem::take(&mut *provider.approvals.lock().await);
        assert_eq!(settled(question, not_signed).await, Some(Why::Timeout));
        *provider.approvals.lock().await = kept.clone();

        let said_so = json!({"wallet_outcome": "declined",
            "rejection_reason": elastos_wallet_contract::OWNER_SAYS_NOT_SENT_REASON});
        for more in [json!({}), said_so] {
            let question = hand_over().await.unwrap();
            {
                let mut approvals = provider.approvals.lock().await;
                let request = approvals[0].as_object_mut().unwrap();
                request.insert("status".into(), json!("rejected"));
                request.insert("approved_at".into(), json!(7));
                request.extend(more.as_object().unwrap().clone());
            }
            let told = settled(question, not_signed).await;
            assert_eq!(told, Some(Why::Timeout), "{more}");
            *provider.approvals.lock().await = kept.clone();
        }
    }
    // Its owner rejected it before any wallet got it.
    let question = hand_over().await.unwrap();
    provider.approvals.lock().await[0]["status"] = json!("rejected");
    let told = home.yes(question).await.err().unwrap();
    assert_eq!(told.why, Why::Denied);
    assert!(told.said.contains("was not asked"), "{}", told.said);
    provider.approvals.lock().await[0]["status"] = json!("pending");

    let (asked, never) = (connect().await.unwrap(), connect().await.unwrap());
    let gone = hand_over().await.unwrap();
    let registry = home.state.provider_registry.as_ref().unwrap();
    registry.unregister_sub_provider("wallet").await.unwrap();
    assert_eq!(settled(asked, false).await, Some(Why::Timeout));
    assert_eq!(settled(never, true).await, Some(Why::Unavailable));
    let (home_dir, session) = (home.dir.path(), home.context.session_id());
    crate::auth::revoke_session_grant(home_dir, session, crate::auth::now_ts()).unwrap();
    assert_eq!(settled(gone, true).await, Some(Why::Timeout));
}

/// Home's page says that nothing was signed only with Home's word for it, and
/// that word comes only from the record of the request.
/// Falsifier: say `unsigned` with every refusal, or with none.
#[tokio::test]
async fn home_says_unsigned_only_when_its_record_does() {
    let home = ServiceHome::new().await;
    let theirs = json!({"proof_type": "siwe", "connector_id": "wallet-metamask"});
    home.approval("theirs", theirs).await;
    let app = gateway_router(home.state.clone());
    let put = async || {
        let id = json!({"id": "theirs"});
        let asked = put_question(&home.state, &home.context, "hand-over", id).await;
        asked.unwrap()["passkey"]["wallet_question"].clone()
    };
    let says = async |number: &Value| {
        let word = json!({"number": number, "yes": true, "not_signed": true});
        let answer = app.clone().oneshot(home_page_asks(&home, "/answer", word));
        let answer = answer.await.unwrap();
        let status = answer.status();
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX).await;
        let body: Value = serde_json::from_slice(&bytes.unwrap()).unwrap();
        assert!(body["error"].is_string(), "{body}");
        (status, body["unsigned"] == true)
    };
    let provider = &home.wallet.provider;

    // It waits, and no wallet got it. The question is used up then.
    let number = put().await;
    let waits = (StatusCode::SERVICE_UNAVAILABLE, true);
    assert_eq!(says(&number).await, waits);
    assert_eq!(says(&number).await, (StatusCode::NOT_FOUND, false));
    // The question ran out of time.
    let number = put().await;
    age_for_test(
        number.as_str().unwrap(),
        std::time::Duration::from_secs(301),
    );
    assert_eq!(says(&number).await, (StatusCode::NOT_FOUND, false));
    // Home cannot read its record.
    let number = put().await;
    *provider.approvals_unavailable.lock().await = true;
    let unknown = (StatusCode::GATEWAY_TIMEOUT, false);
    assert_eq!(says(&number).await, unknown);
    *provider.approvals_unavailable.lock().await = false;
    // Another window of Home gave it to the wallet.
    let number = put().await;
    provider.approvals.lock().await[0]["status"] = json!("approved");
    provider.approvals.lock().await[0]["approved_at"] = json!(7);
    assert_eq!(says(&number).await, unknown);
}

/// The line to Home broke, so the word of its page about the other wallet never
/// came, and the window of the app asks first. The payment may be on the chain:
/// nobody calls that a no. The person's own no still is one.
/// Falsifier: call a question that still stands a no, as for Home's own wallet.
#[tokio::test]
async fn a_lost_word_about_another_wallet_is_not_a_no() {
    let home = ServiceHome::new().await;
    let theirs = json!({"proof_type": "siwe", "connector_id": "wallet-metamask"});
    home.approval("theirs", theirs).await;
    let app = gateway_router(home.state.clone());
    for (said_no, heard) in [(false, Why::Timeout), (true, Why::Denied)] {
        let id = json!({"id": "theirs"});
        let asked = put_question(&home.state, &home.context, "hand-over", id).await;
        let number = asked.unwrap()["passkey"]["wallet_question"].clone();
        if said_no {
            let no = json!({"number": number, "yes": false});
            let no = app.clone().oneshot(home_page_asks(&home, "/answer", no));
            assert_eq!(no.await.unwrap().status(), StatusCode::OK);
        }
        let told = ended(&home.state, &home.context, number.as_str().unwrap());
        assert_eq!(kind_of(told), Some(heard), "said no: {said_no}");
    }
}

/// A question stands for five minutes, and another wallet can take longer over a
/// payment. Then nobody knows the end, also when Home's page brings its word too
/// late. A question of Home's own wallet ran out, and nobody said no to it.
/// Falsifier: forget a question that ran out, and both read as a no.
#[tokio::test]
async fn a_question_that_ran_out_of_time_is_not_a_no() {
    let home = ServiceHome::new().await;
    let theirs = json!({"proof_type": "siwe", "connector_id": "wallet-metamask"});
    home.approval("theirs", theirs).await;
    let account = home.create("evm", "Main").await;
    let app = gateway_router(home.state.clone());
    let own = json!({"id": account["account_id"]});
    let past = std::time::Duration::from_secs(301);
    for (operation, params, heard) in [
        ("hand-over", json!({"id": "theirs"}), Why::Timeout),
        ("remove", own, Why::NotFound),
    ] {
        for late in [None, Some(true), Some(false)] {
            let asked = put_question(&home.state, &home.context, operation, params.clone()).await;
            let number = asked.unwrap()["passkey"]["wallet_question"].clone();
            let number = number.as_str().unwrap();
            age_for_test(number, past);
            if let Some(yes) = late {
                let word = json!({"number": number, "yes": yes});
                let word = app.clone().oneshot(home_page_asks(&home, "/answer", word));
                let taken = word.await.unwrap().status();
                assert_eq!(taken == StatusCode::OK, !yes, "{operation}: {taken}");
            }
            let told = ended(&home.state, &home.context, number);
            assert_eq!(kind_of(told), Some(heard), "{operation}, late: {late:?}");
        }
    }
}

/// What waits stands first, then what nobody knows the end of, whenever it was.
#[tokio::test]
async fn what_waits_for_the_person_stands_first() {
    let home = ServiceHome::new().await;
    for (id, at, more) in [
        ("old", 1, json!({"status": "completed"})),
        ("waits", 2, json!({})),
        ("new", 9, json!({"status": "completed"})),
        (
            "unknown",
            3,
            json!({"status": "expired", "intent": "transaction_intent", "approved_at": 3,
                "proof_type": "siwe", "connector_id": "wallet-metamask"}),
        ),
    ] {
        let mut more = more;
        more["created_at"] = json!(at);
        home.approval(id, more).await;
    }
    let told = home.told("requests", json!({})).await;
    let ids: Vec<&Value> = told["requests"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["request_id"])
        .collect();
    assert_eq!(ids, ["unknown", "waits", "new", "old"]);
    assert_eq!(told["requests"][0]["unanswered"], true);
    assert!(told["requests"][1].get("unanswered").is_none());
}

/// Whatever Home can say of a request, it says the danger beside it.
#[tokio::test]
async fn a_request_that_nobody_can_explain_is_called_dangerous() {
    let home = ServiceHome::new().await;
    home.message("text", "Hello").await;
    home.message("odd", "0xfffe").await;
    for (id, danger) in [("text", false), ("odd", true)] {
        let request = home.told("request", json!({"id": id})).await["request"].clone();
        assert!(request["review"].is_object());
        assert_eq!(request["danger"], danger, "{id}");
    }
}

#[tokio::test]
async fn a_recovery_key_is_shown_by_home_and_never_told() {
    let home = ServiceHome::new().await;
    let account = home.create("evm", "Main").await;
    let id = json!({"id": account["account_id"]});
    let question = home.asked("show-key", id).await.unwrap();
    assert!(json!(question.parts)
        .to_string()
        .contains("Whoever has this key"));
    assert!(json!(question.parts)
        .to_string()
        .contains("Nobody from ElastOS ever asks for it"));
    match home.yes(question).await {
        Ok(done) => {
            assert_eq!(done.answer, json!({}), "the app hears nothing of the key");
            assert_eq!(
                done.shows.unwrap()["schema"],
                "elastos.wallet.recovery-key/v1"
            );
        }
        Err(why) => panic!("{why:?}"),
    }
    home.link(LINKED).await;
    assert_eq!(
        kind_of(home.asked("show-key", json!({"id": "linked"})).await),
        Some(Why::Invalid)
    );

    let question = home.asked("import-key", json!({})).await.unwrap();
    assert!(question.asks_for_key);
    let filled = json!({"recovery_key": {"schema": "something else"}, "label": null});
    let step_up_token = home.passkey(&question.app_token, "wallet.recovery-key.import", &filled);
    let proof = Proof {
        step_up_token,
        filled: Some(filled.into()),
        ..Proof::default()
    };
    let refused = settle(&home.state, &home.context, question, proof).await;
    assert_eq!(kind_of(refused), Some(Why::Invalid));
}

#[tokio::test]
async fn an_address_goes_only_with_its_own_yes() {
    let home = ServiceHome::new().await;
    let first = home.create("evm", "Main").await;
    home.link(LINKED).await;
    let question = home
        .asked("remove", json!({"id": first["account_id"]}))
        .await
        .unwrap();
    assert!(
        question.danger
            && json!(question.parts)
                .to_string()
                .contains("Without its recovery key")
    );
    let token = home.passkey(
        &question.app_token,
        "wallet.account.delete",
        &json!({"account_id": "linked"}),
    );
    let proof = Proof {
        step_up_token: token,
        ..Proof::default()
    };
    let refused = settle(&home.state, &home.context, question, proof).await;
    assert_eq!(
        kind_of(refused),
        Some(Why::Denied),
        "a yes to another address is none to this one"
    );
    assert_eq!(
        home.told("read", json!({})).await["accounts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let question = home.asked("remove", json!({"id": "linked"})).await.unwrap();
    assert!(json!(question.parts)
        .to_string()
        .contains("Your funds stay unchanged"));
    home.yes(question).await.unwrap();
    assert_eq!(
        home.told("read", json!({})).await["accounts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn a_person_who_signed_out_is_answered_nothing() {
    let home = ServiceHome::new().await;
    let account = home.create("evm", "Main").await;
    let question = home
        .asked("remove", json!({"id": account["account_id"]}))
        .await
        .unwrap();
    crate::auth::revoke_session_grant(
        home.dir.path(),
        home.context.session_id(),
        crate::auth::now_ts(),
    )
    .unwrap();
    assert_eq!(
        kind_of(home.ask("read", json!({})).await),
        Some(Why::Denied)
    );
    assert_eq!(
        kind_of(home.asked("import-key", json!({})).await),
        Some(Why::Denied)
    );
    let proof = Proof {
        step_up_token: "x".into(),
        ..Proof::default()
    };
    assert_eq!(
        kind_of(settle(&home.state, &home.context, question, proof).await),
        Some(Why::Denied)
    );
}

#[tokio::test]
async fn an_owner_is_asked_only_for_what_wallet_needs() {
    let home = ServiceHome::new().await;
    let access = home.told("access", json!({})).await;
    assert!(access["needs"].is_array());
    let asked = home
        .asked("allow-access", json!({"hosts": ["elsewhere.example"]}))
        .await;
    assert_eq!(kind_of(asked), Some(Why::Denied));
    assert_eq!(
        kind_of(home.asked("allow-access", json!({"hosts": []})).await),
        Some(Why::Denied)
    );
}

/// Home's page and the window of the app are two ways: the words and the yes
/// go to Home's page, and the app hears only what became of it.
#[tokio::test]
async fn home_page_gets_the_question_and_the_app_only_its_end() {
    let home = ServiceHome::new().await;
    let account = home.create("evm", "Main").await;
    let app = gateway_router(home.state.clone());
    let home_token =
        issue_home_launch_token_with_context(home.dir.path(), HOME_CAPSULE_ID, &home.context)
            .unwrap();
    let post = async |origin: &'static str, token: &str, path: &str, body: Value| {
        let request = test_browser_request("localhost:61180", origin)
            .method("POST")
            .uri(format!("/api/apps/home/wallet-question{path}"))
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice::<Value>(&bytes).unwrap_or_default(),
        )
    };
    let page = "http://localhost:61180";
    let id = json!({"id": account["account_id"]});
    let asked = put_question(&home.state, &home.context, "show-key", id.clone())
        .await
        .unwrap();
    let number = asked["passkey"]["wallet_question"].clone();
    // The window of the app gets no word of it and no token.
    let told = asked.to_string();
    assert!(
        !told.contains("token") && !told.contains(account["address"].as_str().unwrap()),
        "{told}"
    );
    // The app cannot read the question, and an end before the yes is a no.
    let wallet_token = app_token_of(&home);
    let (status, _) = post("null", &wallet_token, "", json!({"number": number})).await;
    assert_ne!(status, StatusCode::OK);
    let early = ended(&home.state, &home.context, number.as_str().unwrap());
    assert_eq!(kind_of(early), Some(Why::Denied));

    let (status, shown) = post(page, &home_token, "", json!({"number": number})).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert!(shown["parts"]
        .to_string()
        .contains(account["address"].as_str().unwrap()));
    let step = &shown["passkey"];
    let proof = home.passkey(
        shown["app_token"].as_str().unwrap(),
        step["operation"].as_str().unwrap(),
        &step["request"],
    );
    let yes = json!({"number": number, "yes": true, "step_up_token": proof});
    let (status, answer) = post(page, &home_token, "/answer", yes.clone()).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["shows"]["schema"], "elastos.wallet.recovery-key/v1");
    // A yes is taken once, and its end is told once.
    let (status, _) = post(page, &home_token, "/answer", yes).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let number = number.as_str().unwrap();
    assert_eq!(
        ended(&home.state, &home.context, number).unwrap(),
        json!({})
    );
    assert_eq!(
        kind_of(ended(&home.state, &home.context, number)),
        Some(Why::Denied)
    );

    // A no takes the question away.
    let asked = put_question(&home.state, &home.context, "remove", id.clone())
        .await
        .unwrap();
    let number = asked["passkey"]["wallet_question"].clone();
    let (status, _) = post(
        page,
        &home_token,
        "/answer",
        json!({"number": number, "yes": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = post(page, &home_token, "", json!({"number": number})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // One person has only so many of them open.
    for _ in 0..8 {
        put_question(&home.state, &home.context, "remove", id.clone())
            .await
            .unwrap();
    }
    let more = put_question(&home.state, &home.context, "remove", id).await;
    assert_eq!(kind_of(more), Some(Why::Unavailable));
}

/// The same person in another sign-in can neither read a question of this one,
/// nor say yes or no to it, nor take away what became of it.
#[tokio::test]
async fn a_question_belongs_to_the_sign_in_that_was_asked() {
    let home = ServiceHome::new().await;
    let account = home.create("evm", "Main").await;
    let [phone, _] = home.later_and_second();
    let app = gateway_router(home.state.clone());
    let id = json!({"id": account["account_id"]});
    let asked = put_question(&home.state, &home.context, "remove", id).await;
    let number = asked.unwrap()["passkey"]["wallet_question"].clone();
    let says = async |context: &HomeLaunchTokenContext, path: &str, body: &Value| {
        let request = home_page_of(&home, context, path, body.clone());
        app.clone().oneshot(request).await.unwrap().status()
    };
    let read = json!({"number": number});
    let no = json!({"number": number, "yes": false});
    let yes = json!({"number": number, "yes": true, "step_up_token": "made up"});
    assert_eq!(says(&phone, "", &read).await, StatusCode::NOT_FOUND);
    assert_eq!(says(&phone, "/answer", &yes).await, StatusCode::NOT_FOUND);
    says(&phone, "/answer", &no).await;
    assert_eq!(says(&home.context, "", &read).await, StatusCode::OK);
    // It was asked at the desk, and there it is answered.
    assert_eq!(says(&home.context, "/answer", &no).await, StatusCode::OK);
    assert_eq!(says(&home.context, "", &read).await, StatusCode::NOT_FOUND);
}

fn app_token_of(home: &ServiceHome) -> String {
    issue_home_launch_token_with_context(home.dir.path(), WALLET_CAPSULE_ID, &home.context).unwrap()
}

/// A yes that is still settling is not a no. Wallet must not say nothing was sent.
#[tokio::test]
async fn an_end_while_the_yes_is_settling_is_not_a_no() {
    let home = ServiceHome::new().await;
    let account = home.create("evm", "Main").await;
    let asked = put_question(
        &home.state,
        &home.context,
        "show-key",
        json!({"id": account["account_id"]}),
    )
    .await
    .unwrap();
    let number = asked["passkey"]["wallet_question"].as_str().unwrap();
    let question = hold_yes_for_test(&home.state, &home.context, number);
    let waiting = ended(&home.state, &home.context, number);
    assert_eq!(
        kind_of(waiting),
        Some(Why::Timeout),
        "an in-flight yes must not say nothing was sent"
    );
    let done = home.yes(question).await;
    finish_yes_for_test(
        &home.state,
        &home.context,
        number,
        done.as_ref()
            .map(|done| done.answer.clone())
            .map_err(Clone::clone),
    );
    assert!(ended(&home.state, &home.context, number).is_ok());
}

/// A request of Home's own page about a question, not yet on its way.
fn home_page_asks(home: &ServiceHome, path: &str, body: Value) -> axum::extract::Request {
    home_page_of(home, &home.context, path, body)
}

fn home_page_of(
    home: &ServiceHome,
    context: &HomeLaunchTokenContext,
    path: &str,
    body: Value,
) -> axum::extract::Request {
    let token =
        issue_home_launch_token_with_context(home.dir.path(), HOME_CAPSULE_ID, context).unwrap();
    test_browser_request("localhost:61180", "http://localhost:61180")
        .method("POST")
        .uri(format!("/api/apps/home/wallet-question{path}"))
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// The yes came in time and took longer than the question stands. What became
/// of it waits for the app, also while the person still reads what Home shows.
/// Falsifier: end it with the time of the question, and it reads as a no.
#[tokio::test]
async fn the_end_of_a_late_yes_is_never_a_no() {
    let home = ServiceHome::new().await;
    let account = home.create("evm", "Main").await;
    let id = json!({"id": account["account_id"]});
    let past = std::time::Duration::from_secs(301);
    let put = async || {
        let asked = put_question(&home.state, &home.context, "show-key", id.clone());
        let asked = asked.await.unwrap();
        asked["passkey"]["wallet_question"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let number = put().await;
    hold_yes_for_test(&home.state, &home.context, &number);
    age_for_test(&number, past);
    let finished = Ok(json!({"hash": "0x1"}));
    finish_yes_for_test(&home.state, &home.context, &number, finished);
    age_for_test(&number, past);
    let told = ended(&home.state, &home.context, &number);
    assert_eq!(told.unwrap(), json!({"hash": "0x1"}));

    // A question that nobody answered ends with its time.
    let number = put().await;
    age_for_test(&number, past);
    let request = home_page_asks(&home, "", json!({"number": number}));
    let gone = gateway_router(home.state.clone()).oneshot(request).await;
    assert_eq!(gone.unwrap().status(), StatusCode::NOT_FOUND);
}

/// Home's page goes away while its yes settles, and a second page says no to
/// the same question. Nobody knows what became of it, so nobody says that it
/// was a no, and the question does not keep its place for ever.
#[tokio::test]
async fn a_yes_whose_page_went_away_ends_as_unknown_and_frees_its_place() {
    let home = ServiceHome::new().await;
    let account = home.create("evm", "Main").await;
    let id = json!({"id": account["account_id"]});
    let app = gateway_router(home.state.clone());
    let mut numbers = Vec::new();
    for _ in 0..8 {
        let asked = put_question(&home.state, &home.context, "show-key", id.clone());
        let asked = asked.await.unwrap();
        let number = asked["passkey"]["wallet_question"].as_str().unwrap();
        let shown = app
            .clone()
            .oneshot(home_page_asks(&home, "", json!({"number": number})))
            .await
            .unwrap();
        let shown = axum::body::to_bytes(shown.into_body(), usize::MAX).await;
        let shown: Value = serde_json::from_slice(&shown.unwrap()).unwrap();
        let step = &shown["passkey"];
        let proof = home.passkey(
            shown["app_token"].as_str().unwrap(),
            step["operation"].as_str().unwrap(),
            &step["request"],
        );
        let yes = json!({"number": number, "yes": true, "step_up_token": proof});
        // The wallet holds its answer back until the page is gone.
        let held = home.wallet.requests.lock().await;
        let mut answer = Box::pin(app.clone().oneshot(home_page_asks(&home, "/answer", yes)));
        assert!(
            futures_util::poll!(&mut answer).is_pending(),
            "the yes must still be settling"
        );
        let no = json!({"number": number, "yes": false});
        let no = app.clone().oneshot(home_page_asks(&home, "/answer", no));
        assert_eq!(no.await.unwrap().status(), StatusCode::OK);
        assert_eq!(
            kind_of(ended(&home.state, &home.context, number)),
            Some(Why::Timeout),
            "a no after the yes does not undo it"
        );
        drop(answer);
        drop(held);
        numbers.push(number.to_owned());
    }
    // Eight at once are open at most, and none of these is any more.
    let more = put_question(&home.state, &home.context, "show-key", id).await;
    assert!(more.is_ok(), "{:?}", kind_of(more));
    for number in &numbers {
        let told = ended(&home.state, &home.context, number);
        assert_eq!(kind_of(told), Some(Why::Timeout));
    }
}

/// A question belongs to one person in one sign-in. Nobody else on this Home
/// reads it, answers it, hears its end, or finds their own places taken by it.
#[tokio::test]
async fn a_question_and_its_end_are_only_for_the_one_who_was_asked() {
    let home = ServiceHome::new().await;
    let strangers = home.later_and_second();
    let app = gateway_router(home.state.clone());
    let mut asked = Vec::new();
    for _ in 0..8 {
        let one = put_question(&home.state, &home.context, "import-key", json!({})).await;
        asked.push(one.unwrap()["passkey"]["wallet_question"].clone());
    }
    let number = &asked[0];
    let post = async |context: &HomeLaunchTokenContext, path: &str, body: Value| {
        let request = home_page_of(&home, context, path, body);
        app.clone().oneshot(request).await.unwrap().status()
    };
    for stranger in &strangers {
        let read = post(stranger, "", json!({"number": number})).await;
        assert_eq!(read, StatusCode::NOT_FOUND);
        let yes = json!({"number": number, "yes": true});
        let yes = post(stranger, "/answer", yes).await;
        assert_eq!(yes, StatusCode::NOT_FOUND);
        post(stranger, "/answer", json!({"number": number, "yes": false})).await;
        let own = put_question(&home.state, stranger, "import-key", json!({})).await;
        assert!(own.is_ok(), "{:?}", kind_of(own));
    }
    let read = post(&home.context, "", json!({"number": number})).await;
    assert_eq!(read, StatusCode::OK, "it still stands");

    let number = number.as_str().unwrap();
    hold_yes_for_test(&home.state, &home.context, number);
    let done = json!({"hash": "0x1"});
    finish_yes_for_test(&home.state, &home.context, number, Ok(done.clone()));
    for stranger in &strangers {
        let told = ended(&home.state, stranger, number);
        assert_eq!(kind_of(told), Some(Why::Denied));
    }
    let told = ended(&home.state, &home.context, number);
    assert_eq!(told.unwrap(), done, "nobody took it away");
}

/// Ends that no window fetches do not pile up without a limit, whatever
/// sign-in they are of. The one that ended first gives way, and Home does not
/// call it a no. Nobody else's end gives way, neither on another Home nor on
/// this one, and what was not dropped stays a no.
#[tokio::test]
async fn a_person_has_a_hundred_ends_waiting_and_a_dropped_one_is_not_a_no() {
    let home = ServiceHome::new().await;
    let other = ServiceHome::new().await;
    let [later, second] = home.later_and_second();
    let put = async |home: &ServiceHome, context: &HomeLaunchTokenContext| {
        let asked = put_question(&home.state, context, "import-key", json!({})).await;
        let number = asked.unwrap()["passkey"]["wallet_question"].clone();
        number.as_str().unwrap().to_owned()
    };
    let end = |home: &ServiceHome, context: &HomeLaunchTokenContext, number: &str| {
        hold_yes_for_test(&home.state, context, number);
        let hash = json!({"hash": number});
        finish_yes_for_test(&home.state, context, number, Ok(hash));
    };
    let others = [(&other, &other.context), (&home, &second)];
    let mut theirs = Vec::new();
    for (home, context) in others {
        let number = put(home, context).await;
        end(home, context, &number);
        theirs.push(number);
    }

    // The first question is answered last, so its end is the newest.
    let first = put(&home, &home.context).await;
    let mut ends = Vec::new();
    for turn in 0..100 {
        let context = [&home.context, &later][turn % 2];
        let number = put(&home, context).await;
        end(&home, context, &number);
        ends.push((context, number));
    }
    end(&home, &home.context, &first);
    ends.push((&home.context, first));

    let (context, dropped) = ends.remove(0);
    let told = ended(&home.state, context, &dropped);
    assert_eq!(kind_of(told), Some(Why::Timeout), "nobody may call it a no");
    let refused = put(&home, &home.context).await;
    let early = ended(&home.state, &home.context, &refused);
    assert_eq!(kind_of(early), Some(Why::Denied), "it still stands");
    let no = home_page_asks(&home, "/answer", json!({"number": refused, "yes": false}));
    let no = gateway_router(home.state.clone()).oneshot(no).await;
    assert_eq!(no.unwrap().status(), StatusCode::OK);
    let told = ended(&home.state, &home.context, &refused);
    assert_eq!(kind_of(told), Some(Why::Denied), "a no is still a no");
    // That no took the place of the next one.
    ends.remove(0);
    for (context, number) in &ends {
        let told = ended(&home.state, context, number);
        assert_eq!(told.unwrap(), json!({"hash": number}));
    }
    for ((home, context), number) in others.into_iter().zip(&theirs) {
        let told = ended(&home.state, context, number);
        assert_eq!(told.unwrap(), json!({"hash": number}));
        let unknown = ended(&home.state, context, number);
        assert_eq!(kind_of(unknown), Some(Why::Denied), "none of theirs went");
    }
}
