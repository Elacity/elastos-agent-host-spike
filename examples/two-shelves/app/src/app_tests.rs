//! What the app does and does not do, against a stand-in for Home.

use super::*;
use crate::fake::{words, FakeDesk};
use crate::maker::for_tests::maker;

const MODULE_BYTES: &[u8] = b"a module";
const TOMAS: &str = "did:key:z6MkTomasTomasTomasTomas";
const OTHER: &str = "did:key:z6MkOtherOtherOtherOther";

/// Links the first book of each shelf, whatever they are.
fn first_two(_: &[u8]) -> Vec<u8> {
    br#"{"format":"common-threads/out@1","links":[{"mine":"0","theirs":"0","because":["They stand first."]}]}"#.to_vec()
}

fn start() -> (Shelves, FakeDesk) {
    (
        Shelves::new(maker(1, MODULE, MODULE_BYTES)),
        FakeDesk::new(MODULE_BYTES, first_two),
    )
}

/// A person with a shelf of their own, open on the screen.
fn with_shelf() -> (Shelves, FakeDesk) {
    let (mut app, mut desk) = start();
    desk.put(SHELF, include_str!("../samples/mine.json"));
    desk.presses(&mut app, "open");
    (app, desk)
}

fn shelf_of_tomas() -> String {
    let shelf = Shelf::read(include_bytes!("../samples/friend.json")).unwrap();
    Letter::Shelf(shelf.open_books()).write().unwrap()
}

fn letter(from: &str, text: &str) -> Happening {
    Happening::Post(Post::Letter {
        from: from.into(),
        text: text.into(),
    })
}

/// The switch is on, the app waits, and the shelf of Tomas came.
fn with_friend() -> (Shelves, FakeDesk) {
    let (mut app, mut desk) = with_shelf();
    desk.switches(&mut app, "compare", true);
    desk.presses(&mut app, "wait");
    desk.does(&mut app, letter(TOMAS, &shelf_of_tomas()));
    (app, desk)
}

#[test]
fn the_app_starts_without_a_question_and_a_new_shelf_is_off() {
    let (mut app, mut desk) = start();
    let first = words(&app.screen().unwrap());
    assert!(first.contains("Open my shelf") && desk.asked.is_empty());
    let page = desk.presses(&mut app, "open");
    assert!(
        page.contains("[Compare with a friend Toggle(false)]"),
        "{page}"
    );
    assert_eq!(desk.asked, [Right::Read]);
    assert!(!app.on() && !app.wants_post() && desk.files.is_empty());
}

/// Home gives a column 6rem at least, so a phone shows three of them whole.
#[test]
fn a_phone_shows_what_a_friend_can_see_and_every_column() {
    let (app, _) = with_shelf();
    let page = app.screen().unwrap();
    let tables = page.blocks().iter().filter_map(|block| match block {
        Block::Table(table) => Some(table),
        _ => None,
    });
    let tables: Vec<_> = tables.collect();
    assert_eq!(tables.len(), 1);
    let Table(heads, rows) = tables[0];
    assert_eq!(heads.len(), 3);
    assert_eq!(heads[0], "For a friend");
    assert_eq!(
        rows[0],
        [
            "open",
            "“The Salt Road of Ambermouth” by Ines Okafor-Lind, 1931",
            "salt, trade; Ambermouth"
        ]
    );
    let private: Vec<_> = rows.iter().filter(|row| row[0] == "private").collect();
    assert_eq!(private.len(), 1);
    assert!(private[0][1].starts_with("“How to Leave a Job”"));
}

/// The falsifier of the switch: each of the four ways out is tried by itself,
/// past the screen, which does not even offer it.
#[test]
fn while_the_switch_is_off_nothing_leaves_and_nothing_runs() {
    let (mut app, mut desk) = with_friend();
    desk.types(&mut app, "turn", "How to Leave a Job");
    let (runs, before) = (desk.runs.len(), desk.asked.len());
    desk.switches(&mut app, "compare", false);
    let sent = desk.sent.len();
    for happening in [
        Happening::Typed {
            action: "friend".into(),
            text: TOMAS.into(),
        },
        Happening::Pressed("send".into()),
        Happening::Pressed("wait".into()),
        Happening::Switched {
            action: "helper".into(),
            on: true,
        },
        Happening::Typed {
            action: "turn".into(),
            text: "How to Leave a Job".into(),
        },
        letter(TOMAS, &Letter::TakenBack.write().unwrap()),
    ] {
        desk.does(&mut app, happening);
        assert!(!app.wants_post());
    }
    assert_eq!(
        (desk.sent.len(), desk.runs.len(), desk.asked.len()),
        (sent, runs, before)
    );
    assert!(!desk.files.contains_key(PAGE));
    let page = words(&app.screen().unwrap());
    assert!(
        !page.contains("They stand first") && !page.contains("Tides Without a Table"),
        "{page}"
    );
    // What came while it was off changed nothing: the friend's books are still kept.
    assert!(desk.text(FRIEND).unwrap().contains("Tides Without a Table"));
}

#[test]
fn links_are_shown_with_their_reasons_and_their_maker() {
    let (app, desk) = with_friend();
    let page = words(&app.screen().unwrap());
    assert!(
        page.contains(
            "The Salt Road of Ambermouth — A Clock for the Lighthouse: They stand first."
        ),
        "{page}"
    );
    assert!(
        page.contains("a module by Night Ferry Tools (key ends in"),
        "{page}"
    );
    assert_eq!(desk.runs.len(), 1);
    let asked = String::from_utf8(desk.runs[0].clone()).unwrap();
    assert!(
        !asked.contains("How to Leave a Job") && !asked.contains("did:"),
        "{asked}"
    );
}

#[test]
fn a_module_that_its_maker_did_not_sign_never_runs() {
    let (mut app, mut desk) = with_shelf();
    desk.module = b"another module".to_vec();
    desk.switches(&mut app, "compare", true);
    desk.presses(&mut app, "wait");
    let page = desk.does(&mut app, letter(TOMAS, &shelf_of_tomas()));
    assert!(
        page.contains("Night Ferry Tools did not sign this module"),
        "{page}"
    );
    assert!(desk.runs.is_empty());
}

#[test]
fn only_open_books_are_sent_and_the_app_remembers_who_has_them() {
    let (mut app, mut desk) = with_shelf();
    desk.switches(&mut app, "compare", true);
    let page = desk.types(&mut app, "friend", &format!(" {TOMAS} "));
    assert!(
        page.contains("6 books went to your friend's Home."),
        "{page}"
    );
    let (to, text) = &desk.sent[0];
    assert_eq!(to, TOMAS);
    assert!(
        text.contains("Harbour Sums") && !text.contains("How to Leave a Job"),
        "{text}"
    );
    assert!(desk.text(FRIEND).unwrap().contains(r#""has_mine":true"#));
}

#[test]
fn a_message_that_did_not_leave_is_not_remembered_as_sent() {
    let (mut app, mut desk) = with_shelf();
    desk.switches(&mut app, "compare", true);
    desk.ways
        .push_back(Sent::Not("their Home cannot be reached".into()));
    let page = desk.types(&mut app, "friend", TOMAS);
    assert!(
        page.contains("Nothing was sent: their Home cannot be reached"),
        "{page}"
    );
    assert!(desk.text(FRIEND).unwrap().contains(r#""has_mine":false"#));
    // One that may have arrived is remembered.
    desk.ways.push_back(Sent::Unknown("m-7".into()));
    let page = desk.presses(&mut app, "send");
    assert!(page.contains("Nobody knows yet"), "{page}");
    assert!(desk.text(FRIEND).unwrap().contains(r#""has_mine":true"#));
}

const THEY_HAVE: &str = "They have the open books you sent.";
const THEY_MAY: &str = "They may have the open books you sent.";

/// What the screen says of my books at the friend's: only what Home said.
#[test]
fn that_they_have_my_books_is_said_only_when_home_said_so() {
    let (mut app, mut desk) = with_shelf();
    desk.switches(&mut app, "compare", true);
    desk.ways.push_back(Sent::Unknown("m-1".into()));
    let page = desk.types(&mut app, "friend", TOMAS);
    assert!(
        page.contains(THEY_MAY) && !page.contains(THEY_HAVE),
        "{page}"
    );
    let page = desk.types(&mut app, "turn", "The Map That Forgot");
    assert!(
        page.contains("Your friend may have the shelf you sent before"),
        "{page}"
    );
    // A new start of the app knows no more than that.
    let mut again = Shelves::new(maker(1, MODULE, MODULE_BYTES));
    let page = desk.presses(&mut again, "open");
    assert!(
        page.contains(THEY_MAY) && !page.contains(THEY_HAVE),
        "{page}"
    );
    let page = desk.does(&mut app, arrived("m-1"));
    assert!(page.contains(THEY_HAVE), "{page}");
    // What they have is what was sent, also when a book is private since.
    let page = desk.types(&mut app, "turn", "Soup in Nine Winters");
    assert!(
        page.contains(THEY_HAVE) && !page.contains("have your open books"),
        "{page}"
    );
    // One that did not leave changes nothing about it.
    desk.ways.push_back(Sent::Not("they are away".into()));
    assert!(desk.presses(&mut app, "send").contains(THEY_HAVE));
    // Of one that may have left, nobody knows again.
    desk.ways.push_back(Sent::Unknown("m-1b".into()));
    let page = desk.presses(&mut app, "send");
    assert!(
        page.contains(THEY_MAY) && !page.contains(THEY_HAVE),
        "{page}"
    );
    assert!(desk.does(&mut app, arrived("m-1b")).contains(THEY_HAVE));
    // Their app forgets my books when they end it.
    let page = desk.does(&mut app, letter(TOMAS, &Letter::TakenBack.write().unwrap()));
    assert!(
        page.contains(THEY_MAY) && !page.contains(THEY_HAVE),
        "{page}"
    );
    assert!(page.contains("has no shelf here now."), "{page}");
    // The word to forget them is on its way, and the shelf from before arrives.
    desk.ways.push_back(Sent::Unknown("m-2".into()));
    desk.presses(&mut app, "send");
    desk.ways.push_back(Sent::Unknown("m-3".into()));
    desk.presses(&mut app, "part");
    let page = desk.does(&mut app, arrived("m-2"));
    assert!(
        page.contains(THEY_MAY) && !page.contains(THEY_HAVE),
        "{page}"
    );
}

fn arrived(id: &str) -> Happening {
    Happening::Post(Post::Arrived(id.into()))
}

/// Home says of every message that it arrived, also of one that the person was
/// told about when it left.
#[test]
fn news_that_nobody_waits_for_does_not_push_away_an_answer() {
    let (mut app, mut desk) = with_friend();
    let before = desk.presses(&mut app, "send");
    assert!(
        before.contains("6 books went to your friend's Home."),
        "{before}"
    );
    assert_eq!(desk.does(&mut app, arrived("m-1")), before);
    let before = desk.presses(&mut app, "part");
    assert!(
        before.contains("their app was asked to forget yours")
            && before.contains("There is no friend yet."),
        "{before}"
    );
    assert_eq!(desk.does(&mut app, arrived("m-2")), before);
    // For one that nobody knew about it is news.
    desk.ways.push_back(Sent::Unknown("m-3".into()));
    let before = desk.types(&mut app, "friend", TOMAS);
    assert_eq!(desk.does(&mut app, arrived("m-2")), before);
    let page = desk.does(&mut app, arrived("m-3"));
    assert!(
        page.contains("Your shelf arrived at your friend's Home."),
        "{page}"
    );
}

#[test]
fn who_has_my_books_is_remembered_until_the_word_to_forget_them_arrived() {
    let (mut app, mut desk) = with_friend();
    desk.presses(&mut app, "send");
    desk.ways.push_back(Sent::Unknown("m-2".into()));
    let page = desk.presses(&mut app, "part");
    assert!(
        page.contains("Nobody knows yet") && page.contains(THEY_MAY) && !page.contains(THEY_HAVE),
        "{page}"
    );
    let kept = desk.text(FRIEND).unwrap();
    assert!(
        kept.contains(r#""has_mine":true"#) && !kept.contains("Tides Without a Table"),
        "{kept}"
    );
    let page = desk.does(&mut app, arrived("m-2"));
    assert!(
        page.contains("their app was asked to forget yours")
            && page.contains("There is no friend yet."),
        "{page}"
    );
    assert!(!desk.text(FRIEND).unwrap().contains("did:"));
    // A shelf that did not leave meanwhile changes nothing about that.
    let (mut app, mut desk) = with_friend();
    desk.presses(&mut app, "send");
    desk.ways.push_back(Sent::Unknown("m-2".into()));
    desk.presses(&mut app, "part");
    desk.ways.push_back(Sent::Not("they are away".into()));
    desk.presses(&mut app, "send");
    let page = desk.does(&mut app, arrived("m-2"));
    assert!(page.contains("There is no friend yet."), "{page}");
    // Sent again meanwhile: they have it, whatever arrives of before.
    let (mut app, mut desk) = with_friend();
    desk.presses(&mut app, "send");
    desk.ways.push_back(Sent::Unknown("m-2".into()));
    desk.presses(&mut app, "part");
    let before = desk.presses(&mut app, "send");
    assert_eq!(desk.does(&mut app, arrived("m-2")), before);
    assert!(before.contains(THEY_HAVE), "{before}");
}

#[test]
fn a_friend_who_has_nothing_of_mine_is_not_said_to_be_asked() {
    let (mut app, mut desk) = with_friend();
    let page = desk.presses(&mut app, "part");
    assert!(
        page.contains("They have none of yours.") && page.contains("There is no friend yet."),
        "{page}"
    );
    assert!(desk.sent.is_empty() && !desk.asked.contains(&Right::Send));
}

#[test]
fn what_is_not_an_id_and_a_shelf_without_an_open_book_are_not_sent() {
    let (mut app, mut desk) = start();
    desk.presses(&mut app, "open");
    desk.types(&mut app, "add", "Only a Title");
    desk.switches(&mut app, "compare", true);
    assert!(desk
        .types(&mut app, "friend", "Tomas")
        .contains("That is not an ID."));
    assert!(desk
        .types(&mut app, "friend", TOMAS)
        .contains("None of your books is open"));
    assert!(desk.sent.is_empty() && !desk.asked.contains(&Right::Send));
}

#[test]
fn a_message_of_another_app_is_left_with_home() {
    let (mut app, mut desk) = with_shelf();
    desk.switches(&mut app, "compare", true);
    desk.presses(&mut app, "wait");
    assert!(app.wants_post());
    let page = desk.does(&mut app, letter(TOMAS, r#"{"format":"chess/move@1"}"#));
    assert!(page.contains("This app left it alone."), "{page}");
    // To ask for the next message would say that this one is dealt with.
    assert!(!app.wants_post());
    desk.does(&mut app, Happening::Pressed("wait".into()));
    assert!(!app.wants_post());
}

#[test]
fn a_shelf_that_cannot_be_saved_stays_with_home() {
    let (mut app, mut desk) = with_shelf();
    desk.switches(&mut app, "compare", true);
    desk.presses(&mut app, "wait");
    desk.put(
        FRIEND,
        r#"{"format":"two-shelves/friend@1","compare":true}"#,
    );
    let page = desk.does(&mut app, letter(TOMAS, &shelf_of_tomas()));
    assert!(
        page.contains("could not be saved") && !app.wants_post(),
        "{page}"
    );
}

#[test]
fn the_shelf_of_somebody_else_does_not_replace_the_friends() {
    let (mut app, mut desk) = with_friend();
    let page = desk.does(
        &mut app,
        letter(OTHER, &Letter::Shelf(vec![]).write().unwrap()),
    );
    assert!(
        page.contains("whose ID ends in rOther, sent a shelf. It was not kept"),
        "{page}"
    );
    let page = desk.does(&mut app, letter(OTHER, &Letter::TakenBack.write().unwrap()));
    assert!(page.contains("opened 6 books for you"), "{page}");
    assert!(app.wants_post());
}

const PAGE_OFF: &str = r#"{"format":"two-shelves/links@1","on":false}"#;
const PAGE_WITHOUT_BOOKS: &str = r#"{"format":"two-shelves/links@1","on":true}"#;

#[test]
fn a_helper_gets_a_page_only_when_its_person_says_so_and_loses_it_again() {
    let (mut app, mut desk) = with_friend();
    assert!(!desk.files.contains_key(PAGE));
    desk.switches(&mut app, "helper", true);
    let page = desk.text(PAGE).unwrap();
    assert!(
        page.contains("They stand first.") && !page.contains("How to Leave a Job"),
        "{page}"
    );
    assert!(!page.contains("did:"), "{page}");
    // Without a friend's shelf there is no book for it. Comparing is still on, and the page says so.
    desk.does(&mut app, letter(TOMAS, &Letter::TakenBack.write().unwrap()));
    assert_eq!(desk.text(PAGE).unwrap(), PAGE_WITHOUT_BOOKS);
    desk.does(&mut app, letter(TOMAS, &shelf_of_tomas()));
    assert!(desk.text(PAGE).unwrap().contains("They stand first."));
    desk.switches(&mut app, "helper", false);
    assert_eq!(desk.text(PAGE).unwrap(), PAGE_OFF);
    desk.switches(&mut app, "helper", true);
    assert!(desk.text(PAGE).unwrap().contains("They stand first."));
    desk.switches(&mut app, "compare", false);
    assert_eq!(desk.text(PAGE).unwrap(), PAGE_OFF);
}

#[test]
fn when_the_module_fails_the_helper_is_not_told_that_comparing_is_off() {
    let (mut app, mut desk) = with_friend();
    desk.switches(&mut app, "helper", true);
    desk.program = |_| b"broken".to_vec();
    let page = desk.types(&mut app, "turn", "The Map That Forgot");
    assert!(page.contains("There are no links to show"), "{page}");
    assert_eq!(desk.text(PAGE).unwrap(), PAGE_WITHOUT_BOOKS);
}

/// The app ended after the shelf was saved and before the page was.
#[test]
fn a_page_with_a_book_that_is_private_by_now_is_written_again_when_the_shelf_is_opened() {
    let (mut app, mut desk) = with_friend();
    desk.switches(&mut app, "helper", true);
    let before = desk.text(PAGE).unwrap();
    assert!(before.contains("Harbour Sums"), "{before}");
    desk.types(&mut app, "turn", "Harbour Sums for Patient People");
    let after = desk.text(PAGE).unwrap();
    assert!(
        after.contains("They stand first.") && !after.contains("Harbour Sums"),
        "{after}"
    );
    let open = |desk: &mut FakeDesk| {
        desk.held.clear();
        desk.asked.clear();
        desk.presses(&mut Shelves::new(maker(1, MODULE, MODULE_BYTES)), "open")
    };
    desk.put(PAGE, &before);
    let page = open(&mut desk);
    assert!(page.contains("Your shelf is open."), "{page}");
    assert_eq!(desk.text(PAGE).unwrap(), after);
    assert_eq!(desk.asked, [Right::Read, Right::Write]);
    // A page that is right already is no reason to ask for the right to write.
    open(&mut desk);
    assert_eq!(desk.asked, [Right::Read]);
    // With a no in Inbox the page stays, and the person is told.
    desk.put(PAGE, &before);
    desk.refuses.insert(Right::Write);
    let page = open(&mut desk);
    assert!(
        page.contains("The page for a helper still says what it said before."),
        "{page}"
    );
}

/// The app ended after the switch was saved and before the page was.
#[test]
fn a_page_that_stayed_behind_is_emptied_when_the_shelf_is_opened() {
    let (mut app, mut desk) = with_friend();
    desk.switches(&mut app, "helper", true);
    let kept = desk
        .text(FRIEND)
        .unwrap()
        .replace(r#""compare":true"#, r#""compare":false"#);
    desk.put(FRIEND, &kept);
    let mut again = Shelves::new(maker(1, MODULE, MODULE_BYTES));
    desk.presses(&mut again, "open");
    assert_eq!(desk.text(PAGE).unwrap(), PAGE_OFF);
}

#[test]
fn ending_with_a_friend_removes_their_books_and_asks_for_yours_back() {
    let (mut app, mut desk) = with_friend();
    desk.presses(&mut app, "send");
    desk.ways
        .push_back(Sent::Not("their Home cannot be reached".into()));
    let page = desk.presses(&mut app, "part");
    assert!(page.contains("Their Home may still have yours"), "{page}");
    let kept = desk.text(FRIEND).unwrap();
    assert!(
        !kept.contains("Tides Without a Table") && kept.contains(r#""has_mine":true"#),
        "{kept}"
    );
    let page = desk.presses(&mut app, "part");
    assert!(page.contains("There is no friend yet."), "{page}");
    assert_eq!(
        desk.sent.last().unwrap().1,
        Letter::TakenBack.write().unwrap()
    );
    assert!(!desk.text(FRIEND).unwrap().contains("did:"));
}

/// The file with the name of the helper's page is somebody else's, so Home does
/// not let the app write over it.
#[test]
fn a_friend_is_asked_to_forget_also_when_the_helpers_page_cannot_be_saved() {
    for has_mine in [true, false] {
        let (mut app, mut desk) = with_friend();
        if has_mine {
            desk.presses(&mut app, "send");
        }
        desk.put(PAGE, "my own notes");
        let page = desk.switches(&mut app, "helper", true);
        assert!(page.contains("still says what it said before"), "{page}");
        let page = desk.presses(&mut app, "part");
        assert!(
            page.contains("Your friend's books are gone from here")
                && page.contains("The page for a helper still says what it said before.")
                && page.contains("There is no friend yet."),
            "{page}"
        );
        let back = Letter::TakenBack.write().unwrap();
        assert_eq!(
            desk.sent.last().is_some_and(|(_, text)| *text == back),
            has_mine
        );
        assert_eq!(desk.text(PAGE).unwrap(), "my own notes");
    }
}

/// Home gave no friend file at the start, and there is one after all.
#[test]
fn a_switch_that_cannot_be_saved_says_how_to_go_on() {
    let (mut app, mut desk) = with_shelf();
    let kept = r#"{"format":"two-shelves/friend@1","compare":true}"#;
    desk.put(FRIEND, kept);
    let page = desk.switches(&mut app, "compare", true);
    assert!(
        page.contains("Close this app and open it again") && !app.on(),
        "{page}"
    );
    assert_eq!(desk.text(FRIEND).unwrap(), kept);
}

#[test]
fn a_file_that_is_no_shelf_is_never_written_over() {
    let (mut app, mut desk) = start();
    desk.put(SHELF, "my own notes");
    let page = desk.presses(&mut app, "open");
    assert!(
        page.contains("was not opened") && page.contains("Open my shelf"),
        "{page}"
    );
    assert_eq!(desk.text(SHELF).unwrap(), "my own notes");
}

#[test]
fn a_shelf_that_changed_elsewhere_is_not_lost() {
    let (mut app, mut desk) = with_shelf();
    let newer = r#"{"format":"two-shelves/shelf@1","books":[{"title":"Added Elsewhere"}]}"#;
    desk.put(SHELF, newer);
    let page = desk.types(&mut app, "add", "Mine");
    assert!(
        page.contains("Nothing was changed. Close this app and open it again")
            && page.contains("7 books, 6 open."),
        "{page}"
    );
    assert_eq!(desk.text(SHELF).unwrap(), newer);
    // The same for a file that Home did not give at the start.
    let (mut app, mut desk) = start();
    desk.presses(&mut app, "open");
    desk.put(SHELF, newer);
    assert!(desk
        .types(&mut app, "add", "Mine")
        .contains("Nothing was changed."));
    assert_eq!(desk.text(SHELF).unwrap(), newer);
}

#[test]
fn a_no_in_inbox_changes_nothing() {
    let (mut app, mut desk) = start();
    desk.refuses.insert(Right::Read);
    let page = desk.presses(&mut app, "open");
    assert!(
        page.contains("you said no in Inbox") && page.contains("Open my shelf"),
        "{page}"
    );
    let (mut app, mut desk) = with_shelf();
    desk.refuses.insert(Right::Write);
    let page = desk.switches(&mut app, "compare", true);
    assert!(page.contains("you said no in Inbox") && !app.on(), "{page}");
}

#[test]
fn the_invented_shelves_need_no_right_and_have_the_same_switch() {
    let (mut app, mut desk) = start();
    let page = desk.presses(&mut app, "invented");
    assert!(
        page.contains("These shelves are invented") && !app.on(),
        "{page}"
    );
    assert!(
        !page.contains("They stand first") && desk.runs.is_empty(),
        "{page}"
    );
    let page = desk.switches(&mut app, "compare", true);
    assert!(page.contains("They stand first"), "{page}");
    assert!(!app.wants_post());
    desk.presses(&mut app, "back");
    assert!(desk.asked.is_empty() && desk.files.is_empty() && desk.sent.is_empty());
}

/// As many and as long books as fit. Home refuses a screen that is too large,
/// and that would end the app.
#[test]
fn the_fullest_shelf_still_fits_on_a_screen() {
    fn all_links(_: &[u8]) -> Vec<u8> {
        let because = vec!["w".repeat(900); 6];
        let links = (0..24).map(|n| serde_json::json!({"mine": n.to_string(), "theirs": n.to_string(), "because": because}));
        let links: Vec<_> = links.collect();
        serde_json::json!({"format": "common-threads/out@1", "links": links})
            .to_string()
            .into_bytes()
    }
    let long = |n: usize| OpenBook {
        title: format!("{n:03}{}", "é".repeat(78)),
        author: "ü".repeat(50),
        subjects: vec!["s".repeat(40); 6],
        place: Some("p".repeat(60)),
        year: Some(-3000),
        mentions: Vec::new(),
    };
    let books: Vec<_> = (0..40).map(long).collect();
    let mut shelf = Shelf::default();
    shelf
        .books
        .extend(books.iter().map(|about| crate::shelf::Book {
            about: about.clone(),
            open: true,
        }));
    let (mut app, mut desk) = start();
    desk.program = all_links;
    desk.put(SHELF, &shelf.write().unwrap());
    desk.presses(&mut app, "open");
    desk.switches(&mut app, "compare", true);
    desk.types(&mut app, "friend", TOMAS);
    let page = desk.does(
        &mut app,
        letter(TOMAS, &Letter::Shelf(books).write().unwrap()),
    );
    assert!(page.contains("And 16 weaker ones."), "{page}");
    // More than a helper can read: it gets none of it, and the screen says so.
    let page = desk.switches(&mut app, "helper", true);
    assert!(page.contains("too long for one page"), "{page}");
    assert_eq!(desk.text(PAGE).unwrap(), PAGE_WITHOUT_BOOKS);
    for _ in 0..4 {
        desk.presses(&mut app, "more");
    }
}

/// Words that a person must never have to read.
#[test]
fn no_screen_names_what_lies_beneath() {
    let (mut app, mut desk) = with_friend();
    let mut seen = vec![words(&app.screen().unwrap())];
    seen.push(desk.presses(&mut app, "send"));
    seen.push(desk.switches(&mut app, "helper", true));
    seen.push(desk.presses(&mut app, "part"));
    seen.push(desk.switches(&mut app, "compare", false));
    seen.extend(desk.shown.iter().map(words));
    for page in seen {
        let small = page.to_lowercase();
        for word in ["internet", "network", "carrier", "did:"] {
            assert!(!small.contains(word), "{word}: {page}");
        }
        assert!(!page.contains("DID"), "{page}");
    }
}

#[test]
fn ending_the_run_releases_other_post_even_with_comparing_off() {
    for turn_off in [false, true] {
        let (mut app, mut desk) = with_shelf();
        let end = Happening::Pressed("release".into());
        assert!(!app.ends_run(&end));
        desk.switches(&mut app, "compare", true);
        desk.presses(&mut app, "wait");
        if turn_off {
            desk.switches(&mut app, "compare", false);
        }
        let page = desk.does(&mut app, letter(TOMAS, "A postcard"));
        assert!(
            page.contains("[End Two Shelves and release the message]"),
            "{page}"
        );
        assert!(!app.wants_post());
        assert!(!app.ends_run(&Happening::Pressed("wait".into())));
        assert!(app.ends_run(&end));
    }
}
