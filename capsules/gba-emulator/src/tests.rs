//! Every screen and every answer of Home, with a toy in place of the console.

use crate::games::{Games, Slot, OWN, SURFACE};
use crate::machine::{Machine, Refused as NoGame};
use elastos_capsule_os::v3::fake::{drive, FakeHome};
use elastos_capsule_os::v3::words::{check_screen, Body, Element};
use elastos_capsule_os::v3::{
    run, Answer, App, Call, Event, Events, FileRef, Grant, Happening, Home, KeyPress, Pad, Refused,
    Reply, Screen, Why, WindowWidth,
};
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::future::{ready, Future};
use std::rc::Rc;

// -- a console that is easy to look into ---------------------------------------

/// A game is a file that begins with "GAME". It counts its pictures. While A is
/// held it saves the count, and what it was given counts on from there.
#[derive(Default)]
struct Toy {
    cartridge: Vec<u8>,
    on: bool,
    count: u32,
    saved: Option<Vec<u8>>,
    keys: Rc<RefCell<Vec<u16>>>,
}

fn number(bytes: &[u8]) -> u32 {
    let first = bytes.get(..4).map(|it| [it[0], it[1], it[2], it[3]]);
    first.map_or(0, u32::from_le_bytes)
}

impl Machine for Toy {
    fn cartridge(&mut self, size: usize) -> Result<(), NoGame> {
        self.eject();
        self.cartridge = vec![0; size];
        Ok(())
    }

    fn fill(&mut self, from: usize, part: &[u8]) {
        self.cartridge[from..from + part.len()].copy_from_slice(part);
    }

    fn power_on(&mut self, save: &[u8]) -> Result<(), NoGame> {
        match self.cartridge.starts_with(b"GAME") {
            true if self.cartridge.len() > 60_000_000 => Err(NoGame::TooLarge),
            true => {
                (self.on, self.count, self.saved) = (true, number(save), None);
                Ok(())
            }
            false => Err(NoGame::NotAGame),
        }
    }

    fn restart(&mut self, save: &[u8]) -> Result<(), NoGame> {
        self.power_on(save)
    }

    fn eject(&mut self) {
        (self.cartridge, self.on, self.saved) = (Vec::new(), false, None);
    }

    fn frame(&mut self, keys: u16) -> u32 {
        assert!(self.on, "a console without a game has no pictures");
        self.count += 1;
        self.keys.borrow_mut().push(keys);
        if keys & 1 != 0 {
            self.saved = Some(self.count.to_le_bytes().to_vec());
        }
        20_000
    }

    fn picture(&self, points: &mut Vec<u16>) -> (u32, u32) {
        points.clear();
        points.resize(240 * 160, 0);
        points[0] = self.count as u16;
        (240, 160)
    }

    fn sound(&mut self, heard: &mut Vec<i16>) -> u32 {
        heard.extend([5; 549 * 2]);
        32_768
    }

    fn new_save(&mut self) -> Option<Vec<u8>> {
        self.saved.take()
    }

    fn keep_state(&mut self) -> Option<Vec<u8>> {
        Some([&self.count.to_le_bytes()[..], b"state"].concat())
    }

    fn take_state(&mut self, state: &[u8]) -> bool {
        let whole = state.ends_with(b"state");
        if whole {
            self.count = number(state);
        }
        whole
    }
}

// -- a Home that keeps saved games ---------------------------------------------

/// What goes wrong with the next call for saved games.
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    /// Home refuses to read it.
    Unreadable,
    /// It is written, and the answer is lost.
    AnswerLost,
    /// It is not written, and nobody says so.
    NeverArrived,
}

#[derive(Default)]
struct House {
    home: FakeHome,
    kept: RefCell<BTreeMap<String, (String, u32)>>,
    faults: RefCell<VecDeque<Fault>>,
    calls: RefCell<Vec<String>>,
    shown: RefCell<Vec<(u32, u32, usize)>>,
    played: Cell<usize>,
    focused: RefCell<Vec<String>>,
    /// The answers to the next pictures; then every picture is seen.
    seen: RefCell<VecDeque<Answer<bool>>>,
    waits: Cell<u32>,
    no_rights: Cell<bool>,
    /// The right to the game that Home opened the app with.
    game: RefCell<Option<String>>,
    reads: Cell<u32>,
    /// The read with this number fails.
    broken_read: Cell<Option<u32>>,
}

impl House {
    fn put(&self, name: &str, bytes: &[u8]) {
        let mut kept = self.kept.borrow_mut();
        let version = kept.get(name).map_or(1, |(_, version)| version + 1);
        kept.insert(name.into(), (base64(bytes), version));
    }

    fn get(&self, name: &str) -> Option<Vec<u8>> {
        let kept = self.kept.borrow();
        kept.get(name).map(|(content, _)| unbase64(content))
    }

    fn saved(&self, operation: &str, params: &[u8]) -> Answer<Vec<u8>> {
        let asked: serde_json::Value = serde_json::from_slice(params).unwrap();
        let name = asked["path"].as_str().unwrap().to_owned();
        let short = name.rsplit('/').next().unwrap();
        let line = format!("{operation} {}", &short[short.len() - 3..]);
        self.calls.borrow_mut().push(line);
        let fault = self.faults.borrow_mut().pop_front();
        if matches!(fault, Some(Fault::Unreadable)) {
            return Err(Refused::new(Why::Unavailable, "the disk is away"));
        }
        if matches!(fault, Some(Fault::NeverArrived)) {
            return Err(Refused::new(Why::Timeout, "no answer"));
        }
        let mut kept = self.kept.borrow_mut();
        let known = kept.get(&name).map(|(_, version)| format!("v{version}"));
        let data = match operation {
            "load" => match kept.get(&name) {
                Some((content, _)) => serde_json::json!({"content": content, "revision": known}),
                None => serde_json::json!({"content": null}),
            },
            "keep" if asked["revision"].as_str() != known.as_deref() => {
                let told = serde_json::json!({"status": "error", "code": "revision_conflict", "message": "changed"});
                return Ok(told.to_string().into_bytes());
            }
            "keep" => {
                let version = kept.get(&name).map_or(1, |(_, version)| version + 1);
                let content = asked["content"].as_str().unwrap().to_owned();
                kept.insert(name, (content, version));
                serde_json::json!({"revision": format!("v{version}")})
            }
            other => panic!("no operation {other}"),
        };
        if fault == Some(Fault::AnswerLost) {
            return Err(Refused::new(Why::Timeout, "no answer"));
        }
        Ok(serde_json::json!({"status": "ok", "data": data})
            .to_string()
            .into_bytes())
    }
}

impl Home for House {
    fn call(&self, call: Call, bytes: Vec<u8>) -> impl Future<Output = Answer<(Reply, Vec<u8>)>> {
        ready(match &call {
            Call::Show { id, area, .. } => {
                assert_eq!(id, SURFACE);
                assert_eq!(bytes.len() as u32, area.width * area.height * 2);
                let seen = self.seen.borrow_mut().pop_front().unwrap_or(Ok(true));
                let first = bytes.first().copied().unwrap_or(0);
                self.shown
                    .borrow_mut()
                    .push((area.width, area.height, first as usize));
                seen.map(|seen| (Reply::Yes(seen), Vec::new()))
            }
            Call::Play { rate, channels, .. } => {
                assert_eq!((*rate, *channels), (48_000, 2));
                self.played.set(self.played.get() + bytes.len() / 4);
                match self.waits.get() {
                    250.. => Err(Refused::unavailable("250 ms already wait")),
                    waits => Ok((Reply::Number(waits.into()), Vec::new())),
                }
            }
            Call::CloseWindow { window: 0 } => {
                self.calls.borrow_mut().push("closed".into());
                Ok((Reply::Nothing, Vec::new()))
            }
            Call::Focus { id, .. } => {
                self.focused.borrow_mut().push(id.clone());
                Ok((Reply::Nothing, Vec::new()))
            }
            Call::ReadFile { .. } => {
                self.reads.set(self.reads.get() + 1);
                match self.broken_read.get() == Some(self.reads.get()) {
                    true => Err(Refused::unavailable("the file is away")),
                    false => drive(self.home.call(call, bytes)),
                }
            }
            _ => drive(self.home.call(call, bytes)),
        })
    }

    fn allow(
        &self,
        resource: &str,
        action: &str,
        reason: &str,
    ) -> impl Future<Output = Answer<Grant>> {
        assert!(!reason.is_empty());
        if resource == "localhost://launch/opened" {
            assert_eq!(action, "read");
            let id = self.game.borrow().clone();
            let resource = resource.to_owned();
            let refused = Refused::denied("no game was opened with this app");
            return ready(id.map(|id| Grant { id, resource }).ok_or(refused));
        }
        assert_eq!(resource, "localhost://launch/saved/*");
        ready(match self.no_rights.get() {
            true => Err(Refused::denied("the person said no")),
            false => Ok(Grant {
                id: format!("right to {action}"),
                resource: resource.into(),
            }),
        })
    }

    fn invoke(
        &self,
        resource: &str,
        operation: &str,
        grant: &str,
        params: Vec<u8>,
    ) -> impl Future<Output = Answer<Vec<u8>>> {
        let right = match operation {
            "load" => "right to read",
            _ => "right to write",
        };
        assert_eq!(grant, right);
        let named: serde_json::Value = serde_json::from_slice(&params).unwrap();
        assert_eq!(named["path"], resource);
        ready(self.saved(operation, &params))
    }

    fn run_part(&self, name: &str, input: Vec<u8>) -> impl Future<Output = Answer<Vec<u8>>> {
        self.home.run_part(name, input)
    }

    fn sleep(&self, _: u64) -> impl Future<Output = ()> {
        ready(())
    }

    fn now(&self) -> u64 {
        unreachable!("the player never asks for the time")
    }

    fn random(&self, bytes: u32) -> Vec<u8> {
        self.home.random(bytes)
    }

    fn identity(&self) -> elastos_capsule_os::IdentityContext {
        self.home.identity()
    }

    fn info(&self) -> elastos_capsule_os::RuntimeInfo {
        self.home.info()
    }
}

fn base64(bytes: &[u8]) -> String {
    // The toy saves a few bytes; digits are enough to tell them apart.
    let letters = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for part in bytes.chunks(3) {
        let all = part
            .iter()
            .fold(0u32, |all, byte| all << 8 | u32::from(*byte))
            << (8 * (3 - part.len()));
        for at in 0..4 {
            let letter = letters[(all >> (18 - 6 * at) & 63) as usize] as char;
            text.push(if at <= part.len() { letter } else { '=' });
        }
    }
    text
}

fn unbase64(text: &str) -> Vec<u8> {
    let letters = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bits: Vec<u32> = text
        .chars()
        .filter_map(|it| letters.find(it))
        .map(|it| it as u32)
        .collect();
    let parts = bits.chunks(4).flat_map(|part| {
        let all = part.iter().fold(0u32, |all, it| all << 6 | it) << (6 * (4 - part.len()));
        all.to_be_bytes()[1..part.len()].to_vec()
    });
    parts.collect()
}

// -- a person at the app -------------------------------------------------------

struct Desk {
    app: Games<Toy>,
    house: House,
    screen: Vec<Element>,
    title: String,
    keys: Rc<RefCell<Vec<u16>>>,
}

const PRESS: Option<u64> = Some(7);

impl Desk {
    fn new() -> Self {
        let keys = Rc::<RefCell<Vec<u16>>>::default();
        let toy = Toy {
            keys: keys.clone(),
            ..Toy::default()
        };
        let mut desk = Self {
            app: Games::new(toy, |_| {}),
            house: House::default(),
            screen: Vec::new(),
            title: String::new(),
            keys,
        };
        desk.look();
        desk
    }

    /// Asks for the screen, as Home gets it, and holds it to Home's limits.
    fn look(&mut self) {
        let mut page = Screen::default();
        self.app.screen(0, &mut page);
        check_screen(page.elements()).unwrap_or_else(|why| panic!("{why}"));
        self.screen = page.elements().to_vec();
        self.title = crate::screen::title(&self.app);
    }

    fn event(&mut self, event: Event) {
        drive(self.app.on_event(event, &mut self.house)).unwrap();
        self.look();
    }

    fn does(&mut self, what: Happening) {
        let event = elastos_capsule_os::v3::words::Event {
            window: 0,
            press: PRESS,
            what,
        };
        self.event(Event::Did(event));
    }

    fn press(&mut self, id: &str) {
        let button = self
            .find(id)
            .unwrap_or_else(|| panic!("no {id} on the screen"));
        if let Body::Button(button) = &button.body {
            assert!(button.enabled, "{id} cannot be pressed");
        }
        self.does(Happening::Pressed(id.into()));
    }

    fn key(&mut self, code: &str, down: bool) {
        let key = KeyPress {
            code: code.into(),
            text: String::new(),
            down,
            repeated: false,
        };
        self.does(Happening::Key(SURFACE.into(), key));
    }

    /// Goes on for as many steps as the app wants, up to this many.
    fn beats(&mut self, most: usize) -> usize {
        let mut done = 0;
        while done < most && self.app.is_live() {
            drive(self.app.beat(&mut self.house)).unwrap();
            self.look();
            done += 1;
        }
        done
    }

    fn find(&self, id: &str) -> Option<&Element> {
        self.screen.iter().find(|element| element.id == id)
    }

    fn status(&self) -> String {
        match self.find("status").map(|it| &it.body) {
            Some(Body::Status(status)) => status.text.clone(),
            _ => panic!("every screen has a status"),
        }
    }

    fn enabled(&self, id: &str) -> bool {
        matches!(self.find(id).map(|it| &it.body), Some(Body::Button(button)) if button.enabled)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> FileRef {
        self.house
            .home
            .hand_over(name, "application/octet-stream", bytes)
    }

    fn choose(&mut self, name: &str, bytes: &[u8]) {
        let file = self.file(name, bytes);
        self.does(Happening::FilesChosen("open".into(), vec![file]));
    }

    /// Starts a game from Library and plays until it runs.
    fn play(&mut self, name: &str, bytes: &[u8]) {
        self.choose(name, bytes);
        self.beats(4);
        assert!(self.app.playing.is_some(), "{}", self.status());
    }

    fn count(&self) -> u32 {
        let shown = self.house.shown.borrow();
        shown.last().map_or(0, |(_, _, first)| *first as u32)
    }
}

fn game(name: &str) -> Vec<u8> {
    [b"GAME", name.as_bytes()].concat()
}

fn name(place: &str, game: &[u8], ending: &str) -> String {
    let sum: String = Sha256::digest(game)
        .iter()
        .map(|it| format!("{it:02x}"))
        .collect();
    format!("localhost://launch/saved/{place}/{sum}.{ending}")
}

fn started(value: serde_json::Value) -> Event {
    Event::Started(value.to_string().into_bytes())
}

// -- the list ------------------------------------------------------------------

#[test]
fn an_empty_home_offers_a_file_and_library() {
    let mut desk = Desk::new();
    desk.event(started(serde_json::json!({})));
    assert_eq!(desk.title, "GBA Emulator");
    let Some(Body::Rows(rows)) = desk.find("games").map(|it| it.body.clone()) else {
        panic!("a list of games");
    };
    assert_eq!(rows.total, 0);
    assert!(rows.empty.contains("No game is installed"));
    assert!(!desk.app.is_live(), "nothing moves, so the app waits");
    assert!(desk.find(SURFACE).is_none() && desk.find("back").is_none());
    assert!(
        matches!(&desk.find("open").unwrap().body, Body::FileButton(it) if it.accepts == [".gba"])
    );
    // The engine is named with the source it was built from.
    let Body::Text(engine) = &desk.find("engine").unwrap().body else {
        panic!("words about the engine");
    };
    let link = engine.spans[1].link.as_deref().unwrap();
    let commit = link.rsplit('/').next().unwrap();
    assert!(engine.spans[0].text.contains("mGBA") && commit.len() == 40);
    assert!(include_str!("../engine/UPSTREAM.md").contains(commit));
    desk.press("library");
    assert_eq!(
        desk.house.home.opened(),
        [("library".to_string(), "{}".to_string())]
    );
}

#[test]
fn an_installed_game_opens_through_home() {
    let mut desk = Desk::new();
    let games = serde_json::json!([
        {"id": "gba-nonogram", "name": "Nonogram", "about": "108 puzzles"},
        {"id": "gba-ucity", "name": "uCity", "about": "Build a city"},
    ]);
    desk.event(started(serde_json::json!({ "games": games })));
    let rows = desk.app.rows(0, "games", 0, 200);
    let keys: Vec<_> = rows.iter().map(|row| row.key.as_str()).collect();
    assert_eq!(keys, ["gba-nonogram", "gba-ucity"]);
    assert_eq!(rows[1].cells[0][0].text, "uCity");
    desk.does(Happening::RowOpened("games".into(), "gba-ucity".into()));
    assert_eq!(
        desk.house.home.opened(),
        [("gba-ucity".to_string(), "{}".to_string())]
    );
    // Home answers with a start value for the same window.
    let bytes = game("city");
    let handed = serde_json::json!({"id": "gba-ucity", "name": "uCity", "saves": "gba-ucity",
        "file": {"resource": "localhost://launch/opened", "name": "ucity.gba", "size": bytes.len()}});
    desk.event(started(serde_json::json!({ "game": handed })));
    desk.beats(3);
    assert!(
        desk.status().contains("no game was opened with this app"),
        "{}",
        desk.status()
    );
    let file = desk.file("ucity.gba", &bytes);
    desk.house.game.replace(Some(file.grant));
    desk.event(started(serde_json::json!({ "game": handed })));
    assert_eq!(desk.beats(5), 5);
    assert_eq!(desk.title, "uCity");
    assert_eq!(desk.app.offers.len(), 2, "the list is still there");
}

#[test]
fn thousands_of_games_come_in_parts() {
    let mut desk = Desk::new();
    let games: Vec<_> = (0..2_000)
        .map(|at| serde_json::json!({"id": format!("game-{at}"), "name": format!("Game {at}"), "about": "x".repeat(900)}))
        .collect();
    desk.event(started(
        serde_json::json!({ "games": games, "more": 3_000 }),
    ));
    assert!(matches!(&desk.find("games").unwrap().body, Body::Rows(it) if it.total == 2_000));
    assert!(
        matches!(&desk.find("more").unwrap().body, Body::Text(it) if it.spans[0].text.contains("3000"))
    );
    let rows = desk.app.rows(0, "games", 1_950, 200);
    assert_eq!((rows.len(), rows[0].key.as_str()), (50, "game-1950"));
    assert!(desk.app.rows(0, "games", 5_000, 200).is_empty());
    assert!(desk.app.rows(0, "other", 0, 200).is_empty());
    // The library cuts long parts to what Home takes.
    let part = elastos_capsule_os::v3::words::RowsPart {
        id: "games".into(),
        version: 1,
        first: 0,
        rows: desk.app.rows(0, "games", 0, 200),
    };
    elastos_capsule_os::v3::words::check_part(&part).unwrap();
}

// -- opening -------------------------------------------------------------------

#[test]
fn a_file_from_library_becomes_a_game() {
    let mut desk = Desk::new();
    let large = [game("large"), vec![9; 2_500_000]].concat();
    desk.choose("My Game.gba", &large);
    assert_eq!(desk.title, "My Game");
    let progress = |desk: &Desk| match desk.find("reading").map(|it| &it.body) {
        Some(Body::Progress(it)) => Some((it.done, it.of, it.cancel)),
        _ => None,
    };
    let size = large.len() as u64;
    assert_eq!(progress(&desk), Some((0, size, true)));
    desk.beats(1);
    assert_eq!(progress(&desk), Some((1_048_576, size, true)));
    desk.beats(2);
    assert_eq!(progress(&desk), None);
    assert!(desk.find(SURFACE).is_some());
    assert_eq!(
        *desk.house.calls.borrow(),
        ["load sav", "load ss1", "load ss2", "load ss3"]
    );
    desk.beats(3);
    assert_eq!(*desk.house.focused.borrow(), [SURFACE]);
    let shown = desk.house.shown.borrow();
    assert_eq!(shown[..], [(240, 160, 1), (1, 1, 2), (1, 1, 3)]);
    assert!(desk.house.played.get() > 2_000);
}

#[test]
fn a_saved_game_is_there_again() {
    let mut desk = Desk::new();
    let bytes = game("one");
    desk.house
        .put(&name(OWN, &bytes, "sav"), &500u32.to_le_bytes());
    desk.house
        .put(&name(OWN, &bytes, "ss2"), b"\x09\0\0\0state");
    desk.play("one.gba", &bytes);
    assert_eq!(
        desk.app.playing.as_ref().unwrap().slots,
        [Slot::Empty, Slot::Saved, Slot::Empty]
    );
    assert!(!desk.enabled("load.1") && desk.enabled("load.2") && desk.enabled("save.1"));
    assert!(desk.count() > (500 & 0xff));
}

#[test]
fn what_is_no_game_is_said_so() {
    for (bytes, words) in [
        (b"not a game".to_vec(), "not a valid GBA game"),
        (Vec::new(), "not a valid GBA game"),
        ([game("huge"), vec![0; 60_000_001]].concat(), "too large"),
    ] {
        let mut desk = Desk::new();
        desk.choose("file.gba", &bytes);
        desk.beats(200);
        assert!(desk.status().contains(words), "{}", desk.status());
        assert!(desk.app.playing.is_none() && !desk.app.is_live());
        assert!(desk.find("games").is_some(), "the list is there again");
    }
    let mut desk = Desk::new();
    let mut file = desk.file("file.gba", &game("x"));
    file.size = 64 * 1024 * 1024 + 1;
    desk.does(Happening::FilesChosen("open".into(), vec![file]));
    assert!(desk.status().contains("not a valid GBA game"));
    assert_eq!(desk.house.reads.get(), 0);
}

#[test]
fn a_game_that_is_not_the_checked_one_does_not_start() {
    let mut desk = Desk::new();
    let bytes = game("city");
    let file = desk.file("ucity.gba", &bytes);
    let mut handed = serde_json::json!({"id": "gba-ucity", "name": "uCity", "saves": "gba-ucity",
        "file": {"grant": file.grant, "name": file.name, "size": file.size, "sha256": "00"}});
    desk.event(started(serde_json::json!({ "game": handed })));
    desk.beats(10);
    assert!(
        desk.status().contains("not the one that Home checked"),
        "{}",
        desk.status()
    );
    assert!(desk.app.playing.is_none());
    assert!(
        desk.house.calls.borrow().is_empty(),
        "and nobody touched its saved games"
    );
    let sum = name("x", &bytes, "sav");
    handed["file"]["sha256"] = sum[sum.len() - 68..sum.len() - 4].into();
    desk.event(started(serde_json::json!({ "game": handed })));
    desk.beats(10);
    assert!(desk.app.playing.is_some(), "{}", desk.status());
}

#[test]
fn home_may_say_that_it_has_no_game() {
    let mut desk = Desk::new();
    desk.event(started(
        serde_json::json!({"problem": "This file is in Trash."}),
    ));
    assert_eq!(desk.status(), "This file is in Trash.");
    desk.event(started(
        serde_json::json!({"game": {"id": "gba-ucity", "name": "uCity"}}),
    ));
    assert!(desk.status().contains("uCity could not be opened"));
    desk.does(Happening::FilesRefused(
        "open".into(),
        "The file is over 100 MiB.".into(),
    ));
    assert_eq!(desk.status(), "The file is over 100 MiB.");
}

#[test]
fn a_file_that_cannot_be_read_leaves_the_game_that_runs() {
    let mut desk = Desk::new();
    desk.play("one.gba", &game("one"));
    let before = desk.house.reads.get();
    desk.house.broken_read.set(Some(before + 1));
    desk.choose("two.gba", &game("two"));
    desk.beats(1);
    assert!(desk
        .status()
        .contains("two could not be read: the file is away"));
    assert_eq!(desk.title, "one");
    let count = desk.count();
    desk.beats(3);
    assert_eq!(desk.count(), count + 3);
    // When it breaks later, the console is empty and the list is there.
    desk.house.broken_read.set(Some(before + 3));
    desk.choose("two.gba", &[game("two"), vec![0; 2_000_000]].concat());
    desk.beats(10);
    assert!(desk.status().contains("could not be read"));
    assert!(desk.app.playing.is_none() && desk.find("games").is_some());
}

#[test]
fn the_person_can_stop_a_game_from_coming_in() {
    let mut desk = Desk::new();
    desk.choose("one.gba", &[game("one"), vec![0; 5_000_000]].concat());
    desk.beats(2);
    desk.does(Happening::Left("reading".into()));
    assert!(desk.app.opening.is_none() && !desk.app.is_live());
    desk.play("two.gba", &game("two"));
}

#[test]
fn a_large_game_waits_when_the_work_is_used_up() {
    let mut desk = Desk::new();
    desk.choose("one.gba", &[game("one"), vec![0; 50_000_000]].concat());
    let beats = desk.beats(1_000);
    assert!(desk.app.playing.is_some());
    assert!(beats > 60, "it waited in between: {beats}");
}

// -- saving --------------------------------------------------------------------

#[test]
fn a_game_that_saves_is_kept_where_the_page_kept_it() {
    let mut desk = Desk::new();
    let bytes = game("one");
    desk.play("one.gba", &bytes);
    desk.house.calls.borrow_mut().clear();
    desk.key("KeyX", true);
    desk.beats(1);
    desk.key("KeyX", false);
    desk.beats(1);
    let kept = desk
        .house
        .get(&name(OWN, &bytes, "sav"))
        .expect("a saved game");
    assert_eq!(number(&kept), desk.count() - 1);
    assert_eq!(*desk.house.calls.borrow(), ["keep sav"]);
    // The next one goes over that version, two seconds later at the earliest.
    desk.key("KeyX", true);
    desk.beats(100);
    assert_eq!(desk.house.calls.borrow().len(), 1);
    desk.beats(30);
    assert_eq!(*desk.house.calls.borrow(), ["keep sav", "keep sav"]);
    // A pause does not wait.
    desk.beats(5);
    desk.press("pause");
    assert_eq!(desk.house.calls.borrow().len(), 3);
    let kept = desk.house.get(&name(OWN, &bytes, "sav")).unwrap();
    assert_eq!(number(&kept), desk.count());
    assert_eq!(desk.status(), "");
}

#[test]
fn a_window_that_nobody_sees_has_saved_everything() {
    for leave in [
        Happening::WindowHidden,
        Happening::WindowClosed,
        Happening::Pressed("choose".into()),
    ] {
        let mut desk = Desk::new();
        let bytes = game("one");
        desk.play("one.gba", &bytes);
        desk.key("KeyX", true);
        desk.beats(20);
        desk.does(leave);
        let kept = desk.house.get(&name(OWN, &bytes, "sav")).unwrap();
        assert_eq!(number(&kept), desk.count());
        assert!(!desk.app.is_live());
    }
}

#[test]
fn close_waits_for_the_final_save_and_can_be_tried_again() {
    let mut desk = Desk::new();
    let bytes = game("one");
    desk.play("one.gba", &bytes);
    desk.key("KeyX", true);
    desk.beats(20);
    let last = desk.count();
    desk.house.calls.borrow_mut().clear();
    desk.house
        .faults
        .borrow_mut()
        .push_back(Fault::NeverArrived);
    desk.does(Happening::WindowClosed);
    assert_eq!(*desk.house.calls.borrow(), ["keep sav"]);
    assert!(desk.find("check").is_some());
    desk.does(Happening::WindowClosed);
    assert_eq!(*desk.house.calls.borrow(), ["keep sav"]);
    desk.press("check");
    desk.does(Happening::WindowClosed);
    assert_eq!(
        *desk.house.calls.borrow(),
        ["keep sav", "load sav", "keep sav", "closed"]
    );
    assert_eq!(
        number(&desk.house.get(&name(OWN, &bytes, "sav")).unwrap()),
        last
    );
}

#[test]
fn two_windows_with_one_game_never_write_over_each_other() {
    let mut desk = Desk::new();
    let bytes = game("one");
    let save = name(OWN, &bytes, "sav");
    desk.play("one.gba", &bytes);
    desk.house.put(&save, &7_000u32.to_le_bytes());
    desk.key("KeyX", true);
    desk.beats(1);
    desk.key("KeyX", false);
    assert!(
        desk.status().contains("changed in another window"),
        "{}",
        desk.status()
    );
    assert_eq!(number(&desk.house.get(&save).unwrap()), 7_000);
    // The game goes on, and nothing more is written, whatever the person does.
    let count = desk.count();
    desk.house.calls.borrow_mut().clear();
    desk.beats(300);
    desk.key("F1", true);
    desk.press("save.2");
    assert!(desk.status().contains("changed in another window"));
    assert!(desk.house.calls.borrow().is_empty());
    assert_ne!(desk.count(), count);
    // Another game does not push this one out.
    desk.choose("two.gba", &game("two"));
    desk.beats(5);
    assert_eq!(desk.title, "one");
    // The person looks, and keeps playing.
    desk.press("check");
    assert!(desk.find("differs").is_some());
    desk.does(Happening::Left("differs".into()));
    assert!(desk.find("differs").is_none() && desk.find("check").is_some());
    // They look again and take what the other window saved.
    desk.press("check");
    desk.does(Happening::Confirmed("differs".into()));
    assert_eq!(
        desk.status(),
        "Saved data checked. Automatic saving resumed."
    );
    assert!(desk.find("check").is_none());
    desk.key("KeyX", true);
    desk.beats(1);
    assert_eq!(number(&desk.house.get(&save).unwrap()), 7_001);
}

#[test]
fn a_save_whose_answer_was_lost_is_found_again() {
    let mut desk = Desk::new();
    let bytes = game("one");
    let save = name(OWN, &bytes, "sav");
    desk.play("one.gba", &bytes);
    desk.house.faults.borrow_mut().push_back(Fault::AnswerLost);
    desk.key("KeyX", true);
    desk.beats(1);
    desk.key("KeyX", false);
    assert!(desk.status().contains("not confirmed"), "{}", desk.status());
    let kept = number(&desk.house.get(&save).unwrap());
    desk.press("check");
    assert!(
        desk.find("differs").is_none(),
        "it is the same, so nobody is asked"
    );
    assert_eq!(
        desk.status(),
        "Saved data checked. Automatic saving resumed."
    );
    desk.key("KeyX", true);
    desk.beats(1);
    assert!(number(&desk.house.get(&save).unwrap()) > kept);
}

#[test]
fn a_save_that_never_arrived_goes_out_again() {
    let mut desk = Desk::new();
    let bytes = game("one");
    let save = name(OWN, &bytes, "sav");
    desk.house.put(&save, &3u32.to_le_bytes());
    desk.play("one.gba", &bytes);
    desk.house
        .faults
        .borrow_mut()
        .push_back(Fault::NeverArrived);
    desk.key("KeyX", true);
    desk.beats(1);
    desk.key("KeyX", false);
    assert_eq!(number(&desk.house.get(&save).unwrap()), 3);
    // Home is still away when the person looks for the first time.
    desk.house.faults.borrow_mut().push_back(Fault::Unreadable);
    desk.press("check");
    assert_eq!(desk.status(), "the disk is away");
    assert!(desk.find("check").is_some());
    desk.press("check");
    desk.beats(2);
    assert!(number(&desk.house.get(&save).unwrap()) > 3);
    assert_eq!(desk.app.stopped(), None);
}

#[test]
fn a_game_whose_saved_data_cannot_be_read_does_not_start() {
    let bytes = game("one");
    let save = name(OWN, &bytes, "sav");
    for no_rights in [false, true] {
        let mut desk = Desk::new();
        desk.house.put(&save, &9u32.to_le_bytes());
        desk.house.no_rights.set(no_rights);
        desk.house.faults.borrow_mut().push_back(Fault::Unreadable);
        desk.choose("one.gba", &bytes);
        desk.beats(10);
        assert!(desk.status().contains("Saved data is unavailable"));
        assert!(desk.app.playing.is_none() && !desk.app.is_live());
        assert_eq!(number(&desk.house.get(&save).unwrap()), 9);
    }
}

#[test]
fn what_was_not_taken_is_never_written_over() {
    // The stored state does not load. Saving stays stopped, also after another look.
    let mut desk = Desk::new();
    let bytes = game("one");
    let state = name(OWN, &bytes, "ss1");
    desk.play("one.gba", &bytes);
    desk.house.put(&state, b"from another program");
    desk.press("save.1");
    assert!(desk.status().contains("changed in another window"));
    desk.press("check");
    desk.does(Happening::Confirmed("differs".into()));
    assert_eq!(desk.status(), "The stored game could not be loaded.");
    desk.press("check");
    assert!(desk.find("differs").is_some(), "it still differs");
    desk.does(Happening::Left("differs".into()));
    desk.press("save.1");
    assert_eq!(desk.house.get(&state).unwrap(), b"from another program");
}

// -- the three states ----------------------------------------------------------

#[test]
fn states_are_kept_and_taken_with_buttons_and_with_keys() {
    let mut desk = Desk::new();
    let bytes = game("one");
    desk.play("one.gba", &bytes);
    let slots = |desk: &Desk| desk.app.playing.as_ref().unwrap().slots;
    desk.press("save.1");
    let first = desk.count();
    assert_eq!(desk.status(), "State 1 saved");
    desk.beats(10);
    desk.key("F3", true);
    desk.key("F3", false);
    assert_eq!(desk.status(), "State 3 saved");
    assert_eq!(slots(&desk), [Slot::Saved, Slot::Empty, Slot::Saved]);
    let state = desk.house.get(&name(OWN, &bytes, "ss1")).unwrap();
    assert_eq!((number(&state), state.ends_with(b"state")), (first, true));
    desk.press("load.1");
    assert_eq!(desk.status(), "State 1 loaded");
    desk.beats(1);
    assert_eq!(desk.count(), first + 1);
    desk.key("F7", true);
    desk.beats(1);
    assert_eq!(desk.count(), first + 11);
    desk.key("F8", true);
    assert_eq!(desk.status(), "State 2 is empty.");
    // A paused game shows the state that was loaded.
    desk.press("pause");
    desk.press("load.1");
    assert!(desk.app.is_live());
    desk.beats(5);
    assert_eq!(desk.count(), first);
    assert!(!desk.app.is_live());
}

#[test]
fn a_state_that_cannot_be_read_is_not_written_over() {
    let mut desk = Desk::new();
    let faults = [None, None, Some(Fault::Unreadable)];
    // The fake takes one fault for each call: the save, then the slots.
    desk.house
        .faults
        .borrow_mut()
        .extend(faults.into_iter().map(|it| it.unwrap_or(Fault::AnswerLost)));
    desk.choose("one.gba", &game("one"));
    desk.beats(5);
    assert!(
        desk.app.playing.is_none(),
        "an answer that is lost is no answer"
    );
    let mut desk = Desk::new();
    let bytes = game("one");
    desk.play("one.gba", &bytes);
    desk.press("save.2");
    desk.house.faults.borrow_mut().push_back(Fault::Unreadable);
    desk.press("load.2");
    assert!(desk.status().contains("Saved data is unavailable"));
    assert_eq!(
        desk.app.playing.as_ref().unwrap().slots[1],
        Slot::Unavailable
    );
    assert!(!desk.enabled("save.2") && !desk.enabled("load.2"));
    desk.key("F2", true);
    assert!(desk.status().contains("State 2 could not be read"));
    // It can be read again later.
    desk.key("F8", true);
    assert_eq!(desk.status(), "State 2 loaded");
    assert!(desk.enabled("save.2"));
}

#[test]
fn a_broken_state_leaves_the_game_as_it_was() {
    let mut desk = Desk::new();
    let bytes = game("one");
    desk.house.put(&name(OWN, &bytes, "ss1"), b"half a sta");
    desk.play("one.gba", &bytes);
    let count = desk.count();
    desk.press("load.1");
    assert_eq!(desk.status(), "State 1 could not be loaded.");
    desk.beats(1);
    assert_eq!(desk.count(), count + 1);
}

#[test]
fn a_game_that_is_only_tried_keeps_nothing() {
    let mut desk = Desk::new();
    let bytes = game("try");
    let file = desk.file("try.gba", &bytes);
    let handed = serde_json::json!({"name": "Try me", "file": {"grant": file.grant, "name": "try.gba", "size": file.size}});
    desk.event(started(serde_json::json!({ "game": handed })));
    desk.beats(3);
    assert!(desk.app.playing.is_some());
    assert!(desk.find("states").is_none() && desk.find("unkept").is_some());
    desk.key("KeyX", true);
    desk.beats(200);
    desk.key("F1", true);
    assert!(desk.status().contains("Nothing is kept"));
    desk.key("F5", true);
    desk.press("pause");
    assert!(desk.house.calls.borrow().is_empty());
}

// -- playing -------------------------------------------------------------------

#[test]
fn keys_pads_and_buttons_reach_the_game_and_are_let_go() {
    let mut desk = Desk::new();
    desk.play("one.gba", &game("one"));
    let pressed = |desk: &mut Desk| {
        desk.keys.borrow_mut().clear();
        desk.beats(1);
        let keys = desk.keys.borrow();
        keys[0]
    };
    desk.key("ArrowUp", true);
    desk.key("KeyQ", true);
    assert_eq!(pressed(&mut desk), 1 << 6);
    let pad = |buttons| {
        let pad = Pad {
            buttons,
            left_x: 0,
            left_y: 0,
            right_x: 0,
            right_y: 0,
        };
        Happening::Pad(SURFACE.into(), pad)
    };
    desk.does(pad(1 << 1));
    assert_eq!(pressed(&mut desk), 1 << 6 | 1 << 1);
    desk.does(Happening::SurfaceActive(SURFACE.into(), false));
    assert_eq!(pressed(&mut desk), 0, "the keyboard went somewhere else");
    // The buttons that Home draws need no keyboard in the picture.
    desk.does(pad(1 << 9));
    assert_eq!(pressed(&mut desk), 1 << 3);
    assert_eq!(pressed(&mut desk), 1 << 3, "a button is held");
    desk.does(Happening::WindowHidden);
    desk.does(Happening::WindowShown(WindowWidth::Wide));
    assert_eq!(pressed(&mut desk), 0);
}

#[test]
fn pause_fast_forward_and_volume() {
    let mut desk = Desk::new();
    desk.play("one.gba", &game("one"));
    desk.press("pause");
    let count = desk.count();
    assert!(!desk.app.is_live(), "a paused game takes no work");
    assert!(matches!(&desk.find("pause").unwrap().body, Body::Button(it) if it.label == "Resume"));
    desk.press("pause");
    desk.beats(5);
    assert_eq!(desk.count(), count + 5);
    desk.does(Happening::Toggled("fast".into(), true));
    let before = desk.count();
    desk.beats(20);
    assert_eq!(desk.count(), before + 80);
    desk.does(Happening::Toggled("fast".into(), false));
    assert_eq!(desk.app.volume, 50);
    for (value, expected) in [(75, 75), (0, 0), (400, 100), (-3, 0)] {
        desk.does(Happening::Slid("volume".into(), value));
        assert_eq!(desk.app.volume, expected);
        assert!(
            matches!(&desk.find("volume").unwrap().body, Body::Slider(it) if it.value == i64::from(expected))
        );
    }
}

#[test]
fn a_game_waits_while_nobody_sees_it() {
    let mut desk = Desk::new();
    desk.play("one.gba", &game("one"));
    let count = desk.count();
    let nobody = [Ok(false), Ok(false), Ok(false)];
    desk.house.seen.borrow_mut().extend(nobody);
    desk.house.shown.borrow_mut().clear();
    desk.beats(5);
    let shown = desk.house.shown.borrow().clone();
    // One picture went out into the dark. The game waits there, and the next
    // ones are whole until somebody sees one.
    let sizes: Vec<_> = shown.iter().map(|(width, _, _)| *width).collect();
    assert_eq!(sizes, [1, 240, 240, 240, 1]);
    assert_eq!(desk.count(), count + 2);
    desk.does(Happening::WindowHidden);
    assert!(!desk.app.is_live());
    desk.does(Happening::WindowShown(WindowWidth::Compact));
    desk.house.shown.borrow_mut().clear();
    desk.beats(1);
    assert_eq!(desk.house.shown.borrow()[0].0, 240);
}

#[test]
fn a_paused_game_is_there_when_the_window_comes_back() {
    let mut desk = Desk::new();
    desk.play("one.gba", &game("one"));
    desk.press("pause");
    desk.does(Happening::WindowHidden);
    desk.does(Happening::WindowShown(WindowWidth::Wide));
    let count = desk.count();
    desk.house.shown.borrow_mut().clear();
    assert_eq!(desk.beats(9), 1);
    assert_eq!(*desk.house.shown.borrow(), [(240, 160, count as usize)]);
}

#[test]
fn sound_that_home_does_not_take_is_left_out() {
    let mut desk = Desk::new();
    desk.play("one.gba", &game("one"));
    desk.house.waits.set(250);
    let count = desk.count();
    desk.beats(30);
    assert_eq!(desk.count(), count + 30);
    assert_eq!(desk.status(), "");
}

#[test]
fn an_answer_that_ends_the_app_ends_it() {
    let mut desk = Desk::new();
    desk.play("one.gba", &game("one"));
    let end = Err(Refused::denied("Home is locked"));
    desk.house.seen.borrow_mut().push_back(end);
    let ended = drive(desk.app.beat(&mut desk.house)).unwrap_err();
    assert_eq!(ended.said, "Home is locked");
    // A surface that is away for a moment does not.
    let mut desk = Desk::new();
    desk.play("one.gba", &game("one"));
    let away = Err(Refused::not_found("this surface left the screen"));
    desk.house.seen.borrow_mut().push_back(away);
    assert_eq!(desk.beats(3), 3);
}

#[test]
fn the_list_is_there_while_a_game_waits() {
    let mut desk = Desk::new();
    desk.play("one.gba", &game("one"));
    let count = desk.count();
    desk.press("choose");
    assert!(!desk.app.is_live() && desk.find(SURFACE).is_none());
    assert!(
        matches!(&desk.find("back").unwrap().body, Body::Button(it) if it.label == "Back to one")
    );
    desk.press("back");
    desk.house.shown.borrow_mut().clear();
    desk.beats(1);
    assert_eq!(*desk.house.shown.borrow(), [(240, 160, count as usize + 1)]);
    // A game dropped on the picture opens too.
    let file = desk.file("two.gba", &game("two"));
    let files = elastos_capsule_os::v3::Dropped::Files(vec![file]);
    desk.press("choose");
    desk.does(Happening::DroppedOn("games".into(), None, files));
    desk.beats(3);
    assert_eq!(desk.title, "two");
}

#[test]
fn names_that_others_chose_fit_every_screen() {
    for file in [
        format!("{}.gba", "x".repeat(5_000)),
        format!("{}.gba", "ゲーム".repeat(400)),
        "\u{0}\u{1}\u{7f}\n".to_string(),
        "\u{202e}abg.exe".to_string(),
        "   .gba".to_string(),
        String::new(),
    ] {
        let mut desk = Desk::new();
        let offers = serde_json::json!([{"id": "a", "name": file, "about": file}]);
        desk.event(started(
            serde_json::json!({"games": offers, "problem": file}),
        ));
        desk.app.rows(0, "games", 0, 5);
        desk.play(&file, &game("one"));
        desk.press("choose");
        desk.choose(&file, b"no game");
        desk.beats(5);
    }
}

// -- the whole way through the library -----------------------------------------

/// Events of a run, with room for the app to go on in between.
struct Script(VecDeque<Step>);
enum Step {
    Does(Event),
    Beats(usize),
}

impl Events for Script {
    fn next(&mut self, wait: bool) -> impl Future<Output = Option<Vec<Event>>> {
        ready(loop {
            match self.0.pop_front() {
                None => break None,
                Some(Step::Does(event)) => break Some(vec![event]),
                Some(Step::Beats(0)) => {}
                Some(Step::Beats(left)) if !wait => {
                    self.0.push_front(Step::Beats(left - 1));
                    break Some(Vec::new());
                }
                Some(Step::Beats(_)) => {}
            }
        })
    }
}

#[test]
fn a_run_from_the_first_screen_to_the_end() {
    let mut app = Games::new(Toy::default(), |_| {});
    let mut house = House::default();
    let bytes = game("one");
    let file = house.home.hand_over("one.gba", "x", &bytes);
    let a = |down| KeyPress {
        code: "KeyX".into(),
        text: "x".into(),
        down,
        repeated: false,
    };
    let steps = [
        Step::Does(started(
            serde_json::json!({"games": [{"id": "gba-ucity", "name": "uCity"}]}),
        )),
        Step::Does(house.home.wants(0, "games", 0, 50)),
        Step::Does(Event::of(Happening::FilesChosen("open".into(), vec![file]))),
        Step::Beats(30),
        Step::Does(Event::of(Happening::Key(SURFACE.into(), a(true)))),
        Step::Beats(2),
        Step::Does(Event::of(Happening::Key(SURFACE.into(), a(false)))),
        Step::Beats(3),
        Step::Does(Event::of(Happening::Pressed("pause".into()))),
        Step::Beats(3),
    ];
    let mut script = Script(steps.into());
    drive(run(&mut app, &mut house, &mut script)).unwrap();
    assert_eq!(house.home.rows(0, "games").len(), 1);
    assert_eq!(house.home.title(0), "one");
    assert!(house.shown.borrow().len() >= 30);
    assert!(house.get(&name(OWN, &bytes, "sav")).is_some());
}
