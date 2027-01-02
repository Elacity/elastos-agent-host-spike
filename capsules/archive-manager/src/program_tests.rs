use elastos_capsule_os::v3::fake::{drive, FakeHome};
use elastos_capsule_os::v3::words::{Body, Tone};
use elastos_capsule_os::v3::{run, Events};
use serde_json::json;

use super::*;
use crate::{archive, chooser};

const URI: &str = "localhost://Users/me/Trip.zip";

fn opened() -> Event {
    Event::Started(json!({ "archive": URI }).to_string().into_bytes())
}

fn listed(home: &FakeHome, task: u64) -> Event {
    let entries: Vec<_> = (0..300)
        .map(|at| json!({"shown": format!("{at}.txt"), "size": at}))
        .collect();
    let answer = json!({"status": "ok", "data": {
        "revision": "rev:1", "name": "Trip.zip", "from": 0, "total": 300, "entries": entries,
        "truncated": false, "folders": [{"id": "documents", "label": "Documents"}],
    }});
    home.finish_task(task, answer.to_string().as_bytes())
}

/// Events as they come from Home: while the app has something to do, nothing
/// new has happened yet.
struct Later(Vec<Event>);

impl Events for Later {
    async fn next(&mut self, wait: bool) -> Option<Vec<Event>> {
        match wait {
            true if self.0.is_empty() => None,
            true => Some(vec![self.0.remove(0)]),
            false => Some(Vec::new()),
        }
    }
}

fn play(app: &mut Archive, home: &mut FakeHome, events: Vec<Event>) -> Answer {
    drive(run(app, home, &mut Later(events)))
}

fn did(what: Happening) -> Event {
    Event::of(what)
}

fn said(home: &FakeHome, id: &str) -> (String, Tone) {
    match home.element(0, id).map(|element| element.body) {
        Some(Body::Status(status)) => (status.text, status.tone),
        other => panic!("{id} says nothing: {other:?}"),
    }
}

/// From the opened file to the copied one, through the library's own loop.
#[test]
fn the_app_shows_reads_and_copies_what_its_person_opened() {
    let mut home = FakeHome::new();
    let mut app = Archive::default();
    let text = json!({"status": "ok", "data": {"text": "hello", "truncated": false}});
    let working = json!({"status": "error", "code": "working", "done": 1, "of": 300});
    let copied = json!({"status": "ok", "data": {"folder": "Documents", "written": 300}});
    let events = vec![
        opened(),
        listed(&home, 1),
        did(Happening::RowsWanted(archive::ITEMS.into(), 2, 0, 200)),
        did(Happening::RowOpened(archive::ITEMS.into(), "1".into())),
        home.finish_task(2, text.to_string().as_bytes()),
        did(Happening::Pressed("extract".into())),
        did(Happening::Confirmed(archive::EXTRACT.into())),
        home.finish_task(3, working.to_string().as_bytes()),
        home.finish_task(4, copied.to_string().as_bytes()),
    ];
    play(&mut app, &mut home, events).unwrap();
    assert_eq!(home.title(0), "Trip.zip");
    assert_eq!(home.rows(0, archive::ITEMS).len(), 200);
    assert!(home.element(0, "look.text.0").is_some());
    assert_eq!(
        said(&home, "notice"),
        ("300 items copied to Documents.".into(), Tone::Good)
    );
    assert!(!app.is_live() && app.tasks.is_empty());
}

#[test]
fn a_right_that_is_refused_or_ends_is_said_and_asked_for_again() {
    let mut home = FakeHome::new();
    let mut app = Archive::default();
    home.deny();
    let pressed = || did(Happening::Pressed("open".into()));
    play(&mut app, &mut home, vec![pressed()]).unwrap();
    let why = ("the person said no".to_string(), Tone::Bad);
    assert_eq!(said(&home, "chooser.said"), why);
    assert!(home.asked().is_empty());
    let mut library = did(Happening::Pressed(chooser::LIBRARY.into()));
    if let Event::Did(event) = &mut library {
        event.press = Some(7);
    }
    play(&mut app, &mut home, vec![library]).unwrap();
    assert_eq!(home.opened(), [("library".into(), "{}".into())]);

    let mut home = FakeHome::new();
    play(&mut app, &mut home, vec![pressed()]).unwrap();
    assert_eq!(home.asked()[0].1, "places");
    assert_eq!(app.rights.len(), 1);
    let id = app.rights.values().next().unwrap().clone();
    let left = did(Happening::Left(chooser::DIALOG.into()));
    play(&mut app, &mut home, vec![Event::GrantEnded(id), left]).unwrap();
    assert!(app.rights.is_empty());
}

#[test]
fn a_task_that_fails_or_brings_no_answer_is_said() {
    let failed = |ending| did(Happening::Ended(1, ending));
    for (event, words) in [
        (
            failed(Ending::Failed(Refused::denied("Home is locked."))),
            "Home is locked.",
        ),
        (failed(Ending::Cancelled), "This was stopped."),
        (
            did(Happening::Ended(9, Ending::Cancelled)),
            "Reading the archive…",
        ),
    ] {
        let mut home = FakeHome::new();
        play(&mut Archive::default(), &mut home, vec![opened(), event]).unwrap();
        assert_eq!(said(&home, "summary").0, words);
    }
    let mut home = FakeHome::new();
    let nonsense = home.finish_task(1, b"not json");
    play(&mut Archive::default(), &mut home, vec![opened(), nonsense]).unwrap();
    assert_eq!(said(&home, "summary").0, "Home gave an unexpected answer.");
}
