//! Every screen against Home's own limits, every answer of Home, refusals, an
//! empty Home and one with thousands of people. `Fake` stands in for Home: it
//! keeps people as Home does and answers from them.

use std::cell::{RefCell, RefMut};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;

use elastos_capsule_os::v3::fake::drive;
use elastos_capsule_os::v3::words::{
    self, check_part, check_screen, Body, Button, Element, Look as Shape, Rows, RowsPart,
    MAX_PART_ROWS,
};
use elastos_capsule_os::v3::{Call, Grant, Reply, Span, Value as Given, WindowWidth};

use super::*;

const ME: &str = "did:key:z6MkMe";
const ANNA: &str = "did:key:z6MkAnna";
const BO: &str = "did:key:z6MkBo";

/// Home and its people.
#[derive(Default)]
struct Fake {
    contacts: Vec<Value>,
    nearby: Vec<Value>,
    asking: Vec<Value>,
    me: Value,
    /// Counts what changed, as Home's own name for a list does.
    at: usize,
    /// Home refuses these operations with this, once each time it stands here.
    refuses: BTreeMap<&'static str, Vec<Refused>>,
    denies: Vec<&'static str>,
    /// What the app asked for, in order.
    asked: Vec<(String, Value)>,
    allowed: Vec<String>,
    opened: Vec<(u64, String, Value)>,
    parts: Vec<RowsPart>,
    pictures: Vec<(String, Vec<u8>)>,
    saved: Vec<(u64, String, Vec<u8>)>,
    /// Whoever is added now had asked first.
    asked_first: bool,
    /// Whom Home names behind a number.
    behind: String,
}

/// Home's own name for the contact with this public ID.
/// A text as a person reads it, without the marks round the words of others.
fn bare(text: &str) -> String {
    text.replace(['\u{2068}', '\u{2069}'], "")
}

fn named(id: &str) -> String {
    format!("contact:{}", id.rsplit("z6Mk").next().unwrap())
}

fn contact(id: &str, name: &str, relationship: &str) -> Value {
    let mut contact = json!({ "id": named(id), "public_id": id, "name": name, "status": relationship,
        "at": 1_760_000_000_000_u64, "can_message": false });
    if relationship == "connected" {
        contact["online"] = json!(true);
        contact["can_message"] = json!(true);
        contact["conversation"] = json!(format!("direct:{id}"));
    }
    contact
}

fn many(count: usize) -> Vec<Value> {
    let one = |n: usize| {
        contact(
            &format!("did:key:z6Mk{n:05}"),
            &format!("Person {n:05}"),
            "connected",
        )
    };
    (0..count).map(one).collect()
}

fn visible(id: &str, name: &str, status: &str) -> Value {
    json!({ "id": id, "name": name, "status": status })
}

fn ready() -> Value {
    json!({ "state": "ready", "id": ME, "name": "Owner",
        "public": { "can": true, "on": false, "status": "off", "message": "Public is off." } })
}

impl Fake {
    fn with(contacts: Vec<Value>) -> Self {
        Self {
            contacts,
            me: ready(),
            ..Self::default()
        }
    }

    fn listed(&self, params: &Value) -> Vec<Value> {
        let find = params["find"].as_str().unwrap_or_default().to_lowercase();
        let blocked = params["show"] == "blocked";
        let shown = |it: &&Value| {
            (it["status"] == "blocked") == blocked
                && it["name"].as_str().unwrap().to_lowercase().contains(&find)
        };
        self.contacts.iter().filter(shown).cloned().collect()
    }

    fn cut(all: Vec<Value>, params: &Value) -> Vec<Value> {
        let from = params["from"].as_u64().unwrap_or(0) as usize;
        let max = params["max"].as_u64().expect("the app says how many") as usize;
        assert!(max <= 200, "Home gives at most 200 at once");
        all.into_iter().skip(from).take(max).collect()
    }

    /// `id` is either of the two names of a contact.
    fn set(&mut self, id: &str, relationship: &str) {
        self.at += 1;
        for it in &mut self.contacts {
            if it["id"] == id || it["public_id"] == id {
                let of = |field: &str| it[field].as_str().unwrap().to_string();
                *it = contact(&of("public_id"), &of("name"), relationship);
            }
        }
    }

    fn answer(&mut self, service: Service, operation: &str, params: &Value) -> Value {
        let id = params["id"].as_str().unwrap_or_default().to_string();
        match (service, operation) {
            (Service::Contacts, "list") => {
                let all = json!({ "show": params["show"], "find": "" });
                let found = self.listed(params);
                json!({
                    "at": format!("{}:{}:{}", self.at, params["show"], params["find"]),
                    "total": self.listed(&all).len(),
                    "found": found.len(),
                    "contacts": Self::cut(found, params),
                    "requests": self.asking.len(),
                    "asking": self.asking,
                    "blocked": self.listed(&json!({ "show": "blocked", "find": "" })).len(),
                    "connected": self.contacts.iter().filter(|it| it["status"] == "connected").count(),
                })
            }
            (Service::Contacts, "nearby") => {
                let find = params["find"].as_str().unwrap_or_default().to_lowercase();
                let named =
                    |it: &&Value| it["name"].as_str().unwrap().to_lowercase().contains(&find);
                let found: Vec<_> = self.nearby.iter().filter(named).cloned().collect();
                json!({ "at": format!("{}:{find}", self.at), "total": self.nearby.len(),
                    "found": found.len(), "nearby": Self::cut(found, params) })
            }
            (Service::Contacts, "who" | "add") if self.asked_first => json!({
                "status": "pending_from_them", "name": "Anna", "person": self.behind,
                "message": "Anna already asked to connect. Open Inbox to answer." }),
            (Service::Contacts, "who") => {
                let known = self
                    .contacts
                    .iter()
                    .find(|it| it["public_id"] == id.as_str());
                let (status, message) = match known {
                    Some(it) => (
                        "already_contact",
                        format!("{} is already a contact.", it["name"]),
                    ),
                    None => (
                        "new",
                        "Your Home does not know this person yet.".to_string(),
                    ),
                };
                let mut who = json!({ "status": status, "message": message });
                if !self.behind.is_empty() {
                    who["person"] = json!(self.behind);
                }
                who
            }
            (Service::Contacts, "add") => {
                self.at += 1;
                match self
                    .contacts
                    .iter()
                    .any(|it| it["public_id"] == id.as_str())
                {
                    true => self.set(&id, "requested"),
                    false => self.contacts.push(contact(&id, "", "requested")),
                }
                json!({ "status": "requested", "name": "", "message": "Request sent." })
            }
            (Service::Contacts, "ask") => {
                self.at += 1;
                for it in &mut self.nearby {
                    if it["id"] == id.as_str() {
                        it["status"] = json!("requested");
                    }
                }
                json!({ "status": "requested", "message": "Request sent." })
            }
            (Service::Contacts, "remove") => {
                self.set(&id, "removed");
                json!({ "message": "Removed from People." })
            }
            (Service::Contacts, "block") => {
                self.set(&id, "blocked");
                self.nearby.retain(|it| it["id"] != id.as_str());
                self.asking.retain(|it| it["id"] != id.as_str());
                json!({ "message": "You blocked them." })
            }
            (Service::Contacts, "unblock") => {
                self.set(&id, "connected");
                json!({ "message": "You unblocked them." })
            }
            (Service::Contacts, "confirm") => {
                self.set(&id, "connected");
                json!({ "message": "That is their key." })
            }
            (Service::Contacts, "refresh") => json!({ "message": "" }),
            (Service::Profile, "read") => self.me.clone(),
            (Service::Profile, "rename") => {
                self.me["name"] = params["name"].clone();
                self.me["state"] = json!("ready");
                self.me["id"] = json!(ME);
                json!({ "name": params["name"], "message": "Profile saved." })
            }
            (Service::Profile, "public") => {
                let on = params["on"].as_bool().unwrap();
                let status = if on { "visible" } else { "off" };
                self.me["public"] = json!({ "can": true, "on": on, "status": status,
                    "message": if on { "Public is on." } else { "Public is off." } });
                json!({ "on": on, "status": status, "message": self.me["public"]["message"] })
            }
            (_, other) => panic!("Home has no operation {other}"),
        }
    }
}

impl Fake {
    fn does(&mut self, call: Call, bytes: Vec<u8>) -> Answer<(Reply, Vec<u8>)> {
        let nothing = Ok((Reply::Nothing, Vec::new()));
        match call {
            Call::Ask { service, operation } => {
                let params: Value = serde_json::from_slice(&bytes).unwrap();
                assert!(params.is_object());
                self.asked.push((operation.clone(), params.clone()));
                if let Some(refused) = self.refusal(&operation) {
                    return Err(refused);
                }
                let answer = self.answer(service, &operation, &params).to_string();
                Ok((Reply::Bytes, answer.into_bytes()))
            }
            Call::PutRows { part, .. } => {
                check_part(&part).unwrap();
                self.parts.push(part);
                nothing
            }
            Call::PutPicture {
                name,
                media_type,
                total,
                from,
            } => {
                assert_eq!((media_type.as_str(), from), ("image/png", 0));
                assert_eq!(total as usize, bytes.len());
                self.pictures.push((name, bytes));
                self.refusal("picture").map_or(nothing, Err)
            }
            Call::StartSave { press, file } => {
                assert_eq!(file.target, Target::Device);
                let press = press.expect("a save needs a press");
                self.saved.push((press, file.name, Vec::new()));
                Ok((Reply::Number(self.saved.len() as u64), Vec::new()))
            }
            Call::PutSave { save, .. } => {
                self.saved[save as usize - 1].2.extend(bytes);
                nothing
            }
            Call::OpenApp { press, app } => {
                let start: Value = serde_json::from_slice(&bytes).unwrap();
                assert!(start.is_object() && bytes.len() <= 4096);
                self.opened.push((press, app, start));
                nothing
            }
            other => panic!("People has no use for {other:?}"),
        }
    }

    fn refusal(&mut self, operation: &str) -> Option<Refused> {
        self.refuses.get_mut(operation)?.pop()
    }
}

/// The app asks through `&self`, as it does with the real Home.
struct Desk(RefCell<Fake>);

impl Home for Desk {
    fn call(&self, call: Call, bytes: Vec<u8>) -> impl Future<Output = Answer<(Reply, Vec<u8>)>> {
        std::future::ready(self.0.borrow_mut().does(call, bytes))
    }

    fn allow(
        &self,
        resource: &str,
        action: &str,
        reason: &str,
    ) -> impl Future<Output = Answer<Grant>> {
        assert!(!reason.is_empty());
        let mut home = self.0.borrow_mut();
        let right = format!("{resource} {action}");
        let denied = home.denies.iter().any(|it| *it == right);
        home.allowed.push(right);
        std::future::ready(match denied {
            true => Err(Refused::denied("the person said no")),
            false => Ok(Grant::default()),
        })
    }

    fn invoke(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Vec<u8>,
    ) -> impl Future<Output = Answer<Vec<u8>>> {
        std::future::ready(Err(Refused::denied("People calls no provider")))
    }

    fn run_part(&self, _: &str, _: Vec<u8>) -> impl Future<Output = Answer<Vec<u8>>> {
        std::future::ready(Err(Refused::not_found("People has no parts")))
    }

    fn sleep(&self, _: u64) -> impl Future<Output = ()> {
        std::future::ready(())
    }

    fn now(&self) -> u64 {
        unreachable!("People never asks for the time")
    }

    fn random(&self, bytes: u32) -> Vec<u8> {
        vec![0; bytes as usize]
    }

    fn identity(&self) -> elastos_capsule_os::IdentityContext {
        elastos_capsule_os::IdentityContext::default()
    }

    fn info(&self) -> elastos_capsule_os::RuntimeInfo {
        elastos_capsule_os::RuntimeInfo::default()
    }
}

fn screen(app: &People) -> Vec<Element> {
    let mut page = Screen::default();
    app.screen(0, &mut page);
    page.elements().to_vec()
}

/// The app and Home, as Home's page keeps them together: it asks for the rows
/// of a list when the list is new.
struct Window {
    app: People,
    desk: Desk,
    asked: BTreeSet<(String, u64)>,
}

impl Window {
    fn new(home: Fake) -> Self {
        let mut it = Self::of(home);
        it.comes_up();
        it
    }

    /// The app that runs, and has heard nothing yet.
    fn of(home: Fake) -> Self {
        Self {
            app: People::default(),
            desk: Desk(RefCell::new(home)),
            asked: BTreeSet::new(),
        }
    }

    /// Home's page shows the window: what an app hears first, unless it was
    /// opened with a start value.
    fn comes_up(&mut self) {
        self.send(None, Happening::WindowShown(WindowWidth::Wide));
    }

    fn home(&self) -> RefMut<'_, Fake> {
        self.desk.0.borrow_mut()
    }

    fn event(&mut self, event: Event) {
        drive(self.app.on_event(event, &mut self.desk)).unwrap();
    }

    fn starts(&mut self, value: &str) {
        self.event(Event::Started(value.into()));
        self.shown();
    }

    fn send(&mut self, press: Option<u64>, what: Happening) {
        let window = 0;
        self.event(Event::Did(words::Event {
            window,
            press,
            what,
        }));
        self.shown();
    }

    /// Home checks every screen, and asks for the rows that it does not have.
    fn shown(&mut self) {
        for _ in 0..3 {
            let screen = screen(&self.app);
            check_screen(&screen).unwrap();
            let lists = screen.iter().filter_map(|it| match &it.body {
                Body::Rows(rows) if rows.total > 0 => Some((it.id.clone(), rows.version)),
                _ => None,
            });
            let mut new = false;
            for (id, version) in lists.collect::<Vec<_>>() {
                if self.asked.insert((id.clone(), version)) {
                    new = true;
                    self.wants(&id, version, 0, 30);
                }
            }
            if !new {
                return;
            }
        }
        panic!("the list never comes to rest");
    }

    /// Home asks for rows. The library of apps gives the ones that the app
    /// holds, and when some are missing the app hears of it.
    fn wants(&mut self, id: &str, version: u64, first: u32, count: u32) {
        let list = self.rows(id);
        if list.version == version {
            let rows = self.app.rows(0, id, first, count);
            let needed = count.min(200).min(list.total.saturating_sub(first));
            let whole = rows.len() >= needed as usize;
            if !rows.is_empty() {
                drive(self.desk.put_rows(0, id, version, first, rows)).unwrap();
            }
            if whole {
                return;
            }
        }
        let what = Happening::RowsWanted(id.into(), version, first, count);
        let (window, press) = (0, None);
        self.event(Event::Did(words::Event {
            window,
            press,
            what,
        }));
    }

    fn last_part(&self) -> RowsPart {
        self.home().parts.last().unwrap().clone()
    }

    fn press(&mut self, id: &str) {
        assert!(self.button(id).is_some(), "{id} is not on the screen");
        self.send(Some(7), Happening::Pressed(id.into()));
    }

    fn row(&mut self, list: &str, key: &str, button: &str) {
        let key = if list == PEOPLE {
            named(key)
        } else {
            key.into()
        };
        let what = Happening::RowPressed(list.into(), key, button.into());
        self.send(Some(9), what);
    }

    fn open(&mut self, key: &str) {
        self.send(None, Happening::RowOpened(PEOPLE.into(), named(key)));
    }

    fn sends(&mut self, form: &str, field: &str, text: &str) {
        // Home tells what stands in the field before it sends the form.
        self.send(None, Happening::Typed(field.into(), text.into()));
        let value = Given::Text(text.into());
        let values = vec![FormValue {
            id: field.into(),
            value,
        }];
        self.send(Some(8), Happening::FormSent(form.into(), values));
    }

    fn page(&mut self, tab: Tab) {
        self.send(
            None,
            Happening::PageShown("where".into(), tab.page().into()),
        );
    }

    fn body(&self, id: &str) -> Option<Body> {
        let screen = screen(&self.app);
        screen.into_iter().find(|it| it.id == id).map(|it| it.body)
    }

    fn button(&self, id: &str) -> Option<Button> {
        match self.body(id) {
            Some(Body::Button(button)) => Some(button),
            _ => None,
        }
    }

    fn rows(&self, id: &str) -> Rows {
        match self.body(id) {
            Some(Body::Rows(rows)) => rows,
            other => panic!("{id}: {other:?}"),
        }
    }

    fn told(&self) -> (String, Tone) {
        match self.body("told") {
            Some(Body::Status(status)) => (status.text, status.tone),
            other => panic!("{other:?}"),
        }
    }

    /// Every word of the screen, one element after the other.
    fn words(&self) -> String {
        let spans =
            |spans: &[Span]| -> String { spans.iter().map(|span| span.text.as_str()).collect() };
        let screen = screen(&self.app);
        let words = screen.iter().map(|it| match &it.body {
            Body::Text(text) => spans(&text.spans),
            Body::Status(status) => status.text.clone(),
            Body::Button(button) => button.label.clone(),
            Body::Toggle(toggle) => toggle.label.clone(),
            Body::Badge(badge) => badge.label.clone(),
            Body::Page(page) => {
                let badge = page.badge.as_ref().map_or("", |badge| &badge.label);
                format!("{} {badge}", page.label)
            }
            Body::Group(group) => group.label.clone(),
            Body::Form(form) => format!("{} {}", form.label, form.send_label),
            Body::Field(field) => format!("{} {}", field.label, field.hint),
            Body::Rows(rows) => format!("{} {}", rows.label, rows.empty),
            Body::Dialog(dialog) => format!("{} {}", dialog.title, dialog.confirm),
            Body::Menu(menu) => {
                let items = menu.items.iter().map(|item| item.label.clone());
                items.collect::<Vec<_>>().join(" ")
            }
            Body::Choice(choice) => {
                let options = choice.options.iter().map(|option| option.label.clone());
                options.collect::<Vec<_>>().join(" ")
            }
            _ => String::new(),
        });
        bare(&words.collect::<Vec<_>>().join("\n"))
    }

    /// The first two cells of the rows that Home's page got last.
    fn last_rows(&self) -> Vec<(String, String)> {
        let rows = self.home().parts.last().map(|part| part.rows.clone());
        let cell =
            |row: &Row, at: usize| row.cells[at].iter().map(|span| bare(&span.text)).collect();
        let rows = rows.unwrap_or_default();
        rows.iter()
            .map(|row| (cell(row, 0), cell(row, 1)))
            .collect()
    }

    fn asked(&self, operation: &str) -> Vec<Value> {
        let home = self.home();
        let asked = home.asked.iter().filter(|(name, _)| name == operation);
        asked.map(|(_, params)| params.clone()).collect()
    }
}

#[test]
fn it_shows_a_screen_before_home_answers_and_asks_for_two_services() {
    let app = People::default();
    check_screen(&screen(&app)).unwrap();
    let it = Window::new(Fake::with(vec![contact(ANNA, "Anna", "connected")]));
    let allowed = [
        "elastos://home/contacts read",
        "elastos://home/contacts write",
        "elastos://home/profile read",
        "elastos://home/profile write",
    ];
    assert_eq!(it.home().allowed, allowed);
    assert_eq!(it.last_rows(), [("Anna".into(), "Online now".into())]);
    assert_eq!(it.rows("people.rows").total, 1);
    // Everything else changed only when the person asks for it.
    let asked: BTreeSet<_> = it
        .home()
        .asked
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    assert_eq!(
        asked,
        BTreeSet::from(["list", "nearby", "read"].map(String::from))
    );
}

/// Without a start value the app hears first that somebody sees it. With one it
/// reads everything once, and a window that comes back reads it again.
#[test]
fn a_window_that_comes_back_shows_what_changed_meanwhile() {
    let anna = || Fake::with(vec![contact(ANNA, "Anna", "connected")]);
    let reads = |it: &Window| (it.asked("list").len(), it.asked("read").len());
    let start = json!({ "did": BO }).to_string();
    let mut it = Window::of(anna());
    it.starts(&start);
    it.comes_up();
    assert_eq!(reads(&it), (1, 1), "read once for the start value");
    let mut it = Window::new(anna());
    assert_eq!(reads(&it), (1, 1));
    it.starts(&start);
    assert_eq!(reads(&it), (2, 2));
    it.home().contacts = vec![contact(BO, "Bo", "connected")];
    it.home().at += 1;
    it.comes_up();
    assert_eq!(it.last_rows(), [("Bo".into(), "Online now".into())]);
    assert_eq!(reads(&it), (3, 3));
}

/// A Home of somebody who just began: no Profile, no contact, nobody public.
#[test]
fn an_empty_home_leads_to_the_profile_first() {
    let mut home = Fake::with(Vec::new());
    home.me = json!({ "state": "new", "name": "", "suggested": "Maya",
        "public": { "can": true, "on": false, "status": "off", "message": "Public is off." } });
    let mut it = Window::new(home);
    let Some(Body::Tabs(tabs)) = it.body("where") else {
        panic!()
    };
    assert_eq!(tabs.chosen, "page.profile");
    let Some(Body::Field(name)) = it.body("me.name") else {
        panic!()
    };
    assert_eq!(name.value, "Maya");
    assert!(it.words().contains("Create Profile"));
    assert!(it.body("me.id").is_none());

    it.page(Tab::People);
    assert!(it.body("add").is_none());
    assert_eq!(it.rows("people.rows").empty, "No contacts yet.");
    it.press("go.profile");
    let Some(Body::Tabs(tabs)) = it.body("where") else {
        panic!()
    };
    assert_eq!(tabs.chosen, "page.profile");

    it.sends("me", "me.name", " Maya T ");
    assert_eq!(it.asked("rename"), [json!({ "name": "Maya T" })]);
    assert_eq!(it.told(), ("Profile saved.".into(), Tone::Good));
    assert!(it.words().contains("\nYour Profile Save\n"));
    assert!(it.body("me.id").is_none());
    assert!(!it.words().contains(ME));
    assert_eq!(it.button("me.id.copy").unwrap().label, "Copy ID");
    assert_eq!(it.button("me.id.copy").unwrap().copies.as_deref(), Some(ME));
    it.page(Tab::People);
    assert!(it.body("add").is_some());
    assert_eq!(it.told().0, "", "the line belongs to the page it came from");
}

#[test]
fn a_profile_that_cannot_be_read_offers_the_way_to_recovery_and_no_change() {
    let mut home = Fake::with(Vec::new());
    home.me = json!({ "state": "unavailable" });
    let mut it = Window::new(home);
    assert!(it.words().contains("Profile unavailable"));
    assert!(it.body("me").is_none());
    it.press("profile.system");
    let start = json!({ "settings": "security" });
    assert_eq!(it.home().opened, [(7, "system".into(), start)]);
}

#[test]
fn a_refused_name_stays_in_the_field_and_the_old_one_stays_in_home() {
    let mut it = Window::new(Fake::with(Vec::new()));
    it.page(Tab::Profile);
    let refused = Refused::invalid("Choose another name: a short one of your own.");
    it.home().refuses.insert("rename", vec![refused]);
    it.sends("me", "me.name", "a/b");
    assert_eq!(it.told().1, Tone::Bad);
    assert!(it.told().0.starts_with("Choose another name"));
    let Some(Body::Field(field)) = it.body("me.name") else {
        panic!()
    };
    assert_eq!(field.value, "a/b");
    it.sends("me", "me.name", "Better");
    let Some(Body::Field(field)) = it.body("me.name") else {
        panic!()
    };
    assert_eq!((field.value.as_str(), it.told().1), ("Better", Tone::Good));
}

/// What each relationship says and offers.
#[test]
fn each_relationship_has_one_status_and_its_own_buttons() {
    let cases = [
        (
            "connected",
            "Online now",
            &["chat", "id", "remove", "block"][..],
        ),
        ("requested", "Request sent", &["id", "block"]),
        ("on_hold", "New key: confirm it", &["id", "remove", "block"]),
        ("conversation", "In conversation", &["id", "block"]),
        ("declined", "Declined", &["id", "ask", "block"]),
        ("removed", "Removed", &["id", "ask", "block"]),
        (
            "removed_you",
            "No longer connected",
            &["id", "ask", "block"],
        ),
        ("moved", "Unknown state (moved)", &["id", "block"]),
        ("", "Unknown state", &["id", "block"]),
    ];
    let all = ["chat", "id", "ask", "remove", "unblock", "block"];
    for (relationship, status, offers) in cases {
        let mut it = Window::new(Fake::with(vec![contact(ANNA, "Anna", relationship)]));
        assert_eq!(it.last_rows(), [("Anna".into(), status.into())]);
        it.open(ANNA);
        let words = it.words();
        assert!(words.contains(&format!("Anna\n{status}\n")), "{words}");
        let shown: Vec<_> = all
            .into_iter()
            .filter(|id| it.button(&format!("person.{id}")).is_some())
            .collect();
        assert_eq!(shown, offers, "{relationship}");
        it.send(None, Happening::Left("people.split".into()));
        assert!(it.body("person.name").is_none());
    }
    // Without a sign of life nobody can tell: they may be offline, or may not
    // show themselves in Community.
    let mut quiet = contact(ANNA, "Anna", "connected");
    quiet["online"] = json!(false);
    assert_eq!(
        Window::new(Fake::with(vec![quiet.clone()])).last_rows()[0].1,
        ""
    );
    quiet.as_object_mut().unwrap().remove("online");
    assert_eq!(Window::new(Fake::with(vec![quiet])).last_rows()[0].1, "");
}

#[test]
fn a_request_without_a_name_shows_its_status_once_and_says_why_it_waits() {
    let mut late = contact(ANNA, "", "requested");
    late["note"] = json!("not yet");
    let mut it = Window::new(Fake::with(vec![late]));
    assert_eq!(it.last_rows(), [("Not delivered".into(), String::new())]);
    assert!(it.words().contains("Some requests can't be delivered yet."));
    it.open(ANNA);
    assert!(it.body("person.status").is_none());
    it.press("person.block");
    assert!(it.words().contains("Block this person? Block"));
}

#[test]
fn message_opens_the_conversation_with_the_press_that_asked_for_it() {
    let mut it = Window::new(Fake::with(vec![contact(ANNA, "Anna", "connected")]));
    let start = json!({ "conversation_id": format!("direct:{ANNA}") });
    it.row("people.rows", ANNA, "chat");
    assert_eq!(it.home().opened, [(9, "chat-room".into(), start.clone())]);
    it.open(ANNA);
    it.press("person.chat");
    assert_eq!(it.home().opened[1], (7, "chat-room".into(), start));
    // Without a press there is nothing to open with.
    it.send(None, Happening::Pressed("person.chat".into()));
    assert_eq!(
        (it.home().opened.len(), it.told().0),
        (2, words::NEEDS_PRESS.into())
    );
    it.row("people.rows", "did:key:z6MkNobody", "chat");
    assert_eq!((it.home().opened.len(), it.told().0), (2, GONE.into()));
}

#[test]
fn a_removed_contact_stays_removed_when_the_list_does_not_come() {
    let mut it = Window::new(Fake::with(vec![contact(ANNA, "Anna", "connected")]));
    it.open(ANNA);
    it.press("person.remove");
    it.home()
        .refuses
        .insert("list", vec![Refused::unavailable("")]);
    it.send(Some(3), Happening::Confirmed("question".into()));
    assert_eq!(it.told(), (OLD.into(), Tone::Warning));
    for _ in 0..2 {
        assert!(it.button("person.chat").is_none());
        assert!(it.button("person.remove").is_none());
        assert!(it.button("person.ask").is_some());
        it.open(ANNA);
    }
    it.send(None, Happening::ServiceChanged("contacts".into()));
    assert!(it.button("person.chat").is_none());
    assert_eq!(it.asked("remove").len(), 1);
}

#[test]
fn removing_asks_first_and_removes_that_contact_only() {
    let people = vec![
        contact(ANNA, "Anna", "connected"),
        contact(BO, "Bo", "connected"),
    ];
    let mut it = Window::new(Fake::with(people));
    it.open(ANNA);
    it.press("person.remove");
    assert!(it.words().contains("Remove Anna from People? Remove"));
    assert!(it.asked("remove").is_empty());
    it.send(None, Happening::Left("question".into()));
    assert!(it.body("question").is_none() && it.asked("remove").is_empty());
    // A yes to a question that is gone does nothing.
    it.send(Some(3), Happening::Confirmed("question".into()));
    assert!(it.asked("remove").is_empty());
    it.press("person.remove");
    it.send(Some(3), Happening::Confirmed("question".into()));
    assert_eq!(it.asked("remove"), [json!({ "id": named(ANNA) })]);
    assert_eq!(it.told(), ("Removed from People.".into(), Tone::Good));
    // The pane stays with them and offers the way back.
    assert!(it.button("person.remove").is_none());
    it.press("person.ask");
    assert_eq!(it.asked("add"), [json!({ "id": ANNA })]);
}

#[test]
fn blocking_asks_first_and_can_be_ended() {
    let people = vec![
        contact(ANNA, "Anna", "connected"),
        contact(BO, "Bo", "connected"),
    ];
    let mut it = Window::new(Fake::with(people));
    assert!(it.body("people.show").is_none(), "nobody is blocked");
    it.open(ANNA);
    it.press("person.block");
    let words = it.words();
    assert!(words.contains("Block Anna? Block"), "{words}");
    assert!(words.contains("Nobody tells them"), "{words}");
    assert!(it.asked("block").is_empty());
    it.send(Some(3), Happening::Confirmed("question".into()));
    assert_eq!(it.asked("block"), [json!({ "id": named(ANNA) })]);
    // Out of the list, and the open pane says what they are now.
    assert_eq!(it.last_rows(), [("Bo".into(), "Online now".into())]);
    assert!(it.button("person.unblock").is_some() && it.button("person.block").is_none());

    let chosen = |key: &str| Happening::Chosen("people.show".into(), vec![key.into()]);
    it.send(None, chosen("blocked"));
    assert_eq!(it.last_rows(), [("Anna".into(), "Blocked".into())]);
    assert!(it.words().contains("Blocked (1)"));
    it.row("people.rows", ANNA, "unblock");
    assert_eq!(it.asked("unblock"), [json!({ "id": named(ANNA) })]);
    assert_eq!(it.rows("people.rows").empty, "You have blocked nobody.");
    it.send(None, chosen("everybody"));
    assert_eq!(it.last_rows().len(), 2);
    assert!(it.body("people.show").is_none());
}

#[test]
fn requests_are_named_and_answered_in_inbox_and_can_be_blocked() {
    let hash = |n: usize| format!("sha256:{n:064x}");
    let mut home = Fake::with(Vec::new());
    let ask = |n: usize, name: &str| json!({ "id": hash(n), "name": name, "at": 1 });
    home.asking = vec![ask(1, "Cleo")];
    let mut it = Window::new(home);
    assert!(it.words().contains("Cleo wants to be your contact."));
    assert!(it.words().contains("People 1\n"));
    it.press("asking.inbox");
    assert_eq!(it.home().opened, [(7, "inbox".into(), json!({}))]);

    it.home()
        .asking
        .extend([ask(2, "Dan"), ask(3, "Eve"), ask(4, "Fay"), ask(5, "Gus")]);
    it.home().at += 1;
    it.send(None, Happening::ServiceChanged("contacts".into()));
    let words = it.words();
    assert!(
        words.contains("Cleo, Dan, Eve and 2 others want to be your contact."),
        "{words}"
    );
    // A menu item has the request's own name, wherever it stands by now.
    let Some(Body::Menu(menu)) = it.body("asking.menu") else {
        panic!()
    };
    assert_eq!(menu.items[3].label, "Block \u{2068}Fay\u{2069}");
    let fay = menu.items[3].id.clone();
    it.home().asking.remove(0);
    it.send(None, Happening::ServiceChanged("contacts".into()));
    it.send(Some(1), Happening::Pressed(fay.clone()));
    assert!(it.words().contains("Block Fay? Block"));
    it.send(Some(2), Happening::Confirmed("question".into()));
    assert_eq!(it.asked("block"), [json!({ "id": hash(4) })]);
    it.send(Some(1), Happening::Pressed(fay));
    assert_eq!(it.told().0, GONE);
    assert!(it.body("question").is_none());
}

#[test]
fn adding_by_id_sends_one_request_and_empties_the_field() {
    let mut it = Window::new(Fake::with(Vec::new()));
    it.sends("add", "add.id", " did:key:z6MkNew ");
    assert_eq!(it.asked("add"), [json!({ "id": "did:key:z6MkNew" })]);
    assert_eq!(it.told(), ("Request sent.".into(), Tone::Good));
    let field = |it: &Window| match it.body("add.id") {
        Some(Body::Field(field)) => field.value,
        _ => panic!(),
    };
    assert_eq!(field(&it), "");
    assert_eq!(it.last_rows(), [("Request sent".into(), String::new())]);
    // Another ID comes, typed or from Chat. Nobody has sent that one a request.
    it.starts(&json!({ "did": BO }).to_string());
    assert_eq!((field(&it).as_str(), it.told().0.as_str()), (BO, ""));
    it.sends("add", "add.id", BO);
    assert_eq!(it.told().0, "Request sent.");
    let other = Happening::Typed("add.id".into(), "somebody else".into());
    it.send(None, other);
    assert_eq!(it.told().0, "");

    // A refusal says why, in Home's words, and the ID stays to be mended.
    let refused = Refused::invalid("That isn't an ID.");
    it.home().refuses.insert("add", vec![refused]);
    it.sends("add", "add.id", "somebody");
    assert_eq!(it.told(), ("That isn't an ID.".into(), Tone::Bad));
    assert_eq!(field(&it), "somebody");
    // The next letter does not take the reason away before it was read.
    it.send(None, Happening::Typed("add.id".into(), "somebody2".into()));
    assert_eq!(it.told(), ("That isn't an ID.".into(), Tone::Bad));
    // Another person's ID, from Chat, was refused by nobody.
    it.starts(&json!({ "did": BO }).to_string());
    assert_eq!((field(&it).as_str(), it.told().0.as_str()), (BO, ""));
    let sent = it.asked("add").len();
    it.sends("add", "add.id", "  ");
    assert_eq!(it.asked("add").len(), sent, "an empty field sends nothing");
}

/// Whoever has no contact yet sees how two people find each other, and what a
/// friend sends can be pasted as it is.
#[test]
fn an_invite_is_copied_whole_and_pasted_whole() {
    let mut it = Window::new(Fake::with(Vec::new()));
    let me = it.home().me["id"].as_str().unwrap().to_string();
    let name = it.home().me["name"].as_str().unwrap().to_string();
    let message = format!(
        "{name} invites you to write to each other on Home.\nOpen People on your Home and paste this message:\n{me}"
    );
    let copies = |it: &Window, id: &str| it.button(id).and_then(|button| button.copies);
    assert_eq!(copies(&it, "invite.copy"), Some(message.clone()));
    assert!(it.body("invite.picture").is_some());
    let words = it.words();
    assert!(words.contains("Anyone with your invite or your ID can send you a request."));
    it.home().me["public"]["in_community"] = json!(true);
    it.send(None, Happening::ServiceChanged("profile".into()));
    assert!(!it.words().contains("Only people with your invite"));
    assert!(it.body("invite.note").is_none());

    // A field of one line joins what was pasted.
    let pasted = message.replace(&me, ANNA).replace('\n', " ");
    it.send(None, Happening::Typed("add.id".into(), pasted.clone()));
    assert_eq!(it.asked("who"), [json!({ "id": ANNA })]);
    it.sends("add", "add.id", &pasted);
    assert_eq!(it.asked("add"), [json!({ "id": ANNA })]);
    let joined = message.replace(&me, ANNA).replace('\n', "");
    it.send(None, Happening::Typed("add.id".into(), joined));
    assert_eq!(it.asked("who").last().unwrap(), &json!({ "id": ANNA }));
    // Two different ones name nobody: Home says what is wrong with it.
    let both = format!("{ANNA} {BO}");
    it.sends("add", "add.id", &both);
    assert_eq!(it.asked("add").last().unwrap(), &json!({ "id": both }));

    // With a contact the invite stands under Profile.
    let mut it = Window::new(Fake::with(vec![contact(ANNA, "Anna", "connected")]));
    assert!(it.button("invite.copy").is_none());
    it.page(Tab::Profile);
    assert_eq!(copies(&it, "me.id.invite"), Some(message));
}

/// The own number stands beside the invite and under Profile, as Home knows it
/// now. While Home cannot say whether there is one, nothing is said about it.
#[test]
fn the_own_number_is_shown_and_no_line_forgets_it() {
    const WITHOUT_NUMBER: &str = "Anyone with your invite or your ID can send you a request.";
    const WITH_NUMBER: &str =
        "Anyone with your invite, your ID or your number can send you a request.";
    let mut it = Window::new(Fake::with(Vec::new()));
    let hint = |it: &Window| match it.body("add.id") {
        Some(Body::Field(field)) => field.hint,
        _ => panic!(),
    };
    let copies = |it: &Window, id: &str| it.button(id).and_then(|button| button.copies);
    let number = |it: &mut Window, known: bool, own: Option<&str>| {
        it.home().me["number"] = json!({ "known": known, "own": own });
        it.send(None, Happening::ServiceChanged("profile".into()));
    };
    assert!(!hint(&it).contains("Elastos Number"));

    number(&mut it, false, None);
    assert!(hint(&it).contains("Elastos Number"));
    assert!(!it.words().contains("can find you"), "{}", it.words());
    assert!(it.body("invite.note").is_none(), "{}", it.words());
    assert!(it.button("invite.number.copy").is_none());

    number(&mut it, true, None);
    assert!(it.words().contains(WITHOUT_NUMBER));

    number(&mut it, true, Some("1234-5678"));
    let words = it.words();
    assert!(words.contains(WITH_NUMBER) && !words.contains(WITHOUT_NUMBER));
    assert!(words.contains("1234-5678"), "{words}");
    assert_eq!(
        copies(&it, "invite.number.copy").as_deref(),
        Some("1234-5678")
    );
    it.page(Tab::Profile);
    assert_eq!(copies(&it, "me.number.copy").as_deref(), Some("1234-5678"));
    // Somebody else has it by now.
    number(&mut it, true, None);
    assert!(it.button("me.number.copy").is_none());
    assert!(!it.words().contains("1234-5678"));
}

#[test]
fn a_home_without_a_way_to_others_promises_no_invite() {
    let mut home = Fake::with(Vec::new());
    home.me["public"]["reachable"] = json!(false);
    let mut it = Window::new(home);
    assert!(it
        .words()
        .contains("This Home has no way to other people's Homes, so nobody can be added here."));
    assert!(it.body("add").is_none() && it.button("invite.copy").is_none());
    it.page(Tab::Profile);
    assert!(it.button("me.id.copy").is_some() && it.button("me.id.invite").is_none());
    assert!(!it.words().contains("Give it to somebody"));
}

/// The number of contacts is of those who are contacts, and not of everybody
/// that was asked once.
#[test]
fn requests_and_former_contacts_are_not_counted_as_contacts() {
    let people = vec![
        contact(ANNA, "Anna", "connected"),
        contact(BO, "Bo", "requested"),
    ];
    let it = Window::new(Fake::with(people));
    assert!(it.words().contains("Contacts (1)"), "{}", it.words());
    assert_eq!(it.last_rows().len(), 2);
}

/// The same buttons stand beside everybody. A press that was meant for the one
/// does nothing when the pane of somebody else has come meanwhile.
#[test]
fn a_press_beside_one_person_does_not_reach_the_next_one() {
    use elastos_capsule_os::v3::words::Meant;
    // Also when both have the same name.
    for name in ["Bo", "Anna"] {
        let people = vec![
            contact(ANNA, "Anna", "connected"),
            contact(BO, name, "connected"),
        ];
        let mut it = Window::new(Fake::with(people));
        it.open(ANNA);
        let first = screen(&it.app);
        it.open(ANNA);
        let again = screen(&it.app);
        it.open(BO);
        let other = screen(&it.app);
        let fits = |now: &[Element], what: &Happening| {
            let mut meant = Meant::default();
            meant.renew(&[], &first, 1);
            meant.renew(&first, now, 2);
            meant.fits(now, what, 1)
        };
        for button in ["person.chat", "person.remove", "person.block"] {
            assert!(it.button(button).is_some());
            let what = Happening::Pressed(button.into());
            assert!(fits(&again, &what), "the same person: {button}");
            assert!(!fits(&other, &what), "{name} after Anna: {button}");
        }
        assert!(fits(&other, &Happening::Left("people.split".into())));
    }
}

/// The question is about whom the person pressed last. A yes that was meant for the
/// question before does not reach it, also when both have the same words.
#[test]
fn a_yes_is_for_the_question_that_stood_there() {
    use elastos_capsule_os::v3::words::Meant;
    let people = vec![
        contact(ANNA, "Anna", "connected"),
        contact(BO, "Anna", "connected"),
    ];
    let mut it = Window::new(Fake::with(people));
    let yes = Happening::Confirmed("question".into());
    it.open(ANNA);
    it.send(Some(1), Happening::Pressed("person.block".into()));
    let first = screen(&it.app);
    // The same press once more, or news of Home, is the same question.
    it.send(Some(2), Happening::Pressed("person.block".into()));
    it.send(None, Happening::ServiceChanged("contacts".into()));
    let again = screen(&it.app);
    it.open(BO);
    it.send(Some(3), Happening::Pressed("person.block".into()));
    let other = screen(&it.app);
    let fits = |now: &[Element]| {
        let mut meant = Meant::default();
        meant.renew(&[], &first, 1);
        meant.renew(&first, now, 2);
        meant.fits(now, &yes, 1)
    };
    let title = |drawn: &[Element]| {
        let asks = drawn.iter().find(|it| it.id == "question").unwrap();
        matches!(&asks.body, Body::Dialog(asks) if asks.title.contains("Anna"))
    };
    assert!(title(&first) && title(&other));
    assert!(fits(&again) && !fits(&other));
    it.send(Some(4), yes);
    assert_eq!(it.asked("block"), [json!({ "id": named(BO) })]);
    assert!(it.body("question").is_none());
}

/// A contact with a new key: the page says why nothing goes out, whom to ask
/// and what to type, and sends just that contact's digits.
#[test]
fn a_contact_with_a_new_key_waits_for_the_digits() {
    let people = vec![
        contact(ANNA, "Anna", "on_hold"),
        contact(BO, "Bo", "connected"),
    ];
    let mut it = Window::new(Fake::with(people));
    it.open(BO);
    assert!(it.body("confirm").is_none());
    it.open(ANNA);
    assert!(it.button("person.chat").is_none());
    assert!(it.words().contains("do not ask in Chat"), "{}", it.words());

    let refused = Refused::invalid("Type all 24 digits.");
    it.home().refuses.insert("confirm", vec![refused]);
    let digits = |it: &Window| {
        let fields = screen(&it.app).into_iter().map(|it| it.id);
        fields.into_iter().find(|id| id.starts_with(DIGITS))
    };
    let hers = digits(&it).unwrap();
    it.sends("confirm", &hers, "1234");
    assert_eq!(it.told(), ("Type all 24 digits.".into(), Tone::Bad));
    let field = |it: &Window| match it.body(&digits(it)?) {
        Some(Body::Field(field)) => Some(field.value),
        _ => None,
    };
    assert_eq!(field(&it).as_deref(), Some("1234"), "nothing typed is lost");
    // What was typed for Anna never stands in the field of somebody else.
    it.home().set(BO, "on_hold");
    it.send(None, Happening::ServiceChanged("contacts".into()));
    it.open(BO);
    assert_eq!(field(&it).as_deref(), Some(""));
    // Nor does what the page still holds, which nobody has told: the field is another.
    assert_ne!(digits(&it).unwrap(), hers);
    it.open(ANNA);
    assert_eq!(field(&it).as_deref(), Some("1234"));
    let hers = digits(&it).unwrap();
    it.sends("confirm", &hers, " 1111 2222 3333 4444 5555 6666 ");
    assert_eq!(
        it.asked("confirm"),
        [
            json!({ "id": named(ANNA), "digits": "1234" }),
            json!({ "id": named(ANNA), "digits": "1111 2222 3333 4444 5555 6666" }),
        ]
    );
    assert_eq!(it.told(), ("That is their key.".into(), Tone::Good));
    assert_eq!(field(&it), None);
}

/// What was typed beside Anna goes out for her alone, also when a page sends the
/// form of Bo without his field.
#[test]
fn digits_for_a_contact_with_a_new_key_go_to_nobody_else() {
    let people = vec![
        contact(ANNA, "Anna", "on_hold"),
        contact(BO, "Bo", "on_hold"),
    ];
    let mut it = Window::new(Fake::with(people));
    it.open(ANNA);
    let fields = screen(&it.app).into_iter().map(|it| it.id);
    let hers = { fields }.find(|id| id.starts_with(DIGITS)).unwrap();
    it.send(None, Happening::Typed(hers, "1234".into()));
    it.open(BO);
    it.send(Some(8), Happening::FormSent("confirm".into(), Vec::new()));
    assert_eq!(
        it.asked("confirm"),
        [json!({ "id": named(BO), "digits": "" })]
    );
}

/// Whoever exchanged their key hands out an ID in two parts. Both have to reach
/// Home: the first part names the key, and no thief has it.
#[test]
fn an_id_in_two_parts_stays_whole() {
    let id = "did:key:z6MkNew#z6MkBo";
    for text in [id.to_string(), invite("Bo", id), format!("({id})")] {
        assert_eq!(invited(&text), Some(id), "{text}");
    }
    assert_eq!(invited("did:key:z6MkNew#z6MkBo did:key:z6MkBo"), None);
    let handed = |id: &str| wanted(json!({ "did": id }).to_string().as_bytes());
    assert_eq!(handed(id).as_deref(), Some(id));
    for bad in [
        "did:key:z6MkNew#",
        "did:key:z#z6MkBo",
        "did:key:z6MkNew#z6MkA#z6MkB",
    ] {
        assert_eq!(handed(bad), None, "{bad}");
    }
}

/// Who an ID belongs to is said before anything is sent.
#[test]
fn a_whole_id_is_looked_up_and_a_part_of_one_is_not() {
    let mut it = Window::new(Fake::with(vec![contact(ANNA, "Anna", "connected")]));
    let types = |text: &str| Happening::Typed("add.id".into(), text.into());
    for part in ["d", "did:key:", "did:key:z6", "Anna", ""] {
        it.send(None, types(part));
        assert!(
            it.asked("who").is_empty() && it.body("add.who").is_none(),
            "{part}"
        );
    }
    let says = |it: &Window| match it.body("add.who") {
        Some(Body::Status(status)) => (status.text, status.tone),
        _ => panic!("{}", it.words()),
    };
    it.send(None, types(&format!(" {BO}")));
    assert_eq!(it.asked("who"), [json!({ "id": BO })]);
    assert_eq!(says(&it).0, "Your Home does not know this person yet.");
    it.send(None, types(&format!("{BO} ")));
    assert_eq!(it.asked("who").len(), 1, "the same ID");
    let refused = Refused::invalid("That's this Home's device ID.");
    it.home().refuses.insert("who", vec![refused]);
    it.send(None, types("did:key:z6MkDevice"));
    assert_eq!(
        says(&it),
        ("That's this Home's device ID.".into(), Tone::Bad)
    );
    // No answer is no refusal: the person can still send.
    it.home()
        .refuses
        .insert("who", vec![Refused::unavailable("")]);
    it.send(None, types("did:key:z6MkSilent"));
    assert!(it.body("add.who").is_none() && it.body("add").is_some());
    assert!(it.asked("add").is_empty());
    // A number is looked up too, once it is whole.
    let before = it.asked("who").len();
    for part in ["3141", "3141-592", "3141-59267", "3141-592x"] {
        it.send(None, types(part));
    }
    assert_eq!(it.asked("who").len(), before);
    it.send(None, types("3141 5927"));
    assert_eq!(it.asked("who")[before..], [json!({ "id": "3141 5927" })]);
}

/// Nobody is asked by a number before the person read who is behind it, and the
/// request names that one. Falsifiers: send with the form; let the button ask
/// whoever is behind the number by then; send nothing and say nothing when Home is
/// silent; offer it for somebody whom Home knows already.
#[test]
fn a_number_asks_only_the_person_whom_home_named() {
    let mut it = Window::new(Fake::with(Vec::new()));
    let (looks, asks) = (
        |it: &mut Window| it.asked("who").len(),
        |it: &mut Window| it.asked("add"),
    );
    // Pasted and sent in one go: nobody has read the answer yet.
    it.home().behind = "ab12".into();
    it.sends("add", "add.id", "3141 5927");
    assert_eq!((looks(&mut it), asks(&mut it).len()), (1, 0));
    assert!(it.button("add.ask.ab12").is_some());
    // The form comes with a number that the page has not looked up yet.
    it.home().behind = "cd34".into();
    let values = vec![FormValue {
        id: "add.id".into(),
        value: Given::Text("2718 2814".into()),
    }];
    it.send(Some(8), Happening::FormSent("add".into(), values));
    assert_eq!((looks(&mut it), asks(&mut it).len()), (2, 0));
    // A press beside the one before is not for the one who stands there now.
    let press = |it: &mut Window, who: &str| {
        it.send(Some(8), Happening::Pressed(format!("add.ask.{who}")));
    };
    press(&mut it, "ab12");
    assert!(asks(&mut it).is_empty());
    // It is somebody else's when the request comes. Then Home names them first.
    let words = "This number has changed since. Look again.";
    let refused = Refused::invalid(words);
    it.home().refuses.insert("add", vec![refused]);
    press(&mut it, "cd34");
    let sent = json!({ "id": "2718 2814", "person": "cd34" });
    assert_eq!(asks(&mut it), std::slice::from_ref(&sent));
    assert_eq!(it.told(), (words.into(), Tone::Bad));
    assert!(it.button("add.ask.cd34").is_none());
    it.home().behind = "ef56".into();
    it.sends("add", "add.id", "2718 2814");
    assert_eq!((looks(&mut it), asks(&mut it).len()), (3, 1));
    assert_eq!(it.told().0, "");
    press(&mut it, "ef56");
    let next = json!({ "id": "2718 2814", "person": "ef56" });
    assert_eq!(asks(&mut it), [sent, next]);
    // Silence names nobody, and the person hears of it.
    let silent = vec![Refused::unavailable(""), Refused::unavailable("")];
    it.home().refuses.insert("who", silent);
    it.sends("add", "add.id", "1618 0339");
    assert_eq!(asks(&mut it).len(), 2);
    let Some(Body::Status(status)) = it.body("add.who") else {
        panic!("{}", it.words());
    };
    assert_eq!((status.text.as_str(), status.tone), (SILENT, Tone::Bad));
    // Somebody who asked already is answered in Inbox, and gets no request.
    it.home().asked_first = true;
    it.sends("add", "add.id", "2718 2814");
    assert!(it.button("add.inbox").is_some());
    assert!(it.button("add.ask.ef56").is_none(), "{}", it.words());
}

#[test]
fn the_own_id_is_a_picture_too_and_can_be_saved() {
    let mut it = Window::new(Fake::with(Vec::new()));
    it.page(Tab::Profile);
    assert_eq!(it.home().pictures.len(), 1);
    assert_eq!(it.home().pictures[0].0, MY_ID);
    assert!(it.body("me.id.picture").is_some());
    it.press("me.id.save");
    let (press, name, bytes) = it.home().saved[0].clone();
    assert_eq!((press, name.as_str()), (7, "My ID.png"));
    assert_eq!(bytes, it.home().pictures[0].1);
    // The same ID is drawn once. Another one is another picture.
    it.send(None, Happening::ServiceChanged("profile".into()));
    assert_eq!(it.home().pictures.len(), 1);
    it.home().me["id"] = json!(ANNA);
    it.home()
        .refuses
        .insert("picture", vec![Refused::invalid("no")]);
    it.send(None, Happening::ServiceChanged("profile".into()));
    assert!(
        it.body("me.id.picture").is_none(),
        "without a picture there is the text"
    );
    assert_eq!(
        it.button("me.id.copy").unwrap().copies.as_deref(),
        Some(ANNA)
    );
}

/// Somebody who had asked first is answered in Inbox, and the way there stands
/// below the answer.
#[test]
fn who_asked_first_is_answered_in_inbox() {
    let mut it = Window::new(Fake::with(Vec::new()));
    it.home().asked_first = true;
    assert!(it.button("add.inbox").is_none());
    // Home says so while the person still writes, and again when they send.
    let typed = Happening::Typed("add.id".into(), ANNA.into());
    it.send(None, typed);
    assert!(it.button("add.inbox").is_some());
    let text = |text: &str| Happening::Typed("add.id".into(), text.into());
    it.send(None, text("did:"));
    assert!(it.button("add.inbox").is_none());
    it.sends("add", "add.id", ANNA);
    it.press("add.inbox");
    assert_eq!(it.home().opened, [(7, "inbox".into(), json!({}))]);
}

#[test]
fn an_id_from_another_app_waits_for_the_persons_press() {
    let mut it = Window::new(Fake::with(vec![contact(BO, "Bo", "connected")]));
    it.page(Tab::Public);
    it.open(BO);
    it.starts(&format!(r#"{{"did":"{ANNA}"}}"#));
    let Some(Body::Tabs(tabs)) = it.body("where") else {
        panic!()
    };
    assert_eq!(tabs.chosen, "page.people");
    let Some(Body::Field(field)) = it.body("add.id") else {
        panic!()
    };
    assert_eq!(field.value, ANNA);
    assert!(it.body("person.name").is_none());
    assert!(it.asked("add").is_empty());
    for odd in [
        "",
        "{}",
        r#"{"did":7}"#,
        r#"{"did":"did:key:z"}"#,
        r#"{"did":"did:web:example.org"}"#,
        r#"{"did":"did:key:z6Mk/../x"}"#,
    ] {
        it.starts(odd);
        let Some(Body::Field(field)) = it.body("add.id") else {
            panic!()
        };
        assert_eq!(field.value, ANNA, "{odd}");
    }
}

#[test]
fn public_is_switched_and_people_are_added_and_blocked_from_it() {
    let mut home = Fake::with(Vec::new());
    let ids = ["sha256:a", "sha256:b", "sha256:c", "sha256:d", "sha256:e"];
    let status = ["visible", "contact", "requested", "pending", "new"];
    home.nearby = (0..5)
        .map(|n| visible(ids[n], &format!("P{n}"), status[n]))
        .collect();
    let mut it = Window::new(home);
    it.page(Tab::Public);
    let on = |on| Happening::Toggled("public.on".into(), on);
    it.send(Some(1), on(true));
    assert_eq!(it.asked("public"), [json!({ "on": true })]);
    assert_eq!(it.told().0, "Public is on.");
    assert!(it
        .words()
        .contains("People can find you while you are signed in to Home."));
    let part = it
        .home()
        .parts
        .iter()
        .rfind(|part| part.id == "public.rows")
        .unwrap()
        .clone();
    let shown: Vec<_> = part
        .rows
        .iter()
        .map(|row| (row.cells[1][0].text.as_str(), row.buttons.len()))
        .collect();
    let words = [
        ("", 1),
        ("Contact", 0),
        ("Request sent", 0),
        ("Wants to add you", 0),
        ("", 0),
    ];
    assert_eq!(shown, words);

    it.row("public.rows", ids[0], "add");
    assert_eq!(it.asked("ask"), [json!({ "id": ids[0] })]);
    assert_eq!(it.told().0, "Request sent.");
    it.row("public.rows", ids[1], "public.block");
    assert!(it.words().contains("Block P1? Block"));
    it.send(Some(3), Happening::Confirmed("question".into()));
    assert_eq!(it.asked("block"), [json!({ "id": ids[1] })]);
    assert_eq!(it.rows("public.rows").total, 4);
    it.row("public.rows", ids[1], "add");
    assert_eq!(it.told().0, "This person is no longer public.");
    assert_eq!(it.asked("ask").len(), 1);

    it.press("public.refresh");
    assert_eq!(it.asked("refresh").len(), 1);
    it.home().nearby.clear();
    it.send(Some(1), on(false));
    assert!(it.words().contains("Public is off."));
    assert!(it.body("public.rows").is_none());
}

#[test]
fn a_home_without_public_offers_no_switch() {
    let mut home = Fake::with(Vec::new());
    home.me["public"] = json!({ "can": false, "on": false, "status": "community_left",
        "message": "You left Community." });
    let mut it = Window::new(home);
    it.page(Tab::Public);
    assert!(it.words().contains("You left Community."));
    for id in ["public.on", "public.refresh", "public.rows"] {
        assert!(it.body(id).is_none(), "{id}");
    }
}

/// Thousands of people: Home's page asks for the rows it shows, the app asks
/// Home for those it does not have, and every row comes once and in its place.
#[test]
fn thousands_of_people_come_as_home_asks_for_them() {
    const MANY: usize = 5_000;
    let mut home = Fake::with(many(MANY));
    home.nearby = (0..MANY)
        .map(|n| visible(&format!("sha256:{n:064x}"), &format!("N{n:05}"), "visible"))
        .collect();
    let mut it = Window::new(home);
    let list = it.rows("people.rows");
    assert_eq!((list.total as usize, list.version), (MANY, 1));
    assert!(it.words().contains("Contacts (5000)"));
    let mut seen = Vec::new();
    for first in (0..MANY).step_by(150) {
        it.wants("people.rows", 1, first as u32, 150);
        let part = it.last_part();
        assert_eq!((part.first as usize, part.version), (first, 1));
        seen.extend(part.rows.iter().map(|row| row.key.clone()));
    }
    assert_eq!(seen.len(), MANY);
    let one: Vec<_> = seen.iter().take(3).collect();
    assert_eq!(one, ["contact:00000", "contact:00001", "contact:00002"]);
    assert!(seen.windows(2).all(|pair| pair[0] < pair[1]));
    // Rows that are here are not asked for again.
    let before = it.asked("list").len();
    it.wants("people.rows", 1, 4_900, 100);
    assert_eq!(it.asked("list").len(), before);
    it.wants("people.rows", 1, 4_999, 200);
    assert_eq!(it.last_part().rows.len(), 1);
    it.wants("people.rows", 1, 0, 9_999);
    assert_eq!(it.last_part().rows.len(), MAX_PART_ROWS);
    // Somebody far down can be opened, and an older list gets nothing.
    it.wants("people.rows", 1, 3_000, 30);
    it.open("did:key:z6Mk03007");
    assert!(it.words().contains("\nPerson 03007\n"));
    let parts = it.home().parts.len();
    it.wants("people.rows", 0, 0, 30);
    assert_eq!(it.home().parts.len(), parts);
    it.wants("public.rows", 1, 4_000, 200);
    let near = it.last_part();
    assert_eq!((near.id.as_str(), near.rows.len()), ("public.rows", 200));
}

#[test]
fn a_name_finds_somebody_and_the_list_says_when_nobody_has_it() {
    let mut it = Window::new(Fake::with(many(300)));
    let types = |text: &str| Happening::Typed("people.find".into(), text.into());
    it.send(None, types("00042"));
    assert_eq!(
        it.last_rows(),
        [("Person 00042".into(), "Online now".into())]
    );
    assert_eq!(
        (it.rows("people.rows").total, it.rows("people.rows").version),
        (1, 2)
    );
    assert!(it.words().contains("Contacts (300)"));
    let asked = it.asked("list").len();
    it.send(None, types("00042 "));
    assert_eq!(
        it.asked("list").len(),
        asked,
        "the same name is the same list"
    );
    // What a person is just writing is theirs, with its spaces.
    let Some(Body::Field(field)) = it.body("people.find") else {
        panic!()
    };
    assert_eq!(field.value, "00042 ");
    it.send(None, types("nobody"));
    let empty = it.rows("people.rows").empty;
    assert_eq!(
        empty,
        "Nobody here has “\u{2068}nobody\u{2069}” in their name."
    );
    it.send(None, types(""));
    assert_eq!(it.rows("people.rows").total, 300);
    // With a few people there is nothing to look through.
    let few = Window::new(Fake::with(many(3)));
    assert!(few.body("people.find").is_none());
}

#[test]
fn news_give_the_list_a_new_number_and_no_news_do_not() {
    let mut it = Window::new(Fake::with(vec![contact(ANNA, "Anna", "connected")]));
    let news = || Happening::ServiceChanged("contacts".into());
    it.send(None, news());
    assert_eq!(it.rows("people.rows").version, 1);
    it.open(ANNA);
    it.home().set(ANNA, "removed_you");
    it.send(None, news());
    assert_eq!(it.rows("people.rows").version, 2);
    assert_eq!(
        it.last_rows(),
        [("Anna".into(), "No longer connected".into())]
    );
    assert!(
        it.words().contains("Anna\nNo longer connected\n"),
        "the pane too"
    );
    it.home().contacts.clear();
    it.home().at += 1;
    it.send(None, news());
    assert!(it.body("person.name").is_none());
    it.home().me["name"] = json!("Other");
    it.send(None, Happening::ServiceChanged("profile".into()));
    let Some(Body::Field(name)) = it.body("me.name") else {
        panic!()
    };
    assert_eq!(name.value, "Other");
}

#[test]
fn a_home_that_does_not_answer_is_named_and_the_old_picture_stays() {
    let mut it = Window::new(Fake::with(vec![contact(ANNA, "Anna", "connected")]));
    let silent = || vec![Refused::unavailable("")];
    it.home().refuses.insert("list", silent());
    it.send(None, Happening::ServiceChanged("contacts".into()));
    assert_eq!(it.told(), (OLD.into(), Tone::Warning));
    assert_eq!(it.rows("people.rows").total, 1);
    it.send(None, Happening::ServiceChanged("contacts".into()));
    assert_eq!(it.told().0, "", "it says so only while it is so");
    // Every change that fails says so, and nothing pretends that it worked.
    it.open(ANNA);
    for (operation, press) in [("remove", "person.remove"), ("block", "person.block")] {
        it.home().refuses.insert(operation, silent());
        it.press(press);
        it.send(Some(3), Happening::Confirmed("question".into()));
        assert_eq!(it.told(), (SILENT.into(), Tone::Bad));
        assert!(it.button("person.remove").is_some(), "{operation}");
    }
}

/// No answer is not the same as no contacts, and there is nothing old to see.
#[test]
fn an_app_that_opens_while_home_is_silent_offers_another_try() {
    for operation in ["read", "list"] {
        for news in [false, true] {
            let mut home = Fake::with(vec![contact(ANNA, "Anna", "connected")]);
            let silent = || Refused::unavailable("");
            home.refuses.insert(operation, vec![silent(), silent()]);
            let mut it = Window::new(home);
            let mut again = || {
                assert!(it.words().contains(SILENT), "{operation}");
                for id in ["where", "people.title", "people.rows"] {
                    assert!(it.body(id).is_none(), "{operation}: {id}");
                }
                assert_eq!(it.told().0, "", "{operation}");
                match news {
                    true => it.send(None, Happening::ServiceChanged("contacts".into())),
                    false => it.press("again"),
                }
            };
            again();
            again();
            assert_eq!(it.last_rows().len(), 1, "{operation}");
            assert!(it.words().contains("Contacts (1)"), "{operation}");
            assert_eq!(it.told().0, "");
        }
    }
}

/// The contacts came and the people who are public did not.
#[test]
fn a_silent_home_does_not_say_that_nobody_is_public() {
    let mut home = Fake::with(vec![contact(ANNA, "Anna", "connected")]);
    home.me["public"] = json!({ "can": true, "on": true, "status": "visible",
        "message": "Public is on." });
    home.nearby = vec![visible("sha256:a", "P", "visible")];
    let silent = || Refused::unavailable("");
    home.refuses.insert("nearby", vec![silent(), silent()]);
    let mut it = Window::new(home);
    assert_eq!(it.last_rows(), [("Anna".into(), "Online now".into())]);
    it.page(Tab::Public);
    for _ in 0..2 {
        let words = it.words();
        assert!(!words.contains("Public now"), "{words}");
        assert!(!words.contains("No one else is public"), "{words}");
        assert!(words.contains(SILENT), "{words}");
        it.press("again");
    }
    assert!(it.words().contains("Public now (1)"));
    assert_eq!(it.last_rows(), [("P".into(), "".into())]);
}

/// The list on the screen keeps its name until the other one is here.
#[test]
fn contacts_are_not_called_blocked_while_home_is_silent() {
    let people = vec![
        contact(ANNA, "Anna", "connected"),
        contact(BO, "Bo", "blocked"),
    ];
    let mut it = Window::new(Fake::with(people));
    let silent = vec![Refused::unavailable("")];
    it.home().refuses.insert("list", silent);
    let chosen = || Happening::Chosen("people.show".into(), vec!["blocked".into()]);
    it.send(None, chosen());
    assert_eq!(it.told(), (SILENT.into(), Tone::Warning));
    assert!(it.words().contains("Contacts (1)"), "{}", it.words());
    assert_eq!(it.rows("people.rows").label, "Contacts");
    it.send(None, chosen());
    assert_eq!(it.rows("people.rows").label, "Blocked people");
    assert_eq!(it.last_rows(), [("Bo".into(), "Blocked".into())]);
    assert_eq!(it.told().0, "");
}

#[test]
fn a_refused_right_is_told_and_a_visitor_can_look_and_not_change() {
    let mut home = Fake::with(vec![contact(ANNA, "Anna", "connected")]);
    home.nearby = vec![visible("sha256:a", "P", "visible")];
    home.denies = vec!["elastos://home/contacts read"];
    let mut it = Window::new(home);
    assert!(it.words().contains(NOT_ALLOWED));
    assert!(
        it.home().asked.is_empty(),
        "nothing is asked without the right"
    );
    it.home().denies = vec![
        "elastos://home/contacts write",
        "elastos://home/profile write",
    ];
    it.press("again");
    assert_eq!(it.last_rows().len(), 1);
    it.open(ANNA);
    for id in [
        "add",
        "me",
        "person.remove",
        "person.block",
        "public.refresh",
        "public.menu",
    ] {
        assert!(it.body(id).is_none(), "{id}");
    }
    assert!(it.button("person.chat").is_some());
    assert!(it
        .home()
        .parts
        .iter()
        .filter(|part| part.id == "public.rows")
        .all(|part| part.rows[0].buttons.is_empty()));
    let Some(Body::Toggle(toggle)) = it.body("public.on") else {
        panic!()
    };
    assert!(!toggle.enabled);
    assert!(it.words().contains("Your name: Owner"));
    // An event that comes all the same changes nothing.
    it.send(None, Happening::Toggled("public.on".into(), true));
    assert_eq!(it.told().0, ONLY_LOOK);
    assert!(it.asked("public").is_empty());
}

/// Names from outside are as long and as odd as their owners like.
#[test]
fn a_name_from_outside_breaks_no_screen_and_turns_no_words() {
    let odd = [
        format!("A\u{0}\u{7}\n{}", "ß".repeat(3_000)),
        "invoice_\u{202e}fdp.exe".to_string(),
        "\u{2067}שלום\u{2069}".to_string(),
        "👩‍👩‍👧‍👦".repeat(200),
        " ".to_string(),
    ];
    for name in &odd {
        let mut home = Fake::with(many(200));
        home.contacts.insert(0, contact(ANNA, name, "connected"));
        home.contacts[0]["handle"] = json!(name);
        home.nearby = vec![visible("sha256:a", name, "visible")];
        home.asking = (0..64)
            .map(|n| json!({ "id": format!("sha256:{n:064x}"), "name": name }))
            .collect();
        home.me["name"] = json!(name.trim());
        home.me["public"]["message"] = json!(name);
        let mut it = Window::new(home);
        it.open(ANNA);
        it.press("person.remove");
        let words = it.words();
        assert!(
            !words.contains('\u{202e}') && !words.contains('\u{2067}'),
            "{name:?}"
        );
        it.send(None, Happening::Left("question".into()));
        it.press("person.block");
        it.send(None, Happening::Left("question".into()));
        it.send(
            None,
            Happening::Typed("people.find".into(), name.chars().take(20).collect()),
        );
    }
    let mut it = Window::new(Fake::with(vec![contact(ANNA, &odd[1], "connected")]));
    it.open(ANNA);
    it.press("person.remove");
    assert!(it
        .words()
        .contains("Remove invoice_\u{fffd}fdp.exe from People?"));
}

/// No screen says a word that belongs to Home's own parts.
#[test]
fn no_screen_names_a_technical_word() {
    let mut home = Fake::with(vec![
        contact(ANNA, "Anna", "connected"),
        contact(BO, "Bo", "blocked"),
    ]);
    home.asking = vec![json!({ "id": "sha256:ab", "name": "Cleo" })];
    home.nearby = vec![visible("sha256:a", "P", "visible")];
    let mut words = String::new();
    let mut it = Window::new(home);
    for (state, public) in [("ready", true), ("new", false), ("odd", true)] {
        it.home().me["state"] = json!(state);
        it.home().me["public"]["on"] = json!(public);
        it.home().me["public"]["status"] = json!("visible");
        it.send(None, Happening::ServiceChanged("profile".into()));
        words.push_str(&it.words());
        it.open(ANNA);
        it.press("person.remove");
        words.push_str(&it.words());
        it.press("person.block");
        words.push_str(&it.words());
        it.send(None, Happening::Left("question".into()));
    }
    for line in [
        SILENT,
        OLD,
        NOT_ALLOWED,
        ONLY_LOOK,
        GONE,
        NOT_PUBLIC,
        NOT_KEPT,
    ] {
        words.push_str(line);
    }
    for word in [
        "DID", "Internet", "internet", "network", "Network", "Carrier", "provider", "capsule",
    ] {
        let without = words.replace("did:key", "");
        assert!(!without.contains(word), "{word}");
    }
}

/// Every button that does something hard to take back looks like it.
#[test]
fn what_ends_something_looks_like_it() {
    let mut it = Window::new(Fake::with(vec![contact(ANNA, "Anna", "connected")]));
    it.open(ANNA);
    for id in ["person.remove", "person.block"] {
        assert_eq!(it.button(id).unwrap().look, Shape::Danger, "{id}");
    }
}

/// `scripts/people-screen-layout-smoke.mjs` measures these screens in a real
/// browser, drawn by Home's own page. They are this app's own: a changed screen
/// fails here first, and the line SCREENS of that failure is what to keep.
#[test]
fn the_screens_of_the_layout_test_are_this_apps_own() {
    let mut screens = serde_json::Map::new();
    let mut keep = |name: &str, it: &Window| {
        let mut lists = serde_json::Map::new();
        for part in &it.home().parts {
            let rows = (part.first..).zip(&part.rows);
            let rows: Vec<_> = rows.map(|(at, row)| json!([at, row])).collect();
            lists.insert(
                part.id.clone(),
                json!({ "version": part.version, "rows": rows }),
            );
        }
        let shown = json!({ "elements": screen(&it.app), "rows": lists });
        screens.insert(name.into(), shown);
    };
    let long = "Bartholomew-Maximilian Featherst";
    let mut home = Fake::with(vec![
        contact(ANNA, "Anna", "connected"),
        contact("did:key:z6MkLong", long, "requested"),
        contact("did:key:z6MkNew", "", "requested"),
        contact("did:key:z6MkLi", "李小龙", "removed_you"),
        contact(BO, "Bo", "blocked"),
    ]);
    home.contacts[1]["note"] = json!("not yet");
    home.asking = vec![json!({ "id": format!("sha256:{:064x}", 7), "name": long })];
    home.me["id"] = json!("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK");
    home.me["public"] = json!({ "can": true, "on": true, "status": "visible",
        "message": "Public is on." });
    home.nearby = (0..9)
        .map(|n| {
            let status = if n < 6 { "visible" } else { "contact" };
            visible(&format!("sha256:{n:064x}"), &format!("{long} {n}"), status)
        })
        .collect();
    let mut it = Window::new(home);
    keep("contacts", &it);
    it.open(ANNA);
    keep("contact", &it);
    it.press("person.remove");
    keep("remove", &it);
    it.send(None, Happening::Left("question".into()));
    it.press("person.block");
    keep("block", &it);
    it.send(None, Happening::Left("question".into()));
    it.starts(r#"{"did":"did:key:z6MkfriendXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2do"}"#);
    keep("add-this-person", &it);
    it.page(Tab::Public);
    keep("public", &it);
    it.page(Tab::Profile);
    keep("profile", &it);
    it.page(Tab::People);
    let blocked = Happening::Chosen("people.show".into(), vec!["blocked".into()]);
    it.send(None, blocked);
    it.open(BO);
    keep("blocked", &it);
    let mut new = Fake::with(Vec::new());
    new.me = json!({ "state": "new", "suggested": long,
        "public": { "can": true, "on": false, "status": "off", "message": "Public is off." } });
    keep("first-run", &Window::new(new));
    keep("invite", &Window::new(Fake::with(Vec::new())));
    keep("many", &Window::new(Fake::with(many(40))));
    let screens = Value::Object(screens);
    let kept: Value = serde_json::from_str(include_str!("../tests/screens.json")).unwrap();
    if kept != screens {
        println!("SCREENS {}", serde_json::to_string(&screens).unwrap());
        panic!("the kept screens are older than the app");
    }
}
