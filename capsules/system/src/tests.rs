//! Every section, every answer of Home, every refusal, an empty Home and
//! thousands of entries. A test uses the screen as a person does: it presses
//! what is there and reads what it says.

use elastos_capsule_os::v3::words::*;
use serde_json::{json, Value as Json};

use crate::app::{Call, Section, Step, System, Then, PAGE};
use crate::data::{Answer, No};
use crate::page::tag;
use crate::view::{count, note_line, size};

/// A Home that answers from what it is given, and notes what was changed.
struct Fake {
    answers: Vec<(&'static str, Json)>,
    /// A call whose words hold one of these is refused.
    refuses: Vec<(&'static str, No)>,
    calls: Vec<Call>,
    rows: Vec<RowsPart>,
}

fn home() -> Json {
    json!({
        "you": {"name": "Maya", "role": "admin", "passkeys": 1, "accounts": 3},
        "kit": {"state": "outdated", "attention": {"unfinished": true, "unencrypted": true,
            "wallet_unread": true, "files": 1200}},
        "passphrase": "not_set",
        "device": {"id": "did:key:z6MkexampleOfADevice", "version": "3.1.0", "installed": "3.1.0",
            "numbers": false, "number_section": "off"},
        "source": {"configured": true, "channel": "stable", "checks": true},
        "update": {"configured": true, "available": true, "version": "3.2.0",
            "publisher": "Elastos", "changes": ["## Better", "- **Faster** [start](https://x.y)"],
            "checks": {"on": true, "label": "Look for updates", "message": "Once a day."}},
        "guests": {"on": false, "can_change": true},
        "community": {"configured": true, "joined": true, "detail": "Connected."},
        "presence": {"configured": true, "joined": true, "mode": ""},
        "appearance": {"theme": "dark", "accent": "custom", "accent_custom": "#4f7fff",
            "dock_auto_hide": false, "sounds": false},
        "background": {"picture": true, "name": "background:7", "contrast": true,
            "strength": 55},
        "something_new": {"later": true},
    })
}

fn person(name: &str, state: &str) -> Json {
    let offer = |kind: &str, state: &str| json!({"offer_id": format!("{name}:{kind}"), "kind": kind, "state": state});
    json!({"name": name, "offers": [offer("remote_model", state), offer("remote_exit", "available"),
        offer("browser_engine", "approved")]})
}

impl Fake {
    fn full() -> Self {
        let answers = vec![
            ("home", home()),
            (
                "views",
                json!({"active": "home-gui", "views": [
                {"id": "home-gui", "name": "Home GUI", "can_open": true},
                {"id": "home-cli", "name": "Home CLI", "can_open": true}]}),
            ),
            (
                "models",
                json!({
                "here": [{"id": "model:small", "cid": "bafy-small", "name": "Small", "size": 4_100_000_000_u64,
                        "state": "ready"},
                    {"name": "Large", "size": 9_000_000_000_u64, "state": "getting",
                        "done": 1_500_000_000_u64, "of": 9_000_000_000_u64}],
                "hosted": [{"id": "model:hosted-1", "name": "Mine", "by": "Venice",
                    "model": "m-1", "state": "ready", "answers": true}],
                "unfinished": 1,
                "shared": [{"id": "s-1", "name": "Mine", "people": 2, "can_stop": true}],
                "can_change": true, "web": {"on": true, "hosts": ["a.example", "b.example"]}}),
            ),
            (
                "agents",
                json!({"state": "on", "apps": ["agent-host", "agent-two"], "agents": [
                {"id": "agent:1", "name": "Helper", "on": true},
                {"id": "agent:2", "name": "", "on": false},
                {"id": "agent:3", "name": "Quiet"}]}),
            ),
            (
                "chains",
                json!({"chains": [
                {"id": "esc", "name": "Smart Chain", "symbol": "ELA", "tells": true},
                {"id": "other", "name": "Other", "tells": false}]}),
            ),
            (
                "chain",
                json!({"id": "esc", "online": true, "block": 1_234_567,
                "place": "managed_local", "can_control": true}),
            ),
            (
                "speed",
                json!({"has_programs": true, "rows": [
                {"limit": "open", "title": "Opening an app", "unit": "ms", "value": 210.0, "most": 500.0, "state": "holds"},
                {"limit": "helper", "title": "The helper an app runs in", "unit": "MiB", "value": 3.3, "most": 24.0, "state": "holds"},
                {"limit": "package", "title": "The largest app", "unit": "MiB", "value": 1.2, "most": 2.0, "state": "holds"},
                {"limit": "idle", "title": "Home without open apps", "unit": "MiB", "value": 120.0, "most": 250.0, "state": "holds"}]}),
            ),
            (
                "parts",
                json!({"total": 2, "parts": [
                {"id": "capsule:system", "name": "system", "state": "running"},
                {"id": "provider:did", "name": "did", "state": "running", "service": true}]}),
            ),
            (
                "part",
                json!({"id": "provider:did", "name": "did", "service": true,
                "state": "running", "type": "native", "role": "provider", "version": "1",
                "maker": "elastos", "needs": ["a"], "keeps": ["b", "c"], "checked": true,
                "allows": [{"name": "localhost://did/x", "actions": ["read", "write"]}],
                "content": "bafy", "signature": "ab:cd", "operations": ["get", "sign_text"]}),
            ),
            (
                "plan",
                json!({"allows": [{"name": "localhost://did/x", "actions": ["read"]}],
                "log": ["asked"]}),
            ),
            (
                "list",
                json!({"mine": [
                {"offer_id": "local:model", "kind": "remote_model", "shared": false},
                {"offer_id": "local:hosted", "kind": "remote_model", "name": "Mine",
                    "shared": false, "terms": {"ack": "yes-1", "text": "You pay for it."}},
                {"offer_id": "local:exit", "kind": "remote_exit", "shared": true}],
                "people": [person("Ann", "available"), person("Bea", "requested")],
                "page": 0, "pages": 1, "total": 2, "set_up_here": ["An exit"]}),
            ),
        ];
        Self {
            answers,
            refuses: Vec::new(),
            calls: Vec::new(),
            rows: Vec::new(),
        }
    }

    /// Every answer has nothing in it.
    fn empty() -> Self {
        let mut fake = Self::full();
        for (_, answer) in &mut fake.answers {
            *answer = json!({});
        }
        fake
    }

    fn refusing(what: &'static str, code: &str, said: &str) -> Self {
        let mut fake = Self::full();
        fake.refuses.push((what, No::new(code, said)));
        fake
    }

    fn set(&mut self, name: &'static str, answer: Json) {
        self.answers.retain(|(known, _)| *known != name);
        self.answers.push((name, answer));
    }

    fn answer(&mut self, call: &Call) -> Answer {
        let words = format!("{call:?}");
        if !matches!(call, Call::Wait(_)) {
            self.calls.push(call.clone());
        }
        if let Some((_, no)) = self.refuses.iter().find(|(what, _)| words.contains(what)) {
            return Err(no.clone());
        }
        let name = match call {
            Call::System { change, params } => {
                let name = params.as_object().unwrap().keys().next().unwrap();
                match (change, name.as_str()) {
                    (true, "view") => "views".into(),
                    (true, "agent" | "stop_agent" | "new_agent") => "agents".into(),
                    (true, "stop_sharing") => "models".into(),
                    (true, "contrast") => {
                        let mut now = home()["background"].clone();
                        now["contrast"] = params["contrast"]["on"].clone();
                        now["strength"] = params["contrast"]["strength"].clone();
                        return Ok(now);
                    }
                    (true, "no_picture") => return Ok(json!({"picture": false})),
                    (true, "community") => {
                        let joined = &params["community"]["joined"];
                        return Ok(json!({"configured": true, "joined": joined}));
                    }
                    (true, "presence") => {
                        let mode = &params["presence"]["mode"];
                        return Ok(json!({"configured": true, "joined": true, "mode": mode}));
                    }
                    (true, "checks") => {
                        let on = &params["checks"]["on"];
                        return Ok(json!({"on": on, "label": "Look", "message": "Now."}));
                    }
                    (true, "ask_approval") => return Ok(json!({"asked": true})),
                    (_, name) => name.to_string(),
                }
            }
            Call::Sharing { change: false, .. } => "list".into(),
            Call::Picture { .. } => return Ok(json!({"picture": true, "strength": 0})),
            Call::Rows(part) => {
                check_part(part).unwrap_or_else(|why| panic!("{}: {why}", part.id));
                self.rows.push(part.clone());
                return Ok(json!({}));
            }
            _ => return Ok(json!({})),
        };
        let found = self.answers.iter().find(|(known, _)| *known == name);
        Ok(found
            .unwrap_or_else(|| panic!("no answer for {name}"))
            .1
            .clone())
    }

    fn changes(&self) -> Vec<&Call> {
        let looks = |call: &&Call| {
            !matches!(
                call,
                Call::Rows(_)
                    | Call::System { change: false, .. }
                    | Call::Sharing { change: false, .. }
            )
        };
        self.calls.iter().filter(looks).collect()
    }
}

/// Makes the calls, one after the other, as the app's program does.
fn run(app: &mut System, home: &mut Fake, steps: Vec<Step>) {
    let mut waiting: std::collections::VecDeque<_> = steps.into();
    let mut made = 0;
    while let Some(step) = waiting.pop_front() {
        made += 1;
        assert!(made < 100, "the calls never end");
        let answer = home.answer(&step.call);
        checked(app);
        waiting.extend(app.answered(&step.then, answer));
        checked(app);
    }
}

/// The screen, which Home must always take. Home asks for the rows in view.
fn checked(app: &System) -> Vec<Element> {
    let screen = app.screen();
    check_screen(&screen).unwrap_or_else(|why| panic!("{:?}: {why}", app.section));
    screen
}

/// Home wants these rows, and gets them at once or a moment later.
fn wants(
    app: &mut System,
    home: &mut Fake,
    id: &str,
    (version, first, many): (u64, u32, u32),
) -> Vec<Row> {
    let (mut rows, steps) = app.rows(id, first, many);
    let part = RowsPart {
        id: id.into(),
        version,
        first,
        rows: rows.clone(),
    };
    check_part(&part).unwrap_or_else(|why| panic!("{id}: {why}"));
    let before = home.rows.len();
    run(app, home, steps);
    for part in &home.rows[before..] {
        assert_eq!((part.id.as_str(), part.version), (id, version));
        let next = first as usize + rows.len();
        assert_eq!(part.first as usize, next, "no gap and no overlap");
        rows.extend(part.rows.clone());
    }
    rows
}

fn seen(app: &mut System, home: &mut Fake) -> String {
    let screen = checked(app);
    let mut words = String::new();
    for element in &screen {
        words += &format!("{:?}\n", element.body);
        if let Body::Rows(rows) = &element.body {
            let shown = wants(app, home, &element.id, (rows.version, 0, 50));
            words += &format!("{shown:?}\n");
            assert!(
                rows.total == 0 || !shown.is_empty(),
                "{} has no rows",
                element.id
            );
        }
    }
    words
}

fn opened(section: Section, home: &mut Fake) -> System {
    let mut app = System::new("seed");
    checked(&app);
    let steps = app.start();
    run(&mut app, home, steps);
    let steps = app.go(section);
    run(&mut app, home, steps);
    app
}

fn does(app: &mut System, home: &mut Fake, what: Happening) {
    let steps = app.happened(&what);
    run(app, home, steps);
}

fn find<'a>(screen: &'a [Element], id: &str) -> Option<&'a Body> {
    screen
        .iter()
        .find(|element| element.id == id)
        .map(|element| &element.body)
}

fn press(app: &mut System, home: &mut Fake, label: &str) {
    let screen = checked(app);
    let named = |element: &&Element| matches!(&element.body, Body::Button(button) if button.label == label && button.enabled);
    let button = screen.iter().find(named);
    let id = button
        .unwrap_or_else(|| panic!("no {label:?} in {screen:#?}"))
        .id
        .clone();
    does(app, home, Happening::Pressed(id));
}

/// Presses a button on the card of the one with this key.
fn row_press(app: &mut System, home: &mut Fake, list: &str, key: &str, label: &str) {
    let screen = checked(app);
    let of_it = |element: &&Element| {
        let here = element.id.starts_with(&format!("{list}.")) && element.id.ends_with(&tag(key));
        here && matches!(&element.body, Body::Button(button) if button.label == label && button.enabled)
    };
    let button = screen.iter().find(of_it);
    let id = button
        .unwrap_or_else(|| panic!("no {label:?} for {key} in {screen:#?}"))
        .id
        .clone();
    does(app, home, Happening::Pressed(id));
}

fn leads_to(home: &Fake) -> Vec<String> {
    let page = |call: &Call| match call {
        Call::Settings {
            operation: "open",
            params,
        } => Some(params["page"].as_str().unwrap().to_string()),
        _ => None,
    };
    home.calls.iter().filter_map(page).collect()
}

#[test]
fn every_section_is_a_screen_that_home_takes_in_every_state() {
    for section in Section::ALL {
        for mut home in [
            Fake::full(),
            Fake::empty(),
            Fake::refusing(
                "System {",
                "timeout",
                "Home gave no answer in time. Try again.",
            ),
            Fake::refusing("Sharing {", "failed", "Home could not do this. Try again."),
        ] {
            let mut app = opened(section, &mut home);
            assert_eq!(app.section, section);
            let words = seen(&mut app, &mut home);
            assert!(
                !words.contains("One moment…"),
                "{section:?} still waits: {words}"
            );
        }
        // Nothing has answered yet.
        let mut app = System::new("seed");
        app.start();
        app.go(section);
        checked(&app);
    }
}

#[test]
fn startup_instructions_follow_the_icon_setting() {
    for (on, phrase) in [
        (true, "Home starts with"),
        (false, "Automatic startup is off"),
    ] {
        let mut answer = home();
        answer["device"]["start_with_computer"] = json!(on);
        let mut source = Fake::full();
        source.set("home", answer);
        let mut app = opened(Section::Device, &mut source);
        let words = seen(&mut app, &mut source);
        assert!(words.contains(phrase) && words.contains("ElastOS Home icon"));
        assert!(!words.contains("elastos home --browser"));
    }
}

#[test]
fn the_device_shows_the_identity_and_copies_its_full_value() {
    let mut home = Fake::full();
    let app = opened(Section::Device, &mut home);
    let screen = checked(&app);
    let Some(Body::Text(value)) = find(&screen, "id.value") else {
        panic!("missing identity");
    };
    assert_eq!(value.spans[0].text, "z6MkexampleOfADevice");
    let Some(Body::Button(copy)) = find(&screen, "id.copy") else {
        panic!("missing copy button");
    };
    assert_eq!(copy.copies.as_deref(), Some("did:key:z6MkexampleOfADevice"));
}

/// A person reads no word of the machine room.
#[test]
fn no_screen_uses_a_word_that_people_do_not_know() {
    for section in Section::ALL {
        for mut home in [Fake::full(), Fake::empty()] {
            // An identifier is shown as it is, so it is left out here.
            let mut answer = self::home();
            answer["device"]["id"] = json!("z6Mk");
            home.set("home", answer);
            home.set(
                "part",
                json!({"id": "x", "name": "did-provider", "operations": ["get_did"]}),
            );
            let mut app = opened(section, &mut home);
            let words = match section {
                Section::Details => {
                    does(
                        &mut app,
                        &mut home,
                        Happening::RowOpened("parts".into(), "x".into()),
                    );
                    seen(&mut app, &mut home)
                }
                _ => seen(&mut app, &mut home),
            };
            let words: Vec<_> = words.split(|ch: char| !ch.is_alphabetic()).collect();
            for word in [
                "Internet", "internet", "network", "Network", "Carrier", "carrier", "DID",
            ] {
                assert!(!words.contains(&word), "{section:?} says {word}");
            }
        }
    }
}

/// Uses every control that is on the screen, one at a time. Each asks Home for
/// something or changes what the person sees.
#[test]
fn no_control_does_nothing() {
    let mut used = std::collections::BTreeSet::new();
    let mut try_all = |make: &dyn Fn(&mut Fake) -> System| {
        let screen = checked(&make(&mut Fake::full()));
        // A question is in front of everything else, and only it is heard.
        let asks = |element: &Element| matches!(element.body, Body::Dialog(_));
        let question = screen.iter().any(asks);
        for element in screen.iter().filter(|it| !question || asks(it)) {
            let id = element.id.clone();
            let events: Vec<Happening> = match &element.body {
                Body::Button(button) if button.enabled && button.copies.is_none() => {
                    vec![Happening::Pressed(id.clone())]
                }
                Body::Toggle(toggle) if toggle.enabled => {
                    vec![Happening::Toggled(id.clone(), !toggle.on)]
                }
                Body::Choice(choice) if choice.enabled => (choice.options.iter())
                    .filter(|option| !choice.chosen.contains(&option.key))
                    .map(|option| Happening::Chosen(id.clone(), vec![option.key.clone()]))
                    .collect(),
                Body::Slider(slider) => vec![Happening::Slid(id.clone(), slider.value - 5)],
                Body::Field(field) if field.kind == FieldKind::Search => {
                    vec![Happening::Typed(id.clone(), "x".into())]
                }
                Body::Field(_) => vec![Happening::Typed(id.clone(), "#00ff00".into())],
                Body::FileButton(_) => vec![Happening::FilesChosen(id.clone(), vec![picture()])],
                Body::Form(_) => vec![Happening::FormSent(
                    id.clone(),
                    vec![FormValue {
                        id: "agent.name".into(),
                        value: Value::Text("New one".into()),
                    }],
                )],
                Body::Dialog(_) => {
                    vec![
                        Happening::Confirmed(id.clone()),
                        Happening::Left(id.clone()),
                    ]
                }
                _ => Vec::new(),
            };
            for event in events {
                let mut home = Fake::full();
                let mut app = make(&mut home);
                let before = checked(&app);
                home.calls.clear();
                let steps = app.happened(&event);
                let asked = !steps.is_empty();
                run(&mut app, &mut home, steps);
                assert!(asked || checked(&app) != before, "{event:?} does nothing");
                used.insert(id.clone());
            }
        }
    };
    for section in Section::ALL {
        try_all(&|home| opened(section, home));
    }
    try_all(&|home| {
        let mut app = opened(Section::Sharing, home);
        does(
            &mut app,
            home,
            Happening::RowOpened("people".into(), "Bea:remote_model".into()),
        );
        app
    });
    try_all(&|home| {
        let mut app = opened(Section::Details, home);
        does(
            &mut app,
            home,
            Happening::RowOpened("parts".into(), "provider:did".into()),
        );
        does(
            &mut app,
            home,
            Happening::Chosen("operation".into(), vec!["get".into()]),
        );
        app
    });
    try_all(&|home| {
        home.set("agents", json!({"state": "off"}));
        opened(Section::Agents, home)
    });
    try_all(&|home| {
        let mut app = opened(Section::Sharing, home);
        does(&mut app, home, Happening::Toggled("mine.1".into(), true));
        app
    });
    for id in [
        "open.passkeys",
        "open.recovery",
        "open.recovery.import",
        "open.lock",
        "open.update",
        "open.models",
        "open.agents",
        "open.permissions",
        "open.language",
        "library",
        "theme",
        "accent",
        "accent.custom",
        "dock",
        "sounds",
        "picture",
        "picture.reset",
        "contrast",
        "strength",
        "view.home-desk",
        "view.home-cli",
        "mine.0",
        "guests",
        "community",
        "presence",
        "here.use.",
        "hosted.use.",
        "shared.stop.",
        "agents.on.",
        "agents.off.",
        "agents.start.",
        "agents.stop.",
        "agents.open.",
        "new-agent",
        "checks",
        "channel",
        "chains.ask.",
        "chains.start.",
        "chains.stop.",
        "chains.restart.",
        "tint.turn",
        "tint.strong",
        "tint.bright",
        "parts.find",
        "operation",
        "approval",
        "question",
        "find",
        "people.back",
    ] {
        let known = |used: &String| used == id || id.ends_with('.') && used.starts_with(id);
        assert!(used.iter().any(known), "{id} was never there");
    }
}

fn picture() -> FileRef {
    FileRef {
        grant: "g-1".into(),
        name: "sea.png".into(),
        size: 400_000,
        media_type: "image/png".into(),
        may_change: false,
    }
}

#[test]
fn the_number_caption_says_what_this_home_uses() {
    for (section, words) in [
        ("off", "Numbers are off on this Home."),
        ("here", "This Home keeps the numbers."),
        ("home", "Another Home keeps the numbers."),
        ("connection", "The connection in use keeps the numbers."),
        ("unread", "Home could not read the number setting."),
    ] {
        let mut home = home_with(json!({"device": {"number_section": section}}));
        let mut app = opened(Section::Device, &mut home);
        assert!(seen(&mut app, &mut home).contains(words), "{section}");
    }
}

/// What needs a passkey, a secret or the kit is not done here. The app leads to
/// Home's own page, and names no more than which page.
#[test]
fn careful_steps_only_open_homes_own_page() {
    for (section, button, page) in [
        (
            Section::Accounts,
            "Passkeys, wallets and accounts",
            "passkeys",
        ),
        (Section::Backup, "Save complete Recovery Kit", "recovery"),
        (Section::Backup, "Import a Recovery Kit", "recovery"),
        (Section::Security, "Open Recovery Kit", "recovery"),
        (Section::Security, "Set a passphrase", "lock"),
        (Section::Security, "Permissions", "permissions"),
        (Section::Appearance, "Choose the language", "language"),
        (Section::Updates, "Update Home", "update"),
        (Section::Models, "Manage models", "models"),
        (Section::Device, "Choose the connection", "connection"),
        (Section::Device, "Your number", "numbers"),
        (Section::Device, "Licences and sources", "licences"),
    ] {
        let mut home = Fake::full();
        let mut app = opened(section, &mut home);
        home.calls.clear();
        press(&mut app, &mut home, button);
        assert_eq!(leads_to(&home), [page], "{button}");
        assert_eq!(home.calls.len(), 1, "{button} does no more");
    }
    // Only a Home with a passphrase can open by itself, and only its admin sees that.
    let own = "Open by itself after a restart";
    for (on, says, button) in [
        (false, "Off. After", "Let Home open by itself"),
        (true, "On. After", "Turn off opening by itself"),
    ] {
        let mut home = home_with(json!({"passphrase": "set", "opens_by_itself": on}));
        let mut app = opened(Section::Security, &mut home);
        assert!(seen(&mut app, &mut home).contains(says), "{says}");
        home.calls.clear();
        press(&mut app, &mut home, button);
        assert_eq!(leads_to(&home), ["opening"], "{button}");
    }
    for nobody in [
        json!({"passphrase": "not_set"}),
        json!({"passphrase": "set", "you": {"name": "Ben", "role": "guest"}}),
    ] {
        let mut home = home_with(nobody);
        let mut app = opened(Section::Security, &mut home);
        assert!(!seen(&mut app, &mut home).contains(own));
    }
    // What the lock does not cover yet stands there in Home's own words.
    let gap = "The lock does not cover everything yet.";
    for says in ["", gap] {
        let mut home = home_with(json!({"not_covered": says}));
        let mut app = opened(Section::Security, &mut home);
        assert_eq!(seen(&mut app, &mut home).contains(gap), !says.is_empty());
    }

    // Whoever is not the owner sees the way to their number once numbers are on.
    for (role, numbers, section, there) in [
        ("guest", false, "hidden", false),
        ("guest", true, "hidden", false),
        ("guest", true, "here", true),
        ("admin", false, "off", true),
        ("guest", false, "unread", true),
        ("guest", true, "", true),
        ("guest", false, "", false),
        ("admin", false, "", true),
    ] {
        let mut home = Fake::full();
        let mut answer = self::home();
        answer["you"]["role"] = json!(role);
        let device = answer["device"].as_object_mut().unwrap();
        device.insert("numbers".into(), json!(numbers));
        if section.is_empty() {
            device.remove("number_section");
        } else {
            device.insert("number_section".into(), json!(section));
        }
        home.set("home", answer);
        let app = opened(Section::Device, &mut home);
        let shown = checked(&app).iter().any(|it| it.id == "open.numbers");
        assert_eq!(shown, there, "{role} {numbers} {section}");
    }
    let mut home = Fake::full();
    let mut app = opened(Section::Agents, &mut home);
    home.calls.clear();
    row_press(&mut app, &mut home, "agents", "agent:1", "Start");
    assert_eq!(leads_to(&home), ["agents"]);
    home.set("agents", json!({"state": "off"}));
    let steps = app.look_again();
    run(&mut app, &mut home, steps);
    press(&mut app, &mut home, "Allow agents on this Home");
    assert_eq!(leads_to(&home), ["agents", "agents"]);
    // The pages are there whatever Home answers, also when nothing is known.
    for section in [Section::Accounts, Section::Backup, Section::Security] {
        let mut home = Fake::empty();
        let mut app = opened(section, &mut home);
        seen(&mut app, &mut home);
        let leads = |element: &Element| {
            let button = matches!(&element.body, Body::Button(button) if button.enabled);
            button && element.id.starts_with("open.")
        };
        assert!(checked(&app).iter().any(leads), "{section:?}");
    }
    // Nor does a Home that says no to every question of the app hide them.
    for (section, page) in [
        (Section::Accounts, "passkeys"),
        (Section::Backup, "recovery"),
        (Section::Security, "recovery"),
        (Section::Models, "models"),
        (Section::Agents, "agents"),
        (Section::Updates, "update"),
        (Section::Storage, "storage"),
        (Section::Device, "connection"),
    ] {
        let mut home = Fake::refusing("change: false", "failed", "Home could not do this.");
        let mut app = opened(section, &mut home);
        let (_, name) = section.careful_step().unwrap();
        press(&mut app, &mut home, name);
        assert_eq!(leads_to(&home), [page], "{section:?}");
    }
}

#[test]
fn a_change_is_shown_at_once_and_goes_back_when_home_says_no() {
    let theme = |app: &System| match find(&checked(app), "theme") {
        Some(Body::Choice(choice)) => choice.chosen.clone(),
        other => panic!("{other:?}"),
    };
    let mut home = Fake::refusing("\"theme\"", "failed", "Home could not do this. Try again.");
    let mut app = opened(Section::Appearance, &mut home);
    let steps = app.happened(&Happening::Chosen("theme".into(), vec!["light".into()]));
    assert_eq!(theme(&app), ["light"], "the person sees their choice");
    run(&mut app, &mut home, steps);
    assert_eq!(theme(&app), ["dark"], "nothing is shown that is not so");
    assert!(seen(&mut app, &mut home).contains("Home could not do this. Try again."));
    let mut home = Fake::full();
    let mut app = opened(Section::Appearance, &mut home);
    does(
        &mut app,
        &mut home,
        Happening::Chosen("theme".into(), vec!["light".into()]),
    );
    assert_eq!(theme(&app), ["light"]);
    let expected = Call::Settings {
        operation: "appearance",
        params: json!({"theme": "light"}),
    };
    assert_eq!(home.changes(), [&expected]);
    // Every switch of a Home goes back in the same way.
    for (section, what, call) in [
        (
            Section::Security,
            Happening::Toggled("guests".into(), true),
            "guests",
        ),
        (
            Section::Security,
            Happening::Pressed("community".into()),
            "community",
        ),
        (
            Section::Security,
            Happening::Chosen("presence".into(), vec!["always".into()]),
            "presence",
        ),
        (
            Section::Updates,
            Happening::Toggled("checks".into(), false),
            "checks",
        ),
        (
            Section::Updates,
            Happening::Chosen("channel".into(), vec!["canary".into()]),
            "channel",
        ),
        (
            Section::Appearance,
            Happening::Toggled("sounds".into(), true),
            "sounds",
        ),
        (
            Section::Appearance,
            Happening::Toggled("dock".into(), true),
            "dock_auto_hide",
        ),
        (
            Section::Appearance,
            Happening::Slid("strength".into(), 10),
            "contrast",
        ),
        (
            Section::Appearance,
            Happening::Typed("accent.custom".into(), "#000000".into()),
            "accent_custom",
        ),
    ] {
        let mut home = Fake::refusing(call, "denied", "the person said no");
        let mut app = opened(section, &mut home);
        let before = app.home.is.clone();
        does(&mut app, &mut home, what.clone());
        assert_eq!(app.home.is, before, "{what:?}");
        assert_eq!(
            app.said.as_ref().unwrap().text,
            "the person said no",
            "{what:?}"
        );
        assert_eq!(home.changes().len(), 1, "{what:?} is asked once");
    }
}

#[test]
fn a_colour_is_written_as_people_write_it_and_a_wrong_one_is_explained() {
    let mut home = Fake::full();
    let mut app = opened(Section::Appearance, &mut home);
    let typed = |text: &str| Happening::Typed("accent.custom".into(), text.into());
    for wrong in ["blue", "#12345", "#1234567", "#12345g", ""] {
        does(&mut app, &mut home, typed(wrong));
        assert!(!app.colour_problem.is_empty(), "{wrong}");
        match find(&checked(&app), "accent.custom") {
            Some(Body::Field(field)) => assert_eq!(field.value, wrong, "it is not taken away"),
            other => panic!("{other:?}"),
        }
        assert!(home.changes().is_empty(), "{wrong}");
    }
    does(&mut app, &mut home, typed(" 00FF7a "));
    assert!(app.colour_problem.is_empty());
    let expected = Call::Settings {
        operation: "appearance",
        params: json!({"accent_custom": "#00ff7a"}),
    };
    assert_eq!(home.changes(), [&expected]);
}

#[test]
fn a_background_picture_goes_to_home_and_a_refused_one_says_why() {
    let mut home = Fake::refusing("Picture {", "picture", "Choose a PNG under 5 MB.");
    let mut app = opened(Section::Appearance, &mut home);
    let chosen = Happening::FilesChosen("picture".into(), vec![picture()]);
    let steps = app.happened(&chosen);
    assert!(app.picture_busy);
    match find(&checked(&app), "picture") {
        Some(Body::FileButton(button)) => assert!(!button.enabled, "one at a time"),
        other => panic!("{other:?}"),
    }
    run(&mut app, &mut home, steps);
    assert!(!app.picture_busy);
    assert!(seen(&mut app, &mut home).contains("Choose a PNG under 5 MB."));
    let why = "sea.svg is no picture that this app takes".to_string();
    does(
        &mut app,
        &mut home,
        Happening::FilesRefused("picture".into(), why.clone()),
    );
    assert!(seen(&mut app, &mut home).contains(&why));
}

#[test]
fn sharing_asks_first_and_names_the_terms() {
    let mut home = Fake::full();
    let mut app = opened(Section::Sharing, &mut home);
    // What costs nothing is shared with one press.
    does(
        &mut app,
        &mut home,
        Happening::Toggled("mine.0".into(), true),
    );
    let shared = home.changes().last().unwrap().to_owned().clone();
    let expected = json!({"offer_id": "local:model", "section": "mine", "selected": true});
    assert_eq!(
        shared,
        Call::Sharing {
            change: true,
            params: expected
        }
    );
    // A hosted model has terms, and no is no.
    let many = home.changes().len();
    does(
        &mut app,
        &mut home,
        Happening::Toggled("mine.1".into(), true),
    );
    assert_eq!(home.changes().len(), many, "nothing happens before the yes");
    assert!(seen(&mut app, &mut home).contains("You pay for it."));
    does(&mut app, &mut home, Happening::Left("question".into()));
    assert!(app.question.is_none());
    assert_eq!(home.changes().len(), many);
    does(
        &mut app,
        &mut home,
        Happening::Toggled("mine.1".into(), true),
    );
    does(&mut app, &mut home, Happening::Confirmed("question".into()));
    let Call::Sharing { params, .. } = home.changes().last().unwrap() else {
        panic!("not shared")
    };
    assert_eq!(params["terms_ack"], "yes-1");
    // To stop is a question as well.
    let many = home.changes().len();
    does(
        &mut app,
        &mut home,
        Happening::Toggled("mine.2".into(), false),
    );
    assert_eq!(home.changes().len(), many);
    does(&mut app, &mut home, Happening::Confirmed("question".into()));
    let Call::Sharing { params, .. } = home.changes().last().unwrap() else {
        panic!("not stopped")
    };
    assert_eq!(
        (&params["selected"], &params["offer_id"]),
        (&json!(false), &json!("local:exit"))
    );
    assert!(params.get("terms_ack").is_none());
}

#[test]
fn a_pending_contact_gets_an_answer_even_when_home_sends_no_event() {
    let mut home = Fake::full();
    let mut app = opened(Section::Sharing, &mut home);
    does(
        &mut app,
        &mut home,
        Happening::RowOpened("people".into(), "Bea:remote_model".into()),
    );
    assert!(seen(&mut app, &mut home).contains("Bea has not answered yet."));
    assert_eq!(app.wakes_in(), Some(3_000));
    let steps = app.wakes();
    assert_eq!(steps.len(), 1);
    assert!(app.wakes().is_empty(), "one request at a time");
    home.set(
        "list",
        json!({"people": [person("Bea", "approved")], "page": 3, "pages": 4}),
    );
    run(&mut app, &mut home, steps);
    assert!(seen(&mut app, &mut home).contains("Bea said yes. Use it in Assistant."));
    assert_eq!(app.contacts.open.as_deref(), Some("Bea:remote_model"));
    assert_eq!(app.wakes_in(), Some(30_000));
}

#[test]
fn sharing_shows_the_answer_without_leaving_the_contact() {
    let mut home = Fake::full();
    let mut app = opened(Section::Sharing, &mut home);
    let changed = Happening::ServiceChanged("settings".into());
    assert!(app.happened(&changed).is_empty(), "keep the list in place");
    does(
        &mut app,
        &mut home,
        Happening::RowOpened("people".into(), "Bea:remote_model".into()),
    );
    assert!(seen(&mut app, &mut home).contains("Bea has not answered yet."));
    home.set(
        "list",
        json!({"people": [person("Bea", "approved")], "page": 3, "pages": 4}),
    );
    let steps = app.happened(&changed);
    assert!(app.person().is_some(), "keep the contact while reading");
    run(&mut app, &mut home, steps);
    assert!(seen(&mut app, &mut home).contains("Bea said yes. Use it in Assistant."));
    assert_eq!(app.contacts.open.as_deref(), Some("Bea:remote_model"));
    assert!(app.contacts.pages.contains_key(&3));
    assert!(!app.contacts.pages.contains_key(&0));
}

/// The look on its way may have read Home before the change.
#[test]
fn a_change_during_a_look_at_a_contact_is_looked_at_too() {
    let mut home = Fake::full();
    let mut app = opened(Section::Sharing, &mut home);
    let open = Happening::RowOpened("people".into(), "Bea:remote_model".into());
    does(&mut app, &mut home, open);
    let changed = Happening::ServiceChanged("settings".into());
    let steps = app.happened(&changed);
    assert_eq!(steps.len(), 1);
    for _ in 0..3 {
        assert!(app.happened(&changed).is_empty(), "one look at a time");
    }
    // The first look brings what was there before, and the next one the answer.
    let old = json!({"status": "ok", "data": {"people": [person("Bea", "requested")], "pages": 1}});
    let old = crate::data::answer(old.to_string().as_bytes());
    let next = app.answered(&steps[0].then, old);
    assert!(seen(&mut app, &mut home).contains("Bea has not answered yet."));
    home.set(
        "list",
        json!({"people": [person("Bea", "approved")], "pages": 1}),
    );
    home.calls.clear();
    run(&mut app, &mut home, next);
    assert!(seen(&mut app, &mut home).contains("Bea said yes. Use it in Assistant."));
    assert_eq!(home.calls.len(), 1, "no look without a change");
}

#[test]
fn returning_to_all_contacts_during_a_refresh_reloads_the_rows() {
    let mut home = Fake::full();
    let mut app = opened(Section::Sharing, &mut home);
    does(
        &mut app,
        &mut home,
        Happening::RowOpened("people".into(), "Bea:remote_model".into()),
    );
    let steps = app.happened(&Happening::ServiceChanged("settings".into()));
    press(&mut app, &mut home, "All contacts");
    app.contacts.total = PAGE + 1;
    let version = app.contacts.version;
    assert_eq!(app.rows("people", 0, 1).0[0].key, "Ann:remote_model");
    assert_eq!(app.rows("people", PAGE, 1).1.len(), 1);
    home.set(
        "list",
        json!({"people": [person("Cal", "available"), person("Bea", "approved")], "total": PAGE + 1}),
    );
    run(&mut app, &mut home, steps);
    assert_ne!(app.contacts.version, version);
    assert_eq!(app.rows("people", 0, 1).0[0].key, "Cal:remote_model");
    // A request under the old version cannot supply this page any more.
    assert_eq!(app.rows("people", PAGE, 1).1.len(), 1);
}

#[test]
fn a_contact_is_asked_for_one_named_model() {
    let mut home = Fake::full();
    let mut app = opened(Section::Sharing, &mut home);
    does(
        &mut app,
        &mut home,
        Happening::RowOpened("people".into(), "Ann:remote_exit".into()),
    );
    assert!(seen(&mut app, &mut home).contains("You can ask Ann for this."));
    press(&mut app, &mut home, "Ask for the Browser Exit");
    let Call::Sharing { params, .. } = home.changes().last().unwrap() else {
        panic!("not asked")
    };
    assert_eq!(
        (&params["section"], &params["offer_id"]),
        (&json!("others"), &json!("Ann:remote_exit"))
    );
    assert!(seen(&mut app, &mut home).contains("You asked Ann."));
    // Her Home does not answer at once. The app looks again, and then says so.
    press(&mut app, &mut home, "See the AI models");
    assert!(seen(&mut app, &mut home).contains("Ann's Home has not answered yet"));
    let looks = home
        .calls
        .iter()
        .filter(|call| matches!(call, Call::Sharing { change: false, .. }));
    assert!(looks.count() < 15);
    let mut list = home
        .answers
        .iter()
        .find(|(name, _)| *name == "list")
        .unwrap()
        .1
        .clone();
    list["people"][0]["offers"][0]["models"] =
        json!([{"id": "m-1", "title": "Small\none", "revision": "r-1"}]);
    home.set("list", list);
    press(&mut app, &mut home, "See the AI models");
    press(&mut app, &mut home, "Ask for: Small one");
    let Call::Sharing { params, .. } = home.changes().last().unwrap() else {
        panic!("not asked")
    };
    assert_eq!(params["model_offer_id"], "m-1");
    assert_eq!(params["model_offer_revision"], "r-1");
    // Somebody who is no contact any more has no page.
    home.set("list", json!({"people": [], "pages": 1, "total": 0}));
    press(&mut app, &mut home, "Look again");
    assert!(app.contacts.open.is_none());
    assert!(seen(&mut app, &mut home).contains("You have no contacts yet."));
}

#[test]
fn ten_thousand_contacts_and_parts_come_as_they_are_needed() {
    struct Many;
    impl Many {
        fn page(call: &Call) -> Option<Json> {
            let rows = |from: usize| (from..(from + PAGE as usize).min(10_000)).collect::<Vec<_>>();
            match call {
                Call::Sharing {
                    change: false,
                    params,
                } => {
                    let page = params["page"].as_u64().unwrap() as usize;
                    assert_eq!(params["max"], PAGE);
                    let people = rows(page * PAGE as usize);
                    let people: Vec<_> = people
                        .iter()
                        .map(|n| {
                            json!({"name": format!("Contact {n} {}", "ü".repeat(300)),
                            "offers": [{"offer_id": format!("c{n}:remote_exit"),
                                "kind": "remote_exit", "state": "available"}]})
                        })
                        .collect();
                    Some(json!({"people": people, "page": page, "pages": 100, "total": 10_000}))
                }
                Call::System {
                    change: false,
                    params,
                } if params["parts"].is_object() => {
                    let from = params["parts"]["from"].as_u64().unwrap() as usize;
                    let parts: Vec<_> = rows(from)
                        .iter()
                        .map(|n| {
                            json!({"id": format!("capsule:{n}"), "name": format!("part-{n}"),
                            "state": "running"})
                        })
                        .collect();
                    Some(json!({"parts": parts, "total": 10_000, "from": from}))
                }
                _ => None,
            }
        }
    }
    for (section, list) in [(Section::Sharing, "people"), (Section::Details, "parts")] {
        let mut app = System::new("seed");
        let mut parts = Vec::new();
        let go = |app: &mut System, steps: Vec<Step>, parts: &mut Vec<RowsPart>| {
            let mut waiting: std::collections::VecDeque<_> = steps.into();
            let mut calls = 0;
            while let Some(step) = waiting.pop_front() {
                if let Call::Rows(part) = &step.call {
                    check_part(part).unwrap();
                    parts.push(part.clone());
                    continue;
                }
                calls += 1;
                let answer = Ok(Many::page(&step.call).unwrap_or_else(home));
                waiting.extend(app.answered(&step.then, answer));
            }
            calls
        };
        let steps = app.go(section);
        go(&mut app, steps, &mut parts);
        let screen = checked(&app);
        let Some(Body::Rows(rows)) = find(&screen, list) else {
            panic!("{list}")
        };
        assert_eq!(rows.total, 10_000);
        assert!(screen.len() < 60, "the rows are not in the screen");
        // The first page is here. The person jumps to the end and back, and
        // over the edge of two pages.
        assert_eq!(app.rows(list, 0, 50).0.len(), 50);
        for (first, calls) in [(9_950, 1), (9_960, 0), (5_080, 2), (5_080, 0)] {
            parts.clear();
            let (here, steps) = app.rows(list, first, 50);
            assert_eq!(go(&mut app, steps, &mut parts), calls, "{list} {first}");
            let later: usize = parts.iter().map(|part| part.rows.len()).sum();
            let all = 50.min(10_000 - first as usize);
            assert_eq!(here.len() + later, all, "{list} {first}");
        }
        // A wish past the end brings nothing and asks nothing.
        let (none, steps) = app.rows(list, 10_000, 50);
        assert!(none.is_empty() && steps.is_empty());
        // Two wishes for one page are one question.
        let (_, one) = app.rows(list, 7_000, 10);
        let (_, two) = app.rows(list, 7_010, 10);
        assert_eq!((one.len(), two.len()), (1, 0));
        parts.clear();
        go(&mut app, one, &mut parts);
        let firsts: Vec<_> = parts.iter().map(|part| part.first).collect();
        assert_eq!(firsts, [7_000, 7_010]);
        // What comes for a list that moved on since is not shown.
        let (_, old) = app.rows(list, 8_000, 10);
        app.look_again();
        parts.clear();
        go(&mut app, old, &mut parts);
        assert!(parts.is_empty());
    }
}

#[test]
fn a_person_finds_a_section_by_what_they_look_for() {
    let mut home = Fake::full();
    let mut app = opened(Section::Accounts, &mut home);
    for (words, section) in [
        ("wallpaper", Section::Appearance),
        ("recovery kit", Section::Backup),
        ("PASSKEY", Section::Accounts),
        ("api openrouter", Section::Models),
        ("ask contacts", Section::Sharing),
        ("test version", Section::Updates),
        ("terminal", Section::View),
        ("guest access", Section::Security),
        ("blockchain", Section::Device),
    ] {
        let words = words.replace("api ", "");
        does(
            &mut app,
            &mut home,
            Happening::Typed("find".into(), words.clone()),
        );
        let rows = app.local_rows("sections").unwrap();
        assert!(rows.iter().any(|row| row.key == section.key()), "{words}");
        assert!(rows.len() < 4, "{words} finds {}", rows.len());
    }
    does(
        &mut app,
        &mut home,
        Happening::Typed("find".into(), "zzz".into()),
    );
    assert!(app.local_rows("sections").unwrap().is_empty());
    assert!(seen(&mut app, &mut home).contains("Nothing with this name."));
}

#[test]
fn home_names_the_section_and_old_names_still_work() {
    for (start, section) in [
        (json!({"settings": "personalization"}), Section::Appearance),
        (json!({"settings": "shell"}), Section::View),
        (json!({"settings": "about"}), Section::Device),
        (
            json!({"settings": "about", "focus": "update"}),
            Section::Updates,
        ),
        (json!({"settings": "security"}), Section::Security),
        (json!({"settings": "backup"}), Section::Backup),
        (json!({"view": "people"}), Section::Sharing),
    ] {
        let mut app = System::new("seed");
        assert!(
            !app.opened_with(start.to_string().as_bytes()).is_empty(),
            "{start}"
        );
        assert_eq!(app.section, section, "{start}");
        assert!(app.open, "a phone shows it at once");
    }
    for start in ["{}", "", "nothing", "{\"settings\": \"everything\"}", "[1]"] {
        let mut app = System::new("seed");
        assert!(app.opened_with(start.as_bytes()).is_empty(), "{start}");
        assert_eq!(app.section, Section::Accounts);
        assert!(!app.open);
    }
    for section in Section::ALL {
        assert_eq!(Section::named(section.key()), Some(section));
    }
}

#[test]
fn a_lost_answer_never_makes_two_agents() {
    let mut home = Fake::refusing("new_agent", "timeout", "Home gave no answer in time.");
    let mut app = opened(Section::Agents, &mut home);
    let send = |name: &str| {
        let value = Value::Text(name.into());
        let id = "agent.name".into();
        Happening::FormSent("new-agent".into(), vec![FormValue { id, value }])
    };
    let request = |home: &Fake| match home.changes().last() {
        Some(Call::System { params, .. }) => params["new_agent"].clone(),
        other => panic!("{other:?}"),
    };
    does(&mut app, &mut home, send("  "));
    assert!(home.changes().is_empty(), "a name is needed");
    does(&mut app, &mut home, send("Helper "));
    let first = request(&home);
    assert_eq!(
        (&first["name"], &first["app"]),
        (&json!("Helper"), &json!("agent-host"))
    );
    does(&mut app, &mut home, send("Helper"));
    assert_eq!(home.changes().len(), 2);
    assert_eq!(request(&home), first, "the name sent to Home is unchanged");
    does(&mut app, &mut home, send("Helper"));
    assert_eq!(request(&home), first, "the same request again");
    does(&mut app, &mut home, send("Other"));
    assert_ne!(request(&home)["request"], first["request"]);
    home.refuses.clear();
    does(&mut app, &mut home, send("Other"));
    assert_eq!(app.new_agent.name, "", "the form is empty again");
    let done = request(&home)["request"].clone();
    does(&mut app, &mut home, send("Other"));
    assert_ne!(
        request(&home)["request"],
        done,
        "a new agent is a new request"
    );
}

/// An answer about Alpha changes nothing about Beta, which the person wrote
/// since, whether they pressed again or only waited.
#[test]
fn an_answer_about_one_agent_leaves_the_name_of_the_next_one() {
    let typed = |name: &str| Happening::Typed("agent.name".into(), name.into());
    let send = || Happening::FormSent("new-agent".into(), Vec::new());
    let asked = |home: &Fake| match home.changes().last() {
        Some(Call::System { params, .. }) => params["new_agent"].clone(),
        other => panic!("{other:?}"),
    };
    for waits in [false, true] {
        let mut home = Fake::full();
        let mut app = opened(Section::Agents, &mut home);
        does(&mut app, &mut home, typed("Alpha"));
        if waits {
            let steps = app.happened(&send());
            does(&mut app, &mut home, typed("Beta"));
            run(&mut app, &mut home, steps);
        } else {
            let lost = No::new("timeout", "Home gave no answer in time.");
            home.refuses.push(("new_agent", lost));
            does(&mut app, &mut home, send());
            let first = asked(&home);
            does(&mut app, &mut home, typed("Beta"));
            home.refuses.clear();
            // The button says which agent it is about.
            press(&mut app, &mut home, "Try to create Alpha again");
            assert_eq!(asked(&home), first);
        }
        assert_eq!(asked(&home)["name"], "Alpha");
        match find(&checked(&app), "agent.name") {
            Some(Body::Field(field)) => assert_eq!(field.value, "Beta", "waits: {waits}"),
            other => panic!("{other:?}"),
        }
        let words = seen(&mut app, &mut home);
        assert!(words.contains("The agent Alpha is made."), "{words}");
        let alpha = asked(&home);
        does(&mut app, &mut home, send());
        assert_eq!(asked(&home)["name"], "Beta");
        assert_ne!(asked(&home)["request"], alpha["request"]);
        assert_eq!(app.new_agent.name, "", "Beta is made, so it leaves");
    }
}

/// Another name in between does not make the first request a new one.
#[test]
fn a_name_that_comes_back_is_still_the_same_request() {
    let mut home = Fake::refusing("new_agent", "timeout", "Home gave no answer in time.");
    let mut app = opened(Section::Agents, &mut home);
    let typed = |name: &str| Happening::Typed("agent.name".into(), name.into());
    let send = || Happening::FormSent("new-agent".into(), Vec::new());
    for name in ["Alpha", "Beta", "Alpha"] {
        does(&mut app, &mut home, typed(name));
        if name == "Alpha" {
            does(&mut app, &mut home, send());
        }
    }
    let changes = home.changes();
    assert_eq!(changes.len(), 2);
    assert_eq!(
        changes[0], changes[1],
        "one agent, however often it is asked"
    );
}

#[test]
fn a_guest_sees_what_only_an_admin_can_change() {
    let mut home = Fake::full();
    let mut answer = self::home();
    answer["you"]["role"] = json!("guest");
    answer["guests"]["can_change"] = json!(false);
    home.set("home", answer);
    let off = |app: &System, id: &str| match find(&checked(app), id) {
        Some(Body::Button(button)) => !button.enabled,
        Some(Body::Toggle(toggle)) => !toggle.enabled,
        Some(Body::Choice(choice)) => !choice.enabled,
        other => panic!("{id}: {other:?}"),
    };
    let app = opened(Section::Security, &mut home);
    assert!(off(&app, "guests") && off(&app, "community") && off(&app, "open.lock"));
    assert!(!off(&app, "presence"), "how they are shown is their own");
    assert!(!off(&app, "open.recovery"), "their kit is their own");
    let app = opened(Section::Updates, &mut home);
    assert!(off(&app, "open.update") && off(&app, "checks") && off(&app, "channel"));
    let app = opened(Section::Accounts, &mut home);
    assert!(!off(&app, "open.passkeys"));
}

/// What Home could not check is never shown as being in order.
#[test]
fn what_is_not_known_is_said_so() {
    let mut home = Fake::empty();
    let mut app = opened(Section::Backup, &mut home);
    let words = seen(&mut app, &mut home);
    assert!(
        words.contains("Home could not check your Recovery Kit."),
        "{words}"
    );
    assert!(!words.contains("Your kit holds everything"));
    let mut app = opened(Section::Accounts, &mut home);
    assert!(seen(&mut app, &mut home).contains("Home could not read your passkeys now."));
    let mut app = opened(Section::Security, &mut home);
    let words = seen(&mut app, &mut home);
    assert!(
        words.contains("Home could not read whether it is in Community."),
        "{words}"
    );
    // A Home that surely has none shows nothing about it.
    home.set("home", json!({"community": {"configured": false}}));
    let mut app = opened(Section::Security, &mut home);
    assert!(!seen(&mut app, &mut home).contains("Community"));
    // A chain that does not answer is not called online.
    let mut home = Fake::refusing("\"chain\"", "timeout", "Home gave no answer in time.");
    let mut app = opened(Section::Device, &mut home);
    let words = seen(&mut app, &mut home);
    assert!(
        words.contains("No answer") && !words.contains("Online"),
        "{words}"
    );
    assert!(app.chain.values().all(|now| !now.busy));
}

/// Every word that Home has for the kit is explained, and each leads on.
#[test]
fn every_state_of_the_kit_says_what_to_do() {
    let mut all = std::collections::BTreeSet::new();
    for state in [
        "saved",
        "setup",
        "profile",
        "outdated",
        "unlisted",
        "attention",
        "again",
        "verify",
        "none",
        "other",
    ] {
        let mut home = Fake::full();
        let mut answer = self::home();
        answer["kit"] = json!({"state": state});
        home.set("home", answer);
        let app = opened(Section::Backup, &mut home);
        let screen = checked(&app);
        let Some(Body::Text(note)) = find(&screen, "kit.note") else {
            panic!("{state}")
        };
        assert!(
            all.insert(note.spans[0].text.clone()),
            "{state} reads like another one"
        );
        assert_eq!(find(&screen, "kit.state").is_none(), state == "saved");
        assert!(matches!(find(&screen, "open.recovery"), Some(Body::Button(b)) if b.enabled));
        let row = app.local_rows("sections").unwrap();
        let row = row.iter().find(|row| row.key == "backup").unwrap();
        assert_eq!(row.badges.is_empty(), state == "saved", "{state}");
    }
}

#[test]
fn changing_channel_replaces_the_previous_offer() {
    let mut home = Fake::full();
    let mut app = opened(Section::Updates, &mut home);
    assert!(seen(&mut app, &mut home).contains("3.2.0 is ready"));
    let mut next = self::home();
    next["source"]["channel"] = json!("canary");
    next["update"]["version"] = json!("3.3.0-rc.1");
    home.set("home", next);
    let choice = Happening::Chosen("channel".into(), vec!["canary".into()]);
    does(&mut app, &mut home, choice);
    let shown = seen(&mut app, &mut home);
    assert!(shown.contains("3.3.0-rc.1 is ready"), "{shown}");
    assert!(!shown.contains("3.2.0 is ready"));
}

#[test]
fn an_update_shows_how_far_it_is_and_asks_again() {
    let mut home = Fake::full();
    let mut answer = self::home();
    answer["update"] = json!({"configured": true, "running": true, "phase": "downloading",
        "to": "3.2.0", "said": "Getting the update.", "done": 50_000_000, "of": 200_000_000});
    home.set("home", answer.clone());
    let mut app = opened(Section::Updates, &mut home);
    let words = seen(&mut app, &mut home);
    assert!(
        words.contains("50 MB of 200 MB") && words.contains("Getting the update."),
        "{words}"
    );
    assert!(app.wants_look());
    assert!(!words.contains("Update Home"), "it runs already");
    // The channel stays as it is while an update runs.
    match find(&checked(&app), "channel") {
        Some(Body::Choice(choice)) => assert!(!choice.enabled),
        other => panic!("{other:?}"),
    }
    answer["update"]["phase"] = json!("restarting");
    home.set("home", answer);
    let steps = app.look_again();
    assert!(!app.wants_look(), "one question at a time");
    run(&mut app, &mut home, steps);
    assert!(seen(&mut app, &mut home).contains("usually back within two minutes"));
    let app = opened(Section::Device, &mut home);
    assert!(!app.wants_look());
}

#[test]
fn one_change_finishes_before_the_next_can_be_made() {
    let mut home = Fake::refusing("dock_auto_hide", "denied", "Keep the Dock visible.");
    let mut app = opened(Section::Appearance, &mut home);
    let first = app.happened(&Happening::Toggled("sounds".into(), true));
    let dock = Happening::Toggled("dock".into(), true);
    assert!(matches!(find(&checked(&app), "dock"), Some(Body::Toggle(t)) if !t.enabled));
    assert!(app.happened(&dock).is_empty());
    run(&mut app, &mut home, first);
    assert!(matches!(find(&checked(&app), "dock"), Some(Body::Toggle(t)) if t.enabled));
    does(&mut app, &mut home, dock);
    let appearance = &app.home.is.as_ref().unwrap().appearance;
    assert!(appearance.sounds);
    assert!(!appearance.dock_auto_hide);
    assert_eq!(app.said.as_ref().unwrap().text, "Keep the Dock visible.");
}

/// Somebody who is quicker than Home chose a theme, a colour and a shade in one
/// breath. All of it is so in the end.
#[test]
fn nothing_that_a_person_changes_is_lost_while_home_is_busy() {
    let mut home = Fake::full();
    let mut app = opened(Section::Appearance, &mut home);
    home.calls.clear();
    let pick = |id: &str, key: &str| Happening::Chosen(id.into(), vec![key.into()]);
    let first = app.happened(&pick("theme", "light"));
    for what in [
        pick("accent", "red"),
        pick("accent", "green"),
        Happening::Slid("strength".into(), 30),
        Happening::Slid("strength".into(), 60),
    ] {
        assert!(app.happened(&what).is_empty(), "one at a time");
    }
    run(&mut app, &mut home, first);
    let now = app.home.is.as_ref().unwrap();
    assert_eq!(
        (
            &now.appearance.theme,
            &now.appearance.accent,
            now.background.strength
        ),
        (&"light".into(), &"green".into(), 60)
    );
    assert_eq!(home.changes().len(), 3, "each once: {:?}", home.changes());
    // Why one of them did not work is still said when the next one did.
    home.refuses.push((
        "dock_auto_hide",
        No::new("denied", "Keep the Dock visible."),
    ));
    let first = app.happened(&Happening::Toggled("dock".into(), true));
    app.happened(&Happening::Toggled("sounds".into(), true));
    run(&mut app, &mut home, first);
    let now = &app.home.is.as_ref().unwrap().appearance;
    assert!(now.sounds && !now.dock_auto_hide);
    assert_eq!(app.said.as_ref().unwrap().text, "Keep the Dock visible.");
    // Unless it is what the person changed again.
    let first = app.happened(&Happening::Toggled("dock".into(), true));
    app.happened(&Happening::Toggled("dock".into(), false));
    let refused = Err(No::new("denied", "Keep the Dock visible."));
    let next = app.answered(&first[0].then, refused);
    assert!(app.said.is_none(), "{:?}", app.said);
    run(&mut app, &mut home, next);
}

/// What waited may turn out to change nothing: a colour that is none, the channel
/// that is there already. What the person did after it is not held up by that.
#[test]
fn what_changes_nothing_holds_up_nothing_that_waits_behind_it() {
    let mut home = Fake::full();
    let mut app = opened(Section::Appearance, &mut home);
    home.calls.clear();
    let pick = |id: &str, key: &str| Happening::Chosen(id.into(), vec![key.into()]);
    let first = app.happened(&pick("theme", "light"));
    for what in [
        Happening::Typed("accent.custom".into(), "blue".into()),
        pick("channel", "stable"),
        Happening::Toggled("sounds".into(), true),
        Happening::Toggled("dock".into(), true),
    ] {
        assert!(app.happened(&what).is_empty(), "one at a time");
    }
    let next = app.answered(&first[0].then, Ok(json!({})));
    assert!(format!("{next:?}").contains("sounds"), "at once: {next:?}");
    run(&mut app, &mut home, next);
    let now = &app.home.is.as_ref().unwrap().appearance;
    assert!(now.sounds && now.dock_auto_hide);
    assert_eq!(home.changes().len(), 2, "each once: {:?}", home.changes());
    // The colour that is none stays, and why it is none.
    assert_eq!(app.colour_typed, "blue");
    assert!(!app.colour_problem.is_empty());
}

/// Somebody who takes another view before Home has changed to the first one gets
/// the one that they chose last.
#[test]
fn the_view_that_was_chosen_last_is_the_one_that_comes() {
    let mut home = Fake::full();
    let mut app = opened(Section::View, &mut home);
    app.answered(&Then::Views, Ok(views_at("home-desk")));
    // Program makes the calls one at a time. Even three presses before
    // the first answer each have their own call.
    for id in ["home-cli", "home-cli", "home-desk"] {
        let sent = app.happened(&takes(id));
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].then, Then::ViewSet);
        assert_eq!(sent[0].call, view_call(id));
    }
    let refused = Err(No::new("failed", "Home cannot show this view."));
    for answer in [refused, Ok(views_at("home-desk"))] {
        assert!(app.answered(&Then::ViewSet, answer).is_empty());
        assert!(app.said.is_none(), "{:?}", app.said);
        assert_eq!(marked(&app), NO_VIEW);
        assert!(find(&checked(&app), "views.busy").is_some());
    }
    let last = app.answered(&Then::ViewSet, Ok(views_at("home-desk")));
    assert!(last.is_empty());
    assert_eq!(marked(&app), ["home-desk"]);
    assert!(find(&checked(&app), "views.busy").is_none());
    for _ in 0..2 {
        let sent = app.happened(&takes("home-desk"));
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].call, view_call("home-desk"));
        assert_eq!(marked(&app), NO_VIEW);
    }
    for _ in 0..2 {
        let more = app.answered(&Then::ViewSet, Ok(views_at("home-desk")));
        assert!(more.is_empty());
    }
    assert_eq!(marked(&app), ["home-desk"]);
}

/// More rows of the list are on their way while the question stands there. The
/// yes counts, and so does a switch that was pressed in that moment.
#[test]
fn a_yes_counts_while_the_list_is_on_its_way() {
    let mut home = Fake::full();
    let mut list = home.answer(&Call::Sharing {
        change: false,
        params: json!({}),
    });
    list.as_mut().unwrap()["total"] = json!(3 * PAGE);
    home.set("list", list.unwrap());
    let mut app = opened(Section::Sharing, &mut home);
    does(
        &mut app,
        &mut home,
        Happening::Toggled("mine.1".into(), true),
    );
    let (_, looks) = app.rows("people", 2 * PAGE, 5);
    assert_eq!(looks.len(), 1, "a page that is not here");
    let shares = app.happened(&Happening::Confirmed("question".into()));
    assert_eq!(shares.len(), 1, "the yes is lost");
    // A second press while Home shares it is not another change.
    let other = Happening::Toggled("mine.0".into(), true);
    assert!(app.happened(&other).is_empty(), "one at a time");
    home.calls.clear();
    run(&mut app, &mut home, looks);
    assert!(app.sharing.busy, "Home still shares it");
    run(&mut app, &mut home, shares);
    assert!(!app.sharing.busy);
    let said = app.said.as_ref().unwrap();
    assert!(said.good && said.text.contains("Mine"), "{said:?}");
    // The switch asks no question, and goes while rows are on their way too.
    let (_, looks) = app.rows("people", 2 * PAGE, 5);
    assert_eq!(app.happened(&other).len(), 1, "the press is lost");
    run(&mut app, &mut home, looks);
}

/// A person reads "Your contacts can now ask for it" beside the switch. Both
/// change in one picture, before Home is asked for the whole list again, and
/// stay when that look fails. A refused change changes neither.
#[test]
fn a_switch_and_the_words_about_it_change_together() {
    let mut home = Fake::full();
    let mut app = opened(Section::Sharing, &mut home);
    let shared = |app: &System| app.sharing.is.as_ref().unwrap().mine[0].shared;
    assert!(!shared(&app));
    let no = || No::new("failed", "Not now.");
    let press = Happening::Toggled("mine.0".into(), true);
    let steps = app.happened(&press);
    app.answered(&steps[0].then, Err(no()));
    assert!(!shared(&app) && !app.said.as_ref().unwrap().good);
    let steps = app.happened(&press);
    let answer = home.answer(&steps[0].call);
    let looks = app.answered(&steps[0].then, answer);
    assert!(app.said.as_ref().unwrap().text.contains("can now ask for"));
    assert!(
        shared(&app),
        "the words and the switch say different things"
    );
    app.answered(&looks[0].then, Err(no()));
    assert!(shared(&app), "a look that failed took back what is known");
}

#[test]
fn a_change_elsewhere_is_shown_but_does_not_disturb() {
    let mut home = Fake::full();
    let mut app = opened(Section::Appearance, &mut home);
    let changed = Happening::ServiceChanged("settings".into());
    assert!(!app.happened(&changed).is_empty());
    // Not in the middle of a change, which its answer ends.
    let mut app = opened(Section::Appearance, &mut home);
    let steps = app.happened(&Happening::Toggled("sounds".into(), true));
    assert!(app.happened(&changed).is_empty());
    // A look that began before the change does not undo it on the screen.
    app.answered(&Then::Home, Ok(self::home()));
    assert!(app.home.is.as_ref().unwrap().appearance.sounds);
    run(&mut app, &mut home, steps);
    // Not under a question.
    let mut app = opened(Section::Models, &mut home);
    row_press(&mut app, &mut home, "shared", "s-1", "Stop sharing");
    assert!(app.happened(&changed).is_empty());
    assert!(seen(&mut app, &mut home).contains("People who use this model will lose access."));
}

fn views_at(active: &str) -> Json {
    json!({"active": active, "views": [
        {"id": "home-desk", "name": "Desktop", "can_open": true},
        {"id": "home-cli", "name": "Terminal", "can_open": true}]})
}

/// The view that is marked. Both choices stand there whatever happens, and can
/// be pressed.
fn marked(app: &System) -> Vec<String> {
    let screen = checked(app);
    let mut marked = Vec::new();
    for (id, name) in [("home-desk", "Desktop"), ("home-cli", "Terminal")] {
        let action = button(&screen, &format!("view.{id}")).unwrap();
        assert_eq!(action.label, name);
        assert!(action.enabled);
        if let Some(badge) = &action.badge {
            assert_eq!(badge.label, "Current");
            marked.push(id.to_string());
        }
    }
    marked
}

const NO_VIEW: [&str; 0] = [];

fn takes(view: &str) -> Happening {
    Happening::Pressed(format!("view.{view}"))
}

fn view_call(id: &str) -> Call {
    Call::System {
        change: true,
        params: json!({"view": {"id": id}}),
    }
}

#[test]
fn the_first_search_has_both_actions_even_if_home_does_not_answer() {
    use elastos_frame_rules::v3::Meant;
    for id in ["home-desk", "home-cli"] {
        let mut app = System::new("seed");
        let search = Happening::Typed("find".into(), "terminal".into());
        let reads = app.happened(&search);
        assert!(reads.iter().any(|step| step.then == Then::Views));
        assert_eq!(app.section, Section::View);
        let first = checked(&app);
        assert!(find(&first, "views.wait").is_some());
        assert_eq!(marked(&app), NO_VIEW);
        let mut meant = Meant::default();
        meant.renew(&[], &first, 1);
        let sent = app.happened(&takes(id));
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].call, view_call(id));
        app.answered(&Then::Views, Ok(views_at("home-desk")));
        assert!(!app.view_known);
        assert_eq!(marked(&app), NO_VIEW);
        app.answered(&Then::ViewSet, Ok(views_at("home-desk")));
        let now = checked(&app);
        meant.renew(&first, &now, 2);
        assert!(meant.fits(&now, &takes(id), 1));
        assert_eq!(marked(&app), ["home-desk"]);
    }
    let mut app = System::new("seed");
    app.go(Section::View);
    app.answered(&Then::Views, Err(No::odd()));
    assert!(find(&checked(&app), "views.wrong").is_some());
    assert_eq!(marked(&app), NO_VIEW);
    assert!(button(&checked(&app), "views.again").unwrap().enabled);
    let reads = app.happened(&Happening::Pressed("views.again".into()));
    assert!(reads.iter().any(|step| step.then == Then::Views));
    assert!(find(&checked(&app), "views.wait").is_some());
    assert_eq!(marked(&app), NO_VIEW);
    app.answered(&Then::Views, Ok(views_at("home-desk")));
    assert_eq!(marked(&app), ["home-desk"]);
    assert!(find(&checked(&app), "views.again").is_none());
}

#[test]
fn a_change_can_have_reached_home_even_when_its_answer_did_not() {
    let mut app = System::new("seed");
    app.go(Section::View);
    app.answered(&Then::Views, Ok(views_at("home-desk")));
    let sent = app.happened(&takes("home-cli"));
    let read = app.answered(&sent[0].then, Err(No::odd()));
    assert!(app.said.is_some());
    assert_eq!(marked(&app), NO_VIEW);
    assert!(find(&checked(&app), "views.wait").is_some());
    app.answered(&read[0].then, Ok(views_at("home-cli")));
    assert!(app.said.is_none());
    assert_eq!(marked(&app), NO_VIEW);
    assert!(find(&checked(&app), "views.busy").is_some());
    for broken in [json!({}), json!({"active": "other"}), json!({"active": 1})] {
        let sent = app.happened(&takes("home-desk"));
        app.answered(&sent[0].then, Ok(broken));
        assert!(!app.view_known);
        assert_eq!(marked(&app), NO_VIEW);
        assert!(button(&checked(&app), "views.again").unwrap().enabled);
    }
}

#[test]
fn only_the_requested_view_clears_the_error_even_from_another_section() {
    let mut app = System::new("seed");
    app.go(Section::View);
    app.answered(&Then::Views, Ok(views_at("home-desk")));
    let sent = app.happened(&takes("home-cli"));
    let read = app.answered(&sent[0].then, Err(No::odd()));
    app.answered(&read[0].then, Ok(views_at("home-desk")));
    assert!(app.said.is_some());
    app.answered(&Then::Views, Ok(views_at("home-cli")));
    assert!(app.said.is_none());

    let sent = app.happened(&takes("home-desk"));
    app.go(Section::Appearance);
    let read = app.answered(&sent[0].then, Err(No::odd()));
    assert!(app.said.is_none());
    let why = "Too large.".to_string();
    app.happened(&Happening::FilesRefused("picture".into(), why.clone()));
    app.answered(&read[0].then, Ok(views_at("home-gui")));
    assert_eq!(app.said.as_ref().unwrap().text, why);
    app.go(Section::View);
    assert!(app.said.is_none());
}

#[test]
fn a_failed_switch_waits_for_a_good_read_before_restoring_any_mark() {
    for before in ["home-cli", "home-desk"] {
        let mut app = System::new("seed");
        app.go(Section::View);
        app.answered(&Then::Views, Ok(views_at(before)));
        let sent = app.happened(&takes("home-cli"));
        assert!(!app.view_known);
        let timeout = Err(No::new("timeout", "Home gave no answer."));
        let read = app.answered(&sent[0].then, timeout.clone());
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].then, Then::Views);
        assert_eq!(marked(&app), NO_VIEW);
        assert!(find(&checked(&app), "views.busy").is_none());
        assert!(find(&checked(&app), "views.wait").is_some());
        app.answered(&read[0].then, timeout);
        assert!(app.said.is_some());
        assert_eq!(marked(&app), NO_VIEW);
        assert!(button(&checked(&app), "views.again").unwrap().enabled);
        let again = app.happened(&takes("home-desk"));
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].call, view_call("home-desk"));
        app.answered(&again[0].then, Ok(views_at("home-desk")));
        assert_eq!(marked(&app), ["home-desk"]);
        assert!(find(&checked(&app), "views.again").is_none());
    }
}

/// Terminal takes the place of the desktop, and its windows get no farewell. The
/// desktop that comes back shows the same run, which asks what is so now.
#[test]
fn a_window_that_comes_back_shows_what_home_has_now() {
    let mut home = Fake::full();
    home.set("views", views_at("home-desk"));
    let mut app = opened(Section::View, &mut home);
    let wide = Happening::WindowShown(WindowWidth::Wide);
    assert!(app.happened(&wide).is_empty(), "it has just asked");
    assert_eq!(marked(&app), ["home-desk"]);
    let steps = app.happened(&takes("home-cli"));
    home.set("views", views_at("home-cli"));
    run(&mut app, &mut home, steps);
    assert!(find(&checked(&app), "views.busy").is_some());
    let narrow = Happening::WindowShown(WindowWidth::Compact);
    // The desktop came back in another width. Home is asked, and until it
    // answers nothing stands there as the view of now.
    let steps = app.happened(&narrow);
    assert!(steps.iter().any(|step| step.then == Then::Views));
    assert_eq!(marked(&app), NO_VIEW);
    assert!(find(&checked(&app), "views.wait").is_some());
    home.set("views", views_at("home-desk"));
    run(&mut app, &mut home, steps);
    assert_eq!(marked(&app), ["home-desk"]);
    assert!(find(&checked(&app), "views.wait").is_none());
    does(&mut app, &mut home, Happening::WindowHidden);
    does(&mut app, &mut home, wide);
    assert_eq!(marked(&app), ["home-desk"]);
    let steps = app.go(Section::Accounts);
    run(&mut app, &mut home, steps);
    let narrow = Happening::WindowShown(WindowWidth::Compact);
    assert!(app.happened(&narrow).is_empty(), "only its width changed");
}

/// Only the Desktop shows this window. Where Terminal is the view, the page is
/// about to change, or its picture is of before: a page that comes back draws
/// that picture first. So "Terminal" is never marked here, and can be pressed.
#[test]
fn terminal_is_not_marked_in_a_window_of_the_desktop() {
    let mut home = Fake::full();
    let mut app = opened(Section::View, &mut home);
    app.answered(&Then::Views, Ok(views_at("home-desk")));
    let set = app.happened(&takes("home-cli"));
    assert_eq!(marked(&app), NO_VIEW, "nobody knows it yet");
    assert!(find(&checked(&app), "views.busy").is_some());
    app.answered(&set[0].then, Ok(views_at("home-cli")));
    assert_eq!(marked(&app), NO_VIEW);
    assert!(find(&checked(&app), "views.busy").is_some());
    app.answered(&Then::Views, Ok(views_at("home-cli")));
    assert_eq!(marked(&app), NO_VIEW);
    // The page did not change. The same press goes to Home once more.
    let again = app.happened(&takes("home-cli"));
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].then, Then::ViewSet);
}

/// The mark waits for Home's word. The choices never do: whatever happens just
/// before it, a press on one of them means the same and goes to Home.
#[test]
fn a_press_on_a_view_always_counts() {
    use elastos_frame_rules::v3::Meant;
    type Way<'a> = &'a dyn Fn(&mut System) -> Vec<Step>;
    let wide = || Happening::WindowShown(WindowWidth::Wide);
    let section = || Happening::RowsChosen("sections".into(), vec![Section::View.key().into()]);
    let list_in_front = |app: &mut System| {
        app.happened(&Happening::WindowShown(WindowWidth::Compact));
        app.happened(&Happening::Left("main".into()));
    };
    let ways: [(&str, Way); 11] = [
        ("the same width again", &|app| app.happened(&wide())),
        ("settings may have changed", &|app| {
            app.happened(&Happening::ServiceChanged("settings".into()))
        }),
        ("settings changed during a save", &|app| {
            app.picture_busy = true;
            let steps = app.happened(&Happening::ServiceChanged("settings".into()));
            app.picture_busy = false;
            steps
        }),
        ("its name was pressed again", &|app| {
            app.happened(&section())
        }),
        ("another page put the window away", &|app| {
            app.happened(&Happening::WindowHidden);
            app.happened(&wide())
        }),
        ("another width", &|app| {
            app.happened(&Happening::WindowShown(WindowWidth::Compact))
        }),
        ("the list of a phone, then a wide window", &|app| {
            list_in_front(app);
            app.happened(&wide());
            app.happened(&section())
        }),
        ("the person looked for it in another section", &|app| {
            app.go(Section::Accounts);
            app.happened(&Happening::Typed("find".into(), "terminal".into()));
            app.happened(&section())
        }),
        ("another setting is still being saved", &|app| {
            app.picture_busy = true;
            app.happened(&Happening::WindowHidden);
            let steps = app.happened(&wide());
            app.picture_busy = false;
            steps
        }),
        ("from another section", &|app| {
            app.go(Section::Accounts);
            app.happened(&section())
        }),
        ("opened by a word of Home", &|app| {
            app.opened_with(br#"{"settings": "shell"}"#)
        }),
    ];
    let gone = || Err(No::new("timeout", "Home gave no answer."));
    for before in ["home-desk", "home-cli"] {
        for (what, way) in &ways {
            for answered in [None, Some(Ok(views_at("home-desk"))), Some(gone())] {
                let mut home = Fake::full();
                let mut app = opened(Section::View, &mut home);
                app.happened(&wide());
                app.answered(&Then::Views, Ok(views_at(before)));
                let (seen, mut meant) = (checked(&app), Meant::default());
                meant.renew(&[], &seen, 1);
                let steps = way(&mut app);
                assert!(steps.iter().any(|it| it.then == Then::Views), "{what}");
                assert_eq!(marked(&app), NO_VIEW, "{what}: that was before");
                let answers = answered.is_some();
                let failed = answered.as_ref().is_some_and(Result::is_err);
                if let Some(answer) = answered {
                    app.answered(&Then::Views, answer);
                }
                match answers && !failed {
                    true => assert_eq!(marked(&app), ["home-desk"], "{what}"),
                    false => assert_eq!(marked(&app), NO_VIEW, "{what}: nobody knows it"),
                }
                let now = checked(&app);
                assert_eq!(find(&now, "views.wait").is_some(), !answers, "{what}");
                assert_eq!(find(&now, "views.old").is_some(), failed, "{what}");
                meant.renew(&seen, &now, 2);
                for view in ["home-cli", "home-desk"] {
                    assert!(
                        meant.fits(&now, &takes(view), 1),
                        "{what}: the press is lost"
                    );
                }
                let sent = app.happened(&takes("home-cli"));
                assert_eq!(sent.len(), 1, "{what}");
                assert_eq!(sent[0].then, Then::ViewSet, "{what}");
                assert!(format!("{sent:?}").contains("home-cli"), "{what}: {sent:?}");
                // The way back counts too, before the first one is done.
                let back = app.happened(&takes("home-desk"));
                assert_eq!(back.len(), 1, "{what}");
                assert_eq!(back[0].call, view_call("home-desk"));
                let more = app.answered(&sent[0].then, Ok(views_at("home-cli")));
                assert!(more.is_empty());
                assert_eq!(marked(&app), NO_VIEW);
                app.answered(&Then::ViewSet, Ok(views_at("home-desk")));
                assert_eq!(marked(&app), ["home-desk"], "{what}");
                // A look that the app takes by itself leaves the mark alone.
                assert!(!app.wakes().is_empty());
                assert_eq!(marked(&app), ["home-desk"], "{what}");
            }
        }
    }
}

/// Where Home gave no answer there is a way to ask again, and it works.
#[test]
fn every_try_again_asks_again() {
    let gone = |what| Fake::refusing(what, "timeout", "Home gave no answer in time. Try again.");
    for (section, what) in [
        (Section::Accounts, "\"home\""),
        (Section::View, "\"views\""),
        (Section::Models, "\"models\""),
        (Section::Agents, "\"agents\""),
        (Section::Device, "\"chains\""),
        (Section::Sharing, "Sharing {"),
        (Section::Details, "\"parts\""),
    ] {
        let mut home = gone(what);
        let mut app = opened(section, &mut home);
        home.refuses.clear();
        let label = match section {
            Section::Details => "Look again",
            _ => "Try again",
        };
        press(&mut app, &mut home, label);
        let words = seen(&mut app, &mut home);
        assert!(
            !words.contains("Home gave no answer"),
            "{section:?}: {words}"
        );
        assert!(!words.contains("One moment…"), "{section:?}: {words}");
    }
    let mut home = gone("\"part\"");
    let mut app = opened(Section::Details, &mut home);
    let part = || Happening::RowOpened("parts".into(), "provider:did".into());
    does(&mut app, &mut home, part());
    home.refuses.clear();
    press(&mut app, &mut home, "Try again");
    assert!(app.parts.detail.is.is_some());
    home.refuses.push((
        "\"plan\"",
        No::new("timeout", "Home gave no answer in time."),
    ));
    let operation = || Happening::Chosen("operation".into(), vec!["get".into()]);
    does(&mut app, &mut home, operation());
    home.refuses.clear();
    press(&mut app, &mut home, "Try again");
    assert!(app.parts.plan.is.is_some());
}

#[test]
fn an_approval_is_asked_after_the_preview_and_for_that_operation() {
    let mut home = Fake::full();
    let mut app = opened(Section::Details, &mut home);
    does(
        &mut app,
        &mut home,
        Happening::RowOpened("parts".into(), "provider:did".into()),
    );
    assert!(!seen(&mut app, &mut home).contains("Request approval"));
    let steps = app.happened(&Happening::Chosen(
        "operation".into(),
        vec!["sign_text".into()],
    ));
    // The answer for an operation that is no longer chosen is not shown.
    app.happened(&Happening::Chosen("operation".into(), vec!["get".into()]));
    app.answered(&steps[0].then, Ok(json!({"log": ["old"]})));
    assert!(app.parts.plan.is.is_none());
    does(
        &mut app,
        &mut home,
        Happening::Chosen("operation".into(), vec!["get".into()]),
    );
    press(&mut app, &mut home, "Request approval");
    let expected = json!({"ask_approval": {"id": "provider:did", "operation": "get"}});
    let expected = Call::System {
        change: true,
        params: expected,
    };
    assert_eq!(home.changes(), [&expected]);
    assert!(seen(&mut app, &mut home).contains("Sent to Inbox for approval."));
    // The answer comes when another operation is in front. That one was not asked.
    let ask = app.happened(&Happening::Chosen(
        "operation".into(),
        vec!["sign_text".into()],
    ));
    run(&mut app, &mut home, ask);
    let steps = app.happened(&Happening::Pressed("approval".into()));
    does(
        &mut app,
        &mut home,
        Happening::Chosen("operation".into(), vec!["get".into()]),
    );
    run(&mut app, &mut home, steps);
    assert!(!app.parts.asked, "nobody asked for this one now");
    let words = seen(&mut app, &mut home);
    assert!(
        words.contains("Sent to Inbox for approval: sign_text of provider:did."),
        "{words}"
    );
}

#[test]
fn words_of_others_stay_words_and_fit() {
    let long = "Ä name\u{7}\n<b>that</b> ".repeat(400);
    let mut home = Fake::full();
    let mut answer = self::home();
    answer["you"]["name"] = json!(long);
    answer["community"]["detail"] = json!(long);
    answer["update"]["changes"] = json!(vec![long.clone(); 32]);
    answer["update"]["publisher"] = json!(long);
    home.set("home", answer);
    home.set(
        "models",
        json!({"here": [{"name": long}], "hosted": [{"id": "h", "name": long,
        "by": long, "model": long, "answers": true}], "shared": [{"id": "s", "name": long,
        "can_stop": true}], "web": {"on": true, "hosts": vec![long.clone(); 64]}}),
    );
    home.set(
        "agents",
        json!({"state": "on", "apps": ["a"], "agents": [{"id": "x", "name": long}],
        "unknown": [{"step": long, "end": long}]}),
    );
    home.set(
        "part",
        json!({"id": long, "name": long, "state": long, "needs": vec![long.clone(); 90],
        "allows": vec![json!({"name": long, "actions": [long]}); 150], "operations": ["a"],
        "content": long}),
    );
    for section in Section::ALL {
        let mut app = opened(section, &mut home);
        seen(&mut app, &mut home);
    }
    let mut app = opened(Section::Details, &mut home);
    does(
        &mut app,
        &mut home,
        Happening::RowOpened("parts".into(), "x".into()),
    );
    seen(&mut app, &mut home);
}

#[test]
fn release_notes_lose_their_marks_and_keep_their_words() {
    for (note, heading, text) in [
        ("## What is new", true, "What is new"),
        (
            "- **Faster** `start` of [Library](https://a.b/(c)) now",
            false,
            "Faster start of Library now",
        ),
        ("* _slanted_ and *so*", false, "slanted and so"),
        (
            "a * b * c, snake_case_name",
            false,
            "a * b * c, snake_case_name",
        ),
        ("[not a link] and (this)", false, "[not a link] and (this)"),
        ("#no-heading", false, "#no-heading"),
        ("[open](never", false, "[open](never"),
    ] {
        assert_eq!(note_line(note), Some((heading, text.to_string())), "{note}");
    }
    for nothing in ["", "   ", "#", "- ", "**"] {
        assert_eq!(note_line(nothing), None, "{nothing:?}");
    }
}

#[test]
fn numbers_are_written_as_people_write_them() {
    assert_eq!(size(999), "999 bytes");
    assert_eq!(size(1_500), "1.5 KB");
    assert_eq!(size(4_100_000_000), "4.1 GB");
    assert_eq!(size(41_000_000_000), "41 GB");
    assert_eq!(count(7), "7");
    assert_eq!(count(1_234_567), "1,234,567");
}

#[test]
fn an_odd_answer_is_said_and_shows_nothing_wrong() {
    for bytes in ["", "null", "{\"status\": \"new\"}", "[1]", "{\"data\": {}}"] {
        assert_eq!(
            crate::data::answer(bytes.as_bytes()),
            Err(No::odd()),
            "{bytes}"
        );
    }
    let no = crate::data::answer(br#"{"status":"error","code":"x","message":"Said."}"#);
    assert_eq!(no, Err(No::new("x", "Said.")));
    let mut app = System::new("seed");
    app.start();
    app.answered(&Then::Home, Ok(json!({"you": 7})));
    assert!(app.home.is.is_none());
    let words = format!("{:?}", checked(&app));
    assert!(
        words.contains("Home gave an answer that System cannot read."),
        "{words}"
    );
    assert!(words.contains("Try again"));
}

/// `scripts/system-app-smoke.mjs` draws these screens in a browser. After a
/// change ELASTOS_SYSTEM_SCREENS=print says what belongs into the file.
#[test]
fn the_browser_draws_the_screens_of_today() {
    let mut shown = serde_json::Map::new();
    let mut keep = |name: String, app: &mut System, home: &mut Fake| {
        let elements = checked(app);
        let mut lists = serde_json::Map::new();
        for element in &elements {
            if let Body::Rows(list) = &element.body {
                let rows = wants(app, home, &element.id, (list.version, 0, 50));
                lists.insert(element.id.clone(), json!(rows));
            }
        }
        shown.insert(name, json!({"elements": elements, "rows": lists}));
    };
    for section in Section::ALL {
        for (state, mut home) in [
            ("", Fake::full()),
            (" empty", Fake::empty()),
            (
                " refused",
                Fake::refusing(" {", "failed", "Home could not do this. Try again."),
            ),
        ] {
            let mut app = opened(section, &mut home);
            keep(format!("{}{state}", section.name()), &mut app, &mut home);
        }
    }
    let mut home = Fake::full();
    let mut app = opened(Section::Accounts, &mut home);
    app.go(Section::View);
    keep("Home view waiting".into(), &mut app, &mut home);
    app.happened(&takes("home-cli"));
    keep("Home view switching".into(), &mut app, &mut home);

    let mut home = Fake::full();
    let mut app = System::new("seed");
    let steps = app.start();
    run(&mut app, &mut home, steps);
    keep("The start".into(), &mut app, &mut home);
    let mut app = opened(Section::Sharing, &mut home);
    does(
        &mut app,
        &mut home,
        Happening::Toggled("mine.1".into(), true),
    );
    keep("A question".into(), &mut app, &mut home);
    let mut app = opened(Section::Details, &mut home);
    let open = Happening::RowOpened("parts".into(), "provider:did".into());
    does(&mut app, &mut home, open);
    keep("One part".into(), &mut app, &mut home);
    let mut app = opened(Section::Accounts, &mut home);
    typed(&mut app, &mut home, "quiet sounds");
    keep("A search".into(), &mut app, &mut home);
    let mut home = home_with(json!({"kit": {"state": "unfinished", "lost": true,
        "records": {"what": "missing", "many": 2}, "left": {"kits": 2, "open": 1}},
        "connection": {"now": "none", "problem": "The module did not start.", "restart": true,
            "next": {"name": "Fast", "maker": "z6MkexampleOfAMaker"}},
        "you": {"people": [{"name": "Maya", "me": true, "admin": true, "passkeys": 2,
            "used": 1_700_000_000}, {"name": "Noor", "passkeys": 1}]},
        "update": {"can_start": false, "message": "Home could not look for updates now."}}));
    for section in [
        Section::Accounts,
        Section::Backup,
        Section::Device,
        Section::Updates,
    ] {
        let mut app = opened(section, &mut home);
        keep(format!("{} needs you", section.name()), &mut app, &mut home);
    }
    let key = "agent:v2:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    home.set(
        "agents",
        json!({"state": "on", "apps": ["agent-host"], "stopping": true,
            "unknown": [{"step": "step-9", "end": "lost"}],
            "agents": [{"id": key, "name": "Helper", "on": true, "running": true,
                "goes_on": true, "plan": "Step 2 of 5: reads two files in your Documents"}]}),
    );
    let mut app = opened(Section::Agents, &mut home);
    row_press(&mut app, &mut home, "agents", key, "Stop");
    keep("Agents at work".into(), &mut app, &mut home);

    let now = Json::Object(shown);
    if std::env::var("ELASTOS_SYSTEM_SCREENS").as_deref() == Ok("print") {
        println!("SCREENS {now}");
        return;
    }
    let file = include_str!("../../../scripts/lib/system-app-screens.json");
    let file: Json = serde_json::from_str(file).unwrap();
    for (name, screen) in now.as_object().unwrap() {
        let same = file.get(name) == Some(screen);
        assert!(same, "{name} is drawn as it was; write the file anew");
    }
    let count = |all: &Json| all.as_object().unwrap().len();
    assert_eq!(count(&file), count(&now));
}

fn typed(app: &mut System, home: &mut Fake, text: &str) {
    does(app, home, Happening::Typed("find".into(), text.into()));
}

/// Home with these fields in place of the usual ones.
fn home_with(fields: Json) -> Fake {
    let mut answer = home();
    for (name, value) in fields.as_object().unwrap() {
        match (value.as_object(), answer[name].is_object()) {
            (Some(inner), true) => {
                for (field, value) in inner {
                    answer[name][field] = value.clone();
                }
            }
            _ => answer[name] = value.clone(),
        }
    }
    let mut fake = Fake::full();
    fake.set("home", answer);
    fake
}

fn button<'a>(screen: &'a [Element], id: &str) -> Option<&'a Button> {
    match find(screen, id) {
        Some(Body::Button(button)) => Some(button),
        _ => None,
    }
}

#[test]
fn whoever_can_sign_in_stands_in_accounts() {
    let people = json!([
        {"name": "Maya", "me": true, "admin": true, "passkeys": 2, "used": 1_700_000_000},
        {"name": "", "admin": false, "passkeys": 1}]);
    let mut home = home_with(json!({"you": {"accounts": 2, "people": people}}));
    let mut app = opened(Section::Accounts, &mut home);
    let words = seen(&mut app, &mut home);
    for said in [
        "2 accounts can sign in to this Home.",
        "Admin · 2 passkeys",
        "Guest · 1 passkey",
        "You",
        "1700000000000",
    ] {
        assert!(words.contains(said), "{said} in {words}");
    }
    // A list that could not be read is not an empty one, and a guest sees none.
    for you in [
        json!({"passkeys": null, "accounts": null}),
        json!({"role": "guest"}),
    ] {
        let mut home = home_with(json!({ "you": you }));
        let mut app = opened(Section::Accounts, &mut home);
        assert!(!seen(&mut app, &mut home).contains("No accounts yet"));
    }
}

/// While one place is on its way to Home the person goes on. Home gets the
/// last one, and nothing on the screen jumps back.
#[test]
fn a_slider_ends_where_the_person_let_go() {
    let shows = |app: &System, id: &str| match find(&checked(app), id) {
        Some(Body::Slider(slider)) => (slider.value, slider.enabled),
        other => panic!("{id}: {other:?}"),
    };
    let slid = |to: i64| Happening::Slid("strength".into(), to);
    let mut home = Fake::full();
    let mut app = opened(Section::Appearance, &mut home);
    home.calls.clear();
    let first = app.happened(&slid(50));
    assert!(app.happened(&slid(30)).is_empty(), "one at a time");
    assert!(app.happened(&slid(20)).is_empty());
    assert_eq!(
        shows(&app, "strength"),
        (20, true),
        "it can still be pulled"
    );
    run(&mut app, &mut home, first);
    let sent: Vec<_> = home
        .changes()
        .iter()
        .map(|call| format!("{call:?}"))
        .collect();
    assert_eq!(sent.len(), 2, "the first and the last: {sent:?}");
    assert!(sent[1].contains("Number(20)"), "{sent:?}");
    assert_eq!(shows(&app, "strength"), (20, true));
    // Home takes the first place and refuses the last one.
    let first = app.happened(&slid(60));
    app.happened(&slid(70));
    let more = app.answered(
        &first[0].then,
        Ok(json!({"contrast": true, "strength": 60, "picture": true, "name": "background:7"})),
    );
    // Home takes so many calls a minute, so the app rests in between.
    assert!(matches!(more[0].call, Call::Wait(300)), "{more:?}");
    assert_eq!(more.len(), 2);
    app.answered(&more[1].then, Err(No::new("failed", "Not now.")));
    assert_eq!(shows(&app, "strength"), (60, true), "what Home has");
    assert_eq!(app.said.as_ref().unwrap().text, "Not now.");
}

#[test]
fn a_colour_can_be_pulled_and_keeps_its_hue_in_grey() {
    use crate::app::{colour_of, tint_of};
    for colour in [
        "#4f7fff", "#ff0000", "#00ff7a", "#808080", "#000000", "#ffffff",
    ] {
        let near = colour_of(tint_of(colour));
        for at in [1, 3, 5] {
            let part = |colour: &str| i32::from_str_radix(&colour[at..at + 2], 16).unwrap();
            assert!((part(&near) - part(colour)).abs() < 5, "{colour} is {near}");
        }
    }
    let mut home = Fake::full();
    let mut app = opened(Section::Appearance, &mut home);
    let hue = app.tint()[0];
    home.calls.clear();
    does(
        &mut app,
        &mut home,
        Happening::Slid("tint.strong".into(), 0),
    );
    assert_eq!(app.tint(), [hue, 0, 100], "grey, and its hue is not lost");
    does(
        &mut app,
        &mut home,
        Happening::Slid("tint.strong".into(), 100),
    );
    let params = |call: &Call| match call {
        Call::Settings { params, .. } => params["accent_custom"].as_str().unwrap().to_string(),
        other => panic!("{other:?}"),
    };
    let sent: Vec<_> = home.changes().into_iter().map(params).collect();
    assert_eq!(sent, ["#ffffff", &colour_of([hue, 100, 100])]);
}

/// Somebody who made a change and looks at something else reads its end where
/// they made it, and not on a page that has nothing to do with it.
#[test]
fn a_late_answer_stands_where_the_change_was_made() {
    let mut home = Fake::refusing("\"theme\"", "failed", "Home could not do this.");
    let mut app = opened(Section::Appearance, &mut home);
    let steps = app.happened(&Happening::Chosen("theme".into(), vec!["light".into()]));
    let looks = app.go(Section::Updates);
    run(&mut app, &mut home, steps);
    run(&mut app, &mut home, looks);
    assert!(app.said.is_none(), "not here");
    let looks = app.go(Section::Appearance);
    assert_eq!(app.said.as_ref().unwrap().text, "Home could not do this.");
    run(&mut app, &mut home, looks);
    assert!(seen(&mut app, &mut home).contains("Home could not do this."));
    // Once read, it is not said again.
    app.go(Section::Updates);
    app.go(Section::Appearance);
    assert!(app.said.is_none());
}

#[test]
fn a_yes_belongs_to_what_the_question_named() {
    let mut home = Fake::full();
    let mut app = opened(Section::Sharing, &mut home);
    does(
        &mut app,
        &mut home,
        Happening::Toggled("mine.1".into(), true),
    );
    // Another list comes while the question stands there.
    let mut list = home
        .answers
        .iter()
        .find(|(name, _)| *name == "list")
        .unwrap()
        .1
        .clone();
    list["mine"].as_array_mut().unwrap().remove(0);
    let version = app.contacts.version;
    app.answered(&Then::Sharing(0, version), Ok(list));
    assert!(seen(&mut app, &mut home).contains("Share Mine?"));
    does(&mut app, &mut home, Happening::Confirmed("question".into()));
    let Call::Sharing { params, .. } = home.changes().last().unwrap() else {
        panic!("not shared")
    };
    assert_eq!(params["offer_id"], "local:hosted");
}

/// An import that is not finished is never called a first Profile or a kit that
/// is in order. A new Profile would make the person a stranger to their contacts.
#[test]
fn an_unfinished_recovery_is_not_a_new_beginning() {
    for (kit, says, never) in [
        (
            json!({"state": "unfinished"}),
            "Import the same Recovery Kit again",
            "Create Profile",
        ),
        (
            json!({"state": "unfinished", "lost": true}),
            "Your Profile did not come back either.",
            "Create Profile",
        ),
        (
            json!({"state": "lost", "lost": true}),
            "your contacts do not know that it is you",
            "Create Profile",
        ),
        (
            json!({"state": "setup"}),
            "If you have a Recovery Kit, import it",
            "Your kit holds everything",
        ),
        (
            json!({"state": "incomplete"}),
            "without a part that Home could not read",
            "Your kit holds everything",
        ),
    ] {
        let mut home = home_with(json!({ "kit": null }));
        let mut answer = self::home();
        answer["kit"] = kit.clone();
        home.set("home", answer);
        for section in [Section::Backup, Section::Security] {
            let mut app = opened(section, &mut home);
            let words = seen(&mut app, &mut home);
            assert!(words.contains(says), "{kit}: {words}");
            assert!(!words.contains(never), "{kit}: {words}");
        }
        let app = opened(Section::Accounts, &mut home);
        let rows = app.local_rows("sections").unwrap();
        let row = rows.iter().find(|row| row.key == "backup").unwrap();
        assert_eq!(row.badges.len(), 1, "{kit}");
    }
}

#[test]
fn what_a_kit_lacks_and_where_one_lies_is_said() {
    for (kit, says) in [
        (
            json!({"records": {"what": "missing", "many": 1}}),
            "Recovery records for 1 minted item are missing",
        ),
        (
            json!({"records": {"what": "gone", "many": 2}}),
            "for 2 minted items are unavailable",
        ),
        (
            json!({"records": {"what": "unknown", "many": 2}}),
            "cannot verify which creator",
        ),
        (
            json!({"records": {"what": "unread"}}),
            "could not check the recovery records",
        ),
        (
            json!({"left": {"kits": 1, "open": 1}}),
            "still on the computer that runs Home. It has no password.",
        ),
        (
            json!({"left": {"kits": 3, "open": 1}}),
            "3 saved Recovery Kits are still",
        ),
        (
            json!({"attention": {"unencrypted": true}, "keyed": true}),
            "until they are, Home will not start again",
        ),
        (
            json!({"attention": {"unfinished": true}}),
            "It finishes that when it starts",
        ),
    ] {
        let mut home = home_with(json!({ "kit": kit }));
        let mut app = opened(Section::Backup, &mut home);
        let words = seen(&mut app, &mut home);
        assert!(words.contains(says), "{says} in {words}");
    }
    let mut home = home_with(json!({"kit": {"left": {"kits": 0, "open": 0}}}));
    let mut app = opened(Section::Backup, &mut home);
    assert!(!seen(&mut app, &mut home).contains("still on the computer"));
}

#[test]
fn an_update_is_offered_only_when_home_can_start_it() {
    let update = |fields: Json| home_with(json!({ "update": fields }));
    let shown = |mut home: Fake| {
        let mut app = opened(Section::Updates, &mut home);
        (seen(&mut app, &mut home), checked(&app))
    };
    let (words, screen) = shown(update(
        json!({"can_start": false, "message": "Look again later."}),
    ));
    assert!(
        words.contains("Look again later.") && !words.contains("Update Home"),
        "{words}"
    );
    assert_eq!(
        button(&screen, "open.update").unwrap().label,
        "Open updates"
    );
    let (words, _) = shown(update(json!({"can_start": true})));
    assert!(words.contains("Update Home"));
    // How the last one ended is no news about another one.
    let ended = json!({"can_start": true, "phase": "failed", "said": "It did not start."});
    assert!(shown(update(ended.clone())).0.contains("It did not start."));
    let mut other = ended;
    other["is_other"] = json!(true);
    let (words, _) = shown(update(other));
    assert!(
        !words.contains("It did not start.") && words.contains("gets the update"),
        "{words}"
    );
    // One that worked is over: what Home finds now is the news.
    let (words, _) = shown(update(json!({"available": false, "phase": "updated",
        "said": "Home is up to date.", "message": "Checking for updates…"})));
    assert!(words.contains("Checking for updates…"), "{words}");
    // Nobody is told that a Home has no updates because they may not see them.
    let mut home = home_with(json!({"you": {"role": "guest"}, "update": {"configured": false}}));
    let mut app = opened(Section::Updates, &mut home);
    let words = seen(&mut app, &mut home);
    assert!(
        words.contains("Only an admin of this Home sees its updates"),
        "{words}"
    );
    assert!(!words.contains("has no update source"), "{words}");
}

#[test]
fn what_an_update_got_is_not_forgotten() {
    let running = |done: Json, of: Json| {
        home_with(
            json!({"update": {"running": true, "phase": "downloading", "to": "3.2.0",
            "done": done, "of": of}}),
        )
    };
    let mut home = running(json!(90_000_000), json!(200_000_000));
    let mut app = opened(Section::Updates, &mut home);
    for (done, of, says) in [
        (json!(null), json!(200_000_000), "90 MB of 200 MB"),
        (json!(80_000_000), json!(200_000_000), "90 MB of 200 MB"),
        (json!(120_000_000), json!(null), "120 MB so far."),
    ] {
        let mut home = running(done, of);
        let steps = app.look_again();
        run(&mut app, &mut home, steps);
        let words = seen(&mut app, &mut home);
        assert!(words.contains(says), "{says} in {words}");
    }
    // Another update begins at its own beginning.
    let mut home = running(json!(1_000_000), json!(200_000_000));
    let mut answer = home
        .answers
        .iter()
        .find(|(name, _)| *name == "home")
        .unwrap()
        .1
        .clone();
    answer["update"]["to"] = json!("3.3.0");
    home.set("home", answer);
    let steps = app.look_again();
    run(&mut app, &mut home, steps);
    assert!(seen(&mut app, &mut home).contains("1.0 MB of 200 MB"));
}

#[test]
fn a_home_of_another_channel_stays_with_it() {
    let mut home = home_with(json!({"source": {"channel": "test-7"}}));
    let mut app = opened(Section::Updates, &mut home);
    let screen = checked(&app);
    assert!(find(&screen, "channel").is_none(), "nothing to choose");
    assert!(seen(&mut app, &mut home).contains("test-7"));
    let mut app = opened(Section::Device, &mut home);
    assert!(seen(&mut app, &mut home).contains("not an official version"));
}

fn agents(rows: Json) -> Json {
    json!({"state": "on", "apps": ["agent-host"], "agents": rows})
}

#[test]
fn the_agent_form_shows_and_sends_helper_unless_another_app_is_chosen() {
    for chosen in [None, Some("agent-host")] {
        let mut home = Fake::full();
        home.set(
            "agents",
            json!({"state":"on", "apps":["agent-host", "helper"]}),
        );
        let mut app = opened(Section::Agents, &mut home);
        if let Some(app_name) = chosen {
            does(
                &mut app,
                &mut home,
                Happening::Chosen("agent.app".into(), vec![app_name.into()]),
            );
        }
        let app_name = chosen.unwrap_or("helper");
        match find(&checked(&app), "agent.app") {
            Some(Body::Choice(choice)) => assert_eq!(choice.chosen, [app_name]),
            other => panic!("{other:?}"),
        }
        let name = FormValue {
            id: "agent.name".into(),
            value: Value::Text("Research".into()),
        };
        does(
            &mut app,
            &mut home,
            Happening::FormSent("new-agent".into(), vec![name]),
        );
        let Some(Call::System { params, .. }) = home.changes().last() else {
            panic!("missing create request")
        };
        assert_eq!(params["new_agent"]["app"], app_name);
    }
}

#[test]
fn reopening_agents_keeps_start_disabled_until_home_finishes_stopping() {
    let mut home = Fake::full();
    let rows = |stopping: bool| agents(json!([{"id":"agent:1", "on":true, "stopping":stopping}]));
    home.set("agents", rows(true));
    let mut app = opened(Section::Agents, &mut home);
    let start = format!("agents.start.{}", tag("agent:1"));
    assert!(seen(&mut app, &mut home).contains("Stopping…"));
    assert!(!button(&checked(&app), &start).unwrap().enabled);
    assert_eq!(app.wakes_in(), Some(3_000));
    home.set("agents", rows(false));
    let steps = app.wakes();
    run(&mut app, &mut home, steps);
    assert!(button(&checked(&app), &start).unwrap().enabled);
    assert_eq!(app.wakes_in(), Some(30_000));
}

#[test]
fn an_agent_says_how_far_it_is_and_start_leads_to_that_agent() {
    let mut home = Fake::full();
    home.set(
        "agents",
        agents(json!([
        {"id": "agent:1", "name": "Helper", "on": true, "running": true,
            "plan": "Step 2 of 5: reads two files", "goes_on": true},
        {"id": "agent:2", "name": "Helper", "on": true}])),
    );
    let mut app = opened(Section::Agents, &mut home);
    let words = seen(&mut app, &mut home);
    for said in [
        "Running",
        "Step 2 of 5: reads two files",
        "agent:1",
        "agent:2",
    ] {
        assert!(words.contains(said), "{said}");
    }
    let start = format!("agents.start.{}", tag("agent:1"));
    assert!(
        !button(&checked(&app), &start).unwrap().enabled,
        "it runs already"
    );
    home.calls.clear();
    for label in ["Start", "Task and documents"] {
        row_press(&mut app, &mut home, "agents", "agent:2", label);
        let Some(Call::Settings { params, .. }) = home.calls.last() else {
            panic!("{label} opens nothing")
        };
        let mut wanted = json!({"page": "agents", "agent": "agent:2"});
        if label == "Task and documents" {
            wanted["task"] = json!(true);
        }
        assert_eq!(params, &wanted, "{label}");
    }
}

/// Nobody knows how these steps ended, and that does not go away with the next
/// look at the list.
#[test]
fn a_stopped_agent_keeps_the_steps_that_nobody_knows() {
    let mut home = Fake::full();
    let row = |running: bool| json!([{"id": "agent:1", "name": "Helper", "on": true, "running": running}]);
    let mut stopped = agents(row(true));
    stopped["stopping"] = json!(true);
    stopped["unknown"] = json!([{"step": "s-9", "end": "lost"}]);
    home.set("agents", stopped);
    let mut app = opened(Section::Agents, &mut home);
    row_press(&mut app, &mut home, "agents", "agent:1", "Stop");
    let words = seen(&mut app, &mut home);
    assert!(
        words.contains("Stopping…") && words.contains("Unknown step: s-9 lost"),
        "{words}"
    );
    assert_eq!(app.wakes_in(), Some(3_000), "its end is worth a look");
    home.set("agents", agents(row(false)));
    let steps = app.wakes();
    run(&mut app, &mut home, steps);
    let words = seen(&mut app, &mut home);
    assert!(
        !words.contains("Stopping…") && words.contains("Unknown step: s-9 lost"),
        "{words}"
    );
    assert_eq!(app.wakes_in(), Some(30_000));
    // Also when the agent is gone.
    home.set("agents", agents(json!([])));
    let steps = app.wakes();
    run(&mut app, &mut home, steps);
    assert!(seen(&mut app, &mut home).contains("Unknown step: s-9 lost"));
}

#[test]
fn what_nobody_knows_of_an_agent_can_be_asked_again() {
    let mut home = Fake::refusing("\"stop_agent\"", "timeout", "Home gave no answer in time.");
    let mut app = opened(Section::Agents, &mut home);
    row_press(&mut app, &mut home, "agents", "agent:1", "Stop");
    assert!(seen(&mut app, &mut home).contains("Home gave no answer in time."));
    let first = home.changes()[0].clone();
    home.refuses.clear();
    press(&mut app, &mut home, "Try again");
    assert_eq!(home.changes(), [&first, &first], "the same once more");
    assert!(app.agent_again.is_none());
    // What Home refused with a reason is not asked again.
    home.refuses
        .push(("\"agent\"", No::new("agent", "Turn agents on first.")));
    row_press(&mut app, &mut home, "agents", "agent:1", "Turn off");
    assert!(app.agent_again.is_none() && app.agent_busy.is_none());
    assert!(seen(&mut app, &mut home).contains("Turn agents on first."));
}

#[test]
fn an_owner_with_a_wallet_reads_what_shows_their_agents() {
    let mut home = Fake::full();
    home.set("agents", json!({"state": "passkey"}));
    let mut app = opened(Section::Agents, &mut home);
    let words = seen(&mut app, &mut home);
    assert!(words.contains("Sign in with your passkey to see your agents."));
    assert!(!words.contains("This Home has no agents."), "{words}");
    assert!(app.offers(Section::Agents));
}

#[test]
fn an_agent_can_be_made_when_home_names_no_apps() {
    let mut home = Fake::full();
    home.set("agents", json!({"state": "on", "agents": []}));
    let mut app = opened(Section::Agents, &mut home);
    // What is written stays when something else comes in between.
    let typed = |id: &str, text: &str| Happening::Typed(id.into(), text.into());
    does(&mut app, &mut home, typed("agent.app", "my-agent"));
    does(&mut app, &mut home, typed("agent.name", "Half a na"));
    let steps = app.wakes();
    run(&mut app, &mut home, steps);
    for (id, text) in [("agent.app", "my-agent"), ("agent.name", "Half a na")] {
        match find(&checked(&app), id) {
            Some(Body::Field(field)) => assert_eq!(field.value, text),
            other => panic!("{id}: {other:?}"),
        }
    }
    let text = |id: &str, text: &str| FormValue {
        id: id.into(),
        value: Value::Text(text.into()),
    };
    let sent = vec![
        text("agent.name", "Helper"),
        text("agent.app", " agent-host "),
    ];
    does(
        &mut app,
        &mut home,
        Happening::FormSent("new-agent".into(), sent),
    );
    let Some(Call::System { params, .. }) = home.changes().last() else {
        panic!("not made")
    };
    assert_eq!(params["new_agent"]["app"], "agent-host");
    // A Home that surely has no agents does not offer them, before any question.
    let mut home = home_with(json!({"agents": false}));
    let app = opened(Section::Accounts, &mut home);
    assert!(app
        .local_rows("sections")
        .unwrap()
        .iter()
        .all(|row| row.key != "agents"));
}

#[test]
fn a_chain_that_did_not_start_keeps_its_buttons_and_says_why() {
    let mut home = Fake::refusing("\"action\"", "failed", "Home could not do this. Try again.");
    let mut app = opened(Section::Device, &mut home);
    let restart = Happening::Pressed(format!("chains.restart.{}", tag("esc")));
    let steps = app.happened(&restart);
    let words = seen(&mut app, &mut home);
    assert!(words.contains("Restarting…"), "{words}");
    // A look from before does not end it on the screen.
    app.answered(&Then::Chain("esc".into()), Ok(json!({"id": "esc"})));
    assert!(seen(&mut app, &mut home).contains("Restarting…"));
    let stop = format!("chains.stop.{}", tag("esc"));
    assert!(
        !button(&checked(&app), &stop).unwrap().enabled,
        "one thing at a time"
    );
    run(&mut app, &mut home, steps);
    let words = seen(&mut app, &mut home);
    assert!(words.contains("Home could not restart it."), "{words}");
    assert!(words.contains("elastos://chain/esc/status"));
    assert!(words.contains("Online"), "Home was asked how it is");
    row_press(&mut app, &mut home, "chains", "esc", "Ask again");
    assert!(button(&checked(&app), &stop).unwrap().enabled);
    // The app looks by itself in the moment of the press. The press counts.
    let looks = app.look_again();
    let chains = looks.into_iter().find(|step| step.then == Then::Chains);
    let answer = home.answer(&chains.unwrap().call);
    let looks = app.answered(&Then::Chains, answer);
    assert!(matches!(looks[0].then, Then::Chain(_)), "{looks:?}");
    let steps = app.happened(&Happening::Pressed(stop));
    assert_eq!(steps.len(), 1, "the press is lost");
    assert!(app.happened(&restart).is_empty(), "one thing at a time");
}

#[test]
fn search_finds_the_german_controls_and_section_names() {
    let mut home = Fake::full();
    let mut app = opened(Section::Accounts, &mut home);
    for (words, section) in [
        ("Erscheinungsbild", Section::Appearance),
        ("Teilen", Section::Sharing),
        ("Über dieses Home", Section::Device),
        ("Sprache wählen", Section::Appearance),
        ("Technische Details", Section::Details),
    ] {
        typed(&mut app, &mut home, words);
        assert_eq!(app.section, section, "{words}");
    }
}

#[test]
fn a_search_opens_the_first_place_and_marks_the_words() {
    let mut home = Fake::full();
    let mut app = opened(Section::Accounts, &mut home);
    app.open = false;
    typed(&mut app, &mut home, "wallpaper");
    assert_eq!(app.section, Section::Appearance);
    assert!(!app.open, "on a phone the sections stay in front");
    // A section that fits stays, whatever else fits too.
    let steps = app.go(Section::Security);
    run(&mut app, &mut home, steps);
    typed(&mut app, &mut home, "passphrase");
    assert_eq!(app.section, Section::Security);
    // Words that only stand in a text are found as well, and are marked.
    typed(&mut app, &mut home, "Quiet SOUNDS");
    assert_eq!(app.section, Section::Appearance);
    let strong = |app: &System| {
        let screen = checked(app);
        let texts = screen.iter().filter_map(|element| match &element.body {
            Body::Text(text) => Some(text.spans.clone()),
            _ => None,
        });
        let strong = texts.flatten().filter(|span| span.style.has(Style::STRONG));
        strong.map(|span| span.text).collect::<Vec<_>>()
    };
    assert_eq!(strong(&app), ["quiet sounds"]);
    // So are the words of a warning and of a download, but not of a wait.
    for (words, section) in [
        ("earlier encryption", Section::Backup),
        ("1.5 GB of 9.0 GB", Section::Models),
    ] {
        let steps = app.go(section);
        run(&mut app, &mut home, steps);
        let steps = app.go(Section::Accounts);
        run(&mut app, &mut home, steps);
        typed(&mut app, &mut home, words);
        assert_eq!(app.section, section, "{words}");
    }
    let mut waits = System::new("seed");
    waits.start();
    waits.happened(&Happening::Typed("find".into(), "one moment".into()));
    assert!(waits.found().is_empty(), "{:?}", waits.found());
    // What Home said counts too: a model by its name.
    let steps = app.go(Section::Models);
    run(&mut app, &mut home, steps);
    let steps = app.go(Section::Accounts);
    run(&mut app, &mut home, steps);
    typed(&mut app, &mut home, "venice m-1");
    assert_eq!(app.section, Section::Models);
    typed(&mut app, &mut home, "nothing has this");
    assert_eq!(app.section, Section::Models, "nothing found moves nobody");
    typed(&mut app, &mut home, "");
    assert!(strong(&app).is_empty());
}

#[test]
fn the_app_looks_again_only_while_somebody_sees_it() {
    let mut home = Fake::full();
    let mut app = opened(Section::Models, &mut home);
    assert_eq!(app.wakes_in(), Some(3_000), "a model is on its way");
    home.calls.clear();
    let steps = app.wakes();
    run(&mut app, &mut home, steps);
    assert_eq!(home.calls.len(), 1);
    row_press(&mut app, &mut home, "shared", "s-1", "Stop sharing");
    assert!(app.wakes().is_empty(), "not under a question");
    does(&mut app, &mut home, Happening::Left("question".into()));
    let mut calm = opened(Section::Accounts, &mut home);
    assert_eq!(calm.wakes_in(), Some(30_000));
    does(&mut calm, &mut home, Happening::WindowHidden);
    assert_eq!(calm.wakes_in(), None);
    assert!(calm.wakes().is_empty());
    // A list with pages stays where the person reads.
    let mut parts = opened(Section::Details, &mut home);
    let version = parts.parts.version;
    let steps = parts.wakes();
    run(&mut parts, &mut home, steps);
    assert_eq!(parts.parts.version, version);
}

#[test]
fn only_a_current_nonempty_list_can_rule_out_a_view() {
    for desktop in ["home-desk", "home-gui"] {
        let mut app = System::new("seed");
        app.go(Section::View);
        let list = json!({"active": desktop, "views": [{"id": desktop, "can_open": true}]});
        app.answered(&Then::Views, Ok(list));
        assert_eq!(marked(&app), ["home-desk"]);
        let screen = checked(&app);
        assert!(find(&screen, "view.home-desk.closed").is_none());
        let closed = find(&screen, "view.home-cli.closed");
        assert!(matches!(closed, Some(Body::Status(s)) if s.text == "Unavailable"));
        assert!(app.happened(&takes("home-cli")).is_empty());
        let message = "Home cannot show this view now.";
        assert_eq!(app.said.as_ref().unwrap().text, message);

        app.look_again();
        assert!(find(&checked(&app), "view.home-cli.closed").is_none());
        app.answered(&Then::Views, Err(No::odd()));
        let sent = app.happened(&takes("home-cli"));
        assert_eq!(sent[0].call, view_call("home-cli"));
    }
}

#[test]
fn the_view_of_now_is_always_there() {
    let mut home = Fake::full();
    home.set("views", json!({"active": "home-gui", "views": []}));
    let app = opened(Section::View, &mut home);
    assert_eq!(marked(&app), ["home-desk"]);
    assert!(!app.view_closed("home-cli"));
    home.set(
        "views",
        json!({"active": "home-gui", "views": [{"id": "home-gui", "can_open": true},
        {"id": "home-cli", "can_open": false}]}),
    );
    let mut app = opened(Section::View, &mut home);
    home.calls.clear();
    let other = takes("home-cli");
    does(&mut app, &mut home, other);
    assert!(home.calls.is_empty());
    assert!(seen(&mut app, &mut home).contains("Home cannot show this view now."));

    let closed = json!({"active": "home-cli", "views": [
        {"id": "home-gui", "can_open": false}, {"id": "home-cli", "can_open": true}]});
    app.answered(&Then::Views, Ok(closed));
    assert!(find(&checked(&app), "view.home-desk.closed").is_some());
    assert!(app.happened(&takes("home-desk")).is_empty());
}

#[test]
fn an_unread_presence_is_not_a_hidden_one() {
    let mut home = home_with(json!({"presence": null}));
    let mut app = opened(Section::Security, &mut home);
    let words = seen(&mut app, &mut home);
    assert!(
        words.contains("Home could not read how you are shown in Community."),
        "{words}"
    );
    home.set("home", self::home());
    let steps = app.happened(&Happening::Pressed("presence.again".into()));
    assert!(!steps.is_empty());
    run(&mut app, &mut home, steps);
    assert!(find(&checked(&app), "presence").is_some());
    let mut home = Fake::full();
    let mut app = opened(Section::Security, &mut home);
    press(&mut app, &mut home, "Leave Community");
    assert!(seen(&mut app, &mut home).contains("they can see its address"));
}

#[test]
fn a_model_says_what_keeps_it() {
    for (model, says) in [
        (
            json!({"state": "failed", "why": "capacity_unavailable"}),
            "Not enough free disk space",
        ),
        (
            json!({"state": "stopped", "why": "activation_unavailable"}),
            "Local AI could not start.",
        ),
        (
            json!({"state": "getting", "waits": true}),
            "Waiting for room",
        ),
        (
            json!({"state": "not_here", "memory": "insufficient"}),
            "Choose a smaller model.",
        ),
        (json!({"state": "ending"}), "Stopping…"),
        (
            json!({"state": "ready", "kept": true}),
            "You keep it on this Home.",
        ),
    ] {
        let mut home = Fake::full();
        home.set("models", json!({"here": [model]}));
        let mut app = opened(Section::Models, &mut home);
        let words = seen(&mut app, &mut home);
        assert!(words.contains(says), "{says} in {words}");
    }
    let mut home = Fake::full();
    let mut app = opened(Section::Models, &mut home);
    row_press(
        &mut app,
        &mut home,
        "here",
        "model:small",
        "Use in Assistant",
    );
    assert!(
        matches!(home.calls.last(), Some(Call::OpenApp { app: "assistant", start })
        if *start == json!({"offer_id": "model:small", "model_cid": "bafy-small"}))
    );
    row_press(&mut app, &mut home, "shared", "s-1", "Stop sharing");
    does(&mut app, &mut home, Happening::Confirmed("question".into()));
    assert!(seen(&mut app, &mut home).contains("Sharing stopped."));
}

#[test]
fn the_device_omits_a_connection_left_out_of_the_release() {
    let mut home = home_with(json!({"connection": {"now": "unavailable"}}));
    let mut app = opened(Section::Device, &mut home);
    let words = seen(&mut app, &mut home);
    assert!(!words.contains("Choose the connection"), "{words}");
    assert!(words.contains("Speed and memory"), "{words}");
}

#[test]
fn the_device_distinguishes_two_releases_of_one_connection() {
    let mut home = home_with(json!({"connection": {
        "now": "module", "restart": true,
        "module": {"name": "Fast", "maker": "Alice", "version": "1.0", "bundle_suffix": "0123456789"},
        "next": {"name": "Fast", "maker": "Alice", "version": "2.0", "bundle_suffix": "9876543210"}
    }}));
    let mut app = opened(Section::Device, &mut home);
    let words = seen(&mut app, &mut home);
    for label in ["Fast 1.0 · …0123456789", "Fast 2.0 · …9876543210"] {
        assert!(words.contains(label), "{words}");
    }
}

#[test]
fn the_connection_says_how_it_is_now() {
    for (now, says) in [
        (json!({"now": "built_in"}), "Built-in connection"),
        (
            json!({"now": "module", "module": {"name": "Fast", "maker": "z6Mk"}}),
            "Fast (publisher z6Mk…)",
        ),
        (
            json!({"now": "module", "module": {"name": "Direct line", "maker": ""}}),
            "Direct line (comes with ElastOS)",
        ),
        (
            json!({"now": "built_in", "restart": true, "next": {"name": "Direct line", "maker": ""}}),
            "Direct line (comes with ElastOS)",
        ),
        (
            json!({"now": "module", "module": {"name": "", "maker": ""}}),
            "A module that is no longer approved",
        ),
        (
            json!({"now": "none", "problem": "It did not start."}),
            "it cannot reach other people",
        ),
        (
            json!({"now": "built_in", "restart": true, "next": {"name": "Fast"}}),
            "Restart Home to use your choice.",
        ),
        (
            json!({"now": "passkey"}),
            "Sign in with your passkey to see it.",
        ),
        (json!(null), "Home could not say which connection it uses."),
    ] {
        let mut home = home_with(json!({ "connection": now }));
        let mut app = opened(Section::Device, &mut home);
        let words = seen(&mut app, &mut home);
        assert!(words.contains(says), "{says} in {words}");
        assert!(words.contains("elastos home --browser"));
    }
    // Whoever cannot reach Home still reads how to start it.
    let mut home = Fake::refusing(" {", "failed", "Home could not do this.");
    let mut app = opened(Section::Device, &mut home);
    assert!(seen(&mut app, &mut home).contains("elastos home --browser"));
}

#[test]
fn about_this_home_shows_speed_and_memory_for_an_owner() {
    let mut home = Fake::full();
    home.set(
        "speed",
        json!({
            "has_programs": true,
            "rows": [
                {"limit": "open", "title": "Opening an app", "unit": "ms", "value": 210.0, "most": 500.0, "state": "holds"},
                {"limit": "helper", "title": "The helper an app runs in", "unit": "MiB", "value": 3.3, "most": 24.0, "state": "holds"},
                {"limit": "package", "title": "The largest app", "unit": "MiB", "value": 1.2, "most": 2.0, "state": "holds"},
                {"limit": "idle", "title": "Home without open apps", "unit": "MiB", "value": 120.0, "most": 250.0, "state": "holds"}
            ]
        }),
    );
    let mut app = opened(Section::Device, &mut home);
    let words = seen(&mut app, &mut home);
    for expected in [
        "Speed and memory",
        "Opening an app",
        "The helper an app runs in",
        "The largest app",
        "Home without open apps",
        "210 ms",
        "3.3 MiB",
        "1.2 MiB",
        "120 MiB",
    ] {
        assert!(words.contains(expected), "{expected} missing in {words}");
    }
    assert!(!words.to_lowercase().contains("cannot read"), "{words}");
    for query in ["speed", "memory"] {
        let mut search = opened(Section::Accounts, &mut home);
        does(
            &mut search,
            &mut home,
            Happening::Typed("find".into(), query.into()),
        );
        assert!(
            search.found().contains(&Section::Device),
            "{query} did not find About this Home"
        );
    }

    let mut guest_home = home_with(json!({"you": {"name": "Sam", "role": "guest"}}));
    let mut guest_app = opened(Section::Device, &mut guest_home);
    let guest_words = seen(&mut guest_app, &mut guest_home);
    assert!(!guest_words.contains("Speed and memory"), "{guest_words}");
}

#[test]
fn storage_shows_room_for_new_files_and_leads_to_cleanup() {
    let mut source = Fake::full();
    let mut answer = home();
    answer["storage"] = json!({"total":100_000_000_000u64,"available":3_000_000_000u64,"usable":852_516_352,"level":"low"});
    source.set("home", answer);
    let mut app = opened(Section::Storage, &mut source);
    let words = seen(&mut app, &mut source);
    assert!(
        words.contains("3.0 GB") && words.contains("nearly full"),
        "{words}"
    );
    press(&mut app, &mut source, "Manage storage");
    assert_eq!(
        leads_to(&source).last().map(String::as_str),
        Some("storage")
    );
}

#[test]
fn agents_follow_a_run_started_elsewhere_before_it_has_a_plan() {
    let mut home = Fake::full();
    home.set(
        "agents",
        agents(json!([{"id":"a","running":true,"on":true}])),
    );
    let mut app = opened(Section::Agents, &mut home);
    assert_eq!(app.wakes_in(), Some(3_000));
    home.set(
        "agents",
        agents(json!([{"id":"a","running":false,"on":true}])),
    );
    let steps = app.wakes();
    run(&mut app, &mut home, steps);
    assert_eq!(app.wakes_in(), Some(30_000));
}
