//! What stays in the address field when the person leaves it without sending.

use super::*;

fn shows(home: &FakeHome) -> &str {
    match home.find(page::ADDRESS) {
        Some(Body::Field(field)) => &field.value,
        other => panic!("no address field: {other:?}"),
    }
}

fn leaves(text: &str) -> Happening {
    Happening::Typed(page::ADDRESS.into(), text.into())
}

#[test]
fn an_address_that_is_typed_and_not_sent_stays_while_browser_waits() {
    let news = || Happening::ServiceChanged("browser".into());
    let first =
        json!({ "stage": "opening", "permission": "on", "address": FIRST_ADDRESS, "seconds": 1 });
    let mut home = FakeHome::with(first);
    let mut app = running(&mut home);
    assert_eq!(shows(&home), FIRST_ADDRESS);
    // The person goes to another window. Then Home has a question, and then the first page.
    does(&mut app, &mut home, leaves("shop.example/a"));
    for state in [closed("ask"), closed("asked"), news_and_shop()] {
        home.state = state;
        does(&mut app, &mut home, news());
        assert_eq!(shows(&home), "shop.example/a");
    }
    // What Home refuses can be put right. What it opens is sent.
    home.refuse
        .push_back(("open", BusError::Invalid("No.".into())));
    types(&mut app, &mut home, "shop.example/b");
    assert_eq!(shows(&home), "shop.example/b");
    types(&mut app, &mut home, "shop.example/c");
    assert_eq!(shows(&home), "https://news.example/today");
    // It belongs to the page that stood there.
    does(&mut app, &mut home, leaves("shop.example/d"));
    does(&mut app, &mut home, news());
    assert_eq!(shows(&home), "shop.example/d");
    home.state["front"] = json!("tab:2");
    does(&mut app, &mut home, news());
    assert_eq!(shows(&home), "https://www.shop.example/");
    // An empty field is no address.
    does(&mut app, &mut home, leaves(" "));
    assert_eq!(shows(&home), "https://www.shop.example/");
}

#[test]
fn an_address_that_was_sent_stays_while_the_question_waits() {
    let mut home = FakeHome::with(closed("never"));
    let mut app = running(&mut home);
    home.state = closed("asked");
    home.state["address"] = json!("https://shop.example/a");
    types(&mut app, &mut home, "shop.example/a");
    assert_eq!(shows(&home), "https://shop.example/a");
    // The owner's no ends it. Nothing stands there that will not open.
    home.state = closed("off");
    does(
        &mut app,
        &mut home,
        Happening::ServiceChanged("browser".into()),
    );
    assert_eq!(shows(&home), "");
}

#[test]
fn an_automatic_start_keeps_the_draft_until_a_link_is_accepted() {
    let mut home = FakeHome::with(closed("on"));
    let mut app = started(&mut home);
    does(&mut app, &mut home, leaves("bank.example"));
    drive(app.message(&mut home, b"{}")).unwrap();
    assert_eq!(
        home.deeds(),
        one("open", json!({ "address": FIRST_ADDRESS }))
    );
    assert_eq!(shows(&home), "bank.example");
    home.state = news_and_shop();
    let arrived = Happening::ServiceChanged("browser".into());
    does(&mut app, &mut home, arrived);
    let link = br#"{"address":"https://link.example/"}"#;
    home.refuse
        .push_back(("new-tab", BusError::Unavailable("No.".into())));
    drive(app.message(&mut home, link)).unwrap();
    assert_eq!(shows(&home), "bank.example");
    // Home has taken the link but still reports the old tab.
    drive(app.message(&mut home, link)).unwrap();
    assert_eq!(shows(&home), "https://news.example/today");
}

#[test]
fn a_link_replaces_the_draft_while_browser_starts_and_when_the_page_arrives() {
    let opening = |address: &str| json!({ "stage": "opening", "permission": "on", "address": address, "seconds": 1 });
    let link = "https://news.example/today";
    for state in [closed("on"), opening(FIRST_ADDRESS)] {
        let mut home = FakeHome::with(state);
        let mut app = running(&mut home);
        does(&mut app, &mut home, leaves("bank.example"));
        drive(app.message(&mut home, br#"{"address":" "}"#)).unwrap();
        assert_eq!(shows(&home), "bank.example");
        home.state = opening(link);
        let message = json!({ "url": link }).to_string();
        drive(app.message(&mut home, message.as_bytes())).unwrap();
        assert_eq!(home.deeds(), one("open", json!({ "address": link })));
        assert_eq!(shows(&home), link);
        home.state = news_and_shop();
        let arrived = Happening::ServiceChanged("browser".into());
        does(&mut app, &mut home, arrived);
        assert_eq!(shows(&home), link);
    }
}

#[test]
fn only_an_accepted_new_tab_replaces_the_draft_before_the_front_changes() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    does(&mut app, &mut home, leaves("bank.example"));
    home.refuse
        .push_back(("new-tab", BusError::Unavailable("No.".into())));
    presses(&mut app, &mut home, "new-tab");
    assert_eq!(shows(&home), "bank.example");
    presses(&mut app, &mut home, "new-tab");
    assert_eq!(shows(&home), "https://news.example/today");
}

#[test]
fn only_an_accepted_reset_removes_the_draft() {
    let mut home = FakeHome::with(closed("on"));
    let mut app = running(&mut home);
    does(&mut app, &mut home, leaves("bank.example"));
    presses(&mut app, &mut home, "menu-settings");
    home.refuse.push_back((
        "forget-everything",
        BusError::Denied("the person said no".into()),
    ));
    presses(&mut app, &mut home, "reset");
    assert_eq!(shows(&home), "bank.example");
    presses(&mut app, &mut home, "reset");
    assert_eq!(shows(&home), "");
}

#[test]
fn asking_again_replaces_the_draft() {
    let mut home = FakeHome::with(closed("off"));
    let mut app = running(&mut home);
    does(&mut app, &mut home, leaves("bank.example"));
    home.state = json!({ "stage": "opening", "address": FIRST_ADDRESS });
    presses(&mut app, &mut home, "ask");
    assert_eq!(shows(&home), FIRST_ADDRESS);
}

#[test]
fn cancelling_a_start_removes_the_draft() {
    let mut home = FakeHome::with(json!({ "stage": "opening", "address": FIRST_ADDRESS }));
    let mut app = running(&mut home);
    does(&mut app, &mut home, leaves("shop.example"));
    home.state = closed("on");
    does(&mut app, &mut home, Happening::Left(page::START.into()));
    assert_eq!(shows(&home), "");
}

#[test]
fn closing_all_pages_removes_the_draft_even_before_home_reports_the_close() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    does(&mut app, &mut home, leaves("bank.example"));
    presses(&mut app, &mut home, "menu-end");
    assert_eq!(home.deeds(), one("close", json!({})));
    assert_eq!(shows(&home), "https://news.example/today");
    assert!(offers(&home).unwrap().contains("bank.example"));
}

/// The line that offers what was written and not opened.
fn offers(home: &FakeHome) -> Option<String> {
    home.find("unopened")?;
    match home.find("unopened-text") {
        Some(Body::Status(status)) => Some(status.text.clone()),
        other => panic!("no words: {other:?}"),
    }
}

/// A button of that line, as it is called now.
fn offer(home: &FakeHome, button: &str) -> Option<String> {
    let numbers = (0..100).map(|number| format!("{button}{number}"));
    let mut there = numbers.filter(|id| home.find(id).is_some());
    there.next()
}

/// A website goes elsewhere by itself. The field says where the person is, and
/// what they wrote is still there for them.
#[test]
fn a_website_that_moves_on_leaves_the_address_that_was_written() {
    for opens in [true, false] {
        let mut home = FakeHome::with(news_and_shop());
        let mut app = running(&mut home);
        does(&mut app, &mut home, leaves("bank.example/a"));
        assert_eq!(offers(&home), None, "it stands in the field");
        for path in ["one", "two"] {
            let address = format!("https://news.example/{path}");
            home.state["tabs"][0]["address"] = json!(address);
            let news = Happening::ServiceChanged("browser".into());
            does(&mut app, &mut home, news);
            assert_eq!(shows(&home), address, "where the person is");
            let said = offers(&home).expect("not without a sign");
            assert!(said.contains("“bank.example/a”"), "{said}");
        }
        home.deeds();
        if opens {
            home.refuse
                .push_back(("open", BusError::Unavailable("No.".into())));
            let open = offer(&home, page::OPEN_OFFER).unwrap();
            presses(&mut app, &mut home, &open);
            // What Home refuses stands in the field to be put right.
            assert_eq!(shows(&home), "bank.example/a");
            home.deeds();
            types(&mut app, &mut home, "bank.example/a");
            let open = json!({ "address": "bank.example/a", "tab": "tab:1" });
            assert_eq!(home.deeds(), one("open", open));
        } else {
            let drop = offer(&home, page::DROP_OFFER).unwrap();
            presses(&mut app, &mut home, &drop);
            assert_eq!(home.deeds(), []);
        }
        assert_eq!(offers(&home), None);
        assert_eq!(shows(&home), "https://news.example/two");
    }
}

/// Another address that is written and opened says nothing about the first one.
#[test]
fn the_address_that_is_offered_stays_when_another_one_is_opened() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    does(&mut app, &mut home, leaves("bank.example"));
    home.state["tabs"][0]["address"] = json!("https://news.example/one");
    let news = Happening::ServiceChanged("browser".into());
    does(&mut app, &mut home, news);
    types(&mut app, &mut home, "ela.example");
    assert!(offers(&home).unwrap().contains("bank.example"));
    assert_eq!(shows(&home), "https://news.example/one");
    types(&mut app, &mut home, "bank.example");
    assert_eq!(offers(&home), None, "it is open now");
}

/// Each tab has its own field.
#[test]
fn what_was_written_stays_with_its_tab() {
    let news = || Happening::ServiceChanged("browser".into());
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    does(&mut app, &mut home, leaves("bank.example"));
    home.state["front"] = json!("tab:2");
    does(&mut app, &mut home, news());
    assert_eq!(shows(&home), "https://www.shop.example/");
    assert_eq!(offers(&home), None, "it is about the other tab");
    does(&mut app, &mut home, leaves("ela.example"));
    home.state["front"] = json!("tab:1");
    does(&mut app, &mut home, news());
    assert_eq!(shows(&home), "bank.example");
    // A new tab is a choice of the person. What they wrote before is offered
    // where they wrote it.
    presses(&mut app, &mut home, "new-tab");
    assert!(offers(&home).unwrap().contains("bank.example"));
    // The tab is gone, and Home can give its name to another one later.
    let shop = home.state["tabs"][1].clone();
    home.state["tabs"] = json!([shop]);
    home.state["front"] = json!("tab:2");
    does(&mut app, &mut home, news());
    assert_eq!(shows(&home), "ela.example");
    home.state = news_and_shop();
    does(&mut app, &mut home, news());
    assert_eq!(offers(&home), None);
}

/// Browser can end by itself, and so can a start that the person stops.
#[test]
fn what_was_written_is_offered_when_there_is_no_page_any_more() {
    let news = || Happening::ServiceChanged("browser".into());
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    does(&mut app, &mut home, leaves("bank.example"));
    home.state = closed("on");
    does(&mut app, &mut home, news());
    assert_eq!(shows(&home), "");
    assert!(offers(&home).unwrap().contains("bank.example"));
    // Whoever forgets everything means this too.
    presses(&mut app, &mut home, "menu-settings");
    presses(&mut app, &mut home, "reset");
    assert_eq!(offers(&home), None);
    home.state = json!({ "stage": "opening", "address": FIRST_ADDRESS });
    does(&mut app, &mut home, news());
    does(&mut app, &mut home, leaves("shop.example"));
    home.state = closed("on");
    does(&mut app, &mut home, Happening::Left(page::START.into()));
    assert!(offers(&home).unwrap().contains("shop.example"));
}

/// Two tabs each offer an address. A press belongs to the one that the person saw.
#[test]
fn a_press_on_an_offer_opens_that_address_and_no_other_one() {
    let news = || Happening::ServiceChanged("browser".into());
    let moves = |home: &mut FakeHome, app: &mut Browser, tab: usize| {
        home.state["front"] = json!(format!("tab:{}", tab + 1));
        does(app, home, news());
        does(app, home, leaves(["bank.example", "ela.example"][tab]));
        home.state["tabs"][tab]["address"] = json!(format!("https://moved.example/{tab}"));
        does(app, home, news());
    };
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    moves(&mut home, &mut app, 0);
    let bank = [page::OPEN_OFFER, page::DROP_OFFER].map(|it| offer(&home, it).unwrap());
    moves(&mut home, &mut app, 1);
    assert!(offers(&home).unwrap().contains("ela.example"));
    home.deeds();
    for late in &bank {
        presses(&mut app, &mut home, late);
        assert_eq!(home.deeds(), [], "{late}");
        assert!(offers(&home).unwrap().contains("ela.example"), "{late}");
    }
    // In one tab, too: the next website has moved on over the next address.
    let ela = offer(&home, page::OPEN_OFFER).unwrap();
    does(&mut app, &mut home, leaves("third.example"));
    home.state["tabs"][1]["address"] = json!("https://moved.example/again");
    does(&mut app, &mut home, news());
    presses(&mut app, &mut home, &ela);
    assert_eq!(home.deeds(), []);
    assert!(offers(&home).unwrap().contains("third.example"));
}

/// Nobody looks at the first tab when its website moves on.
#[test]
fn a_website_that_moves_on_behind_another_tab_is_named_when_the_person_comes_back() {
    let news = || Happening::ServiceChanged("browser".into());
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    does(&mut app, &mut home, leaves("bank.example"));
    home.state["front"] = json!("tab:2");
    does(&mut app, &mut home, news());
    home.state["tabs"][0]["address"] = json!("https://elsewhere.example/");
    does(&mut app, &mut home, news());
    assert_eq!(offers(&home), None, "it is about the other tab");
    home.state["front"] = json!("tab:1");
    does(&mut app, &mut home, news());
    assert_eq!(shows(&home), "https://elsewhere.example/");
    assert!(offers(&home).unwrap().contains("bank.example"));
}

/// The same address is offered in one tab and opened in another one.
#[test]
fn opening_an_address_here_leaves_the_offer_of_another_tab() {
    let news = || Happening::ServiceChanged("browser".into());
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    does(&mut app, &mut home, leaves("bank.example"));
    home.state["tabs"][0]["address"] = json!("https://elsewhere.example/");
    does(&mut app, &mut home, news());
    home.state["front"] = json!("tab:2");
    does(&mut app, &mut home, news());
    does(&mut app, &mut home, leaves("ela.example"));
    home.state["tabs"][1]["address"] = json!("https://elsewhere.example/2");
    does(&mut app, &mut home, news());
    types(&mut app, &mut home, "bank.example");
    assert!(offers(&home).unwrap().contains("ela.example"));
    home.state["front"] = json!("tab:1");
    does(&mut app, &mut home, news());
    assert!(offers(&home).unwrap().contains("bank.example"));
}
