//! The pass of a paid app: its price, one purchase, and every unlucky end of
//! it, against the same chain and Wallet stubs as `buy_offer`.

use super::listing_object::*;
use super::*;
use crate::carrier::CarrierNode;
use crate::marketplace_capsule_discovery::{
    sign_unchecked_for_test, CapsuleAnnouncementV1, Listing,
};
use crate::protected_content_market::RuntimeMarketPurchaseRecord;
use crate::protected_content_runtime::RuntimeCustodyPurchaseProgress as Progress;

struct Shop {
    env: ListingEnv,
    /// Wallet's launch, in the same session as Marketplace's.
    wallet_token: String,
    inbox_token: String,
    notice: CapsuleAnnouncementV1,
    publisher: Publisher,
    /// How the buyer's Home reaches the publisher's.
    _node: (tempfile::TempDir, CarrierNode),
}

/// Another person's Home, which offers paid apps.
struct Publisher {
    home: tempfile::TempDir,
    key: crate::publisher_key::PublisherKey,
    node: CarrierNode,
}

/// An app that opens.
const OPENS: &str = include_str!("../../../../../tests/fixtures/components/v2-resident.wat");

async fn node(home: &std::path::Path) -> CarrierNode {
    let (key, did) = elastos_identity::load_or_create_did(home).unwrap();
    crate::carrier::start_isolated_carrier_node_with_registry(&key, &did, home.into(), None)
        .await
        .unwrap()
}

impl Publisher {
    async fn open() -> Self {
        let home = tempfile::tempdir().unwrap();
        Self {
            key: crate::publisher_key::open_publisher_key(home.path()).unwrap(),
            node: node(home.path()).await,
            home,
        }
    }

    /// Publish an app that opens for whoever holds this item.
    fn publish(&self, name: &str, item: &str, code: &str) -> Listing {
        let access = json!({"chain": "base-mainnet", "contract": LISTING_LEDGER, "item_id": item});
        self.publish_for(name, access, code)
    }

    /// Publish an app with this whole policy.
    fn publish_for(&self, name: &str, access: Value, code: &str) -> Listing {
        let folder = tempfile::tempdir().unwrap();
        let app = crate::runtime::tests::component_manifest_json(name);
        let mut app: Value = serde_json::from_str(&app).unwrap();
        elastos_common::name_app_interfaces_in(&mut app);
        app["access"] = access;
        std::fs::write(folder.path().join("capsule.json"), app.to_string()).unwrap();
        let code = wat::parse_str(code).unwrap();
        std::fs::write(folder.path().join("app.component.wasm"), code).unwrap();
        crate::marketplace_capsule_publish::publish_signed_third_party_bundle(
            &self.home.path().canonicalize().unwrap(),
            crate::carrier::public_key_to_did(&self.node.endpoint.id()).unwrap(),
            folder.path(),
        )
        .unwrap()
        .payload
    }

    /// Home signs no offer with a bad name. Another program can, so the Home
    /// that buys has to refuse it.
    fn sign(&self, offer: Listing) -> CapsuleAnnouncementV1 {
        sign_unchecked_for_test(&self.key, offer)
    }
}

fn offer(seller: &str, price: &str, pay_token: &str) -> Value {
    let mut offer =
        json!({"seller": seller, "quantity": "0x1", "price": price, "pay_token": pay_token});
    if pay_token != LISTING_NATIVE_PAY_TOKEN {
        offer["payment_processor"] = json!(LISTING_PAYMENT_PROCESSOR);
    }
    offer
}

fn agreed(seller: &str, price: &str, pay_token: &str) -> Value {
    json!({"seller": seller, "price": price, "pay_token": pay_token})
}

fn coins() -> Value {
    agreed(
        LISTING_NATIVE_SELLER,
        LISTING_NATIVE_PRICE,
        LISTING_NATIVE_PAY_TOKEN,
    )
}

impl Shop {
    /// A Home that approved the publisher of a paid app whose pass is for sale.
    async fn open() -> Self {
        Self::of("pro-notes", true).await
    }

    async fn of(name: &str, trusted: bool) -> Self {
        let mut chain = ListingChainFixture {
            checks_rights: true,
            ..Default::default()
        };
        // The pass is an item like any other. It names no asset folder.
        chain.items.insert(
            (LISTING_LEDGER.to_string(), "0x7".to_string()),
            (LISTING_OPERATIVE.to_string(), String::new()),
        );
        let mut env = ListingEnv::new(chain, ListingContentFixture::default()).await;
        let now = crate::auth::now_ts();
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: format!("grant:{}", uuid_like_token()),
            session_id: format!("auth:{}", uuid_like_token()),
            principal_did: None,
            principal_id: env.authority.principal_id.clone(),
            proof_binding_id: env.authority.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + 3600,
            apps: [MARKETPLACE_CAPSULE_ID, WALLET_CAPSULE_ID, INBOX_CAPSULE_ID]
                .map(Into::into)
                .to_vec(),
        };
        let home = env._dir.path();
        crate::auth::store_session_grant(home, grant.clone()).unwrap();
        let launch = |app| issue_home_launch_token_for_auth_grant(home, app, &grant).unwrap();
        let wallet_token = launch(WALLET_CAPSULE_ID);
        let inbox_token = launch(INBOX_CAPSULE_ID);
        env.token = launch(MARKETPLACE_CAPSULE_ID);
        // As the real Wallet lists it. The check for a pass counts no other.
        for account in env.wallet.accounts.lock().await.iter_mut() {
            account["revoked_at"] = Value::Null;
        }
        let publisher = Publisher::open().await;
        let key = &publisher.key;
        if trusted {
            let config = env._dir.path().join("config.toml");
            let mut text = std::fs::read_to_string(&config).unwrap();
            text.push_str(&format!(
                "[[trusted_publishers]]\ndid = {:?}\nfingerprint = {:?}\napproved_at = 1700000000\n",
                key.did(),
                key.fingerprint()
            ));
            std::fs::write(&config, text).unwrap();
        }
        let mut offer = publisher.publish("pro-notes", "7", OPENS);
        offer.name = name.into();
        let line = tempfile::tempdir().unwrap();
        let line = (node(line.path()).await, line);
        let port = publisher.node.endpoint.bound_sockets()[0].port();
        line.0.memory_lookup.add_endpoint_info(
            iroh::EndpointAddr::new(publisher.node.endpoint.id())
                .with_ip_addr(([127, 0, 0, 1], port).into()),
        );
        env.connect(line.0.endpoint.clone());
        Self {
            env,
            wallet_token,
            inbox_token,
            notice: publisher.sign(offer),
            publisher,
            _node: (line.1, line.0),
        }
    }

    fn chain(&self) -> std::sync::MutexGuard<'_, ListingChainFixture> {
        self.env.chain.lock().unwrap()
    }

    async fn call(&self, token: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let request = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri(format!("/api/apps/marketplace/capsules/{path}"))
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.env.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn look(&self) -> Value {
        let (status, answer) = self
            .call(
                &self.env.token,
                "pass",
                json!({"announcement": self.notice}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer
    }

    async fn buy(&self, agreed: Value) -> Value {
        let body = json!({"announcement": self.notice, "agreed": agreed});
        self.call(&self.env.token, "buy", body).await.1
    }

    /// The one request that waits for the owner, as Wallet's page gets it.
    async fn waiting_in_wallet(&self) -> Value {
        let request = test_browser_request("localhost:61180", "null")
            .uri("/api/apps/wallet/wallet/summary")
            .header("x-elastos-home-token", &self.wallet_token)
            .body(Body::empty())
            .unwrap();
        let response = self.env.app.clone().oneshot(request).await.unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let answer: Value = serde_json::from_slice(&bytes).unwrap();
        let all = answer["wallet_approvals"]["approval_requests"].as_array();
        let mut waiting = all.unwrap().iter().filter(|one| one["status"] == "pending");
        let one = waiting.next().unwrap_or(&Value::Null).clone();
        assert!(waiting.next().is_none(), "more than one waits: {answer}");
        one
    }

    /// What Home's own notice says that the waiting request is for.
    async fn asked_in_inbox(&self) -> Value {
        let request = test_browser_request("localhost:61180", "null")
            .uri("/api/apps/inbox/summary")
            .header("x-elastos-home-token", &self.inbox_token)
            .body(Body::empty())
            .unwrap();
        let response = self.env.app.clone().oneshot(request).await.unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let answer: Value = serde_json::from_slice(&bytes).unwrap();
        let entries = home_entries_of_kind(&answer["notifications"], "wallet_approval_request");
        assert_eq!(entries.len(), 1, "{answer}");
        entries[0]["asks"].clone()
    }

    fn record(&self) -> Option<RuntimeMarketPurchaseRecord> {
        crate::protected_content_market::load_runtime_market_purchase_by_key(
            self.env._dir.path(),
            &self.env.authority.principal_id,
            "eip155:8453",
            LISTING_LEDGER,
            "0x7",
        )
        .unwrap()
    }

    fn sent(&self) -> usize {
        let chain = self.chain();
        let sent = chain
            .requests
            .iter()
            .filter(|request| request["op"] == "broadcast_transaction");
        sent.count()
    }

    /// Nobody was asked for money and nothing is recorded.
    async fn untouched(&self, why: &str) {
        assert_eq!(self.env.wallet_transaction_requests().await, 0, "{why}");
        assert!(self.record().is_none(), "{why}");
        assert_eq!(self.sent(), 0, "{why}");
    }
}

/// "native" is no currency that a person knows.
#[tokio::test]
async fn the_chains_own_coin_has_its_name_where_a_price_stands() {
    let shop = Shop::open().await;
    shop.chain().only_native = true;
    shop.chain().offers = Some(json!([offer(
        LISTING_NATIVE_SELLER,
        LISTING_NATIVE_PRICE,
        LISTING_NATIVE_PAY_TOKEN
    )]));
    let currency = shop.look().await["offers"][0]["currency"].clone();
    assert_eq!(currency, json!({"symbol": "ETH", "decimals": 18}));
    let table = crate::api::gateway::runtime_custody_pay_token_table(&shop.env.state);
    assert_eq!(table.await.unwrap()[0]["symbol"], "ETH");
}

#[tokio::test]
async fn a_paid_app_shows_the_lowest_price_in_each_currency() {
    let shop = Shop::open().await;
    shop.chain().offers = Some(json!([
        offer(LISTING_SELLER, "0xf4240", LISTING_PAY_TOKEN),
        offer(LISTING_SELLER, "0x2386f26fc10001", LISTING_NATIVE_PAY_TOKEN),
        offer(
            LISTING_NATIVE_SELLER,
            LISTING_NATIVE_PRICE,
            LISTING_NATIVE_PAY_TOKEN
        ),
        offer(LISTING_SELLER, "0x1", LISTING_LEDGER),
    ]));
    let answer = shop.look().await;
    assert_eq!(answer["state"], "offered", "{answer}");
    assert_eq!(answer["chain"], "Base");
    let shown: Vec<_> = answer["offers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|offer| {
            json!([
                offer["seller"],
                offer["price"],
                offer["currency"]["symbol"],
                offer["currency"]["decimals"]
            ])
        })
        .collect();
    // A price in a currency without a name is not one that a person can read.
    assert_eq!(
        shown,
        [
            json!([LISTING_NATIVE_SELLER, LISTING_NATIVE_PRICE, "ETH", 18]),
            json!([LISTING_SELLER, "0xf4240", "USDC", 6]),
        ]
    );
    shop.chain().offers = Some(json!([offer(LISTING_SELLER, "0x1", LISTING_LEDGER)]));
    assert_eq!(shop.look().await["code"], "pass_other_currency");
    shop.chain().offers = Some(json!([]));
    assert_eq!(shop.look().await["code"], "pass_not_sold");
    shop.chain().items.clear();
    assert_eq!(shop.look().await["code"], "pass_not_sold");
    shop.chain().offers_unavailable = true;
    assert_eq!(shop.look().await["code"], "pass_unchecked");
    shop.chain().access_unanswered = true;
    assert_eq!(shop.look().await["code"], "pass_unchecked");
    shop.chain().checks_rights = false;
    assert_eq!(shop.look().await["code"], "pass_unsupported");
    shop.untouched("looking at a price").await;
}

/// Buy, close the page, come back, approve, wait for the chain: one record, one
/// request in Wallet, one payment, however often anybody presses.
#[tokio::test]
async fn one_purchase_is_one_request_and_one_payment() {
    let shop = Shop::open().await;
    let first = shop.buy(coins()).await;
    assert_eq!(
        first,
        json!({"state": "waiting", "stage": "purchase_approval"})
    );
    let recorded = shop.record().unwrap();
    assert_eq!(recorded.app_pass(), Some("pro-notes"));
    {
        let approvals = shop.env.wallet.approvals.lock().await;
        let asked = approvals.last().unwrap();
        assert_eq!(asked["reason"], "Buy the pass of pro-notes");
        assert_eq!(asked["payload"]["to"], LISTING_MARKET_CONTRACT);
        assert_eq!(asked["payload"]["value"], LISTING_NATIVE_PRICE);
        assert_eq!(asked["payload"]["chain_id"], 8453);
        assert_eq!(asked["payload"]["app_name"], "pro-notes");
    }
    // The page was closed. Looking again changes nothing and names the terms.
    let again = shop.look().await;
    assert_eq!(
        (&again["state"], &again["paid"], &again["mine"]),
        (&json!("buying"), &json!(false), &json!(true))
    );
    assert_eq!(again["offer"]["price"], LISTING_NATIVE_PRICE);
    let (left, right) = tokio::join!(shop.buy(coins()), shop.buy(coins()));
    assert_eq!((&left, &right), (&first, &first));
    // Another price is not a second purchase.
    let other = shop
        .buy(agreed(LISTING_SELLER, "0xf4240", LISTING_PAY_TOKEN))
        .await;
    assert_eq!(
        (&other["code"], &other["started"]),
        (&json!("attempt_in_progress"), &json!(true))
    );
    assert_eq!(shop.env.wallet_transaction_requests().await, 1);
    assert_eq!(shop.sent(), 0, "sent before the owner said yes");

    shop.env.wallet.complete_latest_transaction_approval().await;
    let waiting = json!({"state": "waiting", "stage": "access_evidence"});
    assert_eq!(shop.buy(coins()).await, waiting);
    assert_eq!(shop.look().await["paid"], true);
    // The chain is silent for a while, and the account leaves Wallet.
    shop.chain().access_unanswered = true;
    assert_eq!(shop.buy(coins()).await, waiting);
    shop.chain().access_unanswered = false;
    shop.env.wallet.defaults.lock().await.clear();
    assert_eq!(shop.buy(coins()).await, waiting);
    assert_eq!(
        (shop.sent(), shop.env.wallet_transaction_requests().await),
        (1, 1)
    );

    shop.chain().has_access = true;
    assert_eq!(shop.look().await, json!({"state": "held"}));
    assert!(matches!(
        shop.record().unwrap().progress,
        Progress::Complete { .. }
    ));
    assert_eq!(shop.buy(coins()).await, json!({"state": "held"}));
    assert_eq!(
        (shop.sent(), shop.env.wallet_transaction_requests().await),
        (1, 1)
    );

    // The wallet gave the pass away. Home does not pay for it again.
    shop.chain().has_access = false;
    assert_eq!(shop.look().await["code"], "bought_before");
    assert_eq!(shop.buy(coins()).await["code"], "bought_before");
    assert_eq!(
        (shop.sent(), shop.env.wallet_transaction_requests().await),
        (1, 1)
    );
}

/// The pass of a paid app is no protected content: buying it leaves that
/// setting off, and a purchase of content beside it still turns it on.
#[cfg(unix)]
#[tokio::test]
async fn a_bought_pass_leaves_protected_content_off() {
    use crate::protected_content_market as market;
    use crate::protected_content_runtime::protected_content_enabled;
    let shop = Shop::open().await;
    let home = shop.env._dir.path();
    let config = home.join("config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    let text = text.replace("protected_content = true\n", "paid_apps = true\n");
    std::fs::write(&config, text).unwrap();
    assert!(!protected_content_enabled(home));

    assert_eq!(shop.buy(coins()).await["state"], "waiting");
    assert_eq!(shop.record().unwrap().app_pass(), Some("pro-notes"));
    assert!(!protected_content_enabled(home));
    shop.env.wallet.complete_latest_transaction_approval().await;
    shop.buy(coins()).await;
    shop.chain().has_access = true;
    assert_eq!(shop.look().await, json!({"state": "held"}));
    let mut record = shop.record().unwrap();
    assert!(matches!(record.progress, Progress::Complete { .. }));
    assert!(!protected_content_enabled(home));

    record.item.token_id = "0x8".into();
    record.asset_uri = "elastos://bafyfixturemetadata".into();
    market::persist_runtime_market_purchase(home, &record).unwrap();
    assert!(protected_content_enabled(home));
}

/// The page began to look before the purchase began, and hears that the pass is
/// there after it was paid. That look ends the purchase, and nobody who read an
/// older state of it opens it again.
#[tokio::test]
async fn a_look_that_began_before_the_purchase_ends_it() {
    let shop = Shop::open().await;
    let goes_on = Arc::new(tokio::sync::Notify::new());
    let holds = "resolve_protected_content_item_access";
    shop.chain().waits_once = Some((holds, goes_on.clone()));
    let buys = async {
        while shop.chain().waits_once.is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");
        shop.env.wallet.complete_latest_transaction_approval().await;
        assert_eq!(shop.buy(coins()).await["stage"], "access_evidence");
        shop.chain().has_access = true;
        goes_on.notify_one();
        shop.record().unwrap()
    };
    let (seen, waits) = tokio::join!(shop.look(), buys);
    assert_eq!(seen, json!({"state": "held"}));
    let is_complete = || matches!(shop.record().unwrap().progress, Progress::Complete { .. });
    assert!(waits.is_paid() && is_complete());
    let update = crate::protected_content_market::update_runtime_market_purchase;
    assert!(!update(shop.env._dir.path(), &waits).unwrap());
    assert!(is_complete(), "it waits again");
}

/// A page that is loaded again, or a second window, sees the purchase before
/// Home has recorded it, and goes on with it.
#[tokio::test]
async fn while_home_works_on_a_press_nobody_is_offered_the_pass_again() {
    let shop = Shop::open().await;
    assert_eq!(shop.look().await["state"], "offered");
    // Home asks the chain for the terms once more, and gets no answer.
    let asks = "resolve_protected_content_purchase";
    shop.chain().never_answers = Some(asks);
    let works = async {
        while !shop.chain().requests.iter().any(|one| one["op"] == asks) {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    let first = shop.call(
        &shop.env.token,
        "buy",
        json!({"announcement": shop.notice, "agreed": coins()}),
    );
    // The page is closed then. What Home does goes on.
    tokio::select! {
        answer = first => panic!("the chain has not answered: {answer:?}"),
        seen = tokio::time::timeout(std::time::Duration::from_secs(30), works) => seen.unwrap(),
    }
    let seen = shop.look().await;
    assert!(shop.record().is_none(), "recorded too early for this test");
    assert_eq!(
        (&seen["state"], &seen["paid"], &seen["mine"]),
        (&json!("buying"), &json!(false), &json!(true))
    );
    assert_eq!(shop.go_on().await, json!({"state": "waiting", "stage": ""}));
    // These terms go on with the same purchase.
    let again = agreed(
        seen["offer"]["seller"].as_str().unwrap(),
        seen["offer"]["price"].as_str().unwrap(),
        seen["offer"]["pay_token"].as_str().unwrap(),
    );
    shop.chain().never_answers = None;
    assert_eq!(shop.buy(again).await["stage"], "purchase_approval");
    assert_eq!(shop.env.wallet_transaction_requests().await, 1);
    // A press that came to nothing leaves the price there.
    let shop = Shop::of("marketplace", true).await;
    assert_eq!(shop.buy(coins()).await["code"], "resident_name_reserved");
    assert_eq!(shop.look().await["state"], "offered");
}

#[tokio::test]
async fn a_pending_pass_keeps_its_terms_when_currencies_are_unavailable() {
    let shop = Shop::open().await;
    shop.chain().offers = Some(json!([offer(LISTING_SELLER, "0x42", LISTING_PAY_TOKEN)]));
    let asked = shop
        .buy(agreed(LISTING_SELLER, "0x42", LISTING_PAY_TOKEN))
        .await;
    assert_eq!(asked["stage"], "allowance_approval");
    let recorded = shop.look().await;
    assert_eq!(recorded["offer"]["currency"]["symbol"], "USDC");
    shop.chain().mint_source_unavailable = true;
    let pending = shop.look().await;
    assert_eq!(pending["state"], "buying");
    assert_eq!(pending["mine"], true);
    assert!(pending["offer"]["currency"].is_null());
    for field in [
        "seller",
        "price",
        "pay_token",
        "quantity",
        "payment_processor",
    ] {
        assert_eq!(pending["offer"][field], recorded["offer"][field], "{field}");
    }
    shop.chain().mint_source_unavailable = false;
    assert_eq!(shop.look().await, recorded);
    assert_eq!(shop.sent(), 0);
}

#[tokio::test]
async fn a_pass_in_a_token_is_allowed_first_and_paid_once() {
    let shop = Shop::open().await;
    shop.chain().offers = Some(json!([offer(LISTING_SELLER, "0x42", LISTING_PAY_TOKEN)]));
    let terms = || agreed(LISTING_SELLER, "0x42", LISTING_PAY_TOKEN);
    let asked = shop.buy(terms()).await;
    assert_eq!(asked["stage"], "allowance_approval", "{asked}");
    let reason = |approvals: &[Value]| approvals.last().unwrap()["reason"].clone();
    assert_eq!(
        reason(&shop.env.wallet.approvals.lock().await),
        "Allow the payment for the pass of pro-notes"
    );
    shop.env.wallet.complete_latest_transaction_approval().await;
    assert_eq!(shop.buy(terms()).await["stage"], "purchase_approval");
    assert_eq!(
        reason(&shop.env.wallet.approvals.lock().await),
        "Buy the pass of pro-notes"
    );
    shop.env.wallet.complete_latest_transaction_approval().await;
    shop.chain().has_access = true;
    // Whoever holds the pass already pays nothing, also with the yes given.
    assert_eq!(shop.buy(terms()).await["state"], "held");
    assert_eq!(shop.sent(), 1, "only the allowance went out");
}

#[tokio::test]
async fn a_pass_needs_the_base_data_fee_for_each_transaction() {
    let shop = Shop::open().await;
    shop.chain().data_fee = Some(Value::Null);
    assert_eq!(shop.buy(coins()).await["code"], "pass_unchecked");
    shop.untouched("unknown data fee").await;
    shop.chain().data_fee = Some(json!("0x1"));
    shop.chain().balance = Some("0x239a0be14b5000");
    assert_eq!(shop.buy(coins()).await["code"], "not_enough_money");
    shop.untouched("price and gas only").await;
    shop.chain().balance = Some("0x239a0be14b5001");
    shop.chain().funds_balance = Some("0x239a0be14b5000");
    assert_eq!(shop.buy(coins()).await["code"], "not_enough_money");
    shop.untouched("lower balance at preparation").await;
    shop.chain().funds_balance = None;
    assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");

    let shop = Shop::open().await;
    shop.chain().offers = Some(json!([offer(LISTING_SELLER, "0x42", LISTING_PAY_TOKEN)]));
    let terms = || agreed(LISTING_SELLER, "0x42", LISTING_PAY_TOKEN);
    shop.chain().data_fee = Some(Value::Null);
    assert_eq!(shop.buy(terms()).await["code"], "pass_unchecked");
    shop.untouched("unknown data fee before allowance").await;
    shop.chain().data_fee = Some(json!("0x1"));
    shop.chain().balance = Some("0x72e16bb175001");
    assert_eq!(shop.buy(terms()).await["code"], "not_enough_money");
    shop.untouched("data fee for only one transaction").await;
    shop.chain().balance = Some("0x72e16bb175002");
    assert_eq!(shop.buy(terms()).await["stage"], "allowance_approval");
}

/// Both requests of a payment in a token have a fee in the chain's own coin. A
/// payment that cannot have its fee is never handed to Wallet.
#[tokio::test]
async fn a_pass_in_a_token_needs_the_fees_of_both_requests() {
    let shop = Shop::open().await;
    shop.chain().offers = Some(json!([offer(LISTING_SELLER, "0x42", LISTING_PAY_TOKEN)]));
    let terms = || agreed(LISTING_SELLER, "0x42", LISTING_PAY_TOKEN);
    let refused = |answer: Value, started: bool| {
        assert_eq!(answer["code"], "not_enough_money", "{answer}");
        assert_eq!(answer["started"], started, "{answer}");
    };
    // One unit less than 21000 gas for the allowance and 2000000 for the payment.
    shop.chain().balance = Some("0x72e16bb174fff");
    refused(shop.buy(terms()).await, false);
    shop.untouched("the fee of the allowance only").await;
    shop.chain().balance = Some("0x72e16bb175000");
    assert_eq!(shop.buy(terms()).await["stage"], "allowance_approval");
    let attempt = shop.record().unwrap().attempt_id;
    // The allowance is out. Now the chain can say what the payment needs, and
    // the account has one unit less.
    shop.env.wallet.complete_latest_transaction_approval().await;
    shop.chain().balance = Some("0x1319718a4fff");
    for _ in 0..2 {
        refused(shop.buy(terms()).await, true);
        assert_eq!(shop.env.wallet_transaction_requests().await, 1);
        assert_eq!(shop.sent(), 1, "only the allowance went out");
    }
    let kept = shop.look().await;
    assert_eq!(
        (&kept["state"], &kept["paid"]),
        (&json!("buying"), &json!(false))
    );
    // With the fee there, the same purchase goes on.
    shop.chain().balance = Some("0x1319718a5000");
    assert_eq!(shop.buy(terms()).await["stage"], "purchase_approval");
    assert_eq!(shop.record().unwrap().attempt_id, attempt);
    assert_eq!(shop.env.wallet_transaction_requests().await, 2);
}

/// Wallet reads the amount and the receiver out of the request that Runtime
/// made. With a token the coins that are sent along are none.
#[tokio::test]
async fn wallet_shows_the_owner_what_each_request_pays_and_to_whom() {
    for (seller, price, pay_token, steps, currency) in [
        (
            LISTING_SELLER,
            "0x42",
            LISTING_PAY_TOKEN,
            vec!["allow", "buy"],
            json!({"symbol": "USDC", "decimals": 6}),
        ),
        (
            LISTING_NATIVE_SELLER,
            LISTING_NATIVE_PRICE,
            LISTING_NATIVE_PAY_TOKEN,
            vec!["buy"],
            Value::Null,
        ),
    ] {
        let shop = Shop::open().await;
        shop.chain().real_instructions = true;
        shop.chain().offers = Some(json!([offer(seller, price, pay_token)]));
        for step in steps {
            shop.buy(agreed(seller, price, pay_token)).await;
            let shown = shop.waiting_in_wallet().await;
            assert_eq!(shown["chain_namespace"], "eip155:8453");
            let mut purchase = json!({"step": step, "seller": seller, "price": price,
                "pay_token": pay_token, "app": "pro-notes"});
            if !currency.is_null() {
                purchase["currency"] = currency.clone();
            }
            assert_eq!(shown["review"]["purchase"], purchase, "{shown}");
            let asks = [("allow", "allowance"), ("buy", "payment")];
            let asks = asks.iter().find(|(name, _)| *name == step).unwrap().1;
            assert_eq!(shop.asked_in_inbox().await, asks);
            shop.env.wallet.complete_latest_transaction_approval().await;
        }
    }
}

#[tokio::test]
async fn a_refusal_in_wallet_ends_the_purchase_and_pays_nothing() {
    let shop = Shop::open().await;
    let asked = shop.buy(coins()).await;
    let refused = shop.record().unwrap_or_else(|| panic!("{asked}"));
    let refused = refused.attempt_id;
    shop.env
        .wallet
        .set_latest_transaction_approval_status("rejected")
        .await;
    let answer = shop.buy(coins()).await;
    assert_eq!(
        (&answer["code"], &answer["started"]),
        (&json!("declined"), &json!(false)),
        "{answer}"
    );
    assert!(shop.record().is_none());
    assert_eq!(shop.look().await["state"], "offered");
    // Only a new press asks again, and that is another purchase.
    assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");
    assert_ne!(shop.record().unwrap().attempt_id, refused);
    assert_eq!(shop.sent(), 0);
}

/// The buyer says that their wallet did not send it. That ends this purchase,
/// and the page does not say that they declined it or that nothing was paid.
#[tokio::test]
async fn a_purchase_that_its_buyer_gave_up_may_have_been_sent() {
    let shop = Shop::open().await;
    shop.buy(coins()).await;
    let wallet = &shop.env.wallet;
    wallet
        .set_latest_transaction_approval_status("rejected")
        .await;
    for approval in wallet.approvals.lock().await.iter_mut() {
        approval["rejection_reason"] = json!(elastos_wallet_contract::OWNER_SAYS_NOT_SENT_REASON);
    }
    let answer = shop.buy(coins()).await;
    assert_eq!(answer["code"], "maybe_sent", "{answer}");
    assert_eq!(
        answer["message"],
        crate::protected_content_runtime::RUNTIME_CUSTODY_SAID_NOT_SENT_MESSAGE
    );
    assert!(shop.record().is_none());
    assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");
}

/// Wallet holds nothing of the request any more, and its time is over. That ends
/// this purchase, and a new press starts another one.
#[tokio::test]
async fn a_purchase_that_wallet_forgot_makes_room_for_another_one() {
    let shop = Shop::open().await;
    shop.buy(coins()).await;
    let_payments_run_out_for_test(&shop.env.state, &shop.env.authority.principal_id, false);
    shop.env.wallet.approvals.lock().await.clear();
    let answer = shop.buy(coins()).await;
    assert_eq!(answer["code"], "maybe_sent", "{answer}");
    assert_eq!(
        answer["message"],
        crate::protected_content_runtime::RUNTIME_CUSTODY_APPROVAL_HANDOFF_EXPIRED_MESSAGE
    );
    assert!(shop.record().is_none());
    assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");
}

#[tokio::test]
async fn what_cannot_be_bought_is_said_before_wallet_is_asked() {
    let shop = Shop::open().await;
    let refused = |answer: Value, code: &str| {
        assert_eq!(answer["code"], code, "{answer}");
        assert_eq!(answer["started"], false, "{answer}");
    };
    // One unit less than the price and the highest fee of the request.
    shop.chain().balance = Some("0x239a0be14b4fff");
    refused(shop.buy(coins()).await, "not_enough_money");
    shop.untouched("not enough money").await;
    shop.chain().balance = None;
    shop.chain().prepare_error =
        Some("EVM RPC request rejected: eth_estimateGas: insufficient funds for gas".into());
    refused(shop.buy(coins()).await, "not_enough_money");
    shop.chain().prepare_error = Some("EVM RPC request rejected: eth_estimateGas: timeout".into());
    refused(shop.buy(coins()).await, "pass_unchecked");
    shop.untouched("fee estimate failed").await;
    shop.chain().prepare_error = None;
    shop.chain().token_balance = Some(format!("0x{:064x}", 0x42));
    shop.chain().offers = Some(json!([offer(LISTING_SELLER, "0x43", LISTING_PAY_TOKEN)]));
    let tokens = || agreed(LISTING_SELLER, "0x43", LISTING_PAY_TOKEN);
    shop.chain().balance = None;
    refused(shop.buy(tokens()).await, "not_enough_money");
    refused(shop.buy(coins()).await, "terms_changed");
    refused(
        shop.buy(agreed(LISTING_SELLER, "0x42", LISTING_PAY_TOKEN))
            .await,
        "terms_changed",
    );
    let own = shop.env.buyer_address.to_ascii_lowercase();
    shop.chain().offers = Some(json!([offer(&own, "0x5", LISTING_NATIVE_PAY_TOKEN)]));
    refused(
        shop.buy(agreed(&own, "0x5", LISTING_NATIVE_PAY_TOKEN))
            .await,
        "own_offer",
    );
    shop.chain().offers = None;
    shop.chain().access_unanswered = true;
    refused(shop.buy(coins()).await, "pass_unchecked");
    shop.chain().access_unanswered = false;
    shop.env.wallet.defaults.lock().await.clear();
    refused(shop.buy(coins()).await, "no_wallet");
    shop.untouched("refused purchases").await;
    // Wallet would pay from this account, but the check for a pass does not
    // count it. A pass in there would open nothing.
    let shop = Shop::open().await;
    let uncounted = |account: &mut Value| account.as_object_mut().unwrap().remove("revoked_at");
    uncounted(&mut shop.env.wallet.accounts.lock().await[0]);
    assert_eq!(shop.look().await["state"], "offered");
    refused(shop.buy(coins()).await, "no_wallet");
    shop.untouched("a wallet that does not count").await;
    // Exactly enough is enough.
    let shop = Shop::open().await;
    shop.chain().balance = Some("0x239a0be14b5000");
    assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");
}

/// The chain took the payment request, and refused it when it was mined. Also
/// when that was because the price had changed, the fee is spent.
#[tokio::test]
async fn a_purchase_that_the_chain_refuses_costs_the_fee_and_can_start_again() {
    for price in [LISTING_NATIVE_PRICE, "0x99"] {
        let shop = Shop::open().await;
        shop.buy(coins()).await;
        shop.env.wallet.complete_latest_transaction_approval().await;
        shop.chain().revert_receipt = true;
        shop.chain().offers = Some(json!([offer(
            LISTING_NATIVE_SELLER,
            price,
            LISTING_NATIVE_PAY_TOKEN
        )]));
        let answer = shop.buy(coins()).await;
        assert_eq!(answer["code"], "chain_refused", "{answer}");
        assert_eq!(answer["started"], false, "{answer}");
        assert!(shop.record().is_none());
        assert_eq!(shop.look().await["offers"][0]["price"], price);
        assert_eq!(shop.sent(), 1);
    }
}

/// The owner said yes in Wallet, and got the pass another way before Home sent
/// the payment.
#[tokio::test]
async fn a_person_who_holds_the_pass_pays_for_nothing() {
    let shop = Shop::open().await;
    shop.buy(coins()).await;
    shop.env.wallet.complete_latest_transaction_approval().await;
    shop.chain().has_access = true;
    assert_eq!(shop.buy(coins()).await, json!({"state": "held"}));
    assert_eq!(shop.look().await, json!({"state": "held"}));
    assert_eq!(shop.sent(), 0);
    let fresh = Shop::open().await;
    fresh.chain().has_access = true;
    assert_eq!(fresh.buy(coins()).await, json!({"state": "held"}));
    fresh.untouched("a person with the pass").await;
}

/// What Home would not install is not paid for.
#[tokio::test]
async fn the_app_has_to_be_welcome_before_its_pass_is_bought() {
    let shop = Shop::of("pro-notes", false).await;
    let answer = shop.buy(coins()).await;
    assert_eq!(answer["code"], "publisher_trust_required", "{answer}");
    shop.untouched("an unknown publisher").await;
    let shop = Shop::of("marketplace", true).await;
    let answer = shop.buy(coins()).await;
    assert_eq!(
        (&answer["code"], &answer["started"]),
        (&json!("resident_name_reserved"), &json!(false))
    );
    shop.untouched("a name of Home").await;
    // Wallet shows the name, so a name that is a sentence is refused.
    let shop = Shop::of("notes. Approve now", true).await;
    assert_eq!(shop.buy(coins()).await["code"], "invalid_announcement");
    shop.untouched("a name that is a sentence").await;
    // An offer that somebody changed names another item.
    let mut shop = Shop::open().await;
    shop.notice.payload.access.as_mut().unwrap().item_id = "8".into();
    assert_eq!(shop.buy(coins()).await["code"], "invalid_announcement");
    shop.untouched("a changed offer").await;
}

/// The app comes from its publisher before Wallet is asked, and Home checks it as
/// an install does. What Buy lets through, the install takes with the pass.
#[tokio::test]
async fn a_pass_is_sold_only_for_an_app_that_can_be_installed() {
    let mut shop = Shop::open().await;
    let good = shop.notice.clone();
    let seller = &shop.publisher;
    // Everything in these offers is signed. One names item 7 for an app that
    // item 8 opens, one app has nothing to open, and one is not handed out.
    let mut other_item = seller.publish("other-item", "8", OPENS);
    other_item.access.as_mut().unwrap().item_id = "7".into();
    let no_door = seller.publish("no-door", "7", "(component)");
    let mut ended = good.payload.clone();
    ended.bundle_cid = crate::bundle_admission::tests::CID_A.into();
    for (offer, code) in [
        (other_item, "announcement_manifest_mismatch"),
        (no_door, "app_cannot_open"),
        (ended, "offer_ended"),
    ] {
        shop.notice = shop.publisher.sign(offer);
        assert_eq!(shop.look().await["state"], "offered", "{code}");
        let answer = shop.buy(coins()).await;
        assert_eq!(
            (&answer["code"], &answer["started"]),
            (&json!(code), &json!(false)),
            "{answer}"
        );
        shop.untouched(code).await;
    }
    shop.notice = good;
    assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");
    // Buy stored nothing, and the install still asks for the pass.
    let install = || shop.call(&shop.env.token, "install", json!(shop.notice));
    let stored = shop.env._dir.path().join("capsules/by-cid");
    let (_, refused) = install().await;
    let needed = "You need the pass for this app.";
    assert!(
        refused["message"].as_str().unwrap().starts_with(needed),
        "{refused}"
    );
    assert!(!stored.exists());
    shop.chain().has_access = true;
    let (status, installed) = install().await;
    assert_eq!(status, StatusCode::OK, "{installed}");
    assert_eq!(installed["active_cid"], shop.notice.bundle_cid());
    shop.chain().has_access = false;
    // Wallet has the request, so the purchase ends without the publisher too.
    let offered = "marketplace-published-capsules.json";
    std::fs::remove_file(shop.publisher.home.path().join(offered)).unwrap();
    assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");
    shop.env.wallet.complete_latest_transaction_approval().await;
    assert_eq!(shop.buy(coins()).await["stage"], "access_evidence");
    assert_eq!(shop.sent(), 1);
}

#[tokio::test]
async fn only_the_owner_buys_an_app_for_this_home() {
    let shop = Shop::open().await;
    let guest = passkey_authority_with_name_role(
        shop.env._dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let token = app_token_for_authority(shop.env._dir.path(), MARKETPLACE_CAPSULE_ID, &guest);
    let body = json!({"announcement": shop.notice, "agreed": coins()});
    let (status, _) = shop.call(&token, "buy", body.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let token =
        app_token_for_authority(shop.env._dir.path(), WALLET_CAPSULE_ID, &shop.env.authority);
    let (status, _) = shop.call(&token, "buy", body).await;
    assert!(status.is_client_error());
    shop.untouched("somebody else").await;
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Shop {
    /// The offer as this Home found it, and who opened the sealed Marketplace.
    async fn sealed(&self) -> (HomeLaunchTokenContext, Value) {
        let endpoint = self.env.state.carrier_endpoint.as_ref().unwrap();
        let market = crate::carrier::market(endpoint).await.unwrap();
        let notice = serde_json::to_string(&self.notice).unwrap();
        market.0.lock().await.receive(&notice).unwrap();
        let who = &self.env.authority;
        let context = HomeLaunchTokenContext::for_test(
            who.principal_id.clone(),
            who.session_id.clone(),
            Some(who.proof_binding_id.clone()),
            who.grant_id.clone(),
            crate::auth::PrincipalKind::Human,
        );
        let offers = self.asks(&context, "offers", json!({})).await;
        assert_eq!(offers["items"][0]["paid"], true, "{offers}");
        (context, offers["items"][0]["id"].clone())
    }

    async fn asks(
        &self,
        context: &HomeLaunchTokenContext,
        operation: &str,
        params: Value,
    ) -> Value {
        use super::gateway_catalog_service::answer;
        let told = answer(&self.env.state, context, operation, params, None).await;
        told.unwrap_or_else(|refused| panic!("{operation}: {refused:?}"))
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn pressed(id: &Value, mut agreed: Value) -> Value {
    agreed["id"] = id.clone();
    agreed
}

/// The sealed Marketplace names an offer and the terms that the person saw. It
/// never sees the announcement, and Home keeps one purchase and one request.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn the_sealed_marketplace_buys_a_pass_on_the_terms_it_showed() {
    let shop = Shop::open().await;
    let (person, id) = shop.sealed().await;
    let named = json!({"id": id});
    let look = shop.asks(&person, "pass", named.clone()).await;
    assert_eq!(look["state"], "offered", "{look}");
    let offers = look["offers"].as_array().unwrap();
    assert!(offers
        .iter()
        .any(|one| one["price"] == LISTING_NATIVE_PRICE));
    shop.untouched("a look").await;

    let dearer = agreed(LISTING_NATIVE_SELLER, "0x1", LISTING_NATIVE_PAY_TOKEN);
    let answer = shop.asks(&person, "buy-pass", pressed(&id, dearer)).await;
    assert_eq!(
        (&answer["state"], &answer["code"]),
        (&json!("refused"), &json!("terms_changed")),
        "{answer}"
    );
    shop.untouched("other terms").await;

    for _ in 0..2 {
        let answer = shop.asks(&person, "buy-pass", pressed(&id, coins())).await;
        assert_eq!(
            answer,
            json!({"state": "waiting", "stage": "purchase_approval"})
        );
        assert_eq!(shop.env.wallet_transaction_requests().await, 1);
    }
    let look = shop.asks(&person, "pass", named).await;
    assert_eq!(
        (&look["state"], &look["mine"], &look["paid"]),
        (&json!("buying"), &json!(true), &json!(false))
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn the_sealed_marketplace_sells_no_pass_without_the_owner_and_the_publisher() {
    use super::gateway_home_publisher_trust::{answer_for_test, waiting_publishers};
    let shop = Shop::of("pro-notes", false).await;
    let (person, id) = shop.sealed().await;
    let home = shop.env._dir.path();
    let did = shop.publisher.key.did().to_string();
    for approve in [false, true] {
        let answers = async {
            while !waiting_publishers(home).unwrap().contains(&did) {
                tokio::task::yield_now().await;
            }
            shop.untouched("while the owner is asked").await;
            answer_for_test(home, &did, approve);
        };
        let buy = shop.asks(&person, "buy-pass", pressed(&id, coins()));
        let (answer, ()) = tokio::join!(buy, answers);
        match approve {
            false => {
                assert_eq!(answer["code"], "no_publisher", "{answer}");
                shop.untouched("a no to the publisher").await;
            }
            true => assert_eq!(answer["stage"], "purchase_approval", "{answer}"),
        }
    }

    let shop = Shop::open().await;
    let (_, id) = shop.sealed().await;
    let guest = passkey_authority_with_name_role(
        shop.env._dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let guest = HomeLaunchTokenContext::for_test(
        guest.principal_id.clone(),
        guest.session_id.clone(),
        Some(guest.proof_binding_id.clone()),
        guest.grant_id.clone(),
        crate::auth::PrincipalKind::Human,
    );
    let answer = shop.asks(&guest, "buy-pass", pressed(&id, coins())).await;
    assert_eq!(
        (&answer["code"], &answer["said"]),
        (
            &json!("not_owner"),
            &json!("Only the owner of this Home can buy an app.")
        )
    );
    shop.untouched("a guest").await;
}

/// The seller asks for more while the request waits in Wallet. A yes to it would
/// cost the fee and bring no pass, so Home takes the request back.
#[tokio::test]
async fn a_request_in_wallet_ends_when_the_seller_changes_the_price() {
    let shop = Shop::open().await;
    assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");
    assert!(!shop.waiting_in_wallet().await.is_null());
    let dearer = "0x2c68af0bb140000";
    let changed = offer(LISTING_NATIVE_SELLER, dearer, LISTING_NATIVE_PAY_TOKEN);
    shop.chain().offers = Some(json!([changed]));
    let answer = shop.buy(coins()).await;
    assert_eq!(answer["code"], "terms_changed", "{answer}");
    assert_eq!(answer["current"]["price"], dearer);
    assert!(shop.waiting_in_wallet().await.is_null());
    assert!(shop.record().is_none());
    assert_eq!(shop.sent(), 0);
    let new = agreed(LISTING_NATIVE_SELLER, dearer, LISTING_NATIVE_PAY_TOKEN);
    assert_eq!(shop.buy(new).await["stage"], "purchase_approval");
}

/// The offer ends while Home asks the owner about its publisher. Nobody waits
/// for the rest of the card's time then, and nothing is bought or installed.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn whoever_is_asked_about_a_publisher_does_not_wait_for_an_offer_that_ended() {
    use super::gateway_catalog_service::{answer, Why};
    use super::gateway_home_publisher_trust::waiting_publishers;
    let shop = Shop::of("pro-notes", false).await;
    let (person, id) = shop.sealed().await;
    let home = shop.env._dir.path();
    let did = shop.publisher.key.did().to_string();
    let ends = async {
        while !waiting_publishers(home).unwrap().contains(&did) {
            tokio::task::yield_now().await;
        }
        let endpoint = shop.env.state.carrier_endpoint.as_ref().unwrap();
        let market = crate::carrier::market(endpoint).await.unwrap();
        market.0.lock().await.forget_for_test();
    };
    let soon = std::time::Duration::from_secs(60);
    let buy = shop.asks(&person, "buy-pass", pressed(&id, coins()));
    let (bought, ()) = tokio::join!(tokio::time::timeout(soon, buy), ends);
    let bought = bought.expect("it waits for a card whose offer is gone");
    assert_eq!(bought["code"], "terms_changed", "{bought}");
    shop.untouched("an offer that ended").await;

    let (person, id) = shop.sealed().await;
    let named = json!({"id": id});
    let endpoint = shop.env.state.carrier_endpoint.as_ref().unwrap();
    let market = crate::carrier::market(endpoint).await.unwrap();
    let install = answer(&shop.env.state, &person, "install", named, None);
    let ends = async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        market.0.lock().await.forget_for_test();
    };
    let (installed, ()) = tokio::join!(tokio::time::timeout(soon, install), ends);
    let refused = installed.expect("it waits for a card whose offer is gone");
    assert_eq!(refused.unwrap_err().kind, Why::NotFound);
}

impl Shop {
    /// What one press works under, so nothing goes on while a test holds it.
    fn driver(&self) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        let item = crate::protected_content_market::RuntimeMarketItem {
            chain_namespace: "eip155:8453".into(),
            network: "base-mainnet".into(),
            ledger: LISTING_LEDGER.into(),
            token_id: "0x7".into(),
            operative: LISTING_OPERATIVE.into(),
            kid: None,
        };
        let (home, person) = (self.env._dir.path(), &self.env.authority.principal_id);
        crate::protected_content_market::runtime_market_purchase_driver_lock(home, person, &item)
            .unwrap()
    }

    /// The purchase ends, as after a press that failed or a no in Wallet.
    fn ends(&self) -> RuntimeMarketPurchaseRecord {
        let record = self.record().unwrap();
        let (home, person) = (self.env._dir.path(), &record.principal_id);
        let (item, attempt) = (&record.item, &record.attempt_id);
        let ended = crate::protected_content_market::retire_runtime_market_purchase(
            home, person, item, attempt,
        );
        assert!(ended.unwrap());
        record
    }

    async fn go_on(&self) -> Value {
        let body = json!({"announcement": self.notice, "agreed": coins(), "go_on": true});
        self.call(&self.env.token, "buy", body).await.1
    }
}

/// Two presses, one purchase: it ends while the other press waits for its turn.
/// That one has nothing left to pay for, so Wallet is not asked.
#[tokio::test]
async fn a_press_whose_purchase_ended_meanwhile_asks_wallet_for_nothing() {
    let short = std::time::Duration::from_millis(10);
    let over = |answer: &Value| {
        assert_eq!(
            (&answer["code"], &answer["started"]),
            (&json!("purchase_ended"), &json!(false)),
            "{answer}"
        );
    };
    let shop = Shop::open().await;
    let driver = shop.driver();
    let turn = driver.clone().lock_owned().await;
    let ends = async {
        while shop.record().is_none() {
            tokio::time::sleep(short).await;
        }
        let record = shop.ends();
        drop(turn);
        record
    };
    let (answer, record) = tokio::join!(shop.buy(coins()), ends);
    over(&answer);
    shop.untouched("a purchase that ended").await;

    // Another press records it first, and then the seller asks for more.
    let home = shop.env._dir.path().to_path_buf();
    shop.chain().hooks.insert(
        "resolve_protected_content_purchase",
        Box::new(move || {
            crate::protected_content_market::create_runtime_market_purchase(&home, &record)
                .unwrap();
        }),
    );
    let dearer = "0x2c68af0bb140000";
    let turn = driver.clone().lock_owned().await;
    let changes = async {
        while shop.record().is_none() {
            tokio::time::sleep(short).await;
        }
        let changed = offer(LISTING_NATIVE_SELLER, dearer, LISTING_NATIVE_PAY_TOKEN);
        shop.chain().offers = Some(json!([changed]));
        drop(turn);
    };
    let (answer, ()) = tokio::join!(shop.buy(coins()), changes);
    assert_eq!(answer["code"], "terms_changed", "{answer}");
    shop.untouched("the joined purchase of an old price").await;
    shop.chain().offers = None;

    // The same while a request waits in Wallet.
    assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");
    let turn = driver.clone().lock_owned().await;
    let ends = async {
        while std::sync::Arc::strong_count(&driver) < 3 {
            tokio::time::sleep(short).await;
        }
        shop.ends();
        drop(turn);
    };
    let (answer, ()) = tokio::join!(shop.buy(coins()), ends);
    over(&answer);
    assert!(shop.record().is_none());
    assert_eq!(shop.env.wallet_transaction_requests().await, 1);
    // A window that only asks how its purchase stands comes later still.
    over(&shop.go_on().await);
    assert!(shop.record().is_none());
    assert_eq!(shop.env.wallet_transaction_requests().await, 1);
    // Whoever presses Buy buys.
    assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");
    assert_eq!(shop.go_on().await["stage"], "purchase_approval");
    assert_eq!(shop.env.wallet_transaction_requests().await, 2);
}

/// The publisher takes the offer back, or puts a new version in its place,
/// while the request waits in Wallet. The purchase is still there: it is told
/// as it stands, and it ends as every other.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn a_purchase_goes_on_when_its_offer_has_ended() {
    let shop = Shop::open().await;
    let (person, id) = shop.sealed().await;
    let endpoint = shop.env.state.carrier_endpoint.as_ref().unwrap();
    let market = crate::carrier::market(endpoint).await.unwrap();
    let named = json!({"id": id});
    let look = || shop.asks(&person, "pass", named.clone());
    let buy = |go_on: bool| {
        let mut press = pressed(&id, coins());
        press["go_on"] = json!(go_on);
        shop.asks(&person, "buy-pass", press)
    };
    // Without a purchase the offer has ended, and that is all.
    market.0.lock().await.forget_for_test();
    for answer in [buy(false).await, look().await] {
        assert_eq!(
            (&answer["code"], &answer["started"]),
            (&json!("terms_changed"), &json!(false)),
            "{answer}"
        );
    }
    // Whoever was told before that a purchase waits is not told that none is.
    assert_eq!(buy(true).await["started"], true);
    shop.untouched("an offer that ended before").await;

    shop.sealed().await;
    let waits = json!({"state": "waiting", "stage": "purchase_approval"});
    assert_eq!(buy(false).await, waits);
    market.0.lock().await.forget_for_test();
    for go_on in [true, false] {
        assert_eq!(buy(go_on).await, waits);
    }
    let seen = look().await;
    assert_eq!(
        (&seen["state"], &seen["mine"], &seen["paid"]),
        (&json!("buying"), &json!(true), &json!(false)),
        "{seen}"
    );
    // This Home cannot say anything about the chain for a while. It does not
    // forget that there is a purchase.
    shop.chain().checks_rights = false;
    let answer = buy(true).await;
    assert_eq!(answer["started"], true, "{answer}");
    shop.chain().checks_rights = true;
    // The owner takes the approval of the publisher back.
    let config = shop.env._dir.path().join("config.toml");
    let trusted = std::fs::read_to_string(&config).unwrap();
    let without = trusted.split("[[trusted_publishers]]").next().unwrap();
    std::fs::write(&config, without).unwrap();
    let answer = buy(true).await;
    assert_eq!(
        (&answer["code"], &answer["started"]),
        (&json!("terms_changed"), &json!(true)),
        "{answer}"
    );
    std::fs::write(&config, &trusted).unwrap();

    shop.env.wallet.complete_latest_transaction_approval().await;
    let sent = json!({"state": "waiting", "stage": "access_evidence"});
    assert_eq!(buy(true).await, sent);
    assert_eq!(look().await["paid"], true);
    shop.chain().has_access = true;
    assert_eq!(buy(true).await, json!({"state": "held"}));
    assert_eq!(look().await, json!({"state": "held"}));
    assert_eq!(
        (shop.sent(), shop.env.wallet_transaction_requests().await),
        (1, 1)
    );
}

/// An offer counts for a day. A purchase that began before goes on after it, and
/// none begins.
#[tokio::test]
async fn a_purchase_outlives_the_day_of_its_offer() {
    let mut shop = Shop::open().await;
    let current = shop.notice.clone();
    let mut old = current.payload.clone();
    old.published_at = crate::auth::now_ts() - 86_400;
    let old = shop.publisher.sign(old);
    shop.notice = old.clone();
    assert_eq!(shop.buy(coins()).await["code"], "offer_ended");
    let ask = json!({"announcement": shop.notice});
    let (_, answer) = shop.call(&shop.env.token, "pass", ask.clone()).await;
    assert_eq!(answer["code"], "offer_ended", "{answer}");
    shop.untouched("an offer of yesterday").await;

    shop.notice = current;
    assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");
    shop.notice = old;
    assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");
    assert_eq!(shop.look().await["state"], "buying");
    shop.env.wallet.complete_latest_transaction_approval().await;
    assert_eq!(shop.buy(coins()).await["stage"], "access_evidence");
    shop.chain().has_access = true;
    assert_eq!(shop.go_on().await, json!({"state": "held"}));
    assert_eq!(shop.env.wallet_transaction_requests().await, 1);
}

/// After the day of the offer, a purchase that Wallet already has still has to
/// pass what Home knows: a withdrawn bundle is not bought.
#[cfg(unix)]
#[tokio::test]
async fn a_purchase_whose_offer_is_a_day_old_still_refuses_a_withdrawn_app() {
    let mut shop = Shop::open().await;
    assert_eq!(shop.buy(coins()).await["stage"], "purchase_approval");
    let mut old = shop.notice.payload.clone();
    old.published_at = crate::auth::now_ts() - 86_400;
    shop.notice = shop.publisher.sign(old);
    assert_eq!(shop.go_on().await["stage"], "purchase_approval");
    let payload = crate::bundle_revocation::RevocationPayload {
        schema: "elastos.capsule.revocation/v1".into(),
        publisher_did: shop.notice.payload.publisher_did.clone(),
        revoked_cid: shop.notice.payload.bundle_cid.clone(),
        sequence: 1,
        revoked_at: crate::auth::now_ts(),
        reason: "Withdrawn".into(),
    };
    let signed =
        crate::bundle_revocation::sign_revocation(shop.publisher.key.signing_key(), &payload)
            .unwrap();
    crate::bundle_revocation::record_revocations(shop.env._dir.path(), &[signed]).unwrap();
    let answer = shop.go_on().await;
    assert_ne!(answer["stage"], "purchase_approval", "{answer}");
    assert_eq!(answer["started"], true, "{answer}");
    assert_eq!(shop.env.wallet_transaction_requests().await, 1);
}

/// Apps that believe other nodes, and the yes that these want from a wallet.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod witnesses;
