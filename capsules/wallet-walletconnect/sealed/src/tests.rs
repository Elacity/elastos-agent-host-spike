use super::*;
use elastos_capsule_os::v3::{
    fake::{drive, play, FakeHome, Script},
    run,
    words::{check_screen, Body},
    Call, Grant, Picture, Refused, Reply,
};
use serde_json::{json, Value};

fn view(stage: &str) -> Value {
    json!({"schema":"elastos.wallet.phone/v1","stage":stage,
    "until": if stage=="none"{None}else{Some(1800000300u64)},
    "phone":null, "accounts":[], "line":"open","asked":[],"news":[]})
}
fn code() -> Value {
    let mut v = view("code");
    v["picture"] = json!("walletconnect/first");
    v["code_id"] = json!("one");
    v
}

// FakeHome checks the current operation list before consulting its replies.
// Answer the expected Wallet call here and keep FakeHome's screen checks.
#[derive(Default)]
struct PhoneHome {
    kit: FakeHome,
    reply: Value,
    op: &'static str,
    params: std::cell::RefCell<Option<Value>>,
    then: std::cell::RefCell<std::collections::VecDeque<(&'static str, Answer<Value>)>>,
    held: Held,
}

/// The rights that Home gave the run, as (resource, action).
type Held = std::rc::Rc<std::cell::RefCell<Vec<(String, String)>>>;

impl Home for PhoneHome {
    async fn call(&self, call: Call, bytes: Vec<u8>) -> Answer<(Reply, Vec<u8>)> {
        if let Call::Ask { service, operation } = &call {
            assert_eq!(*service, Service::Wallet);
            // Home refuses a call of a run that did not ask for its right.
            let needs = match operation.as_str() {
                "phone-state" => "read",
                _ => "write",
            };
            let right = (service.resource(), needs.to_owned());
            if !self.held.borrow().contains(&right) {
                return Err(Refused::denied("the person did not allow this app that"));
            }
            if let Some((op, reply)) = self.then.borrow_mut().pop_front() {
                assert_eq!(operation, op);
                assert_eq!(bytes, b"{}");
                return Ok((Reply::Bytes, reply?.to_string().into_bytes()));
            }
            assert_eq!(operation, self.op);
            let params = serde_json::from_slice(&bytes).unwrap();
            assert!(self.params.replace(Some(params)).is_none());
            return Ok((Reply::Bytes, self.reply.to_string().into_bytes()));
        }
        self.kit.call(call, bytes).await
    }
    async fn allow(&self, name: &str, action: &str, why: &str) -> Answer<Grant> {
        let grant = self.kit.allow(name, action, why).await?;
        self.held.borrow_mut().push((name.into(), action.into()));
        Ok(grant)
    }
    async fn invoke(&self, name: &str, op: &str, grant: &str, params: Vec<u8>) -> Answer<Vec<u8>> {
        self.kit.invoke(name, op, grant, params).await
    }
    async fn run_part(&self, name: &str, input: Vec<u8>) -> Answer<Vec<u8>> {
        self.kit.run_part(name, input).await
    }
    async fn sleep(&self, ms: u64) {
        self.kit.sleep(ms).await
    }
    fn now(&self) -> u64 {
        self.kit.now()
    }
    fn random(&self, bytes: u32) -> Vec<u8> {
        self.kit.random(bytes)
    }
    fn identity(&self) -> elastos_capsule_os::IdentityContext {
        self.kit.identity()
    }
    fn info(&self) -> elastos_capsule_os::RuntimeInfo {
        self.kit.info()
    }
}

#[derive(Default)]
struct Window {
    app: Program,
    page: Screen,
    calls: Vec<(&'static str, Value)>,
    held: Held,
}
impl Window {
    fn show(&mut self, op: &'static str, reply: Value, event: Event) {
        let mut home = PhoneHome {
            op,
            reply,
            held: self.held.clone(),
            ..PhoneHome::default()
        };
        drive(run(&mut self.app, &mut home, &mut Script::new(vec![event]))).unwrap();
        self.calls.push((op, home.params.take().unwrap()));
        self.draw();
    }
    fn steps(&mut self, event: Event, steps: Vec<(&'static str, Answer<Value>)>) {
        let mut home = PhoneHome {
            then: std::cell::RefCell::new(steps.into()),
            held: self.held.clone(),
            ..PhoneHome::default()
        };
        drive(run(&mut self.app, &mut home, &mut Script::new(vec![event]))).unwrap();
        assert!(home.then.borrow().is_empty());
        self.draw();
    }
    fn draw(&mut self) {
        self.page = Screen::default();
        self.app.screen(0, &mut self.page);
        check_screen(self.page.elements()).unwrap();
    }
    fn read(&mut self, reply: Value) {
        self.show(
            "phone-state",
            reply,
            Event::of(Happening::Pressed("refresh".into())),
        );
    }
    fn press(&mut self, id: &str, op: &'static str, reply: Value) {
        assert!(self.has(id), "{id}");
        self.show(op, reply, Event::of(Happening::Pressed(id.into())));
    }
    fn has(&self, id: &str) -> bool {
        self.page.elements().iter().any(|el| el.id == id)
    }
    fn text(&self) -> String {
        self.page
            .elements()
            .iter()
            .map(|el| match &el.body {
                Body::Text(t) => t.spans.iter().map(|s| s.text.as_str()).collect::<String>(),
                Body::Button(b) => b.label.clone(),
                Body::Status(s) => s.text.clone(),
                _ => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    fn connect(&mut self) {
        self.show(
            "phone-state",
            view("none"),
            Event::Started(br#"{"start":"1"}"#.to_vec()),
        );
        assert_eq!(self.calls.len(), 1);
        self.press("connect", "phone-connect", code());
        let Body::Image(image) = &self
            .page
            .elements()
            .iter()
            .find(|e| e.id == "square")
            .unwrap()
            .body
        else {
            panic!()
        };
        assert_eq!(image.source, Picture::Home("walletconnect/first".into()));
        assert!(!image.alt.is_empty());
    }
}

#[test]
fn only_the_window_that_requested_the_code_shows_it() {
    let mut a = Window::default();
    let mut b = Window::default();
    a.connect();
    let mut read = code();
    read.as_object_mut().unwrap().remove("picture");
    a.read(read.clone());
    assert!(a.has("square"));
    b.read(read.clone());
    assert!(!b.has("square"));
    assert!(b.text().contains("another window"));
    let mut second = code();
    second["until"] = json!(1800000301);
    second["code_id"] = json!("two");
    second["picture"] = json!("walletconnect/second");
    b.press("connect", "phone-connect", second.clone());
    assert!(b.has("square"));
    second.as_object_mut().unwrap().remove("picture");
    a.read(second);
    assert!(!a.has("square"));
    a.read(read);
    assert!(!a.has("square"));
}

#[test]
fn changed_expiry_or_replacement_in_the_same_second_removes_the_picture() {
    for (field, value) in [("until", json!(1800000310)), ("code_id", json!("other"))] {
        let mut w = Window::default();
        w.connect();
        let mut next = code();
        next[field] = value;
        w.read(next);
        assert!(!w.has("square"));
    }
}

#[test]
fn expired_code_offers_another_and_never_returns() {
    let mut w = Window::default();
    w.connect();
    let mut expired = view("none");
    expired["news"] = json!([{"number":1,"what":"code_expired"}]);
    w.read(expired);
    assert!(!w.has("square"));
    assert!(w.text().contains("expired"));
    w.press("connect", "phone-connect", code());
    assert!(w.has("square"));
    assert!(!w.text().contains("expired"));
}

#[test]
fn settling_then_connected_then_disconnected() {
    let mut w = Window::default();
    w.connect();
    w.read(view("settling"));
    assert!(!w.has("square") && !w.has("connect"));
    let mut v = view("connected");
    v["phone"] = json!("My wallet");
    v["line"] = json!("closed");
    w.read(v);
    assert!(w.text().contains("My wallet") && w.text().contains("closed"));
    w.press("disconnect", "phone-disconnect", view("none"));
    assert!(w.has("connect") && !w.has("disconnect"));
}

#[test]
fn the_wallet_name_fits_the_same_single_line_as_on_the_phone() {
    let mut w = Window::default();
    let mut v = view("connected");
    v["phone"] = json!(format!(
        "A\u{061c}\u{200b}\u{2028}\u{2029}\u{2060}\u{feff}{}x",
        "ü".repeat(79)
    ));
    w.read(v);
    assert!(w
        .text()
        .contains(&format!("\u{2068}A{}\u{2069}", "ü".repeat(79))));
}

#[test]
fn unreadable_offers_disconnect_instead_of_a_new_pairing() {
    let mut w = Window::default();
    w.read(json!({"code":"phone_unreadable"}));
    assert!(w.text().contains("cannot read") && !w.has("connect"));
    w.press("disconnect", "phone-disconnect", view("none"));
    assert!(w.has("connect"));
}

#[test]
fn connection_errors_only_keep_a_payment_warning_when_there_was_a_payment() {
    let mut w = Window::default();
    for error in [
        json!({"error":"walletconnect_internet_off"}),
        json!({"code":"phone_unreadable"}),
    ] {
        w.read(error);
        assert!(w.has("refresh") && !w.has("payment-warning"));
    }
    let mut v = view("connected");
    v["asked"] = json!([{"kind":"payment","state":"waiting","request_id":"buy"}]);
    w.read(v);
    for _ in 0..2 {
        w.read(json!({"code":"phone_line_closed"}));
        assert!(w.has("payment-warning") && !w.has("disconnect"));
    }
    w.read(view("none"));
    w.read(json!({"code":"phone_line_closed"}));
    assert!(!w.has("payment-warning"));
}

#[test]
fn both_lines_taken_calls_for_closing_a_window() {
    let mut w = Window::default();
    w.read(view("none"));
    w.press(
        "connect",
        "phone-connect",
        json!({"code":"phone_no_line_free"}),
    );
    assert!(!w.has("square"));
    assert!(w.text().contains("Close one"));
    w.read(view("connected"));
    assert!(w.has("disconnect"));
}

#[test]
fn late_is_unknown_even_if_the_relay_received_it() {
    let mut w = Window::default();
    let mut v = view("connected");
    v["asked"] = json!([{"kind":"payment","request_id":"buy","state":"late","relay_has_it":true},
        {"kind":"signature","request_id":"sign","state":"answered"},
        {"kind":"link","state":"waiting","request_id":null}]);
    w.read(v);
    let text = w.text();
    for word in [
        "buy",
        "unknown",
        "sign",
        "original window",
        "address",
        "phone",
        "Disconnect",
        "open in Wallet",
    ] {
        assert!(text.contains(word), "{word}: {text}");
    }
    assert!(!text.contains("not paid"));
    w.press(
        "disconnect",
        "phone-disconnect",
        json!({"error":"walletconnect_internet_off"}),
    );
    assert!(w.text().contains("WalletConnect is off.") && w.text().contains("open in Wallet"));
}

#[test]
fn news_is_numbered_once_and_a_late_transaction_is_still_shown() {
    let mut w = Window::default();
    let mut v = view("connected");
    v["news"] = json!([{"number":9,"what":"answer_unclear","request_id":"buy"},
        {"number":10,"what":"no_answer","request_id":"sign"}]);
    w.read(v.clone());
    assert!(w.text().contains("unknown"));
    w.read(v.clone());
    assert!(!w.text().contains("buy"));
    let hash = format!("0x{}", "a".repeat(64));
    v["news"].as_array_mut().unwrap().push(
        json!({"number":11,"what":"paid_not_recorded","request_id":"buy","transaction_hash":hash}),
    );
    w.read(v);
    assert!(w.text().contains(&hash) && w.text().contains("buy"));
    assert!(!w.text().contains("sign"));
}

fn payment(number: u64) -> Value {
    let mut v = view("connected");
    v["news"] = json!([{"number":number, "what":"paid_not_recorded",
        "transaction_hash":format!("0x{number:064x}")}]);
    v
}

#[test]
fn an_open_window_reads_restarted_numbers_even_after_an_empty_view() {
    for empty in [false, true] {
        let mut w = Window::default();
        w.read(payment(5));
        if empty {
            w.read(view("none"));
        }
        let number = if empty { 5 } else { 2 };
        w.read(payment(number));
        assert!(w.text().contains(&format!("0x{number:064x}")));
        w.read(payment(number));
        assert!(!w.has(&format!("news-{number}-hash")));
    }
}

#[test]
fn reused_numbers_with_different_updates_replace_the_old_cards_once() {
    for next in [1, 2] {
        let mut w = Window::default();
        w.read(payment(1));
        w.read(payment(1));
        let mut v = view("connected");
        v["news"] = json!([{"number":1,"what":"no_answer","request_id":"buy"}]);
        if next == 2 {
            v["news"]
                .as_array_mut()
                .unwrap()
                .push(payment(2)["news"][0].clone());
        }
        w.show(
            "phone-state",
            v.clone(),
            Event::of(Happening::ServiceChanged("wallet".into())),
        );
        assert!(w.text().contains("buy") && w.text().contains("unknown"));
        assert!(!w.has("news-1-hash"));
        assert_eq!(w.has("news-2-hash"), next == 2);
        w.read(v);
        assert!(!w.has("updates"));
    }
}

#[test]
fn opening_separates_saved_updates_from_new_ones() {
    let mut w = Window::default();
    let mut v = payment(2);
    v["news"]
        .as_array_mut()
        .unwrap()
        .insert(0, json!({"number":1,"what":"code_expired"}));
    w.show("phone-state", v.clone(), Event::Started(b"{}".to_vec()));
    assert!(w.has("news-2-hash") && w.has("news-1-text"));
    assert!(w.text().contains("History") && !w.has("updates"));
    v["news"]
        .as_array_mut()
        .unwrap()
        .push(json!({"number":3,"what":"connected"}));
    w.show(
        "phone-state",
        v.clone(),
        Event::of(Happening::ServiceChanged("wallet".into())),
    );
    let text = w.text();
    assert!(w.has("updates") && w.has("news-3-text"));
    assert!(text.find("Wallet updates").unwrap() < text.find("History").unwrap());
    assert!(text.find("History").unwrap() < text.find("expired").unwrap());
    w.read(v);
    assert!(!w.has("news-2-hash") && !w.has("news-3-text"));
}

#[test]
fn a_failed_refresh_keeps_the_payment_reference_until_a_valid_refresh() {
    let mut w = Window::default();
    w.read(payment(1));
    let mut home = FakeHome::default();
    play(
        &mut w.app,
        &mut home,
        vec![Event::of(Happening::Pressed("refresh".into()))],
    )
    .unwrap();
    assert!(home.element(0, "news-1-hash").is_some());
    for reply in [
        json!({"code":"phone_line_closed"}),
        json!({"schema":"wrong"}),
    ] {
        w.read(reply);
        assert!(w.text().contains(&format!("0x{:064x}", 1)));
        assert!(w.has("news-1-text") && w.has("refresh"));
    }
    w.read(payment(1));
    assert!(!w.has("news-1-hash"));
}

#[test]
fn polling_and_wallet_changes_read_updates_until_the_grant_ends() {
    let mut w = Window::default();
    w.show("phone-state", payment(5), Event::Started(b"{}".to_vec()));
    assert_eq!(w.app.wakes_in(), Some(2000));
    let mut home = PhoneHome {
        op: "phone-state",
        reply: payment(5),
        held: w.held.clone(),
        ..PhoneHome::default()
    };
    home.kit.set_clock(1999);
    drive(w.app.beat(&mut home)).unwrap();
    assert_eq!(home.params.take(), None);
    home.kit.set_clock(2000);
    drive(w.app.beat(&mut home)).unwrap();
    assert_eq!(home.params.take(), Some(json!({})));
    w.draw();
    assert!(w.has("news-5-hash"));
    w.show(
        "phone-state",
        payment(1),
        Event::of(Happening::ServiceChanged("wallet".into())),
    );
    assert!(w.has("news-1-hash") && !w.has("news-5-hash"));
    play(
        &mut w.app,
        &mut home.kit,
        vec![Event::GrantEnded("wallet".into())],
    )
    .unwrap();
    assert!(home.kit.element(0, "news-1-hash").is_none());
    assert_eq!(w.app.wakes_in(), None);
}

#[test]
fn neither_an_error_nor_a_pairing_string_is_a_picture() {
    for reply in [
        json!({"code":"wc:private"}),
        json!({"stage":"code","picture":"wc:private"}),
        json!({"code":"phone_line_closed","message":"private"}),
    ] {
        let mut w = Window::default();
        w.connect();
        w.read(reply);
        assert!(!w.has("square") && !w.text().contains("private"));
        assert!(w.has("refresh"));
    }
}

#[test]
fn a_successful_view_can_include_a_code_but_only_home_supplies_the_picture() {
    let mut w = Window::default();
    w.read(view("none"));
    let mut v = code();
    v["code"] = json!("wc:private");
    w.press("connect", "phone-connect", v.clone());
    assert!(w.has("square") && !w.text().contains("private"));
    v.as_object_mut().unwrap().remove("picture");
    w.press("connect", "phone-connect", v);
    assert!(!w.has("square") && !w.text().contains("private"));
    assert!(w.text().contains("could not show"));
}

#[test]
fn wallet_selects_but_only_the_person_can_open_homes_review() {
    let mut w = Window::default();
    let start = Event::Started(
        br#"{"request_id":"wallet-request:00112233445566778899aabbccddeeff","amount":"made-up"}"#
            .to_vec(),
    );
    w.show("phone-state", view("connected"), start);
    assert_eq!(w.calls, vec![("phone-state", json!({}))]);
    assert!(
        w.text()
            .contains("wallet-request:00112233445566778899aabbccddeeff")
            && !w.text().contains("made-up")
    );
    w.press("review", "phone-review", json!({"code":"phone_not_asked"}));
    assert_eq!(
        w.calls[1].1,
        json!({"request_id":"wallet-request:00112233445566778899aabbccddeeff"})
    );
    assert!(w.text().contains("has not sent"));
    assert!(w
        .app
        .command(&Event::of(Happening::Pressed("review".into())))
        .is_none());
    w.read(view("connected"));
    assert!(w.has("review") && w.has("selected"));
    w.press("review", "phone-review", view("connected"));
    assert_eq!(w.calls[3], w.calls[1]);
    assert!(!w.has("review"));
}

#[test]
fn after_a_lost_review_reply_refresh_checks_whether_home_already_asked() {
    let mut w = Window::default();
    w.show(
        "phone-state",
        view("connected"),
        Event::Started(br#"{"request_id":"buy"}"#.to_vec()),
    );
    w.press("review", "phone-review", Value::Null);
    assert!(!w.has("review"));
    w.read(view("connected"));
    assert!(w.has("review") && w.text().contains("buy"));
    play(
        &mut w.app,
        &mut FakeHome::default(),
        vec![Event::of(Happening::Pressed("review".into()))],
    )
    .unwrap();
    let mut v = view("connected");
    v["asked"] = json!([{"kind":"payment","state":"waiting","request_id":"buy"}]);
    w.read(v);
    assert!(w.has("ask-0-request") && !w.has("review"));
    w.read(view("connected"));
    assert!(!w.has("review"));
}

#[test]
fn asking_already_has_no_second_press() {
    let mut w = Window::default();
    let mut v = view("connected");
    v["asked"] = json!([{"request_id":"buy","kind":"payment","state":"waiting"}]);
    w.show(
        "phone-state",
        v,
        Event::Started(br#"{"request_id":"buy"}"#.to_vec()),
    );
    assert!(w.text().contains("buy") && !w.has("review"));
}

#[test]
fn link_passes_the_selected_address_to_home() {
    let mut w = Window::default();
    let mut v = view("connected");
    v["accounts"] = json!([{"address":"0xabc","chain_namespace":"eip155:20","can_sign":true},
        {"address":"0xdef","chain_namespace":"eip155:1","can_sign":false}]);
    w.read(v);
    assert!(!w.has("link-1"));
    w.press("link-0", "phone-link", view("connected"));
    assert_eq!(w.calls[1].1, json!({"address":"0xabc","chain_id":20}));
}

#[test]
fn a_press_from_an_older_address_list_cannot_link_the_replacement() {
    let mut w = Window::default();
    let mut v = view("connected");
    v["accounts"] = json!([{"address":"0xabc","chain_namespace":"eip155:20","can_sign":true},
        {"address":"0xdef","chain_namespace":"eip155:1","can_sign":true}]);
    w.read(v.clone());
    assert!(w.has("link-0"));
    v["accounts"].as_array_mut().unwrap().reverse();
    w.show(
        "phone-state",
        v,
        Event::of(Happening::ServiceChanged("wallet".into())),
    );
    let old = Event::of(Happening::Pressed("link-0".into()));
    assert!(w.app.command(&old).is_none());
    let first = w
        .page
        .elements()
        .iter()
        .find(|e| e.id.starts_with("link-"))
        .unwrap()
        .id
        .clone();
    w.press(&first, "phone-link", view("connected"));
    assert_eq!(w.calls[2].1, json!({"address":"0xdef","chain_id":1}));
}

#[test]
fn named_errors_are_distinct_and_cannot_claim_a_payment_result() {
    for (code, word) in [
        ("phone_line_closed", "closed"),
        ("phone_too_many_open", "Too many"),
        ("phone_address_not_allowed", "address"),
        ("phone_kind_not_allowed", "handle"),
        ("phone_connected_already", "already connected"),
        ("phone_not_connected", "disconnected"),
        ("phone_refused", "start this step"),
    ] {
        let mut w = Window::default();
        w.read(json!({"code":code,"message":"not paid"}));
        assert!(
            w.text().contains(word) && !w.text().contains("not paid"),
            "{code}"
        );
        assert!(w.has("refresh"));
    }
}

#[test]
fn duplicated_news_and_old_numbers_do_not_repeat() {
    let mut w = Window::default();
    let mut v = view("connected");
    v["news"] = json!([{"number":4,"what":"declined","request_id":"one"},
        {"number":4,"what":"declined","request_id":"one"},
        {"number":3,"what":"signed","request_id":"older"}]);
    w.read(v.clone());
    assert_eq!(w.text().matches("declined").count(), 1);
    assert!(!w.text().contains("older"));
    w.read(v);
    assert!(!w.text().contains("declined"));
}

#[test]
fn refused_service_keeps_a_way_back_without_assuming_a_connection() {
    let mut home = FakeHome::default();
    let mut app = Program::default();
    play(&mut app, &mut home, vec![Event::Started(b"{}".to_vec())]).unwrap();
    assert!(home.element(0, "refresh").is_some());
    assert!(home.element(0, "connect").is_none());
    assert!(home.element(0, "square").is_none());
    assert_eq!(app.wakes_in(), None);
}

#[test]
fn a_missing_picture_is_not_another_windows_code() {
    let mut w = Window::default();
    w.read(view("none"));
    let mut v = code();
    v["picture"] = json!("wc:private");
    w.press("connect", "phone-connect", v);
    assert!(w.text().contains("could not show") && !w.has("square"));
    assert!(!w.text().contains("private"));
}

#[test]
fn a_hidden_window_drops_its_picture_and_stops_reading() {
    let mut w = Window::default();
    w.connect();
    assert!(w.app.command(&Event::of(Happening::WindowHidden)).is_none());
    w.draw();
    assert!(!w.has("square"));
    assert_eq!(w.app.wakes_in(), None);
    w.show(
        "phone-state",
        view("none"),
        Event::of(Happening::WindowShown(
            elastos_capsule_os::v3::WindowWidth::Compact,
        )),
    );
    assert!(w.app.wakes_in().is_some());
}

#[test]
fn showing_the_same_window_offers_a_new_code_until_replacement() {
    let mut w = Window::default();
    w.connect();
    assert!(w.app.command(&Event::of(Happening::WindowHidden)).is_none());
    let mut v = code();
    v.as_object_mut().unwrap().remove("picture");
    w.show(
        "phone-state",
        v.clone(),
        Event::of(Happening::WindowShown(
            elastos_capsule_os::v3::WindowWidth::Compact,
        )),
    );
    assert!(!w.has("square") && !w.text().contains("another window"));
    w.read(v.clone());
    assert!(w.text().contains("hid this window"));
    assert!(w.has("connect") && w.text().contains("Show new code"));
    assert!(!w.has("square") && !w.text().contains("another window"));
    v["code_id"] = json!("replacement");
    w.read(v);
    assert!(w.text().contains("another window"));
    w.press("connect", "phone-connect", code());
    assert!(w.has("square"));
}

#[test]
fn a_phone_report_is_distinct_from_a_decline_or_an_unknown_result() {
    let mut w = Window::default();
    let mut v = view("none");
    v["news"] = json!([{"number":1,"what":"declined"},
        {"number":2,"what":"paid"},{"number":3,"what":"sent_after_dismissal"},
        {"number":4,"what":"signature_unused"},{"number":5,"what":"not_asked"}]);
    w.read(v);
    for word in [
        "declined",
        "reported that it sent",
        "after you closed",
        "could not use",
        "has not sent",
    ] {
        assert!(w.text().contains(word), "{word}");
    }
}

#[test]
fn an_unanswered_payment_can_still_be_open_after_disconnect() {
    let mut w = Window::default();
    let mut v = view("connected");
    v["asked"] = json!([{"kind":"payment","state":"waiting","request_id":"pay"}]);
    w.read(v);
    let mut ended = view("none");
    ended["news"] = json!([{"what":"no_answer","number":1,"request_id":"pay"},{"what":"disconnected","number":2}]);
    w.press("disconnect", "phone-disconnect", ended);
    assert!(w.text().contains("open in Wallet") && w.text().contains("unknown"));
    assert!(!w.text().contains("has not sent") && !w.text().contains("declined"));
}

#[test]
fn the_phone_can_end_or_decline_a_connection_and_linking_has_its_own_outcome() {
    for (what, words) in [
        ("connection_declined", "declined the connection"),
        ("nothing_allowed", "no usable addresses"),
        ("connection_failed", "connection failed"),
        ("connection_expired", "connection expired"),
        ("disconnected_by_phone", "ended the connection"),
        ("linked", "added the address"),
        ("link_failed", "could not add"),
        ("link_declined", "declined the address"),
        ("signed", "received the signature"),
    ] {
        let mut w = Window::default();
        let mut v = view("none");
        v["news"] = json!([{"what":what,"number":1}]);
        w.read(v);
        assert!(w.text().contains(words), "{what}");
    }
}

#[test]
fn a_full_list_still_shows_the_last_request_and_the_last_transaction() {
    let mut v = view("connected");
    v["accounts"] = json!(vec![
        json!({"address":format!("0x{}", "a".repeat(40)),
        "chain_namespace":"eip155:20","can_sign":true});
        256
    ]);
    v["asked"] = json!((0..32)
        .map(|i| json!({"request_id": format!("wallet-request:{i:032x}"),
        "kind":"signature","state":"waiting"}))
        .collect::<Vec<_>>());
    v["news"] = json!((1..=16)
        .map(|i| json!({"number":i, "what":"paid",
        "transaction_hash":format!("0x{i:064x}")}))
        .collect::<Vec<_>>());
    let mut w = Window::default();
    w.read(v);
    assert!(w.has("link-255") && w.has("ask-31-request") && w.has("news-16-hash"));
}

fn off(permission: &str) -> Value {
    json!({"error": "walletconnect_internet_off", "permission": permission})
}

fn shown() -> Event {
    Event::of(Happening::WindowShown(
        elastos_capsule_os::v3::WindowWidth::Compact,
    ))
}

fn start() -> Event {
    Event::Started(br#"{"start":"1"}"#.to_vec())
}

#[test]
fn connect_asks_home_for_the_permission_and_goes_on() {
    let mut w = Window::default();
    w.read(off("ask"));
    assert!(w.text().contains("WalletConnect is off.") && w.has("connect"));
    let press = || Event::of(Happening::Pressed("connect".into()));
    let no = Err(Refused::denied("no"));
    w.steps(
        press(),
        vec![("phone-permission", no), ("phone-state", Ok(off("ask")))],
    );
    assert!(w.text().contains("WalletConnect is off.") && w.has("connect"));
    w.steps(
        press(),
        vec![
            ("phone-permission", Ok(view("none"))),
            ("phone-connect", Ok(code())),
        ],
    );
    assert!(w.has("square"));
    w.read(off("ask"));
    w.steps(press(), vec![("phone-permission", Ok(view("connected")))]);
    assert!(w.has("disconnect"));
}

#[test]
fn only_an_admin_is_offered_the_permission() {
    let mut w = Window::default();
    for (permission, said) in [
        ("admin", "An admin of this Home"),
        ("cleanup", "previous WalletConnect session"),
    ] {
        w.read(off(permission));
        assert!(w.text().contains(said) && !w.has("connect"));
        let press = Event::of(Happening::Pressed("connect".into()));
        assert!(w.app.command(&press).is_none());
    }
    w.read(json!({"code": "phone_line_closed", "permission": "ask"}));
    assert!(!w.has("connect"));
    w.read(json!({"error": "walletconnect_update_finishing"}));
    assert!(w.text().contains("when the update finishes") && !w.has("connect"));
}

#[test]
fn connect_in_wallet_begins_once_the_window_is_shown() {
    let mut w = Window::default();
    w.show("phone-state", off("ask"), start());
    w.steps(
        shown(),
        vec![
            ("phone-state", Ok(off("ask"))),
            ("phone-permission", Ok(view("none"))),
            ("phone-connect", Ok(code())),
        ],
    );
    assert!(w.has("square"));
    w.show("phone-state", view("none"), shown());
    w.steps(
        start(),
        vec![
            ("phone-state", Ok(view("none"))),
            ("phone-connect", Ok(code())),
        ],
    );
    assert!(w.has("square"));
    for standing in [view("connected"), off("admin")] {
        w.show("phone-state", standing, start());
    }
    let other = Event::Started(br#"{"start":"1","more":"1"}"#.to_vec());
    w.show("phone-state", view("none"), other);
}

#[test]
fn a_hidden_window_forgets_the_press_in_wallet() {
    let mut w = Window::default();
    w.show("phone-state", view("none"), start());
    assert!(w.app.command(&Event::of(Happening::WindowHidden)).is_none());
    w.show("phone-state", view("none"), shown());
    assert!(w.has("connect"));
}

#[test]
fn the_run_asks_once_for_each_right_and_again_after_a_refusal() {
    let right = |action: &str| ("elastos://home/wallet".to_owned(), action.to_owned());
    let mut w = Window::default();
    let mut home = PhoneHome {
        op: "phone-state",
        reply: view("none"),
        held: w.held.clone(),
        ..PhoneHome::default()
    };
    home.kit.deny();
    let start = Event::Started(b"{}".to_vec());
    drive(run(&mut w.app, &mut home, &mut Script::new(vec![start]))).unwrap();
    w.draw();
    // Home said no, so nothing was asked of its service.
    assert_eq!(home.params.take(), None);
    assert!(w.held.borrow().is_empty() && w.has("refresh"));
    w.read(view("none"));
    assert_eq!(*w.held.borrow(), [right("read")]);
    w.press("connect", "phone-connect", code());
    w.read(code());
    assert_eq!(*w.held.borrow(), [right("read"), right("write")]);
    // Home took it back, and a call is refused before the news of that is here.
    w.held.borrow_mut().clear();
    let start = Event::Started(b"{}".to_vec());
    drive(run(&mut w.app, &mut home, &mut Script::new(vec![start]))).unwrap();
    assert!(w.held.borrow().is_empty());
    w.read(view("none"));
    assert_eq!(*w.held.borrow(), [right("read")]);
    // A window that nobody sees stays so when the right ends.
    let hidden = Event::of(Happening::WindowHidden);
    let ended = Event::GrantEnded("wallet".into());
    play(&mut w.app, &mut FakeHome::default(), vec![hidden, ended]).unwrap();
    assert!(w.app.hidden);
}
