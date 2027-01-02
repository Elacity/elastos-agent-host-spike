//! Every screen of the app and everything a person does on it, against a Home
//! that answers as the real service does.

use std::collections::VecDeque;
use std::future::Future;

use serde_json::{json, Value};

use crate::app::{Home, Inbox, Phase};
use crate::page;
use crate::ui::elements::{Body, Look, ShownOn, TextRole};
use crate::ui::screen::{Ending, Event, Happening, WindowWidth};
use crate::ui::types::{MomentLook, Span, Tone};
use crate::{BusError, Element, RowsPart};

/// Home answers at once here, so nothing waits.
fn drive<T>(future: impl Future<Output = T>) -> T {
    let mut future = std::pin::pin!(future);
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    match future.as_mut().poll(&mut context) {
        std::task::Poll::Ready(value) => value,
        std::task::Poll::Pending => {
            panic!("the app waits for something that this Home does not give")
        }
    }
}

/// The person's Inbox in Home, as the service `inbox` answers for it.
#[derive(Default)]
struct FakeHome {
    entries: Vec<Value>,
    pending: Option<usize>,
    after_dismiss: Option<Value>,
    calls: Vec<(String, Value)>,
    asked: Vec<Value>,
    /// What Home says after a question, for the next one asked.
    told: Value,
    /// What a person reads, without the marks round the words of others.
    screens: Vec<Vec<Element>>,
    parts: Vec<RowsPart>,
    /// What this app sent last.
    marked: Vec<Element>,
    marked_part: Option<RowsPart>,
    opened: Vec<(Option<u64>, String, Value)>,
    badge: Option<u32>,
    /// Refusals for the next calls of an operation.
    refuse: VecDeque<(&'static str, BusError)>,
    /// How many entries one part has.
    most: usize,
    /// Questions that Home still asks for nothing.
    over: Vec<Value>,
    taken_back: Vec<u64>,
    looks: u64,
}

impl FakeHome {
    fn with(entries: Vec<Value>) -> Self {
        Self {
            entries,
            most: 500,
            ..Self::default()
        }
    }

    fn refusal(&mut self, operation: &str) -> Option<BusError> {
        let place = self
            .refuse
            .iter()
            .position(|(name, _)| *name == operation)?;
        self.refuse.remove(place).map(|(_, refusal)| refusal)
    }

    fn list(&mut self, params: &Value) -> Result<Value, BusError> {
        let from = params["from"].as_u64().unwrap_or_default() as usize;
        if params.get("at").is_none() {
            self.looks += 1;
        } else if params["at"] != json!(format!("look-{}", self.looks)) {
            return Err(BusError::Conflict(
                "The list changed. Read it again.".into(),
            ));
        }
        let entries: Vec<_> = self
            .entries
            .iter()
            .skip(from)
            .take(self.most)
            .cloned()
            .collect();
        let next = from + entries.len();
        let of = |name: &str, value: Value| {
            self.entries
                .iter()
                .filter(|entry| entry[name] == value)
                .count()
        };
        let mut answer = json!({
            "at": format!("look-{}", self.looks), "total": self.entries.len(), "pending": self.pending.unwrap_or(self.entries.len()),
            "attention": of("severity", "attention".into()), "unread": of("read", false.into()), "entries": entries,
        });
        if next < self.entries.len() {
            answer["next"] = next.into();
        }
        if !self.over.is_empty() {
            answer["over"] = json!(self.over);
        }
        Ok(answer)
    }

    fn call(&mut self, operation: &str, params: &Value) -> Result<Value, BusError> {
        if let Some(refusal) = self.refusal(operation) {
            return Err(refusal);
        }
        match operation {
            "list" => self.list(params),
            "seen" => {
                let ids = params["ids"].as_array().unwrap();
                assert!(ids.len() <= 500, "Home takes 500 at once");
                let marks = params["marks"].as_array().unwrap();
                assert_eq!(ids.len(), marks.len(), "each with what was shown");
                let mut changed = Vec::new();
                for entry in &mut self.entries {
                    let Some(place) = ids.iter().position(|id| *id == entry["id"]) else {
                        continue;
                    };
                    if marks[place] != entry["mark"] {
                        changed.push(entry["id"].clone());
                        continue;
                    }
                    entry["read"] = true.into();
                    entry["reads"] = false.into();
                }
                Ok(match changed.is_empty() {
                    true => json!({}),
                    false => json!({ "changed": changed }),
                })
            }
            "dismiss" | "refuse" => {
                let entry = self
                    .entries
                    .iter()
                    .find(|entry| entry["id"] == params["id"]);
                if entry.is_some_and(|entry| entry["mark"] != params["mark"]) {
                    let why = "This request changed after it was shown.";
                    return Err(BusError::Conflict(why.into()));
                }
                self.entries.retain(|entry| entry["id"] != params["id"]);
                if operation == "dismiss" {
                    self.entries.extend(self.after_dismiss.take());
                }
                Ok(if operation == "refuse" {
                    json!({ "message": "Request declined." })
                } else {
                    json!({})
                })
            }
            other => panic!("the app called {other}"),
        }
    }

    fn screen(&self) -> &[Element] {
        self.screens.last().unwrap()
    }

    fn body(&self, id: &str) -> Option<&Body<'static>> {
        self.screen()
            .iter()
            .find(|element| element.id == id)
            .map(|element| &element.body)
    }

    fn named(&self, start: &str) -> Vec<String> {
        let ids = self.screen().iter().map(|element| element.id.clone());
        ids.filter(|id| id.starts_with(start)).collect()
    }

    /// The words of the pane with the open request, one line for each element.
    fn pane(&self) -> String {
        self.words_in(|parent| {
            ["request", "request.facts", "request.signs", "answers"].contains(&parent)
        })
    }

    /// The words of the requests that stand with their buttons on a phone.
    fn cards(&self) -> String {
        self.words_in(|parent| parent.starts_with("card"))
    }

    fn words_in(&self, of: impl Fn(&str) -> bool) -> String {
        let words = self.screen().iter().filter_map(|element| {
            let parent = element.parent.as_deref()?;
            if element.shown_on == ShownOn::PhoneOnly || !of(parent) {
                return None;
            }
            Some(match &element.body {
                Body::Text(text) => text
                    .spans
                    .iter()
                    .map(|span| match span.when {
                        Some(when) => format!("<{}>", when.at_ms),
                        None => span.text.clone(),
                    })
                    .collect(),
                Body::Status(status) => status.text.clone(),
                Body::Button(button) => format!("[{}]", button.label),
                Body::Badge(badge) => badge.label.clone(),
                _ => return None,
            })
        });
        words.collect::<Vec<_>>().join("\n")
    }

    fn status(&self) -> (String, Tone) {
        match self.body("side.status") {
            Some(Body::Status(status)) => (status.text.clone(), status.tone),
            other => panic!("no status but {other:?}"),
        }
    }

    fn list_state(&self) -> (u64, u32, Vec<String>, Option<u32>) {
        match self.body(page::LIST) {
            Some(Body::Rows(rows)) => (rows.version, rows.total, rows.chosen.clone(), rows.show),
            other => panic!("no list but {other:?}"),
        }
    }

    fn main_shown(&self) -> bool {
        matches!(self.body(page::PANES), Some(Body::Split(split)) if split.main_shown)
    }

    fn calls_of(&self, operation: &str) -> Vec<&Value> {
        let calls = self.calls.iter().filter(|(name, _)| name == operation);
        calls.map(|(_, params)| params).collect()
    }
}

impl Home for FakeHome {
    async fn allow(&mut self) -> Result<(), BusError> {
        self.refusal("allow").map_or(Ok(()), Err)
    }

    async fn show(&mut self, screen: Vec<Element>) -> Result<(), BusError> {
        check(&screen);
        self.marked.clone_from(&screen);
        self.screens.push(screen.into_iter().map(read).collect());
        Ok(())
    }

    async fn rows(&mut self, part: RowsPart) -> Result<(), BusError> {
        self.marked_part = Some(part.clone());
        let mut part = part;
        for spans in part.rows.iter_mut().flat_map(|row| &mut row.cells) {
            unmark(spans);
        }
        self.parts.push(part);
        Ok(())
    }

    async fn inbox(&mut self, operation: &str, params: Value) -> Result<Value, BusError> {
        self.calls.push((operation.into(), params.clone()));
        self.call(operation, &params)
    }

    async fn ask_person(&mut self, params: Value) -> Result<u64, BusError> {
        if let Some(refusal) = self.refusal("answer") {
            return Err(refusal);
        }
        self.asked.push(params);
        Ok(self.asked.len() as u64)
    }

    async fn take_back(&mut self, task: u64) {
        self.taken_back.push(task);
    }

    async fn told(&mut self, _task: u64) -> Result<Value, BusError> {
        Ok(self.told.clone())
    }

    async fn open(&mut self, press: Option<u64>, app: &str, start: &Value) -> Result<(), BusError> {
        if let Some(refusal) = self.refusal("open") {
            return Err(refusal);
        }
        self.opened.push((press, app.into(), start.clone()));
        Ok(())
    }

    async fn badge(&mut self, count: u32) -> Result<(), BusError> {
        self.badge = Some(count);
        Ok(())
    }
}

fn unmark(spans: &mut [Span]) {
    for span in spans {
        span.text = without_marks(&span.text);
    }
}

fn without_marks(text: &str) -> String {
    text.replace(['\u{2068}', '\u{2069}'], "")
}

/// An element as a person reads it.
fn read(mut element: Element) -> Element {
    match &mut element.body {
        Body::Text(text) => unmark(&mut text.spans),
        Body::Status(status) => status.text = without_marks(&status.text),
        Body::Button(button) => button.label = without_marks(&button.label),
        Body::Group(group) => group.label = without_marks(&group.label),
        _ => {}
    }
    element
}

/// The limits and the shape that docs/UI_V03.md names.
fn check(screen: &[Element]) {
    let (mut ids, mut bytes) = (Vec::<&str>::new(), 0);
    assert!(screen.len() <= 2_000);
    for element in screen {
        let id = element.id.as_str();
        let plain = |ch: char| ch.is_ascii_lowercase() || ch.is_ascii_digit() || "._-".contains(ch);
        assert!(
            (1..=64).contains(&id.len()) && id.chars().all(plain),
            "the id {id}"
        );
        assert!(!ids.contains(&id), "{id} is there twice");
        if let Some(parent) = &element.parent {
            assert!(ids.contains(&parent.as_str()), "{parent} stands after {id}");
        }
        ids.push(id);
        bytes += 128;
        let label = match &element.body {
            Body::Button(button) => &button.label,
            Body::Badge(badge) => &badge.label,
            Body::Rows(rows) => &rows.label,
            Body::Choice(choice) => &choice.label,
            Body::Text(text) => {
                let length: usize = text.spans.iter().map(|span| span.text.len()).sum();
                assert!(length <= 64 * 1024 && text.spans.len() <= 1_000, "{id}");
                bytes += length;
                continue;
            }
            Body::Status(status) => {
                assert!(status.text.len() <= 1_000, "{id}");
                continue;
            }
            Body::Split(split) => {
                let children = screen
                    .iter()
                    .filter(|child| child.parent.as_deref() == Some(id));
                assert_eq!(children.count(), 2, "a split has two panes");
                assert!(!split.side_label.is_empty() && !split.main_label.is_empty());
                continue;
            }
            _ => continue,
        };
        assert!(
            (1..=200).contains(&label.len()),
            "{id} has the label {label:?}"
        );
    }
    assert!(bytes <= 512 * 1024, "one screen has at most 512 KiB");
}

fn request(id: &str) -> Value {
    json!({
        "id": id, "kind": "contact_request", "title": format!("{id} wants to add you"), "outside": [id],
        "body": "Accepting adds them to People.", "severity": "attention", "read": false, "at": 5_000, "mark": format!("{id:0>12}ffff"),
        "answers": [
            { "id": "accept", "label": "Accept", "says": "yes", "asks": true, "look": "primary" },
            { "id": "decline", "label": "Decline", "says": "no", "asks": false, "look": "danger" },
        ],
        "opens": [{ "label": "Open People", "app": "people", "start": {} }],
    })
}

fn news(id: &str) -> Value {
    json!({
        "id": id, "kind": "direct_message", "title": "New message", "body": "Mona sent you a message.", "severity": "info",
        "read": false, "reads": true, "dismiss": true, "at": 4_000, "mark": format!("{id:0>12}ffff"), "answers": [],
    })
}

struct Desk {
    home: FakeHome,
    inbox: Inbox,
    press: u64,
}

impl Desk {
    fn new(home: FakeHome) -> Self {
        let mut desk = Self {
            home,
            inbox: Inbox::default(),
            press: 0,
        };
        drive(desk.inbox.start(&mut desk.home)).unwrap();
        desk
    }

    /// The window in front of the person, on a desk.
    fn open(entries: Vec<Value>) -> Self {
        let mut desk = Self::new(FakeHome::with(entries));
        desk.tell(Happening::WindowShown(WindowWidth::Wide));
        desk
    }

    fn event(&mut self, press: Option<u64>, what: Happening) {
        let event = Event {
            window: 0,
            revision: 1,
            press,
            what,
        };
        drive(self.inbox.event(&mut self.home, event)).unwrap();
    }

    fn tell(&mut self, what: Happening) {
        self.event(None, what);
    }

    /// Presses the button with this label in the pane of the open request.
    fn press(&mut self, label: &str) {
        let button = self
            .home
            .screen()
            .iter()
            .find_map(|element| match &element.body {
                Body::Button(button) if button.label == label && button.enabled => {
                    Some(element.id.clone())
                }
                _ => None,
            });
        let id = button.unwrap_or_else(|| panic!("no button {label} in {}", self.home.pane()));
        // A person reads before they press.
        self.inbox.seen_by_now();
        self.press_at_once(id);
    }

    fn press_at_once(&mut self, id: String) {
        self.press += 1;
        self.event(Some(self.press), Happening::Pressed(id));
    }

    /// `all`, or `review` for what needs an answer.
    fn show_list(&mut self, which: &str) {
        self.tell(Happening::Chosen((page::FILTER.into(), vec![which.into()])));
    }

    fn choose(&mut self, key: &str) {
        self.tell(Happening::RowOpened((page::LIST.into(), key.into())));
    }

    fn start_value(&mut self, id: &str) {
        let start = json!({ "notification_id": id }).to_string();
        drive(self.inbox.message(&mut self.home, start.as_bytes())).unwrap();
    }
}

#[test]
fn an_empty_inbox_says_so() {
    let desk = Desk::open(vec![]);
    let waiting = matches!(&desk.home.screens[0][0].body, Body::Status(status) if status.text == "Loading your Inbox.");
    assert!(waiting, "something stands there before Home has answered");
    assert_eq!(desk.home.pane(), "No requests");
    assert_eq!(desk.home.status(), (String::new(), Tone::Neutral));
    assert!(
        matches!(desk.home.body(page::LIST), Some(Body::Rows(rows)) if rows.total == 0 && rows.empty == "No requests")
    );
    assert_eq!(desk.home.badge, Some(0));
    assert!(desk.home.calls_of("seen").is_empty());
}

/// Home puts the question of an app over that app only with the page of Inbox.
/// Where this app is the Inbox, the question stands here and nowhere else.
#[test]
fn a_question_that_an_app_asked_stands_here() {
    let mut inline = request("ann");
    inline["elsewhere"] = json!(true);
    let mut desk = Desk::open(vec![request("bob"), inline]);
    assert_eq!(desk.home.list_state().1, 2);
    assert_eq!(desk.home.badge, Some(2));
    desk.start_value("ann");
    assert!(desk.home.pane().contains("ann wants"));
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(desk.home.pane().contains("ann wants"));
}

#[test]
fn the_newest_request_is_open_with_everything_it_says() {
    let desk = Desk::open(vec![request("ann"), news("n1")]);
    let pane = "ann wants to add you\nReview\nNew\n<5000>\nAccepting adds them to People.\n[Open People]\n[Accept]\n[Decline]";
    assert_eq!(desk.home.pane(), pane);
    assert_eq!(desk.home.status().0, "2 pending.");
    assert_eq!(desk.home.badge, Some(1));
    // The name from outside is a span of its own.
    let Some(Body::Text(title)) = desk.home.body("request.title") else {
        panic!()
    };
    let spans: Vec<_> = title.spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(
        (title.role, spans),
        (TextRole::Heading(1), vec!["ann", " wants to add you"])
    );
    let looks: Vec<_> = desk
        .home
        .screen()
        .iter()
        .filter_map(|element| match &element.body {
            Body::Button(button) if element.parent.as_deref() == Some("answers") => {
                Some(button.look)
            }
            _ => None,
        })
        .collect();
    assert_eq!(looks, [Look::Plain, Look::Primary, Look::Danger]);
    // Being shown reads the news, and not what waits for an answer.
    assert_eq!(
        desk.home.calls_of("seen"),
        [&json!({ "ids": ["n1"], "marks": ["0000000000n1ffff"] })]
    );
}

#[test]
fn home_gets_the_rows_it_asks_for_and_none_of_an_earlier_list() {
    let mut desk = Desk::open((0..450).map(|at| request(&format!("r{at}"))).collect());
    let (version, total, chosen, _) = desk.home.list_state();
    assert_eq!((total, chosen), (450, vec!["r0".to_string()]));
    let ask =
        |version, first, count| Happening::RowsWanted((page::LIST.into(), version, first, count));
    desk.tell(ask(version, 400, 200));
    desk.tell(ask(version + 1, 0, 10));
    desk.tell(Happening::RowsWanted(("other".into(), version, 0, 10)));
    let [part] = desk.home.parts.as_slice() else {
        panic!("{} parts", desk.home.parts.len())
    };
    assert_eq!(
        (part.first, part.rows.len(), part.version),
        (400, 50, version)
    );
    let row = &part.rows[0];
    assert_eq!(row.key, "r400");
    let [title, second] = row.cells.as_slice() else {
        panic!("{} cells", row.cells.len())
    };
    assert_eq!(title[0].text, "r400");
    assert_eq!(second[0].when.unwrap().at_ms, 5_000);
    let words: String = second.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(words, " · Accepting adds them to People.");
    let badges: Vec<_> = row
        .badges
        .iter()
        .map(|badge| badge.label.as_str())
        .collect();
    assert_eq!(badges, ["New"]);
}

#[test]
fn leaving_a_contact_request_keeps_it_for_later() {
    let mut desk = Desk::open(vec![request("ann")]);
    desk.tell(Happening::WindowHidden);
    desk.tell(Happening::WindowShown(WindowWidth::Wide));
    assert!(desk.home.calls_of("refuse").is_empty());
    assert!(desk.home.asked.is_empty());
    desk.choose("ann");
    desk.press("Accept");
    assert_eq!(desk.home.asked[0]["id"], "ann");
}

#[test]
fn a_no_goes_to_home_with_the_content_the_person_read() {
    let mut desk = Desk::open(vec![request("ann"), request("bob")]);
    desk.press("Decline");
    let params = json!({ "id": "ann", "answer": "decline", "mark": "000000000annffff" });
    assert_eq!(desk.home.calls_of("refuse"), [&params]);
    assert!(desk.home.asked.is_empty(), "a no needs no question");
    // The request is gone, its answer stands there, and no other one opened.
    assert_eq!(desk.home.pane(), "ann wants to add you\nRequest declined.");
    let (_, total, chosen, _) = desk.home.list_state();
    assert_eq!((total, chosen), (1, vec![]));
    desk.choose("bob");
    assert!(desk.home.pane().starts_with("bob wants to add you"));
}

#[test]
fn a_yes_is_given_in_homes_question_and_never_by_the_app() {
    let mut desk = Desk::open(vec![request("ann")]);
    desk.press("Accept");
    let params = json!({ "id": "ann", "answer": "accept", "mark": "000000000annffff" });
    assert_eq!(desk.home.asked, [params]);
    assert!(desk.home.calls_of("refuse").is_empty());
    assert!(desk.home.pane().ends_with("Home asks you now."));
    // While Home asks, no second answer goes out.
    let buttons = desk.home.named("answer.");
    let free = |home: &FakeHome, id: &str| matches!(home.body(id), Some(Body::Button(button)) if button.enabled);
    assert!(!buttons.is_empty() && buttons.iter().all(|id| !free(&desk.home, id)));
    desk.event(Some(9), Happening::Pressed(buttons[1].clone()));
    assert!(desk.home.calls_of("refuse").is_empty());

    // Another task of nobody changes nothing.
    desk.tell(Happening::Ended((77, Ending::Done(1))));
    assert!(desk.home.pane().ends_with("Home asks you now."));
    desk.home.told = json!({ "message": "Contact added." });
    desk.home.entries.clear();
    desk.tell(Happening::Ended((1, Ending::Done(30))));
    assert_eq!(desk.home.pane(), "ann wants to add you\nContact added.");
}

/// What was allowed can be opened right after, in both places where the
/// answer stands.
#[test]
fn after_a_yes_the_person_goes_on_to_the_app_they_allowed() {
    let opens = json!({ "label": "Open Browser", "app": "browser", "start": {} });
    for gone in [false, true] {
        let mut desk = Desk::open(vec![request("browser"), request("bob")]);
        desk.press("Accept");
        desk.home.told = json!({ "message": "Browser can open websites.", "opens": opens });
        if gone {
            desk.home.entries.remove(0);
        }
        desk.tell(Happening::Ended((1, Ending::Done(1))));
        assert!(desk.home.pane().contains("Browser can open websites."));
        desk.home
            .refuse
            .push_back(("open", BusError::Denied("Try again.".into())));
        desk.press("Open Browser");
        assert!(desk.home.pane().contains("Try again."));
        desk.press("Open Browser");
        assert_eq!(
            desk.home.opened,
            [(Some(3), "browser".to_string(), json!({}))]
        );
    }
}

/// The person reads another request while Home asks about the first one.
#[test]
fn an_answer_that_comes_later_does_not_take_the_place_of_another_request() {
    let mut desk = Desk::open(vec![request("ann"), request("bob")]);
    desk.press("Accept");
    desk.choose("bob");
    desk.home.told = json!({ "message": "Contact added." });
    desk.home.entries.remove(0);
    desk.tell(Happening::Ended((1, Ending::Done(1))));
    assert!(desk.home.pane().starts_with("bob"));
    assert_eq!(
        desk.home.status(),
        ("ann wants to add you: Contact added.".into(), Tone::Good)
    );
}

/// The answer can take long, and the list hears first that the request is gone.
#[test]
fn an_answer_names_a_request_that_left_the_list_before_it() {
    let mut desk = Desk::open(vec![request("ann"), request("bob")]);
    desk.press("Accept");
    desk.home.entries.remove(0);
    desk.tell(Happening::ServiceChanged("inbox".into()));
    desk.home.told = json!({ "message": "Contact added." });
    desk.tell(Happening::Ended((1, Ending::Done(1))));
    assert_eq!(desk.home.pane(), "ann wants to add you\nContact added.");
}

/// Without an answer in time it can have been done, so the list is read again.
#[test]
fn no_answer_in_time_shows_what_is_there_now() {
    let mut desk = Desk::open(vec![request("ann"), request("bob")]);
    desk.press("Accept");
    desk.home.entries.remove(0);
    desk.tell(Happening::Ended((
        1,
        Ending::Failed(BusError::Timeout("Home gave no answer in time".into())),
    )));
    assert_eq!(
        desk.home.pane(),
        "ann wants to add you\nHome gave no answer in time"
    );
    assert_eq!(desk.home.list_state().1, 1, "ann is not listed any more");
}

#[test]
fn cancelling_a_question_shows_when_the_request_changed() {
    for refreshed in [false, true] {
        for ending in [
            Ending::Failed(BusError::Denied("the person said no".into())),
            Ending::Cancelled,
            Ending::Failed(BusError::Timeout("the person did not answer".into())),
        ] {
            let mut desk = Desk::open(vec![request("ann")]);
            desk.press("Accept");
            desk.home.entries[0]["body"] = "Something else is asked now.".into();
            desk.home.entries[0]["mark"] = "eeeeeeeeeeeeffff".into();
            if refreshed {
                desk.tell(Happening::ServiceChanged("inbox".into()));
            }
            desk.tell(Happening::Ended((1, ending)));
            let pane = desk.home.pane();
            assert!(pane.contains("Something else is asked now."));
            assert!(
                pane.ends_with(
                    "This request changed after it was shown. Review it again, then answer."
                ),
                "{pane}"
            );
            assert!(!pane.contains("Nothing was changed."));
        }
    }
}

#[test]
fn cancelling_allow_uses_the_permission_home_asked_about() {
    for app in ["browser", "walletconnect"] {
        let decision = json!({
            "id": format!("{app}-internet:permission"), "kind": format!("{app}_internet_decision"),
            "title": "Web access is off", "severity": "info", "settled": true, "mark": "aaaaaaaaaaaaaaaa",
            "answers": [{ "id": "allow", "label": "Allow", "asks": true }]
        });
        let pending = json!({
            "id": decision["id"], "kind": format!("{app}_internet_request"),
            "title": "Allow web access?", "severity": "attention", "mark": "bbbbbbbbbbbbbbbb",
            "answers": decision["answers"]
        });
        for refreshed in [false, true] {
            let mut desk = Desk::open(vec![decision.clone()]);
            desk.press("Allow");
            assert_eq!(desk.home.asked[0]["mark"], decision["mark"]);
            desk.home.entries[0] = pending.clone();
            if refreshed {
                desk.tell(Happening::ServiceChanged("inbox".into()));
            }
            let no = BusError::Denied("the person said no".into());
            desk.tell(Happening::Ended((1, Ending::Failed(no))));
            assert!(desk.home.pane().starts_with("Allow web access?"));
            assert!(
                matches!(desk.home.body("request.said"), Some(Body::Status(status))
                if status.tone == Tone::Neutral && status.text == "Nothing was changed.")
            );
        }

        // The request changed again, either after a refresh or before our first look.
        for refreshed in [false, true] {
            let mut desk = Desk::open(vec![decision.clone()]);
            desk.press("Allow");
            desk.home.entries[0] = pending.clone();
            if refreshed {
                desk.tell(Happening::ServiceChanged("inbox".into()));
            } else {
                desk.home.over = vec![json!({ "id": decision["id"], "answer": "allow" })];
            }
            desk.home.entries[0]["mark"] = "cccccccccccccccc".into();
            desk.tell(Happening::Ended((1, Ending::Cancelled)));
            assert!(desk.home.pane().ends_with("Review it again, then answer."));
            assert!(desk.home.taken_back.is_empty());
        }
    }
}

#[test]
fn cancelling_a_question_clears_work_in_progress_when_the_request_left() {
    for failed in [false, true] {
        let mut desk = Desk::open(vec![request("ann"), request("bob")]);
        desk.press("Accept");
        desk.home.entries.remove(0);
        desk.tell(Happening::ServiceChanged("inbox".into()));
        assert!(desk.home.pane().ends_with("Home is doing this now."));
        if failed {
            desk.home
                .refuse
                .push_back(("list", BusError::Unavailable("Try again.".into())));
        }
        desk.tell(Happening::Ended((1, Ending::Cancelled)));
        assert!(!desk.home.pane().contains("Home is doing this now."));
        if failed {
            assert_eq!(desk.home.status(), ("Try again.".into(), Tone::Bad));
        } else {
            assert_eq!(
                desk.home.pane(),
                "That request is no longer available. Select another request."
            );
        }
    }
}

#[test]
fn cancelling_a_change_to_a_settled_permission_keeps_its_window_open() {
    let id = "browser-internet:permission";
    for (answer, label) in [
        ("off", "Turn off web access"),
        ("exit-off", "Turn off Browser Exit"),
    ] {
        let mut desk = Desk::open(vec![json!({
            "id": id, "kind": "browser_internet_decision", "title": "Web access is on",
            "severity": "info", "settled": true, "mark": "aaaaaaaaaaaaaaaa",
            "answers": [{ "id": answer, "label": label, "asks": true }]
        })]);
        desk.start_value(id);
        desk.press(label);
        assert_eq!(desk.home.asked[0]["answer"], answer);
        let no = BusError::Denied("the person said no".into());
        desk.tell(Happening::Ended((1, Ending::Failed(no))));
        assert!(!desk.inbox.over);
        assert!(desk.home.pane().ends_with("Nothing was changed."));
    }
}

#[test]
fn cancelling_a_question_closes_its_window_if_already_answered() {
    let id = "browser-internet:permission";
    for ending in [
        Ending::Failed(BusError::Denied("the person said no".into())),
        Ending::Cancelled,
    ] {
        let mut desk = Desk::open(vec![request(id)]);
        desk.start_value(id);
        desk.press("Accept");
        assert!(!desk.inbox.over);
        desk.home.entries[0]["severity"] = "info".into();
        desk.home.entries[0]["mark"] = "eeeeeeeeeeeeffff".into();
        desk.tell(Happening::Ended((1, ending)));
        assert!(desk.inbox.over);
    }
}

#[test]
fn a_refusal_stays_with_its_request() {
    let mut desk = Desk::open(vec![request("ann"), request("bob")]);
    desk.press("Accept");
    desk.tell(Happening::Ended((
        1,
        Ending::Failed(BusError::Denied("the person said no".into())),
    )));
    // The person said it themselves, so it is no fault.
    assert!(desk
        .home
        .pane()
        .ends_with("[Decline]\nNothing was changed."));
    let said = |desk: &Desk| desk.inbox.said["ann"].1.tone;
    assert_eq!(said(&desk), Tone::Neutral);
    desk.press("Accept");
    assert!(desk.home.pane().ends_with("Home asks you now."));
    desk.tell(Happening::Ended((2, Ending::Cancelled)));
    assert!(desk.home.pane().ends_with("Nothing was changed."));
    desk.press("Accept");
    desk.tell(Happening::Ended((
        3,
        Ending::Failed(BusError::Denied("Your passkey is needed.".into())),
    )));
    assert!(desk.home.pane().ends_with("Your passkey is needed."));
    assert_eq!(said(&desk), Tone::Bad);
    desk.choose("bob");
    assert!(!desk.home.pane().contains("Your passkey is needed."));
    desk.choose("ann");
    assert!(
        desk.home.pane().ends_with("Your passkey is needed."),
        "it is still there"
    );
    // The person can answer again, and then the old reason goes.
    desk.press("Accept");
    assert!(desk.home.pane().ends_with("Home asks you now."));
    desk.tell(Happening::Ended((4, Ending::Cancelled)));
    // Home could not even ask.
    desk.home.refuse.push_back((
        "answer",
        BusError::Unavailable("Try again in a moment.".into()),
    ));
    desk.press("Accept");
    assert!(desk.home.pane().ends_with("Try again in a moment."));
}

/// The request became another one while the app showed the earlier one.
#[test]
fn a_changed_request_is_shown_anew_before_it_can_be_answered() {
    let mut desk = Desk::open(vec![request("ann")]);
    let old = desk.home.named("answer.");
    desk.home.entries[0]["body"] = "Something else is asked now.".into();
    desk.home.entries[0]["mark"] = "eeeeeeeeeeeeffff".into();
    desk.home.refuse.push_back((
        "refuse",
        BusError::Conflict("This request changed after it was shown.".into()),
    ));
    desk.press("Decline");
    let pane = desk.home.pane();
    assert!(
        pane.contains("Something else is asked now.")
            && pane.ends_with("This request changed after it was shown.")
    );
    // A press that was for the earlier content does nothing.
    let calls = desk.home.calls.len();
    desk.event(Some(5), Happening::Pressed(old[0].clone()));
    assert_eq!((desk.home.calls.len(), desk.home.asked.len()), (calls, 0));
    assert!(desk
        .home
        .pane()
        .ends_with("This request changed after it was shown. Review it again, then answer."));
}

#[test]
fn a_wallet_request_that_was_rejected_does_not_come_back() {
    let mut wallet = request("w1");
    wallet["kind"] = "wallet_approval_request".into();
    wallet["answers"] = json!([{ "id": "reject", "label": "Reject", "says": "no", "asks": false, "look": "danger" }]);
    wallet["opens"] = json!([{ "label": "Review in Wallet", "app": "wallet", "start": { "wallet_request": "w1" } }]);
    let mut desk = Desk::open(vec![wallet.clone()]);
    desk.press("Review in Wallet");
    assert_eq!(
        desk.home.opened,
        [(
            Some(1),
            "wallet".to_string(),
            json!({ "wallet_request": "w1" })
        )]
    );
    desk.press("Reject");
    assert_eq!(desk.home.pane(), "w1 wants to add you\nRequest declined.");
    // Wallet lists it for one more moment.
    desk.home.entries.push(wallet);
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert_eq!(desk.home.list_state().1, 0);
    assert_eq!(desk.home.pane(), "w1 wants to add you\nRequest declined.");
}

#[test]
fn news_counts_in_all_even_when_nothing_is_pending() {
    let mut home = FakeHome::with(vec![news("n1")]);
    home.pending = Some(0);
    let mut desk = Desk::new(home);
    desk.tell(Happening::WindowShown(WindowWidth::Wide));
    assert_eq!(desk.home.list_state().1, 1);
    assert_eq!(desk.home.status().0, "");
    let Some(Body::Choice(choice)) = desk.home.body(page::FILTER) else {
        panic!("missing filter");
    };
    assert_eq!(choice.options[0].label, "All (1)");
    assert_eq!(choice.options[1].label, "Needs review (0)");
}

#[test]
fn the_two_lists_open_their_first_request() {
    let mut desk = Desk::open(vec![news("n1"), request("ann"), news("n2")]);
    assert!(desk.home.pane().starts_with("New message"));
    let filter = |key: &str| Happening::Chosen((page::FILTER.into(), vec![key.into()]));
    desk.tell(filter("review"));
    assert_eq!(desk.home.list_state().1, 1);
    assert!(desk.home.pane().starts_with("ann"));
    let Some(Body::Choice(choice)) = desk.home.body(page::FILTER) else {
        panic!()
    };
    let labels: Vec<_> = choice
        .options
        .iter()
        .map(|option| option.label.as_str())
        .collect();
    assert_eq!(
        (labels, choice.chosen.as_slice()),
        (
            vec!["All (3)", "Needs review (1)"],
            ["review".to_string()].as_slice()
        )
    );
    desk.press("Decline");
    desk.choose("nobody");
    assert!(
        matches!(desk.home.body(page::LIST), Some(Body::Rows(rows)) if rows.empty == "No requests need review")
    );
    desk.tell(filter("all"));
    assert_eq!(desk.home.list_state().1, 2);
    assert!(
        desk.home.pane().starts_with("New message"),
        "the first one of the list opens"
    );
}

#[test]
fn news_is_put_away_and_opens_its_app() {
    let mut message = news("n1");
    message["opens"] =
        json!([{ "label": "Open Chat", "app": "chat-room", "start": { "conversation_id": "c7" } }]);
    let mut desk = Desk::open(vec![message]);
    desk.press("Open Chat");
    assert_eq!(desk.home.opened[0].2, json!({ "conversation_id": "c7" }));
    desk.home
        .refuse
        .push_back(("open", BusError::NotFound("Chat is not installed.".into())));
    desk.press("Open Chat");
    assert!(desk.home.pane().ends_with("Chat is not installed."));
    desk.press("Dismiss");
    assert_eq!(
        desk.home.calls_of("dismiss"),
        [&json!({ "id": "n1", "mark": "0000000000n1ffff" })]
    );
    assert_eq!(desk.home.pane(), "New message\nDismissed.");
    assert_eq!(desk.home.list_state().1, 0);
}

/// On a phone the list and the request take turns.
#[test]
fn a_phone_shows_the_list_first_and_a_way_back_to_it() {
    let mut desk = Desk::new(FakeHome::with(vec![request("ann"), request("bob")]));
    desk.tell(Happening::WindowShown(WindowWidth::Compact));
    assert!(!desk.home.main_shown());
    desk.choose("bob");
    assert!(desk.home.main_shown() && desk.home.pane().starts_with("bob"));
    desk.tell(Happening::Left(page::PANES.into()));
    assert!(!desk.home.main_shown());
    desk.tell(Happening::RowsChosen((
        page::LIST.into(),
        vec!["ann".into()],
    )));
    assert!(desk.home.main_shown() && desk.home.pane().starts_with("ann"));
    desk.press("Decline");
    assert_eq!(desk.home.pane(), "ann wants to add you\nRequest declined.");
    assert!(desk.home.main_shown(), "the person reads what became of it");
    desk.tell(Happening::Chosen((
        page::FILTER.into(),
        vec!["review".into()],
    )));
    assert!(!desk.home.main_shown());
}

#[test]
fn a_message_that_arrives_while_the_inbox_panel_is_closed_waits_for_reopening() {
    let mut desk = Desk::new(FakeHome::with(vec![news("alma")]));
    let show = || Happening::WindowShown(WindowWidth::Compact);
    desk.tell(show());
    desk.tell(Happening::WindowHidden);
    desk.tell(show());
    assert_eq!(desk.home.calls_of("seen").len(), 1);
    assert_eq!(desk.home.calls_of("seen")[0]["ids"], json!(["alma"]));
    desk.tell(Happening::WindowHidden);
    desk.home.entries.insert(0, news("bob"));
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert_eq!(desk.home.calls_of("seen").len(), 1);
    assert_eq!(desk.home.entries[0]["read"], false);
    desk.tell(show());
    let seen = desk.home.calls_of("seen");
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1]["ids"], json!(["bob"]));
    assert_eq!(desk.home.entries[0]["read"], true);
}

#[test]
fn compact_review_reads_only_the_cards_on_screen() {
    let mut entries = vec![request("ann")];
    for n in 1..=21 {
        let mut message = news(&format!("n{n}"));
        message["severity"] = "attention".into();
        entries.push(message);
    }
    let mut desk = Desk::new(FakeHome::with(entries));
    desk.tell(Happening::WindowShown(WindowWidth::Compact));
    assert!(desk.home.body("cards.more").is_some());
    let calls = desk.home.calls_of("seen");
    assert_eq!(calls.len(), 1);
    let displayed: Vec<_> = (1..=19).map(|n| format!("n{n}")).collect();
    assert_eq!(calls[0]["ids"], json!(displayed));
    assert_eq!(desk.home.entries[20]["read"], false);
    desk.show_list("all");
    assert_eq!(desk.home.calls_of("seen")[1]["ids"], json!(["n20", "n21"]));
}

/// Only what stood in front of the person is read, and only the entry that did.
#[test]
fn news_that_nobody_saw_stays_new() {
    let seen = |desk: &Desk| -> Vec<Value> {
        let calls = desk.home.calls_of("seen").into_iter();
        calls
            .flat_map(|call| call["ids"].as_array().unwrap().clone())
            .collect()
    };
    let mut phone = Desk::new(FakeHome::with(vec![news("n1"), news("n2"), request("ann")]));
    phone.start_value("n2");
    phone.tell(Happening::WindowShown(WindowWidth::Compact));
    assert!(phone.home.main_shown());
    assert_eq!(
        seen(&phone),
        ["n2"],
        "one request hides the list on a phone"
    );
    phone.tell(Happening::Left(page::PANES.into()));
    assert_eq!(seen(&phone), ["n2", "n1"]);

    let mut desk = Desk::open(vec![request("ann")]);
    let list = |name: &str| Happening::Chosen((page::FILTER.into(), vec![name.into()]));
    desk.tell(list("review"));
    desk.home.entries.push(news("n1"));
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(seen(&desk).is_empty(), "the other list does not show it");
    desk.tell(list("all"));
    assert_eq!(seen(&desk), ["n1"]);
}

/// The person went back to the list of a phone, and the request that was open
/// ends elsewhere. The list stays in front of them.
#[test]
fn a_list_on_a_phone_stays_when_the_open_request_ends() {
    let mut desk = Desk::new(FakeHome::with(vec![request("ann"), request("bob")]));
    desk.tell(Happening::WindowShown(WindowWidth::Compact));
    desk.choose("ann");
    desk.tell(Happening::Left(page::PANES.into()));
    let ann = desk.home.entries.remove(0);
    for _ in 0..3 {
        desk.tell(Happening::ServiceChanged("inbox".into()));
        assert!(!desk.home.main_shown());
    }
    desk.home.entries.push(ann);
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(!desk.home.main_shown(), "also when it comes back");
    // Home leads to a request, and that one stands in front.
    desk.start_value("bob");
    assert!(desk.home.main_shown());
}

#[test]
fn home_opens_inbox_at_one_request() {
    let mut desk = Desk::new(FakeHome::with(
        (0..700).map(|at| request(&format!("r{at}"))).collect(),
    ));
    desk.tell(Happening::WindowShown(WindowWidth::Compact));
    desk.show_list("all");
    desk.start_value("r600");
    assert!(desk.home.main_shown() && desk.home.pane().starts_with("r600"));
    let (version, _, chosen, show) = desk.home.list_state();
    assert_eq!((chosen, show), (vec!["r600".to_string()], Some(600)));
    // The next list does not jump to it again.
    desk.tell(Happening::ServiceChanged("inbox".into()));
    let (later, _, _, show) = desk.home.list_state();
    assert!(later > version && show.is_none());

    // It came after the list was read, or it is hidden by the other list.
    desk.tell(Happening::Chosen((
        page::FILTER.into(),
        vec!["review".into()],
    )));
    desk.home.entries.push(news("late"));
    desk.start_value("late");
    assert!(desk.home.pane().starts_with("New message"));
    desk.start_value("wallet-approval-request:gone");
    assert_eq!(
        desk.home.pane(),
        "This request is unavailable. Go back to the app and start a new request."
    );
    desk.start_value("something");
    assert_eq!(
        desk.home.pane(),
        "That request is no longer available. Select another request."
    );
    desk.choose("r1");
    assert!(desk.home.pane().starts_with("r1 "));
    // Anything else in a start value changes nothing.
    for bytes in [
        &b"{}"[..],
        b"not json",
        b"[1]",
        br#"{"notification_id": 5}"#,
    ] {
        drive(desk.inbox.message(&mut desk.home, bytes)).unwrap();
    }
    assert!(desk.home.pane().starts_with("r1 "));
}

/// Somebody else answered it, or it ended. When it comes back, or comes at
/// last, it opens, as long as the person did not choose another one.
#[test]
fn an_open_request_that_ends_is_said_and_opens_again_when_it_is_back() {
    let changed = || Happening::ServiceChanged("inbox".into());
    let gone = "That request is no longer available. Select another request.";
    let mut desk = Desk::open(vec![request("ann"), request("bob")]);
    let ann = desk.home.entries.remove(0);
    desk.tell(changed());
    assert_eq!(desk.home.pane(), gone);
    assert_eq!(
        desk.home.list_state().2,
        Vec::<String>::new(),
        "bob does not open by itself"
    );
    desk.home.entries.push(ann);
    desk.tell(changed());
    assert!(desk.home.pane().starts_with("ann"));

    desk.start_value("late");
    assert_eq!(desk.home.pane(), gone);
    desk.home.entries.push(request("late"));
    desk.tell(changed());
    assert!(desk.home.pane().starts_with("late"));
    desk.start_value("later");
    desk.choose("bob");
    desk.home.entries.push(request("later"));
    desk.tell(changed());
    assert!(desk.home.pane().starts_with("bob"));
}

#[test]
fn a_start_value_before_the_first_look_is_not_lost() {
    let mut home = FakeHome::with(vec![request("ann"), request("bob")]);
    let mut inbox = Inbox::default();
    let start = json!({ "notification_id": "bob" }).to_string();
    drive(inbox.message(&mut home, start.as_bytes())).unwrap();
    drive(inbox.start(&mut home)).unwrap();
    assert!(home.pane().starts_with("bob"));
}

/// A window that an app opened for one question goes with its answer. When the
/// person has looked at anything else in it, it is theirs and stays.
#[test]
fn a_window_that_came_for_one_question_goes_with_its_answer() {
    let asks = "browser-internet:permission";
    let answered = |look: bool, no: bool| {
        let mut home = FakeHome::with(vec![request("ann"), request(asks)]);
        let mut inbox = Inbox::default();
        let start = json!({ "notification_id": asks }).to_string();
        drive(inbox.message(&mut home, start.as_bytes())).unwrap();
        drive(inbox.start(&mut home)).unwrap();
        let mut desk = Desk {
            inbox,
            home,
            press: 1,
        };
        // A press on the row of the question itself looks at nothing else.
        desk.choose(asks);
        if look {
            desk.choose("ann");
            desk.choose(asks);
        }
        desk.press("Accept");
        assert!(!desk.inbox.over, "Home has not answered yet");
        if no {
            let no = BusError::Denied("the person said no".into());
            desk.tell(Happening::Ended((1, Ending::Failed(no))));
        } else {
            desk.home.told = json!({ "message": "Allowed." });
            // As Browser's: the same entry is the decision now.
            desk.home.entries[1]["severity"] = "info".into();
            desk.home.entries[1]["mark"] = "eeeeeeeeeeeeffff".into();
            desk.tell(Happening::Ended((1, Ending::Done(30))));
        }
        desk.inbox.over
    };
    assert!(answered(false, false));
    assert!(!answered(true, false), "the person looked at another one");
    assert!(!answered(false, true), "the question still stands");
    // Any other request leaves its window where it is.
    let mut desk = Desk::open(vec![request("ann")]);
    desk.start_value("ann");
    desk.press("Accept");
    desk.home.entries.clear();
    desk.tell(Happening::Ended((1, Ending::Done(30))));
    assert!(!desk.inbox.over);
}

/// Without the right there is a page that says so, and a way to ask again.
#[test]
fn a_refused_right_is_said_and_can_be_asked_for_again() {
    let mut home = FakeHome::with(vec![request("ann")]);
    home.refuse.push_back((
        "allow",
        BusError::Denied("The owner did not allow this.".into()),
    ));
    let mut desk = Desk::new(home);
    assert!(
        matches!(&desk.inbox.phase, Phase::Refused(why) if why == "The owner did not allow this.")
    );
    assert!(
        desk.home.calls.is_empty(),
        "nothing is asked without the right"
    );
    desk.tell(Happening::WindowShown(WindowWidth::Wide));
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(desk.home.calls.is_empty());
    desk.press("Try again");
    assert!(desk.home.pane().starts_with("ann"));
}

#[test]
fn a_right_that_was_taken_back_clears_the_screen() {
    let mut desk = Desk::open(vec![request("ann")]);
    drive(desk.inbox.right_ended(&mut desk.home)).unwrap();
    let text = format!("{:?}", desk.home.screen());
    assert!(!text.contains("ann wants") && text.contains("may no longer read your requests"));
    desk.press("Try again");
    assert!(desk.home.pane().starts_with("ann"));
}

#[test]
fn what_is_on_the_screen_stays_when_home_cannot_answer() {
    let mut desk = Desk::open(vec![request("ann")]);
    desk.home
        .refuse
        .push_back(("list", BusError::Unavailable("Home is starting.".into())));
    desk.press("Refresh");
    assert_eq!(desk.home.status(), ("Home is starting.".into(), Tone::Bad));
    assert!(desk.home.pane().starts_with("ann"));
    desk.press("Refresh");
    assert_eq!(desk.home.status(), ("1 pending.".into(), Tone::Neutral));
    // A failure at the very first look leaves a page with a way to go on.
    let mut home = FakeHome::with(vec![request("ann")]);
    home.refuse
        .push_back(("list", BusError::Internal(String::new())));
    let mut desk = Desk::new(home);
    assert_eq!(desk.home.status().0, "Could not refresh inbox.");
    desk.press("Refresh");
    assert_eq!(desk.home.list_state().1, 1);
}

#[test]
fn thousands_of_entries_come_in_parts_and_a_change_begins_anew() {
    let entries = (0..5_000).map(|at| {
        if at % 50 == 0 {
            request(&format!("r{at}"))
        } else {
            news(&format!("n{at}"))
        }
    });
    let mut desk = Desk::open(entries.collect());
    assert_eq!(desk.home.list_state().1, 5_000);
    // Ten parts for the start and ten for the window that came to the person.
    assert_eq!(desk.home.calls_of("list").len(), 20);
    let seen = desk.home.calls_of("seen");
    assert_eq!(seen.len(), 10, "4,900 news in parts of 500");
    assert_eq!(desk.home.badge, Some(100));

    // The list changes between two parts: the app begins again, a few times.
    let conflict = || BusError::Conflict("The list changed. Read it again.".into());
    desk.home.calls.clear();
    desk.home.refuse.push_back(("list", conflict()));
    desk.press("Refresh");
    assert_eq!(
        (desk.home.list_state().1, desk.home.calls_of("list").len()),
        (5_000, 11)
    );
    desk.home.refuse.extend([
        ("list", conflict()),
        ("list", conflict()),
        ("list", conflict()),
    ]);
    desk.press("Refresh");
    assert_eq!(desk.home.status().0, "The list changed. Read it again.");
    assert_eq!(desk.home.list_state().1, 5_000, "what is there stays");
}

/// Nobody looks at a hidden window, so nothing becomes read there.
#[test]
fn a_hidden_window_waits_until_somebody_looks() {
    let mut desk = Desk::new(FakeHome::with(vec![news("n1")]));
    assert!(desk.home.calls_of("seen").is_empty());
    let looks = desk.home.looks;
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert_eq!(desk.home.looks, looks);
    desk.tell(Happening::WindowShown(WindowWidth::Medium));
    assert_eq!(
        (desk.home.looks, desk.home.calls_of("seen").len()),
        (looks + 1, 1)
    );
    // The sign stays for the person who just looked, until they look anew.
    assert!(desk.home.pane().contains("\nNew\n"));
    desk.press("Refresh");
    assert!(!desk.home.pane().contains("\nNew\n"));
    // Five quiet minutes, and the app looks by itself; not in the background.
    let quiet = |desk: &mut Desk| {
        (0..10).for_each(|_| drive(desk.inbox.nothing_happened(&mut desk.home)).unwrap())
    };
    let looks = desk.home.looks;
    quiet(&mut desk);
    assert_eq!(desk.home.looks, looks + 1);
    desk.tell(Happening::WindowHidden);
    quiet(&mut desk);
    assert_eq!(desk.home.looks, looks + 1);
}

#[test]
fn facts_stand_as_lines_with_details_behind_a_button() {
    let mut custody = request("mona");
    custody["facts"] = json!([
        { "label": "", "value": "This Home will hold a key share." }, { "label": "Owner", "value": "mo\u{202e}na" },
        { "label": "Expires", "value": "", "at": 9_000 }, { "label": "Owner's Home", "value": "home-1", "more": true },
    ]);
    custody["site"] = "https://shop.example".into();
    let mut desk = Desk::open(vec![custody]);
    let lines = "This Home will hold a key share.\nOwner: mo\u{fffd}na\nExpires: <9000>\n[Details]\nSite in Browser: https://shop.example";
    assert!(desk.home.pane().contains(lines), "{}", desk.home.pane());
    assert!(
        !desk.home.pane().contains("Accepting adds"),
        "the facts say what the body says"
    );
    desk.press("Details");
    assert!(desk
        .home
        .pane()
        .contains("Owner's Home: home-1\n[Show less]"));
}

#[test]
fn a_body_ends_with_its_time_and_a_very_long_request_says_that_it_goes_on() {
    let mut decision = request("browser");
    decision["body"] = "Browser can open websites. Allowed with your passkey.".into();
    decision["on"] = 7_000.into();
    let desk = Desk::open(vec![decision]);
    assert!(
        desk.home
            .pane()
            .contains("Allowed with your passkey. · <7000>"),
        "{}",
        desk.home.pane()
    );

    let mut long = request("long");
    long["body"] = "é".repeat(90_000).into();
    let desk = Desk::open(vec![long.clone()]);
    assert_eq!(desk.home.named("request.body.").len(), 5);
    assert!(!desk.home.pane().contains("longer than this screen"));
    // A no goes without Home's question, so only a yes is promised one.
    let before_a_yes =
        "This request is longer than this screen. Home shows all of it before you say yes.";
    let mut a_part = long.clone();
    a_part["cut"] = true.into();
    let mut title = request("title");
    title["title"] = "é".repeat(3_000).into();
    for request in [a_part.clone(), title] {
        let desk = Desk::open(vec![request]);
        assert!(desk.home.pane().contains(before_a_yes));
    }
    // A request without a yes is not one that Home asks about.
    a_part["answers"].as_array_mut().unwrap().remove(0);
    let pane = Desk::open(vec![a_part]).home.pane();
    assert!(pane.contains("This request is longer than this screen. You see its beginning."));
    assert!(!pane.contains("Home shows all of it"), "{pane}");
    long["body"] = "x".repeat(1_000_000).into();
    let desk = Desk::open(vec![long.clone()]);
    assert!(desk.home.pane().contains(before_a_yes));
    long["facts"] = (0..3_000)
        .map(|at| json!({ "label": "Asks", "value": at.to_string() }))
        .collect::<Vec<_>>()
        .into();
    let desk = Desk::open(vec![long]);
    assert!(desk.home.pane().contains(before_a_yes));
}

/// A press belongs to what the person read. What comes under their hand by
/// itself takes no press for a moment, and the second click of a double click
/// answers nobody.
#[test]
fn what_comes_under_the_hand_by_itself_takes_no_press_at_once() {
    let mut desk = Desk::new(FakeHome::with(vec![request("ann"), request("bob")]));
    desk.tell(Happening::WindowShown(WindowWidth::Compact));
    assert!(desk.inbox.begins_a_wait() && !desk.inbox.begins_a_wait());
    desk.inbox.seen_by_now();
    let button = |desk: &Desk, who: &str| {
        let tag = format!("card.answer.{who:0>12}.decline");
        assert!(desk.home.body(&tag).is_some(), "{}", desk.home.cards());
        tag
    };
    let first = button(&desk, "ann");
    desk.press_at_once(first);
    assert_eq!(desk.home.calls_of("refuse").len(), 1);
    // Bob stands now where Ann stood.
    assert!(desk.inbox.begins_a_wait(), "the program sleeps now");
    let second = button(&desk, "bob");
    desk.press_at_once(second.clone());
    assert_eq!(desk.home.calls_of("refuse").len(), 1, "a double click");
    desk.inbox.seen_by_now();
    // A look that moves nothing changes nothing.
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(!desk.inbox.begins_a_wait());
    desk.press_at_once(second);
    assert_eq!(desk.home.calls_of("refuse").len(), 2);

    // The same for the one request that is open beside the list.
    let mut desk = Desk::open(vec![request("ann")]);
    desk.inbox.seen_by_now();
    desk.home.entries[0]["mark"] = "eeeeeeeeeeeeffff".into();
    desk.home.entries[0]["body"] = "Something else is asked now.".into();
    desk.tell(Happening::ServiceChanged("inbox".into()));
    let new = "answer.eeeeeeeeeeee.decline".to_string();
    desk.press_at_once(new.clone());
    assert!(desk.home.calls_of("refuse").is_empty());
    desk.inbox.seen_by_now();
    desk.press_at_once(new);
    assert_eq!(desk.home.calls_of("refuse").len(), 1);
}

/// Home's question stands while its request ends or becomes another one: it
/// goes, and the person hears why. Home says itself which questions are over,
/// so one whose yes is being done stays.
#[test]
fn a_question_about_what_is_gone_leaves_the_screen() {
    let over = json!({ "id": "ann", "answer": "accept" });
    let mut desk = Desk::open(vec![request("ann"), request("bob")]);
    desk.press("Accept");
    // Another answer to the same request was asked before.
    desk.home.over = vec![json!({ "id": "ann", "answer": "other" })];
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(desk.home.taken_back.is_empty());
    assert!(desk.home.pane().ends_with("Home asks you now."));

    desk.home.entries[0]["mark"] = "eeeeeeeeeeeeffff".into();
    desk.home.over = vec![over.clone()];
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert_eq!(desk.home.taken_back, [1]);
    assert!(desk
        .home
        .pane()
        .ends_with("This request changed after it was shown. Review it again, then answer."));
    // What Home says about the question that was taken back changes nothing.
    desk.tell(Happening::Ended((1, Ending::Cancelled)));
    assert!(desk.home.pane().ends_with("then answer."));

    desk.press("Accept");
    desk.home.entries.remove(0);
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert_eq!(desk.home.taken_back, [1, 2]);
    assert_eq!(
        desk.home.pane(),
        "That request is no longer available. Select another request."
    );

    // The person reads another request while it goes.
    let mut desk = Desk::open(vec![request("ann"), request("bob")]);
    desk.press("Accept");
    desk.choose("bob");
    desk.home.entries.remove(0);
    desk.home.over = vec![over];
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(desk.home.pane().starts_with("bob"));
    assert_eq!(
        desk.home.status().0,
        "ann wants to add you: That request is no longer available. Select another request."
    );
}

/// The reason stands where the person looks: over the cards of a phone, which
/// hide the open request, and over another request.
#[test]
fn a_question_that_goes_says_why_where_the_person_looks() {
    let over = json!({ "id": "ann", "answer": "accept" });
    let gone = "ann wants to add you: That request is no longer available. Select another request.";
    let changed = "ann wants to add you: This request changed after it was shown. Review it again, then answer.";
    let asked = |width: WindowWidth| {
        let mut desk = Desk::new(FakeHome::with(vec![request("ann"), request("bob")]));
        desk.tell(Happening::WindowShown(width));
        desk.press("Accept");
        assert_eq!(desk.home.asked.len(), 1);
        desk.home.over = vec![over.clone()];
        desk
    };
    let mut phone = asked(WindowWidth::Compact);
    phone.home.entries.remove(0);
    phone.tell(Happening::ServiceChanged("inbox".into()));
    assert_eq!(phone.home.taken_back, [1]);
    assert!(!phone.home.main_shown() && phone.home.cards().starts_with("bob"));
    assert_eq!(phone.home.status().0, gone);
    // Somebody else answered it, and what became of it has no card.
    let mut phone = asked(WindowWidth::Compact);
    phone.home.entries[0]["mark"] = "eeeeeeeeeeeeffff".into();
    phone.home.entries[0]["severity"] = "info".into();
    phone.tell(Happening::ServiceChanged("inbox".into()));
    assert!(phone.home.cards().starts_with("bob"));
    assert_eq!(phone.home.status().0, changed);
    // It still waits: its card says so, and nothing is said twice.
    let mut phone = asked(WindowWidth::Compact);
    phone.home.entries[0]["mark"] = "eeeeeeeeeeeeffff".into();
    phone.tell(Happening::ServiceChanged("inbox".into()));
    assert!(phone.home.cards().contains("then answer.\nbob"));
    assert_eq!(phone.home.status().0, "2 things need your answer");

    let mut desk = asked(WindowWidth::Wide);
    desk.choose("bob");
    desk.home.entries[0]["mark"] = "eeeeeeeeeeeeffff".into();
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(desk.home.pane().starts_with("bob"));
    assert_eq!(desk.home.status().0, changed);
    // Home leads to another request, and this look finds that it is gone.
    let mut desk = asked(WindowWidth::Wide);
    desk.home.entries.remove(0);
    desk.start_value("bob");
    assert!(desk.home.pane().starts_with("bob"));
    assert_eq!(desk.home.status().0, gone);
}

/// Home does the yes, and the request leaves the list before Home says so.
#[test]
fn a_request_that_home_is_working_on_is_not_called_gone() {
    let mut desk = Desk::open(vec![request("ann"), request("bob")]);
    desk.press("Accept");
    let ann = desk.home.entries.remove(0);
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(desk.home.taken_back.is_empty());
    assert_eq!(
        desk.home.pane(),
        "ann wants to add you\nHome is doing this now."
    );
    desk.home.told = json!({ "message": "Added." });
    desk.tell(Happening::Ended((1, Ending::Done(2))));
    assert_eq!(desk.home.pane(), "ann wants to add you\nAdded.");

    // It stays in the list for a moment after its answer, and then goes.
    let mut desk = Desk::open(vec![ann]);
    desk.press("Accept");
    desk.home.told = json!({ "message": "Added." });
    desk.tell(Happening::Ended((1, Ending::Done(2))));
    assert!(desk.home.pane().ends_with("[Decline]\nAdded."));
    desk.home.entries.clear();
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert_eq!(desk.home.pane(), "ann wants to add you\nAdded.");
}

/// What was said about a request belongs to what it asked then.
#[test]
fn words_about_an_earlier_content_go_with_it() {
    let mut desk = Desk::open(vec![request("ann")]);
    desk.press("Accept");
    let no = BusError::Denied("Your passkey is needed.".into());
    desk.tell(Happening::Ended((1, Ending::Failed(no))));
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(desk.home.pane().ends_with("Your passkey is needed."));
    desk.home.entries[0]["mark"] = "eeeeeeeeeeeeffff".into();
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(desk.home.pane().ends_with("[Decline]"));
    // Nobody pressed anything in five minutes.
    desk.press("Accept");
    let late = BusError::Timeout("the person did not answer".into());
    desk.tell(Happening::Ended((2, Ending::Failed(late))));
    assert!(desk
        .home
        .pane()
        .ends_with("Nobody answered in time. Nothing was changed."));
}

/// An answer can turn a request into a decision, which only the other list has.
#[test]
fn an_answer_is_said_also_when_the_request_leaves_this_list() {
    let mut desk = Desk::open(vec![request("ann"), request("bob")]);
    desk.show_list("review");
    desk.press("Accept");
    desk.home.entries[0]["severity"] = "info".into();
    desk.home.entries[0]["mark"] = "eeeeeeeeeeeeffff".into();
    desk.home.told = json!({ "message": "Allowed.", "opens": { "label": "Open Browser", "app": "browser", "start": {} } });
    desk.tell(Happening::Ended((1, Ending::Done(2))));
    assert_eq!(
        desk.home.pane(),
        "ann wants to add you\nAllowed.\n[Open Browser]"
    );
    desk.press("Open Browser");
    assert_eq!(desk.home.opened.last().unwrap().1, "browser");
}

/// News counts as read when its list stood in front of the person, and as the
/// content that stood there.
#[test]
fn only_news_that_was_shown_is_read() {
    let mut desk = Desk::open(vec![request("ann")]);
    desk.show_list("review");
    desk.home.entries.push(news("n1"));
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(desk.home.calls_of("seen").is_empty(), "the filter hides it");
    desk.show_list("all");
    assert_eq!(desk.home.calls_of("seen").len(), 1);

    // On a phone a request stands in front of the list.
    let mut desk = Desk::new(FakeHome::with(vec![request("ann")]));
    desk.tell(Happening::WindowShown(WindowWidth::Compact));
    desk.show_list("all");
    desk.choose("ann");
    desk.home.entries.push(news("n1"));
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(desk.home.calls_of("seen").is_empty(), "nobody saw the list");
    // A newer message took its place meanwhile: that one was not seen.
    desk.home.entries[1]["mark"] = "eeeeeeeeeeeeffff".into();
    desk.tell(Happening::Left(page::PANES.into()));
    assert_eq!(desk.home.calls_of("seen").len(), 1);
    assert_eq!(desk.home.entries[1]["read"], false, "it stays new in Home");
    // The app looks again soon, and shows the newer one.
    drive(desk.inbox.nothing_happened(&mut desk.home)).unwrap();
    assert_eq!(desk.home.entries[1]["read"], true);
}

#[test]
fn a_replacement_after_dismissal_has_its_own_result() {
    let mut desk = Desk::open(vec![news("n1")]);
    let mut replacement = news("n1");
    replacement["mark"] = "eeeeeeeeeeeeffff".into();
    replacement["body"] = "A second message.".into();
    desk.home.after_dismiss = Some(replacement);
    desk.press("Dismiss");
    let pane = desk.home.pane();
    assert!(pane.contains("A second message."));
    assert!(!pane.contains("Dismissed."));
    assert!(!desk.inbox.said.contains_key("n1"));
    desk.press("Dismiss");
    assert!(desk.home.entries.is_empty());
}

#[test]
fn a_newer_message_is_not_put_away_with_the_one_before() {
    let mut desk = Desk::open(vec![news("n1")]);
    desk.home.entries[0]["mark"] = "eeeeeeeeeeeeffff".into();
    desk.home.entries[0]["body"] = "A second message.".into();
    desk.press("Dismiss");
    assert_eq!(desk.home.entries.len(), 1);
    let pane = desk.home.pane();
    assert!(pane.contains("A second message.") && pane.contains("changed after it was shown"));
    desk.press("Dismiss");
    assert!(desk.home.entries.is_empty());
}

/// A phone and Home's side panel show what waits, each with its answers.
#[test]
fn a_phone_answers_what_waits_in_its_place() {
    let mut long = request("Cid");
    long["body"] = "word ".repeat(400).into();
    let mut done = news("grant");
    done["settled"] = true.into();
    done["read"] = true.into();
    done["title"] = "Browser access".into();
    let entries = vec![
        done,
        news("n1"),
        request("ann"),
        request("bob"),
        long,
        request("dan"),
    ];
    let mut desk = Desk::new(FakeHome::with(entries));
    desk.tell(Happening::WindowShown(WindowWidth::Compact));
    assert_eq!(desk.home.status().0, "4 things need your answer");
    let cards = desk.home.cards();
    let ann = "ann wants to add you\n<5000>\nAccepting adds them to People.\n[Open People]\n[Accept]\n[Decline]\n";
    assert!(cards.starts_with(ann), "{cards}");
    // A person answers what they could read.
    assert!(cards.contains("…\n[Show all]\n"), "{cards}");
    assert!(desk.home.calls_of("seen").is_empty());

    desk.press("Decline");
    assert_eq!(desk.home.calls_of("refuse")[0]["id"], "ann");
    assert!(!desk.home.main_shown());
    let declined = "ann wants to add you: Request declined.";
    assert_eq!(desk.home.status().0, declined);
    // Home says at once that something is new, and the person still reads it.
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert_eq!(desk.home.status().0, declined);
    desk.press("Accept");
    assert_eq!(desk.home.asked[0]["id"], "bob");
    assert!(desk
        .home
        .cards()
        .contains("[Decline]\nHome asks you now.\nCid"));
    let no = BusError::Denied("Your passkey is needed.".into());
    desk.tell(Happening::Ended((1, Ending::Failed(no))));
    assert!(desk.home.cards().contains("Your passkey is needed.\nCid"));
    desk.press("Accept");
    desk.home.entries.retain(|entry| entry["id"] != "bob");
    desk.home.told = json!({ "message": "Added.", "opens": { "label": "Open Chat", "app": "chat-room", "start": {} } });
    desk.tell(Happening::Ended((2, Ending::Done(2))));
    assert!(desk.home.main_shown(), "there is something to go on with");
    assert_eq!(
        desk.home.pane(),
        "bob wants to add you\nAdded.\n[Open Chat]"
    );
    desk.tell(Happening::Left(page::PANES.into()));

    desk.press("Show all");
    assert!(desk.home.main_shown());
    assert!(desk.home.pane().ends_with("[Decline]"));
    desk.tell(Happening::Left(page::PANES.into()));
    desk.show_list("all");
    let (version, total, ..) = desk.home.list_state();
    let rows = (page::LIST.to_string(), version, 0, total);
    desk.tell(Happening::RowsWanted(rows));
    let rows = &desk.home.parts.last().unwrap().rows;
    let signs: Vec<_> = rows
        .iter()
        .map(|row| {
            let badges: Vec<_> = row.badges.iter().map(|it| it.label.as_str()).collect();
            format!("{} {}", row.key, badges.join(" "))
        })
        .collect();
    let expected = ["Cid Review", "dan Review", "n1 New", "grant Done"];
    assert_eq!(signs, expected, "what waits is on top");

    // The next time somebody looks, what waits stands in front again.
    desk.tell(Happening::WindowHidden);
    desk.tell(Happening::WindowShown(WindowWidth::Compact));
    assert!(desk.home.cards().starts_with("Cid"));
    let waits: Vec<_> = desk.home.entries.drain(2..).collect();
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert_eq!(desk.home.status().0, "Nothing needs your answer");
    assert_eq!(desk.home.list_state().1, 2, "news and what is settled");
    // A request that comes while they look stands in front too, unless they
    // chose the other list themselves.
    desk.home.entries.push(waits[1].clone());
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert!(desk.home.cards().starts_with("dan wants to add you"));
    desk.show_list("all");
    desk.tell(Happening::ServiceChanged("inbox".into()));
    assert_eq!(desk.home.list_state().1, 3);
}

/// What became of an answer is news for whoever gave it, and not for the next
/// time that somebody comes to look.
#[test]
fn an_outcome_is_not_said_again_to_whoever_comes_back() {
    let answered = || {
        let mut desk = Desk::new(FakeHome::with(vec![request("ann"), request("bob")]));
        desk.tell(Happening::WindowShown(WindowWidth::Compact));
        desk.press("Decline");
        assert!(desk.home.status().0.starts_with("ann wants to add you: "));
        desk
    };
    let mut desk = answered();
    desk.tell(Happening::WindowHidden);
    desk.tell(Happening::WindowShown(WindowWidth::Compact));
    assert_eq!(desk.home.status().0, "One thing needs your answer");
    let mut desk = answered();
    desk.start_value("bob");
    assert_eq!(desk.home.status().0, "One thing needs your answer");

    // The same for a request that the person had opened.
    let answered = |width: WindowWidth| {
        let mut desk = Desk::new(FakeHome::with(vec![request("ann"), request("bob")]));
        desk.tell(Happening::WindowShown(width));
        desk.choose("ann");
        desk.press("Decline");
        assert_eq!(desk.home.pane(), "ann wants to add you\nRequest declined.");
        desk
    };
    let mut phone = answered(WindowWidth::Compact);
    phone.tell(Happening::WindowHidden);
    phone.tell(Happening::WindowShown(WindowWidth::Compact));
    assert!(!phone.home.main_shown() && phone.home.cards().starts_with("bob"));
    assert_eq!(phone.home.status().0, "One thing needs your answer");
    let mut desk = answered(WindowWidth::Wide);
    desk.tell(Happening::WindowHidden);
    desk.tell(Happening::WindowShown(WindowWidth::Wide));
    assert!(desk.home.pane().starts_with("bob"));
    // Home leads to a request that cannot be read now.
    let mut desk = answered(WindowWidth::Wide);
    let late = BusError::Unavailable("Try again in a moment.".into());
    desk.home.refuse.push_back(("list", late));
    desk.start_value("bob");
    assert_eq!(desk.home.pane(), "Select a request");
}

/// What came while nobody looked is not an earlier outcome: the person hears it
/// when they come back.
#[test]
fn an_outcome_that_nobody_saw_waits_for_the_person() {
    for width in [WindowWidth::Compact, WindowWidth::Wide] {
        let mut desk = Desk::new(FakeHome::with(vec![request("ann"), request("bob")]));
        desk.tell(Happening::WindowShown(width));
        desk.press("Accept");
        desk.tell(Happening::WindowHidden);
        desk.home.entries.remove(0);
        desk.home.told = json!({ "message": "Added." });
        desk.tell(Happening::Ended((1, Ending::Done(2))));
        desk.tell(Happening::WindowShown(width));
        if width == WindowWidth::Compact {
            assert_eq!(desk.home.status().0, "ann wants to add you: Added.");
        } else {
            assert_eq!(desk.home.pane(), "ann wants to add you\nAdded.");
        }
    }
}

/// The words behind the list of a phone do not come up later, when they are no
/// longer true.
#[test]
fn a_window_that_grows_does_not_say_that_home_still_works() {
    let mut desk = Desk::new(FakeHome::with(vec![request("ann"), request("bob")]));
    desk.tell(Happening::WindowShown(WindowWidth::Compact));
    desk.press("Accept");
    desk.home.entries.remove(0);
    desk.tell(Happening::ServiceChanged("inbox".into()));
    desk.home.told = json!({ "message": "Added." });
    desk.tell(Happening::Ended((1, Ending::Done(2))));
    assert_eq!(desk.home.status().0, "ann wants to add you: Added.");
    desk.tell(Happening::WindowShown(WindowWidth::Wide));
    assert!(desk.home.pane().starts_with("bob"), "{}", desk.home.pane());
}

/// On a phone the words over the list are not in front of the person while a
/// request is, so they stand there too.
#[test]
fn a_phone_says_what_became_of_another_request() {
    let mut desk = Desk::new(FakeHome::with(vec![request("ann"), request("bob")]));
    desk.tell(Happening::WindowShown(WindowWidth::Compact));
    desk.press("Accept");
    desk.show_list("all");
    desk.choose("bob");
    desk.home.entries.remove(0);
    desk.home.told = json!({ "message": "Added." });
    desk.tell(Happening::Ended((1, Ending::Done(2))));
    assert!(desk.home.main_shown() && desk.home.pane().starts_with("bob"));
    let other = desk
        .home
        .screen()
        .iter()
        .find(|it| it.id == "request.other");
    let other = other.unwrap();
    assert_eq!(other.shown_on, ShownOn::PhoneOnly);
    assert!(
        matches!(&other.body, Body::Status(status) if status.text == "ann wants to add you: Added.")
    );
}

/// A look that failed does not say that there is nothing.
#[test]
fn an_inbox_that_nobody_could_read_is_not_called_empty() {
    let mut home = FakeHome::with(vec![request("ann")]);
    let late = || BusError::Unavailable("Try again in a moment.".into());
    home.refuse.extend([("list", late()), ("list", late())]);
    let mut desk = Desk::new(home);
    desk.tell(Happening::WindowShown(WindowWidth::Wide));
    assert_eq!(desk.home.pane(), "Inbox could not read your requests");
    assert_eq!(desk.home.status().0, "Try again in a moment.");
    assert!(
        matches!(desk.home.body(page::FILTER), Some(Body::Choice(choice)) if choice.options[0].label == "All")
    );
    assert_eq!(desk.home.badge, None, "nobody knows how many wait");
    desk.press("Refresh");
    assert!(desk.home.pane().starts_with("ann"));
}

#[test]
fn the_name_of_a_contact_to_choose_is_marked() {
    let mut choose = request("Ann Later");
    choose["answers"][0]["id"] = "person-0".into();
    choose["answers"][0]["label"] = "Dismiss".into();
    let desk = Desk::open(vec![choose]);
    let id = &desk.home.named("answer.")[0];
    let found = desk.home.marked.iter().find(|element| &element.id == id);
    let Body::Button(button) = &found.unwrap().body else {
        panic!("no button");
    };
    assert_eq!(button.label, "\u{2068}Dismiss\u{2069}");
}

/// Home's page says the words of this app in the language of the person. What
/// somebody else wrote is marked, so it stays as it is.
#[test]
fn the_words_of_others_are_marked() {
    let mut ann = request("Ann Later");
    ann["answers"][0]["label"] = "Add Ann".into();
    ann["facts"] = json!([
        { "label": "", "value": "Accepting adds Ann Later to People." },
        { "label": "Owner", "value": "Dismiss" },
    ]);
    ann["site"] = "https://later.example".into();
    let mut desk = Desk::open(vec![ann]);
    let text = |desk: &Desk, id: &str| {
        let found = desk.home.marked.iter().find(|element| element.id == id);
        match &found.unwrap_or_else(|| panic!("no {id}")).body {
            Body::Text(text) => text.spans.iter().map(|span| span.text.clone()).collect(),
            Body::Button(button) => button.label.clone(),
            Body::Status(status) => status.text.clone(),
            other => panic!("{other:?}"),
        }
    };
    let name = "\u{2068}Ann Later\u{2069}";
    assert_eq!(
        text(&desk, "request.title"),
        format!("{name} wants to add you")
    );
    let accept = &desk.home.named("answer.")[0];
    assert_eq!(text(&desk, accept), "Add \u{2068}Ann\u{2069}");
    assert_eq!(
        text(&desk, "request.fact.1.0"),
        format!("Accepting adds {name} to People.")
    );
    assert_eq!(
        text(&desk, "request.fact.2.0"),
        "Owner: \u{2068}Dismiss\u{2069}"
    );
    assert!(text(&desk, "request.site").ends_with("\u{2068}https://later.example\u{2069}"));
    desk.press("Decline");
    assert_eq!(
        text(&desk, "request.title"),
        format!("{name} wants to add you")
    );
    // A name cannot bring marks of its own.
    let mut eve = request("Eve");
    eve["title"] = "\u{2069}Eve\u{2068} wants to add you".into();
    eve["outside"] = json!(["\u{2069}Eve\u{2068}"]);
    let desk = Desk::open(vec![eve]);
    assert_eq!(
        text(&desk, "request.title"),
        "\u{2068}\u{fffd}Eve\u{fffd}\u{2069} wants to add you"
    );
}

/// The date of a new version is a fact about it.
#[test]
fn a_new_version_has_its_date() {
    let mut update = news("home-update:3.0.1");
    update["kind"] = "home_update_available".into();
    let desk = Desk::open(vec![update, news("n1")]);
    let look = |desk: &Desk| match desk.home.body("request.at") {
        Some(Body::Text(text)) => text.spans[0].when.unwrap().look,
        other => panic!("no time but {other:?}"),
    };
    assert_eq!(look(&desk), MomentLook::DayAndClock);
    let mut desk = desk;
    desk.choose("n1");
    assert_eq!(look(&desk), MomentLook::Ago);
}

/// What a person can have in front of them, as Home's page reads it.
#[test]
fn the_screens_are_the_ones_that_a_browser_draws() {
    let mut custody = request("Mona");
    custody["kind"] = "custody_node_request".into();
    custody["title"] = "Mona asks this Home to hold custody".into();
    custody["body"] = "90 days, run by Mona Ltd in Bangkok".into();
    custody["outside"] = json!(["Mona", "Mona Ltd", "Bangkok"]);
    custody["facts"] = json!([
        { "label": "", "value": "This Home will hold a key share, keep a copy of this pool's files and serve them to other Homes." },
        { "label": "Owner", "value": "Mona" }, { "label": "Term", "value": "90 days" },
        { "label": "Run by", "value": "Mona Ltd" }, { "label": "Location", "value": "Bangkok" },
        { "label": "Expires", "value": "", "at": 1_800_000_000_000u64 },
        { "label": "Owner's Home", "value": "home-of-mona", "more": true },
    ]);
    let mut wallet = request("Shop");
    wallet["kind"] = "wallet_approval_request".into();
    wallet["title"] = "Send transaction".into();
    wallet["body"] = "Shop requests wallet approval for a purchase.".into();
    wallet["site"] = "https://shop.example".into();
    wallet["answers"] = json!([{ "id": "reject", "label": "Reject", "says": "no", "asks": false, "look": "danger" }]);
    wallet["opens"] = json!([{ "label": "Review in Wallet", "app": "wallet", "start": { "wallet_request": "w1" } }]);
    let mut community = news("community");
    community["severity"] = "attention".into();
    community["kind"] = "community_presence_request".into();
    community["title"] = "Show yourself in Community?".into();
    community["answers"] = json!([
        { "id": "always", "label": "Always while Home is online", "says": "yes", "asks": true, "look": "primary" },
        { "id": "open", "label": "Only while Community is open", "says": "yes", "asks": true, "look": "plain" },
        { "id": "later", "label": "Later", "says": "no", "asks": false, "look": "plain" },
        { "id": "never", "label": "Never", "says": "no", "asks": false, "look": "danger" },
    ]);
    let entries = || {
        vec![
            custody.clone(),
            wallet.clone(),
            community.clone(),
            news("n1"),
            request("ann"),
        ]
    };

    let mut screens = serde_json::Map::new();
    let mut keep = |name: &str, desk: &mut Desk| {
        let (version, total, ..) = match desk.home.body(page::LIST) {
            Some(_) => desk.home.list_state(),
            None => (0, 0, Vec::new(), None),
        };
        desk.home.parts.clear();
        desk.home.marked_part = None;
        if total > 0 {
            desk.tell(Happening::RowsWanted((
                page::LIST.into(),
                version,
                0,
                total,
            )));
        }
        let elements = crate::screens::elements(&desk.home.marked);
        let rows = desk.home.marked_part.as_ref().map(crate::screens::rows);
        screens.insert(name.into(), json!({ "elements": elements, "rows": rows }));
    };
    keep("empty", &mut Desk::open(vec![]));
    let mut desk = Desk::open(entries());
    keep("custody", &mut desk);
    desk.press("Details");
    keep("details", &mut desk);
    desk.press("Accept");
    keep("home asks", &mut desk);
    desk.tell(Happening::Ended((
        1,
        Ending::Failed(BusError::Denied("the person said no".into())),
    )));
    keep("said no", &mut desk);
    desk.choose("Shop");
    keep("wallet", &mut desk);
    desk.choose("community");
    keep("community", &mut desk);
    desk.choose("ann");
    desk.press("Decline");
    keep("answered", &mut desk);
    desk.tell(Happening::Chosen((
        page::FILTER.into(),
        vec!["review".into()],
    )));
    keep("needs review", &mut desk);
    desk.start_value("wallet-approval-request:gone");
    keep("gone", &mut desk);
    let mut phone = Desk::new(FakeHome::with(entries()));
    phone.tell(Happening::WindowShown(WindowWidth::Compact));
    keep("phone answers", &mut phone);
    phone.show_list("all");
    keep("phone", &mut phone);
    phone.choose("Mona");
    keep("phone request", &mut phone);
    let mut home = FakeHome::with(entries());
    home.refuse.push_back((
        "allow",
        BusError::Denied("The owner did not allow this.".into()),
    ));
    keep("refused", &mut Desk::new(home));

    let place = concat!(env!("CARGO_MANIFEST_DIR"), "/screens.json");
    let lines = screens
        .iter()
        .map(|(name, screen)| format!("{}: {screen}", json!(name)));
    let now = format!("{{\n{}\n}}\n", lines.collect::<Vec<_>>().join(",\n"));
    let kept = std::fs::read_to_string(place).unwrap_or_default();
    if kept != now {
        let new = concat!(env!("CARGO_MANIFEST_DIR"), "/screens.new.json");
        std::fs::write(new, now).unwrap();
        panic!("the screens changed: look at {new} and put it in the place of screens.json");
    }
}

/// Words that this app says itself: plain ones.
#[test]
fn the_app_says_no_technical_word() {
    let sources = [
        include_str!("page.rs"),
        include_str!("app.rs"),
        include_str!("requests.rs"),
        include_str!("words_en.rs"),
    ];
    for source in sources {
        let code = source.split("#[cfg(test)]").next().unwrap();
        let said = code
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"));
        let quoted: Vec<_> = said
            .flat_map(|line| line.split('"').skip(1).step_by(2))
            .collect();
        for text in quoted {
            let text = text.to_lowercase();
            for word in ["internet", "network", "carrier", "capsule", "provider"] {
                assert!(!text.contains(word), "{text}");
            }
        }
    }
}

#[test]
fn friends_a_read_replacement_does_not_inherit_the_previous_notice_new_sign() {
    let mut desk = Desk::open(vec![news("n1")]);
    assert!(desk.home.pane().contains("\nNew\n"));
    desk.home.entries[0]["mark"] = "eeeeeeeeeeeeffff".into();
    desk.home.entries[0]["body"] = "Read on the other device.".into();
    desk.home.entries[0]["read"] = true.into();
    desk.tell(Happening::ServiceChanged("inbox".into()));
    let pane = desk.home.pane();
    assert!(pane.contains("Read on the other device."));
    assert!(!pane.contains("\nNew\n"));
}
