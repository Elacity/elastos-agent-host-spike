//! The kit without a Home.

use std::collections::BTreeSet;

use elastos_capsule_os::v3::fake::{play, FakeHome};
use elastos_capsule_os::v3::words::Body;
use elastos_capsule_os::v3::{
    Dropped, Event, FormValue, Happening as H, KeyPress, Refused, Service, Value, WindowWidth,
};

use super::*;

fn show(page: &str) -> Event {
    Event::of(H::PageShown("tabs".into(), page.into()))
}

fn press(id: &str) -> Event {
    Event::Did(elastos_capsule_os::v3::words::Event {
        window: 0,
        press: Some(1),
        what: H::Pressed(id.into()),
    })
}

/// A kit that did all this, and the Home it did it in.
fn after(home: FakeHome, events: Vec<Event>) -> (Kit, FakeHome) {
    let (mut kit, mut home) = (Kit::default(), home);
    let begun = Event::of(H::WindowShown(WindowWidth::Wide));
    let events = std::iter::once(begun).chain(events).collect();
    play(&mut kit, &mut home, events).unwrap();
    (kit, home)
}

fn said(home: &FakeHome) -> String {
    match home.element(0, "did").unwrap().body {
        Body::Status(status) => status.text,
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_kit_uses_every_element() {
    let (_, home) = after(FakeHome::new(), vec![press("ask-name")]);
    let kinds: BTreeSet<_> = home
        .elements(0)
        .iter()
        .map(|element| {
            let name = format!("{:?}", element.body);
            name.split('(').next().unwrap().to_owned()
        })
        .collect();
    let every = [
        "Badge",
        "Button",
        "Choice",
        "Dialog",
        "Editor",
        "Field",
        "FileButton",
        "Form",
        "Group",
        "Image",
        "Menu",
        "Page",
        "Rows",
        "Rule",
        "Slider",
        "Split",
        "Status",
        "Surface",
        "Tabs",
        "Text",
        "Toggle",
    ];
    for kind in every {
        assert!(kinds.contains(kind), "the kit has no {kind}");
    }
    // Something is on its way only for a while.
    let home = FakeHome::new();
    home.answer(
        Service::Assistant,
        "models",
        Ok(r#"{"models":[{"id":"m1"}]}"#),
    );
    let question = vec![FormValue {
        id: "question".into(),
        value: Value::Text("Why?".into()),
    }];
    let asks = Event::of(H::FormSent("ask".into(), question));
    let (_, home) = after(home, vec![asks]);
    let bar = home.element(0, "answering").unwrap();
    assert!(matches!(bar.body, Body::Progress(_)));
    assert_eq!(kinds.len(), every.len());
}

/// A model can break off in the middle. The person keeps what it said.
#[test]
fn an_answer_that_breaks_off_shows_its_words_and_then_why() {
    let home = FakeHome::new();
    home.answer(
        Service::Assistant,
        "models",
        Ok(r#"{"models":[{"id":"m1"}]}"#),
    );
    let question = vec![FormValue {
        id: "question".into(),
        value: Value::Text("Why?".into()),
    }];
    let asks = Event::of(H::FormSent("ask".into(), question));
    // The first task of this Home, with what came before the end.
    let task = 1;
    home.finish_task(task, b"Because of");
    let why = Refused::unavailable("The model stopped.");
    let breaks_off = Event::of(H::Ended(task, Ending::Failed(why)));
    let (_, home) = after(home, vec![asks, breaks_off]);
    match home.element(0, "answer").unwrap().body {
        Body::Text(text) => {
            assert_eq!(text.spans[0].text, "Because of\n\nThe model stopped.");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_long_list_comes_in_parts_and_loses_what_is_dropped_on_the_bin() {
    let home = FakeHome::new();
    let (_, home) = after(home, vec![show("files")]);
    let wants = home.wants(0, "table", 4_900, 100);
    let (_, home) = after(home, vec![show("files"), wants]);
    assert_eq!(home.rows(0, "table").len(), 100);
    assert_eq!(home.rows(0, "table")[&4_999].key, "r4999");

    let keys = vec!["r1".to_owned(), "r2".to_owned()];
    let rows = Dropped::Rows("table".into(), keys);
    let dropped = Event::of(H::DroppedOn("bin".into(), None, rows));
    let (_, home) = after(FakeHome::new(), vec![show("files"), dropped]);
    assert_eq!(said(&home), "2 taken out.");
    match home.element(0, "table").unwrap().body {
        Body::Rows(list) => assert_eq!((list.total, list.version), (4_998, 2)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_file_comes_in_and_the_chosen_names_go_out() {
    let home = FakeHome::new();
    let file = home.hand_over("a.txt", "text/plain", b"hello");
    let chosen = Event::of(H::FilesChosen("open".into(), vec![file]));
    let rows = Event::of(H::RowsChosen("table".into(), vec!["r7".into()]));
    let (_, home) = after(home, vec![show("files"), chosen, rows, press("save-list")]);
    match home.element(0, "shown-text").unwrap().body {
        Body::Text(text) => assert_eq!(text.spans[0].text, "hello"),
        other => panic!("{other:?}"),
    }
    let saved = home.saved();
    assert_eq!(saved.len(), 1);
    assert_eq!(
        (saved[0].0.name.as_str(), saved[0].1.as_slice()),
        ("pieces.txt", &b"r7\n"[..])
    );
}

#[test]
fn a_message_goes_to_its_room_and_tasks_in_the_text_are_marked() {
    let open = Event::of(H::RowOpened("rooms".into(), "room-1".into()));
    let words = vec![FormValue {
        id: "message".into(),
        value: Value::Text("Noon it is".into()),
    }];
    let sent = Event::of(H::FormSent("say".into(), words));
    let (kit, home) = after(FakeHome::new(), vec![show("notes"), open, sent]);
    assert_eq!(kit.notes.unread(), 1);
    let rows = kit.notes.rows("messages", 0, 10);
    assert_eq!(rows.len(), 2);
    assert!(rows[1].own && rows[1].cells[0][0].text == "Noon it is");
    assert!(home.text(0, "text").contains("TODO"));
}

#[test]
fn the_ball_moves_while_it_is_shown_and_only_then() {
    let space = KeyPress {
        code: "Space".into(),
        text: " ".into(),
        down: true,
        repeated: false,
    };
    let jump = Event::of(H::Key("game-picture".into(), space));
    let (kit, home) = after(FakeHome::new(), vec![show("game"), press("play"), jump]);
    assert_eq!(kit.game.jumps(), 1);
    assert!(home.frames() > 0);
    let (_, home) = after(
        FakeHome::new(),
        vec![show("game"), press("play"), show("basics")],
    );
    let before = home.frames();
    let (_, home) = after(FakeHome::new(), vec![show("basics")]);
    assert_eq!(home.frames(), 0);
    assert!(before < 5);
}

#[test]
fn what_home_refuses_is_said_and_the_kit_goes_on() {
    let home = FakeHome::new();
    home.deny();
    let (_, home) = after(home, vec![show("home"), press("people")]);
    assert!(!said(&home).is_empty());
    let home = FakeHome::new();
    let list = r#"{"contacts":[{"id":"a"},{"id":"b"}],"nearby":[]}"#;
    home.answer(Service::Contacts, "list", Ok(list));
    let events = vec![
        show("home"),
        press("people"),
        press("badge"),
        press("library"),
    ];
    let (kit, home) = after(home, events);
    assert_eq!(kit.home.people, "Home knows 2 contacts and people nearby.");
    assert_eq!(home.badge_now(), 3);
    assert_eq!(home.opened(), [("library".to_owned(), "{}".to_owned())]);
}

#[test]
fn a_second_window_opens_once_and_closes() {
    let closed = |window| {
        Event::Did(elastos_capsule_os::v3::words::Event {
            window,
            press: None,
            what: H::WindowClosed,
        })
    };
    let (kit, home) = after(FakeHome::new(), vec![press("second"), press("second")]);
    let window = kit.second.unwrap();
    assert_eq!(home.title(window), "A second window");
    let (kit, _) = after(FakeHome::new(), vec![press("second"), closed(window)]);
    assert_eq!(kit.second, None);
}

#[test]
fn texts_go_into_json_and_come_out() {
    assert_eq!(
        files::quoted("a \"b\" \\ \n\u{1}"),
        r#""a \"b\" \\ \n\u0001""#
    );
    assert_eq!(
        files::first_text(r#"{"x":[{"id":"m1"}]}"#, "id"),
        Some("m1")
    );
    assert_eq!(files::first_text(r#"{"id":""}"#, "id"), Some(""));
    assert_eq!(files::first_text("{}", "id"), None);
}

#[test]
fn the_picture_is_a_png_of_its_size() {
    let png = paint::sunrise();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&png[16..24], [0, 0, 0, 96, 0, 0, 0, 64]);
    assert!(png.ends_with(b"IEND\xae\x42\x60\x82"));
}
