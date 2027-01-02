//! Wallet against a Home that answers from memory. Every screen that comes up
//! here is checked with the rules that Home itself applies.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use elastos_frame_rules::v3::{
    check_part, check_picture_bytes, check_screen, Body, Element, Ending, Event, FormValue,
    Happening, Moment, MomentLook, Refused, RowsPart, Value as Filled, Why, WindowWidth,
    MAX_ANSWER,
};
use serde_json::{json, Value};

use crate::app::{Home, Look, Prepared, Problem, Sheet, Tab, Wallet};
use crate::lists::List;
use crate::text::{BASE, BITCOIN, ESC};

const EVM: &str = "0x1111111111111111111111111111111111111111";
const OTHER: &str = "0x2222222222222222222222222222222222222222";
const OTHER_BITCOIN: &str = "bc1q9vza2e8x573nczrlzms0wvx3gsqjx7vavgkx0l";
const HASH: &str = "0xabababababababababababababababababababababababababababababababab";

fn now<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("the memory Home answers at once"),
    }
}

fn built_in(id: &str, chain: &str, address: &str) -> Value {
    json!({
        "account_id": id, "chain_namespace": chain, "address": address, "signing_available": true,
        "proof_type": if chain == BITCOIN { "managed_btc_p2wpkh" } else { "managed_evm" },
        "linked_at": 1,
    })
}

fn linked(id: &str, chain: &str, address: &str, connector: &str, name: &str) -> Value {
    json!({
        "account_id": id, "chain_namespace": chain, "address": address, "proof_type": "siwe",
        "connector_id": connector, "wallet_display_name": name, "linked_at": 1,
    })
}

fn payment_review() -> Value {
    json!({"parts": [
        {"heading": "Payment"},
        {"facts": [{"label": "To", "value": OTHER}, {"label": "Amount", "value": "0.5 ELA"},
            {"label": "Highest fee", "value": "0.000021 ELA"}]},
    ]})
}

fn asked(id: &str, intent: &str) -> Value {
    json!({
        "request_id": id, "status": "pending", "intent": intent, "capsule_id": "browser",
        "requesting_app_name": "Browser", "requesting_origin": "https://shop.example",
        "reason": "The site asks", "address": EVM, "chain_namespace": ESC,
        "proof_type": "managed_evm", "created_at": 1_700_000_000u64, "expires_at": 1_700_000_300u64,
    })
}

#[derive(Default)]
struct FakeHome {
    accounts: Vec<Value>,
    defaults: Vec<Value>,
    sign_in: Vec<Value>,
    requests: Vec<Value>,
    /// What `request` adds to a request of the list.
    details: HashMap<String, Value>,
    /// Operations that are refused, and with what.
    refuses: BTreeMap<String, Refused>,
    /// Whole answers that stand in for the usual ones.
    answers: BTreeMap<String, Value>,
    calls: Vec<(String, Value)>,
    tasks: BTreeMap<u64, (String, Value)>,
    results: BTreeMap<u64, Value>,
    last: u64,
    parts: Vec<RowsPart>,
    pictures: Vec<(String, Vec<u8>)>,
    opened: Vec<(Option<u64>, String, Value)>,
    copied: Vec<(Option<u64>, String)>,
    badge: u32,
    clock: u64,
    /// Operations whose answer waits until the test gives it.
    slow: BTreeSet<&'static str>,
    /// Home takes no press any more.
    old_press: bool,
    refuse_second_rename: bool,
}

/// The addresses that this Home puts into one answer.
const IN_ONE_ANSWER: usize = 1_000;

impl FakeHome {
    /// The wallet as Home tells it: a part of the addresses, and whether others
    /// follow.
    fn wallet(&self, params: &Value) -> Result<Value, Refused> {
        let from = match params.get("after") {
            None => 0,
            Some(after) => {
                let at = |it: &Value| it["account_id"] == *after;
                let gone = || Refused::not_found("This address is not in your Wallet any more.");
                1 + self.accounts.iter().position(at).ok_or_else(gone)?
            }
        };
        let left = &self.accounts[from..];
        Ok(json!({
            "ready": true, "accounts": &left[..left.len().min(IN_ONE_ANSWER)],
            "more": left.len() > IN_ONE_ANSWER, "default_accounts": self.defaults,
            "sign_in": self.sign_in, "sign_in_ready": true,
            "connections": {"metamask": true, "unisat": true, "walletconnect": true},
            "view": {"hidden": false, "currency": "usd"},
        }))
    }

    fn waits(request: &Value) -> bool {
        request["status"] == "pending"
    }

    fn said(&self, operation: &str) -> Vec<&Value> {
        self.calls
            .iter()
            .filter(|(name, _)| name == operation)
            .map(|(_, params)| params)
            .collect()
    }

    fn task(&self, operation: &str) -> Option<u64> {
        self.tasks
            .iter()
            .find(|(_, (name, _))| name == operation)
            .map(|(id, _)| *id)
    }
}

impl Home for FakeHome {
    /// No answer is longer than the one that Home itself lets through.
    async fn ask(&mut self, operation: &str, params: Value) -> Result<Value, Refused> {
        self.calls.push((operation.into(), params.clone()));
        let answer = self.answer(operation, params)?;
        if answer.to_string().len() > MAX_ANSWER {
            return Err(Refused::invalid("the answer is over its size limit"));
        }
        Ok(answer)
    }

    async fn start(&mut self, operation: &str, params: Value) -> Result<u64, Refused> {
        self.calls.push((operation.into(), params.clone()));
        if let Some(why) = self.refuses.get(operation) {
            return Err(why.clone());
        }
        assert!(self.tasks.len() < 8, "at most eight tasks at once");
        self.last += 1;
        self.tasks.insert(self.last, (operation.into(), params));
        Ok(self.last)
    }

    async fn brought(&mut self, task: u64) -> Result<Value, Refused> {
        self.results
            .remove(&task)
            .ok_or_else(|| Refused::not_found("no such task"))
    }

    async fn put_rows(&mut self, part: RowsPart) -> Result<(), Refused> {
        check_part(&part).unwrap_or_else(|why| panic!("{}: {why}", part.id));
        self.parts.push(part);
        Ok(())
    }

    async fn put_picture(&mut self, name: &str, png: Vec<u8>) -> Result<(), Refused> {
        check_picture_bytes("image/png", &png).expect("a picture that Home shows");
        self.pictures.push((name.into(), png));
        Ok(())
    }

    async fn copy(&mut self, press: Option<u64>, text: &str) -> Result<(), Refused> {
        self.copied.push((press, text.into()));
        Ok(())
    }

    async fn open_app(
        &mut self,
        press: Option<u64>,
        app: &str,
        start: Value,
    ) -> Result<(), Refused> {
        if self.old_press {
            return Err(Refused::denied("This needs a press of the person."));
        }
        self.opened.push((press, app.into(), start));
        Ok(())
    }

    async fn badge(&mut self, count: u32) -> Result<(), Refused> {
        self.badge = count;
        Ok(())
    }

    fn now_ms(&self) -> u64 {
        self.clock
    }
}

impl FakeHome {
    fn answer(&mut self, operation: &str, params: Value) -> Result<Value, Refused> {
        if let Some(why) = self.refuses.get(operation) {
            return Err(why.clone());
        }
        if let Some(answer) = self.answers.get(operation) {
            return Ok(answer.clone());
        }
        Ok(match operation {
            "read" => self.wallet(&params)?,
            "requests" => {
                let from = params["from"].as_u64().unwrap_or(0) as usize;
                let max = params["max"].as_u64().unwrap_or(200) as usize;
                assert!(max <= 200, "a part has at most 200 requests");
                let waiting: Vec<&Value> =
                    self.requests.iter().filter(|it| Self::waits(it)).collect();
                let part: Vec<&Value> = self.requests.iter().skip(from).take(max).collect();
                json!({"ready": true, "total": self.requests.len(), "waiting": waiting, "requests": part})
            }
            "request" => {
                let id = params["id"].as_str().unwrap_or_default();
                let found = self.requests.iter().find(|it| it["request_id"] == id);
                let mut found = found.cloned().ok_or_else(|| Refused::not_found("gone"))?;
                if let Some(more) = self.details.get(id).and_then(Value::as_object) {
                    found.as_object_mut().unwrap().extend(more.clone());
                }
                json!({"request": found})
            }
            "receive" => {
                json!({"address": self.address(&params), "code": vec!["01".repeat(11)[..21].to_string(); 21]})
            }
            "access" => json!({
                "needs": [
                    {"host": "chain.example", "purpose": "balances", "network": "esc-mainnet"},
                    {"host": "other.example", "purpose": "balances", "network": "btc-mainnet"},
                    {"host": "prices.example", "purpose": "prices"},
                ],
                "can_allow": true,
            }),
            "reject" => {
                self.settle(&params, "rejected");
                json!({"outcome": "rejected"})
            }
            "check-activity" if params["id"].is_string() => json!({"number_used": false}),
            "rename" if self.refuse_second_rename && self.said("rename").len() > 1 => {
                return Err(Refused::unavailable("Home is busy."));
            }
            "check-activity" | "view" | "create" | "rename" | "default" => json!({}),
            other => panic!("{other} is a task or unknown"),
        })
    }

    fn address(&self, params: &Value) -> Value {
        let account = self
            .accounts
            .iter()
            .find(|it| it["account_id"] == params["id"]);
        account.map_or(Value::Null, |it| it["address"].clone())
    }

    fn settle(&mut self, params: &Value, status: &str) {
        for request in &mut self.requests {
            if request["request_id"] == params["id"] {
                request["status"] = json!(status);
            }
        }
    }
}

/// A person at the window: presses, reads and waits.
struct Person {
    wallet: Wallet,
    home: FakeHome,
    press: u64,
}

fn words(elements: &[Element]) -> String {
    elements
        .iter()
        .map(|element| format!("{:?}\n", element.body))
        .collect()
}

/// What a person reads must not hold these.
fn no_forbidden_words(text: &str) {
    let lower = text.to_lowercase();
    for word in [
        "internet",
        "network",
        "carrier",
        "capsule",
        "provider",
        "namespace",
    ] {
        assert!(!lower.contains(word), "a person reads {word:?} in {text}");
    }
    let bare = |ch: char| !ch.is_ascii_alphanumeric();
    assert!(
        !text.split(bare).any(|word| word == "DID"),
        "a person reads DID in {text}"
    );
}

impl Person {
    /// Somebody looks at the window.
    fn at(home: FakeHome) -> Self {
        let mut person = Self::unseen(home);
        person.event(Happening::WindowShown(WindowWidth::Medium));
        person
    }

    /// Home has loaded Wallet, and nobody looks at it yet.
    fn unseen(home: FakeHome) -> Self {
        let mut person = Self {
            wallet: Wallet::default(),
            home,
            press: 0,
        };
        person.screen();
        person.start(json!({}));
        person
    }

    fn start(&mut self, start: Value) {
        now(self.wallet.on_message(start, &mut self.home));
        self.screen();
    }

    /// The screen of now, as Home would take it.
    fn screen(&mut self) -> Vec<Element> {
        now(self.wallet.put_changed(&mut self.home));
        let screen = self.wallet.screen();
        check_screen(&screen).unwrap_or_else(|why| panic!("Home refuses this screen: {why}"));
        no_forbidden_words(&words(&screen));
        screen
    }

    fn reads(&mut self, text: &str) -> bool {
        words(&self.screen()).contains(text)
    }

    #[track_caller]
    fn must_read(&mut self, text: &str) {
        let screen = words(&self.screen());
        assert!(screen.contains(text), "nobody reads {text:?} in\n{screen}");
    }

    fn event(&mut self, what: Happening) {
        self.press += 1;
        let event = Event {
            window: 0,
            press: Some(self.press),
            what,
        };
        now(self.wallet.on_event(event, &mut self.home));
        self.screen();
        self.quick();
    }

    /// What Home answers at once, also when Wallet asked for it as a task.
    fn quick(&mut self) {
        for operation in ["create", "receive", "check-activity", "reject"] {
            let Some(task) = self.home.task(operation) else {
                continue;
            };
            if self.home.slow.contains(operation) {
                continue;
            }
            let (_, params) = self.home.tasks[&task].clone();
            let answer = self.home.answer(operation, params);
            self.finish(operation, answer);
        }
    }

    /// Only a button that is there, and that works now, can be pressed.
    #[track_caller]
    fn press(&mut self, id: &str) {
        let screen = self.screen();
        let button = screen.iter().find(|element| element.id == id);
        match button.map(|element| &element.body) {
            Some(Body::Button(button)) => assert!(button.enabled, "{id} does not work now"),
            _ => panic!("there is no button {id} in\n{}", words(&screen)),
        }
        self.event(Happening::Pressed(id.into()));
    }

    fn can_press(&mut self, id: &str) -> bool {
        self.screen()
            .iter()
            .any(|it| it.id == id && matches!(&it.body, Body::Button(button) if button.enabled))
    }

    #[track_caller]
    fn write(&mut self, id: &str, text: &str) {
        assert!(
            self.screen().iter().any(|element| element.id == id),
            "there is no field {id}"
        );
        self.event(Happening::Typed(id.into(), text.into()));
    }

    /// The one way on of the page in front: the button of its form, which
    /// Enter presses too, or the one of the dialog.
    #[track_caller]
    fn confirm(&mut self) {
        let screen = self.screen();
        let form = screen.iter().find_map(|element| match &element.body {
            Body::Form(form) => Some((element.id.clone(), form.enabled)),
            _ => None,
        });
        if let Some((id, enabled)) = form {
            assert!(enabled, "the form cannot be sent now");
            let fields = screen.iter().filter_map(|element| match &element.body {
                Body::Field(field) => Some(FormValue {
                    id: element.id.clone(),
                    value: Filled::Text(field.value.clone()),
                }),
                _ => None,
            });
            return self.event(Happening::FormSent(id, fields.collect()));
        }
        let dialog = screen
            .iter()
            .find(|element| matches!(element.body, Body::Dialog(_)));
        let id = dialog.expect("a dialog").id.clone();
        self.event(Happening::Confirmed(id));
    }

    fn menu(&mut self, key: &str, item: &str) {
        self.event(Happening::RowPressed(
            "addresses".into(),
            key.into(),
            item.into(),
        ));
    }

    #[track_caller]
    fn finish(&mut self, operation: &str, ending: Result<Value, Refused>) {
        let task = self
            .home
            .task(operation)
            .unwrap_or_else(|| panic!("{operation} does not run"));
        self.home.tasks.remove(&task);
        let ending = match ending {
            Ok(result) => {
                self.home.results.insert(task, result);
                Ending::Done(1)
            }
            Err(why) => Ending::Failed(why),
        };
        self.event(Happening::Ended(task, ending));
    }

    /// Answers all balance calls and the prices.
    fn worth(&mut self, of: impl Fn(&str, &str) -> Value) {
        while let Some(task) = self.home.task("balances") {
            let wanted = self.home.tasks[&task].1["of"].as_array().unwrap().clone();
            let rows: Vec<Value> = wanted
                .iter()
                .map(|it| {
                    let mut row = it.clone();
                    let state = of(
                        it["chain_namespace"].as_str().unwrap(),
                        it["address"].as_str().unwrap(),
                    );
                    row.as_object_mut()
                        .unwrap()
                        .extend(state.as_object().unwrap().clone());
                    row
                })
                .collect();
            self.finish("balances", Ok(json!({"balances": rows})));
        }
        if self.home.task("prices").is_some() {
            self.finish("prices", Ok(json!({
                "stale": false, "unavailable": false,
                "prices": {"ELA": {"usd": 2.0, "change24h": 10.0}, "ETH": {"usd": 4000.0}, "BTC": {"usd": 100000.0}},
            })));
        }
    }

    fn rows(&mut self, list: List, first: u32, count: u32) -> Vec<String> {
        self.home.parts.clear();
        let version = self.wallet.lists.version(list);
        self.event(Happening::RowsWanted(
            list.id().into(),
            version,
            first,
            count,
        ));
        let parts = std::mem::take(&mut self.home.parts);
        parts
            .iter()
            .filter(|part| part.id == list.id())
            .flat_map(|part| &part.rows)
            .map(|row| {
                let text = row
                    .cells
                    .iter()
                    .map(|cell| {
                        cell.iter()
                            .map(|span| span.text.as_str())
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join(" | ");
                no_forbidden_words(&text);
                text
            })
            .collect()
    }
}

fn known(units: &str) -> Value {
    json!({"state": "known", "units": units})
}

fn one_wallet() -> FakeHome {
    FakeHome {
        accounts: vec![
            built_in("a", ESC, EVM),
            built_in("b", BITCOIN, "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq"),
        ],
        ..FakeHome::default()
    }
}

/// One ELA on the smart chain, nothing elsewhere.
fn one_ela(chain: &str, _: &str) -> Value {
    known(if chain == ESC {
        "1000000000000000000"
    } else {
        "0"
    })
}

const KEY: &str = "built-in:eip155:0x1111111111111111111111111111111111111111";

#[test]
fn an_empty_home_offers_a_first_address() {
    let mut person = Person::at(FakeHome::default());
    person.must_read("You have no wallet yet.");
    assert!(
        person.can_press("create") && person.can_press("connect") && person.can_press("import")
    );
    assert!(!person.can_press("send") && !person.can_press("receive"));
    assert!(
        person.home.task("balances").is_none(),
        "there is nothing to ask a chain for"
    );
    person.press("connect");
    assert_eq!(person.wallet.tab, Tab::Signers);
    person.must_read("Connect with UniSat");
    // A wallet of the browser is Home's own step; WalletConnect has a page.
    person.press("connect.metamask");
    assert_eq!(
        person.home.said("connect"),
        [&json!({"wallet": "metamask"})]
    );
    assert!(
        !person.can_press("connect.unisat"),
        "one question at a time"
    );
    person.finish(
        "connect",
        Err(Refused::denied("You said no. Nothing was changed.")),
    );
    person.must_read("You said no. Nothing was changed.");
    person.press("connect.unisat");
    person.finish("connect", Ok(json!({})));
    person.must_read("Your wallet is connected.");
    person.press("connect.walletconnect");
    assert_eq!(person.home.opened.pop().unwrap().1, "wallet-walletconnect");
    // Nobody is sent anywhere without a press.
    person.press("accounts");
    let (press, app, start) = person.home.opened.pop().unwrap();
    assert!(press.is_some());
    assert_eq!(
        (app.as_str(), start),
        ("system", json!({"settings": "account"}))
    );
}

#[test]
fn a_home_that_does_not_answer_is_not_an_empty_one() {
    let mut home = one_wallet();
    home.refuses
        .insert("read".into(), Refused::unavailable("Home is locked."));
    let mut person = Person::at(home);
    person.must_read("Home is locked.");
    assert!(!person.reads("You have no wallet yet."));
    person.home.refuses.clear();
    person.press("refresh");
    person.must_read("ELA Wallet");
    // Later the wallet part does not answer: what was read stays.
    person.home.answers.insert(
        "read".into(),
        json!({"ready": false, "note": "Unlock Home first."}),
    );
    person.event(Happening::ServiceChanged("wallet".into()));
    person.must_read("Unlock Home first.");
    person.must_read("ELA Wallet");
    person
        .home
        .answers
        .insert("read".into(), json!("something else"));
    person.event(Happening::ServiceChanged("wallet".into()));
    person.must_read("Home gave an answer that Wallet cannot read.");
}

#[test]
fn balances_are_known_unknown_or_refused_and_never_wrong() {
    let mut person = Person::at(one_wallet());
    person.must_read("Loading balances");
    person.worth(one_ela);
    assert_eq!(person.wallet.total(), "$2.00");
    person.must_read("+10.00% · 24h");
    assert_eq!(
        person.rows(List::Addresses, 0, 10),
        [
            "ELA Wallet | 0x1111…1111 (EVM) | $2.00",
            "Savings | bc1qar…5mdq (Bitcoin) | $0.00",
        ]
    );
    // One chain does not answer any more: its last balance is not kept as the truth.
    person.event(Happening::ServiceChanged("wallet".into()));
    person.worth(|chain, _| {
        if chain == ESC {
            known("1000000000000000000")
        } else {
            json!({"state": "unknown"})
        }
    });
    person.must_read("Some balances could not be checked. The total is incomplete.");
    assert_eq!(
        person.rows(List::Addresses, 1, 1),
        ["Savings | bc1qar…5mdq (Bitcoin) | —"]
    );
    // The person hides them.
    person.press("hide");
    assert_eq!(person.wallet.total(), "••••••");
    assert_eq!(
        person.rows(List::Addresses, 0, 1),
        ["ELA Wallet | 0x1111…1111 (EVM) | ••••••"]
    );
    assert!(!person.reads("% · 24h"));
    assert_eq!(person.home.said("view").last().unwrap()["hidden"], true);
    person.event(Happening::Toggled("hidden".into(), false));
    person.event(Happening::Chosen("currency".into(), vec!["ela".into()]));
    assert_eq!(person.wallet.total(), "1 ELA");
    assert_eq!(
        **person.home.said("view").last().unwrap(),
        json!({"currency": "ela"}),
        "only what the person just changed"
    );
}

#[test]
fn an_owner_is_asked_only_for_what_this_person_needs() {
    let mut home = FakeHome {
        accounts: vec![built_in("a", ESC, EVM)],
        ..FakeHome::default()
    };
    home.refuses
        .insert("prices".into(), Refused::unavailable("no prices"));
    let mut person = Person::at(home);
    person.worth(|_, _| json!({"state": "refused"}));
    person.must_read("Wallet needs your permission to check balances at chain.example, and to show prices from prices.example.");
    assert!(!person.reads("other.example"), "nobody uses Bitcoin here");
    person.press("allow");
    assert_eq!(
        person.home.said("allow-access"),
        [&json!({"hosts": ["chain.example", "prices.example"]})]
    );
    assert!(!person.can_press("allow"), "one question at a time");
    person.finish("allow-access", Err(Refused::denied("The person said no.")));
    person.must_read("The person said no.");
    person.press("allow");
    person.home.refuses.clear();
    person.finish("allow-access", Ok(json!({})));
    person.worth(one_ela);
    assert!(person.wallet.access().is_none());
    // Somebody who may not allow it gets no button.
    person.home.answers.insert("access".into(), json!({
        "needs": [{"host": "chain.example", "purpose": "balances", "network": "esc-mainnet"}], "can_allow": false}));
    person.event(Happening::ServiceChanged("wallet".into()));
    person.worth(|_, _| json!({"state": "refused"}));
    person.must_read("An owner of this Home can allow it in Wallet.");
    assert!(!person.can_press("allow"));
}

fn at_the_payment() -> Person {
    let mut person = Person::at(one_wallet());
    person.worth(one_ela);
    // One coin is no choice.
    person.press("send");
    person.write("send.amount", " 0.5 ");
    person.write("send.to", OTHER);
    person.confirm();
    let prepared = json!({"address": EVM, "review": payment_review(), "review_hash": HASH});
    assert_eq!(
        person.home.said("prepare"),
        [&json!(
        {"id": "a", "chain_namespace": ESC, "to": OTHER, "amount": "0.5"})]
    );
    person.must_read("Preparing the payment.");
    assert!(
        !person.can_press("pay"),
        "nothing can be signed before it is shown"
    );
    person.finish("prepare", Ok(prepared));
    person
}

/// The payment changed between the look and the press. Nothing goes, and the
/// person hears why.
#[test]
fn a_press_that_came_too_late_does_nothing_and_says_so() {
    let mut person = at_the_payment();
    let calls = person.home.calls.len();
    let late = |what| Event {
        window: 0,
        press: Some(1),
        what,
    };
    person
        .wallet
        .late(&late(Happening::Typed("send.to".into(), OTHER.into())));
    assert!(!person.reads("This changed just now"));
    person.wallet.late(&late(Happening::Pressed("pay".into())));
    person.must_read("This changed just now, and nothing was done.");
    assert_eq!(person.home.calls.len(), calls);
    assert!(person.can_press("pay"), "the person can decide again");
}

#[test]
fn a_payment_is_signed_as_it_was_shown() {
    let mut person = at_the_payment();
    for text in ["Highest fee", "0.000021 ELA", OTHER, "0.5 ELA"] {
        person.must_read(text);
    }
    person.press("pay");
    assert_eq!(
        person.home.said("send"),
        [&json!(
        {"id": "a", "chain_namespace": ESC, "to": OTHER, "amount": "0.5", "review_hash": HASH})]
    );
    assert!(!person.can_press("pay") && !person.can_press("back"));
    person.finish(
        "send",
        Ok(json!({"state": "sent", "transaction_hash": HASH})),
    );
    person.must_read("Transaction sent: 0xabab…abab");
    assert!(person.wallet.look.is_none());
    // The balances are read again without a press.
    let reads = person.home.said("read").len();
    assert_eq!(person.wallet.wait_ms(0), 2_500);
    person.home.clock = 2_500;
    now(person.wallet.on_time(&mut person.home));
    assert_eq!(person.home.said("read").len(), reads + 1);
    assert_eq!(person.wallet.wait_ms(2_500), 4_500);
}

fn completed_request(id: &str, intent: &str, hash: &str) -> Value {
    let mut row = asked(id, intent);
    row["status"] = json!("completed");
    row["transaction_hash"] = json!(hash);
    row
}

#[test]
fn pending_payment_checks_the_first_activity_read() {
    for hash in [HASH, ""] {
        let mut person = at_the_payment();
        person.press("pay");
        person.home.requests = vec![completed_request("transfer", "transaction_intent", hash)];
        person.finish(
            "send",
            Ok(json!({"state": "pending", "transaction_hash": hash})),
        );
        assert_eq!(person.reads("Transaction sent"), !hash.is_empty());
        assert_eq!(person.reads("Transaction pending"), hash.is_empty());
    }
}

#[test]
fn pending_payment_follows_its_own_activity_record() {
    let mut person = at_the_payment();
    person.press("pay");
    person.home.requests = vec![
        completed_request("other", "transaction_intent", "0xother"),
        completed_request("message", "browser_personal_sign", HASH),
    ];
    person.finish(
        "send",
        Ok(json!({"state": "pending", "transaction_hash": HASH})),
    );
    person.must_read("Transaction pending");
    person.must_read(HASH);
    assert!(!person.reads("Transaction sent") && !person.reads("0.5 ELA went"));
    let mut transfer = asked("transfer", "transaction_intent");
    transfer["transaction_hash"] = json!(HASH);
    transfer["status"] = json!("approved");
    person.home.requests.insert(0, transfer);
    person.event(Happening::ServiceChanged("wallet".into()));
    person.must_read("Transaction pending");
    person.home.requests[0]["status"] = json!("completed");
    person.home.clock = 2_500;
    now(person.wallet.on_time(&mut person.home));
    person.must_read("Transaction sent");
    assert!(!person.reads("Transaction pending"));
    assert_eq!(person.home.said("send").len(), 1);
}

#[test]
fn a_payment_without_an_answer_is_never_called_unsent() {
    for ending in [
        Ok(json!({"state": "unknown", "transaction_hash": HASH})),
        Ok(json!({})),
        Err(Refused::new(Why::Timeout, "no answer")),
        Err(Refused::new(Why::Internal, "broken")),
    ] {
        let whole = ending
            .as_ref()
            .is_ok_and(|answer| answer["transaction_hash"] == HASH);
        let mut person = at_the_payment();
        person.press("pay");
        person.finish("send", ending);
        person.must_read("This payment may have been sent. Check Activity before you send again.");
        assert_eq!(person.reads(HASH), whole);
        assert!(!person.can_press("pay") && !person.reads("Nothing was sent"));
        person.press("activity");
        assert_eq!(person.home.said("check-activity").len(), 1);
        assert_eq!(person.wallet.tab, Tab::Activity);
        assert_eq!(person.wallet.sheet, Sheet::None);
    }
}

#[test]
fn a_payment_that_home_refused_says_so() {
    for why in [Why::Denied, Why::Invalid, Why::Unavailable, Why::NotFound] {
        let mut person = at_the_payment();
        person.press("pay");
        person.finish("send", Err(Refused::new(why, "The person said no.")));
        person.must_read("Nothing was sent. The person said no.");
        assert!(person.can_press("pay"), "the person can decide again");
    }
    // Another payment stands ready by then: this one is read again first.
    let mut person = at_the_payment();
    person.press("pay");
    person.finish(
        "send",
        Err(Refused::conflict(
            "This payment is not the one Wallet showed.",
        )),
    );
    person.must_read("This payment is not the one Wallet showed.");
    assert!(!person.can_press("pay"));
    person.press("back");
    assert!(
        matches!(&person.wallet.sheet, Sheet::SendForm { to, amount, .. } if to == OTHER && amount == "0.5")
    );
}

#[test]
fn a_late_or_strange_preparation_shows_nothing_to_sign() {
    let mut person = at_the_payment();
    person.press("back");
    person.confirm();
    person.press("back");
    // The person went back meanwhile: the answer opens nothing.
    person.finish(
        "prepare",
        Ok(json!({"address": EVM, "review": payment_review(), "review_hash": HASH})),
    );
    assert!(person.wallet.look.is_none());
    for (address, review, hash) in [
        (OTHER, payment_review(), HASH),
        (EVM, json!({"parts": []}), HASH),
        (EVM, payment_review(), ""),
        (EVM, json!({"parts": [{"long": "a\u{7}b"}]}), HASH),
        (
            EVM,
            json!({"parts": [{"facts": vec![json!({"label": "a", "value": "b"}); 2_000]}]}),
            HASH,
        ),
        (
            EVM,
            json!({"parts": [{"long": "a".repeat(500 * 1024)}]}),
            HASH,
        ),
        (EVM, json!({"parts": [{"something": "new"}]}), HASH),
    ] {
        person.confirm();
        person.finish(
            "prepare",
            Ok(json!({"address": address, "review": review, "review_hash": hash})),
        );
        assert!(
            matches!(
                person.wallet.look,
                Some(Look::Paying(_, Prepared::Failed(_)))
            ),
            "{address} {hash}"
        );
        assert!(!person.can_press("pay"));
        person.press("back");
    }
}

#[test]
fn a_wrong_amount_or_address_goes_nowhere() {
    let mut person = Person::at(one_wallet());
    person.worth(one_ela);
    person.press("send");
    for (amount, to, problem) in [
        ("", OTHER, "Enter an amount, such as 0.5."),
        ("0", OTHER, "Enter an amount, such as 0.5."),
        (
            "1",
            "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq",
            "Enter an address on Elastos Smart Chain.",
        ),
        ("1", "", "Enter an address on Elastos Smart Chain."),
    ] {
        person.write("send.amount", amount);
        person.write("send.to", to);
        person.confirm();
        person.must_read(problem);
    }
    assert!(person.home.said("prepare").is_empty());
}

#[test]
fn sending_finds_the_address_that_can_pay() {
    // Only an address of another wallet: it says why.
    let mut person = Person::at(FakeHome {
        accounts: vec![linked("m", ESC, EVM, "wallet-metamask", "Rabby")],
        ..FakeHome::default()
    });
    person.worth(one_ela);
    person.press("send");
    person.must_read("None of your addresses can send from Home.");
    assert_eq!(
        person.rows(List::CannotSend, 0, 9),
        ["Rabby | 0x1111…1111 · Send from the wallet that holds this address. | "]
    );
    person.event(Happening::Left("sheet".into()));
    // Two built-in ones with money: the person chooses.
    let mut person = Person::at(FakeHome {
        accounts: vec![
            built_in("b", BITCOIN, "bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq"),
            built_in("a", ESC, EVM),
            built_in("c", ESC, OTHER),
        ],
        ..FakeHome::default()
    });
    person.worth(one_ela);
    person.press("send");
    assert_eq!(person.wallet.sheet, Sheet::SendFrom);
    person.must_read("Sending works for built-in EVM addresses that your passkey protects.");
    let rows = person.rows(List::SendFrom, 0, 10);
    assert_eq!(rows.len(), 2);
    let key = format!("built-in:eip155:{OTHER}");
    person.event(Happening::RowOpened("send.from".into(), key.clone()));
    assert!(
        matches!(&person.wallet.sheet, Sheet::SendForm { key: payer, chain, .. } if *payer == key && chain == ESC)
    );
    // One without money, and one whose key is not here.
    let mut person = Person::at(one_wallet());
    person.worth(|_, _| known("0"));
    person.press("send");
    person.event(Happening::RowOpened("send.from".into(), KEY.into()));
    person.must_read("Wallet sees no ELA or ETH at this address. If you sent another coin here, it is still at this address");
    let mut person = Person::at(one_wallet());
    person.worth(|_, _| json!({"state": "unknown"}));
    person.press("send");
    assert_eq!(
        person.rows(List::SendFrom, 0, 1),
        ["ELA Wallet | 0x1111…1111 | Balance unknown"]
    );
    person.event(Happening::RowOpened("send.from".into(), KEY.into()));
    person.must_read("Home could not check what this address holds.");
    let mut lost = built_in("a", ESC, EVM);
    lost["signing_available"] = json!(false);
    lost["signing_status"] = json!("managed_key_missing");
    let mut person = Person::at(FakeHome {
        accounts: vec![lost],
        ..FakeHome::default()
    });
    person.press("send");
    assert!(person.rows(List::CannotSend, 0, 9)[0]
        .contains("This built-in address is missing its key."));
}

fn waiting(intent: &str, more: Value) -> Person {
    let mut home = one_wallet();
    home.requests = vec![asked("r1", intent), asked("r2", "browser_personal_sign")];
    home.details.insert("r1".into(), more);
    let mut person = Person::at(home);
    assert_eq!(person.home.badge, 2);
    assert_eq!(person.rows(List::Waiting, 0, 5).len(), 2);
    person.event(Happening::RowOpened("waiting".into(), "r1".into()));
    person
}

#[test]
fn phone_window_opens_the_request_chosen_in_wallet() {
    let more = json!({"connector_id": "wallet-walletconnect", "proof_type": "siwe"});
    let mut person = waiting("browser_personal_sign", more);
    person.press("open-wallet");
    let (_, app, start) = person.home.opened.pop().unwrap();
    assert_eq!(app, "wallet-walletconnect");
    assert_eq!(start, json!({"request_id": "r1"}));
}

fn message() -> Value {
    json!({"review": {"parts": [{"heading": "Message"}, {"long": "I agree"},
        {"note": "The site sent this text as hex."}, {"warning": "Read it."}]}, "review_hash": HASH})
}

#[test]
fn a_request_is_approved_as_it_was_shown() {
    let mut person = waiting("browser_personal_sign", message());
    for text in [
        "Sign a message",
        "shop.example",
        "I agree",
        "Read it.",
        "The site sent this text as hex.",
    ] {
        person.must_read(text);
    }
    // The buttons stand after all that is signed.
    let screen = person.screen();
    let place = |id: &str| screen.iter().position(|element| element.id == id).unwrap();
    assert!(place("approve") > place("review.3") && place("reject") > place("approve"));
    person.press("approve");
    assert_eq!(
        person.home.said("approve"),
        [&json!({"id": "r1", "review_hash": HASH})]
    );
    assert!(
        !person.can_press("approve") && !person.can_press("reject"),
        "one question at a time"
    );
    person.finish("approve", Ok(json!({})));
    person.must_read("Request signed.");
    // Home's list is from before: the answered one does not wait again.
    assert_eq!(person.rows(List::Waiting, 0, 5).len(), 1);
    assert_eq!(person.home.badge, 1);
}

#[test]
fn an_approval_without_an_answer_offers_no_second_try() {
    for why in [Why::Timeout, Why::Internal] {
        let mut person = waiting("browser_account_access", message());
        person.must_read("Share your wallet address with this site");
        person.press("approve");
        person.finish("approve", Err(Refused::new(why, "no answer")));
        person.must_read(
            "The address may have been shared. Check Activity before you start a new request.",
        );
        assert!(!person.can_press("approve"));
    }
    for why in [Why::Denied, Why::Invalid, Why::Unavailable, Why::NotFound] {
        let mut person = waiting("browser_personal_sign", message());
        person.press("approve");
        person.finish("approve", Err(Refused::new(why, "Not now.")));
        person.must_read("Not now.");
        assert!(!person.reads("Request signed.") && person.can_press("approve"));
    }
}

#[test]
fn a_request_that_changed_is_read_again() {
    let mut person = waiting("browser_personal_sign", message());
    person.press("approve");
    let other = json!({"review": {"parts": [{"long": "Something else"}]}, "review_hash": "0x02"});
    person.home.details.insert("r1".into(), other);
    person.finish(
        "approve",
        Err(Refused::conflict("This request changed. Review it again.")),
    );
    person.must_read("This request changed. Review it again.");
    person.must_read("Something else");
    person.press("approve");
    assert_eq!(
        person.home.said("approve").last().unwrap()["review_hash"],
        "0x02"
    );
}

#[test]
fn a_request_that_was_answered_elsewhere_leaves_the_screen() {
    let mut person = waiting("browser_personal_sign", message());
    person.home.settle(&json!({"id": "r1"}), "rejected");
    person.event(Happening::ServiceChanged("wallet".into()));
    person.must_read("This request does not wait any more.");
    assert!(!person.can_press("approve"));
    // While Home asks, the question decides and nothing is taken away.
    let mut person = waiting("browser_personal_sign", message());
    person.press("approve");
    person.home.settle(&json!({"id": "r1"}), "completed");
    person.event(Happening::ServiceChanged("wallet".into()));
    person.must_read("I agree");
    person.finish("approve", Ok(json!({})));
    person.must_read("Request signed.");
}

#[test]
fn what_cannot_be_shown_can_only_be_rejected() {
    for more in [
        json!({}),
        json!({"review": {"parts": []}, "review_hash": HASH}),
        json!({"review": {"parts": [{"long": "a"}]}}),
        json!({"review": {"parts": [{"long": "\u{1b}[8m"}]}, "review_hash": HASH}),
    ] {
        let mut person = waiting("browser_personal_sign", more);
        person.must_read("Wallet cannot show what this would sign. So you can only reject it.");
        assert!(!person.can_press("approve"));
        person.press("reject");
        person.must_read("Request rejected.");
        assert_eq!(person.home.said("reject"), [&json!({"id": "r1"})]);
        assert!(person.wallet.look.is_none());
    }
}

/// What stands on the screen of a request under this name, all of it.
fn written(screen: &[Element], id: &str) -> String {
    let below = format!("{id}.");
    let texts = screen.iter().filter_map(|element| match &element.body {
        Body::Text(text) if element.id == id || element.id.starts_with(&below) => Some(text),
        _ => None,
    });
    let spans = texts.flat_map(|text| &text.spans);
    spans.map(|span| span.text.as_str()).collect()
}

#[test]
fn the_review_shows_when_address_sharing_ends() {
    let more = json!({"review_hash": HASH, "review": {"parts": [
        {"heading": "Address"}, {"facts": [
            {"label": "Address", "value": EVM},
            {"label": "Access until", "value": "", "when": 1_700_086_400u64}
        ]}
    ]}});
    let mut person = waiting("browser_account_access", more);
    let screen = person.screen();
    assert_eq!(written(&screen, "review.1.0"), format!("Address: {EVM}"));
    let expiry = screen.iter().find_map(|element| match &element.body {
        Body::Text(text) if element.id == "review.1.1" => match text.spans.as_slice() {
            [label, value] if label.text == "Access until: " => value.when,
            _ => None,
        },
        _ => None,
    });
    assert_eq!(
        expiry,
        Some(Moment {
            at_ms: 1_700_086_400_000,
            look: MomentLook::DayAndClock,
        })
    );
}

#[test]
fn a_field_of_any_length_is_shown_whole_and_can_be_approved() {
    for (label, value) in [
        ("note (string)".to_string(), "a".repeat(32_300)),
        ("note (string)".to_string(), "b".repeat(64 * 1024 - 15)),
        ("note (string)".to_string(), "c".repeat(64 * 1024 - 14)),
        // A character that shows nothing is written with twelve bytes.
        (
            "note (string)".to_string(),
            "\u{27e6}U+0009\u{27e7}".repeat(16_000),
        ),
        (format!("{} (bool)", "é".repeat(40_000)), "true".into()),
    ] {
        let name = format!("The site calls it: {}", "n".repeat(70_000));
        let more = json!({"review_hash": HASH, "review": {"parts": [
            {"heading": name}, {"facts": [{"label": "to (address)", "value": OTHER},
                {"label": label, "value": value}]},
            {"warning": "Signing can allow a contract to move your tokens."},
        ]}});
        let mut person = waiting("browser_typed_data_sign", more);
        let screen = person.screen();
        assert_eq!(written(&screen, "review.0"), name);
        assert_eq!(
            written(&screen, "review.1.0"),
            format!("to (address): {OTHER}")
        );
        assert_eq!(
            written(&screen, "review.1.1"),
            format!("{label}: {value}"),
            "a field of {} bytes",
            value.len()
        );
        person.press("approve");
        assert_eq!(person.home.said("approve").len(), 1);
    }
}

#[test]
fn a_request_larger_than_a_screen_can_be_rejected() {
    // Each field is short. Home measures all of them together.
    let facts = |bytes: usize| -> Value {
        let fact = json!({"label": "to (string)", "value": "a".repeat(bytes)});
        json!({"review": {"parts": [{"facts": vec![fact; 1_000]}]}, "review_hash": HASH})
    };
    let mut person = waiting("browser_typed_data_sign", facts(300));
    assert!(person.can_press("approve"));
    for bytes in [380, 500] {
        let mut person = waiting("browser_typed_data_sign", facts(bytes));
        person.must_read("Wallet cannot show what this would sign. So you can only reject it.");
        assert!(!person.can_press("approve"));
        person.press("reject");
        person.must_read("Request rejected.");
    }
}

#[test]
fn other_wallets_get_what_is_theirs() {
    let more = json!({"connector_id": "wallet-metamask", "proof_type": "siwe",
        "review": payment_review(), "payload_hash": HASH});
    let mut person = waiting("transaction_intent", more);
    person.must_read("Highest fee");
    person.press("approve");
    assert_eq!(
        person.home.said("hand-over"),
        [&json!({"id": "r1", "payload_hash": HASH})]
    );
    person.finish("hand-over", Ok(json!({"state": "done"})));
    person.must_read("Request signed.");

    for (connector, name, intent) in [
        ("wallet-metamask", "MetaMask", "browser_personal_sign"),
        ("wallet-unisat", "UniSat", "bitcoin_bip322_proof"),
    ] {
        let more = json!({"connector_id": connector, "proof_type": "siwe"});
        let mut person = waiting(intent, more);
        person.must_read(&format!("{name} shows what you sign."));
        person.press("approve");
        assert_eq!(person.home.said("hand-over"), [&json!({"id": "r1"})]);
        person.finish("hand-over", Err(Refused::new(Why::Timeout, "no word")));
        person.must_read("This request may have been signed.");
        assert!(!person.can_press("approve"));
    }
    let more = json!({"connector_id": "wallet-walletconnect", "proof_type": "siwe"});
    let mut person = waiting("browser_personal_sign", more);
    person.press("open-wallet");
    assert_eq!(person.home.opened.last().unwrap().1, "wallet-walletconnect");
    assert!(!person.can_press("approve"));

    let more = json!({"connector_id": "wallet-walletconnect", "proof_type": "siwe", "status": "approved", "approved_at": 5});
    let mut person = waiting("transaction_intent", more);
    person.must_read(
        "Dismiss closes this request but does not cancel the transaction in your wallet.",
    );
    assert!(!person.can_press("approve") && !person.can_press("open-wallet"));
    person
        .home
        .answers
        .insert("reject".into(), json!({"outcome": "dismissed"}));
    person.press("reject");
    person.must_read("Request dismissed. This does not cancel the transaction in your wallet.");
}

#[test]
fn a_rejection_that_failed_leaves_the_request() {
    let mut person = waiting("browser_personal_sign", message());
    person
        .home
        .refuses
        .insert("reject".into(), Refused::unavailable("Home is locked."));
    person.press("reject");
    person.must_read("Home is locked.");
    assert!(person.can_press("reject") && person.can_press("approve"));
    person
        .home
        .refuses
        .insert("reject".into(), Refused::new(Why::Timeout, ""));
    person.press("reject");
    person.must_read("Activity shows whether the request was rejected.");
}

#[test]
fn an_address_is_received_on_with_its_code_and_warning() {
    let mut person = Person::at(one_wallet());
    person.press("receive");
    person.must_read("The code to scan for 0x1111");
    person.must_read("Always choose the right chain in the wallet that sends.");
    assert_eq!(person.home.pictures.len(), 1);
    person.press("copied.here");
    // Home's page says when the clipboard has it.
    assert!(!words(&person.screen()).contains("copied."));
    person.menu("built-in:bip122:000000000019d6689c085ae165831e93:bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq", "receive-here");
    person.must_read("Send only Bitcoin coins to this address.");
    // A code for another address is not shown.
    person.home.answers.insert(
        "receive".into(),
        json!({"address": OTHER, "code": vec!["0".repeat(21); 21]}),
    );
    person.press("receive");
}

#[test]
fn a_code_for_another_address_is_not_shown() {
    let mut home = one_wallet();
    home.answers.insert(
        "receive".into(),
        json!({"address": OTHER, "code": vec!["0".repeat(21); 21]}),
    );
    let mut person = Person::at(home);
    person.press("receive");
    person.must_read("Home gave no code for this address.");
    assert!(person.home.pictures.is_empty());
    // The address itself is right there all the same.
    person.must_read(EVM);
}

#[test]
fn a_contract_wallet_names_its_one_chain() {
    let mut contract = linked("m", ESC, EVM, "wallet-metamask", "Safe");
    contract["proof_type"] = json!("siwe_erc1271");
    let mut person = Person::at(FakeHome {
        accounts: vec![contract],
        ..FakeHome::default()
    });
    assert_eq!(
        person.home.said("balances")[0]["of"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    person.press("receive");
    person.must_read("It exists only on Elastos Smart Chain.");
}

#[test]
fn a_new_address_asks_for_a_new_recovery_kit() {
    let mut person = Person::at(FakeHome::default());
    person.press("create");
    person.press("create.evm");
    person.write("name", "  Travel  ");
    person.confirm();
    assert_eq!(
        person.home.said("create"),
        [&json!({"kind": "evm", "label": "Travel"})]
    );
    person.must_read("A Recovery Kit you saved before does not hold this address.");
    person.must_read("Travel created.");
    person.press("kit");
    assert_eq!(
        person.home.opened.last().unwrap().2,
        json!({"settings": "security"})
    );
    // Without a name it gets the next free one.
    let mut person = Person::at(one_wallet());
    person.press("create.here");
    person.press("create.bitcoin");
    person.event(Happening::Left("sheet".into()));
    person.press("create.bitcoin");
    person.confirm();
    assert_eq!(
        person.home.said("create").last().unwrap()["label"],
        "Savings 2"
    );
    // Refused: no address, and no word of a kit.
    let mut person = Person::at(FakeHome::default());
    person
        .home
        .refuses
        .insert("create".into(), Refused::denied("Unlock Home first."));
    person.press("create");
    person.press("create.evm");
    person.confirm();
    person.must_read("Unlock Home first.");
    assert!(!person.reads("Recovery Kit you saved"));
}

#[test]
fn no_recovery_key_comes_to_wallet() {
    let mut person = Person::at(one_wallet());
    person.menu(KEY, "key");
    assert_eq!(person.home.said("show-key"), [&json!({"id": "a"})]);
    person.finish("show-key", Ok(json!({"private_key_hex": "c0ffee"})));
    assert!(!person.reads("c0ffee"), "also not when somebody sends it");
    person.press("import");
    assert_eq!(person.home.said("import-key"), [&json!({})]);
    person.finish("import-key", Err(Refused::denied("Nothing was imported.")));
    person.must_read("Nothing was imported.");
    person.press("import");
    person.finish("import-key", Ok(json!({})));
    person.must_read("A Recovery Kit you saved before may not hold this address.");
    // Another wallet's key is not Home's to show.
    let mut person = Person::at(FakeHome {
        accounts: vec![linked("m", ESC, EVM, "wallet-metamask", "")],
        ..FakeHome::default()
    });
    person.menu(&format!("metamask:eip155:{EVM}"), "key");
    person.must_read("Another wallet controls this address.");
    assert!(person.home.said("show-key").is_empty());
}

fn on_two_chains() -> FakeHome {
    FakeHome {
        accounts: vec![built_in("a", ESC, EVM), built_in("a2", BASE, EVM)],
        ..FakeHome::default()
    }
}

#[test]
fn an_address_on_two_chains_is_one_card_with_exact_choices() {
    let mut person = Person::at(on_two_chains());
    assert_eq!(person.wallet.all.len(), 1);
    person.menu(KEY, "default");
    person.must_read("Choose the chain.");
    assert!(person.home.said("default").is_empty());
    person.press("record.1");
    assert_eq!(person.home.said("default"), [&json!({"id": "a2"})]);
    person.must_read("ELA Wallet is now the default for transactions.");
    person.menu(KEY, "rename");
    person.write("name", "");
    person.confirm();
    person.must_read("Enter a name for this address.");
    person.write("name", "Main");
    person.confirm();
    assert_eq!(
        person.home.said("rename"),
        [
            &json!({"id": "a", "label": "Main"}),
            &json!({"id": "a2", "label": "Main"})
        ]
    );
    person.must_read("Main renamed.");
}

#[test]
fn a_deletion_says_how_far_it_came() {
    let mut person = Person::at(on_two_chains());
    let delete = |person: &mut Person| {
        person.menu(KEY, "delete");
        person
            .must_read("Without its recovery key nobody can use this address or its money again.");
        person.confirm();
    };
    delete(&mut person);
    person.finish("remove", Err(Refused::denied("You said no.")));
    person.must_read("Nothing was deleted. You said no.");
    delete(&mut person);
    person.finish("remove", Ok(json!({})));
    assert_eq!(
        person.home.said("remove").last().unwrap()["id"],
        "a2",
        "each with its own yes"
    );
    person.finish("remove", Err(Refused::unavailable("Home is locked.")));
    person.must_read("1 of 2 addresses deleted. Home is locked.");
    delete(&mut person);
    person.finish("remove", Ok(json!({})));
    person.finish("remove", Ok(json!({})));
    person.must_read("ELA Wallet deleted.");
    // Nothing happens to an address whose sheet was closed.
    let calls = person.home.said("remove").len();
    person.menu(KEY, "delete");
    person.event(Happening::Left("sheet".into()));
    assert_eq!(person.home.said("remove").len(), calls);
}

#[test]
fn wallets_and_their_uses_stand_in_groups() {
    let mut person = Person::at(FakeHome {
        accounts: vec![
            built_in("a", ESC, EVM),
            linked("m", ESC, OTHER, "wallet-metamask", "Rabby"),
            linked("w", BASE, OTHER, "wallet-walletconnect", "Rainbow"),
        ],
        sign_in: vec![
            json!({"address": OTHER, "chain_namespace": ESC, "connector": "wallet-metamask"}),
            json!({"address": "bc1qxy", "chain_namespace": BITCOIN, "connector": "wallet-unisat"}),
        ],
        ..FakeHome::default()
    });
    use crate::data::Method;
    person.worth(|chain, address| {
        if address == OTHER {
            one_ela(chain, address)
        } else {
            known("0")
        }
    });
    let cards = &person.wallet.all;
    assert_eq!(cards.len(), 3);
    assert_eq!(person.wallet.total(), "$2.00");
    for id in ["m", "w"] {
        let card = cards.iter().find(|card| card.holds(id)).unwrap();
        assert_eq!(card.funded().next().unwrap().exact(), "1 ELA");
    }
    person.event(Happening::ServiceChanged("wallet".into()));
    person.finish("prices", Ok(json!({"prices": {}})));
    assert_eq!(person.wallet.total(), "1 ELA");
    assert_eq!(person.rows(List::Signers(Method::MetaMask), 0, 9), [
        "Rabby | Elastos Smart Chain · 0x2222…2222 · Payments in Wallet · Sign-in managed in System > Accounts | "]);
    assert_eq!(
        person.rows(List::Signers(Method::UniSat), 0, 9),
        ["UniSat | Bitcoin · bc1qxy · Sign-in managed in System > Accounts | "]
    );
    // A pure sign-in is not Wallet's to remove.
    let remove = |person: &mut Person, list: &str, key: &str| {
        person.event(Happening::RowPressed(
            list.into(),
            key.into(),
            "remove".into(),
        ));
    };
    remove(&mut person, "signers.unisat", &format!("{BITCOIN}:bc1qxy"));
    assert_eq!(person.wallet.sheet, Sheet::None);
    remove(&mut person, "signers.metamask", &format!("{ESC}:{OTHER}"));
    person.must_read("Your funds stay unchanged.");
    person.confirm();
    assert_eq!(person.home.said("remove"), [&json!({"id": "m"})]);
    person.finish("remove", Ok(json!({})));
    person.must_read("Rabby removed.");
}

#[test]
fn a_window_opens_at_what_it_was_opened_for() {
    let mut home = one_wallet();
    home.requests = vec![asked("r1", "browser_personal_sign")];
    home.details.insert("r1".into(), message());
    let mut person = Person::at(home);
    person.start(json!({"wallet_request": "r1"}));
    person.must_read("I agree");
    person.start(json!({"wallet_request": "gone"}));
    person.must_read("This request is not there any more.");
    assert!(!person.reads("I agree"));
    assert!(!person.can_press("approve") && !person.can_press("reject"));
    assert!(person.wallet.look.is_none());
    person.start(
        json!({"wallet_entry": format!("{BITCOIN}:bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq")}),
    );
    assert!(person.wallet.selected.starts_with("built-in:bip122"));
    person.start(json!({"wallet_entry": "eip155:20:0xother"}));
    assert_eq!(person.wallet.tab, Tab::Signers);
    person.home.settle(&json!({"id": "r1"}), "completed");
    person.start(json!({"wallet_request": "r1"}));
    person.must_read("This question is over. Activity shows it.");
    person.start(json!("not an object"));
}

#[test]
fn opening_activity_checks_before_reading_the_list() {
    let mut home = one_wallet();
    let mut payment = asked("late", "transaction_intent");
    payment["status"] = json!("completed");
    payment["signed_transaction_hash"] = json!(HASH);
    home.requests.push(payment);
    let mut person = Person::at(home);
    assert!(person.home.said("check-activity").is_empty());
    person.home.calls.clear();
    person.event(Happening::PageShown(
        "pages".into(),
        Tab::Activity.id().into(),
    ));
    let calls: Vec<_> = person
        .home
        .calls
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(calls, ["check-activity", "requests"]);
    // Nothing changed, so the rows under the person's hand stay the same ones.
    let version = |person: &Person| person.wallet.lists.version(List::Activity);
    let before = version(&person);
    person.event(Happening::PageShown(
        "pages".into(),
        Tab::Activity.id().into(),
    ));
    assert_eq!(version(&person), before);
    person.home.requests[0]["transaction_hash"] = json!(HASH);
    person.press("refresh.here");
    assert!(version(&person) > before);
    // Behind the first part something can have changed unseen.
    for at in 0..300 {
        let more = asked(&format!("m{at}"), "browser_personal_sign");
        person.home.requests.push(more);
    }
    person.press("refresh.here");
    let before = version(&person);
    person.press("refresh.here");
    assert!(version(&person) > before);
}

#[test]
fn completed_activity_gives_the_whole_hash_to_copy() {
    let mut home = one_wallet();
    let mut sent = asked("sent", "transaction_intent");
    sent["status"] = json!("completed");
    sent["transaction_hash"] = json!(HASH);
    let mut expired = asked("old", "transaction_intent");
    expired["status"] = json!("expired");
    home.requests = vec![sent, expired];
    let mut person = Person::at(home);
    person.event(Happening::PageShown(
        "pages".into(),
        Tab::Activity.id().into(),
    ));
    let rows = person.wallet.rows(List::Activity, &[0, 1]);
    assert!(rows[0].as_ref().unwrap().enabled);
    // One without a hash opens too: its line can be cut at the window's edge.
    person.event(Happening::RowOpened(
        List::Activity.id().into(),
        "old".into(),
    ));
    person.must_read("Expired transaction request");
    person.must_read(EVM);
    person.must_read("The site asks");
    assert!(rows[1].as_ref().unwrap().enabled && !person.reads("Transaction hash"));
    person.event(Happening::RowOpened(
        List::Activity.id().into(),
        "sent".into(),
    ));
    person.must_read("Sent transaction");
    person.must_read(HASH);
    assert!(person.screen().iter().any(|element| {
        matches!(&element.body, Body::Button(button)
            if button.enabled && button.copies.as_deref() == Some(HASH))
    }));
}

#[test]
fn thousands_of_addresses_and_requests_come_in_parts() {
    let accounts: Vec<Value> = (0..5_000)
        .map(|at| {
            let mut account = built_in(&format!("a{at}"), ESC, &format!("0x{at:040x}"));
            account["label"] = json!(format!(
                "Customer {at}: {}",
                "a name as people give it ".repeat(3)
            ));
            account
        })
        .collect();
    assert!(
        json!(accounts).to_string().len() > MAX_ANSWER,
        "no answer of Home holds all of them"
    );
    let requests: Vec<Value> = (0..12_345)
        .map(|at| {
            let mut request = asked(&format!("r{at}"), "browser_personal_sign");
            request["status"] = json!(if at < 1_500 { "pending" } else { "completed" });
            request
        })
        .collect();
    let mut person = Person::at(FakeHome {
        accounts,
        requests,
        ..FakeHome::default()
    });
    let after = |at: u32| json!({"after": format!("a{at}")});
    assert_eq!(
        person.home.said("read"),
        [
            &json!({}),
            &after(999),
            &after(1_999),
            &after(2_999),
            &after(3_999)
        ]
    );
    person.must_read("5000 addresses");
    assert_eq!(person.home.badge, 1_500);
    assert_eq!(
        person.home.said("requests").len(),
        1,
        "the rest waits until somebody looks"
    );
    assert_eq!(person.rows(List::Activity, 12_300, 200).len(), 45);
    assert_eq!(person.home.said("requests").len(), 2);
    assert_eq!(person.rows(List::Activity, 190, 200).len(), 200);
    assert_eq!(person.rows(List::Waiting, 1_400, 200).len(), 100);
    assert_eq!(person.rows(List::Addresses, 4_990, 200).len(), 10);
    person.worth(one_ela);
    assert_eq!(person.wallet.total(), "$10,000");
    let asked: usize = person
        .home
        .said("balances")
        .iter()
        .map(|call| call["of"].as_array().unwrap().len())
        .sum();
    assert_eq!(asked, 10_000);
    assert!(person
        .home
        .said("balances")
        .iter()
        .all(|call| call["of"].as_array().unwrap().len() <= 32));
    // A part for a list that moved on is dropped.
    person.home.parts.clear();
    person.event(Happening::RowsWanted("addresses".into(), 99, 0, 50));
    person.event(Happening::RowsWanted("something".into(), 1, 0, 50));
    assert!(person.home.parts.is_empty());
    // Another request came meanwhile: the list starts anew instead of mixing two.
    let version = person.wallet.lists.version(List::Activity);
    person.home.requests.insert(0, asked_later());
    assert!(person.rows(List::Activity, 8_000, 100).is_empty());
    assert!(person.wallet.lists.version(List::Activity) > version);
    assert_eq!(
        person.rows(List::Activity, 0, 1),
        ["Browser · Sign a message | shop.example in Browser · 0x1111…1111 · The site asks | "]
    );
}

fn asked_later() -> Value {
    asked("later", "browser_personal_sign")
}

#[test]
fn a_refresh_during_a_refresh_is_not_lost() {
    let mut person = Person::at(one_wallet());
    person.event(Happening::ServiceChanged("wallet".into()));
    person.event(Happening::ServiceChanged("wallet".into()));
    assert_eq!(
        person.home.said("prices").len(),
        1,
        "the first one is still on its way"
    );
    person.worth(one_ela);
    assert_eq!(person.home.said("prices").len(), 2, "and one follows it");
    person.worth(one_ela);
    assert_eq!(person.home.said("prices").len(), 2);
    assert!(person.home.tasks.is_empty());
}

#[test]
fn an_owner_is_not_asked_for_prices_that_nobody_looks_at() {
    // Home may load Wallet before anybody opens it. Until then no address goes
    // out to a chain, and nobody is asked about prices.
    let mut person = Person::unseen(one_wallet());
    person.event(Happening::ServiceChanged("wallet".into()));
    assert!(person.home.said("prices").is_empty() && person.home.said("balances").is_empty());
    person.event(Happening::WindowShown(WindowWidth::Compact));
    assert_eq!(person.home.said("prices"), [&json!({"shown": true})]);
    assert_eq!(person.home.said("balances").len(), 1);
    person.worth(one_ela);
    // Another width is the same look; coming back is a new one.
    person.event(Happening::WindowShown(WindowWidth::Wide));
    assert_eq!(person.home.said("prices").len(), 1);
    person.event(Happening::WindowHidden);
    person.event(Happening::ServiceChanged("wallet".into()));
    assert_eq!(person.home.said("prices").len(), 1, "nobody looks");
    person.event(Happening::WindowShown(WindowWidth::Wide));
    assert_eq!(person.home.said("prices").len(), 2);
}

#[test]
fn an_answer_adds_no_address_and_no_balance_of_its_own() {
    let mut person = Person::at(FakeHome {
        accounts: vec![built_in("a", ESC, EVM)],
        ..FakeHome::default()
    });
    person.finish(
        "balances",
        Ok(json!({"balances": [
            {"chain_namespace": ESC, "address": OTHER, "state": "known", "units": "5"},
            {"chain_namespace": ESC, "address": EVM, "state": "known", "units": "-5"},
            {"chain_namespace": BASE, "address": EVM, "state": "known"},
        ]})),
    );
    let states: BTreeSet<String> = person
        .wallet
        .balances
        .values()
        .map(|balance| format!("{balance:?}"))
        .collect();
    assert_eq!(person.wallet.balances.len(), 2);
    assert_eq!(states, BTreeSet::from(["Unknown".to_string()]));
    person.finish("prices", Ok(json!("no prices")));
    person.must_read("Balances could not be checked.");
}

#[test]
fn names_from_other_wallets_stay_names() {
    let long = "x".repeat(300);
    let mut person = Person::at(FakeHome {
        accounts: vec![
            linked("m", ESC, EVM, "wallet-metamask", "Bell\u{7}\nWallet"),
            linked("w", ESC, OTHER, "wallet-walletconnect", &long),
            {
                let mut own = built_in("a", ESC, "0x3333333333333333333333333333333333333333");
                own["label"] = json!(format!("Passkey approval ({long})"));
                own
            },
        ],
        ..FakeHome::default()
    });
    let rows = person.rows(List::Addresses, 0, 9);
    assert!(rows[0].starts_with("BellWallet"), "{}", rows[0]);
    assert!(
        rows[1].starts_with("Your wallet"),
        "a name of 300 letters is none"
    );
    assert!(rows[2].starts_with("xxx") && !rows[2].contains("Passkey approval"));
    person.menu(
        "metamask:eip155:0x1111111111111111111111111111111111111111",
        "rename",
    );
    person.menu(
        "metamask:eip155:0x1111111111111111111111111111111111111111",
        "copy",
    );
    assert_eq!(person.home.copied.last().unwrap().1, EVM);
}

// -- what the page of Wallet did, and this app does as well --

#[test]
fn different_coins_are_never_added() {
    let mut person = Person::at(on_two_chains());
    person
        .home
        .refuses
        .insert("access".into(), Refused::unavailable("later"));
    while let Some(task) = person.home.task("balances") {
        let _ = task;
        person.finish(
            "balances",
            Ok(json!({"balances": [
                {"chain_namespace": ESC, "address": EVM, "state": "known", "units": "2000000000000000000"},
                {"chain_namespace": BASE, "address": EVM, "state": "known", "units": "1000000000000000000"},
            ]})),
        );
    }
    let prices = |person: &mut Person, prices: Value| {
        person.finish(
            "prices",
            Ok(json!({"stale": false, "unavailable": false, "prices": prices})),
        );
    };
    prices(&mut person, json!({}));
    assert_eq!(person.wallet.total(), "2 ELA + 1 ETH");
    assert_eq!(
        person.rows(List::Addresses, 0, 1),
        ["ELA Wallet | 0x1111…1111 (EVM) | 2 ELA + 1 ETH"]
    );
    // One held coin without a price: the sum of the other is not all of it.
    person.event(Happening::ServiceChanged("wallet".into()));
    person.finish(
        "balances",
        Ok(json!({"balances": [
            {"chain_namespace": ESC, "address": EVM, "state": "known", "units": "2000000000000000000"},
            {"chain_namespace": BASE, "address": EVM, "state": "known", "units": "1"},
        ]})),
    );
    prices(&mut person, json!({"ELA": {"usd": 2.0}}));
    person.must_read("Home has no price for ETH. The total is incomplete.");
    assert_eq!(
        person.rows(List::Addresses, 0, 1),
        ["ELA Wallet | 0x1111…1111 (EVM) | 2 ELA + less than 0.000001 ETH"]
    );
    assert_eq!(person.wallet.total(), "$4.00");
}

#[test]
fn an_old_balance_is_called_old_and_a_made_up_address_is_named() {
    let mut person = Person::at(one_wallet());
    person.worth(one_ela);
    person.event(Happening::ServiceChanged("wallet".into()));
    person.finish("balances", Err(Refused::unavailable("busy")));
    person.worth(one_ela);
    person.must_read("Some balances are from before. Home could not check them again.");
    assert_eq!(person.wallet.total(), "$2.00", "what was known stays");
    person.event(Happening::ServiceChanged("wallet".into()));
    person.worth(one_ela);
    assert!(!person.reads("are from before"));
    person.event(Happening::ServiceChanged("wallet".into()));
    person.worth(|_, _| json!({"state": "unknown", "why": "made_up_address"}));
    person
        .must_read("A VPN app on this computer hides the real address. Turn off its fake-IP mode.");
    // An address that is gone leaves no old balance behind.
    person.event(Happening::ServiceChanged("wallet".into()));
    person.worth(one_ela);
    person.event(Happening::ServiceChanged("wallet".into()));
    person.finish("balances", Err(Refused::unavailable("busy")));
    person.worth(one_ela);
    person.must_read("are from before");
    person.home.accounts.clear();
    person.home.accounts.push(built_in("n", ESC, OTHER));
    person.event(Happening::ServiceChanged("wallet".into()));
    person.worth(one_ela);
    assert!(!person.reads("are from before") && !person.reads("fake-IP"));
}

#[test]
fn a_press_on_a_row_moves_the_card_as_well() {
    let mut home = one_wallet();
    home.accounts.push(built_in("c", ESC, OTHER));
    let mut person = Person::at(home);
    let other = format!("built-in:eip155:{OTHER}");
    let shown = |person: &Person| person.wallet.shown().unwrap().key.clone();
    let mark = |person: &mut Person, key: &str| {
        person.event(Happening::RowsChosen("addresses".into(), vec![key.into()]));
    };
    assert_eq!(shown(&person), KEY);
    // A click, an arrow key or the space bar marks a row: Send and Receive
    // follow what is marked.
    mark(&mut person, &other);
    assert_eq!(shown(&person), other);
    person.press("receive");
    person.must_read(&format!("The code to scan for {OTHER}"));
    person.event(Happening::Left("sheet".into()));
    // The second click of a double click keeps it. Opening it again lets it go.
    let open = |person: &mut Person| {
        person.event(Happening::RowOpened("addresses".into(), other.clone()));
    };
    open(&mut person);
    assert_eq!(shown(&person), other);
    open(&mut person);
    assert_eq!(shown(&person), KEY);
    person.menu(&other, "show");
    person.menu(&other, "show");
    assert_eq!(shown(&person), other, "Show on the card always shows it");
    person.press("default-card");
    assert_eq!(shown(&person), KEY);
    assert!(!person.can_press("default-card"));
    // All of the address stands on the card.
    person.must_read(EVM);
}

#[test]
fn a_payment_that_was_sent_stays_to_be_read() {
    let mut person = at_the_payment();
    person.press("pay");
    // Home cannot read Activity just now. What was sent is told all the same.
    person
        .home
        .refuses
        .insert("requests".into(), Refused::unavailable("busy"));
    person.finish(
        "send",
        Ok(json!({"state": "sent", "transaction_hash": HASH})),
    );
    person.must_read(&format!(
        "0.5 ELA went from ELA Wallet (0x1111…1111) to {OTHER} on Elastos Smart Chain."
    ));
    person.must_read(HASH);
    // Nothing takes it away but the person: no news, no other message.
    person.home.refuses.clear();
    person.event(Happening::ServiceChanged("wallet".into()));
    person.start(json!({"wallet_request": "gone"}));
    person.must_read("0.5 ELA went from ELA Wallet");
    person.event(Happening::Left("told".into()));
    assert!(!person.reads("0.5 ELA went from ELA Wallet"));
}

#[test]
fn two_things_to_read_stand_together_over_what_is_written() {
    let mut person = Person::at(one_wallet());
    person.home.slow.insert("create");
    person.press("create");
    person.press("create.evm");
    person.confirm();
    person.must_read("Home makes the address.");
    // A second press before the button went pale makes no second address.
    person.event(Happening::FormSent("sheet.form".into(), Vec::new()));
    assert_eq!(person.home.said("create").len(), 1);
    // The person closes the form and writes something else meanwhile.
    person.event(Happening::Left("sheet".into()));
    person.worth(one_ela);
    person.press("send");
    person.write("send.to", OTHER);
    person.finish("create", Ok(json!({})));
    person.must_read("A Recovery Kit you saved before does not hold this address.");
    person.must_read("Send ELA");
    person.press("import.here");
    person.finish("import-key", Ok(json!({})));
    person.must_read("does not hold this address.");
    person.must_read("may not hold this address.");
    person.event(Happening::Left("told".into()));
    assert!(matches!(&person.wallet.sheet, Sheet::SendForm { to, .. } if to == OTHER));
}

#[test]
fn an_address_without_an_answer_may_have_been_made() {
    let mut person = Person::at(one_wallet());
    person.home.slow.insert("create");
    person.press("create");
    person.press("create.bitcoin");
    person.must_read("Home can receive and show Bitcoin. It cannot send it yet.");
    person.write("name", "Trip");
    person.confirm();
    person.finish("create", Err(Refused::new(Why::Timeout, "")));
    person.must_read("The address may have been created.");
    // Refused: the form stands there with what was typed.
    person.event(Happening::Left("told".into()));
    person.press("create");
    person.press("create.evm");
    person.write("name", "Trip");
    person.confirm();
    person.finish("create", Err(Refused::invalid("This name is too long.")));
    person.must_read("This name is too long.");
    assert!(matches!(&person.wallet.sheet, Sheet::Create { name, .. } if name == "Trip"));
    let field = person.screen().into_iter().find(|it| it.id == "name");
    assert!(matches!(field.unwrap().body, Body::Field(field) if field.max_bytes == 80));
}

#[test]
fn a_form_goes_when_its_address_has_changed() {
    let two = || {
        let mut home = on_two_chains();
        home.accounts.push(built_in("c", ESC, OTHER));
        home
    };
    type Act = fn(&mut Person);
    let acts: [(Act, &str); 5] = [
        (|person| person.press("receive"), "Open Receive again."),
        (|person| person.press("send"), "Open Send again."),
        (|person| person.menu(KEY, "rename"), "Look at them"),
        (|person| person.menu(KEY, "delete"), "Look at them"),
        (|person| person.menu(KEY, "default"), "Look at them"),
    ];
    for (act, again) in acts {
        let mut person = Person::at(two());
        person.worth(one_ela);
        act(&mut person);
        assert_ne!(person.wallet.sheet, Sheet::None);
        // Another address came, and a list that cannot be read: nothing closes.
        person
            .home
            .accounts
            .push(built_in("d", ESC, &OTHER.replace('2', "4")));
        person.event(Happening::ServiceChanged("wallet".into()));
        person
            .home
            .answers
            .insert("read".into(), json!({"ready": false}));
        person.event(Happening::ServiceChanged("wallet".into()));
        assert_ne!(person.wallet.sheet, Sheet::None);
        // Another window deleted one of its chains.
        person.home.answers.clear();
        person.home.accounts.retain(|it| it["account_id"] != "a2");
        person.event(Happening::ServiceChanged("wallet".into()));
        assert_eq!(person.wallet.sheet, Sheet::None, "{again}");
        person.must_read(&format!("The addresses in Wallet have changed. {again}"));
    }
    // A payment that was shown is not sent from an address that changed ...
    let mut person = at_the_payment();
    person.home.accounts.retain(|it| it["account_id"] != "a");
    person.event(Happening::ServiceChanged("wallet".into()));
    assert!(person.wallet.look.is_none());
    person.must_read("Open Send again.");
    // ... but one on its way stays until Home says what became of it.
    let mut person = at_the_payment();
    person.press("pay");
    person.home.accounts.retain(|it| it["account_id"] != "a");
    person.event(Happening::ServiceChanged("wallet".into()));
    person.must_read("do not send it again");
    person.finish("send", Err(Refused::new(Why::Timeout, "")));
    person.must_read("This payment may have been sent.");
}

#[test]
fn no_page_stays_for_an_address_that_went_while_home_asked() {
    let gone = |person: &mut Person| {
        person.home.accounts.retain(|it| it["account_id"] != "a");
        person.event(Happening::ServiceChanged("wallet".into()));
    };
    // The payment was not sent, and nothing is left of it that cannot be seen.
    for why in [Why::Denied, Why::Conflict] {
        let mut person = at_the_payment();
        person.press("pay");
        gone(&mut person);
        person.finish("send", Err(Refused::new(why, "Home stopped it.")));
        person
            .must_read("Nothing was sent. Home stopped it. The addresses in Wallet have changed.");
        assert!(!person.wallet.busy(), "{why:?}");
    }
    // A form that stood open while Home asked for something else.
    let mut person = Person::at(one_wallet());
    person.press("connect.metamask");
    person.menu(KEY, "rename");
    gone(&mut person);
    person.finish("connect", Err(Refused::denied("You said no.")));
    person.must_read("You said no. The addresses in Wallet have changed.");
    assert!(!person.wallet.busy());
    // A form that comes back to an address that is not there any more.
    let mut person = Person::at(one_wallet());
    person.worth(one_ela);
    person.press("connect.metamask");
    person.press("send");
    person.write("send.to", OTHER);
    person.write("send.amount", "0.5");
    person.confirm();
    gone(&mut person);
    person.finish("prepare", Err(Refused::invalid("There is not enough.")));
    assert_eq!(person.wallet.sheet, Sheet::None);
    person.must_read("The addresses in Wallet have changed. Open Send again.");
    person.finish("connect", Err(Refused::denied("You said no.")));
    assert!(!person.wallet.busy());
}

#[test]
fn nothing_takes_a_form_from_the_person_who_writes_in_it() {
    let mut home = one_wallet();
    home.requests = vec![asked("r1", "browser_personal_sign")];
    home.details.insert("r1".into(), message());
    let mut person = Person::at(home);
    person.worth(one_ela);
    person.press("send");
    person.write("send.to", OTHER);
    // Inbox sends the person to a request. The form stays, and the request
    // comes when the form is closed.
    person.start(json!({"wallet_request": "r1"}));
    person.must_read("Finish this first, or close it.");
    // An ordinary start asks for nothing, and a word for a page that is gone
    // closes none.
    let mut other = Person::at(one_wallet());
    other.menu(KEY, "rename");
    other.start(json!({}));
    assert!(!other.reads("Finish this first"));
    other.event(Happening::Left("sheet".into()));
    other.press("receive");
    other.event(Happening::Confirmed("sheet".into()));
    assert!(matches!(other.wallet.sheet, Sheet::Receive { .. }));
    assert!(matches!(&person.wallet.sheet, Sheet::SendForm { to, .. } if to == OTHER));
    assert!(!person.reads("I agree"));
    person.event(Happening::Left("sheet".into()));
    person.must_read("I agree");
    assert!(!person.reads("Finish this first"));
}

#[test]
fn a_refused_preparation_gives_the_form_back() {
    let mut person = Person::at(one_wallet());
    person.worth(one_ela);
    person.press("send");
    person.write("send.amount", "1");
    person.write("send.to", OTHER);
    person.confirm();
    let why = "You have 1 ELA. The fee can be up to 0.000021 ELA. You can send up to 0.999979 ELA.";
    person.finish("prepare", Err(Refused::invalid(why)));
    person.must_read(why);
    assert!(
        matches!(&person.wallet.sheet, Sheet::SendForm { to, amount, problem: Problem::Payment(_), .. }
            if to == OTHER && amount == "1")
    );
    // Another amount: what was wrong with the first is not said of it.
    person.write("send.amount", "0.9");
    assert!(!person.reads(why));
    // A comma is a point, unless nobody can tell.
    person.write("send.amount", "1,234");
    person.confirm();
    person.must_read("Enter this amount as 1234 or as 1.234.");
    person.write("send.amount", "0,25");
    person.confirm();
    assert_eq!(
        person.home.said("prepare").last().unwrap()["amount"],
        "0.25"
    );
}

#[test]
fn send_names_who_pays_and_what_is_there() {
    let mut home = one_wallet();
    home.accounts.insert(0, built_in("c", ESC, OTHER));
    let mut person = Person::at(home);
    // The address on the card is empty, so another one pays. That is said.
    person.worth(|chain, address| {
        known(if address == EVM && chain == ESC {
            "999999900000000000"
        } else {
            "0"
        })
    });
    person.press("send");
    person.must_read("ELA Wallet has no ELA or ETH. You pay from ELA Wallet.");
    person.must_read("0x1111…1111 on Elastos Smart Chain");
    person.must_read("This address has 0.9999999 ELA.");
    person.press("payers");
    assert_eq!(person.wallet.sheet, Sheet::SendFrom);
    let rows = person.rows(List::SendFrom, 0, 9);
    assert!(rows[0].ends_with("| No ELA or ETH"), "{rows:?}");
    // Hidden amounts are hidden here too.
    person.event(Happening::Left("sheet".into()));
    person.press("hide");
    person.press("send");
    assert!(!person.reads("0.9999999"));
    person.must_read("This address has •••••• ELA.");
}

#[test]
fn the_review_says_what_it_is_worth_only_with_new_prices() {
    let with = |stale: bool| {
        let mut person = Person::at(one_wallet());
        while person.home.task("balances").is_some() {
            person.finish("balances", Ok(json!({"balances": [
                {"chain_namespace": ESC, "address": EVM, "state": "known", "units": "1000000000000000000"},
                {"chain_namespace": BASE, "address": EVM, "state": "known", "units": "0"}]})));
        }
        let prices = json!({"stale": stale, "unavailable": false, "prices": {"ELA": {"usd": 2.0}}});
        person.finish("prices", Ok(prices));
        person.press("send");
        person.write("send.amount", "0.5");
        person.write("send.to", OTHER);
        person.confirm();
        person.finish(
            "prepare",
            Ok(
                json!({"address": EVM, "review": payment_review(), "review_hash": HASH,
                "units": "500000000000000000", "fee_units": "21000000000000"}),
            ),
        );
        person
    };
    let mut person = with(false);
    person.must_read("The amount is worth about $1.00.");
    person.must_read("The highest fee is worth less than $0.01.");
    person.must_read("Money you send cannot be called back.");
    person.must_read("Send 0.5 ELA");
    assert!(!with(true).reads("is worth about"));
}

fn handed_over(status: &str) -> Value {
    let mut request = asked("paid", "transaction_intent");
    for (field, value) in [
        ("status", json!(status)),
        ("connector_id", json!("wallet-metamask")),
        ("proof_type", json!("siwe")),
        ("approved_at", json!(5)),
        ("unanswered", json!(true)),
        (
            "paid",
            json!(format!("0.5 ELA on Elastos Smart Chain to {OTHER}")),
        ),
    ] {
        request[field] = value;
    }
    request
}

#[test]
fn a_payment_that_nobody_knows_the_end_of_has_two_ways_out() {
    let mut home = one_wallet();
    home.requests = vec![handed_over("expired")];
    let mut person = Person::at(home);
    let row = &person.rows(List::Activity, 0, 9)[0];
    assert!(
        row.contains("Home does not know whether your wallet sent this"),
        "{row}"
    );
    assert!(
        row.contains("shop.example in Browser · 0.5 ELA on Elastos Smart Chain to"),
        "{row}"
    );
    person.event(Happening::RowOpened("activity.rows".into(), "paid".into()));
    person.must_read("If it was a payment and you pay again before you know, you could pay twice.");
    // The chain is asked about this one payment.
    person.home.slow.insert("check-activity");
    person.press("look");
    assert_eq!(person.home.said("check-activity"), [&json!({"id": "paid"})]);
    person.must_read("Home looks at the chain.");
    assert!(!person.can_press("look") && !person.can_press("not-sent"));
    person.finish("check-activity", Ok(json!({"number_used": true})));
    person.must_read("This address has sent something since then. It may be this request.");
    for (answer, words) in [
        (
            Ok(json!({"number_used": false})),
            "The chain does not have this request yet.",
        ),
        (
            Ok(json!({"number_used": null})),
            "Home could not look at the chain.",
        ),
        (
            Err(Refused::new(Why::Timeout, "")),
            "Home could not look at the chain.",
        ),
    ] {
        person.press("look");
        person.finish("check-activity", answer);
        person.must_read(words);
    }
    // Only the person can say that it was not sent, and first they read what
    // that means.
    person.press("not-sent");
    person.must_read("go back: if it was a payment, you could pay twice.");
    assert!(person.home.said("reject").is_empty());
    person.event(Happening::Left("sheet".into()));
    person.must_read("Look at the chain");
    person.press("not-sent");
    person.home.slow.insert("reject");
    person.press("not-sent");
    assert_eq!(
        person.home.said("reject"),
        [&json!({"id": "paid", "not_sent": true})]
    );
    assert!(!person.can_press("not-sent"), "it is said once");
    person.finish("reject", Ok(json!({"outcome": "not_sent"})));
    person.must_read("Ended as not sent. You can start it again");
    for (why, words) in [
        (Why::Timeout, "so the request may be ended or not."),
        (Why::Conflict, "Nothing was ended."),
    ] {
        person.event(Happening::RowOpened("activity.rows".into(), "paid".into()));
        person.press("not-sent");
        person.press("not-sent");
        person.finish("reject", Err(Refused::new(why, "x")));
        person.must_read(words);
    }
}

#[test]
fn a_completed_payment_replaces_the_not_sent_question() {
    let mut home = one_wallet();
    home.requests = vec![handed_over("expired")];
    let mut person = Person::at(home);
    person.event(Happening::RowOpened("activity.rows".into(), "paid".into()));
    person.press("not-sent");
    person.must_read("Was this request not sent?");
    person.event(Happening::ServiceChanged("wallet".into()));
    person.must_read("Was this request not sent?");
    person.home.requests = vec![completed_request("paid", "transaction_intent", HASH)];
    person.event(Happening::ServiceChanged("wallet".into()));
    person.must_read("Sent transaction");
    assert!(!person.can_press("not-sent"));
    person.event(Happening::Pressed("not-sent".into()));
    assert!(person.home.said("reject").is_empty());
    person.event(Happening::Left("sheet".into()));
    assert_eq!(person.wallet.sheet, Sheet::None);
}

/// The person's word is no proof. How much went to whom and the warning stay, until
/// the wallet says that it sent the payment.
#[test]
fn a_payment_that_the_person_gave_up_keeps_its_warning() {
    const WARNING: &str = "nobody knows how it ended";
    for sent in [false, true] {
        let mut home = one_wallet();
        let mut request = handed_over("rejected");
        request["unanswered"] = json!(false);
        request["wallet_outcome"] = json!("owner_not_sent");
        if sent {
            request["transaction_hash"] = json!(HASH);
        }
        home.requests = vec![request];
        let mut person = Person::at(home);
        person.event(Happening::RowOpened("activity.rows".into(), "paid".into()));
        person.must_read("0.5 ELA on Elastos Smart Chain to");
        assert_eq!(person.reads(WARNING), !sent);
        assert!(!person.can_press("look") && !person.can_press("not-sent"));
    }
}

#[test]
fn activity_tells_the_time_of_the_answer() {
    let at = |more: Value| {
        let mut request = asked("one", "sign_message");
        for (field, value) in more.as_object().unwrap() {
            request[field] = value.clone();
        }
        let request: crate::data::Request = serde_json::from_value(request).unwrap();
        request.at() - 1_700_000_000
    };
    assert_eq!(at(json!({})), 0);
    assert_eq!(at(json!({"rejected_at": 1_700_000_020u64})), 20);
    let late = json!({"rejected_at": 1_700_000_020u64, "completed_at": 1_700_000_030u64});
    assert_eq!(at(late), 30);
    // Written down by a clock that was put back.
    assert_eq!(at(json!({"completed_at": 1_699_999_990u64})), 0);
}

#[test]
fn activity_names_what_became_of_each() {
    let story = |more: Value| {
        let mut home = one_wallet();
        let mut request = handed_over("rejected");
        request["unanswered"] = json!(false);
        for (field, value) in more.as_object().unwrap() {
            request[field] = value.clone();
        }
        home.requests = vec![request];
        let mut person = Person::at(home);
        let icon = person.wallet.rows(List::Activity, &[0])[0]
            .clone()
            .unwrap()
            .icon;
        (person.rows(List::Activity, 0, 1)[0].clone(), icon.unwrap())
    };
    for (more, words, icon) in [
        (
            json!({"wallet_outcome": "not_asked"}),
            "Not sent. Your wallet was not asked.",
            "close",
        ),
        (
            json!({"wallet_outcome": "owner_not_sent"}),
            "You said this was not sent",
            "warning",
        ),
        (
            json!({"wallet_outcome": "owner_not_sent", "transaction_hash": HASH}),
            "You said it was not sent, but your wallet reported it as sent",
            "check",
        ),
        (
            json!({"wallet_outcome": "declined"}),
            "Wallet declined transaction request",
            "close",
        ),
        (
            json!({"status": "expired", "unanswered": true}),
            "Home does not know",
            "warning",
        ),
        // The person closed the request here, and the wallet still had it.
        (
            json!({"unanswered": true}),
            "Dismissed transaction request",
            "warning",
        ),
    ] {
        let (row, shown) = story(more.clone());
        assert!(row.contains(words), "{more}: {row}");
        assert_eq!(shown, icon, "{more}");
    }
    // Another payment has the number: a hash of this one would mislead.
    let (row, _) = story(
        json!({"status": "completed", "wallet_outcome": "number_used",
        "signed_transaction_hash": HASH}),
    );
    assert!(!row.contains(HASH), "{row}");
}

#[test]
fn a_request_that_could_take_money_is_loud() {
    let more = |danger: bool| {
        let mut more = message();
        more["danger"] = json!(danger);
        more
    };
    let mut person = waiting("browser_typed_data_sign", more(true));
    person.must_read(
        "This could take your money. A website wants you to sign something Wallet cannot explain.",
    );
    let screen = person.screen();
    let place = |id: &str| screen.iter().position(|element| element.id == id).unwrap();
    assert!(place("reject.here") < place("review.0") && place("review.3") < place("approve"));
    person.press("reject.here");
    assert_eq!(person.home.said("reject"), [&json!({"id": "r1"})]);
    let mut person = waiting("browser_personal_sign", more(false));
    assert!(!person.reads("This could take your money"));
}

#[test]
fn a_request_is_read_anew_when_it_changes_and_the_next_one_is_near() {
    let mut person = waiting("browser_personal_sign", message());
    person.event(Happening::ServiceChanged("wallet".into()));
    assert!(!person.reads("This request changed."));
    let other = json!({"review": {"parts": [{"long": "Something else"}]}, "review_hash": "0x02"});
    person.home.details.insert("r1".into(), other);
    person.event(Happening::ServiceChanged("wallet".into()));
    person.must_read("This request changed. Read it again.");
    person.must_read("Something else");
    person.home.details.insert("r2".into(), message());
    person.press("next");
    person.must_read("I agree");
    person.press("next");
    person.must_read("Something else");
}

#[test]
fn the_app_that_asked_comes_back_when_nobody_else_waits() {
    let one = || {
        let mut home = one_wallet();
        home.requests = vec![asked("r1", "browser_personal_sign")];
        home.details.insert("r1".into(), message());
        let mut person = Person::at(home);
        person.event(Happening::RowOpened("waiting".into(), "r1".into()));
        person
    };
    let mut person = one();
    person.press("reject");
    assert_eq!(person.home.opened.last().unwrap().1, "browser");
    let mut person = one();
    person.press("approve");
    person.home.settle(&json!({"id": "r1"}), "completed");
    person.finish("approve", Ok(json!({})));
    assert_eq!(person.home.opened.last().unwrap().1, "browser");
    // The passkey took longer than a press is good for: a button goes there.
    let mut person = one();
    person.press("approve");
    person.home.old_press = true;
    person.home.settle(&json!({"id": "r1"}), "completed");
    person.finish("approve", Ok(json!({})));
    assert!(person.home.opened.is_empty());
    person.must_read("Back to Browser");
    person.home.old_press = false;
    person.press("asker");
    assert_eq!(person.home.opened.last().unwrap().1, "browser");
    // Somebody else waits: Wallet stays in front.
    let mut person = waiting("browser_personal_sign", message());
    person.press("reject");
    assert!(person.home.opened.is_empty() && !person.can_press("asker"));
}

#[test]
fn a_late_answer_to_an_approval_takes_nothing_from_the_person() {
    let mut person = waiting("browser_personal_sign", message());
    person.worth(one_ela);
    person.press("approve");
    person.press("back");
    person.press("send");
    person.write("send.to", OTHER);
    person.finish("approve", Err(Refused::conflict("This request changed.")));
    person.must_read("This request changed.");
    assert!(matches!(&person.wallet.sheet, Sheet::SendForm { to, .. } if to == OTHER));
}

#[test]
fn a_payment_that_another_wallet_never_got_leaves_the_screen() {
    let more = json!({"connector_id": "wallet-metamask", "proof_type": "siwe",
        "review": payment_review(), "payload_hash": HASH});
    let mut person = waiting("transaction_intent", more);
    person.press("approve");
    person.home.settle(&json!({"id": "r1"}), "rejected");
    let why = "Your wallet was not asked, so nothing was sent.";
    person.finish("hand-over", Err(Refused::denied(why)));
    person.must_read(why);
    assert!(person.wallet.look.is_none(), "it does not wait any more");
    // Home could not check it now: that is not "cannot be shown".
    let more =
        json!({"connector_id": "wallet-metamask", "proof_type": "siwe", "review_failed": true});
    let mut person = waiting("transaction_intent", more);
    person.must_read("Home could not check this payment just now.");
    assert!(!person.can_press("approve") && person.can_press("reject"));
    person.home.details.insert(
        "r1".into(),
        json!({"connector_id": "wallet-metamask", "proof_type": "siwe",
            "review": payment_review(), "payload_hash": HASH}),
    );
    person.press("refresh");
    assert!(person.can_press("approve"));
    assert!(!person.reads("This request changed."));
}

#[test]
fn a_wallet_that_was_not_read_is_not_empty() {
    let mut home = FakeHome::default();
    home.answers.insert(
        "read".into(),
        json!({"ready": false, "note": "Unlock Home first."}),
    );
    let mut person = Person::at(home);
    person.must_read("Wallet could not read your addresses. They are not lost.");
    for words in [
        "You have no wallet yet.",
        "0 addresses",
        "Create an address",
    ] {
        assert!(!person.reads(words), "{words}");
    }
    assert!(!person.can_press("create") && !person.can_press("create.here"));
    // Before Home has answered at all, every page says so.
    let mut home = one_wallet();
    home.refuses
        .insert("read".into(), Refused::unavailable("Home is locked."));
    home.refuses
        .insert("requests".into(), Refused::unavailable("Home is locked."));
    let mut person = Person::at(home);
    person.must_read("Home is locked.");
    person.must_read("Wallet could not load Activity.");
    assert!(!person.reads("No wallet activity yet."));
    // A list from before is no reason to send.
    let mut person = Person::at(one_wallet());
    person.worth(one_ela);
    person
        .home
        .answers
        .insert("read".into(), json!({"ready": false}));
    person.event(Happening::ServiceChanged("wallet".into()));
    assert!(!person.can_press("send") && person.can_press("receive"));
}

#[test]
fn a_name_does_not_change_with_the_default_chain() {
    let named = |first: &str, second: &str, default: &str| {
        let mut home = on_two_chains();
        for (at, label) in [first, second].iter().enumerate() {
            if !label.is_empty() {
                home.accounts[at]["label"] = json!(label);
            }
        }
        home.defaults =
            vec![json!({"account_id": default, "intent": "transaction_intent", "set_at": 1})];
        Person::at(home).wallet.all[0].name.clone()
    };
    for default in ["a", "a2"] {
        assert_eq!(named("", "", default), "ELA Wallet");
        assert_eq!(named("ELA Wallet", "Trip", default), "Trip");
        assert_eq!(named("Main", "Trip", default), "Main");
    }
}

#[test]
fn a_name_that_one_chain_refused_says_where_it_holds() {
    let mut person = Person::at(on_two_chains());
    person.menu(KEY, "rename");
    person.write("name", "Main");
    person.home.refuse_second_rename = true;
    person.confirm();
    person.must_read("Renamed on Elastos Smart Chain, not on Base. Home is busy.");
    assert!(matches!(&person.wallet.sheet, Sheet::Rename { name, .. } if name == "Main"));
}

#[test]
fn a_choice_of_another_window_is_not_undone() {
    let mut person = Person::at(one_wallet());
    let view = |person: &mut Person, view: Value| {
        let mut read = person.home.wallet(&json!({})).unwrap();
        read["view"] = view;
        person.home.answers.insert("read".into(), read);
        person.event(Happening::ServiceChanged("wallet".into()));
    };
    view(&mut person, json!({"hidden": true, "currency": "ela"}));
    assert!(person.wallet.hidden);
    person.press("hide");
    assert_eq!(person.home.said("view"), [&json!({"hidden": false})]);
    // Home could not keep a choice: it holds here until Wallet is closed.
    person
        .home
        .refuses
        .insert("view".into(), Refused::unavailable("full"));
    person.press("hide");
    view(&mut person, json!({"hidden": false, "currency": "ela"}));
    assert!(person.wallet.hidden);
    person.home.refuses.remove("view");
    person.event(Happening::Chosen("currency".into(), vec!["btc".into()]));
    view(&mut person, json!({"hidden": false, "currency": "btc"}));
    assert!(person.wallet.hidden);
    assert_eq!(person.wallet.currency.key(), "btc");
    view(&mut person, json!({"hidden": false, "currency": "usd"}));
    assert!(person.wallet.hidden);
    assert_eq!(person.wallet.currency.key(), "usd");
}

#[test]
fn a_new_wallet_stands_in_view_and_a_phone_is_offered() {
    let mut person = Person::at(one_wallet());
    person.press("connect.metamask");
    person.finish("connect", Err(Refused::denied("You said no.")));
    person.press("phone");
    let (_, app, start) = person.home.opened.pop().unwrap();
    assert_eq!(
        (app.as_str(), start),
        ("wallet-walletconnect", json!({"start": "1"}))
    );
    assert!(!person.can_press("phone"));
    person.press("connect.metamask");
    person
        .home
        .accounts
        .push(linked("m", ESC, OTHER, "wallet-metamask", "Rabby"));
    person.finish("connect", Ok(json!({})));
    let shown = |person: &mut Person, id: &str| {
        let list = person.screen().into_iter().find(|it| it.id == id);
        match list.map(|it| it.body) {
            Some(Body::Rows(rows)) => rows.show,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(shown(&mut person, "signers.metamask"), Some(0));
    person.start(json!({"wallet_entry": format!("{ESC}:{OTHER}")}));
    assert_eq!(shown(&mut person, "addresses"), Some(2));
    // Once. When the list changes later, the person stays where they are.
    person.event(Happening::ServiceChanged("wallet".into()));
    assert_eq!(shown(&mut person, "addresses"), Some(2));
    person
        .home
        .accounts
        .push(built_in("late", ESC, &OTHER.replace('2', "5")));
    person.event(Happening::ServiceChanged("wallet".into()));
    assert_eq!(shown(&mut person, "addresses"), None);
}

#[test]
fn a_site_needs_an_address_of_home() {
    let mut home = one_wallet();
    home.accounts
        .push(linked("m", ESC, OTHER, "wallet-metamask", "Rabby"));
    let mut person = Person::at(home);
    person.must_read("Send, and sites in Browser, need one of these.");
    person.menu(&format!("metamask:eip155:{OTHER}"), "default");
    person.must_read(
        "Rabby is now the default for transactions. Sites in Browser need a built-in address.",
    );
    person.menu(KEY, "default");
    person.must_read("ELA Wallet is now the default for transactions.");
    assert!(!person.reads("need a built-in address"));
}

/// The screens that `scripts/wallet-screens-smoke.mjs` draws in a real browser.
/// After a change: `UPDATE_WALLET_SCREENS=1 cargo test gallery -- --nocapture`
/// prints the new `tests/screens.json`.
#[test]
fn gallery() {
    let mut shown: Vec<Value> = Vec::new();
    let mut keep = |name: &str, person: &mut Person| {
        for list in [
            "addresses",
            "waiting",
            "activity.rows",
            "send.from",
            "signers.built-in",
            "signers.metamask",
            "signers.unisat",
        ] {
            let list = List::named(list).unwrap();
            let (version, count) = (
                person.wallet.lists.version(list),
                person.wallet.length(list),
            );
            if count > 0 {
                person.event(Happening::RowsWanted(
                    list.id().into(),
                    version,
                    0,
                    count.min(50),
                ));
            }
        }
        let mut rows = serde_json::Map::new();
        let elements = person.screen();
        for part in std::mem::take(&mut person.home.parts) {
            if elements.iter().any(|element| element.id == part.id) {
                let part = (part.id, json!({"version": part.version, "rows": part.rows}));
                rows.insert(part.0, part.1);
            }
        }
        shown.push(json!({"name": name, "elements": elements, "rows": rows}));
    };
    let mut person = Person::at(FakeHome::default());
    keep("empty", &mut person);
    person.press("create");
    keep("create", &mut person);

    let mut home = one_wallet();
    home.accounts
        .push(linked("m", ESC, OTHER, "wallet-metamask", "Rabby"));
    home.sign_in
        .push(json!({"address": OTHER, "chain_namespace": ESC, "connector": "wallet-metamask"}));
    let transfer = "Sign in to shop.example\n\nThis asks for nothing else.\nNumber: 48151623";
    home.requests = vec![
        asked("r1", "browser_personal_sign"),
        asked("r2", "transaction_intent"),
    ];
    for (at, status) in ["completed", "rejected", "expired", "completed"]
        .iter()
        .enumerate()
    {
        let mut old = asked(&format!("old{at}"), "transaction_intent");
        old["status"] = json!(status);
        if at == 3 {
            old["transaction_hash"] = json!(HASH);
        }
        home.requests.push(old);
    }
    home.details.insert(
        "r1".into(),
        json!({"review_hash": HASH, "review": {"parts": [
        {"heading": "Message"}, {"long": transfer}, {"note": "The site sent this text as hex."}]}}),
    );
    let mut call = payment_review();
    call["parts"] = json!([
        {"heading": "Instruction to a contract"},
        {"warning": "This tells a contract to do something. It can move your tokens. Wallet cannot explain what it does."},
        call["parts"][1], {"heading": "The instruction"}, {"long": format!("0x{}", "a9059cbb".repeat(40))}]);
    home.details
        .insert("r2".into(), json!({"review_hash": HASH, "review": call}));
    let mut person = Person::at(home);
    person.worth(one_ela);
    keep("wallet", &mut person);
    person.event(Happening::RowOpened("waiting".into(), "r1".into()));
    keep("message", &mut person);
    person.event(Happening::RowOpened("waiting".into(), "r2".into()));
    keep("instruction", &mut person);
    person.press("back");
    for tab in Tab::ALL {
        person.event(Happening::PageShown("pages".into(), tab.id().into()));
        if tab != Tab::Wallet {
            keep(tab.id(), &mut person);
        }
    }
    person.event(Happening::PageShown(
        "pages".into(),
        Tab::Wallet.id().into(),
    ));
    person.press("receive");
    keep("receive", &mut person);
    person.event(Happening::Left("sheet".into()));
    person.menu(KEY, "delete");
    keep("delete", &mut person);
    person.event(Happening::Left("sheet".into()));
    person.press("send");
    keep("send", &mut person);
    person.write("send.amount", "abc");
    person.confirm();
    keep("send-form", &mut person);
    let mut person = at_the_payment();
    keep("payment", &mut person);
    person.press("pay");
    keep("sending", &mut person);
    person.finish(
        "send",
        Ok(json!({"state": "sent", "transaction_hash": HASH})),
    );
    keep("sent", &mut person);

    let mut home = one_wallet();
    let mut danger = asked("r1", "browser_typed_data_sign");
    danger["proof_type"] = json!("managed_evm");
    home.requests = vec![handed_over("expired"), danger];
    home.details.insert(
        "r1".into(),
        json!({"review_hash": HASH, "danger": true, "review": {"parts": [
            {"heading": "Data"}, {"facts": [{"label": "spender (address)", "value": OTHER}]},
            {"warning": "Signing can allow a contract to move your tokens."}]}}),
    );
    let mut person = Person::at(home);
    person.worth(one_ela);
    person.event(Happening::RowOpened("waiting".into(), "r1".into()));
    keep("danger", &mut person);
    person.press("back");
    let activity = Tab::Activity.id().into();
    person.event(Happening::PageShown("pages".into(), activity));
    keep("unanswered", &mut person);
    person.event(Happening::RowOpened("activity.rows".into(), "paid".into()));
    keep("unanswered-open", &mut person);
    person.press("not-sent");
    keep("not-sent", &mut person);
    person.event(Happening::Left("sheet".into()));
    person.event(Happening::Left("sheet".into()));
    person.menu(KEY, "rename");
    keep("rename", &mut person);
    person.event(Happening::Left("sheet".into()));
    person.press("create.here");
    person.press("create.bitcoin");
    keep("create-form", &mut person);
    let mut person = Person::at(one_wallet());
    person.home.answers.insert("access".into(), json!({
        "needs": [{"host": "chain.example", "purpose": "balances", "network": "esc-mainnet"}], "can_allow": true}));
    person.worth(|_, _| json!({"state": "refused"}));
    keep("permission", &mut person);
    // What Wallet itself shows once Home has connected a wallet of this browser.
    for (kind, chain, address, name) in [
        ("metamask", ESC, OTHER, "MetaMask"),
        ("unisat", BITCOIN, OTHER_BITCOIN, "UniSat"),
    ] {
        let mut person = Person::at(FakeHome::default());
        person.press("connect");
        person.press(&format!("connect.{kind}"));
        let connector = format!("wallet-{kind}");
        let account = linked(kind, chain, address, &connector, name);
        person.home.accounts.push(account);
        person.finish("connect", Ok(json!({})));
        person.must_read("Your wallet is connected.");
        keep(&format!("connected-{kind}"), &mut person);
    }

    // One screen on each line.
    let lines: Vec<String> = shown.iter().map(Value::to_string).collect();
    let now = format!("[\n{}\n]\n", lines.join(",\n"));
    if std::env::var_os("UPDATE_WALLET_SCREENS").is_some() {
        println!("SCREENS BEGIN\n{now}SCREENS END");
        return;
    }
    let kept = include_str!("../tests/screens.json");
    assert!(
        kept == now,
        "a screen changed; see the note above this test"
    );
}

#[test]
fn a_browser_wallet_ending_has_its_words_and_connect_tries_again() {
    let cases = [
        (
            "metamask",
            "This browser has no such wallet. Install it, or use another browser.",
            "use a wallet on your phone. Then try again.",
            true,
        ),
        (
            "unisat",
            "This browser has no UniSat. Install it, or use another browser.",
            "This browser has no UniSat. Install it, or use a wallet on your phone.",
            true,
        ),
        (
            "metamask",
            "Choose the wallet.",
            "This browser has several wallets. Choose one in Home's question, then try again.",
            false,
        ),
        (
            "metamask",
            "This wallet is not there any more. Try again.",
            "This wallet is not there any more. Try again.",
            true,
        ),
        (
            "metamask",
            "Wallet account changed before signing.",
            "Switch to the connected account, then try again.",
            false,
        ),
        (
            "unisat",
            "Switch UniSat to Bitcoin mainnet.",
            "Your wallet is on another chain. Switch it, then try again.",
            false,
        ),
        (
            "metamask",
            "You said no. Nothing was changed.",
            "Nothing was connected. Try again when you are ready.",
            true,
        ),
        (
            "metamask",
            "Your wallet was not connected. Try again.",
            "Your wallet could not be connected. Try again.",
            true,
        ),
    ];
    for (wallet, said, words, phone) in cases {
        let mut person = Person::at(FakeHome::default());
        person.press("connect");
        person.press(&format!("connect.{wallet}"));
        person.finish("connect", Err(Refused::denied(said)));
        person.must_read(said);
        person.must_read(words);
        assert_eq!(person.can_press("phone"), phone, "{said}");
        assert!(
            person.can_press(&format!("connect.{wallet}")),
            "Connect tries again after {said}"
        );
        person.press(&format!("connect.{wallet}"));
        person.finish("connect", Ok(json!({})));
        person.must_read("Your wallet is connected.");
        assert!(!person.reads(words), "a later yes takes the ending away");
    }
}

#[test]
fn marketplace_opens_the_named_wallet_without_connecting_it() {
    let mut person = Person::at(FakeHome::default());
    person.wallet.phone = true;
    for name in ["unisat", "metamask", "walletconnect"] {
        person.start(json!({"connect": format!("wallet-{name}")}));
        assert_eq!(person.wallet.tab, Tab::Signers);
        assert!(!person.can_press("phone"));
        for method in ["unisat", "metamask", "walletconnect"] {
            assert_eq!(
                person.can_press(&format!("connect.{method}")),
                method == name
            );
        }
        assert!(person.home.opened.is_empty());
        assert!(person.home.task("connect").is_none());
        person.press("all-wallets");
        assert!(person.can_press("connect.unisat") && person.can_press("connect.metamask"));
    }
}

#[test]
fn two_marketplace_requests_say_which_pass_and_which_action_before_opening() {
    let mut home = one_wallet();
    let reasons = [
        "Buy the pass of notes",
        "Put the pass of sketch up for sale",
    ];
    for (index, reason) in reasons.iter().enumerate() {
        let mut row = asked(&format!("r{index}"), "transaction_intent");
        row["capsule_id"] = json!("marketplace");
        row["requesting_app_name"] = json!("Marketplace");
        row["requesting_origin"] = Value::Null;
        row["reason"] = json!(reason);
        home.requests.push(row);
    }
    let mut person = Person::at(home);
    let rows = person.rows(List::Waiting, 0, 2);
    for reason in reasons {
        assert_eq!(rows.iter().filter(|row| row.contains(reason)).count(), 1);
    }
}
