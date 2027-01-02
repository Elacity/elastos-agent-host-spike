//! Home can take longer than Marketplace waits for a purchase.
use super::*;
use crate::app::Program;
use elastos_capsule_os::v3::fake::{drive, FakeHome};
use elastos_capsule_os::v3::{App, Event};

const LIMIT: u64 = 15 * 60_000;

fn hidden(mut market: Market, press: Happening) -> (Program, FakeHome, u64) {
    let mut desk = FakeHome::new();
    let start = market.now;
    desk.set_clock(start);
    market.happened(Some(1), press);
    let mut app = Program::with_market(market);
    drive(app.on_event(Event::of(Happening::WindowHidden), &mut desk)).unwrap();
    (app, desk, start)
}

#[test]
fn a_silent_purchase_stops_at_the_original_deadline_even_while_hidden() {
    let (_, market) = offers_open(items::listing(4, "available"));
    let (mut app, mut desk, start) = hidden(market, buy(items::SELLER));
    assert_eq!(desk.asked()[0].1, "buy");
    let first = desk.asked()[0].2.clone();
    // The first answer schedules a check. That check never answers.
    let waiting = progress("chain_settlement", false).to_string();
    let ended = desk.finish_task(1, waiting.as_bytes());
    drive(app.on_event(ended, &mut desk)).unwrap();
    desk.set_clock(start + 4_000);
    drive(app.beat(&mut desk)).unwrap();
    assert_eq!(desk.asked().len(), 2);
    desk.set_clock(start + LIMIT - 1);
    drive(app.beat(&mut desk)).unwrap();
    assert_eq!(app.wakes_in(), Some(1));
    says_not(app.market(), "[Check status]");
    desk.set_clock(start + LIMIT);
    drive(app.beat(&mut desk)).unwrap();
    says(app.market(), "[Check status]");
    assert_eq!(desk.asked().len(), 2);
    assert_eq!(app.wakes_in(), None);
    drive(app.on_event(Event::of(buy(items::SELLER)), &mut desk)).unwrap();
    assert_eq!(desk.asked().len(), 3);
    assert_eq!(desk.asked()[2].2, first);
    // Home's event for the cancelled check belongs to the old task.
    let late = Event::of(Happening::Ended(2, Ending::Cancelled));
    drive(app.on_event(late, &mut desk)).unwrap();
    says_not(app.market(), "[Check status]");
    let ended = desk.finish_task(3, done().to_string().as_bytes());
    drive(app.on_event(ended, &mut desk)).unwrap();
    assert!(app.market().buying.is_empty());
}

#[test]
fn silence_after_buying_a_pass_only_checks_the_pass() {
    let mut home = paid_home();
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    let buy = price(&market);
    let (mut app, mut desk, start) = hidden(market, buy);
    assert_eq!(app.wakes_in(), Some(LIMIT));
    desk.set_clock(start + LIMIT);
    drive(app.beat(&mut desk)).unwrap();
    let asked = desk.asked();
    let names: Vec<_> = asked.iter().map(|(_, name, _)| name.as_str()).collect();
    assert_eq!(names, ["buy-pass", "pass"]);
    let answer = offered("0x2386f26fc10000").to_string();
    let ended = desk.finish_task(2, answer.as_bytes());
    drive(app.on_event(ended, &mut desk)).unwrap();
    says(app.market(), "Check Wallet before you buy again.");
    assert_eq!(app.wakes_in(), None);
}

#[test]
fn the_last_poll_stops_before_it_can_send_another_purchase() {
    let (mut home, mut market) = held_bought(Ok(progress("chain_settlement", false)));
    market.tick(market.now + LIMIT);
    home.settle(&mut market);
    assert_eq!(home.count("buy"), 1);
    says(&market, "This purchase is still settling.");
    says(&market, "[Check status]");

    let mut home = paid_home();
    let mut market = home.start();
    home.does(&mut market, opens("published", PAID));
    home.is("buy-pass", waiting("chain_settlement"));
    let buy = price(&market);
    home.does(&mut market, buy);
    market.tick(market.now + LIMIT);
    home.settle(&mut market);
    assert_eq!(home.count("buy-pass"), 1);
    assert_eq!(home.count("pass"), 2);
    says(&market, "Check Wallet before you buy again.");
}

#[test]
fn a_late_first_dispatch_cannot_send_a_purchase() {
    let (_, mut market) = offers_open(items::listing(4, "available"));
    market.happened(Some(1), buy(items::SELLER));
    let mut desk = FakeHome::new();
    desk.set_clock(market.now + LIMIT);
    let mut app = Program::with_market(market);
    drive(app.on_event(Event::of(Happening::WindowHidden), &mut desk)).unwrap();
    assert!(desk.asked().is_empty());
    says(app.market(), "[Check status]");
}
