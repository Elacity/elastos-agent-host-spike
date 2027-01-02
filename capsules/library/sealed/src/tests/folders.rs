//! Places, folders, lists and names.

use elastos_capsule_os::v3::Refused;

use super::*;

#[test]
fn library_asks_once_and_then_shows_documents() {
    let mut stage = Stage::of(some_files());
    assert_eq!(stage.home.titles[&0], "Documents");
    assert_eq!(
        stage.names(),
        "Album Letters backup.zip notes.md report.pdf sea.png shortcut"
    );
    let places: Vec<_> = stage
        .rows(0, "places")
        .into_iter()
        .map(|(_, cells)| cells[0].clone())
        .collect();
    assert_eq!(
        places,
        [
            "Home",
            "Photos",
            "Desktop",
            "Documents",
            "Pictures",
            "Downloads",
            "Spaces",
            "Trash"
        ]
    );
    assert!(stage.words().contains("7 items"));
    let rows = stage.rows(0, "files");
    assert_eq!(rows[4].1, ["report.pdf", "", "3.0 KB", "PDF"]);
    assert_eq!(rows[0].1[2..], ["", "Folder"]);
}

#[test]
fn a_no_of_the_person_shows_why_nothing_is_there_and_a_way_to_ask_again() {
    let mut home = some_files();
    home.allows.clear();
    let mut stage = Stage::of(home);
    assert!(stage
        .words()
        .contains("Library may not look at your files."));
    assert!(stage.home.calls.is_empty());
    stage.home.allows = vec!["read"];
    stage.press("again");
    assert!(stage.names().contains("notes.md"));
    assert!(stage.body(0, "upload").is_none() && stage.body(0, "new").is_none());
    stage.choose(&["notes.md"]);
    let items = stage.items("item-menu");
    assert_eq!(items, ["i-open", "i-download", "i-properties"]);
    stage.drop_on(&["notes.md"], "files", "Album");
    assert_eq!(
        stage.said(),
        "You allowed Library to look at your files, not to change them."
    );
    assert!(stage.home.has(&docs("notes.md")));
}

#[test]
fn folders_open_and_the_ways_back_ahead_and_up_lead_through_them() {
    let mut stage = Stage::of(some_files());
    stage.open("Letters");
    assert_eq!(
        (stage.names().as_str(), stage.home.titles[&0].as_str()),
        ("one.txt", "Letters")
    );
    stage.press("back");
    assert_eq!(stage.home.titles[&0], "Documents");
    stage.press("forward");
    assert_eq!(stage.home.titles[&0], "Letters");
    stage.press("up");
    assert_eq!(stage.home.titles[&0], "Documents");
    stage.open("Letters");
    stage.press("way-0");
    assert_eq!(stage.home.titles[&0], "Documents");
    stage.go("Pictures");
    assert_eq!(stage.names(), "");
    let Some(Body::Rows(rows)) = stage.body(0, "files") else {
        panic!()
    };
    assert_eq!(
        rows.empty,
        "Bring in your photos and files: drag them here, or press Add. They stay in your Home."
    );
    assert!(matches!(stage.body(0, "up"), Some(Body::Button(up)) if !up.enabled));
}

#[test]
fn a_way_back_shows_at_once_and_then_what_changed() {
    let mut stage = Stage::of(some_files());
    stage.open("Letters");
    stage.home.file(&docs("new.txt"), "text/plain", b"");
    stage
        .home
        .refuses
        .push(("list", Refused::unavailable("one moment"), 1));
    stage.press("back");
    // The first answer came from what Library kept, the second from Home.
    assert!(stage.names().contains("new.txt"));
    assert_eq!(stage.home.rested, 5_000);
}

#[test]
fn a_long_way_keeps_its_ends_and_puts_the_rest_into_a_menu() {
    let mut home = Fake::new();
    let mut at = docs("a");
    home.folder(&at);
    for part in ["b", "c", "d", "e", "f"] {
        at = format!("{at}/{part}");
        home.folder(&at);
    }
    let mut stage = Stage::with(home, json!({ "uri": at }));
    assert_eq!(stage.home.titles[&0], "f");
    let ways: Vec<_> = stage
        .elements()
        .iter()
        .filter(|it| it.id.starts_with("way-"))
        .map(|it| it.id.clone())
        .collect();
    assert_eq!(ways, ["way-0", "way-more", "way-5", "way-6", "way-menu"]);
    assert_eq!(stage.items("way-menu"), ["go-1", "go-2", "go-3", "go-4"]);
    stage.press("go-2");
    assert_eq!(stage.home.titles[&0], "b");
}

#[test]
fn ten_thousand_files_come_in_parts_and_all_can_be_chosen() {
    let mut home = Fake::new();
    for number in 0..10_000 {
        home.file(
            &format!("{ROOT}/Pictures/photo {number:05}.png"),
            "image/png",
            b"\x89PNG",
        );
    }
    let mut stage = Stage::with(home, json!({"uri": format!("{ROOT}/Pictures")}));
    assert_eq!(
        stage
            .home
            .asked("list")
            .iter()
            .filter(|call| call["max"] == 500)
            .count(),
        20
    );
    let names = stage.names_in(0);
    assert_eq!(
        (names.len(), names[9_999].as_str()),
        (10_000, "photo 09999.png")
    );
    stage.press("find");
    stage.search("0999");
    assert_eq!(stage.names_in(0).len(), 11);
    stage.press("find");
    stage.press("m-all");
    assert_eq!(stage.chosen(), 999, "a screen names at most so many");
    assert!(stage.words().contains("10000 selected"));
    // Every chosen row says that it is chosen, also those the screen cannot name.
    let selected = |stage: &mut Stage| {
        stage.rows(0, "files");
        let (_, rows) = &stage.home.rows[&(0, "files".into())];
        let says = |row: &elastos_capsule_os::v3::Row| {
            row.badges.iter().any(|badge| badge.label == "Selected")
        };
        rows.values().filter(|row| says(row)).count()
    };
    let named = |stage: &Stage| match stage.body(0, "files") {
        Some(Body::Rows(rows)) => rows.chosen.clone(),
        _ => Vec::new(),
    };
    assert_eq!(stage.chosen() + selected(&mut stage), 10_000);
    // One row more or less is that row, and the other thousands stay chosen.
    let (mut told, far) = (named(&stage), stage.row("files", "photo 07777.png"));
    told.push(far.clone());
    stage.event(0, None, Happening::RowsChosen("files".into(), told));
    assert!(stage.words().contains("9999 selected"));
    let mut told = named(&stage);
    told.remove(3);
    stage.event(0, None, Happening::RowsChosen("files".into(), told));
    assert!(stage.words().contains("9998 selected"));
    let mut told = named(&stage);
    told.push(far.clone());
    stage.event(0, None, Happening::RowsChosen("files".into(), told));
    assert!(stage.words().contains("9999 selected"));
    // A press on one row chooses that one alone.
    stage.event(0, None, Happening::RowsChosen("files".into(), vec![far]));
    assert_eq!((stage.chosen(), selected(&mut stage)), (1, 0));
    // Home's own key for all reaches the rows that it holds. The rest is one press.
    assert!(stage.body(0, "all").is_none());
    let some = stage.rows(0, "files").into_iter().take(1_000);
    let some = some.map(|(row, _)| row).collect();
    stage.event(0, None, Happening::RowsChosen("files".into(), some));
    assert!(stage.words().contains("1000 selected"));
    stage.press("all");
    assert!(stage.words().contains("10000 selected"));
    stage.press("i-trash");
    assert_eq!(stage.said(), "Moved 10000 items to Trash.");
    assert_eq!(
        stage.home.asked("trash").len(),
        10,
        "a thousand in each call"
    );
    assert_eq!(stage.names(), "");
    stage.go("Trash");
    assert_eq!(stage.names_in(0).len(), 10_000);
}

#[test]
fn long_names_come_in_smaller_parts() {
    let mut home = Fake::new();
    for number in 0..900 {
        home.file(
            &docs(&format!("{number:03}{}", "日".repeat(80))),
            "text/plain",
            b"",
        );
    }
    home.fits = Some(130);
    let mut stage = Stage::of(home);
    assert_eq!(stage.names_in(0).len(), 900);
}

#[test]
fn sorting_the_view_and_hidden_files_change_the_list_and_not_the_choice() {
    let mut home = some_files();
    home.file(&docs(".profile"), "text/plain", b"");
    let mut stage = Stage::of(home);
    stage.choose(&["notes.md"]);
    stage.event(
        0,
        None,
        Happening::Sorted("files".into(), "size".into(), true),
    );
    assert_eq!(
        stage.names(),
        "Letters Album report.pdf notes.md sea.png backup.zip shortcut"
    );
    assert_eq!(stage.chosen(), 1);
    stage.press("s-name");
    stage.press("s-up");
    stage.press("m-hidden");
    assert!(stage.names().contains(".profile"));
    stage.press("v-icons");
    let rows = stage.rows(0, "files");
    assert_eq!(
        rows.iter()
            .find(|(_, cells)| cells[0] == "report.pdf")
            .unwrap()
            .1[1],
        "3.0 KB"
    );
    stage.press("view");
    assert_eq!(stage.rows(0, "files")[0].1.len(), 4);
}

#[test]
fn what_a_search_hides_is_no_longer_chosen() {
    let mut stage = Stage::of(some_files());
    stage.choose(&["notes.md", "sea.png"]);
    stage.press("find");
    assert_eq!(
        stage.home.focused.last().map(String::as_str),
        Some("search")
    );
    stage.search("sea");
    assert_eq!((stage.names().as_str(), stage.chosen()), ("sea.png", 1));
    stage.search("nothing like it");
    let Some(Body::Rows(rows)) = stage.body(0, "files") else {
        panic!()
    };
    assert_eq!(rows.empty, "No matching items. Try another search.");
    stage.press("find");
    assert_eq!(stage.names_in(0).len(), 7);
}

#[test]
fn a_full_folder_reports_matches_that_do_not_fit() {
    use crate::folder::MOST_SHOWN;
    use crate::object::Object;

    let mut home = Fake::new();
    for n in 0..20 {
        home.file(
            &format!("{ROOT}/Pictures/match-{n}.txt"),
            "text/plain",
            b"x",
        );
    }
    let mut stage = Stage::of(home);
    stage.press("find");
    // Fill the open folder directly. Home still answers the real search.
    let window = stage.app.0.windows.get_mut(&0).unwrap();
    let sample = Object::read(&json!({"id": docs("local")})).unwrap();
    let local = (0..MOST_SHOWN).map(|n| {
        let mut object = sample.clone();
        object.id = docs(&n.to_string()).into();
        object
    });
    window.folder.add(local.collect());
    window.more_than_shown = Some(MOST_SHOWN + 1);
    stage.search("match");
    let words = stage.words();
    assert!(words.contains("Found 20 across Library"), "{words}");
    assert!(words.contains("Showing 0/20."), "{words}");
    assert!(words.contains("This folder has 100001"), "{words}");
    let Some(Body::Rows(rows)) = stage.body(0, "files") else {
        panic!()
    };
    assert_eq!(rows.empty, "Nothing to show.");
}

#[test]
fn a_search_of_more_than_fifty_says_that_more_were_found() {
    let mut home = Fake::new();
    for n in 0..51 {
        home.file(
            &format!("{ROOT}/Pictures/match-{n:02}.txt"),
            "text/plain",
            b"x",
        );
    }
    let mut stage = Stage::of(home);
    stage.press("find");
    stage.search("match");
    let names = stage.names();
    let count = match stage.body(0, "count") {
        Some(Body::Text(text)) => text
            .spans
            .iter()
            .map(|s| s.text.clone())
            .collect::<String>(),
        _ => String::new(),
    };
    let shown = names.split_whitespace().count();
    assert!(
        shown == 51 || count.contains("51") || count.contains("first"),
        "all 51 are reachable or the partial result is named: shown={shown} count={count} names={names}"
    );
}

#[test]
fn before_making_a_blank_file_library_says_how_to_bring_in_the_words() {
    let mut stage = Stage::of(Fake::new());
    stage.press("n-text");
    let words = stage.words();
    assert!(words.contains("empty file"));
    assert!(words.contains("write") && words.contains("Add") && words.contains("From this device"));
    stage.close_dialog();
    assert_eq!(stage.names(), "");
    stage.upload(&[("Shopping.txt", b"Bread and milk.")]);
    stage.open("Shopping.txt");
    assert_eq!(stage.home.texts[&(0, "d-text".into())], "Bread and milk.");
}

#[test]
fn library_says_how_to_find_a_new_document_hidden_by_the_current_view() {
    let mut stage = Stage::of(Fake::new());
    stage.press("find");
    stage.search("yesterday");
    stage.press("n-text");
    stage.write_name("Shopping");
    assert!(stage.said().contains("Shopping.txt"));
    assert!(stage.said().contains("Clear the search"));
    assert_eq!(stage.field("search").0, "yesterday");
    stage.search("");
    assert_eq!(stage.names(), "Shopping.txt");
    stage.press("n-text");
    stage.write_name(".Plans");
    assert!(stage.said().contains("Show hidden"));
    stage.press("m-hidden");
    assert!(stage.names().contains(".Plans.txt"));
}

#[test]
fn a_hidden_document_only_needs_the_search_cleared_when_it_does_not_match() {
    let mut stage = Stage::of(Fake::new());
    stage.press("find");
    stage.search("plans");
    stage.press("n-text");
    stage.write_name(".Plans");
    assert!(stage.said().contains("Show hidden"));
    assert!(!stage.said().contains("Clear the search"));
    stage.press("n-text");
    stage.write_name(".Notes");
    assert!(stage.said().contains("Show hidden"));
    assert!(stage.said().contains("Clear the search"));
    stage.press("m-hidden");
    assert_eq!(stage.field("search").0, "plans");
    assert_eq!(stage.names(), ".Plans.txt");
}

#[test]
fn a_new_folder_and_a_new_document_get_a_name_and_are_shown() {
    let mut stage = Stage::of(some_files());
    stage.press("n-folder");
    assert_eq!(
        (stage.dialog(), stage.field("d-name")),
        (Some("New folder"), ("New Folder", ""))
    );
    stage.write_name("letters");
    assert_eq!(
        stage.field("d-name").1,
        "Something with this name is there already."
    );
    stage.write_name("a/b");
    assert_eq!(stage.field("d-name").1, "A name cannot contain / or \\.");
    stage.write_name("  Plans ");
    assert_eq!((stage.dialog(), stage.said()), (None, "Made \"Plans\"."));
    assert_eq!(stage.chosen(), 1);
    assert!(stage.home.has(&docs("Plans")));
    stage.press("n-text");
    assert_eq!(stage.field("d-name").0, "New File.txt");
    stage.write_name("New File.txt");
    assert!(stage.home.has(&docs("New File.txt")));
    stage.press("n-text");
    assert_eq!(stage.field("d-name").0, "New File 2.txt");
    stage.close_dialog();
    assert_eq!(stage.dialog(), None);
}

/// Somebody who chooses another file before the list has the new item keeps
/// that choice, at every moment. What they do next would be done to the new one.
#[test]
fn a_new_item_takes_no_choice_away_that_was_made_meanwhile() {
    for (renames, new) in [(false, "Plans"), (true, "Plans.md")] {
        let mut heard = 0;
        for moment in 0..12 {
            let mut stage = Stage::of(some_files());
            match renames {
                true => stage.act(&["notes.md"], "i-rename"),
                false => stage.press("n-folder"),
            }
            let other = stage.row("files", "sea.png");
            let begun = stage.home.steps;
            stage.home.cues.push_back((
                begun + moment,
                Happening::RowsChosen("files".into(), vec![other]),
            ));
            stage.write_name(new);
            heard += usize::from(stage.home.cues.is_empty());
            stage.home.cues.clear();
            let chosen = stage.app.0.windows[&0].chosen();
            let names: Vec<_> = chosen.iter().map(|object| &*object.name).collect();
            assert!(stage.home.has(&docs(new)), "{renames} {moment}");
            if stage.home.steps >= begun + moment {
                assert_eq!(names, ["sea.png"], "renames: {renames}, moment {moment}");
            } else {
                assert_eq!(names, [new], "renames: {renames}, moment {moment}");
            }
        }
        assert!(
            heard > 3,
            "the person chose {heard} times while Home worked"
        );
    }
}

/// Select all is a choice of the person as well, at every moment.
#[test]
fn select_all_stays_when_a_new_item_comes() {
    for (renames, new) in [(false, "Plans"), (true, "Plans.md")] {
        let mut heard = 0;
        for moment in 0..12 {
            let mut stage = Stage::of(some_files());
            match renames {
                true => stage.act(&["notes.md"], "i-rename"),
                false => stage.press("n-folder"),
            }
            let all = Happening::Pressed("m-all".into());
            stage.home.cues.push_back((stage.home.steps + moment, all));
            stage.write_name(new);
            assert!(stage.home.has(&docs(new)), "{renames} {moment}");
            assert_eq!(stage.home.lost, Vec::<String>::new());
            let names = stage.chosen_names();
            if stage.home.cues.is_empty() {
                heard += 1;
                let all = ["Album", "Letters", "backup.zip", "report.pdf", "sea.png"];
                assert!(
                    all.iter().all(|name| names.iter().any(|it| it == name)),
                    "renames: {renames}, moment {moment}: {names:?}"
                );
            } else {
                assert_eq!(names, [new], "renames: {renames}, moment {moment}");
            }
        }
        assert!(heard > 3, "the person pressed {heard} times meanwhile");
    }
}

/// Home opens a window for one file. While its long list still comes, the
/// person can choose another one there, and that choice stays.
#[test]
fn a_window_for_one_file_leaves_a_newer_choice_alone() {
    use crate::folder::{fingerprint, row_key};

    for action in ["show", "properties", "download", "open"] {
        let mut kept = 0;
        for moment in 0..30 {
            let mut home = Fake::new();
            for number in 0..1_200 {
                let name = docs(&format!("f-{number:04}.txt"));
                home.file(&name, "text/plain", b"text");
            }
            let other = row_key(fingerprint(&docs("f-0002.txt")));
            let chosen = Happening::RowsChosen("files".into(), vec![other]);
            home.cues.push_back((moment, chosen));
            let stage = Stage::with(
                home,
                json!({"uri": docs(""), "objectUri": docs("f-0001.txt"), "action": action}),
            );
            let names = stage.chosen_names();
            if stage.home.cues.is_empty() {
                // Before the first rows are there nobody can choose one.
                let own = names.is_empty() || names == ["f-0002.txt"];
                assert!(own, "{action}, moment {moment}: {names:?}");
                kept += names.len();
            } else {
                assert_eq!(names, ["f-0001.txt"], "{action}, moment {moment}");
            }
        }
        assert!(kept > 3, "{action}: the person chose {kept} times");
    }
}

#[test]
fn a_rename_keeps_the_dialog_until_home_took_the_name() {
    let mut stage = Stage::of(some_files());
    stage.act(&["notes.md"], "i-rename");
    assert_eq!(
        (stage.dialog(), stage.field("d-name").0),
        (Some("Rename \"notes.md\""), "notes.md")
    );
    stage.write_name("sea.png");
    assert_eq!(
        stage.field("d-name").1,
        "Something with this name is there already."
    );
    stage
        .home
        .refuses
        .push(("rename", Refused::invalid("this name is reserved"), 1));
    stage.write_name("Notes.md");
    assert_eq!(stage.field("d-name").1, "This name is reserved.");
    stage.write_name("Notes.md");
    assert_eq!(
        (stage.dialog(), stage.said()),
        (None, "Renamed \"notes.md\" to \"Notes.md\".")
    );
    assert!(stage.home.has(&docs("Notes.md")) && !stage.home.has(&docs("notes.md")));
    let calls = stage.home.asked("rename").len();
    stage.act(&["Notes.md"], "i-rename");
    stage.write_name("Notes.md");
    assert_eq!(
        (stage.dialog(), stage.home.asked("rename").len()),
        (None, calls)
    );
}

#[test]
fn a_name_from_outside_cannot_write_into_the_screen() {
    let mut home = Fake::new();
    let odd = "invoice\u{202e}fdp.exe";
    home.file(&docs(odd), "application/octet-stream", b"x");
    home.file(&docs("line\nbreak"), "text/plain", b"x");
    let mut stage = Stage::of(home);
    let names = stage.names_in(0);
    assert_eq!(names, ["invoice\u{fffd}fdp.exe", "line\u{fffd}break"]);
    stage.act(&["invoice\u{fffd}fdp.exe"], "i-trash");
    assert!(
        !stage.home.has(&docs(odd)),
        "Home is asked with the real name"
    );
}

#[test]
fn places_take_the_order_of_the_person_and_keep_it() {
    let mut stage = Stage::of(some_files());
    let (pictures, home) = (stage.row("places", "Pictures"), stage.row("places", "Home"));
    let dropped = Dropped::Rows("places".into(), vec![pictures]);
    stage.event(
        0,
        None,
        Happening::DroppedOn("places".into(), Some(home), dropped),
    );
    let first = |stage: &mut Stage| stage.rows(0, "places")[0].1[0].clone();
    assert_eq!(first(&mut stage), "Pictures");
    stage.press("m-refresh");
    assert_eq!(first(&mut stage), "Pictures");
}

#[test]
fn on_a_phone_the_places_come_first_or_the_files() {
    let mut stage = Stage::of(some_files());
    let main = |stage: &Stage| matches!(stage.body(0, "split"), Some(Body::Split(split)) if split.main_shown);
    assert!(main(&stage));
    stage.event(0, None, Happening::Left("split".into()));
    assert!(!main(&stage));
    // Also when it is the place that is open already.
    stage.go("Documents");
    assert!(main(&stage));
}

/// Two folders can have the same name. What a person brings or presses in the one
/// goes nowhere when the other one has come in front meanwhile.
#[test]
fn what_was_meant_for_a_folder_does_not_reach_another_of_the_same_name() {
    use elastos_capsule_os::v3::words::Meant;
    let mut home = some_files();
    home.folder(&docs("Pictures"));
    let mut stage = Stage::of(home);
    stage.open("Pictures");
    let first = stage.elements().to_vec();
    stage.press("m-refresh");
    let again = stage.elements().to_vec();
    stage.go("Pictures");
    let other = stage.elements().to_vec();
    let name = |drawn: &[Element]| {
        let split = drawn.iter().find(|it| it.id == "split").unwrap();
        matches!(&split.body, Body::Split(split) if split.main_label == "Pictures")
    };
    assert!(name(&first) && name(&again) && name(&other));
    let fits = |now: &[Element], what: &Happening| {
        let mut meant = Meant::default();
        meant.renew(&[], &first, 1);
        meant.renew(&first, now, 2);
        meant.fits(now, what, 1)
    };
    let files = || Dropped::Files(Vec::new());
    for what in [
        Happening::FilesChosen("upload".into(), Vec::new()),
        Happening::DroppedOn("bar".into(), None, files()),
        Happening::DroppedOn("files".into(), None, files()),
        Happening::Pressed("n-folder".into()),
        Happening::Pressed("m-refresh".into()),
        Happening::Pressed("m-properties".into()),
    ] {
        assert!(fits(&again, &what), "the same folder: {what:?}");
        assert!(!fits(&other, &what), "another folder: {what:?}");
    }
    // The way back to the places means the same in every folder.
    assert!(fits(&other, &Happening::Left("split".into())));

    // Home can open Library again before anybody touched it, for another folder.
    let mut home = some_files();
    home.folder(&docs("Documents"));
    let mut stage = Stage::without_a_word(home);
    let first = stage.elements().to_vec();
    stage.started(json!({"uri": docs("Documents")}));
    let other = stage.elements().to_vec();
    let mut meant = Meant::default();
    meant.renew(&[], &first, 1);
    meant.renew(&first, &other, 2);
    assert_eq!(stage.home.titles[&0], "Documents");
    for what in [
        Happening::FilesChosen("upload".into(), Vec::new()),
        Happening::Pressed("m-properties".into()),
    ] {
        assert!(meant.fits(&other, &what, 2), "{what:?}");
        assert!(!meant.fits(&other, &what, 1), "{what:?}");
    }
}

/// A folder that could not be read is read again from the start. It is the same one,
/// so what was on its way to it still gets there.
#[test]
fn a_folder_that_is_tried_again_is_the_same_folder() {
    use elastos_capsule_os::v3::words::Meant;
    for button in ["retry", "m-refresh"] {
        let mut home = some_files();
        let locked = Refused::invalid("this folder is locked");
        home.refuses.push(("list", locked, 99));
        let mut stage = Stage::of(home);
        assert!(stage.body(0, "retry").is_some(), "it could not be read");
        let first = stage.elements().to_vec();
        stage.home.refuses.clear();
        stage.press(button);
        assert_eq!(stage.names_in(0).len(), 7, "{button}");
        let mut meant = Meant::default();
        meant.renew(&[], &first, 1);
        meant.renew(&first, stage.elements(), 2);
        let files = || Dropped::Files(Vec::new());
        for what in [
            Happening::FilesChosen("upload".into(), Vec::new()),
            Happening::DroppedOn("bar".into(), None, files()),
        ] {
            assert!(meant.fits(stage.elements(), &what, 1), "{button}: {what:?}");
        }
    }
}

/// Library chooses what a person has just made. A press that was meant for their own
/// choice does not reach it. Their next choice comes in order and takes nothing away.
#[test]
fn what_was_meant_for_one_choice_does_not_reach_what_library_chose_itself() {
    use elastos_capsule_os::v3::words::Meant;
    let mut stage = Stage::of(some_files());
    let presses = ["one-open", "i-trash", "i-rename", "i-cut", "i-properties"]
        .map(|id| Happening::Pressed(id.into()));
    let fits = |first: &[Element], now: &[Element], what: &Happening| {
        let mut meant = Meant::default();
        meant.renew(&[], first, 1);
        meant.renew(first, now, 2);
        meant.fits(now, what, 1)
    };
    stage.choose(&["notes.md"]);
    let first = stage.elements().to_vec();
    stage.choose(&["sea.png"]);
    let own = stage.elements().to_vec();
    for what in &presses {
        assert!(fits(&first, &own, what), "their own choice: {what:?}");
    }
    stage.press("n-folder");
    stage.write_name("Trip");
    assert_eq!(stage.chosen_names(), ["Trip"]);
    let made = stage.elements().to_vec();
    for what in &presses {
        assert!(!fits(&own, &made, what), "what Library chose: {what:?}");
    }
    // What is about the folder is about the same folder still.
    for id in ["m-refresh", "m-properties", "n-folder"] {
        assert!(fits(&own, &made, &Happening::Pressed(id.into())), "{id}");
    }
}

/// Beside the places a file is over no folder. It goes nowhere, and the person hears
/// where to drop it. The open folder can be another by the time the file is here.
#[test]
fn what_is_dropped_beside_the_places_goes_nowhere() {
    let mut stage = Stage::of(some_files());
    let row = stage.row("files", "notes.md");
    let file = stage.home.device_file("late.txt", b"late");
    let mut said = Vec::new();
    for (onto, dropped) in [
        (None, Dropped::Files(vec![file.clone()])),
        // A place that has left the list meanwhile.
        (Some("gone".to_string()), Dropped::Files(vec![file])),
        (None, Dropped::Rows("files".into(), vec![row])),
    ] {
        stage.press("m-refresh");
        let what = Happening::DroppedOn("places".into(), onto, dropped);
        stage.event(0, None, what);
        said.push(stage.said().to_string());
    }
    assert!(stage.home.asked("keep").is_empty());
    assert!(stage.home.has(&docs("notes.md")) && !stage.home.has(&docs("late.txt")));
    for said in said {
        assert!(said.starts_with("Nothing was added."), "{said}");
    }
}

/// The question is about what the person pressed last, and says in which folder it is.
/// A yes that was meant for the question before does not reach it.
#[test]
fn a_yes_is_for_the_question_that_stood_there() {
    use elastos_capsule_os::v3::words::Meant;
    let mut home = some_files();
    home.file(&docs("Letters/notes.md"), "text/plain", b"other");
    let mut stage = Stage::of(home);
    let sent = Happening::FormSent("d-form".into(), Vec::new());
    let fits = |first: &[Element], now: &[Element]| {
        let mut meant = Meant::default();
        meant.renew(&[], first, 1);
        meant.renew(first, now, 2);
        meant.fits(now, &sent, 1)
    };
    stage.act_on_row("notes.md", "i-rename");
    let first = stage.elements().to_vec();
    let title = stage.dialog().unwrap().to_string();
    assert!(stage.words().contains("In Documents"), "{}", stage.words());
    stage.act_on_row("notes.md", "i-rename");
    assert!(fits(&first, stage.elements()), "the same question");
    stage.act_on_row("sea.png", "i-rename");
    stage.act_on_row("notes.md", "i-rename");
    assert_eq!(stage.dialog(), Some(title.as_str()));
    assert!(!fits(&first, stage.elements()), "asked anew");
    stage.write_name("a.md");
    assert!(stage.home.has(&docs("a.md")) && stage.home.has(&docs("sea.png")));

    stage.open("Letters");
    stage.act_on_row("notes.md", "i-rename");
    assert!(stage.words().contains("In Documents / Letters"));
    stage.write_name("b.md");
    assert!(stage.home.has(&docs("Letters/b.md")));
}

/// Two files can have one name. "Download" is for the one whose box stood there, and
/// the box says where it is.
#[test]
fn a_download_is_for_the_file_whose_box_stood_there() {
    use elastos_capsule_os::v3::words::Meant;
    let mut home = some_files();
    home.file(&docs("other.pdf"), "application/pdf", b"other");
    let mut stage = Stage::of(home);
    let press = Happening::Pressed("d-download".into());
    let fits = |first: &[Element], now: &[Element]| {
        let mut meant = Meant::default();
        meant.renew(&[], first, 1);
        meant.renew(first, now, 2);
        meant.fits(now, &press, 1)
    };
    stage.act_on_row("report.pdf", "i-open");
    let first = stage.elements().to_vec();
    let title = stage.dialog().unwrap().to_string();
    assert!(stage.words().contains("In Documents"), "{}", stage.words());
    stage.act_on_row("report.pdf", "i-open");
    assert!(fits(&first, stage.elements()), "the same box");
    stage.act_on_row("other.pdf", "i-open");
    assert_ne!(stage.dialog(), Some(title.as_str()));
    stage.act_on_row("report.pdf", "i-open");
    assert_eq!(stage.dialog(), Some(title.as_str()));
    assert!(!fits(&first, stage.elements()), "opened anew");
}

/// What Home answers late takes no name away that a person writes. An older answer
/// makes room for a newer one.
#[test]
fn an_answer_does_not_take_the_place_of_what_a_person_writes() {
    let mut stage = Stage::of(some_files());
    stage.act_on_row("notes.md", "i-rename");
    let title = stage.dialog().unwrap().to_string();
    let typed = Happening::Typed("d-name".into(), "half a na".into());
    stage.event(0, None, typed);
    for item in ["i-properties", "i-open"] {
        stage.act_on_row("sea.png", item);
        assert_eq!(stage.dialog(), Some(title.as_str()), "{item}");
        assert_eq!(stage.field("d-name").0, "half a na", "{item}");
    }
    stage.close_dialog();
    for name in ["report.pdf", "sea.png"] {
        stage.act_on_row(name, "i-properties");
        assert_eq!(stage.dialog(), Some(name));
    }
}

/// A person names something new for the folder in which they asked for it.
#[test]
fn a_new_folder_and_a_new_text_come_where_they_were_asked_for() {
    for (item, name, made) in [
        ("n-folder", "Trip", "Trip"),
        ("n-text", "List", "List.txt"),
        // The other folder has something of this name, and this one has not.
        ("n-folder", "Sea", "Sea"),
    ] {
        let mut home = some_files();
        let pictures = docs("x").replace("/Documents/x", "/Pictures");
        home.folder(&format!("{pictures}/Sea"));
        let mut stage = Stage::of(home);
        stage.press(item);
        stage.go("Pictures");
        stage.write_name(name);
        assert!(stage.home.has(&docs(made)), "{item} {name}");
        assert!(!stage.home.has(&format!("{pictures}/{made}")) || made == "Sea");
    }
}

/// Home takes what a person does when what it stands in says the same as when they
/// looked. So "Places" can be pressed from its first moment on, and a file for an
/// address that is none of the places never lands in the folder that opens instead.
#[test]
fn places_can_be_pressed_from_the_first_moment_on() {
    use elastos_capsule_os::v3::words::Meant;
    let taken = |start: Value| {
        let stage = Stage::with(some_files(), start);
        let has = |drawn: &[Element], id: &str| drawn.iter().any(|element| element.id == id);
        let mut meant = Meant::default();
        let mut before: &[Element] = &[];
        let mut first = None;
        for (at, after) in (1..).zip(&stage.home.drawn) {
            meant.renew(before, after, at);
            before = after;
            if has(after, "split") {
                first.get_or_insert((at, after));
            }
        }
        // The first screen with the button is one without a folder.
        let (seen, drawn) = first.unwrap();
        assert!(format!("{drawn:?}").contains("Loading…"));
        assert_eq!(stage.home.titles[&0], "Documents");
        let back = Happening::Left("split".into());
        let add = Happening::FilesChosen("upload".into(), Vec::new());
        let adds = has(drawn, "upload") && meant.fits(before, &add, seen);
        (meant.fits(before, &back, seen), adds)
    };
    // As the desktop opens it, with a file of a chat, for Browser, and to search.
    for start in [
        json!({}),
        json!({"cid": "bafy1", "name": "trip.txt"}),
        json!({"mode": "attach", "returnTarget": "browser", "pickerRequestId": "a"}),
        json!({"find": "sea"}),
    ] {
        assert_eq!(taken(start.clone()), (true, false), "{start}");
    }
    let theirs = json!({"uri": "localhost://Users/other/Documents"});
    assert_eq!(taken(theirs), (false, false), "another folder has opened");
}

#[test]
fn a_folder_opens_in_a_window_of_its_own() {
    let mut stage = Stage::of(some_files());
    stage.act(&["Letters"], "i-window");
    assert_eq!(stage.home.titles[&1], "Letters");
    assert_eq!(stage.names_in(1), ["one.txt"]);
    assert_eq!(stage.home.titles[&0], "Documents");
    // Cut in one window, pasted in the other.
    stage.act(&["notes.md"], "i-cut");
    stage.press_in(1, "m-paste");
    assert!(stage.home.has(&docs("Letters/notes.md")) && !stage.home.has(&docs("notes.md")));
    assert_eq!(stage.names_in(1), ["notes.md", "one.txt"]);
    assert!(!stage.names().contains("notes.md"));
    stage.event(1, None, Happening::WindowClosed);
    assert_eq!(stage.app.0.windows.len(), 1);
}

#[test]
fn a_change_of_somebody_else_shows_and_the_choice_stays() {
    let mut stage = Stage::of(some_files());
    stage.choose(&["notes.md"]);
    stage.home.file(&docs("from chat.txt"), "text/plain", b"");
    stage.event(0, None, Happening::ServiceChanged("library".into()));
    assert!(stage.names().contains("from chat.txt"));
    assert_eq!(stage.chosen(), 1);
    // Somewhere else: nothing is read again.
    let lists = stage.home.asked("list").len();
    stage.home.changed = json!([format!("{ROOT}/Pictures/a.png")]);
    stage.event(0, None, Happening::ServiceChanged("library".into()));
    assert_eq!(stage.home.asked("list").len(), lists);
    // While nobody looks, it waits.
    stage.hide();
    stage.home.file(&docs("later.txt"), "text/plain", b"");
    stage.home.changed = json!([docs("later.txt")]);
    stage.event(0, None, Happening::ServiceChanged("library".into()));
    assert_eq!(stage.home.asked("list").len(), lists);
    stage.look();
    assert!(stage.names().contains("later.txt"));
}

#[test]
fn an_open_folder_sees_a_file_extracted_into_a_parent() {
    let mut home = some_files();
    home.folder(&docs("Trip"));
    home.folder(&docs("Trip/Day"));
    let mut stage = Stage::of(home);
    stage.open("Trip");
    stage.open("Day");
    assert_eq!(stage.names(), "");
    stage
        .home
        .file(&docs("Trip/Day/new.txt"), "text/plain", b"new");
    stage.home.changed = json!([
        format!("{ROOT}/Documents"),
        format!("{ROOT}/Documents/backup.zip")
    ]);
    stage.event(0, None, Happening::ServiceChanged("library".into()));
    assert!(
        stage.names().contains("new.txt"),
        "the open folder shows the new file: {}",
        stage.names()
    );
    // Whoever comes back does not see the list from before the change as the one
    // of now, also when Home does not give the new one.
    stage.go("Pictures");
    stage.home.changed = json!([format!("{ROOT}/Documents")]);
    stage.event(0, None, Happening::ServiceChanged("library".into()));
    let locked = Refused::invalid("this folder is locked");
    stage.home.refuses.push(("list", locked, 99));
    stage.press("back");
    assert_eq!(stage.names(), "");
}

#[test]
fn an_empty_home_says_so_everywhere() {
    let mut stage = Stage::of(Fake::new());
    for place in [
        "Home",
        "Desktop",
        "Documents",
        "Pictures",
        "Downloads",
        "Trash",
    ] {
        stage.go(place);
        let Some(Body::Rows(rows)) = stage.body(0, "files") else {
            panic!()
        };
        assert!(place == "Home" || rows.total == 0);
        assert!(!rows.empty.is_empty());
    }
    assert!(
        stage.body(0, "empty").is_none(),
        "there is nothing to empty"
    );
    assert!(!stage.items("place-menu").contains(&"p-empty".to_string()));
}

#[test]
fn a_home_without_places_says_so() {
    let mut home = Fake::new();
    home.no_places = true;
    let mut stage = Stage::of(home);
    assert!(stage
        .words()
        .contains("Home does not have any folders for you yet."));
    stage.home.no_places = false;
    stage.press("retry");
    assert_eq!(stage.home.titles[&0], "Documents");
    assert!(stage.body(0, "trouble").is_none());
}

#[test]
fn home_opens_library_where_it_was_asked_to() {
    let at = |start: Value| Stage::with(some_files(), start);
    let picker =
        at(json!({"mode": "attach", "returnTarget": "browser", "pickerRequestId": "pick-1"}));
    assert_eq!(picker.said(), "Choose a file for Browser.");
    let mut stage = at(json!({"uri": docs("Letters")}));
    assert_eq!(stage.names(), "one.txt");
    let stage = at(json!({"uri": "localhost://Users/other/Documents"}));
    assert_eq!(stage.home.titles[&0], "Documents");
    let stage = at(
        json!({"uri": docs("Letters"), "objectUri": docs("Letters/one.txt"), "action": "properties"}),
    );
    assert_eq!((stage.dialog(), stage.chosen()), (Some("one.txt"), 1));
    let stage = at(json!({"objectUri": docs("Letters/one.txt")}));
    assert_eq!(
        (stage.home.titles[&0].as_str(), stage.chosen()),
        ("Letters", 1)
    );
    let mut stage =
        at(json!({"uri": docs(""), "objectUri": docs("report.pdf"), "action": "download"}));
    // The browser saves it after a press, and nobody claims that no app opens it.
    assert!(stage.dialog().is_none() && stage.words().contains("report.pdf  is ready."));
    let mut save = stage.elements().iter().map(|it| it.id.clone());
    let save = save.find(|id| id.starts_with("save-")).unwrap();
    stage.press(&save);
    assert_eq!(stage.home.saved.len(), 1);
    // Home's Search opens a file it found, or Library with the words.
    let stage = at(json!({"uri": docs(""), "objectUri": docs("notes.md"), "action": "open"}));
    assert_eq!((stage.dialog(), stage.chosen()), (Some("notes.md"), 1));
    let stage = at(json!({"uri": docs(""), "objectUri": docs("gone.md"), "action": "open"}));
    assert_eq!(
        (stage.dialog(), stage.said()),
        (None, "This item is no longer there.")
    );
    let mut stage = at(json!({"find": "notes"}));
    assert_eq!(stage.names(), "notes.md");
    assert_eq!(stage.field("search").0, "notes");
}

#[test]
fn library_begins_also_when_home_says_nothing() {
    let mut stage = Stage::without_a_word(some_files());
    assert_eq!(stage.home.titles[&0], "Documents");
    assert_eq!(stage.names_in(0).len(), 7);
    // The word may come a moment later. Nobody has used the window yet.
    stage.started(json!({"uri": docs("Letters")}));
    assert_eq!(stage.home.titles[&0], "Letters");
    assert_eq!(stage.names(), "one.txt");
    assert!(!stage.home.titles.contains_key(&1));
    stage.started(json!({"uri": docs("Album")}));
    assert_eq!(stage.home.titles[&1], "Album");
}

#[test]
fn a_second_opening_is_another_window() {
    let mut stage = Stage::without_a_word(some_files());
    stage.choose(&["notes.md"]);
    stage.started(json!({"uri": docs("Letters")}));
    assert_eq!(stage.home.titles[&1], "Letters");
    assert_eq!(stage.names_in(1), ["one.txt"]);
    assert_eq!(stage.home.titles[&0], "Documents");
}

#[test]
fn a_space_that_is_only_for_reading_offers_nothing_to_change() {
    let mut home = Fake::new();
    let space = "localhost://WebSpaces/Drive";
    home.folder(space);
    home.file(&format!("{space}/plan.txt"), "text/plain", b"plan");
    let mut stage = Stage::of(home);
    stage.go("Spaces");
    assert_eq!(stage.names(), "Drive");
    stage.open("Drive");
    assert!(stage.body(0, "upload").is_none() && stage.body(0, "new").is_none());
    stage.choose(&["plan.txt"]);
    assert_eq!(
        stage.items("item-menu"),
        ["i-open", "i-download", "i-properties"]
    );
    // One that takes files says so.
    stage.home.tree.get_mut(space).unwrap().more = json!({"can": ["keep", "make-folder"]});
    stage.press("up");
    stage.open("Drive");
    assert!(stage.body(0, "upload").is_some() && stage.body(0, "new").is_some());
}

#[test]
fn only_a_folder_that_opened_gives_home_its_address() {
    let address = |stage: &Stage| {
        stage
            .menu(0, "more-menu")
            .into_iter()
            .find(|item| item.id == "m-address" && item.enabled)
            .and_then(|item| item.copies)
    };
    let mut stage = Stage::of(some_files());
    stage.open("Letters");
    assert_eq!(address(&stage), Some(docs("Letters")));
    stage.press("back");
    assert_eq!(address(&stage), Some(format!("{ROOT}/Documents")));
    stage
        .home
        .refuses
        .push(("list", Refused::invalid("cannot open"), 99));
    stage.go("Pictures");
    assert_eq!(address(&stage), None);
    // The menu has it all the same. One that comes later makes another menu of it, and
    // what a person presses there in that moment would be lost.
    let greyed = |stage: &Stage| {
        let menu = stage.menu(0, "more-menu");
        menu.iter().any(|it| it.id == "m-address" && !it.enabled)
    };
    assert!(greyed(&stage));
}

#[test]
fn sorting_by_type_groups_the_labels_in_the_column() {
    let mut stage = Stage::of(some_files());
    stage.press("s-type");
    let rows = stage.rows(0, "files");
    let kinds: Vec<_> = rows.iter().map(|(_, cells)| cells[3].as_str()).collect();
    assert_eq!(
        kinds,
        [
            "Folder",
            "Folder",
            "Link",
            "Packed files",
            "PDF",
            "Photo",
            "Text"
        ]
    );
    stage.press("s-down");
    assert_eq!(
        stage.names(),
        "Letters Album notes.md sea.png report.pdf backup.zip shortcut"
    );
}
