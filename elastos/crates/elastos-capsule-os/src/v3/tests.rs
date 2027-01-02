use super::fake::{play, FakeHome};
use super::*;

#[derive(Default)]
struct Notes {
    notes: Vec<String>,
    version: u64,
    main: bool,
    broken: bool,
    second: Option<u32>,
}

impl App for Notes {
    fn screen(&self, window: u32, page: &mut Screen) {
        if window != 0 {
            page.text("more", "The second window");
            return;
        }
        page.title("Notes");
        page.toolbar("bar", "Tools", |page| {
            page.button("add", "Add").icon("plus").primary();
            page.button("second", "New window");
        });
        page.split(
            "panes",
            ("All notes", "Note"),
            self.main,
            |page| {
                page.list("notes", "Notes", self.version, self.notes.len())
                    .opens()
                    .choose_one(None)
                    .empty("No notes yet");
            },
            |page| {
                page.field("name", "Name").hint("What it is about");
                page.editor("body", "Text");
            },
        );
        if self.broken {
            page.button("bad", "");
        }
    }

    fn rows(&self, _: u32, list: &str, first: u32, count: u32) -> Vec<Row> {
        assert_eq!(list, "notes");
        let notes = self.notes.iter().enumerate().skip(first as usize);
        notes
            .take(count as usize)
            .map(|(place, note)| Row::new(format!("n{place}"), note.as_str()))
            .collect()
    }

    fn windows(&self) -> Vec<u32> {
        std::iter::once(0).chain(self.second).collect()
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer {
        match event.pressed() {
            Some("add") => {
                self.notes.push(format!("Note {}", self.notes.len()));
                self.version += 1;
            }
            Some("second") => {
                self.second = Some(home.open_window("More", WindowWidth::Compact).await?);
            }
            Some("break") => self.broken = true,
            _ => {}
        }
        if event.row_opened("notes").is_some() {
            self.main = true;
        }
        if event.left("panes") {
            self.main = false;
        }
        if event.what() == Some(&Happening::WindowClosed) {
            self.second = None;
        }
        Ok(())
    }
}

fn pressed(id: &str) -> Event {
    Event::of(Happening::Pressed(id.into()))
}

#[test]
fn an_app_says_its_screen_and_home_hears_what_differs() {
    let mut home = FakeHome::new();
    let mut app = Notes::default();
    let nothing = Event::of(Happening::Typed("name".into(), "x".into()));
    let events = vec![pressed("add"), pressed("other"), nothing];
    play(&mut app, &mut home, events).unwrap();
    assert_eq!(home.title(0), "Notes");
    // The first screen, one more note, and the typed name that the app does
    // not take: it shows its own value again.
    assert_eq!(home.times_shown(), 3);
    let ids: Vec<_> = home
        .elements(0)
        .into_iter()
        .map(|it| (it.id, it.parent))
        .collect();
    let of = |id: &str, parent: Option<&str>| (id.to_string(), parent.map(str::to_string));
    assert_eq!(ids[0], of("bar", None));
    assert_eq!(ids[1], of("add", Some("bar")));
    assert!(ids.contains(&of("notes", Some("panes.side"))));
    assert!(ids.contains(&of("body", Some("panes.main"))));
}

#[derive(Default)]
struct LargeScreen {
    more: bool,
    text: String,
}

impl App for LargeScreen {
    fn screen(&self, _: u32, page: &mut Screen) {
        page.toggle("more", "More", self.more);
        page.field("address", "Address").lines().value(&self.text);
        let paragraph = "x".repeat(62 * 1024);
        for n in 0..7 {
            page.text(&format!("p{n}"), &paragraph);
        }
        if self.more && self.text.is_empty() {
            page.text("extra", &paragraph);
        }
    }

    async fn on_event<H: Home>(&mut self, event: Event, _: &mut H) -> Answer {
        if let Some(on) = event.toggled("more") {
            self.more = on;
        }
        if let Some(text) = event.typed("address") {
            self.text = text.into();
        }
        Ok(())
    }
}

#[test]
fn accepted_text_reaches_home_when_the_app_makes_room_for_it() {
    let mut home = FakeHome::new();
    let mut app = LargeScreen {
        more: true,
        ..LargeScreen::default()
    };
    let text = "y".repeat(20 * 1024);
    let edit = Event::of(Happening::Typed("address".into(), text.clone()));
    play(&mut app, &mut home, vec![edit]).unwrap();
    assert!(home.element(0, "extra").is_none());
    let words::Body::Field(field) = home.element(0, "address").unwrap().body else {
        unreachable!()
    };
    assert_eq!(field.value, text);
}

#[test]
fn a_draw_between_inputs_from_one_poll_can_replace_the_whole_screen() {
    fake::drive(async {
        let mut home = FakeHome::new();
        let mut app = LargeScreen::default();
        let mut shown = BTreeMap::new();
        assert!(draw(&app, &home, &mut shown).await.unwrap().is_none());
        let mut elements = home.elements(0);
        let mut seen = crate::seen::Seen::default();
        seen.presented(0, &elements, 1);
        let event = |what| words::Event {
            window: 0,
            press: None,
            what,
        };
        let toggle = event(Happening::Toggled("more".into(), true));
        let edit = event(Happening::Typed("address".into(), "y".repeat(20 * 1024)));
        // Home has already shown both inputs when the app receives the first.
        words::follow(&mut elements, &toggle.what);
        words::follow(&mut elements, &edit.what);
        let call = Call::Present {
            window: 0,
            elements,
        };
        home.done(call, vec![]).await.unwrap();
        seen.heard(vec![(1, toggle.clone()), (1, edit.clone())]);
        assert_eq!(seen.take(), std::slice::from_ref(&toggle));
        words::follow(&mut shown.get_mut(&0).unwrap().elements, &toggle.what);
        app.on_event(Event::Did(toggle), &mut home).await.unwrap();
        assert!(draw(&app, &home, &mut shown).await.unwrap().is_none());
        assert!(home.element(0, "extra").is_some());
        assert_eq!(home.elements(0), shown[&0].elements);
        seen.presented(0, &home.elements(0), home.times_shown() as u64);
        assert_eq!(seen.take(), [edit]);
    });
}

#[test]
fn rows_come_when_home_asks_and_the_app_hears_nothing_of_it() {
    let mut home = FakeHome::new();
    let mut app = Notes {
        notes: (0..500).map(|n| format!("{n}")).collect(),
        ..Notes::default()
    };
    play(&mut app, &mut home, vec![]).unwrap();
    let wants = home.wants(0, "notes", 100, 50);
    play(&mut app, &mut home, vec![wants]).unwrap();
    let rows = home.rows(0, "notes");
    assert_eq!(
        rows.keys().copied().collect::<Vec<_>>(),
        (100..150).collect::<Vec<_>>()
    );
    assert_eq!(rows[&120].key, "n120");
}

/// Its list lives in Home: it holds the first ten rows and asks for the rest.
#[derive(Default)]
struct FarList {
    asked: Vec<(u32, u32)>,
}

impl App for FarList {
    fn screen(&self, _: u32, page: &mut Screen) {
        page.list("far", "Far", 7, 1_000);
    }

    fn rows(&self, _: u32, _: &str, first: u32, count: u32) -> Vec<Row> {
        let held = first..10.min(first + count);
        held.map(|at| Row::new(format!("n{at}"), "here")).collect()
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer {
        if let Some(Happening::RowsWanted(list, version, first, count)) = event.what() {
            self.asked.push((*first, *count));
            let end = (first + count).min(1_000);
            let rows = (*first..end).map(|at| Row::new(format!("n{at}"), "far"));
            home.put_rows(0, list, *version, *first, rows.collect())
                .await?;
        }
        Ok(())
    }
}

#[test]
fn an_app_hears_of_the_rows_that_it_does_not_hold() {
    let mut home = FakeHome::new();
    let mut app = FarList::default();
    play(&mut app, &mut home, vec![]).unwrap();
    let wants = |first, count| home.wants(0, "far", first, count);
    let events = vec![wants(0, 10), wants(5, 20), wants(980, 50), wants(1_000, 5)];
    play(&mut app, &mut home, events).unwrap();
    assert_eq!(app.asked, [(5, 20), (980, 50)], "only for those it lacks");
    let rows = home.rows(0, "far");
    assert_eq!(rows.len(), 25 + 20);
    assert_eq!(rows[&3].key, "n3");
    assert_eq!(rows[&999].key, "n999");
}

#[test]
fn long_rows_go_in_parts_that_home_takes() {
    let mut home = FakeHome::new();
    let mut app = Notes {
        notes: vec!["a".repeat(60_000); 20],
        ..Notes::default()
    };
    play(&mut app, &mut home, vec![]).unwrap();
    let wants = home.wants(0, "notes", 0, 200);
    play(&mut app, &mut home, vec![wants]).unwrap();
    assert_eq!(home.rows(0, "notes").len(), 20);
}

#[test]
fn windows_open_and_close() {
    let mut home = FakeHome::new();
    let mut app = Notes::default();
    let closed = Event::Did(words::Event {
        window: 1,
        press: None,
        what: Happening::WindowClosed,
    });
    play(&mut app, &mut home, vec![pressed("second")]).unwrap();
    assert_eq!(home.elements(1).len(), 1);
    play(&mut app, &mut home, vec![closed]).unwrap();
    assert_eq!(app.second, None);
}

#[test]
fn a_screen_that_nobody_could_use_ends_the_app_with_the_reason() {
    let mut home = FakeHome::new();
    let mut app = Notes::default();
    let why = play(&mut app, &mut home, vec![pressed("break")]).unwrap_err();
    assert_eq!(why.why, Why::Invalid);
    assert!(why.said.starts_with("bad: the label is empty"), "{why}");
}

/// Shows the picture of a file whose right can end.
#[derive(Default)]
struct Viewer {
    grant: Option<String>,
    live: bool,
    screens: std::cell::Cell<u32>,
}

impl App for Viewer {
    fn is_live(&self) -> bool {
        self.live
    }

    fn screen(&self, _: u32, page: &mut Screen) {
        self.screens.set(self.screens.get() + 1);
        page.file_button("choose", "Choose a picture")
            .accepts("image/*");
        if let Some(grant) = &self.grant {
            page.image(
                "shown",
                Picture::File(grant.clone()),
                "The picture you chose",
            );
        }
    }

    async fn on_event<H: Home>(&mut self, event: Event, _: &mut H) -> Answer {
        if let Some(files) = event.files("choose") {
            self.grant = Some(files[0].grant.clone());
        }
        if event == Event::GrantEnded("g".into()) {
            self.grant = None;
        }
        Ok(())
    }
}

/// Refuses window names and changes that add pictures.
struct NoPictures(FakeHome);

impl Home for NoPictures {
    async fn call(&self, call: Call, bytes: Vec<u8>) -> Answer<(Reply, Vec<u8>)> {
        if matches!(call, Call::NameWindow { .. }) {
            return Err(Refused::denied("window name refused"));
        }
        let picture = |edit: &Edit| {
            matches!(edit, Edit::Put(it) | Edit::PutBefore(it, _)
                if matches!(it.body, words::Body::Image(_)))
        };
        if matches!(&call, Call::Change { edits, .. } if edits.iter().any(picture)) {
            return Err(Refused::denied(
                "a picture names a file this app may not read",
            ));
        }
        self.0.call(call, bytes).await
    }

    async fn allow(&self, resource: &str, action: &str, reason: &str) -> Answer<Grant> {
        self.0.allow(resource, action, reason).await
    }

    async fn invoke(&self, a: &str, b: &str, c: &str, d: Vec<u8>) -> Answer<Vec<u8>> {
        self.0.invoke(a, b, c, d).await
    }

    async fn run_part(&self, name: &str, input: Vec<u8>) -> Answer<Vec<u8>> {
        self.0.run_part(name, input).await
    }

    async fn sleep(&self, milliseconds: u64) {
        self.0.sleep(milliseconds).await;
    }

    fn now(&self) -> u64 {
        self.0.now()
    }

    fn random(&self, bytes: u32) -> Vec<u8> {
        self.0.random(bytes)
    }

    fn identity(&self) -> crate::IdentityContext {
        self.0.identity()
    }

    fn info(&self) -> crate::RuntimeInfo {
        self.0.info()
    }
}

fn chosen_picture() -> Event {
    let file = FileRef {
        grant: "g".into(),
        name: "a.png".into(),
        size: 1,
        media_type: "image/png".into(),
        may_change: false,
    };
    Event::of(Happening::FilesChosen("choose".into(), vec![file]))
}

#[test]
fn an_app_outlives_a_refused_picture_only_when_it_then_hears_that_its_right_ended() {
    let chosen = chosen_picture();
    for (next, lives) in [
        (Some(Event::GrantEnded("g".into())), true),
        (Some(pressed("other")), false),
        (None, false),
    ] {
        let mut home = NoPictures(FakeHome::new());
        let mut events = vec![chosen.clone()];
        events.extend(next);
        let mut script = fake::Script::new(events);
        let mut app = Viewer::default();
        let ended = fake::drive(run(&mut app, &mut home, &mut script));
        assert_eq!(ended.is_ok(), lives, "{ended:?}");
    }

    // A later end of g cannot explain a refusal already followed by another event.
    let mut home = NoPictures(FakeHome::new());
    let mut events = fake::Script::new(vec![
        chosen,
        Event::GrantEnded("other".into()),
        Event::GrantEnded("g".into()),
    ]);
    let mut app = Viewer::default();
    assert_eq!(
        fake::drive(run(&mut app, &mut home, &mut events)),
        Err(Refused::denied(
            "a picture names a file this app may not read"
        ))
    );
}

#[test]
fn an_empty_poll_keeps_the_picture_refusal_without_redrawing() {
    struct Polls(u32);
    impl Events for Polls {
        async fn next(&mut self, wait: bool) -> Option<Vec<Event>> {
            assert!(!wait);
            self.0 += 1;
            match self.0 {
                1 => Some(vec![chosen_picture()]),
                2 => Some(Vec::new()),
                3 => Some(vec![pressed("other")]),
                _ => panic!("the unrelated event should end the app"),
            }
        }
    }

    let mut home = NoPictures(FakeHome::new());
    let mut app = Viewer {
        live: true,
        ..Viewer::default()
    };
    let mut polls = Polls(0);
    assert_eq!(
        fake::drive(run(&mut app, &mut home, &mut polls)),
        Err(Refused::denied(
            "a picture names a file this app may not read"
        ))
    );
    assert_eq!(polls.0, 3);
    assert_eq!(app.screens.get(), 2);
}

#[test]
fn a_refused_window_name_ends_the_app_before_the_first_poll() {
    let mut home = NoPictures(FakeHome::new());
    let mut events = Nobody { asked: 0, until: 0 };
    assert_eq!(
        fake::drive(run(&mut Notes::default(), &mut home, &mut events)),
        Err(Refused::denied("window name refused"))
    );
    assert_eq!(events.asked, 0);
}

#[test]
fn a_poll_with_no_events_still_uses_the_revisioned_reply() {
    struct Poll(Option<Reply>);
    impl Events for Poll {
        async fn next(&mut self, wait: bool) -> Option<Vec<Event>> {
            assert!(!wait);
            let Reply::Seen(batch) = self.0.take()? else {
                panic!("expected revisioned events");
            };
            assert!(batch.is_empty());
            let mut seen = crate::seen::Seen::default();
            seen.heard(batch);
            Some(seen.take().into_iter().map(Event::Did).collect())
        }
    }

    let mut home = FakeHome::new();
    let poll = Call::NextEvents { wait_ms: 0 };
    let (reply, bytes) = fake::drive(home.call(poll, Vec::new())).unwrap();
    assert!(bytes.is_empty());
    let mut events = Poll(Some(reply));
    let mut app = Watch {
        wait: Some(0),
        looked: 0,
    };
    fake::drive(run(&mut app, &mut home, &mut events)).unwrap();
    // One empty reply lets the app wake and change its screen. Only None ends it.
    assert_eq!((app.looked, home.times_shown()), (1, 2));
}

/// An app that moves by itself, and ends after three pictures.
#[derive(Default)]
struct Game(u32);

impl App for Game {
    fn screen(&self, _: u32, page: &mut Screen) {
        page.surface("game", "Game", (2, 2))
            .hears(Inputs::KEYS)
            .sound();
    }

    fn is_live(&self) -> bool {
        true
    }

    async fn beat<H: Home>(&mut self, home: &mut H) -> Answer {
        self.0 += 1;
        let area = words::Area {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        };
        let seen = home
            .show(0, "game", Pixels::Rgba8, area, vec![0; 16])
            .await?;
        assert!(seen);
        Ok(())
    }

    async fn on_event<H: Home>(&mut self, _: Event, _: &mut H) -> Answer {
        Ok(())
    }
}

#[test]
fn a_live_app_gets_its_beat_between_the_events() {
    let mut home = FakeHome::new();
    let mut app = Game::default();
    let events = vec![pressed("a"), pressed("b"), pressed("c")];
    play(&mut app, &mut home, events).unwrap();
    assert_eq!((app.0, home.frames(), home.times_shown()), (3, 3, 1));
}

/// An app that looks at something now and then.
#[derive(Default)]
struct Watch {
    wait: Option<u64>,
    looked: u32,
}

impl App for Watch {
    fn screen(&self, _: u32, page: &mut Screen) {
        page.text("looked", &format!("{} times", self.looked));
    }

    fn wakes_in(&self) -> Option<u64> {
        self.wait
    }

    async fn beat<H: Home>(&mut self, _: &mut H) -> Answer {
        self.looked += 1;
        Ok(())
    }

    async fn on_event<H: Home>(&mut self, _: Event, _: &mut H) -> Answer {
        Ok(())
    }
}

/// Nobody does anything until the app was asked so often. Then it is closed.
struct Nobody {
    asked: u32,
    until: u32,
}

impl Events for Nobody {
    async fn next(&mut self, wait: bool) -> Option<Vec<Event>> {
        self.asked += 1;
        if self.asked > self.until {
            return None;
        }
        if wait {
            std::future::pending::<()>().await;
        }
        Some(Vec::new())
    }
}

#[test]
fn an_app_wakes_when_it_asked_to_and_nothing_happened() {
    for wait in [0, 40_000] {
        let mut home = FakeHome::new();
        let mut events = Nobody { asked: 0, until: 3 };
        let wait = Some(wait);
        let mut app = Watch { wait, looked: 0 };
        fake::drive(run(&mut app, &mut home, &mut events)).unwrap();
        assert_eq!((app.looked, home.times_shown()), (3, 4), "{wait:?}");
    }
    // What a person did comes first, and the app looks afterwards all the same.
    let mut home = FakeHome::new();
    let mut app = Watch {
        wait: Some(40_000),
        looked: 0,
    };
    play(&mut app, &mut home, vec![pressed("a"), pressed("b")]).unwrap();
    assert_eq!(app.looked, 2);
    // Without that wish it only hears events.
    let mut app = Watch::default();
    play(&mut app, &mut home, vec![pressed("a"), pressed("b")]).unwrap();
    assert_eq!(app.looked, 0);
}

#[test]
fn long_texts_and_files_go_in_parts() {
    let home = FakeHome::new();
    let long = "é".repeat(300_000);
    let seen = fake::drive(home.set_text(0, "text", 0, 0, &long)).unwrap();
    assert_eq!(seen, 3);
    assert_eq!(fake::drive(home.read_text(0, "text")).unwrap(), (3, long));
    let bytes = vec![7; words::MAX_PART * 2 + 5];
    let save = home.save(Some(1), "a.bin", "application/x", Target::Library, &bytes);
    fake::drive(save).unwrap();
    assert_eq!(home.saved()[0].1, bytes);
    let denied = home.save(None, "a.bin", "application/x", Target::Device, b"x");
    assert_eq!(fake::drive(denied).unwrap_err().why, Why::Denied);
    let file = home.hand_over("a", "text/plain", &bytes);
    assert_eq!(
        fake::drive(home.read_file(&file.grant, bytes.len())).unwrap(),
        bytes
    );
    assert!(fake::drive(home.read_file(&file.grant, 10)).is_err());
}
