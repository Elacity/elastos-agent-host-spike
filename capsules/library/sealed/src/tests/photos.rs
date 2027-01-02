//! Photos by time, files that are added, and a file for one person.

use elastos_capsule_os::v3::words::Picture;

use super::*;

fn pictures(name: &str) -> String {
    format!("{ROOT}/Pictures/{name}")
}

/// Two photos in Pictures and one in Documents. The last one is the newest.
fn some_photos() -> Fake {
    let mut home = some_files();
    home.file(&pictures("old.jpg"), "image/jpeg", b"old");
    home.file(&pictures("new.jpg"), "image/jpeg", b"new");
    home
}

fn dialog_picture(stage: &Stage) -> Option<Picture> {
    match stage.body(0, "d-picture") {
        Some(Body::Image(image)) => Some(image.source.clone()),
        _ => None,
    }
}

fn drawn(stage: &mut Stage) -> usize {
    stage.names();
    let rows = &stage.home.rows[&(0, "files".into())].1;
    rows.values().filter(|row| row.picture.is_some()).count()
}

#[test]
fn photos_stand_together_the_newest_first_wherever_they_lie() {
    let mut stage = Stage::of(some_photos());
    stage.go("Photos");
    assert_eq!(stage.names(), "new.jpg old.jpg sea.png");
    assert_eq!(stage.home.titles[&0], "Photos");
    let rows = stage.rows(0, "files");
    assert_eq!(rows[0].1[1], "21 September 2026");
    let rows = &stage.home.rows[&(0, "files".into())].1;
    let mark = stage.home.tree[&pictures("new.jpg")].revision;
    let small = Picture::Home(format!("photo:{mark};{}", pictures("new.jpg")));
    assert_eq!(rows[&0].picture, Some(small));
    let Some(Body::Rows(list)) = stage.body(0, "files") else {
        panic!()
    };
    assert_eq!(list.look, RowsLook::Tiles);
    // Nothing of a folder is offered in a place that is none.
    for id in ["new", "view"] {
        assert!(stage.body(0, id).is_none(), "{id}");
    }
    let more = stage.items("more-menu");
    assert!(!more.contains(&"m-properties".into()) && !more.contains(&"m-paste".into()));
    // The person's own order and look of folders is there again.
    stage.go("Documents");
    let names = "Album Letters backup.zip notes.md report.pdf sea.png shortcut";
    assert_eq!(stage.names(), names);
}

#[test]
fn a_photo_opens_large_with_the_ones_beside_it_and_goes_to_trash() {
    let mut stage = Stage::of(some_photos());
    stage.go("Photos");
    stage.open("old.jpg");
    let marks = stage.home.tree.clone();
    let large = |name: String| {
        let mark = marks[&name].revision;
        Some(Picture::Home(format!("photo-large:{mark};{name}")))
    };
    assert_eq!(dialog_picture(&stage), large(pictures("old.jpg")));
    assert!(stage.home.asked("open").is_empty(), "Home draws it itself");
    stage.press("d-after");
    assert_eq!(dialog_picture(&stage), large(docs("sea.png")));
    assert!(matches!(stage.body(0, "d-after"), Some(Body::Button(after)) if !after.enabled));
    stage.press("d-before");
    stage.press("d-trash");
    assert_eq!(
        dialog_picture(&stage),
        large(docs("sea.png")),
        "the next one follows"
    );
    assert!(!stage.home.has(&pictures("old.jpg")));
    stage.close_dialog();
    assert_eq!(stage.names(), "new.jpg sea.png");
}

#[test]
fn a_waiting_photo_reached_with_older_cannot_trash_a_replacement() {
    let mut home = some_photos();
    home.pictures_made = Some(1);
    let mut stage = Stage::of(home);
    stage.go("Photos");
    stage.open("new.jpg");
    assert!(stage.body(0, "d-trash").is_some());
    stage.press("d-after");
    let old = pictures("old.jpg");
    assert_eq!(
        dialog_picture(&stage),
        Some(Picture::Home(format!("photo-large:{old}")))
    );
    stage.home.file(&old, "image/jpeg", b"newer");
    assert!(stage.body(0, "d-trash").is_none());
    // Even a press left over from the previous picture has no authority.
    stage.event(0, None, Happening::Pressed("d-trash".into()));
    assert!(stage.home.asked("trash").is_empty());
    assert_eq!(stage.home.tree[&old].bytes, b"newer");
}

#[test]
fn trash_from_an_old_photo_preview_leaves_the_newer_photo() {
    let mut stage = Stage::of(some_photos());
    stage.go("Photos");
    stage.open("old.jpg");
    stage
        .home
        .file(&pictures("old.jpg"), "image/jpeg", b"newer");
    stage.press("d-trash");
    assert_eq!(stage.home.tree[&pictures("old.jpg")].bytes, b"newer");
    assert!(!stage.home.has(&format!("{ROOT}/.Trash/old.jpg")));
}

#[test]
fn a_photo_is_turned_and_nobody_sees_the_old_picture() {
    let mut stage = Stage::of(some_photos());
    stage.go("Photos");
    stage.open("old.jpg");
    let (before, all) = (dialog_picture(&stage), drawn(&mut stage));
    stage.press("d-turn");
    assert_eq!(stage.home.asked("turn-photo")[0]["quarters"], 1);
    let after = dialog_picture(&stage);
    assert!(
        after.is_some() && after != before,
        "another state is another name"
    );
    assert_eq!(drawn(&mut stage), all);
    // One that Home cannot turn says why, and stays as it is.
    let why = "This photo has no room for the note";
    let refused = elastos_capsule_os::v3::Refused::invalid(why);
    stage.home.refuses.push(("turn-photo", refused, 1));
    stage.press("d-turn");
    assert!(stage.bad() && stage.said().starts_with(why));
    assert_eq!(dialog_picture(&stage), after);
}

#[test]
fn what_is_added_to_photos_goes_to_pictures() {
    let mut stage = Stage::of(some_photos());
    stage.go("Photos");
    let Some(Body::FileButton(add)) = stage.body(0, "upload") else {
        panic!()
    };
    assert_eq!(add.label, "Add photos");
    for kind in ["image/jpeg", ".jpg"] {
        assert!(add.accepts.contains(&kind.to_string()), "{kind}");
    }
    stage.upload(&[("trip.jpg", b"trip")]);
    assert_eq!(stage.said(), "Uploaded \"trip.jpg\".");
    assert!(stage.home.has(&pictures("trip.jpg")));
    stage.go("Documents");
    let Some(Body::FileButton(add)) = stage.body(0, "upload") else {
        panic!()
    };
    assert_eq!((add.label.as_str(), add.accepts.len()), ("Add", 0));
}

/// A phone gives JPEG where HEIC is not named, and that every Home can draw.
#[test]
fn an_iphones_own_photos_are_asked_for_only_where_home_can_draw_them() {
    let named = |stage: &Stage| match stage.body(0, "upload") {
        Some(Body::FileButton(add)) => ["image/heic", "image/heif", ".heic", ".heif"]
            .into_iter()
            .filter(|kind| add.accepts.contains(&kind.to_string()))
            .count(),
        _ => panic!(),
    };
    for draws in [false, true] {
        let mut home = some_photos();
        home.draws_heic = draws;
        let mut stage = Stage::of(home);
        stage.go("Photos");
        assert_eq!(named(&stage), if draws { 4 } else { 0 });
        // Home may learn it later. Its news say so.
        stage.home.draws_heic = !draws;
        stage.home.photo_news();
        stage.settle();
        assert_eq!(named(&stage), if draws { 0 } else { 4 });
    }
}

#[test]
fn a_photo_search_waits_for_the_photos_before_saying_nothing_matched() {
    let mut home = some_photos();
    home.still_looks = true;
    let mut stage = Stage::of(home);
    stage.go("Photos");
    stage.press("find");
    stage.search("sea");
    let Some(Body::Rows(rows)) = stage.body(0, "files") else {
        panic!()
    };
    assert_eq!(rows.empty, "Home looks for your photos…");
    stage.home.still_looks = false;
    stage.home.photo_news();
    stage.settle();
    assert_eq!(stage.names(), "sea.png");
    stage.search("missing");
    let Some(Body::Rows(rows)) = stage.body(0, "files") else {
        panic!()
    };
    assert_eq!(rows.empty, "No matching items. Try another search.");
}

#[test]
fn none_yet_is_not_none_while_home_still_looks() {
    let mut home = some_photos();
    home.still_looks = true;
    let mut stage = Stage::of(home);
    stage.go("Photos");
    let empty = |stage: &Stage| match stage.body(0, "files") {
        Some(Body::Rows(rows)) => rows.empty.clone(),
        _ => panic!(),
    };
    assert_eq!(empty(&stage), "Home looks for your photos…");
    stage.home.still_looks = false;
    stage.home.pictures_made = Some(1);
    stage.home.photo_news();
    stage.settle();
    assert_eq!(stage.names(), "new.jpg old.jpg sea.png");
    assert_eq!(drawn(&mut stage), 1);
    // Later the other pictures are there. Only the photos without one are asked for.
    stage.home.pictures_made = None;
    let before = stage.home.asked("photos").len();
    stage.home.photo_news();
    stage.settle();
    assert_eq!(drawn(&mut stage), 3);
    let asked = stage.home.asked("photos");
    assert_eq!(
        (asked.len() - before, &asked[before]["from"]),
        (1, &json!(1))
    );

    let mut stage = Stage::of(Fake::new());
    stage.go("Photos");
    assert!(empty(&stage).starts_with("No photos yet."));
}

/// More photos than one answer holds. A part that still waits has news again,
/// and Home makes first what it was asked for last, so nothing behind it is
/// asked for yet. In the end every photo has its picture.
#[test]
fn every_photo_gets_its_picture_in_a_library_of_many_answers() {
    let mut home = some_files();
    for number in 0..1_200 {
        home.file(&pictures(&format!("{number}.jpg")), "image/jpeg", b"photo");
    }
    home.pictures_made = Some(0);
    let mut stage = Stage::of(home);
    stage.go("Photos");
    assert_eq!(drawn(&mut stage), 0);
    let all = stage.names_in(0).len();
    for (made, parts) in [(Some(100), vec![0]), (None, vec![100, 600, 1_100])] {
        let before = stage.home.asked("photos").len();
        stage.home.pictures_made = made;
        stage.home.photo_news();
        stage.settle();
        assert_eq!(drawn(&mut stage), made.unwrap_or(all));
        let asked = &stage.home.asked("photos")[before..];
        let asked: Vec<_> = asked.iter().map(|asked| asked["from"].clone()).collect();
        assert_eq!(json!(asked), json!(parts));
    }
}

#[test]
fn nobody_waits_for_photos_in_a_window_that_shows_something_else() {
    let mut stage = Stage::of(some_photos());
    stage.go("Photos");
    stage.go("Documents");
    let (asked, folders) = (stage.home.asked("photos").len(), stage.names());
    stage.home.photo_news();
    stage.settle();
    assert!(stage.home.waits_for_photos.is_none());
    assert_eq!(stage.home.asked("photos").len(), asked);
    assert_eq!(stage.names(), folders);
    // A window that is hidden looks again when somebody looks at it.
    stage.go("Photos");
    stage.hide();
    stage
        .home
        .file(&pictures("later.jpg"), "image/jpeg", b"later");
    stage.home.photo_news();
    stage.settle();
    stage.look();
    assert!(stage.names().starts_with("later.jpg"));
}

#[test]
fn a_closed_window_gives_back_its_wait_for_photos() {
    let photos = || json!({"uri": crate::object::PHOTOS});
    let mut stage = Stage::of(some_photos());
    stage.started(photos());
    assert_eq!(stage.home.running.len(), 1);
    stage.event(1, None, Happening::WindowClosed);
    assert!(stage.home.running.is_empty() && stage.app.0.jobs.is_empty());
    // The news came just before the window closed.
    stage.started(photos());
    stage.home.photo_news();
    stage.event(2, None, Happening::WindowClosed);
    assert!(stage.home.tasks.is_empty() && stage.app.0.jobs.is_empty());
    // Home had the news, and the window closed before Library heard of it.
    stage.started(photos());
    stage.home.event(3, None, Happening::WindowClosed);
    stage.home.photo_news();
    stage.settle();
    assert!(stage.home.tasks.is_empty() && stage.app.0.jobs.is_empty());
}

#[test]
fn news_of_photos_that_nobody_looks_at_is_given_back() {
    let mut stage = Stage::of(some_photos());
    stage.go("Photos");
    stage.go("Documents");
    stage.home.photo_news();
    stage.settle();
    assert!(stage.home.tasks.is_empty() && stage.app.0.jobs.is_empty());
}

#[test]
fn an_older_home_has_no_photos_and_says_so() {
    let mut home = some_photos();
    home.lacks.extend(["photo-months", "photos", "share-with"]);
    let mut stage = Stage::of(home);
    stage.go("Photos");
    assert!(stage
        .words()
        .contains("This Home cannot show photos by time yet."));
    let places = stage.rows(0, "places");
    assert!(places.iter().all(|(_, cells)| cells[0] != "Photos"));
    stage.go("Documents");
    stage.act(&["notes.md"], "i-one");
    assert_eq!(stage.said(), "This Home cannot do that yet.");
    assert!(!stage.items("item-menu").contains(&"i-one".into()));
}

#[test]
fn one_file_goes_to_one_person_by_homes_own_sheet() {
    let mut stage = Stage::of(some_photos());
    stage.act(&["notes.md"], "i-one");
    assert_eq!(stage.home.sheets, [docs("notes.md")]);
    let words = stage.menu(0, "item-menu");
    let one = words.iter().find(|item| item.id == "i-one").unwrap();
    assert_eq!(one.label, "Share with one person");
    stage.choose(&["notes.md", "report.pdf"]);
    assert!(!stage.items("item-menu").contains(&"i-one".into()));
    stage.choose(&[]);
    stage.act_on_row("Album", "i-one");
    assert_eq!(stage.said(), "Only a file can be shared with one person.");
    stage.go("Photos");
    stage.act(&["new.jpg"], "i-one");
    assert_eq!(stage.home.sheets.last(), Some(&pictures("new.jpg")));
}

#[test]
fn a_photo_removed_in_another_window_leaves_the_large_view_too() {
    let mut stage = Stage::of(some_photos());
    stage.go("Photos");
    stage.open("old.jpg");
    stage.home.tree.remove(&pictures("old.jpg"));
    stage.home.photo_news();
    stage.settle();
    assert_eq!(stage.names(), "new.jpg sea.png");
    assert!(dialog_picture(&stage).is_none());
    assert!(stage.said().contains("old.jpg"));
}
