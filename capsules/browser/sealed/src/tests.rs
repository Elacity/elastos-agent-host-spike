//! Every screen of the app and everything a person does on it, against a Home
//! that answers as the real service does.

use std::collections::{BTreeSet, VecDeque};
use std::future::Future;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{json, Value};

use crate::app::{Browser, Home, Pace, FIRST_ADDRESS};
use crate::page;
use elastos_capsule_os::v3::words::{Badge, Body, Element, Event, Look, RowsPart, ShownOn};
use elastos_capsule_os::v3::{
    Arrangement, Ending, FileRef, FormValue, Happening, NewFile, Refused, Target, TextRole, Tone,
    Value as Entered, WindowWidth,
};
use elastos_capsule_os::HostError as BusError;

mod draft;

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

/// Home with a person's Browser in it.
struct FakeHome {
    state: Value,
    choices: Value,
    calls: Vec<(String, Value)>,
    refuse: VecDeque<(&'static str, BusError)>,
    deny_right: bool,
    screens: Vec<Vec<Element>>,
    /// The last screen as Home's page gets it, with the marks around names.
    marked: Vec<Element>,
    parts: Vec<RowsPart>,
    titles: Vec<String>,
    focused: Vec<String>,
    opened: Vec<(Option<u64>, String, Value)>,
    file: Vec<u8>,
    given: Vec<u8>,
    download: Vec<u8>,
    saves: Vec<(Option<u64>, NewFile)>,
    saved: Vec<u8>,
    blocked_save: Option<u64>,
    ended_saves: Vec<u64>,
}

fn closed(permission: &str) -> Value {
    json!({ "stage": "closed", "permission": permission, "said": null, "request": null })
}

fn tab(id: u32, address: &str, title: &str) -> Value {
    json!({ "id": format!("tab:{id}"), "address": address, "title": title, "loading": false, "failed": false, "can_go_back": false, "can_go_forward": false })
}

fn open(tabs: Vec<Value>) -> Value {
    json!({
        "stage": "open", "permission": "on", "picture": "browser:0123", "many_tabs": true, "said": null,
        "front": tabs[0]["id"], "tabs": tabs, "downloads": [], "asks_file": null, "notice": null,
    })
}

fn news_and_shop() -> Value {
    open(vec![
        tab(1, "https://news.example/today", "The News"),
        tab(2, "https://www.shop.example/", "Shop"),
    ])
}

impl FakeHome {
    fn with(state: Value) -> Self {
        Self {
            state,
            choices: json!({
                "displays": [{ "id": "local", "name": "This computer" }, { "id": "remote-engine-1", "name": "Ada's computer" }],
                "show_displays": true, "display": "", "way_out": "",
                "ways_out": [{ "id": "exit-1", "name": "Ada" }],
            }),
            calls: Vec::new(),
            refuse: VecDeque::new(),
            deny_right: false,
            screens: Vec::new(),
            marked: Vec::new(),
            parts: Vec::new(),
            titles: Vec::new(),
            focused: Vec::new(),
            opened: Vec::new(),
            file: Vec::new(),
            given: Vec::new(),
            download: Vec::new(),
            saves: Vec::new(),
            saved: Vec::new(),
            blocked_save: None,
            ended_saves: Vec::new(),
        }
    }

    /// What was asked for, without the looks at `state`.
    fn deeds(&mut self) -> Vec<(String, Value)> {
        let calls = std::mem::take(&mut self.calls);
        calls
            .into_iter()
            .filter(|(name, _)| name != "state")
            .collect()
    }

    fn screen(&self) -> &[Element] {
        self.screens.last().expect("a screen is shown")
    }

    fn find(&self, id: &str) -> Option<&Body> {
        self.screen()
            .iter()
            .find(|element| element.id == id)
            .map(|element| &element.body)
    }

    fn says(&self) -> String {
        let words = self.screen().iter().map(|element| match &element.body {
            Body::Text(text) => text.spans.iter().map(|span| span.text.clone()).collect(),
            Body::Status(status) => status.text.clone(),
            Body::Button(button) => button.label.clone(),
            Body::Dialog(dialog) => dialog.title.clone(),
            Body::Progress(progress) => progress.label.clone(),
            Body::Page(page) => page.label.clone(),
            _ => String::new(),
        });
        words
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn enabled(&self, id: &str) -> bool {
        matches!(self.find(id), Some(Body::Button(button)) if button.enabled)
    }
}

impl Home for FakeHome {
    async fn show(&mut self, elements: Vec<Element>) -> Result<(), BusError> {
        check(&elements);
        self.marked.clone_from(&elements);
        self.screens.push(elements.into_iter().map(read).collect());
        Ok(())
    }

    async fn name(&mut self, title: &str) -> Result<(), BusError> {
        assert!(!title.trim().is_empty() && title.len() <= 200);
        self.titles.push(page::homes(title));
        Ok(())
    }

    async fn focus(&mut self, id: &str) -> Result<(), BusError> {
        assert!(self.find(id).is_some(), "{id} is on the screen");
        self.focused.push(id.into());
        Ok(())
    }

    async fn rows(&mut self, part: RowsPart) -> Result<(), BusError> {
        assert!(part.rows.len() <= 200);
        for row in &part.rows {
            assert!(
                !row.key.is_empty()
                    && row.key.len() <= 128
                    && row.buttons.len() <= 4
                    && row.badges.len() <= 4
            );
        }
        let mut part = part;
        for span in part
            .rows
            .iter_mut()
            .flat_map(|row| row.cells.iter_mut().flatten())
        {
            span.text = page::homes(&span.text);
        }
        self.parts.push(part);
        Ok(())
    }

    async fn browser(&mut self, operation: &str, params: Value) -> Result<Value, BusError> {
        if self.deny_right {
            return Err(BusError::Denied("Browser may not do this.".into()));
        }
        self.calls.push((operation.into(), params.clone()));
        if let Some(at) = self.refuse.iter().position(|(name, _)| *name == operation) {
            return Err(self.refuse.remove(at).unwrap().1);
        }
        Ok(match operation {
            "state" => self.state.clone(),
            "choices" => self.choices.clone(),
            "give-file" => {
                let part = STANDARD.decode(params["part"].as_str().unwrap()).unwrap();
                assert_eq!(params["from"], self.given.len());
                assert!(part.len() <= 512 * 1024);
                self.given.extend(part);
                if self.given.len() as u64 == params["size"].as_u64().unwrap() {
                    self.state["asks_file"] = Value::Null;
                }
                json!({ "got": self.given.len() })
            }
            "download-read" => {
                let from = params["from"].as_u64().unwrap() as usize;
                let to = (from + params["max"].as_u64().unwrap() as usize).min(self.download.len());
                json!({ "size": self.download.len(), "from": from, "part": STANDARD.encode(&self.download[from..to]) })
            }
            "new-tab" => json!({ "tab": "tab:9" }),
            _ => json!({}),
        })
    }

    async fn open_app(
        &mut self,
        press: Option<u64>,
        app: &str,
        start: &Value,
    ) -> Result<(), BusError> {
        if press.is_none() {
            return Err(BusError::Denied("this needs a press of the person".into()));
        }
        self.opened.push((press, app.into(), start.clone()));
        Ok(())
    }

    async fn read_file(&mut self, grant: &str, from: u64, max: u32) -> Result<Vec<u8>, BusError> {
        assert_eq!(grant, "grant:photo");
        let from = from as usize;
        Ok(
            self.file[from.min(self.file.len())..(from + max as usize).min(self.file.len())]
                .to_vec(),
        )
    }

    async fn save(&mut self, press: Option<u64>, file: NewFile) -> Result<u64, BusError> {
        if press.is_none() {
            return Err(BusError::Denied("this needs a press of the person".into()));
        }
        self.saves.push((press, file));
        Ok(self.saves.len() as u64)
    }

    async fn put(&mut self, save: u64, from: u64, part: Vec<u8>) -> Result<(), BusError> {
        if self.blocked_save == Some(save) {
            return Err(BusError::Unavailable("Disk full".into()));
        }
        assert_eq!(
            from,
            self.saved.len() as u64,
            "the parts come in their order"
        );
        assert!(part.len() <= 1024 * 1024);
        self.saved.extend(part);
        Ok(())
    }

    async fn end_save(&mut self, save: u64) -> Result<(), BusError> {
        self.ended_saves.push(save);
        Ok(())
    }
}

/// An element as a person reads it.
fn read(mut element: Element) -> Element {
    let plain = |text: &mut String| *text = page::homes(text);
    match &mut element.body {
        Body::Text(text) => text.spans.iter_mut().for_each(|span| plain(&mut span.text)),
        Body::Status(status) => plain(&mut status.text),
        Body::Button(button) => plain(&mut button.label),
        Body::Dialog(dialog) => plain(&mut dialog.title),
        Body::Progress(progress) => plain(&mut progress.label),
        Body::Page(tab) => plain(&mut tab.label),
        Body::Surface(surface) => plain(&mut surface.label),
        Body::Choice(choice) => choice
            .options
            .iter_mut()
            .for_each(|option| plain(&mut option.label)),
        _ => {}
    }
    element
}

const ICONS: &str = "home back forward up down close check plus minus search menu more settings edit trash restore copy cut paste save download upload share link open folder file document picture music video archive person people chat mail bell star heart lock unlock key shield wallet card send receive refresh play pause stop next previous volume mute keyboard game globe calendar clock info warning error question eye eye-off filter sort list grid table code terminal pin flag tag sun moon";

/// The rules of docs/UI_V03.md that a screen of this app can break.
fn check(elements: &[Element]) {
    let icon = |icon: &Option<String>| {
        icon.iter()
            .for_each(|icon| assert!(ICONS.split(' ').any(|known| known == icon), "{icon}"))
    };
    let label = |label: &str| {
        assert!(
            !label.trim().is_empty() && label.len() <= 200 && !label.chars().any(char::is_control),
            "{label:?}"
        )
    };
    let mut ids = BTreeSet::new();
    let holds = |id: &str| {
        elements
            .iter()
            .find(|element| element.id == id)
            .map(|element| &element.body)
    };
    for element in elements {
        let id = &element.id;
        assert!(
            !id.is_empty()
                && id.len() <= 64
                && id.bytes().all(|byte| byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || b"._-".contains(&byte)),
            "{id}"
        );
        if let Some(parent) = &element.parent {
            assert!(ids.contains(parent.as_str()), "{id} stands after {parent}");
            assert!(matches!(
                holds(parent),
                Some(
                    Body::Group(_)
                        | Body::Form(_)
                        | Body::Tabs(_)
                        | Body::Page(_)
                        | Body::Dialog(_)
                )
            ));
        }
        assert!(ids.insert(id.as_str()), "{id} is there twice");
        match &element.body {
            // A region has a name to be found by.
            Body::Group(group)
                if matches!(
                    group.arrangement,
                    Arrangement::Section | Arrangement::Toolbar
                ) =>
            {
                label(&group.label)
            }
            Body::Button(button) => {
                label(&button.label);
                icon(&button.icon);
                if let Some(menu) = &button.menu {
                    assert!(matches!(holds(menu), Some(Body::Menu(_))));
                }
            }
            Body::Menu(menu) => {
                assert!(
                    element.parent.is_none() && !menu.items.is_empty() && menu.items.len() <= 64
                );
                for item in &menu.items {
                    label(&item.label);
                    icon(&item.icon);
                    assert!(ids.insert(item.id.as_str()), "{} is there twice", item.id);
                }
            }
            Body::Dialog(dialog) => {
                assert!(element.parent.is_none());
                label(&dialog.title);
                label(&dialog.cancel);
            }
            Body::Tabs(tabs) => {
                let pages = elements
                    .iter()
                    .filter(|page| page.parent.as_ref() == Some(id))
                    .count();
                assert!((1..=32).contains(&pages));
                assert!(matches!(holds(&tabs.chosen), Some(Body::Page(_))));
            }
            Body::Page(page) => {
                label(&page.label);
                icon(&page.icon);
            }
            Body::Form(form) => {
                label(&form.label);
                label(&form.send_label);
            }
            Body::Field(field) => assert!(
                field.value.len() <= field.max_bytes as usize && !field.value.contains('\n')
            ),
            Body::Choice(choice) => {
                label(&choice.label);
                let keys: Vec<_> = choice.options.iter().map(|option| &option.key).collect();
                assert_eq!(keys.iter().collect::<BTreeSet<_>>().len(), keys.len());
                assert!(
                    choice.options.len() <= 500
                        && choice.chosen.iter().all(|key| keys.contains(&key))
                );
                choice
                    .options
                    .iter()
                    .for_each(|option| label(&option.label));
            }
            Body::Progress(progress) => label(&progress.label),
            Body::Status(status) => assert!(status.text.len() <= 1_000),
            Body::Surface(surface) => label(&surface.label),
            Body::FileButton(button) => icon(&button.icon),
            Body::Text(text) => assert!(text.spans.iter().all(|span| span.text.len() <= 1_000)),
            Body::Rows(rows) => label(&rows.label),
            Body::Group(_) | Body::Rule => {}
            other => panic!("this app shows no {other:?}"),
        }
    }
    let words = format!("{elements:?}").to_lowercase();
    for word in [
        "internet",
        "network",
        "carrier",
        "did:",
        "runtime",
        "engine_",
        "localhost",
    ] {
        assert!(!words.contains(word), "{word} is no word for a person");
    }
}

fn started(home: &mut FakeHome) -> Browser {
    let mut app = Browser::default();
    drive(app.start(home)).unwrap();
    app
}

fn running(home: &mut FakeHome) -> Browser {
    let mut app = started(home);
    app.begun = true;
    home.calls.clear();
    app
}

fn does(app: &mut Browser, home: &mut FakeHome, what: Happening) {
    drive(app.event(
        home,
        Event {
            window: 0,
            press: Some(7),
            what,
        },
    ))
    .unwrap();
}

fn presses(app: &mut Browser, home: &mut FakeHome, id: &str) {
    does(app, home, Happening::Pressed(id.into()));
}

fn types(app: &mut Browser, home: &mut FakeHome, address: &str) {
    let value = FormValue {
        id: page::ADDRESS.into(),
        value: Entered::Text(address.into()),
    };
    does(
        app,
        home,
        Happening::FormSent(page::ADDRESS_FORM.into(), vec![value]),
    );
}

fn one(name: &str, params: Value) -> Vec<(String, Value)> {
    vec![(name.into(), params)]
}

// -- opening ---------------------------------------------------------------------

#[test]
fn a_fresh_browser_opens_the_first_page_and_a_named_one_its_own() {
    for (start, address) in [
        (json!({}), FIRST_ADDRESS),
        (
            json!({ "address": "https://news.example/" }),
            "https://news.example/",
        ),
        (
            json!({ "url": "https://news.example/" }),
            "https://news.example/",
        ),
        (json!({ "address": "  " }), FIRST_ADDRESS),
    ] {
        let mut home = FakeHome::with(closed("on"));
        let mut app = started(&mut home);
        drive(app.message(&mut home, &serde_json::to_vec(&start).unwrap())).unwrap();
        assert_eq!(
            home.deeds(),
            one("open", json!({ "address": address })),
            "{start}"
        );
    }
}

#[test]
fn a_bad_start_opens_nothing_even_when_the_window_appears() {
    for bytes in [
        b"\xff not json".as_slice(),
        br#""text""#,
        b"null",
        b"[]",
        br#"{"address":42}"#,
        br#"{"old_url":"news.example"}"#,
    ] {
        let mut home = FakeHome::with(closed("on"));
        let mut app = started(&mut home);
        drive(app.message(&mut home, bytes)).unwrap();
        does(
            &mut app,
            &mut home,
            Happening::WindowShown(WindowWidth::Wide),
        );
        assert_eq!(home.deeds(), [], "{bytes:?}");
        types(&mut app, &mut home, "news.example");
        assert_eq!(
            home.deeds(),
            one("open", json!({ "address": "news.example", "tab": null }))
        );
    }
}

#[test]
fn the_first_window_opens_one_page_even_without_a_start_message() {
    for start in [None, Some("https://news.example/")] {
        let mut home = FakeHome::with(closed("on"));
        let mut app = started(&mut home);
        if let Some(address) = start {
            let message = json!({ "address": address }).to_string();
            drive(app.message(&mut home, message.as_bytes())).unwrap();
        }
        does(
            &mut app,
            &mut home,
            Happening::WindowShown(WindowWidth::Wide),
        );
        assert_eq!(
            home.deeds(),
            one("open", json!({ "address": start.unwrap_or(FIRST_ADDRESS) }))
        );
        does(&mut app, &mut home, Happening::WindowHidden);
        does(
            &mut app,
            &mut home,
            Happening::WindowShown(WindowWidth::Compact),
        );
        drive(app.message(&mut home, b"{}")).unwrap();
        assert_eq!(home.deeds(), []);
    }
}

#[test]
fn an_address_typed_before_the_window_is_shown_keeps_its_word() {
    let mut home = FakeHome::with(closed("on"));
    let mut app = started(&mut home);
    let refusal = "Browser opens addresses that begin with http or https.";
    home.refuse
        .push_back(("open", BusError::Invalid(refusal.into())));
    types(&mut app, &mut home, "file:///etc/passwd");
    home.deeds();
    does(
        &mut app,
        &mut home,
        Happening::WindowShown(WindowWidth::Compact),
    );
    drive(app.message(&mut home, b"{}")).unwrap();
    assert_eq!(home.deeds(), []);
    assert!(home.says().contains(refusal), "{}", home.says());
}

#[test]
fn a_running_browser_takes_a_link_in_a_new_tab_and_leaves_the_page_alone_without_one() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    drive(app.message(&mut home, br#"{"address":"https://link.example/"}"#)).unwrap();
    assert_eq!(
        home.deeds(),
        one("new-tab", json!({ "address": "https://link.example/" }))
    );
    drive(app.message(&mut home, b"{}")).unwrap();
    assert_eq!(home.deeds(), []);
    // An Engine that shows one page has no other place for it.
    home.state["many_tabs"] = json!(false);
    drive(app.event(
        &mut home,
        Event {
            window: 0,
            press: None,
            what: Happening::ServiceChanged("browser".into()),
        },
    ))
    .unwrap();
    drive(app.message(&mut home, br#"{"address":"https://link.example/"}"#)).unwrap();
    assert_eq!(
        home.deeds(),
        one("open", json!({ "address": "https://link.example/" }))
    );
}

#[test]
fn a_browser_that_was_turned_off_does_not_ask_by_itself() {
    let mut home = FakeHome::with(closed("off"));
    let mut app = started(&mut home);
    drive(app.message(&mut home, b"{}")).unwrap();
    assert_eq!(home.deeds(), []);
    assert!(home.says().contains("Browser may not open websites"));
    presses(&mut app, &mut home, "ask");
    assert_eq!(
        home.deeds(),
        one("open", json!({ "address": FIRST_ADDRESS }))
    );
}

#[test]
fn an_address_is_opened_as_typed_and_the_keys_go_to_the_page() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    types(&mut app, &mut home, "  shop.example/cart ");
    assert_eq!(
        home.deeds(),
        one(
            "open",
            json!({ "address": "shop.example/cart", "tab": "tab:1" })
        )
    );
    assert_eq!(home.focused, [page::PICTURE]);
    types(&mut app, &mut home, "   ");
    assert_eq!(home.deeds(), []);

    home.refuse.push_back((
        "open",
        BusError::Invalid("Type a website address, such as ela.city.".into()),
    ));
    let draft = "  two  words ";
    types(&mut app, &mut home, draft);
    let refresh = || Happening::ServiceChanged("browser".into());
    does(&mut app, &mut home, refresh());
    let shows = |home: &FakeHome, address: &str| matches!(home.find(page::ADDRESS), Some(Body::Field(field)) if field.value == address);
    assert!(shows(&home, draft));
    assert!(home
        .says()
        .contains("Type a website address, such as ela.city."));
    assert_eq!(home.focused.len(), 1, "the person corrects the address");
    presses(&mut app, &mut home, "dismiss");
    assert!(!home.says().contains("such as ela.city"));
    home.state["front"] = json!("tab:2");
    does(&mut app, &mut home, refresh());
    assert!(shows(&home, "https://www.shop.example/"));
}

// -- every screen ----------------------------------------------------------------

#[test]
fn every_stage_and_every_permission_has_its_screen() {
    for (permission, says) in [
        ("on", "No page is open"),
        ("never", "Browser asks before it opens the first website"),
        ("asked", "Waiting for your answer in Inbox"),
        ("off", "Browser may not open websites"),
        ("unknown", "Browser asks before it opens the first website"),
        (
            "something new",
            "Browser asks before it opens the first website",
        ),
    ] {
        let mut home = FakeHome::with(closed(permission));
        running(&mut home);
        assert!(home.says().contains(says), "{permission}: {}", home.says());
        assert!(home.find(page::PICTURE).is_none());
        for id in ["back", "forward", "reload"] {
            assert!(!home.enabled(id));
        }
    }
    let mut home = FakeHome::with(
        json!({ "stage": "opening", "permission": "on", "address": "https://www.news.example/x", "seconds": 3 }),
    );
    let mut app = running(&mut home);
    assert!(home.says().contains("Opening news.example…"));
    assert!(
        matches!(home.find(page::ADDRESS), Some(Body::Field(field)) if field.value == "https://www.news.example/x")
    );
    home.state["seconds"] = json!(12);
    does(
        &mut app,
        &mut home,
        Happening::ServiceChanged("browser".into()),
    );
    assert!(home.says().contains("12 seconds"));
    for (what, says) in [
        (
            "before",
            "Home waits until the page before this one has ended.",
        ),
        (
            "browser",
            "Home waits for Browser to be ready and to open this page.",
        ),
        (
            "end",
            "Home waits for Browser to be ready, and then closes it.",
        ),
    ] {
        home.state["waits_for"] = json!(what);
        does(
            &mut app,
            &mut home,
            Happening::ServiceChanged("browser".into()),
        );
        assert!(home.says().contains(says), "{}", home.says());
    }
    does(&mut app, &mut home, Happening::Left(page::START.into()));
    assert_eq!(home.deeds().last().unwrap().0, "close");

    home.state = json!({ "stage": "closing", "permission": "on" });
    does(
        &mut app,
        &mut home,
        Happening::ServiceChanged("browser".into()),
    );
    assert!(home.says().contains("Browser closes"));
    for answer in [
        json!({}),
        json!(null),
        json!([1]),
        json!({ "stage": 7, "tabs": "x", "said": 1 }),
    ] {
        home.state = answer;
        does(
            &mut app,
            &mut home,
            Happening::ServiceChanged("browser".into()),
        );
        assert!(
            home.says().contains("Browser asks before"),
            "an empty answer has a screen too"
        );
    }
}

#[test]
fn the_question_in_inbox_is_one_press_away() {
    let mut home = FakeHome::with(closed("asked"));
    home.state["request"] = json!("r-1");
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "inbox");
    let start =
        json!({ "notification_id": "browser-internet:permission", "browser_request_id": "r-1" });
    assert_eq!(home.opened, [(Some(7), "inbox".to_string(), start)]);
    drive(app.event(
        &mut home,
        Event {
            window: 0,
            press: None,
            what: Happening::Pressed("inbox".into()),
        },
    ))
    .unwrap();
    assert!(
        home.says().contains("this needs a press"),
        "{}",
        home.says()
    );
}

#[test]
fn an_open_page_has_its_picture_its_tabs_and_its_name() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    let Some(Body::Surface(surface)) = home.find(page::PICTURE) else {
        panic!("no picture")
    };
    assert_eq!(surface.shows.as_deref(), Some("browser:0123"));
    assert!(surface.sound);
    assert_eq!(home.titles, ["The News"]);
    assert!(matches!(home.find("page-tab-2"), Some(Body::Page(page)) if page.label == "Shop"));

    does(
        &mut app,
        &mut home,
        Happening::PageShown("tabs".into(), "page-tab-2".into()),
    );
    assert_eq!(home.deeds(), one("show-tab", json!({ "tab": "tab:2" })));
    // The picture stays the same element, so it does not connect anew.
    home.state["front"] = json!("tab:2");
    does(
        &mut app,
        &mut home,
        Happening::ServiceChanged("browser".into()),
    );
    assert!(
        matches!(home.find(page::PICTURE), Some(Body::Surface(surface)) if surface.shows.as_deref() == Some("browser:0123"))
    );
    assert_eq!(home.titles, ["The News", "Shop"]);
    assert!(
        matches!(home.find(page::ADDRESS), Some(Body::Field(field)) if field.value == "https://www.shop.example/")
    );
    does(
        &mut app,
        &mut home,
        Happening::PageShown("tabs".into(), "page-nobody".into()),
    );
    assert_eq!(home.deeds(), []);
}

#[test]
fn the_bar_goes_back_forward_stops_and_loads_again() {
    let mut home = FakeHome::with(news_and_shop());
    home.state["tabs"][0]["can_go_back"] = json!(true);
    let mut app = running(&mut home);
    assert!(home.enabled("back") && !home.enabled("forward") && home.enabled("reload"));
    for id in ["back", "forward", "reload"] {
        presses(&mut app, &mut home, id);
        assert_eq!(home.deeds(), one(id, json!({ "tab": "tab:1" })));
    }
    home.state["tabs"][0]["loading"] = json!(true);
    does(
        &mut app,
        &mut home,
        Happening::ServiceChanged("browser".into()),
    );
    assert!(home.find("reload").is_none());
    presses(&mut app, &mut home, "stop");
    assert_eq!(home.deeds(), one("stop", json!({ "tab": "tab:1" })));
}

#[test]
fn an_engine_with_one_page_offers_no_tabs() {
    let mut home = FakeHome::with(open(vec![
        json!({ "id": "page", "address": "https://news.example/", "title": "News", "loading": true }),
    ]));
    home.state["many_tabs"] = json!(false);
    running(&mut home);
    for id in ["tabs", "new-tab", "all-tabs", "stop"] {
        assert!(home.find(id).is_none(), "{id}");
    }
    let Some(Body::Menu(menu)) = home.find("more-menu") else {
        panic!("no menu")
    };
    let items: Vec<_> = menu.items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(
        items,
        [
            "menu-forward",
            "menu-reload",
            "menu-copy",
            "menu-downloads",
            "menu-settings",
            "menu-end"
        ]
    );
}

#[test]
fn the_menu_copies_the_address_and_closes_what_it_says() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    let Some(Body::Menu(menu)) = home.find("more-menu") else {
        panic!("no menu")
    };
    let copy = menu
        .items
        .iter()
        .find(|item| item.id == "menu-copy")
        .unwrap();
    assert_eq!(copy.copies.as_deref(), Some("https://news.example/today"));
    presses(&mut app, &mut home, "menu-reload");
    assert_eq!(home.deeds(), one("reload", json!({ "tab": "tab:1" })));
    presses(&mut app, &mut home, "close-page-tab-1");
    assert_eq!(home.deeds(), one("close-tab", json!({ "tab": "tab:1" })));
    presses(&mut app, &mut home, "menu-end");
    assert_eq!(home.deeds(), one("close", json!({})));
}

/// A website brings another tab to the front just when the person closes theirs.
#[test]
fn close_this_tab_closes_the_one_that_the_person_saw() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    home.state["front"] = json!("tab:2");
    does(
        &mut app,
        &mut home,
        Happening::ServiceChanged("browser".into()),
    );
    home.deeds();
    presses(&mut app, &mut home, "close-page-tab-1");
    assert_eq!(home.deeds(), one("close-tab", json!({ "tab": "tab:1" })));
}

#[test]
fn a_new_tab_waits_for_an_address() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    home.state = open(vec![
        tab(9, "", ""),
        tab(1, "https://news.example/", "News"),
    ]);
    presses(&mut app, &mut home, "new-tab");
    assert_eq!(home.deeds(), one("new-tab", json!({})));
    assert_eq!(home.focused, [page::ADDRESS]);
    assert!(home.says().contains("Type a website address to open it."));
    assert!(matches!(home.find("page-tab-9"), Some(Body::Page(page)) if page.label == "New tab"));
    assert!(!home.enabled("reload"));
    assert_eq!(home.titles.last().unwrap(), "Browser");
}

#[test]
fn a_page_that_did_not_open_says_so() {
    let mut home = FakeHome::with(news_and_shop());
    home.state["tabs"][0]["failed"] = json!(true);
    running(&mut home);
    assert!(home.says().contains("news.example did not open."));
}

// -- the list of tabs ------------------------------------------------------------

#[test]
fn the_list_of_tabs_opens_closes_and_keeps_up_with_what_changes() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "all-tabs");
    let Some(Body::Rows(rows)) = home.find(page::TAB_LIST) else {
        panic!("no list")
    };
    let (version, total) = (rows.version, rows.total);
    assert_eq!(total, 2);
    does(
        &mut app,
        &mut home,
        Happening::RowsWanted(page::TAB_LIST.into(), version, 0, 50),
    );
    let part = home.parts.pop().unwrap();
    assert_eq!((part.first, part.rows.len()), (0, 2));
    assert_eq!(part.rows[0].cells[0][0].text, "The News");
    assert_eq!(part.rows[1].cells[1][0].text, "shop.example");
    does(
        &mut app,
        &mut home,
        Happening::RowsWanted(page::TAB_LIST.into(), version + 1, 0, 50),
    );
    does(
        &mut app,
        &mut home,
        Happening::RowsWanted(page::TAB_LIST.into(), version, 5, 50),
    );
    does(
        &mut app,
        &mut home,
        Happening::RowsWanted("other".into(), version, 0, 50),
    );
    assert!(home.parts.is_empty());

    // Other words in the same rows are sent, another number is a new version.
    home.state["tabs"][1]["title"] = json!("Shop (3)");
    does(
        &mut app,
        &mut home,
        Happening::ServiceChanged("browser".into()),
    );
    assert_eq!(
        home.parts.pop().unwrap().rows[1].cells[0][0].text,
        "Shop (3)"
    );
    home.state = open(vec![tab(1, "https://news.example/", "News")]);
    does(
        &mut app,
        &mut home,
        Happening::RowPressed(page::TAB_LIST.into(), "tab:2".into(), "close".into()),
    );
    assert_eq!(home.deeds(), one("close-tab", json!({ "tab": "tab:2" })));
    assert!(
        matches!(home.find(page::TAB_LIST), Some(Body::Rows(rows)) if rows.version > version && rows.total == 1)
    );

    does(
        &mut app,
        &mut home,
        Happening::RowOpened(page::TAB_LIST.into(), "tab:1".into()),
    );
    assert_eq!(home.deeds(), one("show-tab", json!({ "tab": "tab:1" })));
    assert!(
        home.find(page::TABS_SHEET).is_none(),
        "the page is in front again"
    );
}

#[test]
fn thousands_of_tabs_and_downloads_are_answered_in_parts() {
    let tabs: Vec<_> = (1..=5_000)
        .map(|id| {
            tab(
                id,
                &format!("https://site{id}.example/"),
                &format!("Site {id}"),
            )
        })
        .collect();
    let mut home = FakeHome::with(open(tabs));
    // Home's Engine has at most twenty; the list does not depend on that.
    home.state["many_tabs"] = json!(false);
    let downloads: Vec<_> = (1..=5_000).map(|id| json!({ "id": format!("download:{id}"), "name": format!("File {id}.pdf"), "size": id, "got": id, "state": "ready" })).collect();
    home.state["downloads"] = json!(downloads);
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "menu-all-tabs");
    let version = app.list_version();
    does(
        &mut app,
        &mut home,
        Happening::RowsWanted(page::TAB_LIST.into(), version, 4_900, 200),
    );
    let part = home.parts.pop().unwrap();
    assert_eq!((part.first, part.rows.len()), (4_900, 100));
    assert_eq!(part.rows[99].key, "tab:5000");
    does(
        &mut app,
        &mut home,
        Happening::Left(page::TABS_SHEET.into()),
    );
    presses(&mut app, &mut home, "downloads");
    does(
        &mut app,
        &mut home,
        Happening::RowsWanted(page::DOWNLOAD_LIST.into(), version, 200, 200),
    );
    assert_eq!(home.parts.pop().unwrap().rows[0].key, "download:201");
}

mod repairs;

fn confirm_change(app: &mut Browser, home: &mut FakeHome) {
    assert!(home.deeds().is_empty());
    let dialog = home.find("change-services");
    assert!(matches!(dialog, Some(Body::Dialog(change)) if change.danger));
    assert!(home.says().contains("unsaved"));
    does(app, home, Happening::Confirmed("change-services".into()));
}

// -- downloads -------------------------------------------------------------------

fn with_download(state: &str, why: Value) -> Value {
    let mut home = news_and_shop();
    home["downloads"] = json!([{ "id": "download:1", "name": "../../Invoice 12.pdf", "size": 1_300_000, "got": 1_300_000, "state": state, "why": why }]);
    home
}

#[test]
fn a_download_is_saved_where_the_person_says_in_parts() {
    for (button, target) in [("device", Target::Device), ("library", Target::Library)] {
        let mut home = FakeHome::with(news_and_shop());
        home.download = (0..1_300_000_u32).map(|at| (at % 251) as u8).collect();
        let mut app = running(&mut home);
        home.state = with_download("ready", Value::Null);
        does(
            &mut app,
            &mut home,
            Happening::ServiceChanged("browser".into()),
        );
        assert!(
            home.says().contains("Invoice 12.pdf is ready to save."),
            "{}",
            home.says()
        );
        presses(&mut app, &mut home, "news");
        assert!(!home.says().contains("is ready to save"));
        home.calls.clear();

        does(
            &mut app,
            &mut home,
            Happening::RowPressed(
                page::DOWNLOAD_LIST.into(),
                "download:1".into(),
                button.into(),
            ),
        );
        let (press, file) = home.saves.last().unwrap();
        assert_eq!(
            (
                *press,
                file.name.as_str(),
                file.media_type.as_str(),
                file.size
            ),
            (Some(7), "Invoice 12.pdf", "application/pdf", 1_300_000)
        );
        assert_eq!(file.target, target);
        // The same press twice does not save twice.
        does(
            &mut app,
            &mut home,
            Happening::RowPressed(
                page::DOWNLOAD_LIST.into(),
                "download:1".into(),
                button.into(),
            ),
        );
        assert_eq!(home.saves.len(), 1);
        let mut pieces = 0;
        while drive(app.work(&mut home)).unwrap() != Pace::Idle {
            pieces += 1;
        }
        assert_eq!(
            pieces, 3,
            "a press of the person waits for one part at most"
        );
        assert_eq!(home.saved, home.download);
        let last = |home: &FakeHome| home.parts.last().unwrap().rows[0].clone();
        assert_eq!(last(&home).cells[1][0].text, "Saving… 100 %");
        does(
            &mut app,
            &mut home,
            Happening::Ended(1, Ending::Done(1_300_000)),
        );
        if button == "library" {
            assert_eq!(last(&home).badges[0].label, "Saved");
        } else {
            assert!(last(&home).badges.is_empty());
            assert!(last(&home).cells[1][0].text.contains("Check your device"));
        }
        does(
            &mut app,
            &mut home,
            Happening::RowPressed(
                page::DOWNLOAD_LIST.into(),
                "download:1".into(),
                "delete".into(),
            ),
        );
        assert_eq!(
            home.deeds().last().unwrap(),
            &("download-drop".to_string(), json!({ "id": "download:1" }))
        );
    }
}

#[test]
fn an_empty_download_waits_for_home_without_asking_for_a_part() {
    let mut state = with_download("ready", Value::Null);
    state["downloads"][0]["size"] = json!(0);
    state["downloads"][0]["got"] = json!(0);
    let mut home = FakeHome::with(state);
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "downloads");
    does(
        &mut app,
        &mut home,
        Happening::RowPressed(
            page::DOWNLOAD_LIST.into(),
            "download:1".into(),
            "library".into(),
        ),
    );
    assert_eq!(home.saves[0].1.size, 0);
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
    assert!(home.ended_saves.is_empty());
    does(&mut app, &mut home, Happening::Ended(1, Ending::Done(0)));
    assert_eq!(home.parts.last().unwrap().rows[0].badges[0].label, "Saved");
}

#[test]
fn a_download_that_disappears_releases_its_unfinished_save_once() {
    let mut home = FakeHome::with(with_download("ready", Value::Null));
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "downloads");
    does(
        &mut app,
        &mut home,
        Happening::RowPressed(
            page::DOWNLOAD_LIST.into(),
            "download:1".into(),
            "device".into(),
        ),
    );
    home.state = closed("on");
    for _ in 0..2 {
        does(
            &mut app,
            &mut home,
            Happening::ServiceChanged("browser".into()),
        );
    }
    assert_eq!(home.ended_saves, [1]);
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
}

#[test]
fn stop_of_a_completed_download_keeps_the_file() {
    let mut home = FakeHome::with(with_download("ready", Value::Null));
    home.download = vec![1; 1_300_000];
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "downloads");
    does(
        &mut app,
        &mut home,
        Happening::RowPressed(
            page::DOWNLOAD_LIST.into(),
            "download:1".into(),
            "device".into(),
        ),
    );
    home.calls.clear();
    does(
        &mut app,
        &mut home,
        Happening::RowPressed(
            page::DOWNLOAD_LIST.into(),
            "download:1".into(),
            "end".into(),
        ),
    );
    assert_eq!(home.ended_saves, [1]);
    assert!(
        home.deeds().iter().all(|(name, _)| name != "download-drop"),
        "Stop of a completed download keeps the file"
    );
    assert_eq!(app.facts.downloads.len(), 1);
}

#[test]
fn a_save_that_ends_early_leaves_the_download_where_it_was() {
    let mut home = FakeHome::with(with_download("ready", Value::Null));
    home.download = vec![1; 1_300_000];
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "downloads");
    let save = |app: &mut Browser, home: &mut FakeHome| {
        does(
            app,
            home,
            Happening::RowPressed(
                page::DOWNLOAD_LIST.into(),
                "download:1".into(),
                "library".into(),
            ),
        )
    };

    save(&mut app, &mut home);
    does(&mut app, &mut home, Happening::Ended(1, Ending::Cancelled));
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
    assert!(
        app.word.is_none(),
        "the person knows that they chose no place"
    );

    save(&mut app, &mut home);
    does(
        &mut app,
        &mut home,
        Happening::Ended(2, Ending::Failed(Refused::conflict("There is no room."))),
    );
    assert!(home.says().contains("There is no room."));

    // Home is busy: the same part again, a little later.
    save(&mut app, &mut home);
    home.refuse.push_back((
        "download-read",
        BusError::Unavailable("Try again in 20 seconds.".into()),
    ));
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Soon);
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Now);
    assert_eq!(home.saved.len(), 512 * 1024);

    home.refuse.push_back((
        "download-read",
        BusError::NotFound("This download is not here".into()),
    ));
    drive(app.work(&mut home)).unwrap();
    assert_eq!(home.ended_saves, [3], "half a file is no file");
    assert!(home.says().contains("This download is not here"));
    assert_eq!(app.facts.downloads.len(), 1);

    // Without a press nothing leaves Browser.
    drive(app.event(
        &mut home,
        Event {
            window: 0,
            press: None,
            what: Happening::RowPressed(
                page::DOWNLOAD_LIST.into(),
                "download:1".into(),
                "device".into(),
            ),
        },
    ))
    .unwrap();
    assert_eq!(home.saves.len(), 3);
}

#[test]
fn every_state_of_a_download_has_its_words() {
    for (state, why, says, button) in [
        ("running", Value::Null, "1.3 MB of 1.3 MB", "end"),
        ("ready", Value::Null, "1.3 MB", "device"),
        ("failed", json!("too_large"), "at most 100 MB", "delete"),
        ("failed", json!("no_room"), "no room", "delete"),
        ("failed", json!("too_many"), "no room", "delete"),
        ("failed", json!("stopped"), "Stopped", "delete"),
        ("failed", json!("lost"), "interrupted", "delete"),
        ("failed", json!("anything"), "interrupted", "delete"),
    ] {
        let mut home = FakeHome::with(with_download(state, why));
        let app = running(&mut home);
        let row = page::download_rows(&app).remove(0);
        assert!(
            row.cells[1][0].text.contains(says),
            "{state}: {}",
            row.cells[1][0].text
        );
        assert_eq!(row.buttons[0].id, button, "{state}");
        assert_eq!(row.cells[0][0].text, "\u{2068}Invoice 12.pdf\u{2069}");
    }
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "menu-downloads");
    assert!(
        matches!(home.find(page::DOWNLOAD_LIST), Some(Body::Rows(rows)) if rows.total == 0 && !rows.empty.is_empty())
    );
}

// -- a website asks for a file -----------------------------------------------------

fn photo(size: u64) -> FileRef {
    FileRef {
        grant: "grant:photo".into(),
        name: "Photo.jpg".into(),
        size,
        media_type: "image/jpeg".into(),
        may_change: false,
    }
}

#[test]
fn only_the_current_website_question_gets_an_answer() {
    let mut home = FakeHome::with(news_and_shop());
    let id = "page-question:0123456789abcdef";
    home.state["page_question"] = json!({ "id": id, "kind": "beforeunload" });
    let mut app = running(&mut home);
    let sheet = "ask-0123456789abcdef";
    let Some(Body::Dialog(dialog)) = home.find(sheet) else {
        panic!("the website is waiting");
    };
    assert_eq!(dialog.cancel, "Stay");
    assert_eq!(dialog.confirm, "Leave");
    for (event, accept) in [
        (Happening::Left(sheet.into()), false),
        (Happening::Confirmed(sheet.into()), true),
    ] {
        does(&mut app, &mut home, event);
        let params = json!({ "id": id, "accept": accept, "text": "" });
        assert_eq!(home.deeds(), one("answer-page", params));
    }
    let next = "page-question:abcdef0123456789";
    home.state["page_question"] = json!({
        "id": next, "kind": "prompt", "message": "Your name?", "default_text": " Ann  Lee ",
    });
    does(
        &mut app,
        &mut home,
        Happening::ServiceChanged("browser".into()),
    );
    does(&mut app, &mut home, Happening::Confirmed(sheet.into()));
    assert!(home.deeds().is_empty());
    assert!(home.says().contains("Your name?"));
    assert!(matches!(home.find("reply-abcdef0123456789"),
        Some(Body::Field(field)) if field.value == " Ann  Lee "));
    let value = FormValue {
        id: "reply-abcdef0123456789".into(),
        value: Entered::Text(" Zoë ".into()),
    };
    let form = "send-abcdef0123456789".into();
    does(&mut app, &mut home, Happening::FormSent(form, vec![value]));
    let params = json!({ "id": next, "accept": true, "text": " Zoë " });
    assert_eq!(home.deeds(), one("answer-page", params));
}

#[test]
fn a_website_gets_the_one_file_that_the_person_chooses() {
    let mut home = FakeHome::with(news_and_shop());
    home.state["asks_file"] = json!({
        "request": "file-chooser:1", "many": false, "address": "https://news.example/today"
    });
    home.state["tabs"][0]["address"] = json!("https://next.example/");
    home.state["tabs"][0]["loading"] = json!(true);
    home.file = (0..1_200_000_u32).map(|at| (at % 251) as u8).collect();
    let mut app = running(&mut home);
    assert!(matches!(home.find(page::ADDRESS),
        Some(Body::Field(field)) if field.value == "https://next.example/"));
    assert!(home.says().contains("news.example asks for a file"));
    does(
        &mut app,
        &mut home,
        Happening::FilesChosen("file-1".into(), vec![photo(1_200_000)]),
    );
    let mut pieces = 0;
    while drive(app.work(&mut home)).unwrap() != Pace::Idle {
        pieces += 1;
    }
    assert_eq!(pieces, 3);
    assert_eq!(home.given, home.file);
    let first = home.deeds().remove(0);
    assert_eq!(
        (
            first.0.as_str(),
            &first.1["name"],
            &first.1["media_type"],
            &first.1["request"]
        ),
        (
            "give-file",
            &json!("Photo.jpg"),
            &json!("image/jpeg"),
            &json!("file-chooser:1")
        )
    );
    assert!(
        home.find("file-sheet-1").is_none(),
        "the page is in front again"
    );
}

/// The person looks at the sheet of one website, and another one asks before
/// their choice or their no is here.
#[test]
fn a_choice_and_a_no_belong_to_the_website_that_was_shown() {
    let news = json!({ "request": "file-chooser:1", "many": false, "address": "https://news.example/today" });
    let shop = json!({ "request": "file-chooser:2", "many": false, "address": "https://www.shop.example/" });
    let mut home = FakeHome::with(news_and_shop());
    home.file = vec![1; 600 * 1024];
    let photo = || vec![photo(600 * 1024)];
    home.state["asks_file"] = news.clone();
    let mut app = running(&mut home);
    let changed = || Happening::ServiceChanged("browser".into());

    home.state["asks_file"] = shop.clone();
    does(&mut app, &mut home, changed());
    assert!(home.says().contains("shop.example asks for a file"));
    for late in [
        Happening::FilesChosen("file-1".into(), photo()),
        Happening::Left("file-sheet-1".into()),
    ] {
        does(&mut app, &mut home, late);
        assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
        assert_eq!(home.deeds(), []);
        assert!(home.find("file-2").is_some(), "the shop still asks");
    }

    // A file that is on its way to one website is not shown at the other.
    does(
        &mut app,
        &mut home,
        Happening::FilesChosen("file-2".into(), photo()),
    );
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Now);
    assert_eq!(home.deeds()[0].1["request"], "file-chooser:2");
    assert!(home.find("file-progress").is_some());
    home.state["asks_file"] = news;
    does(&mut app, &mut home, changed());
    assert!(home.find("file-progress").is_none());
    assert!(home.find("file-1").is_some());
    let says = "Photo.jpg did not go to the website.";
    assert!(home.says().contains(says), "{}", home.says());
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
    assert_eq!(home.deeds(), []);
    does(&mut app, &mut home, Happening::Left("file-sheet-1".into()));
    assert_eq!(
        home.deeds(),
        one("refuse-file", json!({ "request": "file-chooser:1" }))
    );
}

#[test]
fn a_website_that_nobody_can_name_gets_no_file_and_the_person_reads_why() {
    for (notice, says) in [
        (
            "file_without_name",
            "cannot tell which website would get it",
        ),
        ("file_older_home", "Update Home there first."),
    ] {
        let mut home = FakeHome::with(news_and_shop());
        home.state["notice"] = json!(notice);
        let mut app = running(&mut home);
        assert!(home.says().contains(says), "{}", home.says());
        home.calls.clear();
        presses(&mut app, &mut home, "dismiss");
        assert_eq!(home.deeds(), one("seen", json!({})));
    }
}

/// Whoever gets a file is named on the sheet.
#[test]
fn a_wish_without_a_website_is_none() {
    let mut home = FakeHome::with(news_and_shop());
    for address in [
        Value::Null,
        json!(""),
        json!("https://"),
        json!("https:///"),
        json!("https:// "),
        json!("https://?x"),
        json!("https://user@"),
        json!("https://\u{200b}"),
        json!("ela.city"),
        json!("about:blank"),
    ] {
        home.state["asks_file"] = json!({ "request": "file-chooser:1", "address": address });
        assert_eq!(running(&mut home).facts.asks_file, None, "{address}");
    }
    home.state["asks_file"] = json!({ "request": "file-chooser:1", "address": "http://www./" });
    running(&mut home);
    assert!(
        home.says().contains("www. asks for a file"),
        "{}",
        home.says()
    );
}

/// Home draws no screen with a wrong name in it, and the app would stop.
#[test]
fn a_wish_with_a_strange_name_is_none() {
    // One that has the name of something else on the sheet is only a name.
    let mut home = FakeHome::with(news_and_shop());
    home.state["asks_file"] =
        json!({ "request": "file-chooser:note", "address": "https://ela.city/" });
    running(&mut home);
    assert!(home.find("file-note").is_some());
    let long = "1".repeat(33);
    for tag in ["", "A", "a:b", "a b", "ä", long.as_str()] {
        let mut home = FakeHome::with(news_and_shop());
        home.state["asks_file"] =
            json!({ "request": format!("file-chooser:{tag}"), "address": "https://ela.city/" });
        let app = running(&mut home);
        assert_eq!(app.facts.asks_file, None, "{tag}");
        assert!(home.find(page::PICTURE).is_some(), "{tag}");
    }
    let mut home = FakeHome::with(news_and_shop());
    home.state["asks_file"] = json!({ "request": "other:1", "address": "https://ela.city/" });
    assert_eq!(running(&mut home).facts.asks_file, None);
    home.state["asks_file"] =
        json!({ "request": format!("file-chooser:{}", u64::MAX), "address": "https://ela.city/" });
    running(&mut home);
    assert!(home.find(&format!("file-{}", u64::MAX)).is_some());
}

#[test]
fn a_file_can_be_refused_by_the_person_by_its_size_and_by_the_website() {
    let mut home = FakeHome::with(news_and_shop());
    home.state["asks_file"] =
        json!({ "request": "file-chooser:1", "many": false, "address": "https://ela.city/" });
    let mut app = running(&mut home);
    for (size, says) in [(0, "empty"), (16 * 1024 * 1024 + 1, "at most 16 MB")] {
        does(
            &mut app,
            &mut home,
            Happening::FilesChosen("file-1".into(), vec![photo(size)]),
        );
        assert!(home.says().contains(says), "{}", home.says());
        assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
    }
    does(
        &mut app,
        &mut home,
        Happening::FilesRefused("file-1".into(), "A file has at most 100 MB.".into()),
    );
    assert!(home.says().contains("A file has at most 100 MB."));

    home.file = vec![1; 10];
    does(
        &mut app,
        &mut home,
        Happening::FilesChosen("file-1".into(), vec![photo(10)]),
    );
    home.refuse.push_back((
        "give-file",
        BusError::NotFound("The website does not ask for a file any more.".into()),
    ));
    drive(app.work(&mut home)).unwrap();
    assert!(home.says().contains("does not ask for a file any more"));
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
    home.calls.clear();

    does(&mut app, &mut home, Happening::Left("file-sheet-1".into()));
    assert_eq!(
        home.deeds(),
        one("refuse-file", json!({ "request": "file-chooser:1" }))
    );
    // Nothing goes to a website that asks for nothing.
    home.state["asks_file"] = Value::Null;
    does(
        &mut app,
        &mut home,
        Happening::ServiceChanged("browser".into()),
    );
    does(
        &mut app,
        &mut home,
        Happening::FilesChosen("file-1".into(), vec![photo(10)]),
    );
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
}

// -- settings --------------------------------------------------------------------

#[test]
fn settings_can_reset_two_missing_services_together() {
    let mut home = FakeHome::with(news_and_shop());
    home.choices["display"] = json!("old-display");
    home.choices["way_out"] = json!("old-connection");
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "menu-settings");
    assert_eq!(home.deeds(), one("choices", json!({})));
    assert!(home.enabled("reset-services"));

    home.choices["display"] = json!("");
    home.choices["way_out"] = json!("");
    presses(&mut app, &mut home, "reset-services");
    confirm_change(&mut app, &mut home);
    assert_eq!(
        home.deeds(),
        [
            ("choose".into(), json!({ "display": "", "way_out": "" })),
            ("choices".into(), json!({})),
        ]
    );
    assert!(home.find("reset-services").is_none());
    for id in ["display", "way-out"] {
        assert!(
            matches!(home.find(id), Some(Body::Choice(choice)) if choice.chosen == [page::BY_ITSELF])
        );
    }
}

#[test]
fn settings_choose_the_display_and_the_way_out() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "menu-settings");
    assert_eq!(home.deeds(), one("choices", json!({})));
    assert!(home.says().contains("Browser may open websites."));
    let chosen = |home: &FakeHome, id: &str| match home.find(id) {
        Some(Body::Choice(choice)) => choice.chosen.clone(),
        _ => panic!("no choice {id}"),
    };
    assert_eq!(chosen(&home, "display"), [page::BY_ITSELF]);
    home.choices["way_out"] = json!("exit-1");
    does(
        &mut app,
        &mut home,
        Happening::Chosen("way-out".into(), vec!["exit-1".into()]),
    );
    confirm_change(&mut app, &mut home);
    assert_eq!(
        home.deeds()[0],
        ("choose".to_string(), json!({ "way_out": "exit-1" }))
    );
    assert_eq!(chosen(&home, "way-out"), ["exit-1"]);
    assert!(home.says().contains("the connection that you chose"));
    does(
        &mut app,
        &mut home,
        Happening::Chosen("way-out".into(), vec![page::BY_ITSELF.into()]),
    );
    confirm_change(&mut app, &mut home);
    assert_eq!(
        home.deeds()[0],
        ("choose".to_string(), json!({ "way_out": "" }))
    );

    // One that went away is still the one the person took.
    home.choices = json!({ "displays": [], "show_displays": true, "ways_out": [], "display": "gone", "way_out": "" });
    presses(&mut app, &mut home, "menu-settings");
    assert_eq!(chosen(&home, "display"), ["gone"]);
    assert!(home.find("reset-services").is_none());
    // One display that is taken anyway is no choice.
    home.choices = json!({ "displays": [{ "id": "local", "name": "This computer" }], "show_displays": false, "ways_out": [], "display": "", "way_out": "" });
    presses(&mut app, &mut home, "menu-settings");
    assert!(home.find("display").is_none());
    does(&mut app, &mut home, Happening::Left(page::SETTINGS.into()));
    assert!(home.find(page::SETTINGS).is_none());
}

/// A Home that could not read what the person had chosen.
fn unread() -> Value {
    let mut state = closed("on");
    for half in ["display", "way_out"] {
        state[half] = Value::Null;
    }
    state["said"] = json!({ "text": "Your choice of display and connection could not be read. Choose both again in Settings before you open a website.", "tone": "warning" });
    state
}

#[test]
fn a_choice_that_could_not_be_read_stands_as_none_until_the_person_chose_again() {
    let mut home = FakeHome::with(unread());
    for half in ["display", "way_out"] {
        home.choices[half] = Value::Null;
    }
    let mut app = running(&mut home);
    assert!(home.says().contains("could not be read"));
    assert!(home.find("dismiss").is_none(), "the word stays");
    presses(&mut app, &mut home, "word-settings");
    let chosen = |home: &FakeHome, id: &str| match home.find(id) {
        Some(Body::Choice(choice)) => choice.chosen.clone(),
        _ => panic!("no choice {id}"),
    };
    for id in ["display", "way-out"] {
        assert_eq!(chosen(&home, id), Vec::<String>::new(), "{id}");
    }
    assert!(home.find("choose-again").is_some());
    assert!(
        !home.says().contains("Websites see"),
        "nobody knows it before the person chose"
    );

    // One half of it is not the whole.
    home.deeds();
    home.choices["way_out"] = json!("");
    home.state["way_out"] = json!("");
    let this_computer = Happening::Chosen("way-out".into(), vec![page::BY_ITSELF.into()]);
    does(&mut app, &mut home, this_computer);
    let asked = ("choose".to_string(), json!({ "way_out": "" }));
    assert_eq!(home.deeds()[0], asked);
    assert_eq!(chosen(&home, "way-out"), [page::BY_ITSELF]);
    assert!(home.says().contains("the address of this computer"));
    assert!(home.find("choose-again").is_some());
    home.choices["display"] = json!("local");
    home.state["display"] = json!("local");
    home.state["said"] = Value::Null;
    let local = Happening::Chosen("display".into(), vec!["local".into()]);
    does(&mut app, &mut home, local);
    assert_eq!(chosen(&home, "display"), ["local"]);
    assert!(home.find("choose-again").is_none());
    assert!(home.find("word").is_none());
}

#[test]
fn a_choice_that_home_can_read_again_leaves_no_word_that_it_cannot() {
    let mut home = FakeHome::with(unread());
    let whole = (closed("on"), home.choices.clone());
    for half in ["display", "way_out"] {
        home.choices[half] = Value::Null;
    }
    let mut app = running(&mut home);
    // An address is refused for the same reason, and Settings are open.
    let said = home.state["said"]["text"].as_str().unwrap().to_string();
    let refusal = BusError::Conflict(said.clone());
    home.refuse.push_back(("open", refusal));
    types(&mut app, &mut home, "news.example");
    presses(&mut app, &mut home, "word-settings");
    assert!(home.says().contains(&said));
    assert!(home.find("choose-again").is_some());

    // Nobody presses anything. Home says that it is new.
    (home.state, home.choices) = whole.clone();
    (home.state["display"], home.state["way_out"]) = (json!("local"), json!("exit-1"));
    (home.choices["display"], home.choices["way_out"]) = (json!("local"), json!("exit-1"));
    let news = || Happening::ServiceChanged("browser".into());
    does(&mut app, &mut home, news());
    assert!(home.find("word").is_none(), "{}", home.says());
    assert!(home.find("choose-again").is_none(), "{}", home.says());
    for (id, taken) in [("display", "local"), ("way-out", "exit-1")] {
        let shown = home.find(id);
        assert!(matches!(shown, Some(Body::Choice(choice)) if choice.chosen == [taken]));
    }

    // A refusal for another reason stays until the person has read it.
    home.state = unread();
    does(&mut app, &mut home, news());
    home.state = whole.0;
    let gone = "This display is not available any more. Choose another one.";
    let refusal = BusError::NotFound(gone.into());
    home.refuse.push_back(("choose", refusal));
    let ada = Happening::Chosen("display".into(), vec!["remote-engine-1".into()]);
    does(&mut app, &mut home, ada);
    assert!(home.says().contains(gone), "{}", home.says());
}

#[test]
fn a_reset_is_asked_by_home_and_a_no_changes_nothing() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    presses(&mut app, &mut home, "menu-settings");
    home.refuse.push_back((
        "forget-everything",
        BusError::Denied("the person said no".into()),
    ));
    presses(&mut app, &mut home, "reset");
    assert!(home.find(page::SETTINGS).is_some());
    assert!(app.word.is_none(), "the person knows what they said");
    home.state = closed("on");
    home.state["said"] = json!({ "text": "Browser is reset. You are signed out of all websites.", "tone": "neutral" });
    presses(&mut app, &mut home, "reset");
    assert!(home.find(page::SETTINGS).is_none());
    assert!(home.says().contains("Browser is reset."));
}

// -- words, refusals, the end -------------------------------------------------------

#[test]
fn what_home_says_is_shown_until_the_person_has_seen_it() {
    let mut home = FakeHome::with(closed("on"));
    home.state["said"] =
        json!({ "text": "This page stopped. Open the address again.", "tone": "bad" });
    let mut app = running(&mut home);
    assert!(
        matches!(home.find("word-text"), Some(Body::Status(status)) if status.tone == Tone::Bad && status.text.starts_with("This page stopped"))
    );
    home.state["said"] = Value::Null;
    presses(&mut app, &mut home, "dismiss");
    assert_eq!(home.deeds(), one("seen", json!({})));
    assert!(home.find("word-text").is_none());

    home.state = news_and_shop();
    home.state["notice"] = json!("too_many_tabs");
    does(
        &mut app,
        &mut home,
        Happening::ServiceChanged("browser".into()),
    );
    assert!(home.says().contains("at most 20 tabs"));
    presses(&mut app, &mut home, "dismiss");
    assert_eq!(home.deeds(), one("seen", json!({})));
}

#[test]
fn what_a_website_asks_wallet_for_in_vain_is_said_until_it_is_seen() {
    let mut home = FakeHome::with(news_and_shop());
    home.state["wallet_notice"] =
        json!({"id": "w1", "about": "chain", "site": "shop.example", "chain": "eip155:1"});
    let mut app = running(&mut home);
    let said = "shop.example wants to use Ethereum. Wallet does not have it: sites can use Elastos Smart Chain and Base here.";
    assert!(home.says().contains(said), "{}", home.says());
    presses(&mut app, &mut home, "dismiss");
    assert!(home.find("word-text").is_none());
    let mut look = |home: &mut FakeHome, notice: Value| {
        home.state["wallet_notice"] = notice;
        does(&mut app, home, Happening::ServiceChanged("browser".into()));
    };
    look(
        &mut home,
        json!({"id": "w2", "about": "address", "site": "shop.example", "chain": ""}),
    );
    assert!(home
        .says()
        .contains("Sites can use only an address made in Home."));
    // The words leave with the site, and an odd notice says nothing.
    look(&mut home, Value::Null);
    assert!(home.find("word-text").is_none());
    look(
        &mut home,
        json!({"id": "w3", "about": "chain", "site": "shop.example", "chain": "eip155:x"}),
    );
    assert!(home.find("word-text").is_none());
}

#[test]
fn every_operation_can_be_refused_and_the_app_goes_on() {
    let why = "Your Home does not allow this page.";
    for (operation, does_it) in [
        (
            "open",
            Happening::FormSent(
                page::ADDRESS_FORM.into(),
                vec![FormValue {
                    id: page::ADDRESS.into(),
                    value: Entered::Text("x.example".into()),
                }],
            ),
        ),
        ("back", Happening::Pressed("back".into())),
        ("forward", Happening::Pressed("forward".into())),
        ("reload", Happening::Pressed("reload".into())),
        ("stop", Happening::Pressed("stop".into())),
        ("new-tab", Happening::Pressed("menu-new-tab".into())),
        ("close-tab", Happening::Pressed("close-page-tab-1".into())),
        (
            "show-tab",
            Happening::PageShown("tabs".into(), "page-tab-2".into()),
        ),
        ("close", Happening::Pressed("menu-end".into())),
        ("choices", Happening::Pressed("menu-settings".into())),
        (
            "choose",
            Happening::Chosen("display".into(), vec!["local".into()]),
        ),
        ("forget-everything", Happening::Pressed("reset".into())),
        ("refuse-file", Happening::Left("file-sheet-1".into())),
        (
            "download-drop",
            Happening::RowPressed(
                page::DOWNLOAD_LIST.into(),
                "download:1".into(),
                "delete".into(),
            ),
        ),
        ("state", Happening::ServiceChanged("browser".into())),
    ] {
        for error in [
            BusError::Denied(why.into()),
            BusError::Unavailable(why.into()),
            BusError::Internal(String::new()),
        ] {
            let mut home = FakeHome::with(with_download("ready", Value::Null));
            if operation != "choose" {
                home.state["asks_file"] = json!({ "request": "file-chooser:1", "many": false, "address": "https://ela.city/" });
            }
            let mut app = running(&mut home);
            if operation == "choose" {
                presses(&mut app, &mut home, "menu-settings");
            }
            home.refuse.push_back((operation, error.clone()));
            does(&mut app, &mut home, does_it.clone());
            if operation == "choose" {
                let confirm = Happening::Confirmed("change-services".into());
                does(&mut app, &mut home, confirm);
            }
            let says = home.says();
            let expected = if matches!(error, BusError::Internal(_)) {
                "Browser could not do this."
            } else {
                why
            };
            assert!(says.contains(expected), "{operation}: {says}");
            does(
                &mut app,
                &mut home,
                Happening::ServiceChanged("browser".into()),
            );
            assert_eq!(app.facts.tabs.len(), 2, "{operation}");
        }
    }
}

#[test]
fn without_the_right_browser_says_so_and_does_nothing() {
    let mut home = FakeHome::with(news_and_shop());
    home.deny_right = true;
    let mut app = started(&mut home);
    assert!(home.says().contains("Browser may not do this."));
    assert!(home.calls.is_empty());
    let mut home = FakeHome::with(news_and_shop());
    let mut running = running(&mut home);
    drive(running.right_ended(&mut home)).unwrap();
    assert!(home.find(page::PICTURE).is_none());
    assert!(home.says().contains("Close it and open it again"));
    assert_eq!(drive(app.work(&mut home)).unwrap(), Pace::Idle);
}

#[test]
fn what_a_website_calls_itself_is_one_plain_short_line() {
    let long = "x".repeat(10_000);
    let mut home = FakeHome::with(open(vec![
        tab(
            1,
            "https://a.example/",
            "bank.example\u{202e}\u{200b}\n\ttrust me\u{0}",
        ),
        tab(2, "https://b.example/", &long),
        tab(3, "https://user:secret@www.c.example:8443/x?y#z", ""),
        tab(4, &format!("https://d.example/{long}"), "D"),
    ]));
    let mut app = running(&mut home);
    let label = |home: &FakeHome, id: &str| match home.find(id) {
        Some(Body::Page(page)) => page.label.clone(),
        _ => panic!("no tab {id}"),
    };
    assert_eq!(label(&home, "page-tab-1"), "bank.example trust me");
    assert!(label(&home, "page-tab-2").len() <= 80);
    assert_eq!(label(&home, "page-tab-3"), "c.example:8443");
    home.state["front"] = json!("tab:4");
    does(
        &mut app,
        &mut home,
        Happening::ServiceChanged("browser".into()),
    );
    assert!(
        matches!(home.find(page::ADDRESS), Some(Body::Field(field)) if field.value.is_empty()),
        "no part of an address stands for the whole"
    );
}

#[test]
fn a_file_keeps_its_name_and_its_ending_and_loses_every_place() {
    for (name, kept) in [
        ("../../etc/passwd", "passwd"),
        ("C:\\Users\\a\\b.txt", "b.txt"),
        ("", "Download"),
        ("..", "Download"),
        ("a\nb\u{202e}gpj.exe", "a b gpj.exe"),
        ("Rechnung März.pdf", "Rechnung März.pdf"),
    ] {
        assert_eq!(page::file_name(name), kept, "{name:?}");
    }
    let long = page::file_name(&format!("{}.pdf", "ä".repeat(400)));
    assert!(long.len() <= 200 && long.ends_with(".pdf"), "{long}");
    assert_eq!(page::media_type("A.PDF"), "application/pdf");
    assert_eq!(page::media_type("no ending"), "application/octet-stream");
    assert_eq!(page::cut("äöü", 5), "ä…");
    assert_eq!(
        (
            page::bytes(12),
            page::bytes(12_345),
            page::bytes(12_345_678)
        ),
        ("12 bytes".into(), "12 KB".into(), "12.3 MB".into())
    );
}

#[test]
fn what_the_app_does_not_know_changes_nothing() {
    let mut home = FakeHome::with(news_and_shop());
    let mut app = running(&mut home);
    let screens = home.screens.len();
    for what in [
        Happening::WindowShown(WindowWidth::Compact),
        Happening::WindowHidden,
        Happening::ServiceChanged("library".into()),
        Happening::SurfaceActive(page::PICTURE.into(), true),
        Happening::Pressed("nobody".into()),
        Happening::Left("nobody".into()),
        Happening::Chosen("nobody".into(), vec![]),
        Happening::Ended(99, Ending::Cancelled),
        Happening::Moved(99, 1, None),
        Happening::RowPressed("nobody".into(), "x".into(), "y".into()),
        Happening::RowPressed(page::DOWNLOAD_LIST.into(), "x".into(), "device".into()),
    ] {
        does(&mut app, &mut home, what);
    }
    assert_eq!(home.deeds(), []);
    assert_eq!(
        home.screens.len(),
        screens,
        "the same screen is not sent again"
    );
}

/// Home's page says the words of this app in the language of the person. What a
/// website or a person chose is marked, so it stays as it is.
#[test]
fn the_words_of_websites_and_people_are_marked() {
    let theirs = |text: &str| format!("\u{2068}{text}\u{2069}");
    let marked = |home: &FakeHome, id: &str| {
        let found = home.marked.iter().find(|element| element.id == id);
        match &found.unwrap_or_else(|| panic!("no {id}")).body {
            Body::Text(text) => text.spans.iter().map(|span| span.text.clone()).collect(),
            Body::Status(status) => status.text.clone(),
            Body::Dialog(dialog) => dialog.title.clone(),
            Body::Progress(progress) => progress.label.clone(),
            Body::Page(tab) => tab.label.clone(),
            Body::Surface(surface) => surface.label.clone(),
            Body::Choice(choice) => choice
                .options
                .iter()
                .map(|option| option.label.clone())
                .collect::<Vec<_>>()
                .join("|"),
            other => panic!("{other:?}"),
        }
    };
    let mut state = with_download("ready", Value::Null);
    state["tabs"][0]["title"] = json!("Back");
    state["wallet_notice"] =
        json!({"id": "w1", "about": "chain", "site": "news.example", "chain": "eip155:1"});
    let mut home = FakeHome::with(state.clone());
    let mut app = running(&mut home);
    assert_eq!(page::title(&app), theirs("Back"));
    assert_eq!(marked(&home, "page-tab-1"), theirs("Back"));
    assert_eq!(
        marked(&home, page::PICTURE),
        format!("Website: {}", theirs("Back"))
    );
    assert!(marked(&home, "word-text").starts_with(&theirs("news.example")));
    let tabs = page::tab_rows(&app);
    assert_eq!(tabs[0].cells[1][0].text, theirs("news.example"));
    presses(&mut app, &mut home, "menu-settings");
    assert_eq!(
        marked(&home, "display"),
        format!("Automatic|This computer|{}", theirs("Ada's computer"))
    );

    state["page_question"] = json!({ "id": "page-question:0123456789abcdef", "kind": "confirm", "site": "news.example", "message": "Close" });
    let mut home = FakeHome::with(state);
    running(&mut home);
    assert_eq!(
        marked(&home, "ask-0123456789abcdef"),
        format!("{} asks", theirs("news.example"))
    );
    assert_eq!(marked(&home, "question-text"), theirs("Close"));

    let opening = json!({ "stage": "opening", "permission": "on", "address": "https://news.example/today", "seconds": 12 });
    let mut home = FakeHome::with(opening);
    running(&mut home);
    assert_eq!(
        marked(&home, page::START),
        format!("Opening {}… 12 seconds", theirs("news.example"))
    );
}

// -- the screens as Home's page gets them -------------------------------------------

/// An element in the words of `elastos_frame_rules::v3`, as Home sends it to
/// its page. `scripts/browser-app-screens.test.mjs` draws these.
fn sent(element: &Element) -> Value {
    let tone = |tone: &Tone| match tone {
        Tone::Neutral => "neutral",
        Tone::Accent => "accent",
        Tone::Good => "good",
        Tone::Warning => "warning",
        Tone::Bad => "bad",
    };
    let badge = |badge: &Option<Badge>| match badge {
        Some(badge) => json!({ "label": badge.label, "tone": tone(&badge.tone) }),
        None => Value::Null,
    };
    let body = match &element.body {
        Body::Group(group) => json!({ "group": {
            "label": group.label, "accepts": 0, "scrolls": false,
            "arrangement": match group.arrangement {
                Arrangement::Toolbar => "toolbar",
                Arrangement::Section => "section",
                Arrangement::Row => "row",
                _ => "column",
            },
        } }),
        Body::Form(form) => {
            json!({ "form": { "label": form.label, "send_label": form.send_label, "enabled": form.enabled } })
        }
        Body::Text(text) => json!({ "text": {
            "role": match text.role {
                TextRole::Heading(level) => json!({ "heading": level }),
                TextRole::Caption => json!("caption"),
                _ => json!("paragraph"),
            },
            "spans": text.spans.iter().map(|span| json!({ "text": span.text, "style": 0, "link": null, "when": null })).collect::<Vec<_>>(),
        } }),
        Body::Button(button) => json!({ "button": {
            "label": button.label, "icon": button.icon, "enabled": button.enabled, "menu": button.menu,
            "copies": button.copies, "badge": badge(&button.badge),
            "look": match button.look {
                Look::Plain => "plain",
                Look::Primary => "primary",
                Look::Quiet => "quiet",
                Look::Danger => "danger",
            },
        } }),
        Body::Field(field) => json!({ "field": {
            "label": field.label, "kind": "web_address", "value": field.value, "hint": field.hint, "max_bytes": field.max_bytes,
            "enabled": field.enabled, "required": field.required, "problem": field.problem, "tells": "on_send",
        } }),
        Body::Choice(choice) => json!({ "choice": {
            "label": choice.label, "look": "menu", "chosen": choice.chosen, "many": choice.many, "enabled": choice.enabled,
            "options": choice.options.iter().map(|option| json!({ "key": option.key, "label": option.label, "detail": option.detail, "icon": option.icon })).collect::<Vec<_>>(),
        } }),
        Body::Tabs(tabs) => json!({ "tabs": { "label": tabs.label, "chosen": tabs.chosen } }),
        Body::Page(page) => {
            json!({ "page": { "label": page.label, "icon": page.icon, "badge": badge(&page.badge) } })
        }
        Body::Menu(menu) => json!({ "menu": {
            "label": menu.label,
            "items": menu.items.iter().map(|item| json!({
                "id": item.id, "label": item.label, "icon": item.icon, "enabled": item.enabled, "checked": item.checked,
                "danger": item.danger, "copies": item.copies, "menu": item.menu,
            })).collect::<Vec<_>>(),
        } }),
        Body::Dialog(dialog) => json!({ "dialog": {
            "title": dialog.title, "confirm": dialog.confirm, "cancel": dialog.cancel, "danger": dialog.danger, "enabled": dialog.enabled,
        } }),
        Body::Rows(rows) => json!({ "rows": {
            "label": rows.label, "look": "list", "columns": [], "version": rows.version, "total": rows.total, "choose": "none",
            "chosen": [], "sort": null, "opens": rows.opens, "drags": false, "accepts": 0, "menu": null, "empty": rows.empty, "show": null,
        } }),
        Body::Progress(progress) => {
            json!({ "progress": { "label": progress.label, "done": progress.done, "of": progress.of, "cancel": progress.cancel } })
        }
        Body::Status(status) => {
            json!({ "status": { "text": status.text, "tone": tone(&status.tone) } })
        }
        Body::FileButton(button) => json!({ "file_button": {
            "label": button.label, "icon": button.icon, "pick": "one_file", "accepts": button.accepts,
            "may_change": button.may_change, "enabled": button.enabled,
        } }),
        Body::Surface(surface) => json!({ "surface": {
            "label": surface.label, "width": surface.width, "height": surface.height, "inputs": 7, "sound": surface.sound, "shows": surface.shows,
        } }),
        Body::Rule => json!("rule"),
        other => panic!("this app shows no {other:?}"),
    };
    json!({
        "id": element.id, "parent": element.parent, "body": body,
        "shown_on": match element.shown_on {
            ShownOn::EveryWidth => "every_width",
            ShownOn::WideOnly => "wide_only",
            ShownOn::PhoneOnly => "phone_only",
        },
    })
}

/// One of each kind of screen that a person meets.
fn screens_of_each_kind() -> Vec<(&'static str, Vec<Element>)> {
    let mut screens = Vec::new();
    let mut keep = |name, state: Value, deeds: &[Happening]| {
        let mut home = FakeHome::with(state);
        for half in ["display", "way_out"] {
            if home.state.get(half) == Some(&Value::Null) {
                home.choices[half] = Value::Null;
            }
        }
        let mut app = running(&mut home);
        for deed in deeds {
            does(&mut app, &mut home, deed.clone());
        }
        screens.push((name, home.marked.clone()));
    };
    let press = |id: &str| Happening::Pressed(id.into());
    for permission in ["never", "asked", "off", "on"] {
        keep(permission, closed(permission), &[]);
    }
    let opening = json!({ "stage": "opening", "permission": "on", "address": "https://news.example/today", "seconds": 12, "waits_for": "browser" });
    keep("opening", opening, &[]);
    keep("open", news_and_shop(), &[]);
    let mut many = open(
        (1..=20)
            .map(|id| {
                tab(
                    id,
                    &format!("https://site{id}.example/a/long/way/down/the/site"),
                    &format!("A website with quite a long name, number {id}"),
                )
            })
            .collect(),
    );
    many["tabs"][0]["loading"] = json!(true);
    many["tabs"][0]["can_go_back"] = json!(true);
    many["said"] = json!({ "text": "Browser closed, but it could not save your last sign-ins and settings of websites.", "tone": "warning" });
    keep("many", many.clone(), &[]);
    keep("tabs", many, &[press("all-tabs")]);
    keep(
        "downloads",
        with_download("ready", Value::Null),
        &[press("menu-downloads")],
    );
    keep("settings", news_and_shop(), &[press("menu-settings")]);
    keep("unread", unread(), &[]);
    keep("choose-again", unread(), &[press("word-settings")]);
    let mut file = news_and_shop();
    file["asks_file"] = json!({
        "request": "file-chooser:1", "many": false, "address": file["tabs"][0]["address"]
    });
    keep("file", file, &[]);
    screens
}

/// `cargo test the_drawn_screens -- --nocapture` prints them anew.
#[test]
fn the_drawn_screens_are_the_ones_of_the_app() {
    let screens = screens_of_each_kind();
    let screens = screens.iter().map(|(name, elements)| {
        (
            name.to_string(),
            elements.iter().map(sent).collect::<Vec<_>>().into(),
        )
    });
    let now = Value::Object(screens.collect());
    let kept: Value = serde_json::from_str(include_str!("screens.json")).unwrap();
    if now != kept {
        println!("SCREENS {now}");
    }
    assert_eq!(
        now.to_string().len(),
        kept.to_string().len(),
        "print them anew and look at them"
    );
    assert_eq!(now, kept);
}
