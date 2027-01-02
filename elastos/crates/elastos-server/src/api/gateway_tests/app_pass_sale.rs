//! Selling the pass of an app from Marketplace, and the owner's switch for paid
//! apps: one record, one request in Wallet, and every unlucky end.

use super::listing_object::*;
use super::*;
use crate::app_pass_sale::{self as sales, PassSale, Progress};
use crate::paid_apps::paid_apps_enabled;

const CHANNEL: &str = "0x00000000000000000000000000000000000000c7";

struct Maker {
    env: ListingEnv,
    wallet_token: String,
}

fn terms(price: &str) -> Value {
    json!({"price": price, "pay_token": LISTING_PAY_TOKEN, "copies": 100, "channel": CHANNEL})
}

impl Maker {
    async fn open() -> Self {
        let chain = ListingChainFixture {
            checks_rights: true,
            sells: Some(PassSaleFixture::default()),
            ..Default::default()
        };
        Self::with(chain).await
    }

    async fn with(chain: ListingChainFixture) -> Self {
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
            apps: [MARKETPLACE_CAPSULE_ID, WALLET_CAPSULE_ID]
                .map(Into::into)
                .to_vec(),
        };
        let home = env._dir.path();
        crate::auth::store_session_grant(home, grant.clone()).unwrap();
        let launch = |app| issue_home_launch_token_for_auth_grant(home, app, &grant).unwrap();
        let wallet_token = launch(WALLET_CAPSULE_ID);
        env.token = launch(MARKETPLACE_CAPSULE_ID);
        Self { env, wallet_token }
    }

    fn home(&self) -> &std::path::Path {
        self.env._dir.path()
    }

    fn chain(&self) -> std::sync::MutexGuard<'_, ListingChainFixture> {
        self.env.chain.lock().unwrap()
    }

    fn receipt(&self, refusal: Option<&'static str>) {
        self.chain().sells.as_mut().unwrap().receipt_refusal = refusal;
    }

    async fn call(&self, token: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let request = test_browser_request("localhost:61180", "null")
            .method(if body.is_some() { "POST" } else { "GET" })
            .uri(format!("/api/apps/{path}"))
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
            .unwrap();
        let response = self.env.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let answer = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, answer)
    }

    async fn sell(&self, app_name: &str, terms: Option<Value>) -> Value {
        let body = json!({"app_name": app_name, "terms": terms});
        let path = "marketplace/passes/sell";
        self.call(&self.env.token, path, Some(body)).await.1
    }

    async fn look(&self) -> Value {
        let (status, answer) = self.call(&self.env.token, "marketplace/passes", None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer
    }

    async fn turn(&self, on: bool) -> (StatusCode, Value) {
        let body = Some(json!({"on": on}));
        self.call(&self.env.token, "marketplace/paid-apps", body)
            .await
    }

    fn record(&self) -> Option<PassSale> {
        sales::load(self.home(), "pro-notes").unwrap()
    }

    fn sent(&self) -> usize {
        let chain = self.chain();
        let sent = chain.requests.iter();
        sent.filter(|request| request["op"] == "broadcast_transaction")
            .count()
    }

    async fn asked(&self) -> usize {
        self.env.wallet_transaction_requests().await
    }

    fn config(&self) -> String {
        std::fs::read_to_string(self.home().join("config.toml")).unwrap()
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_ninth_app_stops_before_wallet_but_an_existing_name_can_sell() -> anyhow::Result<()> {
    use crate::marketplace_capsule_publish::{
        publish_signed_third_party_bundle, tests::built_from_init,
    };

    let maker = Maker::open().await;
    let home = maker.home().canonicalize()?;
    let work = tempfile::tempdir()?;
    let holder = crate::publisher_key::open_publisher_key(&home)?
        .did()
        .to_string();
    for index in 0..7 {
        let app = built_from_init(work.path(), &format!("notes-{index}"))?;
        publish_signed_third_party_bundle(&home, holder.clone(), &app)?;
    }
    // Fill the last place after the first check, before Wallet gets the request.
    let eighth = built_from_init(work.path(), "notes-7")?;
    maker.chain().hooks.insert(
        "prepare_transaction",
        Box::new(move || {
            publish_signed_third_party_bundle(&home, holder, &eighth).unwrap();
        }),
    );
    let raced = maker.sell("pro-notes", Some(terms("5"))).await;
    assert_eq!(raced["code"], "too_many_names", "{raced}");
    assert!(maker.record().is_none());
    assert_eq!((maker.asked().await, maker.sent()), (0, 0));

    let before = maker.chain().requests.len();
    let answer = maker.sell("pro-notes", Some(terms("5"))).await;
    assert_eq!(answer["code"], "too_many_names", "{answer}");
    assert_eq!(maker.chain().requests.len(), before);
    assert_eq!(
        answer["message"],
        crate::marketplace_capsule_publish::TOO_MANY_NAMES
    );
    assert!(!answer["message"]
        .as_str()
        .unwrap()
        .contains("was not published"));
    assert!(maker.record().is_none());
    assert_eq!((maker.asked().await, maker.sent()), (0, 0));
    let existing = maker.sell("notes-3", Some(terms("5"))).await;
    assert_eq!(existing["stage"], "purchase_approval", "{existing}");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_paid_app_reserves_the_last_place_until_publication() -> anyhow::Result<()> {
    check_last_place(false).await
}

#[cfg(unix)]
#[tokio::test]
async fn witnesses_do_not_keep_a_withdrawn_pass_reservation() -> anyhow::Result<()> {
    check_last_place(true).await
}

#[cfg(unix)]
async fn check_last_place(with_witnesses: bool) -> anyhow::Result<()> {
    use crate::marketplace_capsule_publish::{
        publish_signed_third_party_bundle, room_for_name, tests::built_from_init, TOO_MANY_NAMES,
    };
    let maker = Maker::open().await;
    let home = maker.home().canonicalize()?;
    let work = tempfile::tempdir()?;
    let holder = crate::publisher_key::open_publisher_key(&home)?
        .did()
        .to_string();
    let publish = |name: &str| {
        let app = built_from_init(work.path(), name)?;
        publish_signed_third_party_bundle(&home, holder.clone(), &app)
    };
    for index in 0..7 {
        publish(&format!("notes-{index}"))?;
    }
    let first = maker.sell("pro-notes", Some(terms("5"))).await;
    assert_eq!(first["stage"], "purchase_approval");
    let second = maker.sell("more-notes", Some(terms("5"))).await;
    assert_eq!(second["code"], "too_many_names", "{second}");
    assert_eq!(maker.asked().await, 1);
    assert!(sales::load(&home, "more-notes")?.is_none());
    maker
        .env
        .wallet
        .complete_latest_transaction_approval()
        .await;
    assert_eq!(maker.sell("pro-notes", None).await["state"], "on_sale");
    assert_eq!(
        publish("free-notes").err().unwrap().to_string(),
        TOO_MANY_NAMES
    );
    let app = built_from_init(work.path(), "pro-notes")?;
    sales::write_item_into_project(&home, &app)?;
    if with_witnesses {
        let file = app.join("capsule.json");
        let mut manifest: Value = serde_json::from_slice(&std::fs::read(&file)?)?;
        let witnesses = [1u8, 2, 3].map(|seed| {
            json!({"key": elastos_identity::derive_did(&[seed; 32]).1,
                "address": format!("https://w{seed}.example")})
        });
        manifest["access"]["witnesses"] = json!(witnesses);
        std::fs::write(file, manifest.to_string())?;
    }
    let listed = publish_signed_third_party_bundle(&home, holder.clone(), &app)?;
    assert_eq!(crate::carrier::offered_names(&home).len(), 8);
    let mut sale = maker.record().unwrap();
    assert!(sale.published);
    // Recreate a stop after storing the bundle but before adding it to the offer list.
    sale.published = false;
    assert!(sales::update(&home, &sale)?);
    let cid = listed.bundle_cid();
    crate::carrier::remove_published_bundle(&home, &cid.parse()?)?;
    std::fs::remove_file(home.join(format!("marketplace-published/{cid}.notice")))?;
    assert_eq!(crate::carrier::offered_names(&home).len(), 7);
    assert!(!room_for_name(&home, "other-notes"));
    let retry = publish_signed_third_party_bundle(&home, holder.clone(), &app)?;
    assert_eq!(retry.bundle_cid(), cid);
    assert!(maker.record().unwrap().published);
    // The listing went live, but Home stopped before it marked the sale.
    assert!(sales::update(&home, &sale)?);
    crate::app_catalog::withdraw_app(&home, listed.bundle_cid(), "Ended", false)?;
    assert!(maker.record().unwrap().published);
    assert_eq!(crate::carrier::offered_names(&home).len(), 7);
    assert!(room_for_name(&home, "other-notes"));

    // An older Home already withdrew the app and never wrote this field.
    let file = std::fs::read_dir(home.join("app-pass-sales"))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|kind| kind == "json"))
        .unwrap();
    let mut old = json!(sale);
    old.as_object_mut().unwrap().remove("published");
    let original_item = old["progress"]["on_sale"]["item"].clone();
    old["progress"]["on_sale"]["item"]["item_id"] = json!("32");
    std::fs::write(&file, old.to_string())?;
    assert!(!room_for_name(&home, "other-notes"));
    old["progress"]["on_sale"]["item"] = original_item;
    std::fs::write(&file, old.to_string())?;
    assert!(!maker.record().unwrap().published);
    publish("other-notes")?;
    assert_eq!(crate::carrier::offered_names(&home).len(), 8);
    Ok(())
}

#[tokio::test]
async fn a_sale_needs_the_base_data_fee_before_wallet() {
    let maker = Maker::open().await;
    maker.chain().balance = Some("0x1319718a5000");
    maker.chain().data_fee = Some(Value::Null);
    let answer = maker.sell("pro-notes", Some(terms("5"))).await;
    assert_eq!(answer["code"], "pass_unchecked", "{answer}");
    assert!(maker.record().is_none());
    assert_eq!((maker.asked().await, maker.sent()), (0, 0));
    maker.chain().data_fee = Some(json!("0x1"));
    let answer = maker.sell("pro-notes", Some(terms("5"))).await;
    assert_eq!(answer["code"], "not_enough_money", "{answer}");
    assert!(maker.record().is_none());
    assert_eq!(maker.asked().await, 0);
    maker.chain().balance = Some("0x1319718a5001");
    maker.chain().funds_balance = Some("0x1319718a5000");
    let answer = maker.sell("pro-notes", Some(terms("5"))).await;
    assert_eq!(answer["code"], "not_enough_money", "{answer}");
    assert!(maker.record().is_none());
    assert_eq!((maker.asked().await, maker.sent()), (0, 0));
    maker.chain().funds_balance = None;
    assert_eq!(
        maker.sell("pro-notes", Some(terms("5"))).await["stage"],
        "purchase_approval"
    );
}

/// The whole way: one record, one request in Wallet that says what it does, one
/// transaction, and the item that goes into the app.
#[tokio::test]
async fn a_maker_puts_the_pass_of_an_app_up_for_sale() {
    let maker = Maker::open().await;
    let none = maker.look().await;
    assert_eq!((&none["on"], &none["passes"]), (&json!(true), &json!([])));
    assert_eq!(none["currencies"][0]["symbol"], "USDC");

    let waiting = json!({"state": "waiting", "stage": "purchase_approval"});
    assert_eq!(maker.sell("pro-notes", Some(terms("5"))).await, waiting);
    let recorded = maker.record().unwrap();
    assert_eq!(recorded.progress, Progress::Asked);
    // Two more presses and a page that knows only the name ask for nothing new.
    let (left, right) = tokio::join!(
        maker.sell("pro-notes", Some(terms("5.0"))),
        maker.sell("pro-notes", None)
    );
    assert_eq!((&left, &right), (&waiting, &waiting));
    assert_eq!((maker.asked().await, maker.sent()), (1, 0));
    assert_eq!(maker.record().unwrap(), recorded);
    let seen = maker.look().await["passes"][0].clone();
    assert_eq!(
        (&seen["state"], &seen["mine"]),
        (&json!("asked"), &json!(true))
    );
    assert_eq!(seen["price"], "0x4c4b40");
    assert_eq!(seen["currency"]["decimals"], 6);

    // Wallet says what the owner agrees to, read out of the instruction itself.
    let summary = maker
        .call(&maker.wallet_token, "wallet/wallet/summary", None)
        .await
        .1;
    let request = &summary["wallet_approvals"]["approval_requests"][0];
    assert_eq!(request["reason"], "Put the pass of pro-notes up for sale");
    assert_eq!(
        request["review"]["purchase"],
        json!({"step": "sell", "app": "pro-notes", "price": "0x4c4b40", "copies": "0x64",
            "pay_token": LISTING_PAY_TOKEN, "channel": CHANNEL,
            "currency": {"symbol": "USDC", "decimals": 6}}),
        "{request}"
    );

    maker.receipt(Some("protected_content_mint_receipt_pending"));
    maker
        .env
        .wallet
        .complete_latest_transaction_approval()
        .await;
    let settling = json!({"state": "waiting", "stage": "chain_settlement"});
    assert_eq!(maker.sell("pro-notes", None).await, settling);
    assert!(matches!(
        maker.record().unwrap().progress,
        Progress::Sent { .. }
    ));
    // A chain that is silent, or says something odd, is no end of a sale that is
    // out. Neither is a wallet that is gone.
    maker.env.wallet.defaults.lock().await.clear();
    for silence in [
        "upstream_unreachable",
        "protected_content_mint_receipt_failed",
    ] {
        maker.receipt(Some(silence));
        assert_eq!(maker.sell("pro-notes", None).await, settling, "{silence}");
    }
    maker.receipt(None);
    let sold = maker.sell("pro-notes", None).await;
    let item = json!({"chain": "base-mainnet", "contract": CHANNEL, "item_id": "31"});
    assert_eq!((&sold["state"], &sold["item"]), (&json!("on_sale"), &item));
    assert_eq!((maker.asked().await, maker.sent()), (1, 1));
    // Refresh reads stock once. Reopening the sale makes no new request in Wallet.
    let before = maker.chain().requests.len();
    assert_eq!(maker.look().await["passes"][0]["item"], item);
    assert_eq!(maker.sell("pro-notes", None).await["state"], "on_sale");
    let after = maker.chain().requests[before..].to_vec();
    let operations: Vec<_> = after.iter().map(|it| it["op"].as_str().unwrap()).collect();
    assert_eq!(
        operations,
        [
            "describe_protected_content_creator_mint_source",
            "resolve_protected_content_item_offers",
            "describe_protected_content_creator_mint_source",
        ]
    );

    // The passes of this app exist. Others on other terms would lock their
    // holders out of its next version.
    let other = maker.sell("pro-notes", Some(terms("6"))).await;
    assert_eq!(other["code"], "other_terms");
    assert_eq!((maker.asked().await, maker.sent()), (1, 1));
}

#[tokio::test]
async fn a_seller_sees_current_stock_for_their_own_pass() {
    let maker = Maker::open().await;
    maker.sell("pro-notes", Some(terms("5"))).await;
    maker
        .env
        .wallet
        .complete_latest_transaction_approval()
        .await;
    let made = maker.sell("pro-notes", None).await;
    assert_eq!(made["state"], "on_sale");
    maker.chain().items.insert(
        (CHANNEL.into(), PASS_TOKEN_ID.into()),
        (LISTING_OPERATIVE.into(), String::new()),
    );
    let mut offers = default_listing_offers();
    offers[0]["seller"] = made["address"].clone();
    maker.chain().offers = Some(offers.clone());
    assert_eq!(maker.look().await["passes"][0]["state"], "on_sale");
    offers[0]["quantity"] = json!("0x0");
    maker.chain().offers = Some(offers);
    assert_eq!(maker.look().await["passes"][0]["state"], "sold_out");
    maker.chain().offers = Some(json!([]));
    let sold = maker.look().await;
    assert_eq!(sold["passes"][0]["state"], "sold_out");
    assert_eq!(sold["passes"][0]["item"], made["item"]);
    // The gateway shows at most 32 offers. Only a seller in that part is known.
    let mut many = vec![default_listing_offers()[1].clone(); 33];
    for (index, offer) in many.iter_mut().enumerate() {
        offer["seller"] = json!(format!("0x{index:040x}"));
    }
    many[32]["seller"] = made["address"].clone();
    maker.chain().offers = Some(json!(many));
    assert_eq!(maker.look().await["passes"][0]["state"], "stock_unknown");
    many.swap(0, 32);
    maker.chain().offers = Some(Value::Array(many));
    assert_eq!(maker.look().await["passes"][0]["state"], "on_sale");
    maker.chain().offers_unavailable = true;
    assert_eq!(maker.look().await["passes"][0]["state"], "stock_unknown");
    assert_eq!((maker.asked().await, maker.sent()), (1, 1));
}

#[tokio::test]
async fn a_no_in_wallet_ends_the_sale_and_a_new_press_starts_another() {
    let maker = Maker::open().await;
    maker.sell("pro-notes", Some(terms("5"))).await;
    let first = maker.record().unwrap();
    maker
        .env
        .wallet
        .set_latest_transaction_approval_status("rejected")
        .await;
    let answer = maker.sell("pro-notes", None).await;
    assert_eq!(answer["code"], "declined", "{answer}");
    assert!(maker.record().is_none());
    assert_eq!(maker.sell("pro-notes", None).await["code"], "not_started");
    // Now with another price, because nothing was made on the first one.
    maker.sell("pro-notes", Some(terms("7"))).await;
    let next = maker.record().unwrap();
    assert_ne!(next.attempt_id, first.attempt_id);
    assert_ne!(next.content_access_id, first.content_access_id);
    assert_eq!(maker.sent(), 0);
}

/// The seller says that their wallet did not send it. That ends this sale, and
/// they did not say no to it: it may have been sent.
#[tokio::test]
async fn a_sale_that_its_seller_gave_up_may_have_been_sent() {
    let maker = Maker::open().await;
    maker.sell("pro-notes", Some(terms("5"))).await;
    let wallet = &maker.env.wallet;
    wallet
        .set_latest_transaction_approval_status("rejected")
        .await;
    for approval in wallet.approvals.lock().await.iter_mut() {
        approval["rejection_reason"] = json!(elastos_wallet_contract::OWNER_SAYS_NOT_SENT_REASON);
    }
    let answer = maker.sell("pro-notes", None).await;
    assert_eq!(answer["code"], "maybe_sent", "{answer}");
    assert!(maker.record().is_none());
}

/// Wallet holds nothing of the request any more, and its time is over. That ends
/// this sale, and the seller can start another one.
#[tokio::test]
async fn a_sale_that_wallet_forgot_makes_room_for_another_one() {
    let maker = Maker::open().await;
    maker.sell("pro-notes", Some(terms("5"))).await;
    let first = maker.record().unwrap();
    let env = &maker.env;
    let_payments_run_out_for_test(&env.state, &env.authority.principal_id, false);
    env.wallet.approvals.lock().await.clear();
    let answer = maker.sell("pro-notes", None).await;
    assert_eq!(answer["code"], "maybe_sent", "{answer}");
    assert!(maker.record().is_none());
    maker.sell("pro-notes", Some(terms("5"))).await;
    assert_ne!(maker.record().unwrap().attempt_id, first.attempt_id);
}

#[tokio::test]
async fn a_refusal_of_the_chain_costs_the_fee_and_says_so() {
    // Refused when it was mined, and seen by the receipt or by the deeper read.
    for deep in [false, true] {
        let maker = Maker::open().await;
        maker.sell("pro-notes", Some(terms("5"))).await;
        maker
            .env
            .wallet
            .complete_latest_transaction_approval()
            .await;
        maker.chain().revert_receipt = !deep;
        maker.receipt(deep.then_some("protected_content_mint_receipt_finalized_revert"));
        let answer = maker.sell("pro-notes", None).await;
        assert_eq!(answer["code"], "chain_refused", "{deep}: {answer}");
        assert!(maker.record().is_none());
        assert_eq!(maker.sent(), 1);
    }
}

/// Whatever cannot work is said before Wallet is asked, and leaves no record.
#[tokio::test]
async fn what_cannot_be_sold_is_said_before_wallet_is_asked() {
    let maker = Maker::open().await;
    let with = |field: &str, value: Value| {
        let mut asked = terms("5");
        asked[field] = value;
        asked
    };
    for (name, asked, code) in [
        ("Pro Notes", terms("5"), "bad_name"),
        ("homework", terms("5"), "bad_name"),
        ("pro-notes", terms("0"), "bad_price"),
        ("pro-notes", terms("-1"), "bad_price"),
        ("pro-notes", terms("0.0000001"), "bad_price"),
        ("pro-notes", terms("five"), "bad_price"),
        ("pro-notes", with("pay_token", json!(CHANNEL)), "bad_price"),
        ("pro-notes", with("copies", json!(0)), "bad_copies"),
        (
            "pro-notes",
            with("copies", json!(1_000_000_001)),
            "bad_copies",
        ),
        (
            "pro-notes",
            with("channel", json!("my channel")),
            "bad_channel",
        ),
        (
            "pro-notes",
            with("channel", json!(format!("0x{}", "0".repeat(40)))),
            "bad_channel",
        ),
    ] {
        let answer = maker.sell(name, Some(asked.clone())).await;
        assert_eq!(answer["code"], code, "{name} {asked}: {answer}");
    }
    let refused = |maker: Maker, code: &'static str| async move {
        let answer = maker.sell("pro-notes", Some(terms("5"))).await;
        assert_eq!(answer["code"], code, "{answer}");
        assert!(maker.record().is_none(), "{code}");
        assert_eq!((maker.asked().await, maker.sent()), (0, 0), "{code}");
    };
    maker.chain().prepare_error =
        Some("EVM RPC request rejected: eth_estimateGas: code 3: execution reverted".into());
    refused(maker, "channel_refused").await;
    let maker = Maker::open().await;
    maker.chain().prepare_error =
        Some("EVM RPC request rejected: eth_estimateGas: insufficient funds for gas".into());
    refused(maker, "not_enough_money").await;
    let maker = Maker::open().await;
    maker.chain().balance = Some("0x1");
    refused(maker, "not_enough_money").await;
    let maker = Maker::open().await;
    maker.chain().sells.as_mut().unwrap().instruction_refusal = Some("carrier_www_unavailable");
    refused(maker, "web_access").await;
    let maker = Maker::open().await;
    maker.chain().prepare_unavailable = true;
    refused(maker, "pass_unchecked").await;
    let maker = Maker::open().await;
    maker.env.wallet.defaults.lock().await.clear();
    refused(maker, "no_wallet").await;
    // An instruction for something else than what the maker typed.
    for (field, other) in [
        ("to", json!(LISTING_MARKET_CONTRACT)),
        ("value", json!("0x1")),
        ("pay_token", json!(LISTING_NATIVE_PAY_TOKEN)),
        ("op_type_code", json!(2)),
        ("network", json!("esc-mainnet")),
    ] {
        let maker = Maker::open().await;
        let instruction = json!({ field: other });
        maker.chain().sells.as_mut().unwrap().instruction = instruction;
        refused(maker, "pass_unchecked").await;
    }
}

/// The chain has a pass, and not the one that was asked for. Home does not call
/// that a sale, and it does not start another one either.
#[tokio::test]
async fn a_pass_on_other_terms_is_not_called_on_sale() {
    for (field, other) in [
        ("price", json!("0x4c4b41")),
        ("quantity", json!("0x63")),
        ("pay_token", json!(LISTING_NATIVE_PAY_TOKEN)),
        ("token_id", json!(null)),
        ("network", json!("esc-mainnet")),
    ] {
        let maker = Maker::open().await;
        maker.sell("pro-notes", Some(terms("5"))).await;
        maker
            .env
            .wallet
            .complete_latest_transaction_approval()
            .await;
        maker.chain().sells.as_mut().unwrap().made = json!({ field: other });
        let answer = maker.sell("pro-notes", None).await;
        assert_eq!(answer["code"], "made_otherwise", "{field}: {answer}");
        assert!(matches!(
            maker.record().unwrap().progress,
            Progress::Sent { .. }
        ));
    }
}

/// A record that cannot be read may be a pass that people hold.
#[tokio::test]
async fn an_unreadable_record_is_neither_a_sale_nor_a_free_name() {
    let maker = Maker::open().await;
    maker.sell("pro-notes", Some(terms("5"))).await;
    let folder = maker.home().join("app-pass-sales");
    let file = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|kind| kind == "json"))
        .unwrap();
    // A record that somebody changed asks Wallet for nothing.
    let good = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, good.replace("0x4c4b40", "0x000001")).unwrap();
    assert_eq!(maker.sell("pro-notes", None).await["code"], "unread");
    std::fs::write(&file, "{").unwrap();
    let seen = maker.look().await;
    assert_eq!((&seen["passes"], &seen["unread"]), (&json!([]), &json!(1)));
    for asked in [None, Some(terms("5"))] {
        assert_eq!(maker.sell("pro-notes", asked).await["code"], "unread");
    }
    assert_eq!(maker.asked().await, 1);
}

#[tokio::test]
async fn only_the_owner_sells_and_switches() {
    let maker = Maker::open().await;
    let guest = passkey_authority_with_name_role(
        maker.home(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let guest = app_token_for_authority(maker.home(), MARKETPLACE_CAPSULE_ID, &guest);
    let sell = json!({"app_name": "pro-notes", "terms": terms("5")});
    for (path, body) in [
        ("marketplace/passes", None),
        ("marketplace/passes/sell", Some(sell)),
        ("marketplace/passes/channels", Some(json!({}))),
        ("marketplace/paid-apps", Some(json!({"on": false}))),
    ] {
        for token in [&guest, &maker.wallet_token] {
            let (status, _) = maker.call(token, path, body.clone()).await;
            assert!(status.is_client_error(), "{path}");
        }
    }
    assert!(maker.record().is_none());
    assert_eq!(maker.config(), "protected_content = true\n");
}

/// A new Home: one press and paid apps work, without a restart. The settings of
/// the chain come with it, and the other parts of protected content do not.
#[cfg(unix)]
#[tokio::test]
async fn one_press_turns_paid_apps_on_and_one_turns_them_off() {
    use std::os::unix::fs::PermissionsExt;
    let maker = Maker::with(ListingChainFixture {
        sells: Some(PassSaleFixture::default()),
        ..Default::default()
    })
    .await;
    let home = maker.home().to_path_buf();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(home.join("config.toml"), "developer_mode = true\n").unwrap();
    let chain = home.join("protected-content/chain-provider.json");
    assert_eq!(maker.look().await["on"], false);
    let refused = maker.sell("pro-notes", Some(terms("5"))).await;
    assert_eq!(refused["code"], "paid_apps_off");

    // The chain helper does not take the settings: all is as before.
    let (status, answer) = maker.turn(true).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(answer["code"], "not_switched");
    assert_eq!(maker.config().trim(), "developer_mode = true");
    assert!(!chain.exists() && !paid_apps_enabled(&home));

    maker.chain().takes_saved_chain = true;
    for _ in 0..2 {
        assert_eq!(maker.turn(true).await.1, json!({"on": true}));
        assert!(paid_apps_enabled(&home) && chain.is_file());
    }
    assert!(!crate::protected_content_runtime::protected_content_enabled(&home));
    assert!(maker.config().contains("developer_mode = true"));
    let asked = maker.sell("pro-notes", Some(terms("5"))).await;
    assert_eq!(asked["state"], "waiting", "{asked}");

    let settings = std::fs::read(&chain).unwrap();
    assert_eq!(maker.turn(false).await.1, json!({"on": false}));
    assert_eq!(maker.look().await["on"], false);
    assert_eq!(maker.sell("pro-notes", None).await["code"], "paid_apps_off");
    // The sale is not forgotten, and the settings stay for the next time.
    assert!(maker.record().is_some());
    assert_eq!(std::fs::read(&chain).unwrap(), settings);
    assert_eq!(maker.turn(true).await.1, json!({"on": true}));
    assert_eq!(maker.sell("pro-notes", None).await, asked);
}

/// Settings that the owner wrote are used as they are, and a switch that fails
/// takes none of them away.
#[cfg(unix)]
#[tokio::test]
async fn the_switch_leaves_the_owners_own_chain_alone() {
    let maker = Maker::open().await;
    let folder = maker.home().join("protected-content");
    std::fs::create_dir_all(&folder).unwrap();
    let chain = folder.join("chain-provider.json");
    std::fs::write(&chain, "{\"mine\": true}").unwrap();
    assert_eq!(maker.turn(true).await.0, StatusCode::CONFLICT);
    assert_eq!(std::fs::read(&chain).unwrap(), b"{\"mine\": true}");
    maker.chain().takes_saved_chain = true;
    assert_eq!(maker.turn(true).await.0, StatusCode::OK);
    assert_eq!(std::fs::read(&chain).unwrap(), b"{\"mine\": true}");
}
