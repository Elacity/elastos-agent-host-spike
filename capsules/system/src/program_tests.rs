//! The program against a Home that answers calls, from its first screen on.

use std::collections::BTreeSet;
use std::future::Future;

use elastos_capsule_os::v3::fake::{drive, play, FakeHome};
use elastos_capsule_os::v3::words::Body;
use elastos_capsule_os::v3::{Answer as Said, Events, Grant, Happening, Reply};
use elastos_capsule_os::{IdentityContext, RuntimeInfo};

use super::*;

/// The kit's own test Home, with answers under the names of this app.
#[derive(Default)]
struct TestHome {
    kit: FakeHome,
    calls: RefCell<Vec<(String, String, Value)>>,
    refuses: BTreeSet<&'static str>,
    slept: RefCell<u64>,
    runs: RefCell<bool>,
}

impl TestHome {
    fn answer(&self, name: &str, params: &Value) -> Value {
        if name == OFFERS {
            return json!({"mine": [{"offer_id": "o", "kind": "remote_exit"}], "pages": 1,
                "people": [], "total": 0});
        }
        let asked = params.as_object().unwrap().keys().next().unwrap();
        match asked.as_str() {
            "home" => json!({"you": {"name": "Maya", "role": "admin", "passkeys": 2},
                "kit": {"state": "saved"}, "appearance": {"theme": "dark"},
                "update": {"configured": true, "running": *self.runs.borrow(), "phase": "staging"}}),
            "views" => {
                assert!(self.kit.element(0, "views.wait").is_some());
                json!({"active": "home-desk"})
            }
            "view" => {
                // Check the screen Home already has at the start of the call.
                assert!(self.kit.element(0, "views.busy").is_some());
                for id in ["view.home-desk", "view.home-cli"] {
                    let Body::Button(button) = self.kit.element(0, id).unwrap().body else {
                        panic!("{id} is missing")
                    };
                    assert!(button.enabled && button.badge.is_none());
                }
                json!({"active": params["view"]["id"]})
            }
            "models" => json!({"hosted": [{"id": "m-1", "name": "Mine", "answers": true}]}),
            "picture" => {
                let part = &params["picture"];
                assert!(part["data"].as_str().unwrap().len() <= PICTURE_PART.div_ceil(3) * 4);
                json!({"picture": true})
            }
            _ => json!({}),
        }
    }

    fn made(&self) -> Vec<String> {
        let calls = self.calls.borrow();
        let name = |(_, operation, params): &(String, String, Value)| {
            let keys = params.as_object().unwrap().keys().next().unwrap().clone();
            format!("{operation} {keys}")
        };
        calls.iter().map(name).collect()
    }
}

impl Home for TestHome {
    fn call(&self, call: v3::Call, bytes: Vec<u8>) -> impl Future<Output = Said<(Reply, Vec<u8>)>> {
        self.kit.call(call, bytes)
    }
    fn allow(&self, name: &str, action: &str, why: &str) -> impl Future<Output = Said<Grant>> {
        let refused = self.refuses.contains(name);
        let answer = self.kit.allow(name, action, why);
        async move {
            match refused {
                true => Err(Refused::denied("the person said no")),
                false => answer.await,
            }
        }
    }
    fn invoke(
        &self,
        name: &str,
        operation: &str,
        grant: &str,
        params: Vec<u8>,
    ) -> impl Future<Output = Said<Vec<u8>>> {
        let action = if operation == "change" {
            "write"
        } else {
            "read"
        };
        assert_eq!(grant, format!("grant:{action}:{name}"));
        let params: Value = serde_json::from_slice(&params).unwrap();
        let answer = self.answer(name, &params);
        self.calls
            .borrow_mut()
            .push((name.into(), operation.into(), params));
        let bytes = json!({"status": "ok", "data": answer})
            .to_string()
            .into_bytes();
        std::future::ready(Ok(bytes))
    }
    fn run_part(&self, name: &str, input: Vec<u8>) -> impl Future<Output = Said<Vec<u8>>> {
        self.kit.run_part(name, input)
    }
    // Only a wait that is over took its time.
    async fn sleep(&self, milliseconds: u64) {
        *self.slept.borrow_mut() += milliseconds;
        // The update ends, so that a test does.
        if *self.slept.borrow() >= 6_000 {
            *self.runs.borrow_mut() = false;
        }
    }
    fn now(&self) -> u64 {
        1_000_000 + *self.slept.borrow()
    }

    fn random(&self, bytes: u32) -> Vec<u8> {
        self.kit.random(bytes)
    }
    fn identity(&self) -> IdentityContext {
        self.kit.identity()
    }
    fn info(&self) -> RuntimeInfo {
        self.kit.info()
    }
}

/// Events of a person who waits until the app has nothing left to do.
struct Calm(Vec<Event>);

impl Events for Calm {
    fn next(&mut self, wait: bool) -> impl Future<Output = Option<Vec<Event>>> {
        let next = match (wait, self.0.is_empty()) {
            (false, _) => Some(Vec::new()),
            (true, true) => None,
            (true, false) => Some(vec![self.0.remove(0)]),
        };
        std::future::ready(next)
    }
}

/// The same person, who then sits there and only looks, for so many waits of
/// the app.
struct Sits(Vec<Event>, usize);

impl Events for Sits {
    fn next(&mut self, wait: bool) -> impl Future<Output = Option<Vec<Event>>> {
        let sits = wait && self.0.is_empty() && self.1 > 0;
        self.1 -= usize::from(sits);
        let next = match (wait, self.0.is_empty()) {
            (false, _) => Some(Vec::new()),
            (true, true) => None,
            (true, false) => Some(vec![self.0.remove(0)]),
        };
        std::future::poll_fn(move |_| match sits {
            true => std::task::Poll::Pending,
            false => std::task::Poll::Ready(next.clone()),
        })
    }
}

fn runs(home: &mut TestHome, events: Vec<Event>) {
    drive(v3::run(&mut Program::default(), home, &mut Calm(events))).unwrap();
}

fn with_press(what: Happening) -> Event {
    let Event::Did(mut event) = Event::of(what) else {
        unreachable!()
    };
    event.press = Some(7);
    Event::Did(event)
}

fn go(section: &str) -> Event {
    Event::Started(json!({"settings": section}).to_string().into_bytes())
}

fn words(home: &TestHome) -> String {
    format!("{:?}", home.kit.elements(0))
}

#[test]
fn the_app_opens_and_shows_what_home_says() {
    let mut home = TestHome::default();
    runs(&mut home, vec![]);
    assert_eq!(home.made(), ["look home"]);
    assert_eq!(home.kit.title(0), "System");
    assert!(words(&home).contains("You sign in with 2 passkeys."));
    // Home asks for the rows of the menu, as for every list.
    let mut home = TestHome::default();
    runs(
        &mut home,
        vec![Event::of(Happening::RowsWanted(
            "sections".into(),
            0,
            0,
            50,
        ))],
    );
    assert_eq!(home.kit.rows(0, "sections").len(), 12);
}

/// Without this right no answer of a contact, and nothing that another window
/// changed, reaches the open screen.
#[test]
fn the_app_may_hear_from_the_start_that_the_settings_changed() {
    let mut home = TestHome::default();
    let mut program = Program::default();
    drive(v3::run(
        &mut program,
        &mut home,
        &mut Calm(vec![go("sharing")]),
    ))
    .unwrap();
    assert!(program.grants.contains_key(&(SETTINGS, "read")));
    // A no takes nothing else away.
    let mut home = TestHome::default();
    home.refuses.insert(SETTINGS);
    runs(&mut home, vec![go("sharing")]);
    assert_eq!(home.made(), ["look home", "list max"]);
}

#[test]
fn the_window_shows_waiting_before_refreshing_views_from_idle() {
    let mut home = TestHome::default();
    let shown = |width| Event::of(Happening::WindowShown(width));
    // Calm waits for idle. Only the width change asks for views without a
    // preceding Home call. TestHome checks views.wait when the call starts.
    runs(
        &mut home,
        vec![
            go("shell"),
            shown(v3::WindowWidth::Wide),
            shown(v3::WindowWidth::Compact),
        ],
    );
    assert_eq!(
        home.made(),
        ["look home", "look home", "look views", "look views"]
    );
    assert!(words(&home).contains("Current"));
}

#[test]
fn the_window_shows_switching_before_the_call_even_from_idle() {
    let mut home = TestHome::default();
    let press = |id: &str| with_press(Happening::Pressed(format!("view.{id}")));
    let mut app = Program::default();
    let mut open = Calm(vec![go("shell")]);
    drive(v3::run(&mut app, &mut home, &mut open)).unwrap();
    assert!(words(&home).contains("Current"));

    struct Presses(Vec<Event>);
    impl Events for Presses {
        async fn next(&mut self, wait: bool) -> Option<Vec<Event>> {
            (!wait || !self.0.is_empty()).then(|| std::mem::take(&mut self.0))
        }
    }
    let ids = ["home-cli", "home-cli", "home-desk"];
    let mut presses = Presses(ids.map(press).into());
    drive(v3::run(&mut app, &mut home, &mut presses)).unwrap();
    let calls = home.calls.borrow();
    let changes: Vec<_> = calls.iter().filter(|(_, op, _)| op == "change").collect();
    assert_eq!(changes.len(), ids.len());
    for ((_, _, params), id) in changes.into_iter().zip(ids) {
        assert_eq!(params, &json!({"view": {"id": id}}));
    }
    assert!(words(&home).contains("Current"));
    assert!(!words(&home).contains("Switching…"));
}

#[test]
fn a_look_that_waits_already_is_not_made_twice() {
    let mut home = TestHome::default();
    let changed = || Event::of(Happening::ServiceChanged("settings".into()));
    let mut program = Program::default();
    let batch = vec![changed(), changed(), changed()];
    struct Once(Vec<Vec<Event>>);
    impl Events for Once {
        fn next(&mut self, wait: bool) -> impl Future<Output = Option<Vec<Event>>> {
            let more = !self.0.is_empty();
            std::future::ready(match (more, wait) {
                (true, _) => Some(self.0.remove(0)),
                (false, true) => None,
                (false, false) => Some(Vec::new()),
            })
        }
    }
    drive(v3::run(&mut program, &mut home, &mut Once(vec![batch]))).unwrap();
    assert_eq!(home.made(), ["look home"]);
}

#[test]
fn a_change_goes_to_homes_service_and_a_no_is_shown() {
    let mut home = TestHome::default();
    home.kit.answer(Service::Settings, "appearance", Ok("{}"));
    let light = || Event::of(Happening::Chosen("theme".into(), vec!["light".into()]));
    runs(&mut home, vec![go("personalization"), light()]);
    let asked = home.kit.asked();
    assert_eq!(
        asked,
        [(
            Service::Settings,
            "appearance".into(),
            r#"{"theme":"light"}"#.into()
        )]
    );

    let mut home = TestHome::default();
    home.refuses.insert(SETTINGS);
    runs(&mut home, vec![go("personalization"), light()]);
    assert!(home.kit.asked().is_empty());
    assert!(words(&home).contains("the person said no"));

    // Home without this operation says so, and the page says it on.
    let mut home = TestHome::default();
    let gone = Refused::not_found("settings has no operation named open");
    home.kit.answer(Service::Settings, "open", Err(gone));
    runs(
        &mut home,
        vec![
            go("account"),
            Event::of(Happening::Pressed("open.passkeys".into())),
        ],
    );
    assert!(words(&home).contains("settings has no operation named open"));
}

#[test]
fn the_press_opens_assistant_and_nothing_opens_without_one() {
    let pressed = || Happening::Pressed(format!("hosted.use.{}", crate::page::tag("m-1")));
    let mut home = TestHome::default();
    runs(&mut home, vec![go("models"), with_press(pressed())]);
    assert_eq!(
        home.kit.opened(),
        [("assistant".into(), r#"{"offer_id":"m-1"}"#.into())]
    );
    let mut home = TestHome::default();
    runs(&mut home, vec![go("models"), Event::of(pressed())]);
    assert!(home.kit.opened().is_empty());
    assert!(words(&home).contains("this needs a press of the person"));
}

/// A press of the person is good for a few seconds, and Home may be slow with
/// the looks that wait already.
#[test]
fn what_a_person_opens_goes_before_the_looks_that_wait() {
    let program = Program::default();
    let looks = program.line.borrow().len();
    assert!(looks > 0);
    let start = json!({"offer_id": "m-1"});
    let app = "assistant";
    let open = Step {
        call: Call::OpenApp { app, start },
        then: crate::app::Then::Opened,
    };
    program.wait_for(vec![open], Some(7));
    let line = program.line.borrow();
    assert!(matches!(
        line[0],
        (
            Step {
                call: Call::OpenApp { .. },
                ..
            },
            Some(7)
        )
    ));
    assert_eq!(line.len(), looks + 1);
}

/// The app pauses while it waits for a contact's Home. What a person does then
/// is done before the pause ends.
#[test]
fn a_press_does_not_wait_for_a_pause_of_the_app() {
    let program = Program::default();
    program.line.borrow_mut().clear();
    let nothing = || crate::app::Then::Nothing;
    let step = |call| Step {
        call,
        then: nothing(),
    };
    let ask = |name: &str| {
        let params = json!({ name: null });
        let change = true;
        step(Call::System { change, params })
    };
    program.wait_for(vec![ask("first"), step(Call::Wait(750)), ask("look")], None);
    program.soon(vec![ask("pressed"), ask("pressed too")], Some(7));
    let line = program.line.borrow();
    let order: Vec<_> = line
        .iter()
        .map(|(step, _)| format!("{:?}", step.call))
        .collect();
    for (at, name) in ["first", "pressed", "pressed too", "Wait", "look"]
        .iter()
        .enumerate()
    {
        assert!(order[at].contains(name), "{at}: {order:?}");
    }
    assert_eq!((line[1].1, line[0].1), (Some(7), None));
}

#[test]
fn a_picture_goes_to_home_in_parts_that_fit() {
    let bytes: Vec<u8> = (0..400_001_u32).map(|n| (n % 251) as u8).collect();
    let mut home = TestHome::default();
    let file = home.kit.hand_over("sea.png", "image/png", &bytes);
    let chosen = |file| Event::of(Happening::FilesChosen("picture".into(), vec![file]));
    runs(&mut home, vec![go("personalization"), chosen(file)]);
    let calls = home.calls.borrow();
    let parts: Vec<_> = calls
        .iter()
        .filter_map(|(.., params)| params.get("picture"))
        .collect();
    let from: Vec<_> = parts
        .iter()
        .map(|part| part["from"].as_u64().unwrap())
        .collect();
    assert_eq!(from, [0, 163_840, 327_680]);
    assert!(parts
        .iter()
        .all(|part| part["total"] == 400_001 && part["kind"] == "image/png"));
    assert!(words(&home).contains("Your own picture is behind the desktop."));
    // One that is too large is not even read.
    let mut home = TestHome::default();
    let mut file = home.kit.hand_over("sea.png", "image/png", &bytes);
    file.size = MOST_PICTURE + 1;
    runs(&mut home, vec![go("personalization"), chosen(file)]);
    assert!(!home.made().contains(&"change picture".into()));
    assert!(words(&home).contains("Choose a picture under 5 MB."));
}

#[test]
fn an_update_that_runs_is_looked_at_until_it_ends() {
    let mut home = TestHome::default();
    *home.runs.borrow_mut() = true;
    // Between two looks the app waits for the person, so it hears them at once.
    let mut sits = Sits(vec![go("updates")], 4);
    drive(v3::run(&mut Program::default(), &mut home, &mut sits)).unwrap();
    let looks = home
        .made()
        .iter()
        .filter(|call| *call == "look home")
        .count();
    assert!((3..8).contains(&looks), "{looks}");
    assert!(!words(&home).contains("Updating to"));
}

/// Home asks for the rows of a list again and again, for example while a person
/// scrolls. That is no reason to ask Home for everything anew.
#[test]
fn rows_that_home_wants_are_no_reason_to_look_again() {
    let mut home = TestHome::default();
    let wants = || Event::of(Happening::RowsWanted("sections".into(), 0, 0, 50));
    runs(&mut home, (0..40).map(|_| wants()).collect());
    assert_eq!(home.made(), ["look home"]);
    // A quiet Home is looked at every half minute, however often it wakes the app.
    let mut home = TestHome::default();
    let mut sits = Sits((0..5).map(|_| wants()).collect(), 3);
    drive(v3::run(&mut Program::default(), &mut home, &mut sits)).unwrap();
    assert_eq!(*home.slept.borrow(), 90_000);
    assert_eq!(home.made(), ["look home"; 4]);
}

#[test]
fn a_right_that_ended_is_asked_for_again() {
    let mut home = TestHome::default();
    let ended = format!("grant:read:{SYSTEM}");
    let mut program = Program::default();
    let events = vec![Event::GrantEnded(ended.clone()), go("shell")];
    drive(v3::run(&mut program, &mut home, &mut Calm(events))).unwrap();
    assert!(home.made().contains(&"look views".into()));
    assert_eq!(program.grants[&(SYSTEM, "read")], ended);
}

/// Home tells of a change only an app that may read the settings at that time.
#[test]
fn system_may_hear_what_changes_from_its_first_screen_on() {
    let hears = |program: &Program| program.grants.contains_key(&(SETTINGS, "read"));
    let mut program = Program::default();
    drive(v3::run(
        &mut program,
        &mut TestHome::default(),
        &mut Calm(vec![]),
    ))
    .unwrap();
    assert!(hears(&program));
    let ended = Event::GrantEnded(format!("grant:read:{SETTINGS}"));
    let events = Calm(vec![ended, go("sharing")]);
    let mut program = Program::default();
    drive(v3::run(&mut program, &mut TestHome::default(), &mut {
        events
    }))
    .unwrap();
    assert!(
        hears(&program),
        "a right that ended comes back with the next look"
    );
    // A Home that says no still shows everything.
    let mut home = TestHome {
        refuses: [SETTINGS].into(),
        ..Default::default()
    };
    let mut program = Program::default();
    drive(v3::run(
        &mut program,
        &mut home,
        &mut Calm(vec![go("sharing")]),
    ))
    .unwrap();
    assert!(
        !hears(&program) && home.made().contains(&"list max".into()),
        "{:?}",
        home.made()
    );
}

#[test]
fn everything_refused_still_shows_a_screen_that_says_so() {
    let mut home = FakeHome::new();
    home.deny();
    play(
        &mut Program::default(),
        &mut home,
        vec![Event::of(Happening::WindowHidden)],
    )
    .unwrap();
    let shown = home.elements(0);
    let status = shown.iter().any(|element| matches!(&element.body, Body::Status(status) if status.text == "the person said no"));
    assert!(status, "{shown:#?}");
}

#[test]
fn bytes_are_written_as_everybody_reads_them() {
    for (bytes, text) in [
        (&b""[..], ""),
        (b"f", "Zg=="),
        (b"fo", "Zm8="),
        (b"foo", "Zm9v"),
        (b"foob", "Zm9vYg=="),
        (&[0xff, 0xfe, 0xfd], "//79"),
    ] {
        assert_eq!(base64(bytes), text);
    }
}
