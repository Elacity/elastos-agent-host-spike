//! Mira and Tomas, each with an app and files of their own, the real module
//! between them, and Mira's helper. Only Home is a stand-in here.

use elastos_capsule_os::fake::{drive, FakeHost};
use elastos_capsule_os::{App, Event};
use shelf_reader::Reader;
use two_shelves::app::{Happening, Post, Right, Shelves, FRIEND, PAGE, SHELF};
use two_shelves::fake::FakeDesk;
use two_shelves::maker::{for_tests::maker, MODULE};
use two_shelves::shelf::{Book, OpenBook, Shelf};

const MIRA: &str = "did:key:z6MkMiraMiraMiraMira";
const TOMAS: &str = "did:key:z6MkTomasTomasTomasTomas";
const PAGE_OF_THE_READER: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../reader/samples/links.json");

/// What the helper says while its page is on and holds no book.
const NO_BOOKS: &str = "Two Shelves gives me no books to read now. Its screen says why.";

struct Person {
    id: &'static str,
    app: Shelves,
    desk: FakeDesk,
}

fn person(id: &'static str, shelf: &str) -> Person {
    let bytes = b"the bytes of the module";
    let mut desk = FakeDesk::new(bytes, common_threads::answer);
    desk.put(SHELF, shelf);
    let mut app = Shelves::new(maker(7, MODULE, bytes));
    desk.presses(&mut app, "open");
    Person { id, app, desk }
}

impl Person {
    /// Home hands over each message that the other person sent, when the app asks.
    fn takes_from(&mut self, other: &mut Person) -> String {
        let mut page = String::new();
        for (to, text) in std::mem::take(&mut other.desk.sent) {
            assert_eq!(to, self.id);
            assert!(self.app.wants_post(), "the app does not take messages");
            let letter = Post::Letter {
                from: other.id.into(),
                text,
            };
            page = self.desk.does(&mut self.app, Happening::Post(letter));
        }
        page
    }
}

fn asks(helper: &mut Reader, home: &mut FakeHost, mira: &Person, question: &str) -> String {
    home.bytes = mira.desk.text(PAGE).unwrap().into_bytes();
    let asked = Event::text_submitted("ask".into(), question.into());
    drive(helper.on_event(asked, home)).unwrap();
    format!("{:?}", helper.screen().unwrap())
}

#[test]
fn two_shelves_meet_a_helper_reads_and_each_side_can_end_it() {
    let mut mira = person(MIRA, include_str!("../../app/samples/mine.json"));
    let mut tomas = person(TOMAS, include_str!("../../app/samples/friend.json"));
    for one in [&mut mira, &mut tomas] {
        assert_eq!(
            one.desk.asked,
            [Right::Read],
            "a new shelf asks for its own file and for nothing else"
        );
        one.desk.switches(&mut one.app, "compare", true);
        one.desk.presses(&mut one.app, "wait");
    }

    // Both send their open books.
    mira.desk.types(&mut mira.app, "friend", TOMAS);
    let page = tomas.takes_from(&mut mira);
    assert!(
        page.contains("Your friend's shelf is here.") && !page.contains("How to Leave a Job"),
        "{page}"
    );
    tomas.desk.presses(&mut tomas.app, "send");
    let page = mira.takes_from(&mut tomas);
    assert!(
        page.contains("A Clock for the Lighthouse: This book is on both shelves."),
        "{page}"
    );
    assert!(
        page.contains(
            "“The Ledger of Ambermouth” names “The Salt Road of Ambermouth” in its pages."
        ),
        "{page}"
    );
    for secret in ["Notes on My Father", "Lindqvist"] {
        assert!(!page.contains(secret) && !mira.desk.text(FRIEND).unwrap().contains(secret));
    }

    // Mira lets a helper read, and it answers from that file.
    mira.desk.switches(&mut mira.app, "helper", true);
    let (mut helper, mut home) = (Reader::default(), FakeHost::new());
    let said = asks(&mut helper, &mut home, &mira, "What should I borrow?");
    assert!(
        said.contains("“The Ledger of Ambermouth” by Yusuf Carrow, 1933."),
        "{said}"
    );

    // The page that the helper's own tests use is the page that this app writes.
    let known = std::fs::read_to_string(PAGE_OF_THE_READER).unwrap_or_default();
    assert_eq!(
        known.trim_end(),
        mira.desk.text(PAGE).unwrap(),
        "reader/samples/links.json is not this page"
    );

    // Tomas ends it. His books leave Mira's computer, her links and the helper's page.
    tomas.desk.presses(&mut tomas.app, "part");
    let page = mira.takes_from(&mut tomas);
    assert!(
        page.contains("Your friend took their shelf back."),
        "{page}"
    );
    assert!(!mira
        .desk
        .text(FRIEND)
        .unwrap()
        .contains("Tides Without a Table"));
    let said = asks(&mut helper, &mut home, &mira, "What should I borrow?");
    assert!(mira.app.on(), "Mira still compares");
    assert!(
        said.contains(NO_BOOKS) && !said.contains("Ledger"),
        "{said}"
    );

    // Mira turns the switch off. Her shelf is as it was.
    mira.desk.switches(&mut mira.app, "compare", false);
    assert!(!mira.app.wants_post());
    let said = asks(&mut helper, &mut home, &mira, "What should I borrow?");
    assert!(
        said.contains("is off, so there is nothing for me to read."),
        "{said}"
    );
    assert_eq!(
        mira.desk.text(SHELF).unwrap(),
        include_str!("../../app/samples/mine.json")
    );
}

/// Mira's open books nearly fill her file, and those of Tomas a whole message.
#[test]
fn a_helper_can_read_every_page_that_the_app_writes() {
    assert_eq!(two_shelves::shelf::MOST_BYTES, shelf_reader::MOST_BYTES);
    let long = |count: usize, letter: &str| {
        let about = |n: usize| OpenBook {
            title: format!("{n:03}{}", letter.repeat(150)),
            author: letter.repeat(100),
            subjects: vec![letter.repeat(40); 6],
            place: Some(letter.repeat(60)),
            ..Default::default()
        };
        let books = (0..count).map(|n| Book {
            about: about(n),
            open: true,
        });
        Shelf {
            books: books.collect(),
        }
    };
    let mut mira = person(MIRA, &long(195, "m").write().unwrap());
    let mut tomas = person(TOMAS, &long(45, "t").write().unwrap());
    for one in [&mut mira, &mut tomas] {
        one.desk.switches(&mut one.app, "compare", true);
    }
    tomas.desk.types(&mut tomas.app, "friend", MIRA);
    mira.desk.presses(&mut mira.app, "wait");
    mira.takes_from(&mut tomas);
    let page = mira.desk.switches(&mut mira.app, "helper", true);
    assert!(page.contains("too long for one page"), "{page}");
    let (mut helper, mut home) = (Reader::default(), FakeHost::new());
    let said = asks(&mut helper, &mut home, &mira, "What should I borrow?");
    assert!(said.contains(NO_BOOKS), "{said}");

    // With half of the books it fits, and the helper answers from it.
    mira.desk.put(SHELF, &long(90, "m").write().unwrap());
    mira.app = Shelves::new(maker(7, MODULE, b"the bytes of the module"));
    let page = mira.desk.presses(&mut mira.app, "open");
    assert!(!page.contains("too long for one page"), "{page}");
    let author = "t".repeat(100);
    let said = asks(&mut helper, &mut home, &mira, &author);
    assert!(
        said.contains("On your friend's shelf: ") && !said.contains(NO_BOOKS),
        "{said}"
    );
}

/// Only the title of a book is needed, and the module gets such a book too.
#[test]
fn a_book_with_only_a_title_leaves_the_links_of_the_others() {
    let mut mira = person(MIRA, include_str!("../../app/samples/mine.json"));
    let mut tomas = person(TOMAS, include_str!("../../app/samples/friend.json"));
    for one in [&mut mira, &mut tomas] {
        one.desk.types(&mut one.app, "add", "Only a Title");
        one.desk.types(&mut one.app, "turn", "Only a Title");
        one.desk.switches(&mut one.app, "compare", true);
    }
    tomas.desk.types(&mut tomas.app, "friend", MIRA);
    mira.desk.presses(&mut mira.app, "wait");
    let page = mira.takes_from(&mut tomas);
    assert!(
        page.contains("A Clock for the Lighthouse: This book is on both shelves."),
        "{page}"
    );
}
