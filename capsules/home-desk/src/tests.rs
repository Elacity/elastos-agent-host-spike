//! A person at the desktop: what they do, and what they then see.
use crate::{Desk, View};
use elastos_home_desk::*;

const DAY: u64 = 86_400_000;

fn app(id: &str, title: &str, windows: Windows) -> AppFact {
    AppFact {
        id: id.into(),
        title: title.into(),
        about: format!("About {title}"),
        windows,
        item: false,
    }
}

fn facts() -> Facts {
    use ThingUse::{Download, EmptyBin, Open, Properties, Reveal};
    let thing = |id: &str, name: &str, kind, can: &[ThingUse]| ThingFact {
        id: id.into(),
        name: name.into(),
        about: String::new(),
        opens: match kind {
            ThingKind::File => "documents".into(),
            _ => "library".into(),
        },
        kind,
        can: can.to_vec(),
    };
    Facts {
        person: "Ada".into(),
        version: "3.1.0".into(),
        apps: vec![
            app("assistant", "Assistant", Windows::One),
            app("browser", "Browser", Windows::One),
            app("chat-room", "Chat", Windows::Reused),
            app("documents", "Documents", Windows::Many),
            app("inbox", "Inbox", Windows::One),
            app("library", "Library", Windows::Reused),
            app("marketplace", "Marketplace", Windows::One),
            app("people", "People", Windows::One),
            app("system", "System", Windows::One),
            app("wallet", "Wallet", Windows::One),
            AppFact {
                item: true,
                ..app("gba-ucity", "uCity", Windows::Many)
            },
        ],
        things: vec![
            thing(
                "localhost://Users/self/Desktop/a.md",
                "a.md",
                ThingKind::File,
                &[Open, Reveal, Download, Properties],
            ),
            thing(
                "localhost://Users/self/.Trash",
                "Trash",
                ThingKind::FullBin,
                &[Open, EmptyBin, Properties],
            ),
        ],
        profile: Ready::Ready,
        recovery: Ready::Ready,
        others: true,
        starts: None,
        models: true,
        finds: true,
        look: Look {
            accent_custom: "#4f7fff".into(),
            ..Look::default()
        },
        ..Facts::default()
    }
}

fn screen(w: Px, h: Px, size: Size) -> Screen {
    Screen {
        w,
        h,
        size,
        coarse: size == Size::Phone,
        calm: false,
        today_ms: 100 * DAY,
        now_ms: 100 * DAY + 1_000,
        tiles_h: 0,
    }
}

/// The page of Home and the person in front of it.
struct Seat {
    view: View,
    page: &'static str,
    turn: u64,
    scene: Scene,
    /// The bytes of the scene, with the marks around names.
    marked: String,
    /// Every wish that the page has done, in its order.
    wishes: Vec<Want>,
    /// The apps take a while to end.
    slow: bool,
}

impl Seat {
    fn with(facts: Facts, screen: Screen, kept: Kept) -> Self {
        let mut seat = Self {
            view: View::default(),
            page: "tab-1",
            turn: 0,
            scene: Scene::default(),
            marked: String::new(),
            wishes: Vec::new(),
            slow: false,
        };
        seat.tell(vec![
            Told::Screen(screen),
            Told::Facts(Box::new(facts)),
            Told::Kept(Box::new(kept)),
        ]);
        seat
    }

    /// A Home on its first day, with the first question answered.
    fn new() -> Self {
        Self::greeted(facts(), screen(1280, 760, Size::Desktop))
    }

    fn phone() -> Self {
        Self::greeted(facts(), screen(390, 760, Size::Phone))
    }

    /// Somebody's first desktop, once they have put the greeting away.
    fn greeted(facts: Facts, screen: Screen) -> Self {
        let mut seat = Self::with(facts, screen, Kept::default());
        assert_eq!(seat.panel().kind, PanelKind::Welcome);
        seat.press("wish.around");
        seat
    }

    fn hears(&mut self, facts: &Facts) {
        self.tell(vec![Told::Facts(Box::new(facts.clone()))]);
    }

    /// The file that lies on the desktop. Documents opens it.
    fn open_file(&mut self) {
        self.does(Did::Double {
            id: "icon.object:localhost://Users/self/Desktop/a.md".into(),
        });
    }

    /// One turn over the real bytes. The page does each new wish and says so,
    /// and tells what became of the windows.
    fn tell(&mut self, told: Vec<Told>) {
        self.turn += 1;
        let message = Message {
            home_desk: Turn {
                page: self.page.into(),
                turn: self.turn,
                told,
            },
        };
        let bytes = serde_json::to_vec(&message).unwrap();
        let scene = self.view.answer(&bytes).expect("a turn").expect("a scene");
        Scene::decode(&scene).unwrap();
        // The page takes the marks around names away. See `names_are_marked`.
        let scene = String::from_utf8(scene).unwrap();
        self.marked = scene.clone();
        let read = scene.replace(['\u{2068}', '\u{2069}'], "");
        self.scene = Scene::decode(read.as_bytes()).unwrap();
        assert_eq!(self.scene.turn, self.turn);
        let mut answers = Vec::new();
        for wish in self.scene.wishes.clone() {
            if wish.want.needs_the_person() {
                assert_ne!(wish.because, 0, "{:?}", wish.want);
            }
            if let (Want::Close { id }, false) = (&wish.want, self.slow) {
                let id = id.clone();
                let now = ContentNow::Gone;
                answers.push(Told::Content { id, now });
            }
            let save = matches!(wish.want, Want::SaveRecoveryKit { .. });
            self.wishes.push(wish.want);
            if !save {
                answers.push(Told::Done {
                    wish: wish.id,
                    ok: true,
                });
            }
        }
        if !answers.is_empty() {
            self.tell(answers);
        }
    }

    fn does(&mut self, did: Did) {
        self.tell(vec![Told::Did(did)]);
    }

    fn press(&mut self, id: &str) {
        assert!(self.sees(id), "{id} is not in the scene");
        let with = With::default();
        self.does(Did::Press {
            id: id.into(),
            with,
        });
    }

    fn key(&mut self, key: Key) {
        assert!(self.scene.keys.contains(&key), "{key:?} is not taken");
        self.does(Did::Key(key));
    }

    fn cells(&self) -> impl Iterator<Item = &Cell> {
        let parts = self.scene.panels.iter().flat_map(|panel| &panel.parts);
        let rails = self.scene.rails.iter().flat_map(|rail| &rail.buttons);
        let bar = &self.scene.bar;
        parts
            .flat_map(|part| &part.cells)
            .chain(rails)
            .chain(&bar.menus)
            .chain(&bar.items)
            .chain([&bar.home])
    }

    /// A person can only use what they see.
    fn sees(&self, id: &str) -> bool {
        let scene = &self.scene;
        let toasts = scene.toast.iter().chain(&scene.reminder);
        let toast = toasts.flat_map(|t| [&t.button.id, &t.close]);
        let home = scene
            .home
            .iter()
            .flat_map(|home| home.pages.iter().flatten());
        let window = |window: &Window| {
            let name = id.split_once('.').is_some_and(|(what, name)| {
                ["close", "away", "grow", "window", "again"].contains(&what) && name == window.id
            });
            name && window.shown
        };
        self.cells().any(|cell| cell.id == id && cell.enabled)
            || scene.dock.items.iter().any(|item| {
                item.id == id || (item.open > 1 && id == item.id.replace("app.", "count."))
            })
            || scene.icons.iter().any(|icon| icon.id == id)
            || home.into_iter().any(|tile| tile.id == id)
            || toast.into_iter().any(|name| name == id)
            || scene.windows.iter().any(window)
            // The page's own way out of a panel.
            || (!scene.panels.is_empty() && id == "panel.close")
            || id == "dock.handle"
            || id == "space-add"
    }

    fn labels(&self) -> Vec<String> {
        let cells = self.scene.panels.iter().flat_map(|panel| &panel.parts);
        let cells = cells.flat_map(|part| &part.cells);
        cells.map(|cell| cell.label.clone()).collect()
    }

    fn window(&self, app: &str) -> &Window {
        let mut of_app = self.scene.windows.iter().rev();
        of_app.find(|window| window.app == app).expect(app)
    }

    fn windows(&self) -> Vec<&str> {
        let windows = self.scene.windows.iter();
        windows.map(|window| window.app.as_str()).collect()
    }

    fn front(&self) -> Option<&str> {
        let mut windows = self.scene.windows.iter();
        windows.find(|w| w.focused).map(|w| w.app.as_str())
    }

    fn dock(&self) -> Vec<&str> {
        let items = self.scene.dock.items.iter();
        items.map(|item| item.id.as_str()).collect()
    }

    fn dock_badge(&self, id: &str) -> &str {
        let mut items = self.scene.dock.items.iter();
        &items.find(|item| item.id == id).unwrap().badge
    }

    fn menu(&mut self, id: &str) {
        let id = Some(id.to_string());
        self.does(Did::Menu { id, x: 40, y: 50 });
    }

    fn keeps(&self) -> Kept {
        let mut kept = Kept::default();
        for want in &self.wishes {
            if let Want::Keep(keep) = want {
                kept.layout = keep.layout.clone().or(kept.layout);
                kept.session = keep.session.clone().or(kept.session);
                kept.recent = keep.recent.clone().unwrap_or(kept.recent);
            }
        }
        kept
    }

    fn panel(&self) -> &Panel {
        self.scene.panels.last().expect("a panel")
    }
}

// -- the first look ----------------------------------------------------------

#[test]
fn a_new_home_has_its_first_apps_in_the_dock_and_an_empty_desktop() {
    let seat = Seat::new();
    let dock = [
        "dock.assistant",
        "dock.apps",
        "dock.app.chat-room",
        "dock.app.people",
        "dock.app.browser",
        "dock.app.library",
        "dock.app.wallet",
        "dock.app.marketplace",
        "dock.app.system",
        "dock.bin",
    ];
    assert_eq!(seat.dock(), dock);
    // Only the file that lies on the desktop.
    assert_eq!(seat.scene.icons.len(), 1);
    assert_eq!(seat.scene.icons[0].label, "a.md");
    assert!(seat.scene.windows.is_empty() && seat.scene.panels.is_empty());
    assert_eq!(seat.scene.bar.title, "Home");
    // It is written down, so that the next start is the same.
    let kept = seat.keeps();
    assert_eq!(kept.layout.unwrap().taskbar.len(), 7);
}

#[test]
fn before_home_said_who_is_here_the_view_shows_nothing_and_keeps_nothing() {
    let mut seat = Seat {
        view: View::default(),
        page: "tab-1",
        turn: 0,
        scene: Scene::default(),
        marked: String::new(),
        wishes: Vec::new(),
        slow: false,
    };
    seat.tell(vec![Told::Screen(screen(1280, 760, Size::Desktop))]);
    assert!(!seat.scene.bar.shown && seat.scene.dock.items.is_empty());
    seat.tell(vec![Told::Facts(Box::new(facts()))]);
    seat.does(Did::Press {
        id: "dock.app.library".into(),
        with: With::default(),
    });
    // The file of the last time has not been read. Nothing may replace it.
    assert_eq!(seat.keeps(), Kept::default());
    let layout = Layout {
        taskbar: vec!["wallet".into()],
        ..Layout::default()
    };
    seat.tell(vec![Told::Kept(Box::new(Kept {
        layout: Some(layout),
        ..Kept::default()
    }))]);
    assert!(seat.dock().contains(&"dock.app.wallet"));
    assert_eq!(seat.windows(), ["library"]);
}

#[test]
fn a_message_that_cannot_be_read_changes_nothing() {
    let mut seat = Seat::new();
    for bytes in [
        &b""[..],
        b"{}",
        br#"{"home_desk":{"page":"tab-1","turn":9}}"#,
        b"\xff",
    ] {
        assert!(seat.view.answer(bytes).is_none());
    }
    seat.press("dock.app.library");
    assert_eq!(seat.windows(), ["library"]);
}

#[test]
fn every_tab_has_its_own_desktop_and_a_turn_happens_once() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    let first = (seat.turn, seat.scene.clone());
    (seat.page, seat.turn) = ("tab-2", 0);
    seat.tell(vec![
        Told::Screen(screen(1280, 760, Size::Desktop)),
        Told::Facts(Box::new(facts())),
        Told::Kept(Box::default()),
    ]);
    assert!(seat.windows().is_empty());
    (seat.page, seat.turn) = ("tab-1", first.0);
    seat.tell(vec![]);
    assert_eq!(seat.scene.windows, first.1.windows);
    // Home did not hear the answer and sends the same turn again.
    seat.press("grow.w1");
    seat.turn -= 1;
    seat.does(Did::Press {
        id: "grow.w1".into(),
        with: With::default(),
    });
    assert_eq!(seat.window("library").placed, Placed::FullScreen);
    // A view that was started again says that it knows nothing.
    seat.view = View::default();
    seat.tell(vec![]);
    assert!(seat.scene.lost && seat.scene.windows.is_empty());
    seat.turn = 0;
    seat.tell(vec![
        Told::Screen(screen(1280, 760, Size::Desktop)),
        Told::Facts(Box::new(facts())),
    ]);
    assert!(!seat.scene.lost && seat.scene.bar.shown);
}

// -- windows -----------------------------------------------------------------

#[test]
fn a_dock_icon_opens_an_app_then_puts_its_window_away_and_brings_it_back() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    let window = seat.window("library").clone();
    assert!(window.shown && window.focused && window.moves);
    assert_eq!(window.chrome, Chrome::Sidebar);
    assert_eq!(window.place, Rect::new(120, 8, 1040, 664));
    assert_eq!(seat.scene.focus.as_deref(), Some(window.id.as_str()));
    let item = |seat: &Seat| {
        let mut items = seat.scene.dock.items.iter();
        items.find(|i| i.id == "dock.app.library").unwrap().clone()
    };
    assert!(item(&seat).active && item(&seat).open == 1);
    seat.press("dock.app.library");
    assert!(!seat.window("library").shown && seat.front().is_none());
    seat.press("dock.app.library");
    assert!(seat.window("library").shown);
    assert_eq!(seat.scene.windows.len(), 1);
    assert_eq!(seat.window("library").id, window.id);
}

#[test]
fn closing_a_window_ends_its_app_and_gives_the_next_one_the_keyboard() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.press("dock.app.system");
    assert_eq!(seat.front(), Some("system"));
    seat.press("close.w2");
    assert!(seat.wishes.contains(&Want::Close { id: "w2".into() }));
    assert_eq!(seat.windows(), ["library"]);
    assert_eq!(seat.front(), Some("library"));
    assert_eq!(seat.scene.focus.as_deref(), Some("w1"));
}

/// Browser can take long to end. Whoever writes in Search meanwhile goes on.
#[test]
fn a_window_that_ends_late_takes_no_keyboard_from_where_a_person_writes() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.press("dock.app.browser");
    let id = seat.window("browser").id.clone();
    seat.slow = true;
    seat.press(&format!("close.{id}"));
    seat.key(Key::Search);
    assert_eq!(seat.windows(), ["library", "browser"], "it still closes");
    assert_eq!(seat.scene.focus.as_deref(), Some("search.text"));
    let before = seat.scene.focus_turn;
    let now = ContentNow::Gone;
    seat.tell(vec![Told::Content { id, now }]);
    assert_eq!(seat.windows(), ["library"]);
    let focus = (seat.scene.focus.as_deref(), seat.scene.focus_turn);
    assert_eq!(focus, (Some("search.text"), before));
    // From there it goes to the window that is left, not to the one that ended.
    seat.key(Key::Escape);
    let library = seat.window("library").id.clone();
    assert_eq!(seat.scene.focus, Some(library));
}

#[test]
fn a_browser_that_is_still_closing_keeps_its_window_and_can_try_again() {
    // The page does not say yet that it is gone.
    let turn = |turn, told| Turn {
        page: "tab-1".into(),
        turn,
        told,
    };
    let press = |id: &str| {
        Told::Did(Did::Press {
            id: id.into(),
            with: With::default(),
        })
    };
    let mut view = Desk::new();
    view.take(turn(
        1,
        vec![
            Told::Screen(screen(1280, 760, Size::Desktop)),
            Told::Facts(Box::new(facts())),
            press("dock.app.browser"),
        ],
    ));
    view.take(turn(50, vec![press("close.w1")]));
    let scene = view.scene();
    assert_eq!(scene.windows[0].closing, Closing::Waiting);
    assert_eq!(scene.wishes.len(), 1);
    // A second press asks no second time.
    view.take(turn(51, vec![press("close.w1")]));
    assert_eq!(view.scene().wishes.len(), 1);
    let id = String::from("w1");
    let stays = Told::Content {
        id,
        now: ContentNow::Stays,
    };
    view.take(turn(52, vec![stays]));
    assert_eq!(view.scene().windows[0].closing, Closing::Again);
    view.take(turn(53, vec![press("close.w1")]));
    assert_eq!(view.scene().wishes.len(), 2);
}

#[test]
fn a_window_that_asks_about_unsaved_text_is_seen_before_the_next_close_loses_it() {
    let mut seat = Seat::new();
    seat.press("dock.app.system");
    seat.press("dock.app.library");
    seat.menu("dock.app.system");
    seat.press("context.none");
    let seen = |seat: &Seat| {
        let shown = seat.scene.windows.iter().filter(|window| window.shown);
        shown.map(|window| window.id.clone()).collect::<Vec<_>>()
    };
    assert_eq!(seen(&seat), ["w2"], "System is put away");
    seat.slow = true;
    seat.menu("dock.app.system");
    seat.press("context.close-all");
    seat.tell(vec![Told::Content {
        id: "w1".into(),
        now: ContentNow::Unsaved,
    }]);
    assert_eq!(seen(&seat), ["w2", "w1"], "its words are seen");
    let window = seat.scene.windows.last().unwrap();
    assert!(window.focused);
    assert_eq!(window.closing, Closing::Unsaved);
    assert_eq!(seat.scene.focus.as_deref(), Some("w1"));
    // The next press asks Home's page again, which knows what was written since.
    seat.wishes.clear();
    seat.press("close.w1");
    assert!(seat.wishes.contains(&Want::Close { id: "w1".into() }));
}

#[test]
fn an_unsaved_reply_keeps_the_apps_filter_and_keyboard() {
    let mut seat = Seat::new();
    seat.press("dock.app.system");
    seat.press("dock.apps");
    seat.does(Did::Type {
        id: "apps.text".into(),
        text: "sys".into(),
    });
    seat.menu("app.system");
    seat.slow = true;
    seat.press("context.close-all");
    assert_eq!(seat.window("system").closing, Closing::Waiting);
    let focus = (seat.scene.focus.clone(), seat.scene.focus_turn);
    seat.tell(vec![Told::Content {
        id: seat.window("system").id.clone(),
        now: ContentNow::Unsaved,
    }]);
    assert_eq!(seat.panel().kind, PanelKind::Apps);
    assert_eq!(seat.panel().field.as_ref().unwrap().text, "sys");
    assert_eq!((seat.scene.focus.clone(), seat.scene.focus_turn), focus);
    assert_eq!(seat.window("system").closing, Closing::Unsaved);
    seat.key(Key::Escape);
    assert!(seat.window("system").shown);
}

#[test]
fn system_keeps_its_app_and_reuses_its_page_even_after_restore() {
    let mut seat = Seat::new();
    seat.press("dock.app.system");
    let open = |seat: &mut Seat, ticket| {
        seat.tell(vec![Told::Asked(Asked {
            app: "system".into(),
            title: String::new(),
            start: Start::Settings(SettingsPage::Page(ticket)),
            own_window: false,
        })]);
    };
    open(&mut seat, 1);
    assert_eq!(seat.windows(), ["system", "system"]);
    assert_eq!(seat.scene.windows[0].start, Start::Nothing);
    open(&mut seat, 2);
    assert!(seat.wishes.contains(&Want::Turn {
        id: "w2".into(),
        start: Start::Settings(SettingsPage::Page(2)),
    }));
    // The menu of its icon leads there too, and to the same window.
    seat.menu("dock.app.system");
    seat.press("context.passkeys");
    assert_eq!(seat.windows(), ["system", "system"]);
    assert!(seat.wishes.contains(&Want::Turn {
        id: "w2".into(),
        start: Start::Settings(SettingsPage::Passkeys),
    }));
    let mut again = Seat::with(facts(), screen(1280, 760, Size::Desktop), seat.keeps());
    assert_eq!(again.windows(), ["system", "system"]);
    open(&mut again, 3);
    assert_eq!(again.windows(), ["system", "system"]);
    assert!(again.wishes.contains(&Want::Turn {
        id: "w2".into(),
        start: Start::Settings(SettingsPage::Page(3)),
    }));
}

#[test]
fn an_app_says_how_many_windows_it_wants() {
    let mut seat = Seat::new();
    let open = |seat: &mut Seat, id: &str, start: Start| {
        seat.tell(vec![Told::Asked(Asked {
            app: id.into(),
            title: String::new(),
            start,
            own_window: false,
        })]);
    };
    // One window: the open one shows the new thing.
    open(&mut seat, "people", Start::Nothing);
    open(&mut seat, "people", Start::Ticket(4));
    assert_eq!(seat.windows(), ["people"]);
    assert!(seat.wishes.contains(&Want::Turn {
        id: "w1".into(),
        start: Start::Ticket(4)
    }));
    // Used again for a plain opening, a new one for a file.
    open(&mut seat, "library", Start::Nothing);
    open(&mut seat, "library", Start::Nothing);
    open(&mut seat, "library", Start::Ticket(5));
    let library = |seat: &Seat| seat.windows().iter().filter(|w| **w == "library").count();
    assert_eq!(library(&seat), 2);
    // Many: each opening is a new one, and their names tell them apart.
    open(&mut seat, "documents", Start::Ticket(6));
    open(&mut seat, "documents", Start::Ticket(7));
    assert_eq!(seat.window("documents").title, "Documents 2");
    // A chat goes to the open Chat.
    open(&mut seat, "chat-room", Start::Nothing);
    open(&mut seat, "chat-room", Start::Ticket(8));
    assert_eq!(
        seat.windows().iter().filter(|w| **w == "chat-room").count(),
        1
    );
    // The Browser has one live page.
    open(&mut seat, "browser", Start::Nothing);
    open(&mut seat, "browser", Start::Ticket(9));
    assert_eq!(
        seat.windows().iter().filter(|w| **w == "browser").count(),
        1
    );
}

/// Chat can still wait to bring the window of a conversation forward. A plain
/// opening after that is what the person wants now, also when Chat is in front.
#[test]
fn a_plain_opening_of_chat_reaches_chat_also_when_it_is_in_front() {
    let plain = |wants: &[Want]| {
        let turn = Want::Turn {
            id: "w1".into(),
            start: Start::Nothing,
        };
        wants.iter().filter(|want| **want == turn).count()
    };
    let open = |app: &str| {
        Told::Asked(Asked {
            app: app.into(),
            title: String::new(),
            start: Start::Nothing,
            own_window: false,
        })
    };
    let mut seat = Seat::new();
    seat.tell(vec![open("chat-room")]);
    assert_eq!(plain(&seat.wishes), 0, "a new window begins with nothing");
    seat.tell(vec![open("chat-room")]);
    assert_eq!(seat.front(), Some("chat-room"));
    assert_eq!(plain(&seat.wishes), 1);
    // On a phone the Dock does not put it away.
    let mut phone = Seat::phone();
    phone.press("dock.app.chat-room");
    phone.press("dock.app.chat-room");
    assert_eq!(phone.front(), Some("chat-room"));
    assert_eq!(plain(&phone.wishes), 1);
    // Another app has nothing to leave.
    let mut other = Seat::new();
    other.tell(vec![open("people")]);
    other.tell(vec![open("people")]);
    assert_eq!(plain(&other.wishes), 0);
}

#[test]
fn a_file_choice_for_another_app_is_a_window_of_its_own_and_is_not_kept() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.tell(vec![Told::Asked(Asked {
        app: "library".into(),
        title: "Choose a file".into(),
        start: Start::Ticket(1),
        own_window: true,
    })]);
    assert_eq!(seat.scene.windows.len(), 2);
    assert_eq!(seat.keeps().session.unwrap().windows.len(), 1);
    // An ordinary opening does not take the choice away from the other app.
    seat.tell(vec![Told::Asked(Asked {
        app: "library".into(),
        title: String::new(),
        start: Start::Nothing,
        own_window: false,
    })]);
    assert_eq!(seat.scene.windows.len(), 2);
    // Two windows with names of their own need no number.
    assert_eq!(seat.window("library").title, "Library");
}

#[test]
fn an_app_opens_a_window_more_and_counts_on_its_icon() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    let says = |id: &str, now: ContentNow| Told::Content { id: id.into(), now };
    seat.tell(vec![says("w1", ContentNow::Counts(3))]);
    let badge = |seat: &Seat| {
        let mut items = seat.scene.dock.items.iter();
        let item = items.find(|item| item.id == "dock.app.library").unwrap();
        (item.badge.clone(), item.open)
    };
    assert_eq!(badge(&seat), ("3".into(), 1));
    seat.tell(vec![Told::Asked(Asked {
        app: "library".into(),
        title: "Second — Library".into(),
        start: Start::Ticket(1),
        own_window: true,
    })]);
    assert_eq!(badge(&seat), ("3".into(), 2));
    // Each has its own name, so neither needs a number.
    let titles: Vec<_> = seat
        .scene
        .windows
        .iter()
        .map(|w| w.title.as_str())
        .collect();
    assert_eq!(titles, ["Library", "Second — Library"]);
    // The app opens it again itself.
    assert_eq!(seat.keeps().session.unwrap().windows.len(), 1);
    seat.tell(vec![
        says("w2", ContentNow::Gone),
        says("w1", ContentNow::Counts(0)),
    ]);
    assert_eq!(badge(&seat), (String::new(), 1));
}

#[test]
fn an_app_that_does_not_start_says_so_in_its_window_and_can_be_tried_again() {
    let mut seat = Seat::new();
    seat.press("dock.app.wallet");
    seat.tell(vec![Told::Content {
        id: "w1".into(),
        now: ContentNow::Refused {
            words: "This app is too large to open.".into(),
            again: true,
        },
    }]);
    let note = seat.window("wallet").note.clone().unwrap();
    assert_eq!(note.text, "This app is too large to open.");
    assert_eq!(note.again.unwrap().id, "again.w1");
    assert_eq!(note.title, "It did not open");
    seat.press("again.w1");
    assert!(seat.window("wallet").note.is_none());
    assert!(seat.wishes.contains(&Want::Again { id: "w1".into() }));
}

#[test]
fn a_press_on_what_was_behind_brings_it_also_when_it_came_by_itself() {
    let press = |id: &str, behind| {
        Told::Did(Did::Press {
            id: id.into(),
            with: With {
                behind,
                ..With::default()
            },
        })
    };
    let asked = |app: &str| {
        Told::Asked(Asked {
            app: app.into(),
            title: String::new(),
            start: Start::Nothing,
            own_window: false,
        })
    };
    // Home brings the app forward just before the press gets here.
    let mut seat = Seat::new();
    seat.press("dock.app.marketplace");
    seat.press("dock.app.library");
    assert_eq!(seat.front(), Some("library"));
    seat.tell(vec![
        asked("marketplace"),
        press("dock.app.marketplace", true),
    ]);
    assert_eq!(seat.front(), Some("marketplace"));
    assert!(seat.window("marketplace").shown);
    // Who saw it in front puts it away.
    seat.tell(vec![press("dock.app.marketplace", false)]);
    assert!(!seat.window("marketplace").shown);
    // The same for what comes beside the windows, and for the room.
    let rail = |seat: &Seat, id: &str| {
        let mut rails = seat.scene.rails.iter();
        rails.any(|rail| rail.id == id && rail.shown)
    };
    for (app, button, id) in [
        ("inbox", "bar.inbox", "inbox"),
        ("wallet", "bar.wallet", "wallet"),
        ("assistant", "dock.assistant", "room"),
    ] {
        let mut seat = Seat::new();
        seat.press(button);
        assert!(rail(&seat, id), "{app} is there");
        seat.tell(vec![press(button, true)]);
        assert!(rail(&seat, id), "{app} came by itself and stays");
        seat.tell(vec![press(button, false)]);
        assert!(!rail(&seat, id), "{app} goes");
    }
}

#[test]
fn an_app_that_ended_says_so_where_it_was_and_opens_again() {
    let told = |id: &str, now| vec![Told::Content { id: id.into(), now }];
    let refused = |words: &str| ContentNow::Refused {
        words: words.into(),
        again: true,
    };
    let open = || ContentNow::Open {
        title: String::new(),
    };
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.tell(told("w1", ContentNow::Opening));
    seat.tell(told("w1", open()));
    seat.tell(told("w1", refused("The app ended: it ran out of memory.")));
    let note = seat.window("library").note.clone().unwrap();
    assert_eq!(note.title, "It has ended");
    assert_eq!(note.text, "The app ended: it ran out of memory.");
    let again = note.again.unwrap();
    assert_eq!(
        (again.id.as_str(), again.label.as_str()),
        ("again.w1", "Open again")
    );
    // The next start is a start: what goes wrong then did not open.
    seat.press("again.w1");
    seat.tell(told("w1", ContentNow::Opening));
    seat.tell(told("w1", refused("Home is busy.")));
    let note = seat.window("library").note.clone().unwrap();
    assert_eq!(note.title, "It did not open");
    assert_eq!(note.again.unwrap().label, "Try again");
}

#[test]
fn windows_go_to_edges_corners_and_their_old_place() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    let free = Rect::new(100, 60, 700, 500);
    seat.does(Did::Place {
        id: "w1".into(),
        to: free,
    });
    let snap = seat.scene.desk.snaps[0].clone();
    seat.does(Did::Drop {
        id: "window.w1".into(),
        on: Some(snap.id),
        x: 3,
        y: 3,
    });
    let window = seat.window("library");
    assert_eq!((window.placed, window.place), (Placed::Nw, snap.to));
    assert_eq!(window.free, free);
    seat.key(Key::SnapRight);
    assert_eq!(seat.window("library").placed, Placed::Right);
    seat.key(Key::Grow);
    assert_eq!(seat.window("library").placed, Placed::Maximized);
    seat.key(Key::Shrink);
    assert_eq!(seat.window("library").place, free);
    seat.does(Did::Double {
        id: "window.w1".into(),
    });
    assert_eq!(seat.window("library").placed, Placed::Maximized);
    seat.does(Did::Double {
        id: "window.w1".into(),
    });
    assert_eq!(seat.window("library").place, free);
    // On a smaller screen everything is still in reach.
    seat.tell(vec![Told::Screen(screen(500, 400, Size::Tablet))]);
    let window = seat.window("library");
    assert!(window.place.x < 500 && window.place.w <= 484, "{window:?}");
}

#[test]
fn the_keys_go_through_the_windows() {
    let mut seat = Seat::new();
    for app in ["library", "system", "wallet"] {
        seat.press(&format!("dock.app.{app}"));
    }
    seat.key(Key::Cycle);
    assert_eq!(seat.front(), Some("library"));
    // The switcher starts at the window used before this one.
    seat.key(Key::Switch);
    assert_eq!(seat.panel().kind, PanelKind::Switcher);
    assert_eq!(seat.panel().chosen.as_deref(), Some("window.w3"));
    seat.key(Key::Switch);
    seat.key(Key::SwitchDone);
    assert_eq!(seat.front(), Some("system"));
    assert!(seat.scene.panels.is_empty());
    seat.key(Key::Minimize);
    assert!(!seat.window("system").shown);
    seat.key(Key::Close);
    assert_eq!(seat.scene.windows.len(), 2);
}

#[test]
fn the_window_menu_places_two_apps_without_a_shortcut() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.press("bar.menu.1");
    let labels = [
        "Minimize",
        "Full Screen",
        "",
        "Fill the Desktop",
        "Left Half",
        "Right Half",
        "Move",
        "Resize",
        "",
        "Move to New Desktop",
    ];
    assert_eq!(seat.labels(), labels);
    seat.press("menu.1.4.__window-left");
    seat.press("dock.app.system");
    seat.press("bar.menu.1");
    seat.press("menu.1.5.__window-right");
    assert_eq!(seat.window("library").placed, Placed::Left);
    assert_eq!(seat.window("system").placed, Placed::Right);
    assert_eq!(seat.scene.say, "System fills the right half");
    // What it is already cannot be asked for once more.
    seat.press("bar.menu.1");
    assert!(!seat.sees("menu.1.5.__window-right"));
    seat.press("menu.1.3.__window-fill");
    assert_eq!(seat.window("system").placed, Placed::Maximized);
    seat.press("bar.menu.1");
    assert!(seat.labels().contains(&"Put Back".to_string()));
    seat.press("menu.1.9.__window-to:new");
    assert_eq!(seat.scene.say, "System is on Desktop 2");
    assert!(seat.window("system").shown && !seat.window("library").shown);
    seat.press("bar.menu.1");
    let back = seat.panel().parts[0].cells[9].clone();
    assert_eq!(back.label, "Move to Desktop");
    seat.press(&back.id);
    assert!(seat.window("system").shown && seat.window("library").shown);
    seat.press("bar.menu.1");
    seat.press("menu.1.1.__window-full-screen");
    seat.press("bar.menu.1");
    assert_eq!(seat.labels(), ["Exit Full Screen"]);
    seat.press("menu.1.0.__window-full-screen");
    seat.press("bar.menu.1");
    seat.press("menu.1.0.__window-minimize");
    assert!(!seat.window("system").shown);
}

#[test]
fn a_command_of_an_app_goes_to_that_app() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    // Without a menu of its own it has the one of every window.
    seat.press("bar.menu.0");
    assert_eq!(seat.labels(), ["New Window", "", "Close Window"]);
    let item = |label: &str, command: &str| AppMenuItem {
        label: label.into(),
        command: command.into(),
        enabled: true,
    };
    seat.tell(vec![Told::Menus {
        id: "w1".into(),
        menus: vec![
            AppMenu {
                title: "File".into(),
                items: vec![item("New Folder", "new-folder")],
            },
            AppMenu {
                title: "View".into(),
                items: vec![item("As List", "as-list")],
            },
        ],
    }]);
    assert_eq!(seat.labels(), ["New Window", "", "New Folder"]);
    // The pointer goes over to the next menu.
    seat.does(Did::Over {
        id: "bar.menu.1".into(),
    });
    assert_eq!(seat.labels(), ["As List"]);
    seat.press("menu.1.0.as-list");
    assert!(seat.wishes.contains(&Want::Command {
        id: "w1".into(),
        command: "as-list".into()
    }));
    assert!(seat.scene.panels.is_empty());
    seat.press("bar.menu.0");
    seat.press("menu.0.0.__new-window");
    assert_eq!(seat.scene.windows.len(), 2);

    // A press on a menu that the app has changed meanwhile does nothing.
    seat.press("window.w1");
    let asked = seat.wishes.len();
    seat.does(Did::Press {
        id: "menu.1.0.as-grid".into(),
        with: With::default(),
    });
    assert_eq!(seat.wishes.len(), asked);
}

// -- spaces ------------------------------------------------------------------

#[test]
fn a_full_screen_is_a_space_and_its_end_leads_to_the_next_one() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.press("dock.app.system");
    seat.press("grow.w2");
    assert_eq!(seat.scene.space.kind, SpaceKind::Window);
    assert_eq!(seat.window("system").place, Rect::new(0, 0, 1280, 760));
    assert!(!seat.window("library").shown && seat.scene.dock.tucked);
    // Room, desktop, window.
    assert_eq!((seat.scene.space.at, seat.scene.space.of), (2, 3));
    seat.key(Key::SpaceBefore);
    assert_eq!(seat.scene.space.kind, SpaceKind::Desktop);
    assert!(seat.window("library").shown && !seat.window("system").shown);
    seat.key(Key::SpaceNext);
    seat.key(Key::Close);
    assert_eq!(seat.scene.space.kind, SpaceKind::Desktop);
    assert_eq!(seat.front(), Some("library"));
    seat.press("grow.w1");
    seat.press("grow.w1");
    assert_eq!(seat.window("library").placed, Placed::Free);
    assert_eq!(seat.scene.space.kind, SpaceKind::Desktop);
}

#[test]
fn a_new_window_leaves_the_full_screen_and_a_dock_icon_finds_its_space() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.press("grow.w1");
    seat.press("dock.app.system");
    assert_eq!(seat.scene.space.kind, SpaceKind::Desktop);
    assert_eq!(seat.front(), Some("system"));
    seat.press("dock.app.library");
    assert_eq!(seat.scene.space.kind, SpaceKind::Window);
    assert_eq!(seat.front(), Some("library"));
}

#[test]
fn desktops_are_added_filled_moved_and_closed_without_losing_a_window() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.press("dock.app.system");
    seat.press("bar.overview");
    let tiles = seat.scene.windows.iter().filter(|w| w.tile.is_some());
    assert_eq!(tiles.count(), 2);
    seat.press("space-add");
    let added = seat
        .cells()
        .filter(|cell| cell.id.starts_with("space.desk-"));
    let added = added.map(|cell| cell.id.clone()).next().unwrap();
    seat.does(Did::Drop {
        id: "window.w1".into(),
        on: Some(added.clone()),
        x: 0,
        y: 0,
    });
    assert_eq!(format!("space.{}", seat.scene.space.id), added);
    assert!(seat.window("library").shown && !seat.window("system").shown);
    let names = |seat: &Seat| -> Vec<String> {
        let parts = &seat.panel().parts;
        let cells = parts[0].cells.iter();
        let spaces = cells.filter(|cell| cell.id.starts_with("space."));
        spaces.map(|cell| cell.label.clone()).collect()
    };
    if seat.scene.panels.is_empty() {
        seat.press("bar.overview");
    }
    assert_eq!(names(&seat), ["Assistant", "Desktop", "Desktop 2"]);
    seat.does(Did::Drop {
        id: added.clone(),
        on: Some("space.desktop".into()),
        x: 0,
        y: 0,
    });
    assert_eq!(names(&seat), ["Assistant", "Desktop 2", "Desktop"]);
    let close = added.replace("space.", "space-close.");
    seat.press(&close);
    assert_eq!(names(&seat), ["Assistant", "Desktop"]);
    assert!(seat.window("library").shown && seat.window("system").shown);
}

#[test]
fn the_assistant_has_a_room_that_goes_on_while_nobody_is_in_it() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.press("dock.assistant");
    assert_eq!(seat.scene.space.kind, SpaceKind::Room);
    let room = |seat: &Seat| {
        let mut rails = seat.scene.rails.iter();
        rails.find(|rail| rail.id == "room").cloned()
    };
    assert!(room(&seat).unwrap().shown && !seat.window("library").shown);
    seat.press("room.close");
    // Its content stays, so an answer that is being written is not lost.
    assert!(!room(&seat).unwrap().shown);
    assert_eq!(seat.front(), Some("library"));
    seat.tell(vec![Told::Asked(Asked {
        app: "assistant".into(),
        title: String::new(),
        start: Start::Ticket(3),
        own_window: false,
    })]);
    assert!(seat.wishes.contains(&Want::Turn {
        id: "room".into(),
        start: Start::Ticket(3)
    }));
    seat.key(Key::Escape);
    assert_eq!(seat.scene.space.kind, SpaceKind::Desktop);
}

// -- the next time -----------------------------------------------------------

#[test]
fn the_next_start_brings_everything_back() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.does(Did::Place {
        id: "w1".into(),
        to: Rect::new(70, 80, 600, 400),
    });
    seat.press("dock.app.system");
    seat.key(Key::SnapLeft);
    seat.open_file();
    seat.press("away.w3");
    seat.press("dock.app.wallet");
    seat.press("grow.w4");
    let kept = seat.keeps();
    // The page writes and reads a file between the two.
    let file = serde_json::to_string(&kept).unwrap();
    let kept: Kept = serde_json::from_str(&file).unwrap();
    let again = Seat::with(facts(), screen(1280, 760, Size::Desktop), kept);
    // What was put away does not start again by itself.
    assert_eq!(again.windows(), ["library", "system", "wallet"]);
    assert_eq!(again.window("library").place, Rect::new(70, 80, 600, 400));
    assert_eq!(again.window("system").placed, Placed::Left);
    assert_eq!(again.window("wallet").placed, Placed::FullScreen);
    assert_eq!(again.scene.space.kind, SpaceKind::Window);
    assert_eq!(again.front(), Some("wallet"));
    assert_eq!(again.window("library").start, Start::Kept("w1".into()));
    assert!(again.keeps().layout.is_none(), "nothing changed");
}

/// Documents put away, and Marketplace in front of it. As the page does it, the
/// kept windows have other names the next time.
fn with_documents_put_away() -> (Kept, KeptWindow) {
    let mut seat = Seat::new();
    seat.open_file();
    seat.does(Did::Place {
        id: "w1".into(),
        to: Rect::new(70, 80, 600, 400),
    });
    seat.press("away.w1");
    seat.press("dock.app.marketplace");
    let mut kept = seat.keeps();
    let windows = &mut kept.session.as_mut().unwrap().windows;
    for (at, window) in windows.iter_mut().enumerate() {
        window.id = format!("kept-{at}");
    }
    let documents = windows.iter().find(|w| w.target == "documents").cloned();
    (kept, documents.unwrap())
}

#[test]
fn a_window_that_was_put_away_is_kept_until_the_person_wants_it() {
    let (kept, documents) = with_documents_put_away();
    assert!(documents.hidden);
    let file = kept.session.clone();
    let mut again = Seat::with(facts(), screen(1280, 760, Size::Desktop), kept);
    let written = |seat: &Seat| {
        let windows = seat.keeps().session.unwrap().windows;
        let mut documents = windows.into_iter().filter(|w| w.target == "documents");
        (documents.next(), documents.count())
    };
    // Its app does not run, and the file still has the window as it was.
    assert_eq!(again.windows(), ["marketplace"]);
    assert_eq!(written(&again), (Some(documents.clone()), 0));
    again.press("bar.overview");
    let put_away = again.panel().parts.last().unwrap().clone();
    assert_eq!(put_away.label, "Put away");
    assert_eq!(put_away.cells[0].label, "Documents");
    // The person brings it back: the same window, with what it starts with.
    again.press(&put_away.cells[0].id);
    let window = again.window("documents");
    assert!(window.shown && window.focused);
    assert_eq!(window.start, Start::Kept(documents.id.clone()));
    assert_eq!(window.place, Rect::new(70, 80, 600, 400));
    // Now it is a window like others: put away again, its app goes on.
    let id = window.id.clone();
    again.press(&format!("away.{id}"));
    assert!(!again.window("documents").shown);
    let (kept, more) = written(&again);
    assert_eq!(
        (kept.map(|w| (w.id, w.hidden)), more),
        (Some((id, true)), 0)
    );

    // A person who never looks for it still has it after many starts.
    let nothing_runs = Session {
        windows: vec![documents.clone()],
        ..file.unwrap()
    };
    let kept = Kept {
        session: Some(nothing_runs),
        ..Kept::default()
    };
    let mut seat = Seat::with(facts(), screen(1280, 760, Size::Desktop), kept);
    assert!(seat.windows().is_empty());
    seat.press("dock.app.system");
    assert_eq!(written(&seat), (Some(documents), 0));
    // Closed from its icon in the Dock, it is gone for good.
    seat.menu("dock.app.documents");
    seat.press("context.close-all");
    assert_eq!(written(&seat), (None, 0));
}

#[test]
fn the_dock_and_other_apps_find_a_window_that_was_put_away() {
    let (kept, documents) = with_documents_put_away();
    let mut again = Seat::with(facts(), screen(1280, 760, Size::Desktop), kept.clone());
    again.press("dock.app.documents");
    assert_eq!(again.windows(), ["marketplace", "documents"]);
    let mut two = kept.clone();
    two.session.as_mut().unwrap().windows.push(KeptWindow {
        id: "kept-9".into(),
        ..documents
    });
    let mut again = Seat::with(facts(), screen(1280, 760, Size::Desktop), two);
    again.menu("dock.app.documents");
    again.press("context.all");
    assert_eq!(again.windows(), ["documents", "marketplace", "documents"]);
    assert_eq!(again.front(), Some("documents"));

    // People was put away while it had the whole screen, as an older file can
    // say. Then somebody wants to see one contact: People starts with that.
    let mut kept = kept;
    let windows = &mut kept.session.as_mut().unwrap().windows;
    windows[0].target = "people".into();
    windows[0].fullscreen_stage = true;
    let mut again = Seat::with(facts(), screen(1280, 760, Size::Desktop), kept);
    assert_eq!(again.scene.space.of, 2, "the Assistant and one desktop");
    again.tell(vec![Told::Asked(Asked {
        app: "people".into(),
        title: String::new(),
        start: Start::Ticket(7),
        own_window: false,
    })]);
    assert_eq!(again.windows(), ["marketplace", "people"]);
    assert_eq!(again.window("people").start, Start::Ticket(7));
    let turned = |want: &Want| matches!(want, Want::Turn { .. });
    assert!(!again.wishes.iter().any(turned), "no app runs that could");
}

/// Only the view was started again. The apps in the windows still run, and so
/// does the one that the person had put away.
#[test]
fn a_view_that_starts_again_finds_the_apps_that_run() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.press("dock.app.system");
    seat.press("away.w2");
    let mut kept = seat.keeps();
    let session = kept.session.as_mut().unwrap();
    for window in &mut session.windows {
        window.id = format!("live-{}", window.id);
    }
    let again = Seat::with(facts(), screen(1280, 760, Size::Desktop), kept);
    let shown = |app: &str| (again.window(app).shown, again.window(app).start.clone());
    assert_eq!(shown("library"), (true, Start::Kept("live-w1".into())));
    assert_eq!(shown("system"), (false, Start::Kept("live-w2".into())));
    assert_eq!(again.front(), Some("library"));
}

#[test]
fn a_desktop_that_the_page_of_2_0_2_kept_is_the_same_desktop() {
    let layout = r#"{"taskbar":["library","gone-app","wallet"],
        "desktop":{"library":{"x":300,"y":220},"object:localhost://Users/self/Desktop/a.md":{"x":12,"y":12}},
        "desktopLabels":{"library":"My files"},
        "desktopHidden":["assistant","browser","chat-room","documents","inbox","marketplace","people","system","wallet","gba-ucity"],
        "desktopIconsVisible":true}"#;
    let window = KeptWindow {
        id: "k0".into(),
        target: "library".into(),
        active: true,
        snap: "right".into(),
        desktop_space_id: "desk-abc".into(),
        x: 1,
        y: 2,
        width: 640,
        height: 480,
        ..KeptWindow::default()
    };
    let session = Session {
        windows: vec![
            KeptWindow {
                target: "gone-app".into(),
                ..window.clone()
            },
            window,
        ],
        desktops: vec!["desk-abc".into()],
        active_stage: "desk-abc".into(),
        space_order: vec!["desktop".into(), "desk-abc".into(), "fs:gone:".into()],
    };
    let kept = Kept {
        layout: serde_json::from_str(layout).unwrap(),
        session: Some(session),
        recent: vec!["wallet".into()],
    };
    let mut seat = Seat::with(facts(), screen(1280, 760, Size::Desktop), kept);
    let icon = &seat.scene.icons[0];
    assert_eq!(
        (icon.label.as_str(), icon.x, icon.y),
        ("My files", 300, 220)
    );
    assert_eq!(
        seat.dock()[2..5],
        ["dock.app.library", "dock.app.wallet", "dock.bin"]
    );
    assert_eq!(seat.scene.space.id, "desk-abc");
    assert_eq!(seat.window("library").placed, Placed::Right);
    // The place of an app that is not here now is still kept for it.
    seat.menu("dock.app.wallet");
    seat.press("context.unpin");
    let layout = seat.keeps().layout.unwrap();
    assert_eq!(layout.taskbar, ["library", "gone-app"]);
}

// -- icons and the Dock ------------------------------------------------------

#[test]
fn an_icon_can_be_put_out_renamed_moved_and_taken_away() {
    let mut seat = Seat::new();
    seat.does(Did::Drop {
        id: "dock.app.library".into(),
        on: None,
        x: 500,
        y: 300,
    });
    let icon = |seat: &Seat, id: &str| {
        let mut icons = seat.scene.icons.iter();
        icons.find(|icon| icon.id == id).cloned()
    };
    let library = icon(&seat, "icon.library").unwrap();
    assert_eq!((library.x, library.y), (492, 324));
    // It stands in the Dock as before.
    assert!(seat.dock().contains(&"dock.app.library"));
    seat.menu("icon.library");
    seat.press("context.rename");
    assert!(icon(&seat, "icon.library").unwrap().editing);
    assert_eq!(seat.scene.focus.as_deref(), Some("name.library"));
    seat.does(Did::Send {
        id: "name.library".into(),
        text: "  My   files ".into(),
    });
    let renamed = icon(&seat, "icon.library").unwrap();
    assert!(renamed.label == "My files" && !renamed.editing);
    let file = "icon.object:localhost://Users/self/Desktop/a.md";
    seat.does(Did::Sweep {
        ids: vec![file.into(), "icon.library".into()],
    });
    let before = icon(&seat, file).unwrap();
    seat.does(Did::Drop {
        id: "icon.library".into(),
        on: None,
        x: library.x + 96,
        y: library.y,
    });
    let after = icon(&seat, file).unwrap();
    assert_eq!((after.x - before.x, after.y - before.y), (96, 0));
    seat.menu("icon.library");
    assert_eq!(seat.labels()[0], "Open 2 Items");
    seat.press("context.clear");
    seat.menu("icon.library");
    seat.press("context.icon-off");
    assert!(icon(&seat, "icon.library").is_none());
    seat.menu("icon.nothing-here");
}

#[test]
fn a_press_selects_an_icon_and_two_presses_or_a_finger_open_it() {
    let mut seat = Seat::new();
    let file = "icon.object:localhost://Users/self/Desktop/a.md";
    seat.press(file);
    assert!(seat.scene.icons[0].selected && seat.scene.windows.is_empty());
    seat.key(Key::Peek);
    assert_eq!(seat.panel().kind, PanelKind::Peek);
    seat.press("peek.open");
    let start = Start::Thing {
        id: "localhost://Users/self/Desktop/a.md".into(),
        r#use: ThingUse::Open,
    };
    assert_eq!(seat.window("documents").start, start);
    seat.press("close.w1");
    seat.does(Did::Double { id: file.into() });
    assert_eq!(seat.windows(), ["documents"]);
    seat.press("close.w2");
    let with = With {
        touch: true,
        ..With::default()
    };
    seat.does(Did::Press {
        id: file.into(),
        with,
    });
    assert_eq!(seat.windows(), ["documents"]);
}

#[test]
fn arrows_go_from_icon_to_icon() {
    let mut seat = Seat::new();
    seat.does(Did::Drop {
        id: "dock.app.library".into(),
        on: None,
        x: 300,
        y: 12,
    });
    seat.key(Key::Right);
    let selected = |seat: &Seat| {
        let mut icons = seat.scene.icons.iter();
        icons
            .find(|icon| icon.selected)
            .map(|icon| icon.label.clone())
    };
    assert_eq!(selected(&seat).as_deref(), Some("a.md"));
    seat.key(Key::Right);
    assert_eq!(selected(&seat).as_deref(), Some("Library"));
    seat.key(Key::Enter);
    assert_eq!(seat.front(), Some("library"));
}

#[test]
fn pins_change_and_running_apps_stand_after_a_line() {
    let mut seat = Seat::new();
    seat.does(Did::Drop {
        id: "app.people".into(),
        on: Some("dock.1".into()),
        x: 0,
        y: 0,
    });
    assert_eq!(seat.dock()[3], "dock.app.people");
    seat.menu("dock.app.people");
    seat.press("context.unpin");
    assert!(!seat.dock().contains(&"dock.app.people"));
    seat.press("dock.apps");
    seat.press("app.people");
    let people = seat
        .scene
        .dock
        .items
        .iter()
        .find(|i| i.id == "dock.app.people");
    assert!(people.unwrap().gap);
    // The menu of an icon in the Dock has its windows.
    seat.menu("dock.app.people");
    let labels = seat.labels();
    assert_eq!(labels[0], "People");
    assert!(labels.contains(&"Close All Windows".to_string()));
    seat.press("context.close-all");
    assert!(seat.scene.windows.is_empty());
}

#[test]
fn the_bin_is_opened_and_emptied_from_the_dock() {
    let mut seat = Seat::new();
    let bin = seat.scene.dock.items.last().unwrap().clone();
    assert_eq!(bin.icon, Icon::Named(IconName::FullBin));
    seat.menu("dock.bin");
    seat.press("context.thing-empty");
    let start = Start::Thing {
        id: "localhost://Users/self/.Trash".into(),
        r#use: ThingUse::EmptyBin,
    };
    assert_eq!(seat.window("library").start, start);
    assert!(seat.wishes.contains(&Want::Sound(Sound::Bin)));
    // What a file does not allow is not offered.
    let mut facts = facts();
    facts.things[1].kind = ThingKind::Bin;
    facts.things[1].can = vec![ThingUse::Open];
    seat.tell(vec![Told::Facts(Box::new(facts))]);
    seat.menu("dock.bin");
    assert_eq!(seat.labels(), ["Open Trash", "Open in New Window"]);
}

// -- search and the list of apps ---------------------------------------------

#[test]
fn a_search_finds_windows_apps_files_and_library_items() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.key(Key::Search);
    assert_eq!(seat.scene.focus.as_deref(), Some("search.text"));
    let typed = |seat: &mut Seat, text: &str| {
        seat.does(Did::Type {
            id: "search.text".into(),
            text: text.into(),
        });
    };
    typed(&mut seat, "li");
    let groups: Vec<_> = seat.panel().parts.iter().map(|p| p.label.clone()).collect();
    // Library is open: its row is the window, not the app once more.
    assert_eq!(groups, ["Open now", "Chat", "Ask"]);
    typed(&mut seat, "UCI");
    assert_eq!(seat.panel().parts[0].label, "Files");
    assert_eq!(seat.panel().parts[0].cells[0].label, "uCity");
    typed(&mut seat, "a.md");
    assert_eq!(seat.panel().parts[0].label, "Files");
    typed(&mut seat, "Documents");
    assert!(seat.panel().chosen.is_none(), "Documents needs a file");
    typed(&mut seat, "nothing like this");
    // Home was asked and has not answered: that is not "no results".
    assert_eq!(seat.labels()[0], "Looking in your files…");
    seat.tell(vec![Told::Found(Box::new(Found {
        text: "nothing like this".into(),
        ..Found::default()
    }))]);
    assert!(seat.labels()[0].contains("nothing like this"));
    assert!(seat.panel().chosen.is_none());
    typed(&mut seat, "peo");
    assert_eq!(seat.panel().chosen.as_deref(), Some("found.app:people"));
    seat.key(Key::Enter);
    assert_eq!(seat.front(), Some("people"));
    assert!(seat.scene.panels.is_empty());
    // An empty search has what was used last.
    seat.key(Key::Search);
    assert_eq!(seat.labels(), ["People", "Library"]);
    seat.key(Key::Down);
    assert_eq!(seat.panel().chosen.as_deref(), Some("found.app:library"));
    // The keyboard goes back to where it was: the window, or the button.
    seat.key(Key::Escape);
    let people = seat.window("people").id.clone();
    assert_eq!(seat.scene.focus, Some(people));
    seat.press("bar.search");
    seat.key(Key::Escape);
    assert_eq!(seat.scene.focus.as_deref(), Some("bar.search"));
}

#[test]
fn the_list_of_apps_has_what_is_not_in_the_dock_and_finds_the_rest() {
    let mut seat = Seat::new();
    seat.press("dock.apps");
    let apps = |seat: &Seat| {
        let cells = seat.panel().parts.last().unwrap().cells.iter();
        cells.map(|cell| cell.label.clone()).collect::<Vec<_>>()
    };
    assert_eq!(apps(&seat), ["Inbox", "uCity"]);
    seat.does(Did::Type {
        id: "apps.text".into(),
        text: "wal".into(),
    });
    assert_eq!(apps(&seat), ["Wallet"]);
    // Down chooses the second one, and Enter in the field opens that one.
    seat.does(Did::Type {
        id: "apps.text".into(),
        text: "about".into(),
    });
    seat.key(Key::Down);
    let second = seat.panel().chosen.clone().unwrap();
    let cells = seat.panel().parts.last().unwrap().cells.clone();
    assert_ne!(cells[0].id, second);
    seat.does(Did::Send {
        id: "apps.text".into(),
        text: "about".into(),
    });
    assert_eq!(seat.front(), second.strip_prefix("app."));
    seat.press("dock.apps");
    seat.press("apps.view");
    assert_eq!(seat.panel().parts.last().unwrap().shape, Shape::Rows);
    // A menu of one app stays over the list.
    seat.menu("app.inbox");
    assert_eq!(seat.scene.panels.len(), 2);
    seat.press("context.pin");
    assert_eq!(apps(&seat), ["uCity"]);
    seat.does(Did::Away);
    assert!(seat.scene.panels.is_empty());
}

// -- news, rails, settings ---------------------------------------------------

fn request(id: &str, kind: NewsKind) -> NewsFact {
    let app = match kind {
        NewsKind::Contact => "people",
        _ => "chat-room",
    };
    NewsFact {
        id: id.into(),
        app: app.into(),
        kind,
        title: "Words that an app wrote".into(),
        text: "More of them".into(),
        read: false,
        at_ms: 100 * DAY + 500,
        answers: true,
        here: false,
        asks: Asks::Unknown,
        asker: Asker::Unknown,
        start: 0,
    }
}

#[test]
fn chat_counts_a_message_once_and_can_clear_its_badge() {
    let mut seat = Seat::new();
    seat.press("dock.app.chat-room");
    let mut now = facts();
    now.news = vec![
        request("n1", NewsKind::Room),
        request("n2", NewsKind::Contact),
    ];
    let check = |seat: &Seat, chat: &str| {
        assert_eq!(seat.dock_badge("dock.app.people"), "1");
        assert_eq!(seat.dock_badge("dock.app.chat-room"), chat);
    };
    seat.tell(vec![Told::Facts(Box::new(now.clone()))]);
    check(&seat, "1");
    now.news[0] = request("n3", NewsKind::Friend);
    seat.tell(vec![Told::Facts(Box::new(now))]);
    check(&seat, "1");
    for (count, expected) in [(1, "1"), (2, "2"), (0, "")] {
        seat.tell(vec![Told::Content {
            id: "w1".into(),
            now: ContentNow::Counts(count),
        }]);
        check(&seat, expected);
    }
    seat.tell(vec![Told::Content {
        id: "w1".into(),
        now: ContentNow::Gone,
    }]);
    check(&seat, "1");
}

#[test]
fn a_new_request_is_announced_once_in_the_words_of_home() {
    let mut seat = Seat::new();
    let mut now = facts();
    now.news = vec![request("n1", NewsKind::Contact)];
    now.attention = 1;
    seat.tell(vec![Told::Facts(Box::new(now.clone()))]);
    let toast = seat.scene.toast.clone().unwrap();
    assert_eq!(toast.title, "Contact request");
    assert!(!toast.text.contains("an app wrote"));
    assert!(seat.wishes.contains(&Want::Sound(Sound::Notice)));
    let badge = |seat: &Seat, id: &str| {
        let badge = seat.cells().find(|cell| cell.id == id).unwrap();
        badge.badge.clone()
    };
    assert_eq!(badge(&seat, "bar.inbox"), "1");
    assert_eq!(seat.dock_badge("dock.app.people"), "1");
    assert_eq!(seat.dock_badge("dock.app.chat-room"), "");
    seat.does(Did::Passed { id: "n1".into() });
    seat.tell(vec![Told::Facts(Box::new(now.clone()))]);
    assert!(seat.scene.toast.is_none());
    // Focus keeps quiet, and the number still says it.
    seat.press("bar.status");
    seat.press("status.focus");
    assert!(seat.wishes.contains(&Want::Look(LookChange::Focus(true))));
    now.look.focus = true;
    now.news.push(request("n2", NewsKind::Wallet));
    now.attention = 2;
    seat.tell(vec![Told::Facts(Box::new(now.clone()))]);
    assert!(seat.scene.toast.is_none());
    assert_eq!(badge(&seat, "bar.inbox"), "2");
    // The list under the clock has both, and leads to where they are answered.
    seat.press("bar.clock");
    let today = seat.panel().parts.iter().find(|part| part.label == "Today");
    assert_eq!(today.unwrap().cells.len(), 2);
    seat.press("news.n1");
    assert!(seat.scene.rails.iter().any(|rail| rail.shown));
}

#[test]
fn an_answered_request_takes_its_notice_with_it() {
    let mut seat = Seat::new();
    let mut now = facts();
    now.news = vec![request("n1", NewsKind::Web)];
    seat.tell(vec![Told::Facts(Box::new(now.clone()))]);
    assert!(seat.scene.toast.is_some());
    now.news.clear();
    seat.tell(vec![Told::Facts(Box::new(now.clone()))]);
    assert!(seat.scene.toast.is_none());
    // The owner has to allow this one, so there is nothing to answer.
    let asked = NewsFact {
        answers: false,
        ..request("n3", NewsKind::Right)
    };
    now.news = vec![asked];
    seat.tell(vec![Told::Facts(Box::new(now))]);
    assert_eq!(seat.scene.toast.unwrap().title, "Waiting for the owner");
}

#[test]
fn a_restarted_view_keeps_the_room_and_the_hidden_rails() {
    let mut seat = Seat::new();
    let rail = |id: &str, shown| Told::Content {
        id: id.into(),
        now: ContentNow::Beside(shown),
    };
    seat.tell(vec![
        rail("wallet", false),
        rail("inbox", false),
        rail("room", true),
    ]);
    assert_eq!(seat.scene.space.kind, SpaceKind::Room);
    assert_eq!(seat.scene.rails.len(), 3);
    for rail in &seat.scene.rails {
        assert_eq!(rail.shown, rail.id == "room");
    }
    seat.press("room.close");
    seat.press("bar.inbox");
    assert!(seat.scene.rails.iter().any(|r| r.id == "inbox" && r.shown));
}

#[test]
fn wallet_and_inbox_have_one_content_beside_the_windows_or_in_one() {
    let mut seat = Seat::new();
    let rail = |seat: &Seat, id: &str| {
        let mut rails = seat.scene.rails.iter();
        rails.find(|rail| rail.id == id).map(|rail| rail.shown)
    };
    seat.press("bar.wallet");
    assert_eq!(rail(&seat, "wallet"), Some(true));
    seat.press("bar.inbox");
    assert_eq!(
        (rail(&seat, "wallet"), rail(&seat, "inbox")),
        (Some(false), Some(true))
    );
    seat.press("rail.inbox.refresh");
    assert!(seat.wishes.contains(&Want::Rail {
        id: "inbox".into(),
        ask: RailAsk::Refresh
    }));
    seat.press("rail.inbox.window");
    assert_eq!((rail(&seat, "inbox"), seat.front()), (None, Some("inbox")));
    // The button of the bar now finds the window.
    seat.press("away.w1");
    seat.press("bar.inbox");
    assert!(seat.window("inbox").shown && rail(&seat, "inbox").is_none());
    let refreshed = Want::Rail {
        id: "wallet".into(),
        ask: RailAsk::Refresh,
    };
    assert!(!seat.wishes.contains(&refreshed));
    seat.press("bar.wallet");
    // It was away for a while.
    assert!(seat.wishes.contains(&refreshed));
    seat.key(Key::Escape);
    assert_eq!(rail(&seat, "wallet"), Some(false));
    assert!(seat.wishes.contains(&Want::Rail {
        id: "wallet".into(),
        ask: RailAsk::CloseOverlays
    }));
}

#[test]
fn settings_of_the_desktop_are_shown_at_once_and_asked_of_home() {
    let mut seat = Seat::new();
    seat.press("bar.status");
    seat.press("status.light");
    assert!(seat
        .wishes
        .contains(&Want::Look(LookChange::Theme(Theme::Light))));
    let on = |seat: &Seat, id: &str| seat.cells().find(|cell| cell.id == id).unwrap().on;
    assert!(on(&seat, "status.light") && !on(&seat, "status.dark"));
    seat.press("status.accent.custom");
    let hex = |text: &str| Did::Send {
        id: "status.accent-hex".into(),
        text: text.into(),
    };
    let asked = seat.wishes.len();
    seat.does(hex("red"));
    assert_eq!(seat.wishes.len(), asked);
    seat.does(hex("12AbEf"));
    let colour = Want::Look(LookChange::AccentCustom("#12abef".into()));
    assert!(seat.wishes.contains(&colour));
    seat.press("status.dock");
    assert!(seat.scene.dock.tucked);
    seat.press("status.icons");
    assert!(seat.scene.icons.is_empty());
}

#[test]
fn leaving_locking_and_keys_are_asked_of_home_and_only_after_a_press() {
    let mut seat = Seat::new();
    for (id, want) in [
        ("home.keys", Want::HomeKeys),
        ("home.lock", Want::Lock),
        ("home.leave", Want::SignOut),
    ] {
        seat.press("bar.home");
        assert_eq!(seat.panel().near.as_deref(), Some("bar.home"));
        seat.press(id);
        // The harness checks that the wish names the turn of the press.
        assert_eq!(seat.wishes.last(), Some(&want));
        assert!(seat.scene.panels.is_empty());
    }
    seat.press("bar.home");
    assert!(seat.labels().contains(&"Ada".to_string()));
    seat.press("home.about");
    assert!(seat.labels().contains(&"Version 3.1.0".to_string()));
    seat.press("home.more");
    assert_eq!(
        seat.window("system").start,
        Start::Settings(SettingsPage::About)
    );
    seat.press("bar.home");
    seat.press("home.about");
    seat.press("home.update");
    assert_eq!(seat.windows(), ["system", "system"]);
    assert_eq!(
        seat.window("system").start,
        Start::Settings(SettingsPage::Update)
    );
}

// -- the first day -----------------------------------------------------------

#[test]
fn the_first_desktop_asks_for_one_of_three_wishes_and_only_once() {
    let first = |facts: Facts, kept| Seat::with(facts, screen(1280, 760, Size::Desktop), kept);
    let mut seat = first(facts(), Kept::default());
    assert_eq!(seat.panel().kind, PanelKind::Welcome);
    assert!(seat.panel().modal);
    assert_eq!(seat.scene.focus.as_deref(), Some("panel"));
    assert_eq!(
        seat.labels()[..4],
        [
            "Invite a friend",
            "Bring in photos and files",
            "Ask the Assistant",
            "Just look around"
        ]
    );
    // Nobody answered yet: a new start asks again.
    let kept = seat.keeps();
    assert!(kept.layout.as_ref().unwrap().first_wish_due);
    assert!(!first(facts(), kept).scene.panels.is_empty());

    seat.press("wish.library");
    assert_eq!(seat.front(), Some("library"));
    assert!(seat.scene.panels.is_empty());
    let kept = seat.keeps();
    let layout = kept.layout.as_ref().unwrap();
    // An earlier Home reads the other field, and does not bring its list back.
    assert!(!layout.first_wish_due && layout.setup_reminder_dismissed);
    assert!(first(facts(), kept).scene.panels.is_empty());

    // Escape is an answer.
    let mut seat = first(facts(), Kept::default());
    seat.key(Key::Escape);
    assert!(seat.scene.panels.is_empty() && !seat.keeps().layout.unwrap().first_wish_due);
}

#[test]
fn an_app_with_a_tab_of_its_own_gets_no_window_by_any_way() {
    let mut home = facts();
    home.apps.push(app("creator", "Creator", Windows::One));
    home.tabs = vec!["creator".into(), "file-viewer".into()];
    for thing in &mut home.things {
        if thing.name == "a.md" {
            thing.opens = "file-viewer".into();
        }
    }
    let answered = Kept {
        layout: Some(Layout::default()),
        ..Kept::default()
    };
    let at = || screen(1280, 760, Size::Desktop);
    let mut seat = Seat::with(home.clone(), at(), answered.clone());
    let tabs = |seat: &mut Seat| -> Vec<(String, Start)> {
        let tab = |want: &Want| match want {
            Want::Tab { app, start } => Some((app.clone(), start.clone())),
            _ => None,
        };
        let opened = seat.wishes.iter().filter_map(tab).collect();
        seat.wishes.retain(|want| tab(want).is_none());
        opened
    };
    // From the list of apps, pressed twice: a tab each time, and the desktop as it was.
    for _ in 0..2 {
        seat.press("dock.apps");
        seat.press("app.creator");
        assert_eq!(tabs(&mut seat), [("creator".to_string(), Start::Nothing)]);
        assert!(seat.scene.windows.is_empty() && seat.scene.panels.is_empty());
    }
    assert_eq!(seat.keeps().recent, ["creator"], "it was used");
    // A file of the desktop goes there with its own start.
    seat.open_file();
    let opened = tabs(&mut seat);
    assert_eq!(opened[0].0, "file-viewer");
    assert!(matches!(opened[0].1, Start::Thing { .. }), "{opened:?}");
    assert!(seat.scene.windows.is_empty());

    // A window of an earlier version does not come back empty; the others do.
    let window = |target: &str, id: &str| elastos_home_desk::KeptWindow {
        id: id.into(),
        target: target.into(),
        width: 700,
        height: 500,
        ..Default::default()
    };
    let session = Session {
        windows: vec![window("creator", "kept-0"), window("library", "kept-1")],
        ..Session::default()
    };
    let kept = Kept {
        session: Some(session),
        ..answered
    };
    let seat = Seat::with(home, at(), kept);
    let apps: Vec<_> = seat
        .scene
        .windows
        .iter()
        .map(|it| it.app.as_str())
        .collect();
    assert_eq!(apps, ["library"]);
}

#[test]
fn the_status_panel_says_whether_other_homes_are_in_reach() {
    let mut home = facts();
    for (linked, says) in [
        (Linked::Yes, Some("In reach")),
        (Linked::No, Some("Out of reach")),
        (Linked::Off, Some("Not in use")),
        // Home did not say: nothing is claimed.
        (Linked::Unknown, None),
    ] {
        home.linked = linked;
        let answered = Kept {
            layout: Some(Layout::default()),
            ..Kept::default()
        };
        let at = screen(1280, 760, Size::Desktop);
        let mut seat = Seat::with(home.clone(), at, answered);
        seat.press("bar.status");
        let mut cells = seat.cells().filter(|cell| cell.label == "Other Homes");
        assert_eq!(cells.next().map(|cell| cell.detail.as_str()), says);
        assert_eq!(
            seat.labels().contains(&"Other Homes".into()),
            says.is_some()
        );
    }
}

#[test]
fn the_first_question_promises_only_what_this_home_can_do() {
    let mut home = facts();
    home.others = false;
    home.models = false;
    let mut seat = Seat::with(
        home.clone(),
        screen(1280, 760, Size::Desktop),
        Kept::default(),
    );
    assert!(!seat.sees("wish.people"));
    let assistant = |seat: &Seat| {
        let mut cells = seat.cells().filter(|cell| cell.id == "wish.assistant");
        cells.next().unwrap().detail.clone()
    };
    assert_eq!(
        assistant(&seat),
        "With an online model and a key of your own"
    );
    home.models = true;
    seat.hears(&home);
    assert!(assistant(&seat).contains("stays on the computer that runs Home"));

    // It says how Home comes back after a restart as far as Home knows it.
    for (starts, says) in [
        (None, "Home does not start with its computer."),
        (Some(true), "Home starts with its computer."),
        (Some(false), "Automatic startup is off."),
    ] {
        home.starts = starts;
        seat.hears(&home);
        let all: Vec<_> = seat.cells().map(|cell| cell.label.clone()).collect();
        assert_eq!(
            all.iter().filter(|text| text.contains(says)).count(),
            1,
            "{all:?}"
        );
        assert_eq!(
            all.iter().any(|text| text.contains("--browser")),
            starts.is_none()
        );
    }

    // Without a Profile the passphrase and the Profile come first.
    home.profile = Ready::Needed;
    let mut seat = Seat::with(
        home.clone(),
        screen(1280, 760, Size::Desktop),
        Kept::default(),
    );
    assert!(seat.scene.panels.is_empty());
    home.profile = Ready::Ready;
    seat.hears(&home);
    assert_eq!(seat.panel().kind, PanelKind::Welcome);
}

#[test]
fn a_home_without_a_recovery_kit_reminds_once_and_lies_over_nothing() {
    let answered = Kept {
        layout: Some(Layout::default()),
        ..Kept::default()
    };
    let mut first = facts();
    first.recovery = Ready::Missing;
    let mut seat = Seat::with(
        first.clone(),
        screen(1280, 760, Size::Desktop),
        answered.clone(),
    );
    assert!(seat.scene.panels.is_empty() && seat.scene.toast.is_none());
    let reminder = seat.scene.reminder.clone().unwrap();
    assert_eq!(reminder.title, "Save your Recovery Kit");
    seat.press("reminder.open");
    let saving = seat.scene.wishes.iter().find(|wish| {
        let want = Want::SaveRecoveryKit { id: "w1".into() };
        wish.want == want
    });
    let wish = saving.expect("the wish waits").id;
    assert!(seat.scene.reminder.is_none());
    // While System asks for it, nobody asks a second time.
    let asked = |seat: &Seat| {
        let wishes = seat.scene.wishes.iter();
        let kit = wishes.filter(|wish| matches!(wish.want, Want::SaveRecoveryKit { .. }));
        kit.map(|wish| wish.id).collect::<Vec<_>>()
    };
    seat.press("bar.clock");
    seat.press("news.home-setup:profile-and-recovery");
    assert_eq!(asked(&seat), [wish]);
    seat.tell(vec![Told::Done { wish, ok: false }]);
    assert!(asked(&seat).is_empty());
    seat.press("bar.clock");
    seat.press("news.home-setup:profile-and-recovery");
    assert!(asked(&seat).len() == 1 && asked(&seat) != [wish]);
    // With the kit the reminder and its line are gone.
    seat.hears(&facts());
    seat.press("bar.clock");
    assert!(seat.labels().contains(&"No recent notifications".into()));

    // An older kit is in the list and makes no notice, and neither does a Home
    // that could not look.
    for (recovery, title) in [
        (Ready::Outdated, "Save a new Recovery Kit"),
        (Ready::Unfinished, "Recovery is not finished"),
        (Ready::Unknown, "Check Home setup"),
    ] {
        first.recovery = recovery;
        let mut seat = Seat::with(
            first.clone(),
            screen(1280, 760, Size::Desktop),
            answered.clone(),
        );
        assert!(seat.scene.reminder.is_none(), "{title}");
        seat.press("bar.clock");
        let line = seat.cells().find(|cell| cell.label == title).unwrap();
        assert_eq!(line.at_ms, None, "nobody knows since when");
        let id = line.id.clone();
        seat.press(&id);
        // Home's own page is what saves a kit, never the app of the same name.
        let security = Start::Settings(SettingsPage::Security);
        assert_eq!(seat.window("system").start, security, "{title}");
        let kit = |wish: &Wish| matches!(wish.want, Want::SaveRecoveryKit { .. });
        let saves = seat.scene.wishes.iter().any(kit);
        assert_eq!(saves, recovery == Ready::Outdated, "{title}");
    }
}

#[test]
fn the_desktop_greets_until_the_person_puts_it_away_whenever_the_kit_was_saved() {
    let at = || screen(1280, 760, Size::Desktop);
    let greets = |seat: &Seat| {
        let mut panels = seat.scene.panels.iter();
        panels.any(|panel| panel.kind == PanelKind::Welcome)
    };
    // The kit was saved before the desktop came.
    let mut seat = Seat::with(facts(), at(), Kept::default());
    assert!(greets(&seat));
    // News of Home changes nothing about it. Home loads the desktop once more
    // while its first steps end, and it is still there.
    seat.hears(&facts());
    assert!(greets(&seat));
    let mut seat = Seat::with(facts(), at(), seat.keeps());
    assert!(greets(&seat));
    // Something that Home opens goes before it, and is no answer: it is there
    // again when that is gone, and when the desktop is loaded again.
    seat.tell(vec![Told::Asked(Asked {
        app: "marketplace".into(),
        title: String::new(),
        start: Start::Nothing,
        own_window: false,
    })]);
    assert_eq!(seat.front(), Some("marketplace"));
    assert!(!greets(&seat));
    seat.hears(&facts());
    assert!(!greets(&seat), "it does not come over an open app");
    assert!(greets(&Seat::with(facts(), at(), {
        let mut kept = seat.keeps();
        kept.session = None;
        kept
    })));
    // The desktop starts again with the open app: the question waits here too.
    let mut again = Seat::with(facts(), at(), seat.keeps());
    assert_eq!(again.front(), Some("marketplace"));
    assert!(!greets(&again), "it does not come over an app of before");
    again.hears(&facts());
    assert!(!greets(&again));
    let id = again.window("marketplace").id.clone();
    let now = ContentNow::Gone;
    again.tell(vec![Told::Content { id, now }]);
    assert!(greets(&again));
    // The same for what stood beside the windows. The page tells it after the start.
    let beside = |id: &str, now| Told::Content { id: id.into(), now };
    for id in ["inbox", "room"] {
        let mut again = Seat::with(facts(), at(), Kept::default());
        again.tell(vec![beside(id, ContentNow::Beside(true))]);
        assert!(!greets(&again), "{id}");
        again.tell(vec![beside(id, ContentNow::Gone)]);
        assert!(greets(&again), "{id}");
    }
    seat.tell(vec![Told::Content {
        id: "w1".into(),
        now: ContentNow::Gone,
    }]);
    assert!(greets(&seat));
    // It goes with one press, and does not come again.
    seat.press("wish.around");
    seat.hears(&facts());
    assert!(!greets(&seat));
    let again = Seat::with(facts(), at(), seat.keeps());
    assert!(again.scene.panels.is_empty());
    // Without a Profile there is nobody to greet yet. It comes with the Profile.
    let mut nobody = facts();
    nobody.profile = Ready::Needed;
    let mut seat = Seat::with(nobody, at(), Kept::default());
    assert!(seat.scene.panels.is_empty());
    seat.hears(&facts());
    assert!(greets(&seat));
}

#[test]
fn chat_waits_for_a_profile_and_leads_to_where_one_is_made() {
    let mut first = facts();
    first.profile = Ready::Needed;
    let mut seat = Seat::with(first, screen(1280, 760, Size::Desktop), Kept::default());
    assert!(seat.scene.panels.is_empty());
    seat.press("dock.app.chat-room");
    assert_eq!(seat.windows(), ["system"]);
    let security = Start::Settings(SettingsPage::Security);
    assert_eq!(seat.window("system").start, security);
}

// -- what a person had is not lost --------------------------------------------

#[test]
fn a_smaller_screen_moves_no_icon_for_good() {
    let mut seat = Seat::new();
    seat.does(Did::Drop {
        id: "dock.app.library".into(),
        on: None,
        x: 1100,
        y: 600,
    });
    seat.does(Did::Drop {
        id: "dock.app.wallet".into(),
        on: None,
        x: 1100,
        y: 300,
    });
    let places = |seat: &Seat| {
        let icons = seat.scene.icons.iter();
        icons.map(|icon| (icon.x, icon.y)).collect::<Vec<_>>()
    };
    let before = places(&seat);
    let kept = seat.keeps().layout.unwrap().desktop;
    seat.wishes.clear();
    for (w, h, size) in [(700, 420, Size::Tablet), (390, 700, Size::Phone)] {
        seat.tell(vec![Told::Screen(screen(w, h, size))]);
        let small = places(&seat);
        for (at, one) in small.iter().enumerate() {
            assert!(one.0 + 92 <= w && one.1 + 98 <= h, "{one:?} is in sight");
            assert!(!small[at + 1..].contains(one), "none hides another");
        }
    }
    // A file that comes while the phone is looked at gets its place later.
    let mut more = facts();
    more.things.push(ThingFact {
        id: "localhost://Users/self/Desktop/b.md".into(),
        name: "b.md".into(),
        ..more.things[0].clone()
    });
    seat.hears(&more);
    assert!(seat.keeps().layout.is_none(), "nothing was written down");
    seat.tell(vec![Told::Screen(screen(1280, 760, Size::Desktop))]);
    assert_eq!(places(&seat)[..3], before[..]);
    assert_eq!(places(&seat).len(), 4);
    let now = seat.keeps().layout.unwrap().desktop;
    assert!(kept.iter().all(|(id, spot)| now[id] == *spot));
}

#[test]
fn a_hidden_app_leaves_no_empty_screen_behind() {
    // The first press on its icon goes to its space, the next one hides it.
    let full = |seat: &mut Seat| {
        seat.press("dock.app.library");
        seat.press("grow.w1");
        assert_eq!(seat.scene.space.kind, SpaceKind::Window);
    };
    let mut seat = Seat::new();
    full(&mut seat);
    seat.press("dock.app.library");
    assert_eq!(seat.scene.space.kind, SpaceKind::Desktop);
    assert!(!seat.window("library").shown && !seat.scene.dock.tucked);
    // The bar has nothing of the hidden app: Close Window there would close it.
    assert_eq!(seat.scene.bar.title, "Home");
    assert!(seat.scene.bar.menus.is_empty());

    let mut seat = Seat::new();
    full(&mut seat);
    seat.menu("dock.app.library");
    seat.press("context.none");
    assert_eq!(seat.scene.space.kind, SpaceKind::Desktop);
    assert!(!seat.window("library").shown);

    let mut seat = Seat::new();
    full(&mut seat);
    seat.press("bar.home");
    seat.press("home.desktop");
    assert_eq!(seat.scene.space.kind, SpaceKind::Desktop);
    assert!(!seat.window("library").shown && seat.scene.bar.menus.is_empty());
    // It is there the next time.
    let kept = seat.keeps().session.unwrap();
    assert!(kept.windows[0].hidden && !kept.windows[0].fullscreen_stage);
}

#[test]
fn an_address_for_a_browser_that_is_closing_is_opened_afterwards() {
    let ask = |seat: &mut Seat, ticket| {
        seat.tell(vec![Told::Asked(Asked {
            app: "browser".into(),
            title: String::new(),
            start: Start::Ticket(ticket),
            own_window: false,
        })]);
    };
    // The page does not say yet that Browser is gone.
    let close = |seat: &mut Seat, now: ContentNow| {
        seat.turn += 1;
        let turn = |turn, told| {
            let home_desk = Turn {
                page: "tab-1".into(),
                turn,
                told,
            };
            serde_json::to_vec(&Message { home_desk }).unwrap()
        };
        let press = Told::Did(Did::Press {
            id: "close.w1".into(),
            with: With::default(),
        });
        seat.view
            .answer(&turn(seat.turn, vec![press]))
            .unwrap()
            .unwrap();
        ask(seat, 7);
        ask(seat, 8);
        assert_eq!(seat.windows(), ["browser"]);
        let turned = |want: &Want| matches!(want, Want::Turn { .. });
        assert!(
            !seat.wishes.iter().any(turned),
            "a dying page hears nothing"
        );
        let id = "w1".to_string();
        seat.tell(vec![Told::Content { id, now }]);
    };
    for (now, id) in [(ContentNow::Gone, "w2"), (ContentNow::Stays, "w1")] {
        let mut seat = Seat::new();
        // This page answers a wish to close only when the test says so.
        seat.slow = true;
        seat.press("dock.app.browser");
        close(&mut seat, now);
        assert_eq!(seat.windows(), ["browser"]);
        let window = seat.window("browser").clone();
        assert_eq!(window.id, id);
        // The last address counts.
        let turned = Want::Turn {
            id: id.into(),
            start: Start::Ticket(8),
        };
        assert!(window.start == Start::Ticket(8) || seat.wishes.contains(&turned));
    }
}

#[test]
fn an_app_that_home_no_longer_lists_is_closed() {
    let mut home = facts();
    home.apps.push(app("custody", "Custody", Windows::One));
    let mut seat = Seat::new();
    seat.hears(&home);
    let ask = Told::Asked(Asked {
        app: "custody".into(),
        title: String::new(),
        start: Start::Nothing,
        own_window: false,
    });
    seat.tell(vec![ask.clone()]);
    assert_eq!(seat.windows(), ["custody"]);
    seat.hears(&facts());
    assert!(seat.windows().is_empty());
    seat.tell(vec![ask]);
    assert!(seat.windows().is_empty());
}

#[test]
fn an_app_that_opens_files_has_no_icon_but_its_windows() {
    let mut seat = Seat::new();
    seat.press("dock.apps");
    assert!(!seat.labels().contains(&"Documents".to_string()));
    seat.does(Did::Type {
        id: "apps.text".into(),
        text: "docum".into(),
    });
    assert!(!seat.sees("app.documents"));
    seat.does(Did::Away);
    seat.does(Did::Drop {
        id: "app.documents".into(),
        on: Some("dock.0".into()),
        x: 0,
        y: 0,
    });
    assert!(!seat.dock().contains(&"dock.app.documents"));
    // An open file stands in the Dock, with its windows and nothing to start.
    seat.open_file();
    seat.menu("dock.app.documents");
    let labels = [
        "Documents",
        "",
        "Show All Windows",
        "Hide All Windows",
        "Close All Windows",
    ];
    assert_eq!(seat.labels(), labels);
    // Viewer is none of the apps that Home lists, and its window is there too.
    seat.tell(vec![Told::Asked(Asked {
        app: "file-viewer".into(),
        title: "Photo".into(),
        start: Start::Ticket(1),
        own_window: false,
    })]);
    let mut items = seat.scene.dock.items.iter();
    let viewer = items.find(|item| item.id == "dock.app.file-viewer");
    assert_eq!(viewer.unwrap().says, "Viewer. 1 window. In front.");
}

#[test]
fn system_and_homes_own_page_for_it_have_two_names() {
    let mut seat = Seat::new();
    let ask = |start| {
        Told::Asked(Asked {
            app: "system".into(),
            title: String::new(),
            start,
            own_window: false,
        })
    };
    seat.tell(vec![ask(Start::Nothing)]);
    seat.tell(vec![ask(Start::Settings(SettingsPage::Update))]);
    let names: Vec<_> = seat.scene.windows.iter().map(|w| w.title.clone()).collect();
    assert_eq!(names, ["System", "This Home"]);
}

#[test]
fn two_apps_that_fill_the_screen_come_back_to_their_own_places() {
    let mut seat = Seat::new();
    let file = |ticket| {
        Told::Asked(Asked {
            app: "documents".into(),
            title: String::new(),
            start: Start::Ticket(ticket),
            own_window: false,
        })
    };
    for (ticket, id) in [(1, "w1"), (2, "w2")] {
        seat.tell(vec![file(ticket)]);
        seat.press(&format!("grow.{id}"));
    }
    seat.press("bar.overview");
    seat.does(Did::Drop {
        id: "space.w2".into(),
        on: Some("space.desktop".into()),
        x: 0,
        y: 0,
    });
    let order = |seat: &Seat| {
        let cells = seat.cells().filter(|cell| cell.id.starts_with("space."));
        cells.map(|cell| cell.id.clone()).collect::<Vec<_>>()
    };
    assert_eq!(
        order(&seat),
        ["space.agent", "space.w2", "space.desktop", "space.w1"]
    );
    seat.key(Key::Escape);
    let kept = seat.keeps();
    let session = kept.session.as_ref().unwrap();
    // The first one has the name that the file has always had.
    assert_eq!(
        session.space_order,
        ["fs:documents:1", "desktop", "fs:documents:"]
    );
    let mut again = Seat::with(facts(), screen(1280, 760, Size::Desktop), kept);
    let starts = |seat: &Seat, id: &str| {
        let mut windows = seat.scene.windows.iter();
        windows.find(|w| w.id == id).unwrap().start.clone()
    };
    again.press("bar.overview");
    let ring = order(&again);
    let second = ring[1].strip_prefix("space.").unwrap().to_string();
    assert_eq!(starts(&again, &second), Start::Kept("w2".into()));
}

#[test]
fn two_full_screen_windows_keep_the_first_file_in_front_after_it_comes_forward() {
    let mut seat = Seat::new();
    let file = |ticket| {
        Told::Asked(Asked {
            app: "documents".into(),
            title: String::new(),
            start: Start::Ticket(ticket),
            own_window: false,
        })
    };
    for (ticket, id) in [(1, "w1"), (2, "w2")] {
        seat.tell(vec![file(ticket)]);
        seat.press(&format!("grow.{id}"));
    }
    seat.press("bar.overview");
    seat.does(Did::Drop {
        id: "space.w2".into(),
        on: Some("space.desktop".into()),
        x: 0,
        y: 0,
    });
    seat.press("space.w1");
    seat.press("window.w1");
    assert_eq!(seat.scene.space.id, "w1");
    let kept = seat.keeps();
    let session = kept.session.as_ref().unwrap();
    let active = session.windows.iter().find(|window| window.active).unwrap();
    assert_eq!(active.id, "w1");
    let mut again = Seat::with(facts(), screen(1280, 760, Size::Desktop), kept);
    let starts = |seat: &Seat, id: &str| {
        let mut windows = seat.scene.windows.iter();
        windows.find(|w| w.id == id).unwrap().start.clone()
    };
    let front = again
        .scene
        .windows
        .iter()
        .find(|window| window.focused)
        .unwrap();
    let front_id = front.id.clone();
    assert_eq!(
        front.start,
        Start::Kept("w1".into()),
        "the first file stays in front"
    );
    assert_eq!(again.scene.space.id, front_id);
    again.press("bar.overview");
    let ring: Vec<_> = again
        .cells()
        .filter(|cell| cell.id.starts_with("space."))
        .map(|cell| cell.id.strip_prefix("space.").unwrap().to_string())
        .collect();
    assert_eq!(ring.len(), 4);
    assert_eq!(ring[0], "agent");
    assert_eq!(starts(&again, &ring[1]), Start::Kept("w2".into()));
    assert_eq!(ring[2], "desktop");
    assert_eq!(starts(&again, &ring[3]), Start::Kept("w1".into()));
}

// -- spaces with the eyes and the keys ----------------------------------------

#[test]
fn overview_shows_another_space_before_going_there() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.press("dock.app.wallet");
    seat.press("bar.overview");
    seat.press("space-add");
    let cell = |seat: &Seat, label: &str| {
        let mut cells = seat.cells().filter(|cell| cell.label == label);
        cells.next().unwrap().clone()
    };
    let second = cell(&seat, "Desktop 2").id;
    // Each space has a small picture of its windows.
    let apps = |cell: Cell| cell.windows.into_iter().map(|mini| mini.app);
    let first = apps(cell(&seat, "Desktop"));
    assert_eq!(first.collect::<Vec<_>>(), ["library", "wallet"]);
    seat.press(&second);
    assert_eq!(seat.scene.space.id, "desktop", "it only looks");
    assert!(seat.labels().contains(&"No windows on Desktop 2".into()));
    assert!(seat
        .scene
        .windows
        .iter()
        .all(|window| window.tile.is_none()));
    seat.press(&second);
    assert!(seat.scene.panels.is_empty());
    assert_eq!(seat.scene.space.id, second.strip_prefix("space.").unwrap());
    assert_eq!(
        (
            seat.scene.space.before.as_str(),
            seat.scene.space.next.as_str()
        ),
        ("Desktop", "Assistant")
    );
    // From here the windows of the first one can be seen, and gone to.
    seat.key(Key::Overview);
    seat.press("space.desktop");
    let library = seat.window("library").clone();
    assert!(library.shown && library.tile.is_some());
    seat.press(&format!("window.{}", library.id));
    assert_eq!(seat.scene.space.id, "desktop");
    assert_eq!(seat.front(), Some("library"));
}

#[test]
fn overview_is_used_with_the_keys() {
    let mut seat = Seat::new();
    for app in ["library", "wallet", "system"] {
        seat.press(&format!("dock.app.{app}"));
    }
    seat.key(Key::Overview);
    let chosen = |seat: &Seat| {
        let id = seat.panel().chosen.clone().unwrap();
        let mut windows = seat.scene.windows.iter();
        windows.find(|w| w.id == id).unwrap().app.clone()
    };
    assert_eq!(chosen(&seat), "system");
    let tile = |seat: &Seat, app: &str| seat.window(app).tile.unwrap();
    // Library lies left of Wallet.
    assert!(tile(&seat, "library").x < tile(&seat, "wallet").x);
    let mut seen = Vec::new();
    for key in [Key::Left, Key::Right, Key::Left, Key::Left, Key::Up] {
        seat.key(key);
        seen.push(chosen(&seat));
    }
    assert_eq!(seen.last().unwrap(), "library");
    assert!(seen.contains(&"wallet".to_string()), "{seen:?}");
    seat.key(Key::Enter);
    assert_eq!(seat.front(), Some("library"));
    assert!(seat.scene.panels.is_empty());
}

#[test]
fn a_window_dropped_on_its_own_space_or_between_them_fills_the_screen() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.press("dock.app.wallet");
    seat.press("bar.overview");
    let drop = |seat: &mut Seat, id: &str, on: &str| {
        seat.does(Did::Drop {
            id: format!("window.{id}"),
            on: Some(on.into()),
            x: 0,
            y: 0,
        });
    };
    drop(&mut seat, "w1", "space.desktop");
    assert_eq!(seat.window("library").placed, Placed::FullScreen);
    // Overview goes on where the person was.
    assert_eq!(seat.panel().kind, PanelKind::Overview);
    assert_eq!(seat.scene.space.id, "desktop");
    assert!(seat.window("wallet").tile.is_some());
    drop(&mut seat, "w2", "spaces.0");
    let ring = seat.cells().filter(|cell| cell.id.starts_with("space."));
    let ring: Vec<_> = ring.map(|cell| cell.id.clone()).collect();
    assert_eq!(
        ring,
        ["space.agent", "space.w2", "space.desktop", "space.w1"]
    );
}

#[test]
fn icons_have_the_keys_while_the_keyboard_is_on_them() {
    let mut seat = Seat::new();
    seat.does(Did::Drop {
        id: "dock.app.people".into(),
        on: None,
        x: 300,
        y: 12,
    });
    seat.press("dock.app.library");
    assert!(!seat.scene.keys.contains(&Key::Down));
    seat.does(Did::Icons { here: true });
    seat.key(Key::Down);
    seat.key(Key::All);
    // Enter opens the one that was chosen last. The menu opens all of them.
    let last = seat.scene.icons.iter().filter(|icon| icon.selected).count();
    assert_eq!(last, 2);
    seat.key(Key::Enter);
    assert_eq!(seat.scene.windows.len(), 2);
    // The window in front has them back.
    assert!(!seat.scene.keys.contains(&Key::Down));
    // A larger look at one of several opens that one.
    seat.does(Did::Icons { here: true });
    seat.key(Key::All);
    seat.key(Key::Peek);
    let shown = seat.panel().label.clone();
    let before = seat.scene.windows.len();
    seat.press("peek.open");
    assert!(seat.scene.windows.len() <= before + 1, "{shown}");
}

#[test]
fn wallet_comes_in_at_the_edge_and_goes_with_the_pointer() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    let shown = |seat: &Seat| {
        let mut rails = seat.scene.rails.iter();
        rails.any(|rail| rail.id == "wallet" && rail.shown)
    };
    let focus = seat.scene.focus.clone();
    seat.does(Did::Edge { inside: true });
    assert!(shown(&seat));
    assert_eq!(seat.scene.focus, focus, "nobody asked for the keyboard");
    seat.does(Did::Edge { inside: false });
    assert!(!shown(&seat));
    // One that somebody opened stays when the pointer goes over the edge.
    seat.press("bar.wallet");
    seat.does(Did::Edge { inside: true });
    seat.does(Did::Edge { inside: false });
    assert!(shown(&seat));
    seat.press("bar.wallet");
    // And one that came in and was used stays, too.
    seat.does(Did::Edge { inside: true });
    seat.press("rail.wallet.privacy");
    seat.does(Did::Edge { inside: false });
    assert!(shown(&seat));
}

#[test]
fn the_keys_reach_every_window_that_is_not_put_away() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.press("bar.overview");
    seat.press("space-add");
    seat.does(Did::Drop {
        id: "window.w1".into(),
        on: Some("space-add".into()),
        x: 0,
        y: 0,
    });
    seat.key(Key::Escape);
    seat.press("bar.overview");
    seat.press("space.desktop");
    seat.press("space.desktop");
    seat.press("dock.app.wallet");
    // Library is on another desktop, and comes with its desktop.
    seat.key(Key::Cycle);
    assert_eq!(seat.front(), Some("library"));
    assert!(seat.window("library").shown && !seat.window("wallet").shown);
    // Backwards from the start: the one that was used longest ago.
    seat.press("dock.app.system");
    seat.key(Key::SwitchBack);
    let chosen = seat.panel().chosen.clone().unwrap();
    assert_eq!(
        chosen,
        format!("window.{}", seat.scene.windows[0].id),
        "the last of the list"
    );
    seat.key(Key::Escape);
    seat.key(Key::Grow);
    assert_eq!(seat.window("system").placed, Placed::Maximized);
    seat.key(Key::Grow);
    assert_eq!(seat.window("system").placed, Placed::Free);
}

// -- finding things -----------------------------------------------------------

fn place(id: &str, kind: PlaceKind, title: &str, app: &str, start: u64) -> PlaceFact {
    PlaceFact {
        id: id.into(),
        kind,
        title: title.into(),
        detail: format!("About {title}"),
        words: String::new(),
        icon: Icon::App(app.into()),
        app: app.into(),
        start,
    }
}

#[test]
fn a_search_finds_files_people_and_settings_and_leads_on() {
    let mut home = facts();
    home.places = vec![
        place("person:1", PlaceKind::Person, "Renate", "chat-room", 11),
        place("person:2", PlaceKind::Person, "Rene", "people", 0),
        PlaceFact {
            words: "fingerprint face".into(),
            ..place(
                "settings:keys",
                PlaceKind::HomeSetting,
                "Passkeys",
                "system",
                12,
            )
        },
    ];
    let mut seat = Seat::new();
    seat.hears(&home);
    let typed = |seat: &mut Seat, text: &str| {
        seat.does(Did::Type {
            id: "search.text".into(),
            text: text.into(),
        });
    };
    let asked = |seat: &Seat| {
        let find = |want: &Want| match want {
            Want::Find(text) => Some(text.clone()),
            _ => None,
        };
        seat.wishes.iter().filter_map(find).collect::<Vec<_>>()
    };
    seat.key(Key::Search);
    typed(&mut seat, "ren");
    typed(&mut seat, "rent ");
    // The same words with a space more are no new question.
    typed(&mut seat, "rent");
    assert_eq!(asked(&seat), ["", "ren", "rent"]);
    let found = |text: &str, files: Vec<PlaceFact>, total| {
        Told::Found(Box::new(Found {
            text: text.into(),
            files,
            total,
            reading: false,
            failed: false,
        }))
    };
    // The answer to the words before comes late and changes nothing.
    let late = place("file:late", PlaceKind::File, "Rental", "library", 1);
    seat.tell(vec![found("ren", vec![late], 1)]);
    assert!(!seat.sees("found.file:late"));
    let lease = place("file:lease", PlaceKind::Text, "Lease", "library", 21);
    seat.tell(vec![found("rent", vec![lease], 30)]);
    let groups = |seat: &Seat| {
        let parts = seat.panel().parts.iter();
        parts.map(|part| part.label.clone()).collect::<Vec<_>>()
    };
    assert_eq!(groups(&seat), ["Files", "Chat", "Ask"]);
    assert!(seat.labels().contains(&"Show all 30 in Library".into()));
    seat.press("found.more:files");
    assert_eq!(seat.window("library").start, Start::Words("rent".into()));

    // A person who writes back in a chat, and one who does not.
    seat.key(Key::Search);
    typed(&mut seat, "ren");
    assert_eq!(groups(&seat), ["People", "Chat", "Ask"]);
    seat.press("found.person:1");
    assert_eq!(seat.window("chat-room").start, Start::Ticket(11));
    seat.key(Key::Search);
    typed(&mut seat, "rene");
    seat.key(Key::Enter);
    assert_eq!(seat.front(), Some("people"));
    // A setting is found by words that it does not show.
    seat.key(Key::Search);
    typed(&mut seat, "finger");
    assert_eq!(seat.panel().chosen.as_deref(), Some("found.settings:keys"));
    seat.key(Key::Enter);
    assert_eq!(
        seat.window("system").start,
        Start::Settings(SettingsPage::Page(12))
    );
    // Enter leads to Chat only when the person chose that row.
    seat.key(Key::Search);
    typed(&mut seat, "xyz");
    seat.tell(vec![found("xyz", Vec::new(), 0)]);
    assert_eq!(seat.panel().chosen, None);
    seat.key(Key::Enter);
    assert!(!seat.scene.panels.is_empty());
    seat.key(Key::Down);
    assert_eq!(seat.panel().chosen.as_deref(), Some("found.ask:chat"));
    seat.key(Key::Enter);
    let words = Want::Turn {
        id: seat.window("chat-room").id.clone(),
        start: Start::Words("xyz".into()),
    };
    assert!(seat.wishes.contains(&words));
}

#[test]
fn what_is_still_looked_for_changes_no_choice_and_is_not_called_nothing() {
    let mut seat = Seat::new();
    let typed = |seat: &mut Seat, text: &str| {
        seat.does(Did::Type {
            id: "search.text".into(),
            text: text.into(),
        });
    };
    let file = |name: &str| place(&format!("file:{name}"), PlaceKind::File, name, "library", 3);
    let answer = |text: &str, files: Vec<PlaceFact>, reading, failed| {
        Told::Found(Box::new(Found {
            text: text.into(),
            total: files.len() as u32,
            files,
            reading,
            failed,
        }))
    };
    seat.key(Key::Search);
    typed(&mut seat, "ma");
    seat.key(Key::Down);
    let chosen = seat.panel().chosen.clone();
    assert!(chosen.is_some());
    // More comes and stands before it. What the person chose stays chosen.
    let files = vec![file("Map"), file("Mail")];
    seat.tell(vec![answer("ma", files, true, false)]);
    assert_eq!(seat.panel().chosen, chosen);
    let last = |seat: &Seat| seat.labels().last().unwrap().clone();
    assert!(last(&seat).contains("still reading"));
    // While the next answer is on its way, what still fits stays.
    typed(&mut seat, "map");
    assert!(seat.sees("found.file:Map") && !seat.sees("found.file:Mail"));

    // Enter came first. The first file opens when it is here.
    typed(&mut seat, "zz");
    seat.does(Did::Send {
        id: "search.text".into(),
        text: "zz".into(),
    });
    assert!(seat.windows().is_empty());
    seat.tell(vec![answer("zz", vec![file("zz top")], false, false)]);
    assert_eq!(seat.window("library").start, Start::Ticket(3));

    // Home could not look: it says so, and Library may.
    seat.key(Key::Search);
    typed(&mut seat, "qq");
    seat.tell(vec![answer("qq", Vec::new(), false, true)]);
    assert!(seat.labels().contains(&"Look for “qq” in Library".into()));
    assert!(!seat
        .labels()
        .iter()
        .any(|label| label.contains("No results")));
}

// -- notices ------------------------------------------------------------------

#[test]
fn a_friend_who_writes_is_a_notice_unless_it_is_quiet() {
    let friend = |at_ms: u64| NewsFact {
        title: "Bo".into(),
        text: "The words stay in Chat".into(),
        start: 5,
        at_ms,
        ..request("dm:bo", NewsKind::Friend)
    };
    let now = |news: Vec<NewsFact>| Facts { news, ..facts() };
    let mut seat = Seat::new();
    seat.hears(&now(vec![friend(1_000)]));
    let toast = seat.scene.toast.clone().unwrap();
    assert_eq!((toast.title.as_str(), toast.text.as_str()), ("Bo", ""));
    // It was read elsewhere: the notice goes.
    let read = NewsFact {
        read: true,
        ..friend(1_000)
    };
    seat.hears(&now(vec![read.clone()]));
    assert!(seat.scene.toast.is_none());
    // The next message in the same chat is news again.
    seat.hears(&now(vec![friend(2_000)]));
    assert!(seat.scene.toast.is_some());
    // A request that waits for an answer is not covered by a message.
    let asks = request("n1", NewsKind::Contact);
    seat.hears(&now(vec![friend(2_000), asks.clone()]));
    seat.hears(&now(vec![friend(3_000), asks]));
    assert_eq!(seat.scene.toast.as_ref().unwrap().title, "Contact request");
    seat.hears(&now(vec![read]));
    // In the quiet hours and while Chat is read there is none.
    let quiet = Facts {
        quiet: true,
        ..now(vec![friend(4_000)])
    };
    seat.hears(&quiet);
    assert!(seat.scene.toast.is_none());
    seat.press("dock.app.chat-room");
    seat.hears(&now(vec![friend(5_000)]));
    assert!(seat.scene.toast.is_none());
    seat.press("away.w1");
    seat.hears(&now(vec![friend(6_000)]));
    seat.press("toast.open");
    let chat = seat.window("chat-room");
    assert!(chat.shown);
    let opens = Want::Turn {
        id: chat.id.clone(),
        start: Start::Ticket(5),
    };
    assert!(seat.wishes.contains(&opens));
}

#[test]
fn a_message_opens_its_chat_from_the_notice_and_from_history() {
    let mut seat = Seat::new();
    let mut now = facts();
    now.news = vec![NewsFact {
        title: "Ann".into(),
        start: 5,
        ..request("direct-message:direct:ann", NewsKind::Friend)
    }];
    seat.hears(&now);
    seat.press("toast.close");
    seat.hears(&now);
    assert!(seat.scene.toast.is_none(), "the same message is no news");
    now.news[0].at_ms += 1;
    seat.hears(&now);
    assert_eq!(seat.scene.toast.as_ref().unwrap().title, "Ann");
    seat.press("toast.open");
    assert_eq!(seat.window("chat-room").start, Start::Ticket(5));
    seat.press("bar.clock");
    seat.press("news.direct-message:direct:ann");
    assert_eq!(seat.windows(), ["chat-room"]);
    let id = seat.window("chat-room").id.clone();
    let start = Start::Ticket(5);
    assert!(seat.wishes.contains(&Want::Turn { id, start }));
}

#[test]
fn a_notice_says_what_a_wallet_is_asked_for_and_leaves_out_what_is_no_news() {
    let mut seat = Seat::new();
    let asks = NewsFact {
        asks: Asks::Allowance,
        asker: Asker::Browser,
        ..request("w1", NewsKind::Wallet)
    };
    let mut home = facts();
    home.news = vec![asks];
    seat.hears(&home);
    let toast = seat.scene.toast.clone().unwrap();
    assert_eq!(toast.title, "A site in Browser asks");
    assert!(toast.text.starts_with("To allow a payment."));
    // The makers of apps sell a pass in Marketplace.
    home.news = vec![NewsFact {
        asks: Asks::Sale,
        asker: Asker::Marketplace,
        ..request("w3", NewsKind::Wallet)
    }];
    seat.hears(&home);
    let toast = seat.scene.toast.clone().unwrap();
    assert_eq!(toast.title, "Marketplace asks");
    assert!(toast.text.starts_with("To put something up for sale."));
    home.news = vec![request("u1", NewsKind::Update)];
    seat.hears(&home);
    let toast = seat.scene.toast.clone().unwrap();
    assert_eq!(toast.title, "New version of an app");
    assert_eq!(toast.text, "You can update it in Inbox.");
    // Community asks at its own door, and this question stands in its app.
    home.news = vec![
        request("c1", NewsKind::Community),
        NewsFact {
            here: true,
            ..request("w2", NewsKind::Web)
        },
    ];
    seat.hears(&home);
    assert!(seat.scene.toast.is_none());
}

#[test]
fn the_list_of_news_has_the_time_of_home_and_keeps_what_was_cleared_away() {
    let mut seat = Seat::new();
    let at = |id: &str, at_ms| NewsFact {
        at_ms,
        ..request(id, NewsKind::Plain)
    };
    let mut home = facts();
    let day = 100 * DAY;
    home.news = vec![at("old", day - 5), at("new", day + 5), at("undated", 0)];
    seat.hears(&home);
    seat.press("bar.clock");
    let ids = |seat: &Seat| {
        let cells = seat.panel().parts.iter().flat_map(|part| &part.cells);
        let news = cells.filter(|cell| cell.id.starts_with("news.") && cell.id != "news.clear");
        news.map(|cell| (cell.id.clone(), cell.at_ms))
            .collect::<Vec<_>>()
    };
    let id = |name: &str| format!("news.{name}");
    let listed = [
        (id("undated"), None),
        (id("new"), Some(day + 5)),
        (id("old"), Some(day - 5)),
    ];
    assert_eq!(ids(&seat), listed);
    // Home names them until Inbox settles them. Cleared is cleared.
    seat.press("news.clear");
    seat.hears(&home);
    assert!(ids(&seat).is_empty());
    // A new message in the same chat is news again.
    home.news[0].at_ms = day + 9;
    seat.hears(&home);
    assert_eq!(ids(&seat), [(id("old"), Some(day + 9))]);
}

#[test]
fn approvals_are_counted_without_messages_and_answered_where_they_wait() {
    let mut home = facts();
    (home.unread, home.attention) = (3, 3);
    (home.approvals, home.wallet_waits) = (2, 1);
    let mut seat = Seat::new();
    seat.hears(&home);
    seat.press("bar.status");
    let row = seat.cells().find(|cell| cell.id == "status.approvals");
    assert_eq!(row.unwrap().detail, "2 pending");
    seat.press("status.approvals");
    let shown = |seat: &Seat| {
        let mut rails = seat.scene.rails.iter().filter(|rail| rail.shown);
        rails.next().map(|rail| rail.id.clone())
    };
    assert_eq!(shown(&seat).as_deref(), Some("wallet"));
    let activity = seat.cells().find(|cell| cell.id == "rail.wallet.activity");
    assert_eq!(activity.unwrap().badge, "1");
    home.wallet_waits = 0;
    seat.hears(&home);
    seat.press("bar.status");
    seat.press("status.approvals");
    assert_eq!(shown(&seat).as_deref(), Some("inbox"));
}

// -- with the keys ------------------------------------------------------------

#[test]
fn windows_icons_and_pins_are_moved_with_the_keys() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.does(Did::Place {
        id: "w1".into(),
        to: Rect::new(70, 80, 600, 400),
    });
    let from = seat.window("library").place;
    seat.key(Key::SnapLeft);
    seat.press("bar.menu.1");
    seat.press("menu.1.6.__window-move");
    let moving = seat.scene.moving.clone().unwrap();
    assert_eq!(moving.id, "w1");
    assert!(moving.text.starts_with("Moving Library. Arrow keys move"));
    assert_eq!(seat.window("library").place, from, "off its edge");
    seat.key(Key::Right);
    seat.key(Key::SmallDown);
    let now = seat.window("library").place;
    assert_eq!((now.x - from.x, now.y - from.y), (24, 4));
    let said = format!("Library: {} from the left, {} from the top", now.x, now.y);
    assert_eq!(seat.scene.say, said);
    // It always stays wholly on the screen.
    for _ in 0..60 {
        seat.key(Key::Right);
    }
    assert!(seat.window("library").place.right() <= 1272);
    seat.key(Key::Escape);
    assert!(seat.scene.moving.is_none());
    assert_eq!(seat.window("library").placed, Placed::Left);

    seat.press("bar.menu.1");
    seat.press("menu.1.7.__window-resize");
    seat.key(Key::Left);
    let sized = seat.window("library").place;
    assert_eq!((sized.w, sized.h), (from.w - 24, from.h));
    // A press anywhere keeps it.
    seat.does(Did::Into { id: "w1".into() });
    assert!(seat.scene.moving.is_none());
    assert_eq!(seat.window("library").place, sized);

    let file = "icon.object:localhost://Users/self/Desktop/a.md";
    let at = |seat: &Seat| {
        let icon = seat
            .scene
            .icons
            .iter()
            .find(|icon| icon.id == file)
            .unwrap();
        (icon.x, icon.y)
    };
    let before = at(&seat);
    seat.menu(file);
    seat.press("context.move");
    // The keyboard goes to the icon, and the page says so. That is no press.
    seat.tell(vec![Told::Did(Did::Icons { here: true })]);
    seat.key(Key::Right);
    assert_eq!(at(&seat), (before.0 + 96, before.1));
    seat.key(Key::Enter);
    assert_eq!(seat.scene.say, "a.md stays here");
    assert_eq!(at(&seat), (before.0 + 96, before.1));

    seat.menu("dock.app.people");
    seat.press("context.move-pin");
    seat.key(Key::Left);
    assert_eq!(seat.dock()[2], "dock.app.people");
    assert_eq!(seat.scene.say, "People: Number 1 of 7");
    seat.key(Key::Escape);
    assert_eq!(seat.dock()[3], "dock.app.people");
}

#[test]
fn a_phone_is_arranged_without_a_drag() {
    let mut seat = Seat::phone();
    let tiles = |seat: &Seat| {
        let pages = seat.scene.home.clone().unwrap().pages;
        let ids = pages
            .into_iter()
            .map(|page| page.into_iter().map(|tile| tile.id));
        ids.map(|page| page.collect::<Vec<_>>()).collect::<Vec<_>>()
    };
    let before = tiles(&seat);
    let first = before[0][0].clone();
    seat.menu(&first);
    // It is the first one: nothing is before it.
    assert!(!seat.sees("context.phone-before"));
    seat.press("context.phone-after");
    assert_eq!(tiles(&seat)[0][1], first);
    let of = before[0].len();
    let said = format!("is number 2 of {of} on page 1");
    assert!(seat.scene.say.ends_with(&said), "{}", seat.scene.say);
    // Past the last place of the last page a new page begins.
    for _ in 0..of - 2 {
        seat.menu(&first);
        seat.press("context.phone-after");
    }
    assert_eq!(tiles(&seat)[0].last(), Some(&first));
    seat.menu(&first);
    seat.press("context.phone-after");
    assert_eq!(tiles(&seat)[1], std::slice::from_ref(&first));
    assert_eq!(seat.scene.home.as_ref().unwrap().page, 1);
    seat.menu(&first);
    assert!(!seat.sees("context.phone-after"));
    seat.press("context.phone-before");
    assert_eq!(tiles(&seat).len(), 1);
    // In the Dock it goes from place to place and no further.
    seat.menu("dock.app.people");
    seat.press("context.phone-before");
    assert_eq!(seat.dock()[1], "dock.app.people");
    seat.menu("dock.app.people");
    assert!(!seat.sees("context.phone-before") && seat.sees("context.phone-after"));
}

#[test]
fn the_way_back_of_a_phone_goes_one_step_and_then_leaves_home() {
    let mut seat = Seat::phone();
    assert!(
        !seat.scene.back,
        "nothing is open: the way back leaves Home"
    );
    seat.press("tile.wallet");
    seat.press("dock.handle");
    seat.press("dock.app.library");
    assert!(seat.scene.back);
    seat.does(Did::Back);
    assert_eq!(seat.front(), Some("wallet"), "one window, not all of them");
    seat.does(Did::Back);
    assert!(seat.scene.home.as_ref().unwrap().shown && !seat.scene.back);
    assert_eq!(seat.windows().len(), 2);
    seat.press("bar.clock");
    assert!(seat.scene.back);
    seat.does(Did::Back);
    assert!(seat.scene.panels.is_empty() && !seat.scene.back);
}

#[test]
fn a_phone_offers_the_windows_of_an_app_and_measures_its_room() {
    let mut seat = Seat::phone();
    seat.press("dock.app.library");
    seat.menu("dock.app.library");
    assert!(seat
        .labels()
        .starts_with(&["Library".into(), String::new()]));
    seat.press("context.new-window");
    assert_eq!(seat.windows(), ["library", "library"]);
    seat.menu("dock.app.library");
    seat.press("context.close-all");
    assert!(seat.windows().is_empty());
    // The page measured less room than the size of the screen promised.
    let mut small = screen(390, 760, Size::Phone);
    // A name of two lines is never cut: three rows need 312.
    for (high, rows) in [(311, 2), (312, 3), (578, 5)] {
        small.tiles_h = high;
        seat.tell(vec![Told::Screen(small.clone())]);
        assert_eq!(seat.scene.home.as_ref().unwrap().rows, rows, "{high}");
    }

    // A full screen has no place on a phone. Its window goes on.
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.press("grow.w1");
    seat.tell(vec![Told::Screen(screen(390, 760, Size::Phone))]);
    assert_eq!(seat.scene.space.kind, SpaceKind::Desktop);
    assert!(seat.window("library").shown);
}

#[test]
fn a_window_follows_the_name_of_its_app_and_keeps_a_name_of_its_own() {
    let mut home = facts();
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.press("dock.app.browser");
    let id = seat.window("browser").id.clone();
    let title = "A page".to_string();
    let now = ContentNow::Open { title };
    seat.tell(vec![Told::Content { id, now }]);
    for app in &mut home.apps {
        app.title = format!("Neu {}", app.title);
    }
    seat.hears(&home);
    assert_eq!(seat.window("library").title, "Neu Library");
    assert_eq!(seat.window("browser").title, "A page");
}

/// The page says the words of Home in the language of the person. A name that
/// is spelled like one of them stays as it is.
#[test]
fn names_are_marked_and_the_words_of_home_are_not() {
    let mut home = facts();
    home.person = "Move".into();
    home.apps[1].title = "Close Window".into();
    home.things[0].name = "Trash".into();
    let mut seat = Seat::new();
    seat.hears(&home);
    let theirs = |text: &str| format!("\u{2068}{text}\u{2069}");
    let has = |seat: &Seat, text: &str| seat.marked.contains(&format!("\"{text}\""));
    seat.press("bar.home");
    assert!(has(&seat, &theirs("Move")) && !has(&seat, "Move"));
    assert!(has(&seat, "Lock Screen"));
    seat.press("dock.app.browser");
    seat.press("bar.menu.0");
    assert!(has(&seat, "Close Window"), "the command");
    assert!(has(&seat, &theirs("Close Window")), "the app");
    seat.menu("dock.app.browser");
    assert!(has(&seat, &format!("Show {}", theirs("Close Window"))));
    seat.key(Key::Search);
    seat.does(Did::Type {
        id: "search.text".into(),
        text: "trash".into(),
    });
    assert!(has(&seat, &theirs("Trash")));
    // A long name that was cut still ends with its mark.
    home.person = "x".repeat(250);
    seat.hears(&home);
    seat.press("bar.home");
    let opened = seat.marked.matches('\u{2068}').count();
    assert_eq!(opened, seat.marked.matches('\u{2069}').count());
}

// -- a phone -----------------------------------------------------------------

#[test]
fn a_phone_starts_with_its_apps_and_a_window_covers_them() {
    let mut seat = Seat::phone();
    let home = seat.scene.home.clone().unwrap();
    assert!(home.shown && home.columns == 4 && home.rows == 5);
    assert_eq!(home.pages.len(), 1);
    // The Dock has room for four beside the Assistant, and nothing is there twice.
    assert_eq!(seat.dock().len(), 5);
    let dock = seat.dock().join(" ");
    for tile in &home.pages[0] {
        assert!(!dock.contains(&tile.id.replace("tile.", "")), "{}", tile.id);
    }
    assert!(seat.scene.icons.is_empty());
    seat.press("tile.wallet");
    assert!(!seat.scene.home.as_ref().unwrap().shown);
    assert!(seat.scene.dock.tucked && !seat.window("wallet").moves);
    seat.press("dock.handle");
    assert!(!seat.scene.dock.tucked);
    seat.does(Did::Back);
    seat.does(Did::Back);
    assert!(seat.scene.home.as_ref().unwrap().shown);
    // The way back never closes an app.
    assert_eq!(seat.windows(), ["wallet"]);
}

#[test]
fn nobody_arranges_a_start_screen_that_an_app_covers() {
    let mut seat = Seat::phone();
    let menu = |seat: &mut Seat, id: &str| {
        seat.does(Did::Menu {
            id: Some(id.into()),
            x: 10,
            y: 10,
        });
        let panels = serde_json::to_string(&seat.scene.panels).unwrap();
        panels.contains("context.edit-home")
    };
    assert!(menu(&mut seat, "tile.wallet"));
    seat.press("context.edit-home");
    assert!(seat.scene.home.as_ref().unwrap().editing);
    // An app comes over it, and the Dock can come up over the app.
    let app = seat.dock().last().unwrap().to_string();
    seat.press(&app);
    let home = seat.scene.home.clone().unwrap();
    assert!(!home.shown && !home.editing);
    seat.press("dock.handle");
    assert!(!menu(&mut seat, &app));
}

#[test]
fn a_phone_is_arranged_without_touching_the_dock_of_the_desktop() {
    let mut seat = Seat::phone();
    seat.does(Did::Menu {
        id: Some("tile.wallet".into()),
        x: 10,
        y: 10,
    });
    seat.press("context.edit-home");
    assert!(seat.scene.home.as_ref().unwrap().editing);
    // While the tiles move, a touch opens nothing.
    seat.press("tile.wallet");
    assert!(seat.scene.windows.is_empty());
    seat.does(Did::Drop {
        id: "tile.wallet".into(),
        on: Some("dock.0".into()),
        x: 0,
        y: 0,
    });
    // The Dock is full, so it stays where it was.
    assert!(!seat.dock().contains(&"dock.app.wallet"));
    seat.does(Did::Drop {
        id: "dock.app.browser".into(),
        on: Some("page.0.0".into()),
        x: 0,
        y: 0,
    });
    seat.does(Did::Drop {
        id: "tile.wallet".into(),
        on: Some("dock.0".into()),
        x: 0,
        y: 0,
    });
    assert_eq!(seat.dock()[1], "dock.app.wallet");
    let home = seat.scene.home.clone().unwrap();
    assert_eq!(home.pages[0][0].id, "tile.browser");
    seat.does(Did::Drop {
        id: "tile.browser".into(),
        on: Some("page.1.0".into()),
        x: 0,
        y: 0,
    });
    assert_eq!(seat.scene.home.as_ref().unwrap().pages[1].len(), 1);
    let layout = seat.keeps().layout.unwrap();
    assert_eq!(layout.taskbar[0], "chat-room");
    assert_eq!(layout.home_dock.unwrap()[0], "wallet");
    seat.does(Did::Back);
    assert!(!seat.scene.home.as_ref().unwrap().editing);
}

#[test]
fn a_phone_that_is_turned_and_a_window_that_gets_small_keep_their_apps() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    seat.key(Key::Search);
    seat.tell(vec![Told::Screen(screen(390, 760, Size::Phone))]);
    assert!(seat.scene.panels.is_empty() && seat.scene.home.is_some());
    assert!(seat.window("library").shown);
    seat.tell(vec![Told::Screen(screen(1280, 760, Size::Desktop))]);
    assert!(seat.scene.home.is_none() && seat.window("library").moves);
}

/// A phone, or a browser window that somebody makes small for a moment, does
/// not cost a person the size of their windows.
#[test]
fn a_window_has_its_own_size_again_when_there_is_room() {
    let mut seat = Seat::new();
    seat.press("dock.app.library");
    let place = Rect::new(300, 90, 900, 500);
    let id = "w1".to_string();
    seat.does(Did::Place { id, to: place });
    seat.press("dock.app.system");
    seat.key(Key::SnapRight);
    let right = seat.window("system").place;
    for small in [
        screen(390, 760, Size::Phone),
        screen(700, 400, Size::Tablet),
    ] {
        seat.tell(vec![Told::Screen(small)]);
        assert!(seat.window("library").place.w <= 700);
        // The next start, on this screen or on a larger one.
        let mut again = Seat::with(facts(), screen(700, 400, Size::Tablet), seat.keeps());
        assert!(again.window("library").place.w < 700);
        again.tell(vec![Told::Screen(screen(1280, 760, Size::Desktop))]);
        assert_eq!(again.window("library").place, place);
        seat.tell(vec![Told::Screen(screen(1280, 760, Size::Desktop))]);
        assert_eq!(seat.window("library").place, place);
        assert_eq!(seat.window("system").place, right);
    }
}

// -- any Home ----------------------------------------------------------------

/// The facts are as long as Home lets them be. What the view shows of them all
/// at once would be too long for a scene.
#[test]
fn a_home_with_long_texts_is_shown_with_less_of_them() {
    let mut full = facts();
    for n in 0..600 {
        let about = format!("{n} {}", "words ".repeat(90));
        let id = format!("app-{n}");
        full.apps.push(AppFact {
            about,
            ..app(&id, &format!("App {n}"), Windows::Many)
        });
    }
    for n in 0..900 {
        let id = format!("localhost://Users/self/Desktop/{}{n}", "a/".repeat(20));
        full.things.push(ThingFact {
            id,
            name: format!("File {n}"),
            about: String::new(),
            kind: ThingKind::File,
            can: vec![ThingUse::Open],
            opens: "documents".into(),
        });
    }
    let mut seat = Seat::with(full, screen(1280, 760, Size::Desktop), Kept::default());
    assert!(seat.scene.icons.len() > 100);
    seat.press("dock.apps");
    let cells = seat.panel().parts.iter().flat_map(|part| &part.cells);
    assert!(cells.clone().count() > 50 && cells.clone().all(|cell| cell.detail.is_empty()));
    // Everything is still found by its name.
    seat.does(Did::Type {
        id: "apps.text".into(),
        text: "App 599".into(),
    });
    assert!(seat.labels().contains(&"App 599".to_string()));
}

#[test]
fn an_empty_home_and_one_with_thousands_of_things_both_have_a_desktop() {
    let mut empty = Seat::with(
        Facts {
            look: facts().look,
            ..Facts::default()
        },
        screen(1280, 760, Size::Desktop),
        Kept::default(),
    );
    assert_eq!(empty.dock(), ["dock.apps"]);
    for id in [
        "dock.apps",
        "bar.search",
        "bar.status",
        "bar.clock",
        "bar.overview",
        "bar.home",
    ] {
        empty.press(id);
        assert!(!empty.scene.panels.is_empty(), "{id}");
    }
    let mut full = facts();
    full.apps = (0..MAX_ICONS)
        .map(|n| app(&format!("app-{n}"), &format!("App {n}"), Windows::Many))
        .collect();
    full.things = (0..200)
        .map(|n| ThingFact {
            id: format!("localhost://Users/self/Desktop/{n}"),
            name: format!("File {n}"),
            about: String::new(),
            kind: ThingKind::File,
            can: vec![ThingUse::Open],
            opens: "documents".into(),
        })
        .collect();
    full.news = (0..MAX_NEWS)
        .map(|n| request(&format!("n{n}"), NewsKind::Contact))
        .collect();
    let mut seat = Seat::with(full, screen(1280, 760, Size::Desktop), Kept::default());
    assert_eq!(seat.scene.icons.len(), 200);
    seat.press("dock.apps");
    assert_eq!(seat.panel().parts.last().unwrap().cells.len(), MAX_ICONS);
    seat.key(Key::Search);
    seat.does(Did::Type {
        id: "search.text".into(),
        text: "app".into(),
    });
    // As many of each kind as a person reads.
    let rows = |seat: &Seat, group: &str| {
        let mut parts = seat.panel().parts.iter();
        parts.find(|part| part.label == group).unwrap().cells.len()
    };
    assert_eq!(rows(&seat, "Apps"), 5);
    seat.does(Did::Type {
        id: "search.text".into(),
        text: "file".into(),
    });
    assert_eq!(rows(&seat, "Files"), 6);
    seat.press("bar.clock");
    assert!(seat.labels().len() > 40);
}

/// Whatever comes, in whatever order, there is a scene within the rules.
#[test]
fn no_order_of_acts_ends_the_view() {
    let mut seat = Seat::new();
    let mut state: u64 = 20_241_224;
    let mut next = |most: usize| {
        // A generator with a fixed start, so that a failure can be repeated.
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) as usize % most
    };
    let keys = [
        Key::Search,
        Key::Overview,
        Key::Shortcuts,
        Key::Close,
        Key::Minimize,
        Key::Cycle,
        Key::Switch,
        Key::SwitchBack,
        Key::SwitchDone,
        Key::SnapLeft,
        Key::Grow,
        Key::Shrink,
        Key::SpaceBefore,
        Key::SpaceNext,
        Key::Peek,
        Key::Escape,
        Key::Enter,
        Key::Up,
        Key::Down,
        Key::Left,
        Key::Right,
        Key::All,
        Key::SmallLeft,
        Key::SmallDown,
    ];
    let mut ids: Vec<String> = [
        "bar.menu.7",
        "menu.0.0.__new-window",
        "menu.x",
        "dock.",
        "dock.app.",
        "icon.",
        "space.",
        "space-add",
        "space-close.desk-1",
        "news.0",
        "news.999",
        "found.0",
        "found.x",
        "page.3",
        "context.pin",
        "context.window.w1",
        "again.w1",
        "close.w9",
        "grow.w1",
        "rail.wallet.x",
        "rail",
        "",
        "home.edit",
        "wish.nobody",
        "reminder.open",
        "status.accent.x",
        "toast.open",
        "window.w2",
        "….…",
    ]
    .map(String::from)
    .to_vec();
    for _ in 0..4_000 {
        let scene = &seat.scene;
        ids.truncate(29);
        ids.extend(seat.cells().map(|cell| cell.id.clone()));
        ids.extend(scene.dock.items.iter().map(|item| item.id.clone()));
        ids.extend(scene.icons.iter().map(|icon| icon.id.clone()));
        for window in &scene.windows {
            for what in ["close", "away", "grow", "window"] {
                ids.push(format!("{what}.{}", window.id));
            }
        }
        ids.retain(|id| !id.is_empty());
        let id = ids[next(ids.len())].clone();
        let other = ids[next(ids.len())].clone();
        let (x, y) = (next(1400) as Px - 60, next(900) as Px - 60);
        let did = match next(12) {
            0..=5 => Did::Press {
                id,
                with: With {
                    more: next(9) == 0,
                    touch: next(9) == 0,
                    ..With::default()
                },
            },
            6 => Did::Menu {
                id: (next(4) > 0).then_some(id),
                x,
                y,
            },
            7 => Did::Drop {
                id,
                on: (next(3) > 0).then_some(other),
                x,
                y,
            },
            8 => Did::Key(keys[next(keys.len())]),
            9 => Did::Place {
                id: format!("w{}", next(12)),
                to: Rect::new(x, y, next(2000) as Px, next(2000) as Px),
            },
            10 => [
                Did::Away,
                Did::Back,
                Did::Swipe(Swipe::Next),
                Did::Double { id },
                Did::Edge {
                    inside: next(2) == 0,
                },
                Did::Icons { here: next(2) == 0 },
            ][next(6)]
            .clone(),
            _ => {
                let size = [Size::Desktop, Size::Phone, Size::Tablet][next(3)];
                let screen = screen(300 + next(1500) as Px, 200 + next(900) as Px, size);
                seat.tell(vec![Told::Screen(screen)]);
                continue;
            }
        };
        seat.does(did);
        // As many windows as a page can hold.
        if seat.scene.windows.len() > 40 {
            let gone = |window: &Window| Told::Content {
                id: window.id.clone(),
                now: ContentNow::Gone,
            };
            let gone = seat.scene.windows.iter().map(gone).collect();
            seat.tell(gone);
        }
        seat.wishes.clear();
    }
}

#[test]
fn this_home_and_system_are_independent_search_results_in_both_languages() {
    for mut seat in [Seat::new(), Seat::phone()] {
        let find = |seat: &mut Seat, words: &str, chosen: &str| {
            seat.key(Key::Search);
            seat.does(Did::Type {
                id: "search.text".into(),
                text: words.into(),
            });
            assert_eq!(seat.panel().chosen.as_deref(), Some(chosen));
            seat.key(Key::Enter);
        };
        seat.press("bar.home");
        seat.press("home.about");
        seat.press("home.update");
        assert_eq!(seat.scene.bar.title, "This Home");
        let id = seat.window("system").id.clone();
        let mut german = facts();
        german.this_home = "Dieses Home".into();
        seat.hears(&german);
        assert_eq!(seat.scene.bar.title, "Dieses Home");
        assert_eq!(seat.window("system").title, "Dieses Home");
        find(&mut seat, "System", "found.app:system");
        assert_eq!(seat.scene.bar.title, "System");
        for query in ["This Home", "Dieses Home"] {
            find(&mut seat, query, &format!("found.window:{id}"));
            assert_eq!(seat.scene.bar.title, "Dieses Home");
            assert_eq!(seat.windows().len(), 2);
        }
        seat.press(&format!("close.{id}"));
        assert_eq!(seat.scene.say, "Dieses Home closed");
        assert_eq!(seat.scene.bar.title, "System");
        for query in ["Dieses Home", "This Home"] {
            find(&mut seat, query, "found.this-home");
            assert_eq!(
                seat.window("system").start,
                Start::Settings(SettingsPage::Home)
            );
            assert_eq!(seat.scene.bar.title, "Dieses Home");
            let id = seat.window("system").id.clone();
            seat.slow = true;
            seat.press(&format!("close.{id}"));
            assert!(seat.scene.say.is_empty());
            seat.tell(vec![Told::Content {
                id,
                now: ContentNow::Gone,
            }]);
            assert_eq!(seat.scene.say, "Dieses Home closed");
            seat.slow = false;
        }
        seat.press("bar.status");
        seat.press("status.home");
        assert_eq!(seat.scene.bar.title, "Dieses Home");
        seat.hears(&facts());
        assert_eq!(seat.scene.bar.title, "This Home");
    }
}

#[test]
fn a_setting_on_this_home_keeps_its_ticket_and_leaves_the_app_alone() {
    for title in ["Updates", "Passkeys", "Recovery Kit"] {
        for mut seat in [Seat::new(), Seat::phone()] {
            let mut home = facts();
            let setting = place("settings:1", PlaceKind::HomeSetting, title, "system", 7);
            home.places = vec![setting];
            seat.hears(&home);
            seat.press("bar.home");
            seat.press("home.settings");
            seat.key(Key::Search);
            seat.does(Did::Type {
                id: "search.text".into(),
                text: title.into(),
            });
            seat.key(Key::Enter);
            assert_eq!(seat.windows(), ["system", "system"]);
            let page = seat.window("system");
            assert_eq!(page.start, Start::Settings(SettingsPage::Page(7)));
            assert_eq!(page.title, "This Home");
            let id = page.id.clone();
            seat.tell(vec![Told::Content {
                id: id.clone(),
                now: ContentNow::Open {
                    title: "System".into(),
                },
            }]);
            assert_eq!(seat.scene.bar.title, "This Home");
            seat.press(&format!("close.{id}"));
            assert_eq!(seat.scene.say, "This Home closed");
            assert_eq!(seat.scene.bar.title, "System");
        }
    }
}

#[test]
fn the_page_that_opens_in_place_of_system_has_its_own_name() {
    for mut seat in [Seat::new(), Seat::phone()] {
        let mut home = facts();
        let setting = place("settings:2", PlaceKind::Setting, "Sounds", "system", 12);
        home.places = vec![setting];
        seat.hears(&home);
        seat.key(Key::Search);
        seat.does(Did::Type {
            id: "search.text".into(),
            text: "Sounds".into(),
        });
        seat.key(Key::Enter);
        assert_eq!(seat.window("system").start, Start::Ticket(12));
        assert_eq!(seat.scene.bar.title, "System");
        let id = seat.window("system").id.clone();
        seat.tell(vec![Told::Content {
            id,
            now: ContentNow::HomePage,
        }]);
        assert_eq!(seat.scene.bar.title, "This Home");
        assert_eq!(seat.window("system").title, "This Home");
    }
}
