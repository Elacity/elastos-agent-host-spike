//! The whole app with a Home that is as strict as the real one.

use crate::book::fixture::book;
use crate::model::fixture::{cube, stl};
use crate::viewer::{Kind, Shown, Viewer, MOST_FILE};
use crate::wav::fixture::wav;
use crate::zip::fixture::zip;
use elastos_capsule_os::v3::fake::{drive, FakeHome};
use elastos_capsule_os::v3::words::{Body, Element, Reply, MAX_PART, MAX_WAITING_SOUND_MS};
use elastos_capsule_os::v3::{
    run, Answer, App, Call, Event, Events, FileRef, Grant, Happening, Home, KeyPress, Picture,
    Pointer, PointerKind, Refused, Why, WindowWidth,
};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::future::Future;

thread_local! {
    /// Milliseconds that went by, as far as the app can know.
    static NOW: Cell<i64> = const { Cell::new(0) };
}

fn goes_by(milliseconds: u64) {
    NOW.set(NOW.get() + milliseconds as i64);
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nthe rest";

/// Home as the contract has it: it keeps only pictures it can show, never one
/// too many, and what is on the screen has to be there.
#[derive(Default)]
struct House {
    fake: FakeHome,
    pictures: RefCell<BTreeMap<String, Vec<u8>>>,
    /// Bytes of sound, and what waits to be heard.
    heard: RefCell<Vec<u8>>,
    waiting: Cell<u32>,
    slept: Cell<u64>,
    /// Nobody looks at the window.
    dark: Cell<bool>,
    /// Reads after this many bytes of a file are refused.
    ends_at: Cell<Option<u64>>,
    /// Every read is refused, and why.
    refuses: Cell<Option<Why>>,
}

impl House {
    fn does(&self, call: &Call, bytes: &[u8]) -> Option<Answer<Reply>> {
        match call {
            Call::PutPicture { name, total, .. } => {
                let mut kept = self.pictures.borrow_mut();
                let picture = kept.entry(name.clone()).or_default();
                picture.extend(bytes);
                if picture.len() == *total as usize && !picture.starts_with(b"\x89PNG") {
                    kept.remove(name);
                    return Some(Err(Refused::invalid("this is no picture")));
                }
                let all: usize = kept.values().map(Vec::len).sum();
                assert!(kept.len() <= 128 && all <= 64 << 20, "too many pictures");
                Some(Ok(Reply::Nothing))
            }
            Call::ForgetPicture { name } => {
                let known = self.pictures.borrow_mut().remove(name);
                assert!(known.is_some(), "{name} is not there");
                assert!(!self.names().contains(name), "{name} is on the screen");
                Some(Ok(Reply::Nothing))
            }
            Call::ReadFile { .. } if self.refuses.get().is_some() => {
                let why = self.refuses.get().unwrap();
                Some(Err(Refused::new(why, "no")))
            }
            Call::ReadFile { from, .. } if self.ends_at.get().is_some_and(|end| *from >= end) => {
                Some(Err(Refused::denied("the right to this file has ended")))
            }
            // Home waits for the next sixtieth of a second, or a whole one for
            // somebody who looks.
            Call::Show { .. } if self.dark.get() => {
                goes_by(1_000);
                Some(Ok(Reply::Yes(false)))
            }
            Call::Show { .. } => {
                goes_by(16);
                None
            }
            Call::Play { rate, channels, .. } => {
                let moments = bytes.len() / 2 / usize::from(*channels);
                let long = moments as u32 * 1_000 / rate;
                if self.waiting.get() + long > MAX_WAITING_SOUND_MS {
                    return Some(Err(Refused::new(Why::Unavailable, "enough waits")));
                }
                self.waiting.set(self.waiting.get() + long);
                self.heard.borrow_mut().extend(bytes);
                Some(Ok(Reply::Number(u64::from(self.waiting.get()))))
            }
            _ => None,
        }
    }

    /// The pictures of the app that its window shows.
    fn names(&self) -> Vec<String> {
        let elements = self.fake.elements(0).into_iter();
        let names = elements.filter_map(|element| match element.body {
            Body::Image(image) => match image.source {
                Picture::Own(name) => Some(name),
                _ => None,
            },
            _ => None,
        });
        names.collect()
    }
}

impl Home for House {
    fn call(&self, call: Call, bytes: Vec<u8>) -> impl Future<Output = Answer<(Reply, Vec<u8>)>> {
        let own = self.does(&call, &bytes);
        async move {
            match own {
                Some(answer) => answer.map(|reply| (reply, Vec::new())),
                None => {
                    let answer = self.fake.call(call, bytes).await;
                    for name in self.names() {
                        let kept = self.pictures.borrow();
                        assert!(kept.contains_key(&name), "{name} is shown and not there");
                    }
                    answer
                }
            }
        }
    }

    fn allow(&self, name: &str, action: &str, why: &str) -> impl Future<Output = Answer<Grant>> {
        self.fake.allow(name, action, why)
    }

    fn invoke(
        &self,
        name: &str,
        operation: &str,
        grant: &str,
        params: Vec<u8>,
    ) -> impl Future<Output = Answer<Vec<u8>>> {
        self.fake.invoke(name, operation, grant, params)
    }

    fn run_part(&self, name: &str, input: Vec<u8>) -> impl Future<Output = Answer<Vec<u8>>> {
        self.fake.run_part(name, input)
    }

    fn sleep(&self, milliseconds: u64) -> impl Future<Output = ()> {
        goes_by(milliseconds);
        self.slept.set(self.slept.get() + milliseconds);
        let waiting = u64::from(self.waiting.get()).saturating_sub(milliseconds);
        self.waiting.set(waiting as u32);
        std::future::ready(())
    }

    fn now(&self) -> u64 {
        unreachable!("the picture viewer never asks for the time")
    }

    fn random(&self, bytes: u32) -> Vec<u8> {
        self.fake.random(bytes)
    }

    fn identity(&self) -> elastos_capsule_os::IdentityContext {
        self.fake.identity()
    }

    fn info(&self) -> elastos_capsule_os::RuntimeInfo {
        self.fake.info()
    }
}

/// The person acts when the app has nothing to do by itself, or after so many
/// steps of it.
struct Steps {
    events: VecDeque<Event>,
    each: usize,
    left: usize,
}

impl Events for Steps {
    fn next(&mut self, wait: bool) -> impl Future<Output = Option<Vec<Event>>> {
        let batch = match wait || self.left == 0 {
            false => {
                self.left -= 1;
                Some(Vec::new())
            }
            true => {
                self.left = self.each;
                self.events.pop_front().map(|event| vec![event])
            }
        };
        std::future::ready(batch)
    }
}

struct Desk {
    app: Viewer,
    home: House,
}

impl Default for Desk {
    fn default() -> Self {
        Self {
            app: Viewer::new(|| NOW.get()),
            home: House::default(),
        }
    }
}

impl Desk {
    fn after(&mut self, steps: usize, events: Vec<Event>) {
        let mut events = Steps {
            events: events.into(),
            each: steps,
            left: steps,
        };
        drive(run(&mut self.app, &mut self.home, &mut events)).unwrap();
    }

    fn does(&mut self, events: Vec<Event>) {
        self.after(1_000, events);
    }

    fn press(&mut self, id: &str) {
        assert!(self.is_enabled(id), "{id} is not enabled");
        self.does(vec![Event::of(Happening::Pressed(id.into()))]);
    }

    fn hand(&self, name: &str, bytes: &[u8]) -> FileRef {
        self.home
            .fake
            .hand_over(name, "application/octet-stream", bytes)
    }

    fn open(&mut self, name: &str, bytes: &[u8]) {
        let file = self.hand(name, bytes);
        self.does(vec![chosen(file)]);
    }

    fn body(&self, id: &str) -> Option<Body> {
        self.home.fake.element(0, id).map(|element| element.body)
    }

    fn is_enabled(&self, id: &str) -> bool {
        matches!(self.body(id), Some(Body::Button(button)) if button.enabled)
    }

    fn words(&self, id: &str) -> String {
        match self.body(id) {
            Some(Body::Status(status)) => status.text,
            Some(Body::Text(text)) => text.spans.iter().map(|span| span.text.as_str()).collect(),
            Some(Body::Button(button)) => button.label,
            other => panic!("{id} has no words: {other:?}"),
        }
    }

    fn picture(&self, id: &str) -> Vec<u8> {
        match self.body(id) {
            Some(Body::Image(image)) => match image.source {
                Picture::Own(name) => self.home.pictures.borrow()[&name].clone(),
                other => panic!("{other:?}"),
            },
            other => panic!("{id} is no picture: {other:?}"),
        }
    }

    /// Everything that a person can read of the open part of a book.
    fn text(&self) -> String {
        let own = |element: &Element| match &element.body {
            Body::Text(text) if element.id.starts_with('p') => {
                let spans = text.spans.iter().map(|span| span.text.as_str());
                Some(spans.collect::<String>() + "|")
            }
            _ => None,
        };
        self.home.fake.elements(0).iter().filter_map(own).collect()
    }
}

fn chosen(file: FileRef) -> Event {
    Event::of(Happening::FilesChosen("open".into(), vec![file]))
}

fn slid(id: &str, value: i64) -> Event {
    Event::of(Happening::Slid(id.into(), value))
}

fn page(number: usize) -> Vec<u8> {
    [PNG, number.to_string().as_bytes()].concat()
}

fn comic(pages: usize) -> Vec<u8> {
    let pages: Vec<_> = (1..=pages)
        .map(|it| (format!("p{it}.png"), page(it)))
        .collect();
    let files: Vec<_> = pages
        .iter()
        .map(|(name, page)| (name.as_str(), page.as_slice()))
        .collect();
    zip(&files, true)
}

#[test]
fn an_empty_window_says_what_it_opens() {
    let mut desk = Desk::default();
    for start in [&b""[..], b"{}", b"[]", b"{\"file\":7}", b"\xff"] {
        desk.does(vec![Event::Started(start.into())]);
        assert!(desk.words("about").contains("comics (CBZ)"));
        assert_eq!(desk.words("status"), "");
    }
    desk.does(vec![Event::Did(elastos_capsule_os::v3::words::Event {
        window: 0,
        press: Some(4),
        what: Happening::Pressed("library".into()),
    })]);
    assert_eq!(
        desk.home.fake.opened(),
        [("library".to_string(), "{}".to_string())]
    );
    desk.press("library");
    assert_ne!(desk.words("status"), "", "a refusal of Home is said");
}

/// The right to the file that Home opened the app with, as Home gives it.
const OPENED: &str = "localhost://launch/opened";

fn started(name: &str, size: usize) -> Event {
    let file = serde_json::json!({ "name": name, "size": size, "resource": OPENED });
    Event::Started(serde_json::json!({ "file": file }).to_string().into())
}

#[test]
fn a_file_from_library_opens_with_the_window() {
    let mut desk = Desk::default();
    desk.does(vec![started("Tree.PNG", PNG.len())]);
    assert_eq!(desk.home.fake.title(0), "Tree.PNG");
    let Some(Body::Image(image)) = desk.body("picture") else {
        panic!("a picture");
    };
    assert_eq!(image.source, Picture::File(format!("grant:read:{OPENED}")));
    let problem = br#"{"problem":"This file could not be opened."}"#;
    desk.does(vec![Event::Started(problem.to_vec())]);
    assert_eq!(desk.words("status"), "This file could not be opened.");
    let mut desk = Desk::default();
    desk.home.fake.deny();
    desk.does(vec![started("Tree.PNG", PNG.len())]);
    assert_eq!(desk.words("status"), "the person said no");
    assert!(desk.app.shown.is_none());
}

#[test]
fn a_comic_is_read_page_by_page() {
    let mut desk = Desk::default();
    desk.open("Fun.cbz", &comic(12));
    assert_eq!(desk.words("where"), "Page 1 of 12");
    assert!(!desk.is_enabled("previous") && !desk.is_enabled("above"));
    for number in 2..=12 {
        desk.press(if number % 2 == 0 { "next" } else { "below" });
        assert_eq!(desk.picture("picture"), page(number));
        assert_eq!(
            desk.home.pictures.borrow().len(),
            1,
            "older pages are forgotten"
        );
    }
    assert!(!desk.is_enabled("next") && !desk.is_enabled("below"));
    desk.press("previous");
    assert_eq!(desk.picture("picture"), page(11));
    desk.does(vec![slid("place", 3)]);
    assert_eq!(
        (desk.words("where").as_str(), desk.picture("picture")),
        ("Page 3 of 12", page(3))
    );
    desk.does(vec![slid("place", 99), slid("place", -4)]);
    assert_eq!(desk.picture("picture"), page(1));
}

#[test]
fn pages_that_were_only_passed_are_not_unpacked() {
    let mut desk = Desk::default();
    desk.open("Fun.cbz", &comic(500));
    let turned = desk.home.fake.times_shown();
    // All of it arrives before the app has a moment.
    let next = || Event::of(Happening::Pressed("next".into()));
    desk.after(0, (0..400).map(|_| next()).collect());
    desk.does(vec![]);
    desk.does(vec![Event::of(Happening::ServiceChanged("x".into()))]);
    assert_eq!(desk.picture("picture"), page(401));
    assert!(desk.home.fake.times_shown() > turned);
}

#[test]
fn a_page_that_is_no_picture_is_said_so_and_the_next_one_comes() {
    let mut desk = Desk::default();
    let two = page(2);
    let files: [(&str, &[u8]); 2] = [("1.png", b"no picture"), ("2.png", &two)];
    desk.open("Fun.cbz", &zip(&files, true));
    assert_eq!(
        desk.words("page.problem"),
        "Page 1 cannot be shown: this is no picture"
    );
    desk.press("next");
    assert_eq!(desk.picture("picture"), two);
    desk.press("previous");
    assert!(desk.words("page.problem").starts_with("Page 1"));
}

#[test]
fn a_book_is_read_from_section_to_section() {
    let long: String = (0..1_500).map(|it| format!("<p>Line {it}</p>")).collect();
    let one = "<h1>One</h1><p>See <a href='https://example.org/'>there</a></p>\
        <img src='../images/tree.png' alt='A tree'/><ol><li>a</li><li>b</li></ol>";
    let bytes = book(&[
        ("OPS/text/one.xhtml", one.as_bytes()),
        ("OPS/text/two b.xhtml", long.as_bytes()),
        ("OPS/images/tree.png", PNG),
    ]);
    let mut desk = Desk::default();
    desk.open("Story.epub", &bytes);
    assert_eq!(desk.words("where"), "Section 1 of 2");
    assert_eq!(desk.text(), "One|See there|a|b|");
    assert_eq!(desk.picture("p0.0.2"), PNG);
    assert!(!desk.is_enabled("previous"));
    desk.press("next");
    assert_eq!(desk.words("where"), "Section 2 of 2, part 1 of 3");
    assert!(desk.text().starts_with("Line 0|") && desk.text().ends_with("Line 599|"));
    assert!(desk.home.pictures.borrow().is_empty());
    desk.press("below");
    desk.press("next");
    assert!(desk.text().ends_with("Line 1499|"));
    assert!(!desk.is_enabled("next"));
    desk.does(vec![slid("place", 1)]);
    assert_eq!(desk.words("where"), "Section 1 of 2");
    desk.press("next");
    desk.press("previous");
    assert_eq!(desk.words("where"), "Section 1 of 2");
    // Backwards one comes to the end of the section before.
    desk.does(vec![
        slid("place", 2),
        Event::of(Happening::Pressed("next".into())),
    ]);
    desk.does(vec![slid("place", 1)]);
    desk.press("next");
    assert_eq!(desk.words("where"), "Section 2 of 2, part 1 of 3");
}

#[test]
fn going_back_ends_at_the_last_part_of_the_section_before() {
    let long: String = (0..700).map(|it| format!("<p>{it}</p>")).collect();
    let bytes = book(&[
        ("OPS/text/one.xhtml", long.as_bytes()),
        ("OPS/text/two b.xhtml", b"<p>end</p>"),
    ]);
    let mut desk = Desk::default();
    desk.open("Story.epub", &bytes);
    desk.does(vec![slid("place", 2)]);
    assert_eq!(desk.text(), "end|");
    desk.press("previous");
    assert_eq!(desk.words("where"), "Section 1 of 2, part 2 of 2");
    assert!(desk.text().ends_with("699|"));
}

#[test]
fn a_book_with_many_pictures_never_gives_home_too_many() {
    let one: String = (0..300)
        .map(|_| "<img src='../images/tree.png'/>")
        .collect();
    let names: Vec<_> = (0..300).map(|it| format!("OPS/images/{it}.png")).collect();
    let two: String = (0..300)
        .map(|it| format!("<p>{it}</p><img src='../images/{it}.png'/>"))
        .collect();
    let mut files: Vec<(&str, &[u8])> = vec![
        ("OPS/text/one.xhtml", one.as_bytes()),
        ("OPS/text/two b.xhtml", two.as_bytes()),
        ("OPS/images/tree.png", PNG),
    ];
    files.extend(names.iter().map(|name| (name.as_str(), PNG)));
    let mut desk = Desk::default();
    desk.open("Story.epub", &book(&files));
    let mut parts = 1;
    while desk.is_enabled("next") {
        desk.press("next");
        parts += 1;
        assert!(desk
            .home
            .names()
            .iter()
            .all(|it| desk.home.pictures.borrow().contains_key(it)));
    }
    assert_eq!(parts, 10);
    assert_eq!(desk.home.pictures.borrow().len(), 60);
    // Another file takes the place of all of them.
    desk.open("a.png", PNG);
    assert!(desk.home.pictures.borrow().is_empty());
}

#[test]
fn a_section_that_cannot_be_read_does_not_end_the_book() {
    let bytes = book(&[("OPS/text/two b.xhtml", b"<p>Two</p>")]);
    let mut desk = Desk::default();
    desk.open("Story.epub", &bytes);
    assert_eq!(desk.words("page.problem"), "This book is damaged.");
    desk.press("next");
    assert_eq!(desk.text(), "Two|");
}

#[test]
fn a_file_that_is_none_leaves_what_is_open() {
    let mut desk = Desk::default();
    desk.open("Fun.cbz", &comic(2));
    for (name, bytes, why) in [
        ("notes.txt", &b"x"[..], "This viewer opens"),
        (
            "no.cbz",
            b"no archive at all, only words here",
            "not a readable archive",
        ),
        ("no.epub", &zip(&[("a", b"b")], true), "damaged"),
        ("no.wav", b"RIFF....WAVE", "not a sound"),
        ("empty.cbz", b"", "ended too early"),
    ] {
        desk.open(name, bytes);
        assert!(
            desk.words("status").contains(why),
            "{name}: {}",
            desk.words("status")
        );
        assert_eq!(desk.words("where"), "Page 1 of 2");
        assert_eq!(desk.picture("picture"), page(1));
    }
    let mut large = desk.hand("large.cbz", b"x");
    large.size = MOST_FILE + 1;
    desk.does(vec![chosen(large)]);
    assert!(desk.words("status").contains("too large"));
    let why = "this app does not ask for files like this one";
    desk.does(vec![Event::of(Happening::FilesRefused(
        "open".into(),
        why.into(),
    ))]);
    assert_eq!(desk.words("status"), why);
    // A good one takes its place, and the old words go.
    desk.open("b.png", PNG);
    assert_eq!(desk.words("status"), "");
    assert!(matches!(desk.app.shown, Some(Shown::Picture(_))));
}

#[test]
fn a_right_that_ends_while_a_file_comes_in_is_said() {
    let mut desk = Desk::default();
    let bytes = vec![7; 3 * MAX_PART];
    desk.home.ends_at.set(Some(MAX_PART as u64));
    desk.open("Fun.cbz", &bytes);
    assert_eq!(desk.words("status"), "the right to this file has ended");
    assert!(desk.app.opening.is_none() && desk.app.shown.is_none());
}

#[test]
fn a_large_file_of_the_list_is_opened_in_library() {
    let mut desk = Desk::default();
    let mut large = desk.hand("Large.cbz", b"x");
    for (size, why, expected) in [
        (
            17 << 20,
            Why::Invalid,
            "This file is large. Open it in Library instead.",
        ),
        (
            64 << 20,
            Why::Invalid,
            "This file is large. Open it in Library instead.",
        ),
        (
            (64 << 20) + 1,
            Why::Invalid,
            "This file is too large to open here. You can download it in Library.",
        ),
        (17 << 20, Why::Denied, "no"),
        (1 << 20, Why::Invalid, "no"),
    ] {
        large.size = size;
        desk.home.refuses.set(Some(why));
        desk.does(vec![chosen(large.clone())]);
        assert_eq!(desk.words("status"), expected);
    }
}

#[test]
fn the_person_can_stop_a_file_from_coming_in() {
    let mut desk = Desk::default();
    let bytes = vec![7; 6 * MAX_PART];
    let file = desk.hand("Fun.cbz", &bytes);
    desk.after(2, vec![chosen(file), Event::of(Happening::WindowHidden)]);
    let Some(Body::Progress(progress)) = desk.body("reading") else {
        panic!("a progress");
    };
    assert!(progress.cancel && progress.done > 0 && progress.done < progress.of);
    desk.after(0, vec![Event::of(Happening::Left("reading".into()))]);
    assert!(desk.app.opening.is_none());
    desk.does(vec![]);
    assert!(desk.words("about").contains("comics"));
}

fn tone(seconds: usize) -> Vec<u8> {
    let samples = (0..8_000 * seconds).map(|at| if at / 10 % 2 == 0 { 8_000i16 } else { -8_000 });
    wav(
        1,
        1,
        8_000,
        16,
        &samples.flat_map(i16::to_le_bytes).collect::<Vec<_>>(),
    )
}

#[test]
fn a_sound_plays_to_its_end_and_never_too_much_at_once() {
    let mut desk = Desk::default();
    desk.open("Bell.wav", &tone(3));
    assert_eq!(desk.words("where"), "0:00 of 0:03");
    assert_eq!(desk.words("play"), "Play");
    assert_eq!(
        desk.home.fake.frames(),
        1,
        "the picture is there before it plays"
    );
    desk.press("play");
    // All of it was heard, as quiet as the slider says.
    let heard = desk.home.heard.borrow().clone();
    assert_eq!(heard.len(), 3 * 8_000 * 2);
    assert_eq!(heard[..2], 6_400i16.to_le_bytes());
    assert_eq!(desk.words("play"), "Play");
    assert_eq!(desk.words("where"), "0:00 of 0:03");
    assert!(desk.home.slept.get() > 2_000, "it waits for the sound");
    assert!(desk.home.fake.frames() > 20);
}

#[test]
fn a_sound_can_wait_go_elsewhere_and_be_quieter() {
    let mut desk = Desk::default();
    desk.open("Bell.wav", &tone(60));
    let pressed = |id: &str| Event::of(Happening::Pressed(id.into()));
    desk.after(25, vec![pressed("play"), pressed("play")]);
    let (at, runs) = match &desk.app.shown {
        Some(Shown::Sound(playing)) => (playing.at, playing.runs),
        _ => panic!("a sound"),
    };
    assert!(at > 8_000 && !runs, "{at}");
    assert_eq!(desk.words("where"), "0:02 of 1:00");
    desk.home.heard.borrow_mut().clear();
    desk.does(vec![slid("place", 59), slid("volume", 0)]);
    desk.press("play");
    let heard = desk.home.heard.borrow();
    assert_eq!(heard.len(), 8_000 * 2);
    assert!(heard.iter().all(|byte| *byte == 0));
}

#[test]
fn a_sound_goes_on_in_a_window_that_nobody_sees() {
    let mut desk = Desk::default();
    desk.open("Bell.wav", &tone(3));
    let pictures = desk.home.fake.frames();
    desk.home.dark.set(true);
    desk.does(vec![
        Event::of(Happening::WindowHidden),
        Event::of(Happening::Pressed("play".into())),
    ]);
    assert_eq!(desk.home.heard.borrow().len(), 3 * 8_000 * 2);
    assert_eq!(desk.home.fake.frames(), pictures);
    desk.home.dark.set(false);
    desk.does(vec![Event::of(Happening::WindowShown(WindowWidth::Wide))]);
    assert_eq!(desk.home.fake.frames(), pictures + 1);
}

#[test]
fn a_sound_that_ends_early_stops_and_says_why() {
    let mut desk = Desk::default();
    desk.open("Bell.wav", &tone(3));
    desk.home.ends_at.set(Some(20_000));
    desk.press("play");
    assert_eq!(desk.words("status"), "the right to this file has ended");
    assert_eq!(desk.words("play"), "Play");
}

#[test]
fn a_model_turns_with_buttons_keys_and_the_finger() {
    let mut desk = Desk::default();
    desk.open("Box.stl", &stl(&cube(3.0)));
    assert_eq!(desk.home.fake.title(0), "Box.stl");
    assert_eq!(desk.home.fake.frames(), 1);
    let look = |desk: &Desk| match &desk.app.shown {
        Some(Shown::Model(turning)) => turning.look,
        _ => panic!("a model"),
    };
    let first = look(&desk);
    for id in ["turn.left", "turn.up", "turn.nearer"] {
        let (before, frames) = (look(&desk), desk.home.fake.frames());
        desk.press(id);
        assert_ne!(look(&desk), before, "{id}");
        assert_eq!(desk.home.fake.frames(), frames + 1, "{id}: one new picture");
    }
    let key = |code: &str, down| {
        let press = KeyPress {
            code: code.into(),
            text: String::new(),
            down,
            repeated: false,
        };
        Event::of(Happening::Key("model".into(), press))
    };
    let before = look(&desk);
    desk.does(vec![key("ArrowRight", true), key("ArrowRight", false)]);
    assert_eq!(look(&desk), before.turned(0.2, 0.0));
    let point = |kind, (x, y), buttons, wheel_y| {
        let pointer = Pointer {
            kind,
            x,
            y,
            buttons,
            wheel_x: 0,
            wheel_y,
        };
        Event::of(Happening::Pointer("model".into(), pointer))
    };
    use PointerKind::{Down, Move, Up, Wheel};
    // Without a press nothing turns, and a finger that was lifted holds nothing.
    let before = look(&desk);
    let still = vec![
        point(Move, (5, 5), 0, 0),
        point(Down, (100, 100), 1, 0),
        point(Up, (100, 100), 0, 0),
    ];
    desk.does([still, vec![point(Move, (300, 300), 1, 0)]].concat());
    assert_eq!(look(&desk), before);
    let frames = desk.home.fake.frames();
    let pulled = vec![point(Down, (100, 100), 1, 0), point(Move, (420, 100), 1, 0)];
    desk.does(pulled);
    let pulled = look(&desk).around - before.around;
    assert!(
        (pulled.abs() - std::f32::consts::FRAC_PI_2).abs() < 0.01,
        "{pulled}"
    );
    assert_eq!(desk.home.fake.frames(), frames + 1);
    desk.does(vec![point(Wheel, (0, 0), 0, -400)]);
    assert!(look(&desk).near > before.near * 2.0);
    desk.press("turn.reset");
    assert_eq!(look(&desk), first);
    // Nobody looks. The picture is there as soon as somebody does.
    desk.home.dark.set(true);
    desk.press("turn.left");
    assert!(desk.app.is_live());
    desk.home.dark.set(false);
    let frames = desk.home.fake.frames();
    desk.does(vec![]);
    assert_eq!(desk.home.fake.frames(), frames + 1);
    assert!(!desk.app.is_live());
    // A window that comes back gets a whole one.
    let shown = Happening::WindowShown(WindowWidth::Compact);
    desk.does(vec![Event::of(Happening::WindowHidden), Event::of(shown)]);
    assert_eq!(desk.home.fake.frames(), frames + 2);
}

#[test]
fn a_model_that_is_none_leaves_the_one_that_is_open() {
    let mut desk = Desk::default();
    desk.open("Box.stl", &stl(&cube(3.0)));
    desk.open("Bad.obj", b"f 1 2 3");
    assert!(desk.words("status").contains("not a model"));
    assert!(matches!(&desk.app.shown, Some(Shown::Model(it)) if it.name == "Box.stl"));
    desk.open("Fun.cbz", &comic(2));
    assert_eq!(
        (desk.words("status").as_str(), desk.words("where").as_str()),
        ("", "Page 1 of 2")
    );
}

#[test]
fn the_ending_of_a_name_says_what_a_file_is() {
    for (name, kind) in [
        ("a.png", Some(Kind::Picture)),
        ("a.JPEG", Some(Kind::Picture)),
        ("a.b.Cbz", Some(Kind::Comic)),
        ("a.epub", Some(Kind::Book)),
        ("a.WAV", Some(Kind::Sound)),
        ("a.glb", Some(Kind::Model)),
        ("a.gltf", None),
        ("a.svg", None),
        ("png", None),
        ("a.mp3", None),
        ("", None),
    ] {
        assert_eq!(Kind::of(name), kind, "{name}");
    }
}
