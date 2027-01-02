//! The numbered copies of a person, through the routes that Marketplace uses.

use super::listing_object::*;
use super::*;
use crate::marketplace_capsule_discovery::sign_capsule_announcement;
use crate::owned_copies::{self as copies, Allowed, Edition};
use crate::publisher_key::PublisherKey;

const COPIES: &str = "/api/apps/marketplace/copies";

/// A Home with its owner and a guest, a maker, and an edition of three copies
/// for five test coins.
struct Shop {
    env: ListingEnv,
    ben: String,
    maker: PublisherKey,
    edition: Edition,
    _maker_home: tempfile::TempDir,
}

impl Shop {
    async fn open(switch: &str) -> Self {
        let env = ListingEnv::new(Default::default(), ListingContentFixture::default()).await;
        let home = env._dir.path();
        let guest = passkey_authority_with_profile_role_credential(
            home,
            "Ben",
            crate::auth::RuntimePrincipalRole::Guest,
            "ben-owned-copies",
        );
        let ben = app_token_for_authority(home, MARKETPLACE_CAPSULE_ID, &guest);
        let maker_home = tempfile::tempdir().unwrap();
        let maker = crate::publisher_key::open_publisher_key(maker_home.path()).unwrap();
        let may = Allowed {
            give: true,
            lend_days: 7,
            sell: true,
            maker_share: 10,
        };
        let edition = Edition::new(maker.did(), 1, "Four seasons", 3, 5, may).unwrap();
        copies::issue(home, maker.signing_key(), &edition).unwrap();
        let config = home.join("config.toml");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str(switch);
        text.push_str(&format!(
            "[[trusted_publishers]]\ndid = {:?}\nfingerprint = {:?}\napproved_at = 1700000000\n",
            maker.did(),
            maker.fingerprint()
        ));
        std::fs::write(&config, text).unwrap();
        Self {
            env,
            ben,
            maker,
            edition,
            _maker_home: maker_home,
        }
    }

    fn id(&self) -> String {
        self.edition.policy().canonical_item_id()
    }

    fn copy(&self) -> Value {
        json!({"edition": self.id(), "number": 1})
    }

    async fn ask(&self, token: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let method = if body.is_some() { "POST" } else { "GET" };
        let request = test_browser_request("localhost:61180", "null")
            .method(method)
            .uri(path)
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

    async fn sees(&self, token: &str) -> Value {
        let (status, view) = self.ask(token, COPIES, None).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        view
    }

    async fn does(&self, token: &str, step: Value) -> Value {
        let (status, view) = self.ask(token, COPIES, Some(step.clone())).await;
        assert_eq!(status, StatusCode::OK, "{step}: {view}");
        view
    }

    async fn refused(&self, token: &str, step: Value) -> String {
        let (status, answer) = self.ask(token, COPIES, Some(step.clone())).await;
        assert_eq!(status, StatusCode::CONFLICT, "{step}: {answer}");
        assert!(answer["message"].as_str().unwrap().ends_with('.'));
        answer["code"].as_str().unwrap().into()
    }

    async fn shown_by_marketplace(&self) -> Value {
        let (status, catalog) = self
            .ask(&self.env.token, "/api/capsules/catalog", None)
            .await;
        assert_eq!(status, StatusCode::OK, "{catalog}");
        catalog["policy"]["owned_copies"].clone()
    }
}

#[tokio::test]
async fn switched_off_marketplace_knows_nothing_of_numbered_copies() {
    let shop = Shop::open("").await;
    assert_eq!(shop.shown_by_marketplace().await, Value::Null);
    let buy = json!({"step": "buy", "edition": shop.id(), "price": 5});
    for body in [None, Some(buy)] {
        let (status, answer) = shop.ask(&shop.env.token, COPIES, body).await;
        assert_eq!((status, answer), (StatusCode::NOT_FOUND, Value::Null));
    }
    // The register is as it was, and an app of an edition has a chain that this
    // Home does not know.
    assert_eq!(copies::read(shop.env._dir.path()).unwrap().height(), 1);
    let (_, answer) = shop.pass("pass", json!({})).await;
    assert_eq!(answer["code"], "pass_unsupported", "{answer}");
}

#[tokio::test]
async fn a_person_buys_gives_lends_and_sells_in_their_own_name_only() {
    let shop = Shop::open("owned_copies = true\n").await;
    let (ada, ben) = (shop.env.token.as_str(), shop.ben.as_str());
    assert_eq!(shop.shown_by_marketplace().await, true);
    let (status, _) = shop.ask("nobody", COPIES, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let view = shop.sees(ben).await;
    let edition = &view["editions"][0];
    assert_eq!(
        (&edition["left"], &edition["price"]),
        (&json!(3), &json!(5))
    );
    let maker = edition["maker"].as_str().unwrap();
    assert!(maker.contains(shop.maker.fingerprint()), "{maker}");
    assert_eq!(view["coins"], 100);
    let name = |view: &Value| view["people"][0]["name"].clone();
    assert_eq!(name(&view), "buyer", "a guest can choose the owner");
    let view = shop.sees(ada).await;
    assert_eq!(name(&view), "Ben", "the owner can choose a guest");
    let to_ben = view["people"][0]["id"].clone();

    let buy = |price| json!({"step": "buy", "edition": shop.id(), "price": price});
    assert_eq!(shop.refused(ada, buy(4)).await, "changed");
    let view = shop.does(ada, buy(5)).await;
    let mine = &view["yours"][0];
    assert_eq!((&mine["copy"], &mine["copies"]), (&shop.copy(), &json!(3)));
    assert_eq!(
        (&view["coins"], &view["editions"][0]["left"]),
        (&json!(95), &json!(2))
    );

    // Ben cannot do anything with her copy, nor speak in her name.
    let gift = json!({"kind": "gift"});
    let offer = |to: &Value, offer: &Value| json!({"step": "offer", "copy": shop.copy(), "to": to, "offer": offer});
    assert_eq!(shop.refused(ben, offer(&to_ben, &gift)).await, "not_yours");
    let take = |seen: &Value| json!({"step": "take", "copy": shop.copy(), "seen": seen});
    assert_eq!(shop.refused(ben, take(&gift)).await, "not_on_offer");
    let mut forged = offer(&to_ben, &gift);
    forged["by"] = json!("ada");
    let (status, _) = shop.ask(ben, COPIES, Some(forged)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // A loan: offered, taken, given back.
    let week = json!({"kind": "loan", "minutes": 60});
    let view = shop.does(ada, offer(&to_ben, &week)).await;
    assert_eq!(
        view["yours"][0]["offered"],
        json!({"to": "Ben", "offer": week})
    );
    let view = shop.sees(ben).await;
    let offered = &view["offers"][0];
    assert_eq!(
        (&offered["from"], &offered["for_you"]),
        (&json!("buyer"), &json!(true))
    );
    assert_eq!(shop.refused(ben, take(&gift)).await, "changed");
    let view = shop.does(ben, take(&week)).await;
    assert_eq!(view["borrowed"][0]["from"], "buyer");
    let lent = shop.sees(ada).await["yours"][0]["lent"].clone();
    assert_eq!(lent["to"], "Ben");
    assert!(lent["until"].as_u64().unwrap() > crate::auth::now_ts());
    assert_eq!(shop.refused(ada, offer(&to_ben, &gift)).await, "lent");
    let back = json!({"step": "return", "copy": shop.copy()});
    let view = shop.does(ben, back).await;
    assert_eq!(view["borrowed"], json!([]));

    // Sold on, to whoever pays: ten percent of 30 go to the maker.
    let sale = json!({"kind": "sale", "price": 30});
    shop.does(ada, offer(&Value::Null, &sale)).await;
    let withdraw = json!({"step": "withdraw", "copy": shop.copy()});
    let view = shop.does(ada, withdraw).await;
    assert_eq!(view["yours"][0]["offered"], Value::Null);
    shop.does(ada, offer(&Value::Null, &sale)).await;
    assert_eq!(shop.sees(ben).await["offers"][0]["for_you"], false);
    let view = shop.does(ben, take(&sale)).await;
    assert_eq!(view["coins"], 70);
    let owners = view["yours"][0]["owners"].as_array().unwrap();
    let owners: Vec<_> = owners.iter().map(|it| it["name"].clone()).collect();
    assert_eq!(owners, ["buyer", "you"]);
    let hers = shop.sees(ada).await;
    assert_eq!((&hers["coins"], &hers["yours"]), (&json!(122), &json!([])));
}

impl Shop {
    /// Marketplace's own two routes for an app that needs a pass.
    async fn pass(&self, path: &str, agreed: Value) -> (StatusCode, Value) {
        let maker = &self.maker;
        let app = json!({"schema": crate::marketplace_capsule_discovery::SCHEMA,
            "publisher_did": maker.did(), "publisher_fingerprint": maker.fingerprint(),
            "holder_did": maker.did(), "published_at": crate::auth::now_ts(),
            "bundle_cid": crate::bundle_admission::tests::CID_A, "detached_signature": "sample",
            "name": "four-seasons", "version": "0.1.0", "description": "Poems", "asks": [],
            "wit_interfaces": elastos_common::app_interfaces(),
            "access": self.edition.policy()});
        let notice =
            sign_capsule_announcement(maker.signing_key(), serde_json::from_value(app).unwrap());
        let mut body = json!({"announcement": notice.unwrap()});
        if path == "buy" {
            body["agreed"] = agreed;
        }
        let path = format!("/api/apps/marketplace/capsules/{path}");
        self.ask(&self.env.token, &path, Some(body)).await
    }
}

/// The Buy button that sells the pass of an app also sells a numbered copy, once,
/// and asks neither a chain nor Wallet.
#[tokio::test]
async fn marketplace_sells_a_numbered_copy_for_test_coins() {
    let shop = Shop::open("owned_copies = true\n").await;
    let (_, now) = shop.pass("pass", json!({})).await;
    assert_eq!(
        (&now["state"], &now["chain"]),
        (&json!("offered"), &json!("the test register"))
    );
    let offer = &now["offers"][0];
    let currency = json!({"symbol": "test coins", "decimals": 0});
    assert_eq!(
        (&offer["price"], &offer["currency"]),
        (&json!("0x5"), &currency)
    );
    let mut agreed =
        json!({"seller": offer["seller"], "price": "0x4", "pay_token": offer["pay_token"]});
    let (_, other) = shop.pass("buy", agreed.clone()).await;
    assert_eq!(
        (&other["state"], &other["code"]),
        (&json!("refused"), &json!("copy_refused"))
    );
    assert!(other["message"].as_str().unwrap().contains("changed"));

    agreed["price"] = json!("0x5");
    for _ in 0..2 {
        let (status, answer) = shop.pass("buy", agreed.clone()).await;
        assert_eq!(
            (status, &answer["state"]),
            (StatusCode::OK, &json!("held")),
            "{answer}"
        );
    }
    let (_, now) = shop.pass("pass", json!({})).await;
    assert_eq!(now, json!({"state": "held"}));
    let view = shop.sees(&shop.env.token).await;
    assert_eq!(
        (&view["coins"], view["yours"].as_array().unwrap().len()),
        (&json!(95), 1)
    );

    // Once others have the rest, the next person finds none.
    for _ in 0..2 {
        let buy = json!({"step": "buy", "edition": shop.id(), "price": 5});
        shop.does(&shop.ben, buy).await;
    }
    let gone = json!({"step": "buy", "edition": shop.id(), "price": 5});
    assert_eq!(shop.refused(&shop.ben, gone).await, "sold_out");
    assert_eq!(shop.sees(&shop.ben).await["editions"], json!([]));
}

/// What the details of an app say about its copies is true for the person who looks.
#[tokio::test]
async fn marketplace_tells_a_loan_and_an_unknown_edition_from_a_copy_and_a_sold_out_one() {
    let mut shop = Shop::open("owned_copies = true\n").await;
    let (ada, ben) = (shop.env.token.clone(), shop.ben.clone());
    let buy = json!({"step": "buy", "edition": shop.id(), "price": 5});
    let view = shop.does(&ben, buy.clone()).await;
    let loan = json!({"kind": "loan", "minutes": 60});
    let offer =
        json!({"step": "offer", "copy": shop.copy(), "to": view["people"][0]["id"], "offer": loan});
    shop.does(&ben, offer).await;
    let (_, before) = shop.pass("pass", json!({})).await;
    assert_eq!(before["state"], "offered", "an offer is no loan yet");
    let take = json!({"step": "take", "copy": shop.copy(), "seen": loan});
    shop.does(&ada, take).await;

    // Ada borrows it. No page says that she has one, and a late press costs nothing.
    let agreed = json!({"seller": before["offers"][0]["seller"], "price": "0x5",
        "pay_token": before["offers"][0]["pay_token"]});
    for path in ["pass", "buy"] {
        let (_, lent) = shop.pass(path, agreed.clone()).await;
        assert_eq!(lent["code"], "copy_refused", "{path}: {lent}");
        let said = lent["message"].as_str().unwrap();
        assert!(said.contains("lent to you"), "{path}: {said}");
    }
    assert_eq!(shop.sees(&ada).await["coins"], 100);
    // With one of her own beside it, she has a copy.
    shop.does(&ada, buy.clone()).await;
    let (_, own) = shop.pass("pass", json!({})).await;
    assert_eq!(own, json!({"state": "held"}));

    // Every copy has an owner, and none of them is Ada.
    shop.does(&ben, buy.clone()).await;
    let back = json!({"step": "offer", "copy": {"edition": shop.id(), "number": 2},
        "to": null, "offer": {"kind": "sale", "price": 1}});
    shop.does(&ada, back).await;
    let sale = json!({"step": "take", "copy": {"edition": shop.id(), "number": 2},
        "seen": {"kind": "sale", "price": 1}});
    shop.does(&ben, sale).await;
    shop.does(&ada, json!({"step": "return", "copy": shop.copy()}))
        .await;
    let (_, gone) = shop.pass("pass", json!({})).await;
    assert_eq!(gone["code"], "pass_not_sold", "{gone}");

    // An edition that this register never got has no owners to speak of.
    let maker = shop.maker.did();
    shop.edition = Edition::new(maker, 2, "Tides", 3, 5, Allowed::default()).unwrap();
    let (_, unknown) = shop.pass("pass", json!({})).await;
    assert_eq!(
        (&unknown["code"], &unknown["message"]),
        (
            &json!("copy_refused"),
            &json!("The register does not know this edition.")
        )
    );
}

/// The sealed Marketplace gets the same register. It names a person by a word
/// that is good only here, and never by their key.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn the_sealed_marketplace_passes_a_copy_on_to_somebody_it_cannot_name() {
    use super::gateway_catalog_service::{answer, Why};
    let shop = Shop::open("owned_copies = true\n").await;
    let who = &shop.env.authority;
    let person = HomeLaunchTokenContext::for_test(
        who.principal_id.clone(),
        who.session_id.clone(),
        Some(who.proof_binding_id.clone()),
        who.grant_id.clone(),
        crate::auth::PrincipalKind::Human,
    );
    let ask = |operation: &'static str, params: Value| {
        let (state, person) = (&shop.env.state, &person);
        async move { answer(state, person, operation, params, None).await }
    };
    let seen = ask("copies", json!({})).await.unwrap();
    assert_eq!(seen["editions"][0]["left"], 3, "{seen}");
    let ben = seen["people"][0].clone();
    assert_eq!(ben["name"], "Ben");
    assert!(ben["id"].as_str().unwrap().starts_with("person:"), "{ben}");
    let buy = json!({"step": "buy", "edition": shop.id(), "price": 5});
    let seen = ask("copy-step", buy).await.unwrap();
    assert_eq!(seen["yours"][0]["copy"], shop.copy());
    let offer = |to: Value| json!({"step": "offer", "copy": shop.copy(), "to": to, "offer": {"kind": "gift"}});
    let nobody = ask("copy-step", offer(json!("person:nobody"))).await;
    assert_eq!(nobody.unwrap_err().kind, Why::NotFound);
    let seen = ask("copy-step", offer(ben["id"].clone())).await.unwrap();
    assert_eq!(seen["yours"][0]["offered"]["to"], "Ben", "{seen}");
    // Ben finds it, for himself.
    assert_eq!(shop.sees(&shop.ben).await["offers"][0]["for_you"], true);
    // What the register refuses is told in its own words.
    let refused = ask("copy-step", offer(ben["id"].clone()))
        .await
        .unwrap_err();
    assert_eq!(refused.kind, Why::Conflict);
    assert!(refused.text.ends_with('.'), "{refused:?}");

    let off = Shop::open("").await;
    let gone = answer(&off.env.state, &person, "copies", json!({}), None).await;
    assert!(gone.is_err());
}
