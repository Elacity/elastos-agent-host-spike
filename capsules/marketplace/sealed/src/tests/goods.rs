use super::*;
use crate::{copies, pass};

mod deadlines;

fn progress(stage: &str, person: bool) -> Json {
    json!({"refused": {"buy_progress": {"schema": "elastos.protected-content.buy-progress/v1",
        "stage": stage, "resumable": true, "awaits_person": person, "connector_id": "MetaMask"}}})
}

fn effect() -> String {
    format!("transaction-effect:sha256:{}", "b".repeat(64))
}

fn done() -> Json {
    json!({"done": {"schema": "elastos.marketplace.buy-offer-complete/v1", "item": items::item(4),
        "asset_uri": format!("elastos://{}", items::FOLDER), "adoption": "adopted"}})
}

fn answers(listing: Json) -> Json {
    json!({"listing": listing, "at": 1_800_000_000u64})
}

/// The price of a paid app, the numbered copies, and one of them with its form.
pub fn more_screens(keep: &mut impl FnMut(&str, &Market)) {
    let mut home = paid_home();
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    keep("pass", &market);
    let told =
        json!({"apps": [], "protected_items": false, "owner": true, "numbered_copies": true});
    home.is("installed", told);
    home.is("copies", copies::tests::answer());
    home.does(&mut market, press("refresh"));
    home.goes(&mut market, Place::Copies);
    keep("copies", &market);
    let own = market.lists["yours"].keys[0].clone();
    home.does(&mut market, opens("yours", &own));
    let sale = vec!["sale".to_string()];
    home.does(&mut market, Happening::Chosen("copy-kind".into(), sale));
    keep("copy", &market);
}

/// The sheet of an item of the market, with the offers in it.
fn offers_open(listing: Json) -> (Home, Market) {
    let mut home = home_with_items();
    home.is("item", answers(listing));
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    let button = if home.last("item")["card_access"] == true {
        "buy"
    } else {
        "view"
    };
    home.does(&mut market, row("videos", &key(4), button));
    if market.sheet.is_none() {
        home.does(&mut market, row("videos", &key(4), "view"));
    }
    assert!(matches!(market.sheet, Some(Sheet::Listing { .. })));
    (home, market)
}

fn buy(seller: &str) -> Happening {
    press(&format!("buy-{seller}"))
}

/// An item of this Home whose purchase has begun.
fn held_bought(answer: Result<Json, Refused>) -> (Home, Market) {
    let mut home = home_with_items();
    home.is("item", answers(items::listing(3, "available")));
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    home.then("buy", [answer]);
    home.does(&mut market, row("videos", &mint(3), "buy"));
    home.does(&mut market, yes());
    (home, market)
}

// -- purchases ------------------------------------------------------------------------

#[test]
fn a_lost_answer_about_an_offer_buys_nothing_anew_until_the_person_asks() {
    let (mut home, mut market) = offers_open(items::listing(4, "available"));
    home.refuses("buy", away());
    home.does(&mut market, buy(items::SELLER));
    assert_eq!(home.count("buy"), 1);
    says(&market, "Home’s answer did not arrive. If you said no in your wallet, Check status asks your wallet again.");
    says_not(&market, "[Buy from");
    home.waits(&mut market, 60 * 60_000);
    assert_eq!(home.count("buy"), 1);
    // Also a new sheet of the same item offers no second purchase.
    home.does(&mut market, Happening::Left("sheet".into()));
    home.does(&mut market, row("videos", &key(4), "buy"));
    says_not(&market, "[Buy from");
    says(&market, "[Check status]");
    let first = home.last("buy").clone();
    home.is("buy", done());
    home.hold.push("buy");
    home.does(&mut market, buy(items::SELLER));
    assert_eq!(home.count("buy"), 2);
    assert_eq!(home.last("buy"), &first);
    // A second press while Check status is waiting cannot start another buy.
    home.does(&mut market, buy(items::SELLER));
    assert_eq!(home.count("buy"), 2);
    home.let_go(&mut market);
    says(&market, "Bought. The item is in your Library.");
    assert!(market.buying.is_empty());
}

#[test]
fn a_refusal_of_home_itself_is_no_lost_answer() {
    let (mut home, mut market) = offers_open(items::listing(4, "available"));
    let said = "Sign in to Home again, then open Marketplace.";
    home.refuses("buy", Refused::denied(said));
    home.does(&mut market, buy(items::SELLER));
    says(&market, said);
    says(&market, "[Buy from 0x111111...111111 for $1]");
}

#[test]
fn an_item_of_this_home_at_an_old_price_leads_to_the_offers_of_today() {
    let begin = |refused: Json, listing: Json| {
        let mut home = home_with_items();
        home.is("item", answers(items::listing(3, "available")));
        let mut market = home.start();
        home.goes(&mut market, Place::Media);
        home.does(&mut market, row("videos", &mint(3), "buy"));
        home.is("buy", json!({"refused": refused}));
        home.is("item", answers(listing));
        home.does(&mut market, yes());
        assert_eq!(home.count("buy"), 1);
        market
    };
    let mut dearer = items::listing(3, "available");
    dearer["offers"] = json!([items::offer(items::SELLER, "0x4c4b40")]);
    for code in ["library_error", "unavailable"] {
        let market = begin(json!({"code": code}), dearer.clone());
        says(&market, "The purchase did not finish.");
        says_not(&market, "The market could not be reached.");
        says(&market, "[Buy from 0x111111...111111 for $5]");
    }
    // Paid for already, and the copy did not come: here it is to get.
    let owned = json!({"code": "already_owned"});
    let market = begin(owned, items::listing(3, "purchased"));
    says(&market, "You own this.");
    says(&market, "[Download copy]");
    // Whoever has too little money is shown nothing new.
    let market = begin(json!({"code": "insufficient_balance"}), dearer);
    assert_eq!(market.sheet, None);
}

#[test]
fn an_item_of_this_home_that_only_the_chain_calls_theirs_opens_as_a_new_copy() {
    let mut home = home_with_items();
    home.is("item", answers(items::listing(3, "purchased")));
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    says(&market, "[Open]");
    home.is(
        "copy",
        json!({"done": {"mint_id": mint(3), "content_kind": "media"}}),
    );
    home.does(&mut market, row("videos", &mint(3), "open"));
    assert_eq!(home.count("copy"), 1);
    assert_eq!(home.last("copy")["item"]["ledger"], items::ledger(3));
    let (_, app, start) = home.opened.pop().unwrap();
    assert_eq!(
        (app.as_str(), start),
        ("elacity-player", json!({"mint_id": mint(3)}))
    );
    // Home cannot make one now: that is said, and nothing opens.
    home.is("copy", json!({"refused": {"code": "library_error"}}));
    home.does(&mut market, row("videos", &mint(3), "open"));
    says(&market, "That copy could not be downloaded.");
    assert!(home.opened.is_empty());
}

#[test]
fn an_item_of_this_home_that_only_the_chain_calls_theirs_says_why_it_does_not_open() {
    let see = |change: &dyn Fn(&mut Json)| {
        let mut home = home_with_items();
        let held = items::held(3, "available");
        home.is("mine", json!({"listings": [held], "truncated": false}));
        home.is(
            "items",
            json!({"state": "ok", "items": [], "at": 1_800_000_000u64}),
        );
        let mut listing = items::listing(3, "purchased");
        change(&mut listing);
        home.is("item", answers(listing));
        let mut market = home.start();
        home.goes(&mut market, Place::Media);
        (home, market)
    };
    let (_, market) = see(&|listing| listing["no_reachable_holder"] = json!(true));
    says(&market, "No copy is available from a reachable Home.");
    says_not(&market, "[Open]");
    let (_, market) = see(&|listing| listing["asset"]["readability"] = json!("foreign"));
    says(&market, "Opens on ela.city");
    says_not(&market, "[Open]");
    // While its copy is on the way there is nothing to press a second time.
    let (mut home, mut market) = see(&|_| {});
    home.is(
        "copy",
        json!({"done": {"mint_id": mint(3), "content_kind": "media"}}),
    );
    home.hold = vec!["copy"];
    home.does(&mut market, row("videos", &mint(3), "open"));
    says(&market, "Opening…");
    says_not(&market, "[Open]");
    home.let_go(&mut market);
    assert_eq!(home.opened.pop().unwrap().1, "elacity-player");
    says(&market, "[Open]");
}

#[test]
fn a_lost_answer_about_an_item_of_this_home_is_made_good_by_its_list() {
    let (mut home, mut market) = held_bought(Err(away()));
    // The list came meanwhile and says that nothing goes on.
    assert_eq!((home.count("buy"), home.count("mine")), (1, 2));
    says(
        &market,
        "Home’s answer did not arrive. Look at the item before you buy again.",
    );
    assert!(market.buying.is_empty());
    says(&market, "[Buy]");

    let mut home2 = home_with_items();
    home2.is("item", answers(items::listing(3, "available")));
    let mut market2 = home2.start();
    home2.goes(&mut market2, Place::Media);
    home2.refuses("buy", away());
    home2.refuses("mine", away());
    home2.does(&mut market2, row("videos", &mint(3), "buy"));
    home2.does(&mut market2, yes());
    // The list did not come either, so nobody knows and nobody buys.
    says(&market2, "[Look again]");
    home2.does(&mut market2, row("videos", &mint(3), "buy"));
    home2.does(&mut market2, yes());
    assert_eq!(home2.count("buy"), 1);
    let mut going = items::held(3, "available");
    going["purchase_in_flight"] = json!(true);
    home2.is("mine", json!({"listings": [going], "truncated": false}));
    home2.does(&mut market2, row("videos", &mint(3), "check"));
    says(&market2, "A purchase of this is already under way.");
    assert_eq!(home2.count("buy"), 1);
    home.does(&mut market, press("refresh"));
}

#[test]
fn a_result_that_only_the_wallet_knows_keeps_the_purchase_open() {
    let (mut home, mut market) = held_bought(Ok(progress("external_wallet_result", false)));
    says(
        &market,
        "nobody knows how it ended. Look in your wallet. If it was a payment and you pay again before you know, you could pay twice.",
    );
    says(&market, "[Check status]");
    home.waits(&mut market, 60 * 60_000);
    assert_eq!(home.count("buy"), 1);
    home.is("buy", json!({"done": {}}));
    home.does(&mut market, row("videos", &mint(3), "check"));
    says(&market, "Bought. The item is in your Library.");

    let (mut home, mut market) = offers_open(items::listing(4, "available"));
    home.is("buy", progress("external_wallet_result", false));
    home.does(&mut market, buy(items::SELLER));
    says(&market, "nobody knows how it ended. Look in your wallet.");
    says(&market, "[Check status]");
    home.is("buy", done());
    home.does(&mut market, buy(items::SELLER));
    assert_eq!(home.count("buy"), 2);
    says(&market, "Bought. The item is in your Library.");
}

#[test]
fn a_purchase_belongs_to_the_account_that_began_it() {
    let (mut home, mut market) = offers_open(items::listing(4, "available"));
    home.is("buy", progress("purchase_approval", true));
    home.does(&mut market, buy(items::SELLER));
    says(&market, "Approve this purchase in MetaMask.");
    let asked = home.count("buy");
    // The person chose another account in Wallet and looks at the item again.
    let mut other = items::listing(4, "available");
    other["access_subject"] = json!("f".repeat(32));
    home.is("item", answers(other));
    home.does(&mut market, Happening::Left("sheet".into()));
    home.does(&mut market, row("videos", &key(4), "buy"));
    home.waits(&mut market, 60_000);
    // Nothing goes on in the name of the new account, and its sheet is its own.
    assert_eq!(home.count("buy"), asked);
    says_not(&market, "Approve this purchase in MetaMask.");
    says(&market, "[Buy from 0x111111...111111 for $1]");
    // Back with the first one, the purchase is there and waits for a press.
    home.is("item", answers(items::listing(4, "available")));
    home.does(&mut market, Happening::Left("sheet".into()));
    home.does(&mut market, row("videos", &key(4), "buy"));
    says(&market, "[Check status]");
    says_not(&market, "[Buy from");
    home.does(&mut market, buy(items::SELLER));
    assert_eq!(home.count("buy"), asked + 1);
}

#[test]
fn a_purchase_goes_on_at_its_own_price_when_the_seller_asks_for_more() {
    let (mut home, mut market) = offers_open(items::listing(4, "available"));
    home.is("buy", progress("chain_settlement", false));
    home.does(&mut market, buy(items::SELLER));
    let mut dearer = items::listing(4, "available");
    dearer["offers"] = json!([items::offer(items::SELLER, "0x4c4b40")]);
    home.is("item", answers(dearer.clone()));
    home.does(&mut market, Happening::Left("sheet".into()));
    home.does(&mut market, row("videos", &key(4), "buy"));
    says(&market, "$1 (1 USDC)");
    says_not(&market, "$5");
    // The same for one that Home remembers and this app does not, also when the
    // seller has nothing left.
    dearer["offers"] = json!([]);
    let (mut home, mut market) = offers_open(items::listing(4, "available"));
    home.is("buy", json!({"refused": {"code": "attempt_in_progress", "current": items::offer(items::SELLER, "0xf4240")}}));
    home.does(&mut market, buy(items::SELLER));
    home.is("item", answers(dearer));
    home.does(&mut market, Happening::Left("sheet".into()));
    home.does(&mut market, row("videos", &key(4), "buy"));
    says(&market, "Purchase in progress · $1");
    says(&market, "[Continue the purchase from 0x111111...111111]");
}

#[test]
fn every_end_of_a_purchase_says_why() {
    for (refused, said) in [
        (
            json!({"code": "insufficient_balance"}),
            "does not hold enough for this price",
        ),
        (
            json!({"code": "transaction_reverted"}),
            "The chain refused the payment. Nothing was bought.",
        ),
        (
            json!({"approval_closed": {"schema": "elastos.protected-content.approval-closed/v1", "reason": "approval_expired"},
            "message": "Purchase", "detail": "This request expired before you answered it in your wallet. Try again."}),
            "This request expired before you answered it in your wallet.",
        ),
    ] {
        let (_, market) = held_bought(Ok(json!({"refused": refused})));
        says(&market, said);
        says(&market, "[Buy]");
    }
}

#[test]
fn the_terms_that_a_person_agrees_to_are_the_ones_on_the_sheet() {
    let mut home = home_with_items();
    home.is("item", answers(items::listing(3, "available")));
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    home.does(&mut market, row("videos", &mint(3), "buy"));
    for text in [
        "[Buy for $1]",
        "All details",
        "Amount: 1000000 of its smallest unit",
        "Seller: 0x1111111111111111111111111111111111111111",
        "Token ID: 0x4",
    ] {
        says(&market, text);
    }
    let mut dearer = items::held(3, "available");
    dearer["price"] = json!("0x4c4b40");
    home.is("mine", json!({"listings": [dearer], "truncated": false}));
    home.does(&mut market, press("refresh"));
    says(
        &market,
        "The seller changed the terms. Press Buy to see the new ones.",
    );
    assert_eq!(market.sheet, None);
    // The press on the old sheet comes too late.
    home.does(&mut market, yes());
    assert_eq!(home.count("buy"), 0);
}

#[test]
fn a_price_that_nobody_knows_is_not_shown_as_nothing() {
    let mut home = home_with_items();
    let mut unknown = items::listed(4, "video");
    unknown["price"] = json!("");
    unknown["accessState"] = json!("price_unavailable");
    let mut cheap = items::listed(6, "video");
    cheap["price"] = json!("5");
    home.is("mine", json!({"listings": [], "truncated": false}));
    home.is("items", json!({"state": "ok", "items": [unknown, items::listed(5, "video"), cheap], "at": 1_800_000_000u64}));
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    says(&market, "Price unavailable");
    says(&market, "Buy unavailable");
    says_not(&market, "$0 ");
    for order in ["price-up", "price-down"] {
        home.does(
            &mut market,
            Happening::Chosen("order".into(), vec![order.into()]),
        );
        assert_eq!(market.lists["videos"].keys[2], key(4), "{order}");
    }
    home.does(&mut market, row("videos", &key(4), "offers"));
    says(&market, "[Buy from 0x111111...111111 for $1]");
}

#[test]
fn an_item_of_a_channel_is_free_for_whoever_has_the_channel() {
    let see = |state: &str, access: &str| {
        let mut home = home_with_items();
        let mut free = items::listed(4, "video");
        free["price"] = json!("0");
        free["quantity"] = json!(0);
        free["publishedAt"] = json!(1_800_000_000u64);
        home.is("mine", json!({"listings": [], "truncated": false}));
        home.is(
            "items",
            json!({"state": "ok", "items": [free], "at": 1_800_000_000u64, "wait": 1_200}),
        );
        home.is("item", answers(items::listing(4, access)));
        home.is(
            "channel-access",
            json!({"channels": [{"id": items::ledger(4), "state": state}]}),
        );
        let mut market = home.start();
        home.goes(&mut market, Place::Media);
        assert_eq!(home.count("channel-access"), 1);
        says_not(&market, "Sold out");
        says_not(&market, "[Buy]");
        (home, market)
    };
    let (_, market) = see("none", "available");
    says(&market, "Free");
    says(&market, "Channel access");
    says(&market, "Included with a channel subscription.");
    says_not(&market, "[Open]");
    let (mut home, mut market) = see("subscribed", "available");
    home.is(
        "copy",
        json!({"done": {"mint_id": mint(4), "content_kind": "media"}}),
    );
    home.does(&mut market, row("videos", &key(4), "open"));
    assert_eq!(home.opened.pop().unwrap().1, "elacity-player");
    let (_, market) = see("none", "purchased");
    says(&market, "[Open]");
}

#[test]
fn open_goes_on_when_the_look_that_it_needed_is_answered() {
    let mut home = home_with_items();
    let mut free = items::listed(4, "video");
    free["price"] = json!("0");
    free["quantity"] = json!(0);
    free["mintId"] = json!(mint(4));
    home.is("mine", json!({"listings": [], "truncated": false}));
    home.is(
        "items",
        json!({"state": "ok", "items": [free], "at": 1_800_000_000u64}),
    );
    home.is(
        "channel-access",
        json!({"channels": [{"id": items::ledger(4), "state": "subscribed"}]}),
    );
    home.is("item", json!({"code": "unavailable"}));
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    says(&market, "[Open]");
    // Still nobody can look: that is said, and nothing opens.
    home.does(&mut market, row("videos", &mint(4), "open"));
    says(&market, crate::media::no_listing("unavailable"));
    assert_eq!((home.count("copy"), home.opened.len()), (0, 0));
    // One press is enough as soon as the chain answers.
    home.is("item", answers(items::listing(4, "available")));
    home.is(
        "copy",
        json!({"done": {"mint_id": mint(4), "content_kind": "media"}}),
    );
    home.does(&mut market, row("videos", &mint(4), "open"));
    assert_eq!(home.last("copy")["item"]["ledger"], items::ledger(4));
    let (press, app, start) = home.opened.pop().unwrap();
    assert_eq!(
        (press, app.as_str(), start),
        (
            Some(home.press),
            "elacity-player",
            json!({"mint_id": mint(4)})
        )
    );
}

#[test]
fn a_chain_that_cannot_say_who_has_an_item_sells_nothing() {
    let mut listing = items::listing(4, "available");
    listing["access_unknown"] = json!(true);
    let (mut home, mut market) = offers_open(listing);
    says(
        &market,
        "Home could not check whether you already have this item.",
    );
    says(&market, "[Check access]");
    says_not(&market, "[Buy from");
    home.does(&mut market, buy(items::SELLER));
    assert_eq!(home.count("buy"), 0);
    home.is("item", answers(items::listing(4, "available")));
    home.does(&mut market, press("check-access"));
    says_not(&market, "[Check access]");
    says(&market, "[Buy from 0x111111...111111 for $1]");
}

#[test]
fn an_offer_says_what_the_wallet_has() {
    let mut listing = items::listing(4, "available");
    listing["buyer_balances"] = json!([{"pay_token": items::COIN, "balance": "0x7a120"}]);
    let (_, market) = offers_open(listing);
    says(&market, "You have $0.5");
}

#[test]
fn a_payment_that_was_sent_again_goes_on_with_its_new_hash() {
    let mut sent = progress("chain_settlement", false);
    sent["refused"]["buy_progress"]["fee_replacement"] = json!({"effect_id": effect()});
    let hash = format!("0x{}", "aB".repeat(32));
    let send = |text: &str| {
        let value = Value::Text(text.into());
        Happening::FormSent(
            "fee".into(),
            vec![FormValue {
                id: "hash".into(),
                value,
            }],
        )
    };
    let (mut home, mut market) = held_bought(Ok(sent.clone()));
    home.does(&mut market, row("videos", &mint(3), "fee"));
    says(&market, "<Replacement hash>");
    home.does(&mut market, send("0x12"));
    says(&market, "Write the whole hash");
    assert_eq!(
        home.asked
            .iter()
            .filter(|(name, _)| name == "replace-fee")
            .count(),
        0
    );
    let why = "This transaction does not match.";
    home.is("replace-fee", json!({"refused": {"said": why}}));
    home.does(&mut market, send(&hash));
    says(&market, why);
    // What was typed is there again after another sheet.
    home.does(&mut market, Happening::Left("sheet".into()));
    home.does(&mut market, row("videos", &mint(3), "fee"));
    assert_eq!(market.fee_typed[&effect()], hash);
    home.is("replace-fee", json!({"done": {}}));
    let before = home.count("buy");
    home.does(&mut market, send(&hash));
    assert_eq!(
        home.last("replace-fee"),
        &json!({"effect_id": effect(), "replacement_hash": hash})
    );
    assert_eq!((home.count("buy"), &market.sheet), (before + 1, &None));
    says(&market, "Home looks at the purchase…");

    // From the sheet of an offer it leads back there.
    let (mut home, mut market) = offers_open(items::listing(4, "available"));
    home.is("buy", sent);
    home.does(&mut market, buy(items::SELLER));
    home.does(&mut market, press("fee"));
    says(&market, "<Replacement hash>");
    home.is("buy", done());
    home.waits(&mut market, 5_000);
    // The purchase ended behind it.
    says(&market, "This purchase no longer waits for that payment.");
    home.does(&mut market, send(&hash));
    assert_eq!(
        home.asked
            .iter()
            .filter(|(name, _)| name == "replace-fee")
            .count(),
        0
    );
    let purchases = home.count("buy");
    home.does(&mut market, Happening::Left("sheet".into()));
    says_not(&market, "[Buy from");
    home.does(&mut market, buy(items::SELLER));
    assert_eq!(home.count("buy"), purchases);
}

#[test]
fn the_owner_connects_the_default_pool_from_the_item_that_needs_it() {
    let mut listing = items::listing(4, "available");
    listing["custody_route"] = json!("unresolved");
    let mut home = home_with_items();
    home.is("item", answers(listing));
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    says(&market, "[Connect default hosting pool]");
    home.refuses("connect-pool", Refused::denied("the person said no"));
    home.does(&mut market, row("videos", &key(4), "connect"));
    says(&market, "You said no. No pool was connected.");
    home.is(
        "connect-pool",
        json!({"said": "The default hosting pool is connected."}),
    );
    home.is("item", answers(items::listing(4, "available")));
    home.does(&mut market, row("videos", &key(4), "connect"));
    says(&market, "The default hosting pool is connected.");
    says(&market, "[Buy]");
    says_not(&market, "Pool not reachable");
}

#[test]
fn a_bought_item_whose_copy_is_not_here_yet_stays_open_with_its_button() {
    let bought = |adoption: &str| {
        let mut answer = done();
        answer["done"]["adoption"] = json!(adoption);
        answer
    };
    let (mut home, mut market) = offers_open(items::listing(4, "available"));
    home.is("buy", bought("pending"));
    home.does(&mut market, buy(items::SELLER));
    says(&market, "Bought. Use Download copy");
    says(&market, "[Download copy]");
    says_not(&market, "[Buy from");
    // It does not work at once, and the button is still there.
    home.is("copy", json!({"refused": {"code": "library_error"}}));
    home.does(&mut market, yes());
    assert_eq!(home.last("copy")["item"]["ledger"], items::ledger(4));
    says(&market, "That copy could not be downloaded.");
    says(&market, "[Download copy]");
    home.is("copy", json!({"done": {"mint_id": mint(4)}}));
    home.does(&mut market, yes());
    says(&market, "Saved to your Library");
    assert_eq!((home.count("buy"), &market.sheet), (1, &None));

    // Its pool cannot be reached: the way to it stands on the same sheet.
    let (mut home, mut market) = offers_open(items::listing(4, "available"));
    home.is("buy", bought("custody_elsewhere"));
    home.does(&mut market, buy(items::SELLER));
    says(&market, "Bought, but this item’s pool cannot be reached");
    says_not(&market, "[Download copy]");
    home.is("connect-pool", json!({"said": "It is connected."}));
    home.is("item", answers(items::listing(4, "purchased")));
    home.does(&mut market, press("connect-pool"));
    says(&market, "[Download copy]");

    // The form for another hash stood in front of it.
    let mut sent = progress("chain_settlement", false);
    sent["refused"]["buy_progress"]["fee_replacement"] = json!({"effect_id": effect()});
    let (mut home, mut market) = offers_open(items::listing(4, "available"));
    home.is("buy", sent);
    home.does(&mut market, buy(items::SELLER));
    home.does(&mut market, press("fee"));
    home.is("buy", bought("pending"));
    home.waits(&mut market, 5_000);
    home.does(&mut market, Happening::Left("sheet".into()));
    says(&market, "[Download copy]");
    says_not(&market, "[Buy from");
}

#[test]
fn what_was_paid_for_is_in_sight_without_a_copy_and_without_the_market() {
    let paid = |number: u32| {
        json!({"chain_namespace": "eip155:8453", "ledger": items::ledger(number),
            "token_id": format!("0x{:x}", number + 1), "metadata_cid": items::FOLDER,
            "seller_address": items::SELLER, "bought_at": 1_790_000_000u64})
    };
    let mine = json!({"listings": [], "bought": [paid(7), paid(4)], "truncated": false});
    let mut home = home_with_items();
    home.is("mine", mine.clone());
    home.is("item", answers(items::listing(7, "purchased")));
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    assert_eq!(market.lists["other"].keys, [key(7)]);
    says(&market, "Purchased");
    says(&market, "[Download copy]");
    // The market has a row of the other one, and that is enough.
    let of_the_other = key(4);
    let rows = market.lists.values().flat_map(|list| &list.keys);
    assert_eq!(rows.filter(|row| **row == of_the_other).count(), 1);
    home.is("copy", json!({"done": {"mint_id": mint(7)}}));
    home.does(&mut market, row("other", &key(7), "download"));
    assert_eq!(home.last("copy")["item"]["ledger"], items::ledger(7));
    says(&market, "Saved to your Library");

    // The market and the chain are away. Both items are there with the button
    // that they have afterwards, and a press leads to the item as soon as the
    // chain answers.
    let mut home = home_with_items();
    home.is("mine", mine);
    home.is(
        "items",
        json!({"state": "unreachable", "items": [], "at": 1_800_000_000u64}),
    );
    home.is("item", json!({"code": "unavailable"}));
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    home.waits(&mut market, 3_000);
    home.sees(&mut market);
    let shown = &market.lists["local"].keys;
    assert!(
        shown.contains(&key(7)) && shown.contains(&key(4)),
        "{shown:?}"
    );
    says(&market, "[Download copy]");
    says_not(&market, "[Open]");
    let asked = home.count("item");
    home.does(&mut market, opens("local", &key(7)));
    assert_eq!((home.count("item"), &market.sheet), (asked + 1, &None));
    home.is("item", answers(items::listing(7, "purchased")));
    home.does(&mut market, row("local", &key(7), "download"));
    says(&market, "You own this.");
    says(&market, "[Download copy]");
}

// -- an older answer ---------------------------------------------------------------------

#[test]
fn a_list_from_before_the_purchase_does_not_bring_the_buy_button_back() {
    let mut home = home_with_items();
    home.is("item", answers(items::listing(3, "available")));
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    home.does(&mut market, row("videos", &mint(3), "buy"));
    home.hold = vec!["mine"];
    home.does(&mut market, press("refresh"));
    home.is("buy", json!({"done": {}}));
    home.does(&mut market, yes());
    says(&market, "Bought. The item is in your Library.");
    // The first answer is from before the purchase, the second from after it.
    let old = json!({"listings": [items::held(3, "available")], "truncated": false});
    let new = json!({"listings": [items::held(3, "purchased")], "truncated": false});
    home.then("mine", [Ok(old), Ok(new)]);
    let asked = home.count("mine");
    home.let_go(&mut market);
    assert_eq!(home.count("mine"), asked + 1);
    home.sees(&mut market);
    says(&market, "In your Library");
}

#[test]
fn an_older_look_does_not_undo_a_press() {
    // At a model: Get is pressed while a look is under way.
    let mut home = home_with_apps();
    let mut market = home.start();
    home.goes(&mut market, Place::Models);
    home.is(
        "models",
        json!({"state": "verified", "models": [model(runtime(Some("preparing"), 5))]}),
    );
    home.does(&mut market, press("refresh"));
    home.does(&mut market, opens("models", MODEL));
    home.hold = vec!["model"];
    home.is(
        "model",
        json!({"id": MODEL, "runtime": runtime(Some("preparing"), 6)}),
    );
    home.waits(&mut market, 2_000);
    home.is(
        "stop-model",
        json!({"id": MODEL, "runtime": runtime(Some("cancelled"), 6)}),
    );
    home.does(&mut market, Happening::Left("getting".into()));
    says(&market, "Stopped before finishing");
    home.let_go(&mut market);
    says(&market, "Stopped before finishing");

    // At the permission: an answer from before the yes asks for it again.
    let needs =
        json!({"needs": [{"host": "index.example", "purpose": "items"}], "can_allow": true});
    let mut home = home_with_apps();
    home.is("access", needs);
    let mut market = home.start();
    says(&market, "can see which ones you look at.");
    home.hold = vec!["access"];
    home.does(&mut market, press("refresh"));
    let (want, _, _) = home.held.pop().unwrap();
    home.hold.clear();
    home.is("allow-access", json!({}));
    home.is("access", json!({"needs": [], "can_allow": true}));
    home.does(&mut market, press("allow"));
    let old = json!({"needs": [{"host": "index.example", "purpose": "items"}], "can_allow": true});
    market.answered(want, Ok(old));
    says_not(&market, "needs your permission");
}

// -- links -------------------------------------------------------------------------------

#[test]
fn a_shared_link_opens_this_app_on_its_listing() {
    let link = format!("elastos://{}", items::FOLDER);
    let start = json!({"listing_uri": link}).to_string();
    let mut home = home_with_items();
    let mut market = Market::new(1_000);
    // It comes before Home has said anything.
    market.started(start.as_bytes());
    home.settle(&mut market);
    assert_eq!(market.place, Place::Media);
    assert_eq!(home.last("item")["start"], json!({"token_uri": link}));
    says(&market, "<Item 4>");
    // And while the app is open, with a link of the website, and with words of
    // the person in the field.
    home.does(&mut market, Happening::Left("sheet".into()));
    home.does(
        &mut market,
        Happening::Typed("link".into(), "my own words".into()),
    );
    let site = format!("https://base.ela.city/asset/{}/5", items::ledger(4));
    market.started(json!({"listing_uri": site}).to_string().as_bytes());
    home.settle(&mut market);
    says(&market, "<Item 4>");
    assert_eq!(
        home.last("item")["start"],
        json!({"item": {"ledger": items::ledger(4), "token_id": "0x5"}})
    );
    assert_eq!(market.link, "my own words");
    // One that does not fit stays where it can be corrected.
    let mut market = home.start();
    home.is("item", json!({"code": "asset_mismatch"}));
    market.started(start.as_bytes());
    home.settle(&mut market);
    says(&market, "That link doesn’t match this item.");
    assert_eq!(market.link, link);
}

#[test]
fn a_shared_link_says_why_nothing_opens_when_media_is_off() {
    let mut home = home_with_apps();
    let mut market = home.start();
    let link = format!("elastos://{}", items::FOLDER);
    market.started(json!({"listing_uri": link}).to_string().as_bytes());
    home.settle(&mut market);
    says(&market, "Protected content is turned off on this Home.");
    says(&market, "Media is hidden");
    assert_eq!(home.count("item"), 0);
}

#[test]
fn a_listing_that_comes_late_does_not_cover_what_the_person_does_now() {
    let mut home = home_with_items();
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    home.hold = vec!["item"];
    let link = format!("elastos://{}", items::FOLDER);
    let value = Value::Text(link.clone());
    home.does(
        &mut market,
        Happening::FormSent(
            "add".into(),
            vec![FormValue {
                id: "link".into(),
                value,
            }],
        ),
    );
    home.goes(&mut market, Place::Apps);
    home.does(&mut market, opens("apps", "library"));
    home.let_go(&mut market);
    says(&market, "<Library>");
    assert_eq!(market.link, link);
}

#[test]
fn a_refresh_of_media_says_what_it_found_and_only_what_it_read() {
    let mut home = home_with_items();
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    home.does(&mut market, press("refresh"));
    says(&market, "6 items · 1 yours.");
    home.refuses("mine", away());
    home.does(&mut market, press("refresh"));
    says_not(&market, "yours.");
    says(&market, "did not answer");
}

#[test]
fn own_items_stay_in_sight_while_the_market_is_away() {
    let mut home = home_with_items();
    home.is(
        "items",
        json!({"state": "unreachable", "items": [], "at": 1_800_000_000u64}),
    );
    let mut market = home.start();
    home.goes(&mut market, Place::Media);
    home.waits(&mut market, 3_000);
    says(&market, "The market could not be reached.");
    says(&market, "Listings on this Home");
    says(&market, "film-2.mp4");
    home.does(&mut market, row("local", &mint(2), "open"));
    assert_eq!(home.opened.pop().unwrap().1, "elacity-player");
}

// -- the pass of a paid app ----------------------------------------------------------------

const PAID: &str = "offer:00000000000000000000000000000001";

fn paid_home() -> Home {
    let mut home = home_with_apps();
    let mut paid = offer(1, true, "available");
    paid["paid"] = json!(true);
    home.is("offers", json!({"items": [paid]}));
    home.is("pass", offered("0x2386f26fc10000"));
    home
}

fn offered(price: &str) -> Json {
    json!({"state": "offered", "chain": "Base", "offers": [pass::tests::terms(price)]})
}

fn waiting(stage: &str) -> Json {
    json!({"state": "waiting", "stage": stage})
}

/// The button of the first price that stands on the sheet now.
fn price(market: &Market) -> Happening {
    press(&format!("pass-{}-0", market.pass_look(PAID)))
}

#[test]
fn a_paid_update_checks_the_pass_before_updating() {
    for held in [false, true] {
        let mut home = paid_home();
        let mut update = offer(1, true, "update");
        update["paid"] = json!(true);
        home.is("offers", json!({"items": [update]}));
        if held {
            home.is("pass", json!({"state": "held"}));
        }
        home.is("buy-pass", json!({"state": "held"}));
        home.is(
            "install",
            json!({"done": true, "said": "Notes is updated."}),
        );
        let mut market = home.start();
        says_not(&market, "[Update]");
        home.does(&mut market, row("published", PAID, "install"));
        assert_eq!(home.count("pass"), 1);
        assert_eq!(home.count("install"), 0);
        if held {
            says(&market, "[Update]");
            says_not(&market, "[Buy for");
            home.does(&mut market, yes());
            assert_eq!(home.count("buy-pass"), 0);
        } else {
            says_not(&market, "[Update]");
            says(&market, "[Buy for 0.01 ETH]");
            let buy = price(&market);
            home.does(&mut market, buy);
            assert_eq!(home.count("buy-pass"), 1);
        }
        assert_eq!(home.count("install"), 1);
        assert_eq!(home.last("install")["id"], PAID);
    }
}

#[test]
fn a_paid_app_is_bought_and_then_installed() {
    let mut home = paid_home();
    let mut market = home.start();
    says_not(&market, "[Install]");
    // A press on Install that an old screen sent leads to the price.
    home.does(&mut market, row("published", PAID, "install"));
    for text in [
        "<Notes>",
        "[Buy for 0.01 ETH]",
        "Sold by 0x111111...111111 on Base",
        "What you get",
        "One pass for Notes. The app opens for whoever holds it.",
    ] {
        says(&market, text);
    }
    says_not(&market, "[Install]");
    assert_eq!(home.count("install"), 0);
    home.then(
        "buy-pass",
        [
            Ok(waiting("purchase_approval")),
            Ok(waiting("chain_settlement")),
            Ok(json!({"state": "held"})),
        ],
    );
    home.is(
        "install",
        json!({"done": true, "said": "Notes is installed."}),
    );
    let buy = price(&market);
    home.does(&mut market, buy);
    let asked = home.last("buy-pass").clone();
    assert_eq!(
        asked,
        json!({"id": PAID, "seller": "0x1111111111111111111111111111111111111111",
        "price": "0x2386f26fc10000", "pay_token": "0x0000000000000000000000000000000000000000"})
    );
    says(
        &market,
        "Wallet waits for your answer. It shows the amount, the receiver and the chain.",
    );
    says_not(&market, "[Buy for");
    home.does(&mut market, press("wallet"));
    assert_eq!(home.opened.pop().unwrap().1, "wallet");
    // The publisher takes the offer back meanwhile: the purchase stays in sight.
    home.is("offers", json!({"items": []}));
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    says(&market, "<Notes>");
    let mut paid = offer(1, true, "available");
    paid["paid"] = json!(true);
    home.is("offers", json!({"items": [paid]}));
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    // It goes on while nobody looks.
    home.does(&mut market, Happening::WindowHidden);
    home.waits(&mut market, 4_000);
    says(&market, "Home handed your request to the chain");
    // Home holds the purchase now, so this only goes on with it.
    let mut again = asked;
    again["go_on"] = json!(true);
    assert_eq!(home.last("buy-pass"), &again);
    home.waits(&mut market, 4_000);
    assert_eq!((home.count("buy-pass"), home.count("install")), (3, 1));
    says(&market, "Notes is installed.");
}

#[test]
fn only_homes_last_look_has_a_price_to_press() {
    let mut home = paid_home();
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    let old = price(&market);
    home.hold = vec!["pass"];
    home.does(&mut market, press("refresh"));
    says(&market, "Home asks the chain for the price.");
    says_not(&market, "[Buy for");
    home.does(&mut market, old.clone());
    home.is("pass", offered("0x470de4df820000"));
    home.let_go(&mut market);
    says(&market, "[Buy for 0.02 ETH]");
    // The press on the earlier price comes only now.
    home.does(&mut market, old);
    assert_eq!(home.count("buy-pass"), 0);
}

#[test]
fn a_price_can_be_pressed_while_home_looks_again_after_the_window_was_covered() {
    // Home's card about the publisher lay over the window. The person presses
    // Buy before or after the second answer, and buys once.
    for late in [false, true] {
        let mut home = paid_home();
        let mut market = home.start();
        home.does(&mut market, opens("published", PAID));
        let buy = price(&market);
        home.is("buy-pass", waiting("purchase_approval"));
        home.does(&mut market, Happening::WindowHidden);
        home.hold = vec!["pass"];
        home.does(&mut market, Happening::WindowShown(WindowWidth::Wide));
        assert_eq!(home.count("pass"), 2);
        says(&market, "[Buy for 0.01 ETH]");
        if late {
            home.let_go(&mut market);
        }
        home.does(&mut market, buy);
        home.let_go(&mut market);
        says(&market, "Wallet waits for your answer.");
        assert_eq!(home.count("buy-pass"), 1);
    }
    // Another price takes the place of the old one, and nobody buys at that.
    let mut home = paid_home();
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    let old = price(&market);
    home.does(&mut market, Happening::WindowHidden);
    home.is("pass", offered("0x470de4df820000"));
    home.does(&mut market, Happening::WindowShown(WindowWidth::Wide));
    says(&market, "[Buy for 0.02 ETH]");
    home.does(&mut market, old);
    assert_eq!(home.count("buy-pass"), 0);
    // An answer that failed is no price.
    home.does(&mut market, Happening::WindowHidden);
    home.refuses("pass", away());
    home.does(&mut market, Happening::WindowShown(WindowWidth::Wide));
    says(&market, "[Look again]");
    says_not(&market, "[Buy for");
}

#[test]
fn a_pending_pass_can_reload_its_currency_and_continue_on_the_same_terms() {
    let mut home = paid_home();
    let token = "0x833589fcd6edb6e08f4c7c32d4f71b54bda02913";
    let mut offer = pass::tests::terms("0x4c4b40");
    offer["pay_token"] = json!(token);
    offer["currency"] = Json::Null;
    let buying = |offer: &Json| json!({"state":"buying","mine":true,"paid":false,"offer":offer});
    home.is("pass", buying(&offer));
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    says(&market, "[Look again]");
    says_not(&market, "[Buy for");
    says_not(&market, "[Continue]");
    offer["currency"] = json!({"symbol":"USDC","decimals":6});
    home.is("pass", buying(&offer));
    home.does(&mut market, press("look-at-pass"));
    assert_eq!(home.count("buy-pass"), 0);
    says(&market, "5 USDC");
    says(&market, "[Continue]");
    home.is("buy-pass", waiting("purchase_approval"));
    home.does(&mut market, press("pass-go-on"));
    assert_eq!(
        home.last("buy-pass"),
        &json!({"id":PAID,"seller":offer["seller"],
        "price":"0x4c4b40","pay_token":token,"go_on":true})
    );
}

#[test]
fn a_confirmed_payment_waits_for_the_pass() {
    let mut home = paid_home();
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    home.is("buy-pass", waiting("access_evidence"));
    let buy = price(&market);
    home.does(&mut market, buy);
    says(
        &market,
        "Your payment is confirmed. Home is checking for your pass.",
    );
    says_not(&market, "has not confirmed");
    says_not(&market, "[Buy for");
}

#[test]
fn a_lost_answer_about_a_pass_is_followed_by_a_look_and_no_second_purchase() {
    let mut home = paid_home();
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    home.refuses("buy-pass", away());
    home.is(
        "pass",
        json!({"state": "buying", "paid": true, "mine": true, "chain": "Base",
        "offer": pass::tests::terms("0x2386f26fc10000")}),
    );
    let buy = price(&market);
    home.does(&mut market, buy);
    assert_eq!(home.count("buy-pass"), 1);
    says(
        &market,
        "Your payment is confirmed. Home is checking for your pass. Home starts no second purchase.",
    );
    says(&market, "[Continue]");
    home.waits(&mut market, 60 * 60_000);
    assert_eq!(home.count("buy-pass"), 1);
    home.is("buy-pass", json!({"state": "held"}));
    home.is(
        "install",
        json!({"done": true, "said": "Notes is installed."}),
    );
    home.does(&mut market, press("pass-go-on"));
    assert_eq!(home.last("buy-pass")["price"], "0x2386f26fc10000");
    says(&market, "Notes is installed.");
}

/// Continue after the sheet is opened again goes on with the purchase Home
/// already kept, and a refusal of Home does not say that nothing was paid.
#[test]
fn continue_goes_on_with_the_purchase_home_already_kept() {
    let buying = json!({"state": "buying", "paid": true, "mine": true, "chain": "Base",
        "offer": pass::tests::terms("0x2386f26fc10000")});
    let mut home = paid_home();
    home.is("pass", buying);
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    says(&market, "[Continue]");
    home.refuses("buy-pass", Refused::denied("Sign in to Home again."));
    home.does(&mut market, press("pass-go-on"));
    assert_eq!(home.last("buy-pass")["go_on"], true);
    says_not(&market, "Nothing was paid.");
}

/// The publisher takes the offer back while the person buys. What became of the
/// money stands on the sheet all the same, and an old price does not.
#[test]
fn a_purchase_whose_offer_ended_is_told_to_its_end() {
    let gone = |home: &mut Home, market: &mut Market| {
        home.is("offers", json!({"items": []}));
        home.does(market, Happening::ServiceChanged("catalog".into()));
    };
    let ended = json!({"state": "refused", "code": "terms_changed", "started": false});
    let buying = json!({"state": "buying", "paid": false, "mine": true, "chain": "Base",
        "offer": pass::tests::terms("0x2386f26fc10000")});
    let bought = |home: &mut Home| {
        home.is("buy-pass", waiting("purchase_approval"));
        let mut market = home.start();
        home.does(&mut market, opens("published", PAID));
        let buy = price(&market);
        home.does(&mut market, buy);
        market
    };

    // Home has kept the purchase: it can go on, and nobody says it is unpaid.
    let mut home = paid_home();
    let mut market = bought(&mut home);
    gone(&mut home, &mut market);
    let kept = json!({"state": "refused", "code": "terms_changed", "started": true});
    home.is("buy-pass", kept);
    home.is("pass", buying.clone());
    home.waits(&mut market, 4_000);
    says(&market, "<Notes>");
    says(
        &market,
        "This offer has ended. Your purchase is kept. Home starts no second one.",
    );
    says_not(&market, "Nothing was paid.");
    home.is("buy-pass", waiting("purchase_approval"));
    home.does(&mut market, press("pass-go-on"));
    says(&market, "Wallet waits for your answer.");

    // The person says no in Wallet, and there is nothing to buy any more.
    home.is(
        "buy-pass",
        json!({"state": "refused", "code": "declined", "started": false}),
    );
    home.is("pass", ended.clone());
    home.waits(&mut market, 4_000);
    says(&market, "Nothing was paid. This offer has ended.");
    says_not(&market, "[Buy for");

    // No answer, and a refusal of Home itself, say nothing about the money.
    for refused in [away(), Refused::denied("Sign in to Home again.")] {
        let mut home = paid_home();
        let mut market = bought(&mut home);
        gone(&mut home, &mut market);
        home.refuses("buy-pass", refused);
        home.is("pass", buying.clone());
        home.waits(&mut market, 4_000);
        says(&market, "<Notes>");
        says(&market, "[Continue]");
        says_not(&market, "Nothing was paid.");
    }

    // The price of an offer that ended goes with it.
    let mut home = paid_home();
    let mut market = bought(&mut home);
    home.is(
        "buy-pass",
        json!({"state": "refused", "code": "declined", "started": false}),
    );
    home.waits(&mut market, 4_000);
    says(&market, "[Buy for 0.01 ETH]");
    let old = price(&market);
    gone(&mut home, &mut market);
    says(&market, "Nothing was paid. This offer has ended.");
    says_not(&market, "[Buy for");
    let asked = home.count("buy-pass");
    home.does(&mut market, old);
    assert_eq!(home.count("buy-pass"), asked);
}

/// The purchase came to its end in another window, which heard how.
#[test]
fn a_purchase_that_ended_elsewhere_sends_the_person_to_their_wallet() {
    let mut home = paid_home();
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    home.then(
        "buy-pass",
        [
            Ok(waiting("purchase_approval")),
            Ok(json!({"state": "refused", "code": "unavailable", "started": true})),
            Ok(json!({"state": "refused", "code": "purchase_ended", "started": false})),
        ],
    );
    let buy = price(&market);
    home.does(&mut market, buy);
    home.waits(&mut market, 4_000);
    says(&market, "Home asks again, and starts no second purchase.");
    home.waits(&mut market, 4_000);
    assert_eq!(home.last("buy-pass")["go_on"], true);
    says(
        &market,
        "This purchase has ended. Look in your wallet before you buy again.",
    );
    says_not(&market, "Nothing was paid.");
    let asked = home.count("buy-pass");
    home.waits(&mut market, 60_000);
    assert_eq!(home.count("buy-pass"), asked);
}

#[test]
fn a_refused_pass_says_what_became_of_the_money_and_shows_the_price_of_now() {
    let mut home = paid_home();
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    home.is(
        "buy-pass",
        json!({"state": "refused", "code": "not_enough_money", "started": false}),
    );
    let buy = price(&market);
    home.does(&mut market, buy);
    says(
        &market,
        "Your wallet has less than the price and the fee. Nothing was paid.",
    );
    says(&market, "[Buy for 0.01 ETH]");
    // Opened again, the sheet begins without the old refusal.
    home.does(&mut market, Happening::Left("sheet".into()));
    home.does(&mut market, opens("published", PAID));
    says_not(&market, "Nothing was paid.");
    // Somebody else may look and not buy.
    home.is(
        "installed",
        json!({"apps": [], "protected_items": false, "owner": false}),
    );
    home.does(&mut market, press("refresh"));
    says(&market, "Only the owner of this Home can buy an app.");
    let asked = home.count("buy-pass");
    let buy = price(&market);
    home.does(&mut market, buy);
    assert_eq!(home.count("buy-pass"), asked);
}

#[test]
fn whoever_has_the_pass_installs_the_app() {
    let mut home = paid_home();
    home.is("pass", json!({"state": "held"}));
    home.is(
        "install",
        json!({"done": true, "said": "Notes is installed."}),
    );
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    says(&market, "You have the pass for this app.");
    says(&market, "[Install]");
    home.does(&mut market, yes());
    assert_eq!(home.count("install"), 1);
}

// -- publishers, services, models --------------------------------------------------------

#[test]
fn an_app_whose_publisher_lost_the_approval_can_get_it_back() {
    let mut home = home_with_apps();
    let mut closed = others_app(7);
    closed["maker"]["approved"] = json!(false);
    closed["note"] = json!("Nobody answers there since March.");
    let told = |app: &Json| json!({"apps": [app], "protected_items": false, "owner": true});
    home.is("installed", told(&closed));
    let id = format!("app:{:032x}:1", 7);
    let mut market = home.start();
    home.does(&mut market, opens("installed", &id));
    says(&market, "Nobody answers there since March.");
    says(&market, "[Approve publisher]");
    home.hold = vec!["ask-publisher"];
    home.does(&mut market, press("ask-publisher"));
    says(
        &market,
        "Home asks if you trust this publisher. The app opens again when you agree.",
    );
    says(&market, "Home asks you…");
    assert_eq!(home.last("ask-publisher"), &json!({"id": id}));
    home.is("ask-publisher", json!({"approved": true}));
    closed["maker"]["approved"] = json!(true);
    home.is("installed", told(&closed));
    home.let_go(&mut market);
    says(&market, "You approved this publisher.");
    home.does(&mut market, opens("installed", &id));
    says_not(&market, "[Approve publisher]");
}

/// Whoever pays gets an app that this Home can install.
#[test]
fn no_pass_is_bought_while_nobody_offers_the_service_that_the_app_needs() {
    let mut home = paid_home();
    let mut paid = offer(1, true, "available");
    paid["paid"] = json!(true);
    paid["needs"] = json!([{"word": "words", "key": "aaaa-bbbb", "here": false, "offered": false}]);
    home.is("offers", json!({"items": [paid]}));
    home.is(
        "buy-pass",
        json!({"state": "waiting", "stage": "purchase_approval"}),
    );
    let mut market = home.start();
    let buy = |market: &Market| press(&format!("pass-{}-0", market.pass_look(PAID)));
    home.does(&mut market, opens("published", PAID));
    says(&market, "Nobody offers it now");
    let pressed = buy(&market);
    home.does(&mut market, pressed);
    assert_eq!(home.count("buy-pass"), 0);
    paid["needs"][0]["offered"] = json!(true);
    home.is("offers", json!({"items": [paid]}));
    home.does(&mut market, press("refresh"));
    let pressed = buy(&market);
    home.does(&mut market, pressed);
    assert_eq!(home.count("buy-pass"), 1);
}

#[test]
fn an_unknown_service_size_is_distinct_from_an_empty_folder() {
    for (saved, text) in [
        (json!(null), "Size unknown"),
        (json!(0), "Its files take 0 B."),
    ] {
        let mut home = home_with_apps();
        let service = json!({"id": "service:1", "word": "words", "saved": saved});
        home.is("offers", json!({"items": [], "services": [service]}));
        let mut market = home.start();
        home.goes(&mut market, Place::Installed);
        home.does(&mut market, opens("services", "service:1"));
        says(&market, text);
        if saved.is_null() {
            says_not(&market, "Its files take 0 B.");
        }
    }
}

#[test]
fn services_are_shown_brought_with_an_app_and_removed() {
    let service = json!({"id": "service:1", "word": "words", "version": "1.0.0", "key": "aaaa-bbbb",
        "about": "Counts words.", "state": "stopped", "note": "It ended with a fault.", "update": "2.0.0",
        "can": ["Read one file you choose."], "saved": 1_000_000, "used_by": ["Notes"]});
    let mut needs = offer(1, true, "available");
    needs["needs"] =
        json!([{"word": "words", "key": "aaaa-bbbb", "here": false, "offered": false}]);
    let mut home = home_with_apps();
    home.is("offers", json!({"items": [needs], "services": [service]}));
    let mut market = home.start();
    says(&market, "Services for your apps");
    says(
        &market,
        "It does not run now. It ended with a fault. Version 2.0.0 waits for your yes in Inbox.",
    );
    home.does(&mut market, opens("published", PAID));
    says(&market, "words, from the publisher with the key aaaa-bbbb. Nobody offers it now, so this app cannot be installed yet.");
    says(&market, "[Install (off)]");
    needs["needs"][0]["offered"] = json!(true);
    home.is("offers", json!({"items": [needs], "services": [service]}));
    home.does(&mut market, press("refresh"));
    says(
        &market,
        "Home gets it with this app, and asks you in Inbox if you want to use it.",
    );
    says(&market, "[Install]");
    home.goes(&mut market, Place::Installed);
    home.does(&mut market, opens("services", "service:1"));
    for text in [
        "Read one file you choose.",
        "Its files take 1.0 MB.",
        "These apps are removed with it: Notes.",
    ] {
        says(&market, text);
    }
    home.is(
        "remove-service",
        json!({"said": "The service words is removed."}),
    );
    home.does(&mut market, press("remove-service-files"));
    assert_eq!(
        home.last("remove-service"),
        &json!({"id": "service:1", "files": true})
    );
    says(&market, "The service words is removed.");
}

#[test]
fn discovery_waits_for_the_first_answer_and_for_other_homes_during_search() {
    let mut home = Home::new();
    home.hold.push("offers");
    home.is("offers", json!({"items": [], "looking": true}));
    let mut market = home.start();
    says(&market, "Loading apps from other people…");
    says_not(&market, "No apps to show.");
    home.does(
        &mut market,
        Happening::Typed("search".into(), "Notes".into()),
    );
    home.let_go(&mut market);
    says(&market, "Looking for apps. This can take 15 minutes.");
    says_not(&market, "No results.");
    home.is("offers", json!({"items": [offer(1, true, "available")]}));
    home.waits(&mut market, 21_000);
    says(&market, "Notes");
    says(&market, "[Install]");
    says_not(&market, "Looking for apps.");
}

#[test]
fn a_failed_offer_list_keeps_the_last_apps_and_explains_how_to_retry() {
    let mut home = Home::new();
    home.is("offers", json!({"items": [offer(1, true, "available")]}));
    let mut market = home.start();
    let why = "Apps of other people could not be loaded. Try again.";
    home.refuses("offers", Refused::unavailable(why));
    home.waits(&mut market, 21_000);
    says(&market, "Notes");
    says_not(&market, why);
    home.does(&mut market, press("refresh"));
    says(&market, "Notes");
    says(&market, why);
    home.does(
        &mut market,
        Happening::Typed("search".into(), "Other".into()),
    );
    says_not(&market, "No results.");
    home.is("offers", json!({"items": []}));
    home.does(&mut market, press("refresh"));
    says_not(&market, why);
    says(&market, "No results. Try a different search.");
    home.refuses("offers", Refused::unavailable(why));
    home.waits(&mut market, 21_000);
    says(&market, why);
    says_not(&market, "No results.");
}

#[test]
fn the_page_says_that_apps_are_still_looked_for() {
    let mut home = Home::new();
    home.is("offers", json!({"items": [], "looking": true}));
    let mut market = home.start();
    says(&market, "Looking for apps. This can take 15 minutes.");
    home.is("offers", json!({"items": [], "looking": false}));
    home.waits(&mut market, 21_000);
    says_not(&market, "Looking for apps.");
}

#[test]
fn a_computer_that_starts_no_model_says_so_before_the_download() {
    let mut home = home_with_apps();
    let mut blocked = model(runtime(None, 0));
    blocked["blocked"] = json!(true);
    home.is("models", json!({"state": "verified", "models": [blocked]}));
    let mut market = home.start();
    says(&market, "Does not start on this Home yet");
    home.does(&mut market, opens("models", MODEL));
    says(
        &market,
        "This Linux keeps a model from starting until an admin of this computer allows it once.",
    );
}

// -- numbered copies -----------------------------------------------------------------------

#[test]
fn numbered_copies_are_there_while_the_owner_has_them_on() {
    let mut home = home_with_apps();
    let mut market = home.start();
    assert!(!view::places(&market).contains(&Place::Copies));
    home.goes(&mut market, Place::Copies);
    assert_eq!((market.place, home.count("copies")), (Place::Discover, 0));

    let told = |on: bool| json!({"apps": [], "protected_items": false, "owner": true, "numbered_copies": on});
    home.is("installed", told(true));
    home.is("copies", copies::tests::answer());
    home.does(&mut market, press("refresh"));
    home.goes(&mut market, Place::Copies);
    for text in [
        "You have 100 test coins.",
        "For you",
        "Copy 3 of 9 · A loan from Ana, for 1 hour",
        "[Borrow it]",
        "Copy 1 of 9 · Yours",
        "Copy 2 of 9 · From Ana · until ",
        "[Give back]",
        "[Buy for 5 test coins]",
        "5 of 9 copies left · Made by Cleo",
        "[Buy for 10 test coins]",
    ] {
        says(&market, text);
    }
    // Another person changes the price while the old one is on the screen.
    let sale = market.lists["for-sale"].keys[0].clone();
    let mut later = copies::tests::answer();
    later["offers"][1]["offer"]["price"] = json!(50);
    home.is("copies", later.clone());
    home.waits(&mut market, 10_500);
    says(&market, "[Buy for 50 test coins]");
    home.does(&mut market, row("for-sale", &sale, "take-sale-5"));
    assert_eq!(home.count("copy-step"), 0);
    home.is("copy-step", later.clone());
    home.does(&mut market, row("for-sale", &sale, "take-sale-50"));
    assert_eq!(
        home.last("copy-step")["seen"],
        json!({"kind": "sale", "price": 50})
    );
    says(&market, "The copy is yours.");

    let own = market.lists["yours"].keys[0].clone();
    home.does(&mut market, opens("yours", &own));
    for text in [
        "<Game>",
        "What you may do",
        "Lend it for up to 7 days.",
        "Its owners",
        "[Offer it]",
    ] {
        if text != "[Offer it]" {
            says(&market, text);
        }
    }
    home.does(
        &mut market,
        Happening::Chosen("copy-kind".into(), vec!["sale".into()]),
    );
    home.does(
        &mut market,
        Happening::Chosen("copy-to".into(), vec![copies::ANYBODY.into()]),
    );
    home.does(
        &mut market,
        Happening::Typed("copy-price".into(), "12".into()),
    );
    // A look in between and another sheet lose nothing that was typed.
    home.waits(&mut market, 10_500);
    home.does(&mut market, Happening::Left("sheet".into()));
    home.does(&mut market, opens("yours", &own));
    assert_eq!(market.drafts[&own].price, "12");
    let value = Value::Text("12".into());
    home.does(
        &mut market,
        Happening::FormSent(
            "offer-copy".into(),
            vec![FormValue {
                id: "copy-price".into(),
                value,
            }],
        ),
    );
    assert_eq!(home.last("copy-step")["to"], Json::Null);
    says(&market, "The copy is for sale.");

    home.is("installed", told(false));
    home.does(&mut market, press("refresh"));
    assert_eq!(market.place, Place::Discover);
}

#[test]
fn paid_switch_reads_home_and_never_buys() {
    let mut home = paid_home();
    let mut market = home.start();
    says(&market, "[Paid apps]");
    home.then(
        "passes",
        [
            Ok(json!({"on":false,"passes":[]})),
            Ok(json!({"on":true,"passes":[]})),
        ],
    );
    home.does(&mut market, press("paid-apps"));
    says(&market, "[Turn on paid apps]");
    says_not(&market, "Sell the pass of your app");
    home.is("paid-apps", json!({"on":true}));
    home.does(&mut market, press("paid-on"));
    assert_eq!(home.last("paid-apps"), &json!({"on":true}));
    says(&market, "[Turn off paid apps]");
    assert_eq!(home.count("sell-pass"), 0);
    assert_eq!(home.count("buy-pass"), 0);
}

#[test]
fn paid_switch_waits_for_the_list_on_refresh_and_reopen() {
    let mut home = paid_home();
    let mut market = home.start();
    let enabled = |market: &Market, id: &str| {
        shown(market)
            .into_iter()
            .find_map(|element| match element.body {
                Body::Button(button) if element.id == id => Some(button.enabled),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing switch {id}"))
    };
    home.is("passes", json!({"on":false,"passes":[]}));
    home.does(&mut market, press("paid-apps"));
    assert!(enabled(&market, "paid-on"));

    home.hold.push("passes");
    home.does(&mut market, press("sales-again"));
    assert!(!enabled(&market, "paid-on"));
    home.does(&mut market, press("paid-on"));
    assert_eq!(home.count("paid-apps"), 0);
    home.is("passes", json!({"on":true,"passes":[]}));
    home.let_go(&mut market);
    assert!(enabled(&market, "paid-off"));

    home.does(&mut market, Happening::Left("sheet".into()));
    home.hold.push("passes");
    home.does(&mut market, press("paid-apps"));
    assert!(!enabled(&market, "paid-off"));
    home.let_go(&mut market);
    assert!(enabled(&market, "paid-off"));
    home.is("paid-apps", json!({"on":false}));
    home.is("passes", json!({"on":false,"passes":[]}));
    home.does(&mut market, press("paid-off"));
    assert_eq!(home.last("paid-apps"), &json!({"on":false}));
    assert!(enabled(&market, "paid-on"));
}

#[test]
fn paid_channels_show_one_button_per_address() {
    let mut home = paid_home();
    let mut market = home.start();
    home.is("passes", json!({"on":true,"passes":[]}));
    home.does(&mut market, press("paid-apps"));
    let address = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    home.is(
        "pass-channels",
        json!({"known":true,"channels":[
            {"name":"First","address":"0xAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"},
            {"name":"Again","address":address},
            {"name":"Other","address":"0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}
        ]}),
    );
    home.does(&mut market, press("sale-find"));
    says(&market, &format!("[First {address}]"));
    says_not(&market, "[Again ");
    says(
        &market,
        "[Other 0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb]",
    );
}

#[test]
fn paid_sale_only_the_first_press_sends_terms() {
    let mut home = paid_home();
    let mut market = home.start();
    home.is(
        "passes",
        json!({"on":true,"passes":[],"currencies":[{"symbol":"ETH","address":items::COIN}]}),
    );
    home.does(&mut market, press("paid-apps"));
    says(&market, "Sell the pass of your app");
    let submit = |copies: &str| {
        Happening::FormSent(
            "sell".into(),
            [
                ("sale-name", "notes"),
                ("sale-price", "0.01"),
                ("sale-copies", copies),
                ("sale-channel", "0x1111111111111111111111111111111111111111"),
            ]
            .into_iter()
            .map(|(id, text)| FormValue {
                id: id.into(),
                value: Value::Text(text.into()),
            })
            .collect(),
        )
    };
    home.does(&mut market, submit("1.1"));
    assert_eq!(home.count("sell-pass"), 0);
    home.then(
        "sell-pass",
        [
            Ok(waiting("purchase_approval")),
            Ok(json!({"state":"refused","code":"declined"})),
        ],
    );
    home.does(&mut market, submit("1000"));
    assert_eq!(
        home.last("sell-pass"),
        &json!({"app_name":"notes","terms":{"price":"0.01","copies":1000,"channel":"0x1111111111111111111111111111111111111111","pay_token":items::COIN}})
    );
    says(&market, "[Open Wallet]");
    // The answer stands where she pressed: after the form that she sent, and at the top once she looks anew.
    let after = |market: &Market, first: &str, second: &str| {
        let at = |id: &str| shown(market).iter().position(|one| one.id == id);
        at(second).expect(second) > at(first).expect(first)
    };
    assert!(after(&market, "sale-channel", "wallet"));
    home.does(&mut market, submit("1000"));
    assert_eq!(home.count("sell-pass"), 1);
    home.waits(&mut market, 5000);
    assert_eq!(home.last("sell-pass"), &json!({"app_name":"notes"}));
    says(&market, "You declined this in your wallet.");
    assert!(after(&market, "sale-channel", "sale-answer"));
    home.waits(&mut market, 5000);
    assert_eq!(home.count("sell-pass"), 2);
    home.does(&mut market, press("paid-apps"));
    assert!(after(&market, "sale-answer", "sale-channel"));
}

#[test]
fn paid_off_offer_refreshes_the_price_without_a_purchase() {
    let mut home = paid_home();
    let mut market = home.start();
    home.then(
        "pass",
        [
            Ok(json!({"state":"refused","code":"paid_apps_off"})),
            Ok(offered("0x2386f26fc10000")),
        ],
    );
    home.does(&mut market, row("published", PAID, "install"));
    says(&market, "[Turn on paid apps]");
    home.is("paid-apps", json!({"on":true}));
    home.does(&mut market, press("paid-on"));
    says(&market, "[Buy for 0.01 ETH]");
    assert_eq!(home.count("buy-pass"), 0);
}

#[test]
fn paid_offer_only_draws_the_pictures_from_home() {
    let mut home = paid_home();
    let mut paid = offer(1, true, "available");
    let reference = format!("catalog/screenshot/{}", "a".repeat(64));
    paid["paid"] = json!(true);
    paid["screenshots"] = json!(["other", reference]);
    home.is("offers", json!({"items":[paid]}));
    let mut market = home.start();
    home.does(&mut market, row("published", PAID, "install"));
    let pictures: Vec<_> = shown(&market)
        .into_iter()
        .filter_map(|element| match element.body {
            Body::Image(image) if element.id.starts_with("screenshot-") => Some(image.source),
            _ => None,
        })
        .collect();
    assert_eq!(pictures, vec![Picture::Home(reference)]);
    assert_eq!(home.count("buy-pass"), 0);
}

#[test]
fn paid_sale_resumes_only_the_row_that_was_shown() {
    let mut home = paid_home();
    let mut market = home.start();
    let name = "n".repeat(64);
    home.is(
        "passes",
        json!({"on":true,"passes":[{"app_name":name,"mine":true,"state":"asked"}]}),
    );
    home.does(&mut market, press("paid-apps"));
    says(&market, "[Continue]");
    home.does(&mut market, press("sales-again"));
    home.does(&mut market, press("resume-1-0"));
    assert_eq!(home.count("sell-pass"), 0);
    home.then("sell-pass", [Err(away()), Ok(waiting("purchase_approval"))]);
    home.does(&mut market, press("resume-2-0"));
    assert_eq!(home.last("sell-pass"), &json!({"app_name":name}));
    home.waits(&mut market, 5000);
    assert_eq!(home.count("sell-pass"), 2);
    assert_eq!(home.last("sell-pass"), &json!({"app_name":name}));
    says(&market, "[Open Wallet]");
}

#[test]
fn a_sold_out_pass_keeps_its_item_and_cannot_be_started_again() {
    let mut home = paid_home();
    let mut market = home.start();
    let listing = |state: &str| {
        json!({"on":true,"passes":[{"app_name":"notes","mine":true,
        "state":state,"item":{"item_id":"31","contract":"0x1111111111111111111111111111111111111111"}}]})
    };
    home.is("passes", listing("on_sale"));
    home.does(&mut market, press("paid-apps"));
    says(&market, "notes: On sale");
    for (state, label) in [("sold_out", "Sold out"), ("stock_unknown", "Unknown")] {
        home.is("passes", listing(state));
        home.does(&mut market, press("sales-again"));
        says(&market, &format!("notes: {label}"));
        says(&market, "Item 31");
        says_not(&market, "[Continue]");
    }
    home.does(&mut market, press("resume-3-0"));
    assert_eq!(home.count("sell-pass"), 0);
}

#[test]
fn a_first_silent_reply_about_a_saved_pass_only_resumes_it() {
    let mut home = paid_home();
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    home.then(
        "buy-pass",
        [
            Ok(json!({"state":"refused","code":"unavailable","started":true})),
            Ok(json!({"state":"refused","code":"purchase_ended","started":false})),
        ],
    );
    let buy = price(&market);
    home.does(&mut market, buy);
    let mut same = home.last("buy-pass").clone();
    same["go_on"] = json!(true);
    home.waits(&mut market, 4_000);
    assert_eq!(home.last("buy-pass"), &same);
    says(&market, "Look in your wallet before you buy again.");
}

#[test]
fn a_lost_pass_reply_warns_before_showing_another_buy_button() {
    let mut home = paid_home();
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    home.refuses("buy-pass", away());
    let buy = price(&market);
    home.does(&mut market, buy);
    says(&market, "[Buy for 0.01 ETH]");
    says(&market, "Check Wallet before you buy again.");
    says_not(&market, "Nothing was paid.");
    home.does(&mut market, Happening::Left("sheet".into()));
    home.does(&mut market, opens("published", PAID));
    says(&market, "[Buy for 0.01 ETH]");
    says(&market, "Check Wallet before you buy again.");
    says(&market, "[Open Wallet]");
    home.does(&mut market, Happening::Left("sheet".into()));
    home.is("pass", json!({"state": "held"}));
    home.does(&mut market, opens("published", PAID));
    says(&market, "You have the pass for this app.");
    says_not(&market, "Check Wallet before you buy again.");
    says_not(&market, "[Buy for");
    // The pass settled the lost reply, also when it is not there later.
    home.does(&mut market, Happening::Left("sheet".into()));
    home.is("pass", offered("0x2386f26fc10000"));
    home.does(&mut market, opens("published", PAID));
    says(&market, "[Buy for 0.01 ETH]");
    says_not(&market, "Check Wallet before you buy again.");
    assert_eq!(home.count("buy-pass"), 1);
}

#[test]
fn a_token_pass_distinguishes_the_price_from_the_fee() {
    for (code, reason) in [
        (
            "insufficient_balance",
            "Your wallet has less than the price.",
        ),
        (
            "insufficient_gas",
            "Your wallet has too little to pay the fee.",
        ),
        (
            "not_enough_money",
            "You need more tokens for the price or more coins for the fee.",
        ),
    ] {
        let mut home = paid_home();
        let mut pass = offered("0x4c4b40");
        pass["offers"][0]["pay_token"] = json!("0x833589fcd6edb6e08f4c7c32d4f71b54bda02913");
        pass["offers"][0]["currency"] = json!({"symbol":"USDC","decimals":6});
        home.is("pass", pass);
        home.is(
            "buy-pass",
            json!({"state":"refused","code":code,"started":false}),
        );
        let mut market = home.start();
        home.does(&mut market, opens("published", PAID));
        let buy = price(&market);
        home.does(&mut market, buy);
        says(&market, &format!("{reason} The price was not paid."));
        says_not(&market, "Nothing was paid.");
        says(&market, "[Open Wallet]");
        says(&market, "[Buy for 5 USDC]");
        assert_eq!(home.count("buy-pass"), 1);
    }
}

#[test]
fn a_short_balance_offers_a_way_to_check_the_wallet() {
    let mut home = paid_home();
    home.is(
        "buy-pass",
        json!({"state":"refused","code":"not_enough_money","started":false}),
    );
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    let buy = price(&market);
    home.does(&mut market, buy);
    says(&market, "[Open Wallet]");
    home.does(&mut market, press("wallet"));
    assert_eq!(home.opened.pop().unwrap().1, "wallet");
    assert_eq!(home.count("buy-pass"), 1);
}

#[test]
fn a_saved_purchase_keeps_its_price_in_view_when_wallet_asks() {
    let mut home = paid_home();
    home.is(
        "pass",
        json!({"state":"buying","mine":true,"paid":false,"chain":"Base",
        "offer":pass::tests::terms("0x2386f26fc10000")}),
    );
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    home.is("buy-pass", waiting("purchase_approval"));
    home.does(&mut market, press("pass-go-on"));
    says(&market, "[Open Wallet]");
    says(&market, "0.01 ETH");
    says(&market, "0x111111...111111");
    says_not(&market, "[Buy for");
}

fn selling() -> (Home, Market) {
    let mut home = paid_home();
    home.is("passes", json!({"on":true,"passes":[{"app_name":"notes","mine":true,"state":"asked"}],
        "currencies":[{"symbol":"ETH","address":items::COIN},{"symbol":"USDC","address":items::SELLER}]}));
    let mut market = home.start();
    home.does(&mut market, press("paid-apps"));
    for (id, text) in [
        ("sale-name", "notes"),
        ("sale-price", "12"),
        ("sale-copies", "50"),
        ("sale-channel", items::SELLER),
    ] {
        home.does(&mut market, Happening::Typed(id.into(), text.into()));
    }
    (home, market)
}

#[test]
fn a_price_stays_in_its_currency_until_the_maker_chooses_another() {
    let (mut home, mut market) = selling();
    home.does(
        &mut market,
        Happening::Chosen("sale-coin".into(), vec![items::SELLER.into()]),
    );
    home.refuses("passes", away());
    home.does(&mut market, press("sales-again"));
    home.is(
        "passes",
        json!({"on":true,"passes":[],"currencies":[{"symbol":"ETH","address":items::COIN}]}),
    );
    home.does(&mut market, press("sales-again"));
    says(&market, "Choose a currency");
    assert!(shown(&market)
        .iter()
        .any(|part| matches!(&part.body, Body::Form(form) if !form.enabled)));
    home.hold.push("sell-pass");
    home.does(&mut market, Happening::FormSent("sell".into(), vec![]));
    assert_eq!(home.count("sell-pass"), 0);
    home.does(
        &mut market,
        Happening::Chosen("sale-coin".into(), vec![items::COIN.into()]),
    );
    home.does(&mut market, Happening::FormSent("sell".into(), vec![]));
    assert_eq!(home.last("sell-pass")["terms"]["price"], "12");
    assert_eq!(home.last("sell-pass")["terms"]["pay_token"], items::COIN);
}

#[test]
fn continuing_an_earlier_sale_keeps_the_unsent_form_even_for_the_same_name() {
    let (mut home, mut market) = selling();
    home.is("sell-pass", json!({"state":"on_sale"}));
    home.does(&mut market, press("resume-1-0"));
    assert_eq!(home.last("sell-pass"), &json!({"app_name":"notes"}));
    for (id, value) in [
        ("sale-name", "notes"),
        ("sale-price", "12"),
        ("sale-copies", "50"),
    ] {
        assert!(shown(&market).iter().any(|part| part.id == id
            && matches!(&part.body, Body::Field(field) if field.value == value)));
    }
}

#[test]
fn a_late_channel_list_cannot_replace_the_result_of_a_sale() {
    let (mut home, mut market) = selling();
    home.hold.push("pass-channels");
    home.is("pass-channels", json!({"known":true,"channels":[]}));
    home.does(&mut market, press("sale-find"));
    home.is("sell-pass", json!({"state":"refused","code":"declined"}));
    home.does(&mut market, Happening::FormSent("sell".into(), vec![]));
    says(&market, "You declined this in your wallet.");
    home.let_go(&mut market);
    says(&market, "You declined this in your wallet.");
}

#[test]
fn refreshing_paid_apps_clears_a_previous_read_error() {
    let mut home = paid_home();
    home.refuses("passes", away());
    let mut market = home.start();
    home.does(&mut market, press("paid-apps"));
    says(&market, "Home did not answer.");
    home.is("passes", json!({"on":true,"passes":[]}));
    home.does(&mut market, press("sales-again"));
    says(&market, "Paid apps are on.");
    says_not(&market, "Home did not answer.");
}

fn own_copy() -> (Home, Market) {
    let mut home = home_with_apps();
    home.is(
        "installed",
        json!({"apps":[],"protected_items":false,"owner":true,"numbered_copies":true}),
    );
    home.is("copies", copies::tests::answer());
    let mut market = home.start();
    home.goes(&mut market, Place::Copies);
    let own = market.lists["yours"].keys[0].clone();
    home.does(&mut market, opens("yours", &own));
    home.hold.push("copy-step");
    (home, market)
}

#[test]
fn losing_the_recipient_does_not_give_a_copy_to_the_next_person() {
    let (mut home, mut market) = own_copy();
    let mut later = copies::tests::answer();
    later["people"] = json!([{"id":"person:2","name":"Bo"}]);
    home.is("copies", later);
    home.waits(&mut market, 10_500);
    home.does(
        &mut market,
        Happening::FormSent("offer-copy".into(), vec![]),
    );
    assert_eq!(home.count("copy-step"), 0);
    says(&market, "Choose who gets it.");
    home.does(
        &mut market,
        Happening::Chosen("copy-to".into(), vec!["person:2".into()]),
    );
    home.does(
        &mut market,
        Happening::FormSent("offer-copy".into(), vec![]),
    );
    assert_eq!(home.last("copy-step")["to"], "person:2");
}

#[test]
fn a_sale_form_cannot_send_a_gift_while_the_choice_is_on_its_way() {
    let (mut home, mut market) = own_copy();
    let fields = vec![
        FormValue {
            id: "copy-kind".into(),
            value: Value::Chosen(vec!["sale".into()]),
        },
        FormValue {
            id: "copy-to".into(),
            value: Value::Chosen(vec![copies::ANYBODY.into()]),
        },
        FormValue {
            id: "copy-price".into(),
            value: Value::Text("12".into()),
        },
    ];
    home.does(
        &mut market,
        Happening::FormSent("offer-copy".into(), fields),
    );
    assert_eq!(home.count("copy-step"), 0);
    says(&market, "Check the offer");
}

#[test]
fn when_the_app_leaves_the_market_the_buyer_still_sees_the_pass_arrive() {
    let mut home = paid_home();
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    home.then(
        "buy-pass",
        [Ok(waiting("chain_settlement")), Ok(json!({"state":"held"}))],
    );
    let buy = price(&market);
    home.does(&mut market, buy);
    home.is("offers", json!({"items":[]}));
    home.does(&mut market, Happening::ServiceChanged("catalog".into()));
    home.waits(&mut market, 4_000);
    says(&market, "You have the pass. This app is no longer offered.");
    says_not(&market, "<No longer there>");
    assert_eq!(home.count("install"), 0);
}

#[test]
fn a_pass_that_ended_while_the_window_was_away_is_checked_on_return() {
    let mut home = paid_home();
    home.is("pass", json!({"state":"held"}));
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    says(&market, "You have the pass");
    home.does(&mut market, Happening::WindowHidden);
    home.is("pass", offered("0x2386f26fc10000"));
    home.waits(&mut market, 60_000);
    assert_eq!(home.count("pass"), 1);
    home.does(&mut market, Happening::WindowShown(WindowWidth::Compact));
    says_not(&market, "You have the pass");
    says(&market, "[Buy for 0.01 ETH]");
    home.does(&mut market, yes());
    assert_eq!((home.count("install"), home.count("buy-pass")), (0, 0));
}

#[test]
fn a_paid_offer_that_returns_after_removal_needs_a_fresh_pass_answer() {
    let mut home = paid_home();
    home.is("pass", json!({"state":"held"}));
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    let mut here = offer(1, true, "installed");
    here["paid"] = json!(true);
    home.is("offers", json!({"items":[here]}));
    home.waits(&mut market, 20_000);
    says(&market, "Open it from Installed");
    home.is("pass", offered("0x2386f26fc10000"));
    here["state"] = json!("available");
    home.is("offers", json!({"items":[here]}));
    home.waits(&mut market, 20_000);
    says_not(&market, "You have the pass");
    says(&market, "[Buy for 0.01 ETH]");
    assert_eq!(home.count("pass"), 2);
}

#[test]
fn an_open_offer_stops_claiming_an_ended_pass() {
    let mut home = paid_home();
    home.is("pass", json!({"state":"held"}));
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    says(&market, "You have the pass");
    home.is("pass", offered("0x2386f26fc10000"));
    home.waits(&mut market, 20_000);
    says_not(&market, "You have the pass");
    says(&market, "[Buy for 0.01 ETH]");
    assert_eq!(home.count("buy-pass"), 0);
}

#[test]
fn a_paid_update_waiting_for_another_install_names_the_button_that_exists() {
    let mut home = paid_home();
    let mut paid = offer(1, true, "update");
    paid["paid"] = json!(true);
    paid["version"] = json!("2.0.0");
    let mut other = offer(2, true, "available");
    other["name"] = json!("Paint");
    home.is("offers", json!({"items":[paid, other]}));
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    home.hold = vec!["buy-pass", "install"];
    let buy = price(&market);
    home.does(&mut market, buy);
    home.does(&mut market, Happening::Left("sheet".into()));
    home.does(
        &mut market,
        row("published", &format!("offer:{:032x}", 2), "install"),
    );
    let (want, operation, _) = home.held.remove(0);
    assert_eq!(operation, "buy-pass");
    market.answered(want, Ok(json!({"state":"held"})));
    says(&market, "Press Update");
    says_not(&market, "Press Install");
    assert_eq!(home.count("install"), 1);
    home.is("install", json!({"done":true,"said":"Paint is installed."}));
    home.let_go(&mut market);
    home.is("pass", json!({"state":"held"}));
    home.does(&mut market, opens("published", PAID));
    says(&market, "[Update]");
    home.does(&mut market, yes());
    assert_eq!(home.last("install")["id"], PAID);
    assert_eq!(home.count("buy-pass"), 1);
}
