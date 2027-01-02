//! What a person does every day, and what they expect while Home still works.

use elastos_capsule_os::v3::Refused;

use super::*;

fn full_of(names: &[&str]) -> Fake {
    let mut home = Fake::new();
    for name in names {
        home.file(&docs(name), "text/plain", b"words");
    }
    home
}

#[test]
fn a_search_finds_what_lies_in_other_folders_and_in_texts() {
    let mut home = some_files();
    let plan = format!("{ROOT}/Pictures/Lisbon plan.txt");
    home.file(&plan, "text/plain", b"tram and river");
    home.file(&docs("diary.txt"), "text/plain", b"In Lisbon it rained");
    let mut stage = Stage::of(home);
    stage.press("find");
    stage.search("lisbon");
    assert_eq!(stage.names(), "diary.txt Lisbon plan.txt");
    let row = stage.row("files", "Lisbon plan.txt");
    let (_, rows) = &stage.home.rows[&(0, "files".into())];
    let row = rows.values().find(|other| other.key == row).unwrap();
    assert_eq!(row.badges[0].label, "in Pictures");
    // The search told only a little. What a person does with it goes for the
    // file as it is now, with its revision.
    assert!(stage.home.asked("look").is_empty());
    stage.act_on_row("Lisbon plan.txt", "i-trash");
    assert_eq!(stage.said(), "Moved \"Lisbon plan.txt\" to Trash.");
    let asked = stage.home.asked("trash")[0]["revision"].clone();
    assert!(asked.as_str().unwrap().starts_with("rev:"), "{asked}");
    assert_eq!(stage.names(), "diary.txt", "it is not found any more");
    // Of thousands Home is asked only about the few that it found elsewhere.
    stage.act(&["diary.txt"], "i-copy");
    let before = stage.home.asked("look").len();
    stage.home.file(&plan, "text/plain", b"tram and river");
    stage.press("m-refresh");
    stage.press("m-all");
    stage.press("i-trash");
    assert_eq!(stage.said(), "Moved 2 items to Trash.");
    assert_eq!(stage.home.asked("look").len(), before + 1);
    stage
        .home
        .file(&docs("diary.txt"), "text/plain", b"In Lisbon it rained");
    stage.press("m-refresh");
    // Without words the folder is as before, and nothing of others is left.
    stage.press("find");
    assert_eq!(stage.names_in(0).len(), 8);
    stage.press("m-all");
    assert_eq!(stage.chosen(), 8);
}

#[test]
fn delete_from_a_search_result_survives_a_menu_change_before_the_press_arrives() {
    let mut home = Fake::new();
    home.folder(&format!("{ROOT}/Pictures/Many"));
    home.folder(&docs("Browser"));
    let file = docs("Browser/holiday.txt");
    home.file(&file, "text/plain", b"second");
    let other = format!("{ROOT}/Pictures/list.txt");
    home.file(&other, "text/plain", b"milk");
    let mut stage = Stage::of(home);
    stage.go("Pictures");
    stage.press("find");
    stage.search("holiday");
    let row = stage.row("files", "holiday.txt");
    let (_, rows) = &stage.home.rows[&(0, "files".into())];
    let found = rows.values().find(|item| item.key == row).unwrap();
    assert_eq!(found.badges[0].label, "in Documents / Browser");
    let on_row = |item: &str| Happening::RowPressed("files".into(), row.clone(), item.into());

    // Right-click shows the menu before Library hears the selection. Pictures
    // contains a folder, so the menu still offers "Open in new window".
    let before = stage.elements().to_vec();
    assert!(stage.items("item-menu").contains(&"i-trash".into()));
    assert!(stage.items("item-menu").contains(&"i-window".into()));
    let mut meant = elastos_frame_rules::v3::Meant::default();
    meant.renew(&[], &before, 1);
    let delete = on_row("i-trash");
    let open_window = on_row("i-window");
    assert!(meant.fits(&before, &delete, 1));
    assert!(meant.fits(&before, &open_window, 1));

    // Library learns which file was selected before the press arrives.
    stage.event(0, None, Happening::RowsChosen("files".into(), vec![row]));
    assert_eq!(stage.chosen(), 1);
    assert!(!stage.items("item-menu").contains(&"i-window".into()));
    assert!(stage.items("item-menu").contains(&"i-trash".into()));
    meant.renew(&before, stage.elements(), 2);
    assert!(meant.fits(stage.elements(), &delete, 1));
    assert!(!meant.fits(stage.elements(), &open_window, 1));
    let press = stage.home.press();
    stage.event(0, Some(press), delete);
    assert_eq!(stage.said(), "Moved \"holiday.txt\" to Trash.");
    assert!(!stage.home.has(&file));
    assert!(stage.home.has(&format!("{ROOT}/.Trash/holiday.txt")));
    assert!(stage.home.has(&other));
}

#[test]
fn a_closed_window_gives_back_its_search() {
    let mut stage = Stage::of(some_files());
    stage.home.slow = true;
    stage.started(json!({"find": "sea"}));
    assert_eq!(stage.home.running.len(), 1);
    stage.event(1, None, Happening::WindowClosed);
    assert!(stage.home.running.is_empty() && stage.app.0.jobs.is_empty());
    stage.started(json!({"find": "sea"}));
    stage.home.finish();
    stage.event(2, None, Happening::WindowClosed);
    assert!(stage.home.tasks.is_empty() && stage.app.0.jobs.is_empty());
    stage.started(json!({"find": "sea"}));
    stage.home.event(3, None, Happening::WindowClosed);
    stage.home.finish();
    stage.settle();
    assert!(stage.home.tasks.is_empty() && stage.app.0.jobs.is_empty());
}

#[test]
fn an_answer_for_older_words_changes_nothing() {
    let mut home = some_files();
    home.file(&format!("{ROOT}/Pictures/seaside.txt"), "text/plain", b"");
    home.file(&format!("{ROOT}/Pictures/report 2.txt"), "text/plain", b"");
    let mut stage = Stage::of(home);
    stage.press("find");
    stage.home.slow = true;
    stage.search("sea");
    let Some(Body::Rows(rows)) = stage.body(0, "files") else {
        panic!()
    };
    assert_eq!(rows.total, 1, "the open folder answers at once");
    stage.search("report");
    assert_eq!(stage.home.running.len(), 1, "one question at a time");
    stage.home.finish();
    stage.settle();
    assert!(stage.home.tasks.is_empty(), "the old answer was released");
    assert_eq!(stage.names(), "report.pdf");
    stage.home.finish();
    stage.settle();
    assert_eq!(stage.names(), "report 2.txt report.pdf");
    // Until the next answer only what fits by its name stays.
    stage.search("report 2");
    assert_eq!(stage.names(), "report 2.txt");
    stage.press("find");
    stage.home.finish();
    stage.settle();
    assert!(
        stage.home.tasks.is_empty(),
        "a closed search frees its result"
    );
    stage.press("find");
    stage.search("sea");
    stage.press("find");
    stage.home.slow = false;
    let tasks: Vec<_> = stage.home.running.iter().copied().collect();
    for task in tasks {
        let late = elastos_capsule_os::v3::Ending::Cancelled;
        stage.home.end(task, late);
    }
    stage.settle();
    assert!(stage.app.0.jobs.is_empty());
}

#[test]
fn what_a_person_does_with_a_found_file_does_not_wait_for_the_end_of_the_search() {
    let mut home = some_files();
    let plan = format!("{ROOT}/Pictures/Lisbon plan.txt");
    home.file(&plan, "text/plain", b"tram");
    let mut stage = Stage::of(home);
    stage.press("find");
    stage.search("lisbon");
    // Home goes on reading texts, and finds the same file with every answer.
    stage.home.unread.set(60);
    stage.press("m-refresh");
    stage.home.unread.set(60);
    stage.choose(&["Lisbon plan.txt"]);
    stage.home.unread.set(60);
    let before = stage.home.asked("look").len();
    let (row, press) = (stage.row("files", "Lisbon plan.txt"), stage.home.press());
    let what = Happening::RowPressed("files".into(), row, "i-trash".into());
    stage.home.event(0, Some(press), what);
    // Meanwhile they go somewhere else. It was asked for all the same.
    let row = stage.row("places", "Downloads");
    let what = Happening::RowsChosen("places".into(), vec![row]);
    stage.home.event(0, None, what);
    stage.settle();
    assert!(!stage.home.has(&plan), "{}", stage.said());
    assert!(stage.home.asked("look").len() <= before + 1);
}

#[test]
fn a_found_file_opens_as_it_does_from_its_own_folder() {
    let pictures = |name: &str| format!("{ROOT}/Pictures/{name}");
    let stage = || {
        let mut home = some_files();
        home.file(&pictures("trip.pdf"), "application/pdf", b"%PDF");
        home.file(&pictures("trip.ddrm"), "application/octet-stream", b"x");
        home.file(&pictures("trip.bin"), "application/octet-stream", b"x");
        let mut more = |name: &str, more| home.tree.get_mut(&pictures(name)).unwrap().more = more;
        more(
            "trip.pdf",
            json!({"viewers": [{"id": "file-viewer", "name": "Viewer"}]}),
        );
        more("trip.ddrm", json!({"sharing": "protected"}));
        more("trip.bin", json!({"blocked": "Damaged"}));
        let mut stage = Stage::of(home);
        stage.press("find");
        stage.search("trip");
        stage
    };
    for name in ["trip.pdf", "trip.ddrm"] {
        let mut stage = stage();
        stage.open(name);
        assert_eq!(stage.dialog(), None, "{name}: {}", stage.words());
        assert_eq!(stage.home.apps[0].1, json!({"id": pictures(name)}));
        stage.act_on_row(name, "i-open");
        assert_eq!(stage.home.apps.len(), 2, "{name}");
    }
    let mut stage = stage();
    stage.open("trip.bin");
    assert!(stage.words().contains("Problem Damaged"));
    stage.close_dialog();
    // What is gone meanwhile is named.
    stage.home.tree.remove(&pictures("trip.pdf"));
    stage.open("trip.pdf");
    let said = "\"trip.pdf\" is no longer there, so nothing was done.";
    assert_eq!((stage.dialog(), stage.said()), (None, said));
}

#[test]
fn a_home_that_cannot_look_everywhere_is_no_empty_answer() {
    let mut stage = Stage::of(some_files());
    let away = Refused::unavailable("one moment");
    stage.home.refuses.push(("list", away, 1));
    stage.press("find");
    stage.search("nothing like it");
    let Some(Body::Rows(rows)) = stage.body(0, "files") else {
        panic!()
    };
    assert!(rows.empty.contains("could not look in the other places"));
    stage.search("sea");
    assert_eq!(stage.names(), "sea.png");
}

#[test]
fn a_part_of_a_content_id_finds_the_file() {
    let mut home = some_files();
    let node = home.tree.get_mut(&docs("sea.png")).unwrap();
    node.more = json!({"content_id": "bafkreigh2akiscaildc"});
    let mut stage = Stage::of(home);
    stage.press("find");
    stage.search("gh2akisc");
    assert_eq!(stage.names(), "sea.png");
    stage.search("bafk");
    assert_eq!(stage.names(), "", "a short part would find every file");
}

#[test]
fn an_answer_that_comes_late_covers_nothing_that_was_asked_for_since() {
    for item in ["i-properties", "i-status"] {
        let mut home = some_files();
        let sold = json!({"sharing": "protected"});
        home.tree.get_mut(&docs("sea.png")).unwrap().more = sold;
        let mut stage = Stage::of(home);
        stage.choose(&["sea.png"]);
        let (row, press) = (stage.row("files", "sea.png"), stage.home.press());
        let what = Happening::RowPressed("files".into(), row, item.into());
        stage.home.event(0, Some(press), what);
        // Before Home answers they begin a new folder.
        let press = stage.home.press();
        let what = Happening::Pressed("n-folder".into());
        stage.home.event(0, Some(press), what);
        stage.settle();
        assert_eq!(stage.dialog(), Some("New folder"), "{item}");
        assert_eq!(stage.field("d-name").0, "New Folder");
    }
    // To choose another file is to turn to that one.
    for item in ["i-properties", "i-status", "i-open"] {
        let mut home = some_files();
        home.tree.get_mut(&docs("sea.png")).unwrap().more = json!({"sharing": "protected"});
        let mut stage = Stage::of(home);
        let refused = Refused::not_found("no app opens this");
        stage.home.refuses.push(("show", refused, 1));
        let other = stage.row("files", "notes.md");
        for (chooses, opens) in [(false, true), (true, false)] {
            // Home names the same rows once more with the second press.
            stage.choose(&["sea.png"]);
            let row = stage.row("files", "sea.png");
            let same = Happening::RowsChosen("files".into(), vec![row.clone()]);
            let press = stage.home.press();
            let what = Happening::RowPressed("files".into(), row, item.into());
            stage.home.event(0, Some(press), what);
            stage.home.event(0, None, same);
            if chooses {
                let what = Happening::RowsChosen("files".into(), vec![other.clone()]);
                stage.home.event(0, None, what);
            }
            stage.settle();
            assert_eq!(stage.dialog().is_some(), opens, "{item}: {chooses}");
            if opens {
                stage.close_dialog();
            }
        }
    }
    // A refusal that nobody waits for any more is not told either.
    let mut stage = Stage::of(some_files());
    let gone = Refused::not_found("it is gone");
    stage.home.refuses.push(("open", gone, 1));
    let (row, press) = (stage.row("files", "sea.png"), stage.home.press());
    let what = Happening::RowOpened("files".into(), row);
    stage.home.event(0, Some(press), what);
    let row = stage.row("places", "Pictures");
    let what = Happening::RowsChosen("places".into(), vec![row]);
    stage.home.event(0, None, what);
    stage.settle();
    assert_eq!((stage.said(), stage.dialog()), ("", None));
    assert_eq!(stage.home.titles[&0], "Pictures");
}

/// The press on something else and the answer to the older press can cross: the
/// person did not see that answer yet.
#[test]
fn what_an_older_press_opened_does_not_come_along() {
    let mut stage = Stage::of(some_files());
    for (item, name) in [("i-properties", "notes.md"), ("i-open", "sea.png")] {
        stage.act(&[name], item);
        assert!(stage.dialog().is_some(), "{name}");
        stage.choose(&["report.pdf"]);
        assert_eq!(stage.dialog(), None, "{name}");
        stage.act(&[name], item);
        stage.open("Letters");
        assert_eq!(stage.dialog(), None, "{name}");
        stage.press("back");
    }
    // A name that they write is no answer.
    stage.act(&["notes.md"], "i-rename");
    stage.go("Pictures");
    assert!(stage.dialog().is_some());
}

#[test]
fn what_stands_in_front_goes_with_its_file_and_a_written_name_stays() {
    let mut stage = Stage::of(some_files());
    stage.act(&["report.pdf"], "i-properties");
    stage.home.tree.remove(&docs("report.pdf"));
    stage.event(0, None, Happening::ServiceChanged("library".into()));
    assert_eq!(
        (stage.dialog(), stage.said()),
        (None, "\"report.pdf\" is no longer there.")
    );
    stage.act(&["notes.md"], "i-rename");
    let typed = Happening::Typed("d-name".into(), "a long new name".into());
    stage.event(0, None, typed);
    stage.home.tree.remove(&docs("notes.md"));
    stage.event(0, None, Happening::ServiceChanged("library".into()));
    assert_eq!(
        stage.field("d-name"),
        ("a long new name", "It is no longer there.")
    );
}

#[test]
fn a_new_name_keeps_the_kind_of_the_file() {
    let mut home = some_files();
    home.file(&docs("old.tar.gz"), "application/gzip", b"");
    let mut stage = Stage::of(home);
    for (from, written, to) in [
        ("notes.md", "Plan", "Plan.md"),
        ("old.tar.gz", "2025", "2025.tar.gz"),
        ("Plan.md", "Plan.txt", "Plan.txt"),
        ("Letters", "Letters 2.0", "Letters 2.0"),
        ("Album", "Pictures", "Pictures"),
    ] {
        stage.act(&[from], "i-rename");
        stage.write_name(written);
        assert!(stage.home.has(&docs(to)), "{written}");
        assert_eq!(stage.said(), format!("Renamed \"{from}\" to \"{to}\"."));
    }
    stage.press("n-text");
    stage.write_name("Shopping");
    assert!(stage.home.has(&docs("Shopping.txt")));
    assert!(stage.said().contains("Home cannot write in it yet"));
    // The name with its ending is there already.
    stage.act(&["Plan.txt"], "i-rename");
    stage.write_name("Shopping");
    assert_eq!(
        stage.field("d-name").1,
        "Something with this name is there already."
    );
}

#[test]
fn a_space_takes_what_fits_and_says_what_does_not() {
    let drive = "localhost://WebSpaces/Drive";
    let mut home = Fake::new();
    home.folder(drive);
    home.tree.get_mut(drive).unwrap().more = json!({"can": ["keep", "make-folder"]});
    let mut stage = Stage::with(home, json!({ "uri": drive }));
    let Some(Body::Rows(rows)) = stage.body(0, "files") else {
        panic!()
    };
    assert!(rows
        .empty
        .contains("Everybody on this Home sees what is in a Space"));
    let large = vec![1; 8 * 1024 * 1024 + 1];
    stage.upload(&[("large.bin", &large), ("small.txt", b"small")]);
    assert_eq!(
        stage.said(),
        "Uploaded 1 file. 1 of 2 could not be uploaded. \"large.bin\": Larger than 8 MB, the limit of a Space."
    );
    assert!(stage.home.has(&format!("{drive}/small.txt")));
    assert_eq!(stage.home.asked("keep").len(), 1);
    stage.upload(&[("large.bin", &large)]);
    assert!(stage.bad() && stage.home.asked("keep").len() == 1);
}

#[test]
fn several_files_open_one_after_the_other() {
    let mut home = some_files();
    let viewers = json!({"viewers": [{"id": "reader", "name": "Reader"}]});
    for name in ["notes.md", "report.pdf"] {
        home.tree.get_mut(&docs(name)).unwrap().more = viewers.clone();
    }
    let mut stage = Stage::of(home);
    stage.choose(&["notes.md", "report.pdf"]);
    // Enter opens the row that has the keyboard. Home opens one app a press.
    for (name, left) in [("notes.md", 1), ("report.pdf", 1)] {
        stage.open(name);
        assert_eq!(stage.home.apps.last().unwrap().1["id"], docs(name));
        assert_eq!(stage.chosen(), left);
    }
    assert_eq!(stage.home.apps.len(), 2);
}

#[test]
fn a_chosen_file_is_opened_and_shared_with_one_press() {
    let mut stage = Stage::of(some_files());
    assert!(stage.body(0, "one-open").is_none());
    stage.choose(&["notes.md"]);
    stage.press("one-share");
    assert_eq!(stage.said(), "Shared \"notes.md\" with your contacts.");
    stage.choose(&["notes.md"]);
    assert!(stage.body(0, "one-share").is_none(), "it is shared");
    stage.press("one-open");
    assert_eq!(stage.dialog(), Some("notes.md"));
    stage.close_dialog();
    for names in [&["shortcut"][..], &["notes.md", "sea.png"]] {
        stage.choose(names);
        assert!(stage.body(0, "one-open").is_none(), "{names:?}");
    }
}

#[test]
fn everything_that_did_not_go_can_be_read() {
    let names = ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"];
    let mut home = full_of(&names);
    for name in names {
        home.tree.get_mut(&docs(name)).unwrap().shared = true;
    }
    let mut stage = Stage::of(home);
    stage.act(&names, "i-trash");
    assert!(stage.said().ends_with("And 2 more."), "{}", stage.said());
    stage.press("said-all");
    let lines = stage.rows(0, "lines");
    assert_eq!(lines.len(), 5);
    assert_eq!(
        lines[4].1[..2],
        ["e.txt", "Stop sharing this file before deleting it."]
    );
    stage.close_dialog();
    // The next message is about something else.
    stage.press("find");
    stage.search("a");
    assert!(stage.said().is_empty() && stage.body(0, "said-all").is_none());
}

#[test]
fn every_file_of_an_upload_shows_what_became_of_it() {
    let mut stage = Stage::of(some_files());
    stage.home.slow = true;
    stage.upload(&[("a.txt", b"a"), ("b.txt", b"b"), ("c.txt", b"c")]);
    let mut show = stage.elements().iter().map(|it| it.id.clone());
    let show = show.find(|id| id.starts_with("files-")).unwrap();
    stage.press(&show);
    let lines = |stage: &mut Stage| {
        let rows = stage.rows(0, "lines");
        let rows = rows.into_iter().map(|(_, cells)| cells[..2].join(": "));
        rows.collect::<Vec<_>>().join(", ")
    };
    assert_eq!(
        lines(&mut stage),
        "a.txt: Saving, b.txt: Waiting, c.txt: Waiting"
    );
    stage.home.finish();
    stage.settle();
    assert_eq!(
        lines(&mut stage),
        "a.txt: Uploaded, b.txt: Saving, c.txt: Waiting"
    );
    stage.stop();
    assert_eq!(
        lines(&mut stage),
        "a.txt: Uploaded, b.txt: Not started, c.txt: Not started"
    );
    stage.close_dialog();
    // It stays one press away, also for who did not look.
    stage.press("said-all");
    assert!(lines(&mut stage).ends_with("c.txt: Not started"));
}

#[test]
fn an_archive_of_another_family_opens_its_app_or_its_properties() {
    let mut home = some_files();
    home.file(&docs("old.7z"), "application/x-7z-compressed", b"7z");
    let mut stage = Stage::of(home);
    stage.act(&["old.7z"], "i-archive");
    assert_eq!(stage.home.apps.len(), 1);
    let none = Refused::not_found("no app opens this");
    stage.home.refuses.push(("show", none, 1));
    stage.act(&["old.7z"], "i-archive");
    assert!(stage.words().contains("cannot extract 7z archives yet"));
    stage.close_dialog();
    stage.choose(&["backup.zip"]);
    assert!(!stage.items("item-menu").contains(&"i-archive".into()));
}

#[test]
fn the_exact_address_is_one_press_behind_the_properties() {
    let mut stage = Stage::of(some_files());
    stage.act(&["notes.md"], "i-properties");
    assert!(!stage.words().contains("localhost://"));
    stage.press("d-details");
    assert!(stage.words().contains(&docs("notes.md")));
    stage.press("d-details");
    assert!(!stage.words().contains("localhost://"));
}

#[test]
fn a_protected_file_is_repaired_from_its_menu() {
    let mut home = some_files();
    home.tree.get_mut(&docs("sea.png")).unwrap().more =
        json!({"sharing": "protected", "can": ["repair", "unpublish"]});
    let mut stage = Stage::of(home);
    stage.act(&["sea.png"], "i-repair");
    assert_eq!(stage.home.asked("repair").len(), 1);
    assert_eq!(stage.said(), "\"sea.png\" is shared again.");
}

#[test]
fn an_empty_folder_begins_with_the_way_to_fill_it() {
    let mut stage = Stage::of(Fake::new());
    assert!(matches!(
        stage.body(0, "start-add"),
        Some(Body::FileButton(_))
    ));
    stage.press("start-folder");
    stage.write_name("Plans");
    assert!(stage.body(0, "start-add").is_none());
    stage.go("Trash");
    assert!(stage.body(0, "start-add").is_none());
}

#[test]
fn what_is_not_shared_is_named_before_and_after() {
    let mut home = some_files();
    home.tree.get_mut(&docs("sea.png")).unwrap().shared = true;
    let mut stage = Stage::of(home);
    stage.home.slow = true;
    stage.act(&["Letters", "notes.md", "sea.png"], "i-share");
    let left = "Not included: \"Letters\" (a folder), \"sea.png\" (already shared).";
    assert_eq!(stage.said(), left);
    stage.home.finish();
    stage.settle();
    let shared = "Shared \"notes.md\" with your contacts.";
    assert_eq!(stage.said(), format!("{shared} {left}"));
    stage.home.slow = false;
    stage.choose(&["report.pdf"]);
    stage.act_on_row("Letters", "i-share");
    assert_eq!(
        stage.said(),
        "Select files to share. Folders cannot be shared."
    );
}

#[test]
fn what_a_person_bought_goes_to_home_and_not_into_a_preview() {
    let mut home = some_files();
    for name in ["Film.ddrm", "Book.DDRM"] {
        // Home keeps it as a small text, and the buyer has published nothing.
        home.file(&docs(name), "application/json", b"{}");
    }
    let mut stage = Stage::of(home);
    for name in ["Film.ddrm", "Book.DDRM"] {
        stage.open(name);
        assert_eq!(
            stage.home.asked("show").last().unwrap()["id"],
            docs(name).as_str()
        );
        assert_eq!(stage.dialog(), None, "{name}");
    }
}

#[test]
fn an_iphones_photo_opens_from_its_folder_where_home_draws_it() {
    let mut home = some_files();
    home.file(&docs("trip.heic"), "image/heic", b"x");
    home.draws_heic = true;
    let mut stage = Stage::of(home);
    stage.open("trip.heic");
    let shows = |stage: &Stage| matches!(stage.body(0, "d-picture"), Some(Body::Image(_)));
    assert!(shows(&stage), "nobody has been in Photos yet");
    stage.close_dialog();
    // Another Home does not draw it, and says so. One that does not answer says
    // nothing about the photo.
    let offers = "No app in Home opens this kind of file.";
    let mut home = some_files();
    home.file(&docs("trip.heic"), "image/heic", b"x");
    let mut other = Stage::of(home);
    let busy = Refused::new(
        elastos_capsule_os::v3::Why::Unavailable,
        "Home has no time right now.",
    );
    other.home.refuses.push(("photo-months", busy, 1));
    other.open("trip.heic");
    assert_eq!(
        (other.dialog(), other.said()),
        (
            None,
            "\"trip.heic\" could not be shown. Home has no time right now."
        )
    );
    other.open("trip.heic");
    assert!(other.words().contains(offers) && !shows(&other));
    other.close_dialog();
    // It learns to, and the next press asks it again.
    other.home.draws_heic = true;
    other.open("trip.heic");
    assert!(shows(&other));
    let asked = stage.home.asked("photo-months").len();
    stage.open("trip.heic");
    assert!(shows(&stage));
    assert_eq!(stage.home.asked("photo-months").len(), asked);
    // The photo before it is the next picture, not the file between them.
    stage.press("d-before");
    assert_eq!(stage.dialog(), Some("sea.png"));
    assert!(matches!(stage.body(0, "d-before"), Some(Body::Button(it)) if !it.enabled));
}

#[test]
fn a_mixed_choice_is_not_packed_without_a_part_of_it() {
    let mut stage = Stage::of(some_files());
    stage.choose(&["notes.md", "shortcut"]);
    let items = stage.items("item-menu");
    for item in ["i-zip", "i-tar", "i-compress"] {
        assert!(
            !items.contains(&item.into()),
            "{item} would leave the link out"
        );
    }
    stage.choose(&["notes.md", "Letters"]);
    assert!(stage.items("item-menu").contains(&"i-zip".into()));
}

#[test]
fn photos_are_found_by_their_month() {
    let mut home = Fake::new();
    for number in 0..30 {
        let name = format!("{ROOT}/Pictures/{number:02}.jpg");
        home.file(&name, "image/jpeg", b"x");
    }
    home.months = vec![("2026-12", 10), ("2026-09", 20)];
    let mut stage = Stage::of(home);
    stage.go("Photos");
    let months = stage.menu(0, "month-menu");
    let labels: Vec<_> = months.iter().map(|item| item.label.as_str()).collect();
    assert_eq!(labels, ["December 2026", "September 2026"]);
    stage.press("month-1");
    let Some(Body::Rows(rows)) = stage.body(0, "files") else {
        panic!()
    };
    assert_eq!(rows.show, Some(10));
    assert_eq!(stage.names_in(0).len(), 30);
}

#[test]
fn a_shared_file_has_a_name_that_is_safe_to_keep() {
    let link = "elastos://bafy1".to_string();
    let mut home = Fake::new();
    home.shared.insert(link.clone(), b"x".to_vec());
    let start = json!({"cid": "bafy1", "name": "../.profile", "size": 1});
    let mut stage = Stage::with(home, start);
    assert_eq!(stage.dialog(), Some("bafy1"));
    assert!(stage.words().contains(&link));
    stage.press("d-keep");
    assert!(stage.home.has(&format!("{ROOT}/Downloads/bafy1")));
}

#[test]
fn a_change_outside_the_open_folder_updates_the_search() {
    let mut stage = Stage::of(some_files());
    stage.press("find");
    stage.search("report");
    let file = format!("{ROOT}/Pictures/report 2.txt");
    stage.home.changed = json!([file]);
    stage.home.file(&file, "text/plain", b"new");
    stage.event(0, None, Happening::ServiceChanged("library".into()));
    assert_eq!(stage.names(), "report 2.txt report.pdf");
    stage.home.tree.remove(&file);
    stage.event(0, None, Happening::ServiceChanged("library".into()));
    assert_eq!(stage.names(), "report.pdf");
}

#[test]
fn a_late_failure_is_for_the_old_search_only() {
    let mut home = some_files();
    home.file(&format!("{ROOT}/Pictures/report 2.txt"), "text/plain", b"");
    let mut stage = Stage::of(home);
    stage.press("find");
    stage.home.slow = true;
    stage.search("sea");
    stage.search("report");
    stage.home.slow = false;
    let task = *stage.home.running.first().unwrap();
    let failure = elastos_capsule_os::v3::Ending::Failed(Refused::invalid("too long"));
    stage.home.end(task, failure);
    stage.settle();
    assert_eq!(stage.names(), "report 2.txt report.pdf");
}

#[test]
fn renaming_a_search_result_checks_names_in_its_own_folder() {
    let mut home = some_files();
    let before = format!("{ROOT}/Pictures/diary.md");
    home.file(&before, "text/plain", b"rain");
    let mut stage = Stage::of(home);
    stage.press("find");
    stage.search("diary");
    stage.act(&["diary.md"], "i-rename");
    stage.write_name("notes.md");
    assert_eq!(stage.dialog(), None);
    assert_eq!(
        stage.home.tree[&format!("{ROOT}/Pictures/notes.md")].bytes,
        b"rain"
    );
    assert_eq!(
        stage.home.tree[&docs("notes.md")].bytes,
        b"# Notes\r\nFirst"
    );
}

#[test]
fn the_type_printed_beside_a_file_finds_it() {
    let mut stage = Stage::of(some_files());
    stage.press("find");
    stage.search("packed files");
    assert_eq!(stage.names(), "backup.zip");
    stage.search("photo");
    assert_eq!(stage.names(), "sea.png");
}
