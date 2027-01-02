//! What a person does with files.

use elastos_capsule_os::v3::words::MAX_PART;
use elastos_capsule_os::v3::{Ending, Refused, Target, Why};

use super::*;

fn trash(name: &str) -> String {
    format!("{ROOT}/.Trash/{name}")
}

#[test]
fn delete_moves_to_trash_and_restore_brings_back_where_it_was() {
    let mut stage = Stage::of(some_files());
    stage.act(&["notes.md"], "i-trash");
    assert_eq!(stage.said(), "Moved \"notes.md\" to Trash.");
    stage.go("Trash");
    assert_eq!(stage.names(), "notes.md");
    stage.choose(&["notes.md"]);
    assert_eq!(
        stage.items("item-menu"),
        ["i-open", "i-restore", "i-delete", "i-properties"]
    );
    stage.act(&["notes.md"], "i-properties");
    assert!(stage.words().contains("Original location Documents"));
    stage.close_dialog();
    stage.act(&["notes.md"], "i-restore");
    assert_eq!(stage.said(), "Restored \"notes.md\".");
    assert!(stage.home.has(&docs("notes.md")));
    // Its folder is gone: Home puts it into Documents, and the person hears it.
    stage.home.file(&trash("lost.txt"), "text/plain", b"");
    stage.home.file(&trash("found.txt"), "text/plain", b"");
    stage.home.tree.get_mut(&trash("found.txt")).unwrap().was_in = Some(docs("Letters"));
    stage.press("m-refresh");
    stage.act(&["found.txt", "lost.txt"], "i-restore");
    assert_eq!(stage.said(), "Restored 2 items, 1 of them to Documents.");
    assert!(stage.home.has(&docs("Letters/found.txt")) && stage.home.has(&docs("lost.txt")));
}

#[test]
fn only_a_yes_to_home_deletes_for_good() {
    let mut home = some_files();
    for name in ["a", "b", "c"] {
        home.file(&trash(name), "text/plain", b"");
    }
    home.says_no = true;
    let mut stage = Stage::of(home);
    stage.go("Trash");
    stage.act(&["a", "b"], "i-delete");
    assert_eq!(
        (stage.names().as_str(), stage.said()),
        ("a b c", "Nothing was deleted.")
    );
    stage.press("empty");
    assert_eq!(
        (stage.names().as_str(), stage.said()),
        ("a b c", "Nothing was emptied.")
    );
    stage.home.says_no = false;
    stage.act(&["a"], "i-delete");
    assert_eq!(
        (stage.names().as_str(), stage.said()),
        ("b c", "Deleted \"a\".")
    );
    stage.press("empty");
    assert_eq!(
        (stage.names().as_str(), stage.said()),
        ("", "Emptied Trash (2 items).")
    );
    assert!(stage.body(0, "empty").is_none());
}

#[test]
fn files_move_into_a_folder_or_a_place_they_are_dropped_on() {
    let mut stage = Stage::of(some_files());
    stage.drop_on(&["notes.md", "sea.png"], "files", "Album");
    assert_eq!(stage.said(), "Moved 2 items to Documents / Album.");
    assert!(stage.home.has(&docs("Album/sea.png")));
    stage.drop_on(&["Album"], "files", "Album");
    assert_eq!(stage.said(), "It is there already.");
    stage.drop_on(&["report.pdf"], "places", "Pictures");
    assert!(stage.home.has(&format!("{ROOT}/Pictures/report.pdf")));
    stage.drop_on(&["backup.zip"], "places", "Trash");
    assert!(stage.home.has(&trash("backup.zip")));
    stage.drop_on(&["shortcut"], "places", "Spaces");
    assert_eq!(stage.said(), "Items cannot be put here.");
    // On a file there is nothing to put them into.
    let calls = stage.home.calls.len();
    stage.home.file(&docs("z.txt"), "text/plain", b"");
    stage.press("m-refresh");
    let after = stage.home.asked("move").len();
    stage.drop_on(&["shortcut"], "files", "z.txt");
    assert!(stage.home.calls.len() > calls && stage.home.asked("move").len() == after);
    stage.go("Trash");
    stage.drop_on(&["backup.zip"], "places", "Pictures");
    assert_eq!(stage.said(), "Restore this first. Then you can move it.");
}

#[test]
fn cut_copy_and_paste_say_what_stayed_behind() {
    let mut stage = Stage::of(some_files());
    stage.act(&["Letters", "notes.md"], "i-copy");
    assert_eq!(stage.said(), "Copied 2 items. Paste where you want it.");
    stage.open("Album");
    stage.press("m-paste");
    assert_eq!(stage.said(), "Copied 2 items to Documents / Album.");
    assert!(
        stage.home.has(&docs("Album/Letters/one.txt")) && stage.home.has(&docs("Letters/one.txt"))
    );
    // A copy can be pasted again, and gets a name of its own.
    stage.press("m-paste");
    assert!(stage.home.has(&docs("Album/notes 2.md")));
    stage.press("back");
    stage.act(&["Letters"], "i-cut");
    let paste = |stage: &Stage| stage.items("more-menu").contains(&"m-paste".into());
    assert!(!paste(&stage), "it is there already");
    stage.choose(&["Letters"]);
    assert!(!stage.items("item-menu").contains(&"i-paste".into()));
    stage.act(&["Album"], "i-paste");
    assert_eq!(stage.said(), "Moved \"Letters\" to Documents / Album.");
    stage.open("Album");
    assert!(!paste(&stage), "a cut is pasted once");
    stage.go("Pictures");
    assert!(!paste(&stage), "a cut is pasted once");
    stage.go("Documents");
    let links = json!({"object": null, "links_left": 2})
        .to_string()
        .into_bytes();
    stage.home.slow = true;
    stage.act(&["notes.md"], "i-trash");
    let task = *stage.home.running.first().unwrap();
    stage.home.tasks.insert(task, links);
    stage.home.end(task, Ending::Done(0));
    stage.settle();
    assert_eq!(
        stage.said(),
        "Moved \"notes.md\" to Trash. 2 links stayed in the old folder."
    );
}

#[test]
fn what_a_paste_could_not_move_waits_for_another_folder() {
    let mut home = some_files();
    home.folder(&docs("Album/Inside"));
    let mut stage = Stage::of(home);
    // A folder does not go into itself. The other two do, but one of them is
    // another file by now, and the last one Home does not move.
    stage.act(&["Album", "notes.md", "sea.png", "report.pdf"], "i-cut");
    let new = b"nobody cut this one";
    stage.home.file(&docs("notes.md"), "text/plain", new);
    stage.home.tree.get_mut(&docs("report.pdf")).unwrap().more = json!({"stays": true});
    stage.open("Album");
    stage.open("Inside");
    stage.press("m-paste");
    assert_eq!(
        stage.said(),
        "Moved 1 item to Documents / Album / Inside. 2 of 3 items could not be moved. \"notes.md\": It changed meanwhile. Cut it again. \"report.pdf\": Home cannot move this file. 1 item cannot go here and can be pasted elsewhere."
    );
    assert!(stage.bad() && stage.home.has(&docs("Album/Inside/sea.png")));
    assert_eq!(stage.home.tree[&docs("notes.md")].bytes, new);
    // What is left of the cut goes somewhere else, and only that.
    let more = json!({});
    stage.home.tree.get_mut(&docs("report.pdf")).unwrap().more = more;
    stage.go("Pictures");
    stage.press("m-paste");
    assert_eq!(stage.said(), "Moved 2 items to Pictures.");
    let there = |name: &str| format!("{ROOT}/Pictures/{name}");
    assert!(stage.home.has(&there("Album/Inside/sea.png")) && stage.home.has(&there("report.pdf")));
    assert!(stage.home.has(&docs("notes.md")) && stage.app.0.clip.is_none());
}

#[test]
fn what_is_cut_while_a_paste_runs_is_not_taken_away_by_its_end() {
    let mut stage = Stage::of(some_files());
    stage.act(&["notes.md"], "i-cut");
    stage.home.slow = true;
    stage.act(&["Album"], "i-paste");
    let paste = |stage: &Stage| stage.items("item-menu").contains(&"i-paste".into());
    stage.choose(&["Letters"]);
    assert!(!paste(&stage), "it is on its way");
    stage.act(&["sea.png"], "i-cut");
    stage.home.finish();
    stage.settle();
    assert_eq!(stage.said(), "Moved \"notes.md\" to Documents / Album.");
    stage.home.slow = false;
    stage.act(&["Letters"], "i-paste");
    assert!(stage.home.has(&docs("Letters/sea.png")));
}

#[test]
fn a_home_that_takes_one_at_a_time_is_asked_so() {
    let mut home = some_files();
    home.lacks.insert("ids");
    let mut stage = Stage::of(home);
    stage.act(&["Letters", "notes.md", "sea.png"], "i-trash");
    assert_eq!(stage.said(), "Moved 3 items to Trash.");
    assert_eq!(stage.home.asked("trash").len(), 4);
    stage.act(&["backup.zip", "report.pdf"], "i-trash");
    assert_eq!(stage.home.asked("trash").len(), 6, "it is not asked twice");
}

#[test]
fn what_did_not_go_is_named_with_its_reason() {
    let mut stage = Stage::of(some_files());
    stage.act(&["notes.md"], "i-share");
    assert_eq!(stage.said(), "Shared \"notes.md\" with your contacts.");
    stage.act(&["notes.md", "sea.png"], "i-trash");
    assert_eq!(
        stage.said(),
        "Moved 1 item to Trash. 1 of 2 items could not be moved to Trash. \"notes.md\": Stop sharing this file before deleting it."
    );
    assert!(stage.bad() && stage.home.has(&docs("notes.md")));
    stage.act(&["notes.md"], "i-trash");
    assert_eq!(
        stage.said(),
        "\"notes.md\" could not be moved to Trash. Stop sharing this file before deleting it."
    );
}

#[test]
fn a_file_is_shared_its_link_copied_and_taken_back() {
    let mut stage = Stage::of(some_files());
    stage.choose(&["notes.md", "Letters"]);
    assert!(stage.items("item-menu").contains(&"i-share".into()));
    stage.act(&["notes.md", "Letters"], "i-share");
    assert_eq!(
        stage.said(),
        "Shared \"notes.md\" with your contacts. Not included: \"Letters\" (a folder).",
        "a folder is not shared"
    );
    stage.choose(&["notes.md"]);
    stage.act(&["notes.md"], "i-link");
    // Home's page says when the clipboard has it.
    assert_eq!(stage.said(), "");
    assert!(stage.home.copied[0].starts_with("elastos://"));
    stage.act(&["notes.md"], "i-unshare");
    assert_eq!(
        stage.said(),
        "Stopped sharing \"notes.md\". Copies that others downloaded stay with them."
    );
    assert!(!stage.items("item-menu").contains(&"i-link".into()));
    // A shared file that lost its stored copy.
    let node = stage.home.tree.get_mut(&docs("notes.md")).unwrap();
    (node.shared, node.more) = (true, json!({"sharing": "broken"}));
    stage.press("m-refresh");
    stage.act(&["notes.md"], "i-repair");
    assert_eq!(
        stage.said(),
        "\"notes.md\" could not be shared again. Try again later."
    );
}

#[test]
fn the_link_is_that_of_the_row_whose_menu_it_was() {
    let mut stage = Stage::of(some_files());
    stage.act(&["notes.md", "report.pdf"], "i-share");
    let link = |stage: &Stage, name: &str| {
        let revision = stage.home.tree[&docs(name)].revision;
        format!("elastos://cid{revision}")
    };
    stage.choose(&["notes.md"]);
    stage.act_on_row("report.pdf", "i-link");
    assert_eq!(stage.said(), "");
    assert_eq!(stage.home.copied, [link(&stage, "report.pdf")]);
    // Nothing on the screen copies another one before Library hears of it.
    let items = stage.menu(0, "item-menu");
    assert!(items.iter().all(|item| item.copies.is_none()));
    stage.act_on_row("sea.png", "i-link");
    assert_eq!(
        stage.said(),
        "\"sea.png\" is not shared, so it has no link."
    );
    let row = stage.row("files", "notes.md");
    let what = Happening::RowPressed("files".into(), row, "i-link".into());
    stage.event(0, Some(99), what);
    assert_eq!(stage.said(), "Press Copy link once more.");
    assert_eq!(stage.home.copied.len(), 1);
    stage.act(&["notes.md"], "i-link");
    assert_eq!((stage.said(), stage.home.copied.len()), ("", 2));
}

#[test]
fn an_upload_goes_into_the_open_folder_and_shows_the_file() {
    let mut stage = Stage::of(some_files());
    stage.upload(&[("one.txt", b"1"), ("two.txt", b"22")]);
    assert_eq!((stage.said(), stage.chosen()), ("Uploaded 2 files.", 1));
    assert_eq!(stage.home.tree[&docs("two.txt")].bytes, b"22");
    stage.upload(&[("three.txt", b"")]);
    assert_eq!(stage.said(), "Uploaded \"three.txt\".");
    assert!(stage.body(0, "works").is_none());
}

/// Somebody who lets go of a choice while files come in wants nothing chosen.
/// What they do next would be done to the new file.
#[test]
fn an_upload_chooses_nothing_for_somebody_who_let_go_of_a_choice() {
    let mut let_go = 0;
    for moment in 0..20 {
        let mut stage = Stage::of(some_files());
        let row = stage.row("files", "sea.png");
        let begun = stage.home.steps + moment;
        for (at, rows) in [(begun, vec![row]), (begun + 1, Vec::new())] {
            let chosen = Happening::RowsChosen("files".into(), rows);
            stage.home.cues.push_back((at, chosen));
        }
        stage.upload(&[("late.txt", b"late")]);
        let expected: &[&str] = match stage.home.cues.len() {
            0 => &[],
            1 => &["sea.png"],
            _ => &["late.txt"],
        };
        assert_eq!(stage.chosen_names(), expected, "moment {moment}");
        let_go += usize::from(expected.is_empty());
    }
    assert!(let_go > 3, "the person let go {let_go} times meanwhile");
}

/// A window tells how the upload of a closed one ended. Its choice is its own,
/// also when the person has done as much in the one as in the other.
#[test]
fn an_upload_of_a_closed_window_takes_no_choice_of_another_one() {
    let mut stage = Stage::of(some_files());
    let documents = stage.row("places", "Documents");
    let window = Happening::RowPressed("places".into(), documents, "p-window".into());
    stage.event(0, None, window);
    assert_eq!(stage.home.titles[&1], "Documents");
    stage.choose(&["notes.md"]);
    let row = stage.row("files", "sea.png");
    let chosen = Happening::RowsChosen("files".into(), vec![row]);
    stage.event(1, None, chosen);
    stage.home.slow = true;
    let files = vec![stage.home.device_file("late.txt", b"late")];
    stage.event(1, None, Happening::FilesChosen("upload".into(), files));
    let done = |stage: &Stage, window: u32| stage.app.0.windows[&window].since;
    assert_eq!(done(&stage, 0), done(&stage, 1), "as much in both");
    stage.event(1, None, Happening::WindowClosed);
    let task = *stage.home.running.first().unwrap();
    stage.home.slow = false;
    let busy = Refused::unavailable("one moment");
    stage.home.end(task, Ending::Failed(busy));
    stage.settle();
    assert_eq!(stage.said(), "Uploaded \"late.txt\".");
    assert!(stage.names().contains("late.txt"));
    assert_eq!(stage.chosen_names(), ["notes.md"]);
}

#[test]
fn files_dropped_on_a_folder_go_there_and_others_into_the_open_one() {
    let mut stage = Stage::of(some_files());
    let drop = |stage: &mut Stage, name: &str, onto: Option<&str>| {
        let files = vec![stage.home.device_file(name, b"x")];
        let row = onto.map(|onto| stage.row("files", onto));
        stage.event(
            0,
            None,
            Happening::DroppedOn("files".into(), row, Dropped::Files(files)),
        );
    };
    drop(&mut stage, "a.txt", Some("Album"));
    drop(&mut stage, "b.txt", Some("notes.md"));
    drop(&mut stage, "c.txt", None);
    assert!(
        stage.home.has(&docs("Album/a.txt"))
            && stage.home.has(&docs("b.txt"))
            && stage.home.has(&docs("c.txt"))
    );
    // Trash takes only what was deleted, also when it is not open.
    let onto = stage.row("places", "Trash");
    let files = Dropped::Files(vec![stage.home.device_file("d.txt", b"x")]);
    let what = Happening::DroppedOn("places".into(), Some(onto), files);
    stage.event(0, None, what);
    assert_eq!(stage.said(), "Files cannot be put into Trash.");
    assert_eq!(stage.home.asked("keep").len(), 3);
    stage.go("Trash");
    drop(&mut stage, "d.txt", None);
    assert_eq!(stage.said(), "Files cannot be put here.");
}

#[test]
fn a_file_with_a_name_that_is_there_is_the_persons_decision() {
    let mut stage = Stage::of(some_files());
    let old = stage.home.tree[&docs("notes.md")].bytes.clone();
    stage.upload(&[("Notes.md", b"new")]);
    assert_eq!(stage.dialog(), Some("\"Notes.md\" is there already"));
    stage.close_dialog();
    assert_eq!(
        (stage.said(), stage.dialog()),
        ("Nothing was uploaded.", None)
    );
    assert_eq!(stage.home.asked("keep").len(), 0);
    stage.upload(&[("Notes.md", b"new")]);
    stage.press("d-both");
    assert_eq!(stage.home.tree[&docs("Notes 2.md")].bytes, b"new");
    assert_eq!(stage.home.tree[&docs("notes.md")].bytes, old);
    stage.upload(&[
        ("notes.md", b"newer"),
        ("sea.png", b"sea"),
        ("other.txt", b"o"),
    ]);
    assert_eq!(stage.dialog(), Some("2 of these names are there already"));
    stage.press("d-replace");
    assert_eq!(stage.home.tree[&docs("notes.md")].bytes, b"newer");
    assert_eq!(
        stage.home.tree[&trash("notes.md")].bytes,
        old,
        "nothing is lost"
    );
    assert!(stage.home.has(&trash("sea.png")));
    // A folder is not replaced by a file.
    stage.upload(&[("Album", b"x")]);
    assert!(stage.body(0, "d-replace").is_none());
    stage.press("d-both");
    assert_eq!(stage.home.tree[&docs("Album 2")].kind, "file");
}

#[test]
fn one_question_about_names_stands_at_a_time_and_none_is_lost() {
    let mut home = some_files();
    home.file(&docs("other.txt"), "text/plain", b"old");
    let mut stage = Stage::of(home);
    // The others come while the first still looks for names.
    for name in ["notes.md", "sea.png", "other.txt"] {
        let files = vec![stage.home.device_file(name, b"new")];
        let what = Happening::DroppedOn("files".into(), None, Dropped::Files(files));
        stage.home.event(0, None, what);
    }
    stage.settle();
    assert_eq!(stage.dialog(), Some("\"notes.md\" is there already"));
    assert!(
        stage.words().contains("Preparing 1 file"),
        "the others wait"
    );
    // Meanwhile one of the names becomes free, and nobody is asked for it.
    stage.home.tree.remove(&docs("sea.png"));
    stage.event(0, None, Happening::ServiceChanged("library".into()));
    stage.press("d-replace");
    assert_eq!(stage.dialog(), Some("\"other.txt\" is there already"));
    stage.press("d-both");
    assert_eq!(stage.home.tree[&docs("notes.md")].bytes, b"new");
    assert_eq!(stage.home.tree[&docs("other 2.txt")].bytes, b"new");
    assert_eq!(stage.home.tree[&docs("sea.png")].bytes, b"new");
    assert!(stage.app.0.jobs.is_empty() && stage.dialog().is_none());
    // A name that the person is writing stays in front, too.
    stage.press("n-folder");
    stage.upload(&[("sea.png", b"new")]);
    assert_eq!(stage.dialog(), Some("New folder"));
    stage.write_name("Plans");
    assert!(stage.home.has(&docs("Plans")));
    assert_eq!(stage.dialog(), Some("\"sea.png\" is there already"));
    stage.close_dialog();
    assert_eq!(stage.said(), "Nothing was uploaded.");
    assert!(stage.app.0.jobs.is_empty());
}

#[test]
fn a_name_that_somebody_took_a_moment_ago_is_not_written_over() {
    let mut stage = Stage::of(some_files());
    stage.home.file(&docs("plan.txt"), "text/plain", b"theirs");
    stage.upload(&[("plan.txt", b"mine")]);
    assert_eq!(stage.said(), "Uploaded \"plan 2.txt\".");
    assert_eq!(stage.home.tree[&docs("plan.txt")].bytes, b"theirs");
}

#[test]
fn an_upload_that_fails_leaves_the_old_file_where_it_was() {
    let mut stage = Stage::of(some_files());
    stage
        .home
        .refuses
        .push(("keep", Refused::invalid("Home did not take this file"), 1));
    let old = stage.home.tree[&docs("notes.md")].bytes.clone();
    stage.upload(&[("notes.md", b"new"), ("other.txt", b"o")]);
    stage.press("d-replace");
    assert_eq!(
        stage.said(),
        "Uploaded 1 file. 1 of 2 could not be uploaded. \"notes.md\": Home did not take this file. The old file is still there."
    );
    assert_eq!(stage.home.tree[&docs("notes.md")].bytes, old);
    assert!(!stage.home.has(&trash("notes.md")) && stage.home.has(&docs("other.txt")));
}

/// The disk of this Home, in Home's own words.
fn full() -> Refused {
    Refused::invalid("The disk of this Home is full. Make room on it, then try again.")
}

#[test]
fn a_file_waits_for_room_and_nobody_chooses_it_again() {
    let mut stage = Stage::of(some_files());
    stage.home.refuses.push(("keep", full(), 2));
    stage.upload(&[("notes.md", b"new"), ("other.txt", b"o")]);
    stage.press("d-replace");
    let button = |stage: &Stage, start: &str| {
        let mut all = stage.elements().iter().map(|it| it.id.clone());
        all.find(|id| id.starts_with(start))
    };
    assert!(stage.words().contains("There is not enough free space"));
    assert!(stage.words().contains("Storage"));
    assert!(stage.words().contains("The old file is still there."));
    assert!(stage.home.has(&docs("notes.md")) && !stage.home.has(&docs("other.txt")));
    // Nothing goes on by itself, whatever else happens in the window.
    stage.go("Pictures");
    stage.go("Documents");
    assert_eq!(stage.home.asked("keep").len(), 1);
    let again = button(&stage, "room-").unwrap();
    stage.press(&again);
    assert_eq!(stage.home.asked("keep").len(), 2, "there is no room yet");
    stage.press(&again);
    assert_eq!(stage.said(), "Uploaded 2 files.");
    assert_eq!(stage.home.tree[&docs("notes.md")].bytes, b"new");
    assert!(stage.home.has(&trash("notes.md")) && button(&stage, "full-").is_none());
    // Without this one the others go on.
    stage.home.refuses.push(("keep", full(), 1));
    stage.upload(&[("large.bin", b"large"), ("small.bin", b"s")]);
    let skip = button(&stage, "skip-").unwrap();
    stage.press(&skip);
    assert!(stage
        .said()
        .starts_with("Uploaded 1 file. 1 of 2 could not be uploaded."));
    assert!(stage.home.has(&docs("small.bin")) && !stage.home.has(&docs("large.bin")));
    // Or all of them end.
    stage.home.refuses.push(("keep", full(), 1));
    stage.upload(&[("a.bin", b"a"), ("b.bin", b"b")]);
    let stop = button(&stage, "stop-").unwrap();
    stage.press(&stop);
    assert!(
        stage.said().contains("Stopped. 0 of 2 are there."),
        "{}",
        stage.said()
    );
    assert!(!stage.home.has(&docs("b.bin")) && stage.app.0.jobs.is_empty());
}

/// Home ends Library with its first window. By then a file that is replaced has
/// its name back, at whatever moment the person closes.
#[test]
fn closing_library_leaves_no_replacement_half_done() {
    let run = |at: Option<usize>| {
        let mut stage = Stage::of(some_files());
        stage.upload(&[("notes.md", b"new"), ("other.md", b"more")]);
        let begun = stage.home.steps;
        if let Some(at) = at {
            stage.home.cues = [(begun + at, Happening::WindowClosed)].into();
        }
        stage.press("d-replace");
        (stage.home.steps - begun, stage)
    };
    let (all, _) = run(None);
    assert!(all > 8, "{all}");
    for at in 1..all {
        let (_, stage) = run(Some(at));
        let there = |name: &str| stage.home.tree.get(&docs(name)).map(|it| &it.bytes[..]);
        assert_eq!(there("notes.md"), Some(&b"new"[..]), "closed at {at}");
        assert_eq!(there("other.md"), Some(&b"more"[..]), "closed at {at}");
        assert_eq!(there("notes 2.md"), None, "closed at {at}");
    }
}

/// Home needs long for the move to Trash, and then there is no time for anything
/// new. The new file takes the free name all the same.
#[test]
fn a_replaced_file_gets_its_name_when_home_is_slow_at_the_end() {
    let busy = || Refused::unavailable("Not now.");
    for (long, refuses) in [(14_900, 0), (16_000, 0), (16_000, 1)] {
        let mut stage = Stage::of(some_files());
        stage.home.takes = [("trash", long)].into();
        stage.home.refuses.push(("rename", busy(), refuses));
        stage.upload(&[("notes.md", b"new"), ("other.md", b"more")]);
        stage.home.cues = [(stage.home.steps + 1, Happening::WindowClosed)].into();
        stage.press("d-replace");
        let there = |name: &str| stage.home.tree.get(&docs(name)).map(|it| &it.bytes[..]);
        assert_eq!(there("notes.md"), Some(&b"new"[..]), "{long} {refuses}");
        assert_eq!(there("notes 2.md"), None, "{long} {refuses}");
        assert!(stage.home.has(&trash("notes.md")));
        assert!(stage.home.rested < 19_000, "{}", stage.home.rested);
    }
    // Home that never gives the name does not hold Library for ever.
    let mut stage = Stage::of(some_files());
    stage.home.takes = [("trash", 16_000)].into();
    stage.home.refuses.push(("rename", busy(), 1_000));
    stage.upload(&[("notes.md", b"new")]);
    stage.home.cues = [(stage.home.steps + 1, Happening::WindowClosed)].into();
    stage.press("d-replace");
    assert!(stage.home.rested < 20_000, "{}", stage.home.rested);
}

/// While Library closes, what Home says no to is tried again, gets another name
/// or ends the work, as it does with an open window.
#[test]
fn closing_library_hears_why_home_did_not_do_it() {
    let closes = |refuses: Option<Refused>, operation: &'static str| {
        let mut stage = Stage::of(some_files());
        (stage.home.slow, stage.home.slow_until) = (true, Some(1_000));
        if let Some(refused) = refuses {
            stage.home.refuses.push((operation, refused, 1));
        }
        stage
    };
    let busy = Refused::unavailable("Not now.");
    let taken = Refused::new(Why::Conflict, "This name is taken.");
    for (refused, name) in [(busy, "one.txt"), (taken, "one 2.txt")] {
        let mut stage = closes(Some(refused), "keep");
        stage.upload(&[("one.txt", b"1")]);
        stage.event(0, None, Happening::WindowClosed);
        assert!(stage.home.has(&docs(name)), "{name}");
    }
    // The person said no to the first of two, and nobody asks for the second.
    let mut stage = closes(Some(Refused::denied("the person said no")), "trash");
    stage.app.0.lacks.insert("ids");
    stage.act(&["notes.md", "sea.png"], "i-trash");
    stage.event(0, None, Happening::WindowClosed);
    assert!(stage.home.has(&docs("notes.md")) && stage.home.has(&docs("sea.png")));
}

#[test]
fn closing_library_waits_for_what_home_still_does_and_not_for_ever() {
    for (ends, there) in [(Some(6_000), true), (None, false)] {
        let mut stage = Stage::of(some_files());
        (stage.home.slow, stage.home.slow_until) = (true, ends);
        stage.upload(&[("one.txt", b"1"), ("two.txt", b"2")]);
        stage.event(0, None, Happening::WindowClosed);
        assert_eq!(stage.home.has(&docs("one.txt")), there);
        assert_eq!(stage.home.has(&docs("two.txt")), there);
        // Home waits 20 seconds.
        assert!(stage.home.rested < 16_000, "{}", stage.home.rested);
    }
    // The same for a move to Trash.
    let mut stage = Stage::of(some_files());
    (stage.home.slow, stage.home.slow_until) = (true, Some(6_000));
    stage.act(&["notes.md", "sea.png"], "i-trash");
    stage.event(0, None, Happening::WindowClosed);
    assert!(stage.home.has(&trash("notes.md")) && stage.home.has(&trash("sea.png")));
    // Another window closes: Library goes on, so nobody waits.
    let mut stage = Stage::of(some_files());
    stage.act(&["Letters"], "i-window");
    stage.home.slow = true;
    stage.upload(&[("one.txt", b"1")]);
    stage.event(1, None, Happening::WindowClosed);
    assert_eq!(stage.home.rested, 0);
    // A download has no page any more, so nothing of it is read in vain.
    let mut stage = Stage::of(some_files());
    let large = vec![7; 4 * MAX_PART];
    stage.home.file(&docs("large.bin"), "application/x", &large);
    stage.event(0, None, Happening::ServiceChanged("library".into()));
    let closes = (stage.home.steps + 12, Happening::WindowClosed);
    stage.home.cues.push_back(closes);
    stage.act(&["large.bin"], "i-download");
    assert!(stage.home.cues.is_empty() && stage.home.saved.is_empty());
    // Nothing is under way, or only a look: Library is done at once.
    let mut stage = Stage::of(some_files());
    stage.home.slow = true;
    stage.started(json!({"find": "sea"}));
    stage.event(0, None, Happening::WindowClosed);
    assert_eq!(stage.home.rested, 0);
}

/// A download goes through the open page, so nothing can finish it later. The
/// person reads that while it can still help them.
#[test]
fn work_that_ends_with_library_says_so_while_it_is_under_way() {
    let says = |stage: &Stage| {
        stage
            .words()
            .contains("Keep Library open until this is done.")
    };
    let mut stage = Stage::of(some_files());
    assert!(!says(&stage));
    stage.home.slow = true;
    stage.act(&["notes.md", "sea.png"], "i-zip");
    assert!(says(&stage));
    stage.home.finish();
    stage.home.slow = false;
    stage.settle();
    assert!(!says(&stage), "{}", stage.words());
}

#[test]
fn a_file_that_waits_for_room_outlives_its_window() {
    let mut stage = Stage::of(some_files());
    stage.act(&["Letters"], "i-window");
    stage.home.refuses.push(("keep", full(), 1));
    let files = vec![stage.home.device_file("late.txt", b"late")];
    stage.event(1, None, Happening::FilesChosen("upload".into(), files));
    stage.event(1, None, Happening::WindowClosed);
    let again = stage
        .elements()
        .iter()
        .find(|it| it.id.starts_with("room-"));
    let again = again.expect("the other window asks").id.clone();
    stage.press(&again);
    assert!(stage.home.has(&docs("Letters/late.txt")));
}

/// The old file goes to Trash before the new one gets its name. Nobody sees that:
/// the row stays, and a press on it at any moment does what it says.
#[test]
fn a_file_that_is_replaced_can_be_chosen_and_opened_at_every_moment() {
    let run = |at: Option<(usize, usize)>| {
        let mut stage = Stage::of(some_files());
        stage.choose(&["sea.png"]);
        stage.upload(&[("notes.md", b"new")]);
        let row = stage.row("files", "notes.md");
        stage.home.tells = true;
        let begun = stage.home.steps;
        if let Some((choice, press)) = at {
            let chosen = Happening::RowsChosen("files".into(), vec![row]);
            stage.home.cues.push_back((begun + choice, chosen));
            let open = Happening::Pressed("one-open".into());
            stage.home.cues.push_back((begun + choice + press, open));
        }
        stage.press("d-replace");
        let calls = stage.home.steps - begun;
        (stage, calls)
    };
    let (quiet, calls) = run(None);
    assert_eq!(quiet.said(), "Uploaded \"notes.md\".");
    assert!(calls > 10, "{calls}");
    for choice in 1..=calls {
        for press in 0..=6 {
            let (mut stage, _) = run(Some((choice, press)));
            let when = format!("chosen at {choice} of {calls}, pressed {press} later");
            // The work may be over before the press.
            if let Some((_, late)) = stage.home.cues.pop_back() {
                stage.home.cues.clear();
                assert_eq!(late, Happening::Pressed("one-open".into()), "{when}");
                stage.press("one-open");
            }
            assert_eq!(stage.home.lost, Vec::<String>::new(), "{when}");
            assert_eq!(stage.dialog(), Some("notes.md"), "{when}: {}", stage.said());
            assert_eq!(stage.chosen(), 1, "{when}");
            let text = &stage.home.texts[&(0, "d-text".into())];
            assert!(
                ["new", "# Notes\nFirst"].contains(&text.as_str()),
                "{when}: {text:?}"
            );
            stage.close_dialog();
            stage.press("one-open");
            assert_eq!(stage.home.texts[&(0, "d-text".into())], "new", "{when}");
        }
    }
}

/// The old file is in Trash. Only the last rename needs more room.
fn waiting_to_rename() -> (Stage, String) {
    let mut stage = Stage::of(some_files());
    stage.home.refuses.push(("rename", full(), 1));
    stage.upload(&[("notes.md", b"new")]);
    stage.press("d-replace");
    assert!(!stage.home.has(&docs("notes.md")));
    assert!(stage.home.has(&trash("notes.md")));
    let again = stage
        .elements()
        .iter()
        .find(|it| it.id.starts_with("room-"))
        .unwrap()
        .id
        .clone();
    (stage, again)
}

#[test]
fn download_during_the_last_rename_gets_the_new_bytes() {
    let (mut stage, again) = waiting_to_rename();
    // Both presses arrive before the next step. Download usually goes first.
    let row = stage.row("files", "notes.md");
    assert!(stage.items("item-menu").contains(&"i-download".into()));
    let press = stage.home.press();
    stage.home.event(0, Some(press), Happening::Pressed(again));
    let download = stage.home.press();
    stage.event(
        0,
        Some(download),
        Happening::RowPressed("files".into(), row, "i-download".into()),
    );
    assert_eq!(stage.home.asked("open").len(), 1);
    assert_eq!(stage.home.saved[0].1, b"new");
    assert_eq!(
        stage.home.tree[&trash("notes.md")].bytes,
        b"# Notes\r\nFirst"
    );
}

#[test]
fn only_actions_on_the_missing_row_wait_for_room() {
    for (action, operation) in [
        ("i-open", "open"),
        ("i-download", "open"),
        ("i-zip", "pack"),
        ("i-tar", "pack"),
        ("i-trash", "trash"),
        ("i-properties", "look"),
    ] {
        let (mut stage, again) = waiting_to_rename();
        let before = stage.home.asked(operation).len();
        if operation == "pack" {
            stage.act(&["sea.png", "notes.md"], action);
        } else {
            stage.act(&["notes.md"], action);
        }
        assert_eq!(stage.home.asked(operation).len(), before, "{action}");
        assert!(!stage.app.0.has_work(), "{action}");
        stage.act(&["report.pdf"], "i-download");
        assert_eq!(stage.home.saved[0].1, vec![7; 3_000]);
        stage.press(&again);
        assert_eq!(stage.home.tree[&docs("notes.md")].bytes, b"new");
        match action {
            "i-download" => assert_eq!(stage.home.saved[1].1, b"new"),
            "i-zip" | "i-tar" => assert_eq!(stage.home.saved[1].1, b"packed"),
            // The old revision cannot delete its replacement.
            "i-trash" => assert_eq!(stage.home.asked("trash").len(), 2),
            _ => {}
        }
    }
}

/// The first name waits behind the upload, and the row is another file by then.
/// Its refusal says nothing about the name that the person writes now.
#[test]
fn a_refusal_of_one_name_leaves_the_next_one() {
    for sent in [false, true] {
        let (mut stage, again) = waiting_to_rename();
        stage.act(&["notes.md"], "i-rename");
        stage.write_name("Alpha.md");
        stage.close_dialog();
        stage.press("n-folder");
        if sent {
            stage.home.refuses.push(("make-folder", full(), 1));
            stage.write_name("Beta");
        } else {
            let typed = Happening::Typed("d-name".into(), "Beta".into());
            stage.event(0, None, typed);
        }
        let problem = stage.field("d-name").1.to_string();
        assert_eq!(problem.is_empty(), !sent);
        stage.press(&again);
        assert_eq!(stage.dialog(), Some("New folder"));
        assert_eq!(stage.field("d-name"), ("Beta", problem.as_str()));
        assert!(!stage.home.has(&docs("Alpha.md")), "Home refused the first");
        stage.write_name("Beta");
        assert_eq!(stage.dialog(), None);
        assert!(stage.home.has(&docs("Beta")));
    }
}

/// The person is quicker than Home: the dialog of the next name is there before
/// the first name has its answer.
#[test]
fn an_answer_about_one_name_does_not_close_the_next_one() {
    let mut stage = Stage::of(some_files());
    stage.act(&["report.pdf"], "i-rename");
    let value = FormValue {
        id: "d-name".into(),
        value: Written::Text("Alpha.pdf".into()),
    };
    let sent = Happening::FormSent("d-form".into(), vec![value]);
    stage.home.event(0, None, sent);
    stage.home.event(0, None, Happening::Left("dialog".into()));
    stage.event(0, None, Happening::Pressed("n-folder".into()));
    assert!(stage.home.has(&docs("Alpha.pdf")));
    assert_eq!(stage.dialog(), Some("New folder"));
    stage.write_name("Beta");
    assert_eq!(stage.dialog(), None);
    assert!(stage.home.has(&docs("Beta")));
}

#[test]
fn wherever_a_replacement_ends_both_files_are_there_and_the_person_hears_where() {
    let stage = |operation: &'static str, refused: Refused, times| {
        let mut stage = Stage::of(some_files());
        stage.home.refuses.push((operation, refused, times));
        stage.upload(&[("notes.md", b"new")]);
        stage.press("d-replace");
        stage
    };
    let old = some_files().tree[&docs("notes.md")].bytes.clone();
    // The old one does not go: somebody shares it, or it changed.
    let shared = Refused::invalid("Stop sharing this file before deleting it.");
    let kept = stage("trash", shared, 1);
    assert_eq!(
        kept.said(),
        "1 of 1 could not be uploaded. \"notes.md\": Stop sharing this file before deleting it. The old file is still there. The new one is beside it as \"notes 2.md\"."
    );
    assert_eq!(kept.home.tree[&docs("notes.md")].bytes, old);
    assert_eq!(kept.home.tree[&docs("notes 2.md")].bytes, b"new");
    let changed = stage("trash", Refused::conflict("rev"), 1);
    assert!(changed.said().contains("The old file changed meanwhile."));
    // The new one does not get its name.
    let named = stage("rename", Refused::conflict("the name is taken"), 1);
    assert!(named
        .said()
        .ends_with("The old file is in Trash. The new one is there as \"notes 2.md\"."));
    assert_eq!(named.home.tree[&docs("notes 2.md")].bytes, b"new");
    assert_eq!(named.home.tree[&trash("notes.md")].bytes, old);
    // A Home that is busy between two steps is asked again, and it all ends well.
    for (operation, refused) in [
        ("trash", Refused::unavailable("one moment")),
        ("trash", Refused::not_found("it is gone")),
        ("rename", Refused::unavailable("one moment")),
    ] {
        let done = stage(operation, refused, 1);
        let new = done.home.tree.get(&docs("notes.md"));
        assert_eq!((done.said(), done.bad()), ("Uploaded \"notes.md\".", false));
        assert_eq!(new.unwrap().bytes, b"new", "{operation}");
        assert!(!done.home.has(&docs("notes 2.md")));
    }
}

#[test]
fn a_shared_file_is_not_offered_for_replacement() {
    for (more, why) in [
        (json!({"shared": true}), "stop sharing it first"),
        (json!({"sharing": "document"}), "stop sharing it first"),
        (
            json!({}),
            "could not check whether something here is shared",
        ),
    ] {
        let mut home = some_files();
        home.unsure = why.starts_with("could");
        home.tree.get_mut(&docs("notes.md")).unwrap().more = more;
        let mut stage = Stage::of(home);
        stage.upload(&[("Notes.md", b"new")]);
        assert!(stage.body(0, "d-replace").is_none(), "{why}");
        assert!(stage.words().contains(why), "{}", stage.words());
        stage.press("d-both");
        assert_eq!(stage.home.tree[&docs("Notes 2.md")].bytes, b"new");
    }
}

#[test]
fn a_document_that_an_earlier_release_published_is_shown_and_taken_back() {
    let mut home = some_files();
    let published = json!({
        "sharing": "document", "can": ["rename", "move", "trash", "publish", "unpublish"],
    });
    home.tree.get_mut(&docs("notes.md")).unwrap().more = published;
    let mut stage = Stage::of(home);
    let says = |stage: &mut Stage| {
        let row = stage.row("files", "notes.md");
        let (_, rows) = &stage.home.rows[&(0, "files".into())];
        let row = rows.values().find(|other| other.key == row).unwrap();
        row.badges.iter().any(|badge| badge.label == "Published")
    };
    assert!(says(&mut stage));
    stage.act(&["notes.md"], "i-properties");
    assert!(stage.words().contains("choose Unpublish in its menu"));
    stage.close_dialog();
    // Until then it keeps its name and place, and the person hears the way out.
    let kept =
        "This document is still published. Unpublish it before you rename, move or delete it.";
    stage
        .home
        .refuses
        .push(("trash", Refused::invalid(kept), 1));
    stage.act(&["notes.md"], "i-trash");
    assert!(stage.said().ends_with(kept));
    // A look that failed takes nothing back that was known, and says so.
    stage.home.unsure = true;
    stage.home.tree.get_mut(&docs("notes.md")).unwrap().more = json!({});
    stage.press("m-refresh");
    assert!(says(&mut stage));
    assert!(stage
        .words()
        .contains("could not check which documents are still published"));
    stage.choose(&["notes.md"]);
    let menu = stage.menu(0, "item-menu");
    let item = menu.iter().find(|item| item.id == "i-unshare").unwrap();
    assert_eq!(item.label, "Unpublish");
    stage.home.unsure = false;
    stage.act(&["notes.md"], "i-unshare");
    assert_eq!(
        stage.said(),
        "Unpublished \"notes.md\". Copies that others downloaded stay with them."
    );
    assert!(!says(&mut stage) && stage.body(0, "unsure").is_none());
    // Home says that it is taken back. A look that fails after that does not
    // bring the mark back, and claims nothing in its place.
    let published = json!({"sharing": "document", "can": ["trash", "publish", "unpublish"]});
    stage.home.tree.get_mut(&docs("notes.md")).unwrap().more = published;
    stage.press("m-refresh");
    assert!(says(&mut stage));
    stage.home.unsure = true;
    stage.home.tree.get_mut(&docs("notes.md")).unwrap().more = json!({});
    stage.act(&["notes.md"], "i-unshare");
    assert!(stage.said().starts_with("Unpublished \"notes.md\"."));
    assert!(!says(&mut stage), "{}", stage.words());
    stage.choose(&["notes.md"]);
    assert!(!stage.items("item-menu").contains(&"i-unshare".into()));
}

#[test]
fn what_home_could_not_check_is_not_called_private() {
    let mut home = some_files();
    home.file(&format!("{ROOT}/Pictures/plan.md"), "text/markdown", b"");
    let mut stage = Stage::of(home);
    stage.act(&["notes.md"], "i-properties");
    assert!(stage.words().contains("Sharing Private"));
    stage.close_dialog();
    stage.home.unsure = true;
    let unknown = "Sharing Library could not check whether it is published.";
    stage.act(&["notes.md"], "i-properties");
    assert!(stage.words().contains(unknown), "{}", stage.words());
    stage.close_dialog();
    // The same for a file that the search found in another folder.
    stage.press("find");
    stage.search("plan");
    stage.act(&["plan.md"], "i-properties");
    assert!(stage.words().contains(unknown), "{}", stage.words());
    stage.close_dialog();
    let all = "could not check which documents are still published";
    assert!(stage.words().contains(all));
    // What Home said before a look failed is still known.
    let mut home = some_files();
    let published = json!({"sharing": "document", "can": ["trash", "publish", "unpublish"]});
    home.tree.get_mut(&docs("notes.md")).unwrap().more = published;
    let mut stage = Stage::of(home);
    stage.home.unsure = true;
    stage.home.tree.get_mut(&docs("notes.md")).unwrap().more = json!({});
    stage.act(&["notes.md"], "i-properties");
    assert!(stage.words().contains("Sharing Published."));
}

#[test]
fn who_has_a_file_alone_is_named_and_keeps_it() {
    let mut home = some_files();
    let people = json!({"shared": true, "shared_with": ["Ada", "Bo"]});
    home.tree.get_mut(&docs("notes.md")).unwrap().more = people;
    let alone = json!({"shared_with": ["Ada"]});
    home.tree.get_mut(&docs("sea.png")).unwrap().more = alone;
    let mut stage = Stage::of(home);
    stage.act(&["sea.png"], "i-properties");
    assert!(stage.words().contains("Sharing Shared with Ada"));
    stage.close_dialog();
    stage.act(&["notes.md"], "i-unshare");
    assert_eq!(
        stage.said(),
        "Stopped sharing \"notes.md\". Still shared with Ada, Bo. Copies that others downloaded stay with them."
    );
}

#[test]
fn a_name_from_a_mac_is_the_name_that_is_there() {
    let mut home = some_files();
    home.file(&docs("Übung.txt"), "text/plain", b"old");
    let mut stage = Stage::of(home);
    stage.upload(&[("U\u{308}bung.txt", b"new")]);
    assert!(stage.dialog().unwrap().ends_with("is there already"));
    stage.press("d-both");
    assert_eq!(stage.home.tree[&docs("Übung 2.txt")].bytes, b"new");
}

#[test]
fn empty_trash_takes_what_the_question_named_and_nothing_that_came_later() {
    let mut home = some_files();
    home.file(&trash("old"), "text/plain", b"");
    let mut stage = Stage::of(home);
    stage.go("Trash");
    stage.home.slow = true;
    stage.press("empty");
    // The question stands there while another window deletes one more.
    stage.home.file(&trash("later"), "text/plain", b"");
    stage.home.finish();
    stage.settle();
    assert_eq!(
        stage.said(),
        "Trash changed meanwhile, so Home asks once more."
    );
    assert_eq!(stage.names(), "later old", "nobody told Library of it");
    assert!(stage.home.has(&trash("old")) && stage.home.has(&trash("later")));
    let asked: Vec<_> = stage
        .home
        .asked("empty-trash")
        .into_iter()
        .cloned()
        .collect();
    assert_ne!(asked[0]["revision"], asked.last().unwrap()["revision"]);
    stage.home.finish();
    stage.settle();
    assert_eq!(stage.said(), "Emptied Trash (2 items).");
    // Somebody else was faster.
    stage.home.file(&trash("last"), "text/plain", b"");
    stage.press("m-refresh");
    stage.home.slow = false;
    stage.home.tree.remove(&trash("last"));
    stage.press("empty");
    assert_eq!((stage.said(), stage.bad()), ("Trash is empty.", false));
}

#[test]
fn a_part_that_an_earlier_try_left_is_named_with_its_place() {
    let mut stage = Stage::of(some_files());
    let also = json!({docs("Album/notes.md"): [format!("{ROOT}/Pictures/notes.md")]});
    let answer = json!({"object": {"id": docs("Album/notes.md")}, "also": also});
    stage.home.nonsense.insert("move", answer);
    stage.drop_on(&["notes.md"], "files", "Album");
    assert_eq!(
        stage.said(),
        "Moved \"notes.md\" to Documents / Album. An earlier try with \"notes.md\" was stopped. If something is missing, look in Pictures / notes.md too."
    );
}

#[test]
fn a_home_without_the_folder_upload_asks_for_the_place_of_each_file() {
    let mut home = some_files();
    home.lacks.insert("keep");
    let mut stage = Stage::of(home);
    stage.upload(&[("a.txt", b"a"), ("b.txt", b"")]);
    assert_eq!(stage.said(), "Home asks for the place of each file.");
    for _ in 0..2 {
        let screen = stage.elements();
        let save = screen
            .iter()
            .find(|it| it.id.starts_with("save-"))
            .unwrap()
            .id
            .clone();
        stage.press(&save);
    }
    assert_eq!(stage.said(), "Kept \"b.txt\".");
    assert!(
        stage.home.has(&format!("{ROOT}/Pictures/a.txt"))
            && stage.home.has(&format!("{ROOT}/Pictures/b.txt"))
    );
    assert!(stage
        .home
        .saved
        .iter()
        .all(|(file, _)| matches!(file.target, Target::Library)));
}

#[test]
fn a_download_brings_every_byte() {
    let mut home = some_files();
    let large: Vec<u8> = (0..2_500_000u32).map(|at| at as u8).collect();
    home.file(&docs("large.bin"), "", &large);
    home.file(&docs("empty.txt"), "text/plain", b"");
    let mut stage = Stage::of(home);
    stage.act(&["large.bin"], "i-download");
    assert_eq!(stage.said(), "Downloaded \"large.bin\".");
    stage.act(&["empty.txt"], "i-download");
    let saved = &stage.home.saved;
    assert!(saved[0].1 == large && saved[0].0.media_type == "application/octet-stream");
    assert_eq!(
        (saved[1].0.name.as_str(), saved[1].1.len()),
        ("empty.txt", 0)
    );
}

#[test]
fn a_download_whose_press_is_too_old_asks_for_another_one() {
    let mut stage = Stage::of(some_files());
    let row = stage.row("files", "report.pdf");
    stage.event(
        0,
        Some(99),
        Happening::RowPressed("files".into(), row, "i-download".into()),
    );
    assert!(stage.words().contains("report.pdf  is ready."));
    let id = |stage: &Stage, start: &str| {
        stage
            .elements()
            .iter()
            .find(|it| it.id.starts_with(start))
            .unwrap()
            .id
            .clone()
    };
    let save = id(&stage, "save-");
    stage.press(&save);
    assert_eq!(
        (stage.said(), stage.home.saved.len()),
        ("Downloaded \"report.pdf\".", 1)
    );
    let row = stage.row("files", "report.pdf");
    stage.event(
        0,
        None,
        Happening::RowPressed("files".into(), row, "i-download".into()),
    );
    assert_eq!(
        stage.home.asked("open").len(),
        1,
        "Home opens the file once the person has pressed"
    );
    let stop = id(&stage, "stop-");
    stage.press(&stop);
    assert_eq!(
        (stage.said(), stage.home.saved.len()),
        ("Stopped. \"report.pdf\" was not saved.", 1)
    );
    assert!(stage.body(0, "works").is_none());
}

#[test]
fn a_file_that_changes_while_it_is_read_is_not_half_saved() {
    let mut stage = Stage::of(some_files());
    stage
        .home
        .refuses
        .push(("read-file", Refused::conflict("the file changed"), 1));
    stage.act(&["report.pdf"], "i-download");
    assert_eq!(
        stage.said(),
        "\"report.pdf\" could not be downloaded. This changed in the meantime. Try again."
    );
    assert!(stage.home.saves.is_empty() && stage.home.saved.is_empty());
}

#[test]
fn folders_and_many_files_come_as_one_file() {
    let mut stage = Stage::of(some_files());
    stage.act(&["Letters"], "i-tar");
    assert_eq!(stage.said(), "Downloaded \"Documents.tar.gz\".");
    stage.act(&["Letters", "notes.md"], "i-zip");
    assert_eq!(
        stage.home.asked("pack")[1]["ids"].as_array().unwrap().len(),
        2
    );
    assert_eq!(stage.home.saved[1].1, b"packed");
    assert!(!stage.home.has(&docs("Letters.zip")));
}

#[test]
fn download_as_zip_is_not_offered_for_files_in_two_folders() {
    let mut stage = Stage::of(some_files());
    stage.press("find");
    stage.search("t");
    stage.choose(&["notes.md", "one.txt"]);
    let items = stage.items("item-menu");
    assert!(
        !items.iter().any(|item| item == "i-zip" || item == "i-tar"),
        "Home packs one folder at a time: {items:?}"
    );
    // A menu from before the second one was chosen can still be pressed.
    let (row, press) = (stage.row("files", "notes.md"), stage.home.press());
    stage.event(
        0,
        Some(press),
        Happening::RowPressed("files".into(), row, "i-zip".into()),
    );
    assert_eq!(stage.said(), "This cannot be downloaded as one file.");
    assert!(stage.home.asked("pack").is_empty());
}

#[test]
fn a_home_that_cannot_pack_makes_the_zip_in_the_folder_and_says_so() {
    let mut home = some_files();
    home.lacks.insert("pack");
    let mut stage = Stage::of(home);
    stage.act(&["Letters"], "i-zip");
    assert_eq!(
        stage.said(),
        "Downloaded \"Letters.zip\". It also stays in this folder."
    );
    assert!(stage.home.has(&docs("Letters.zip")) && stage.home.saved.len() == 1);
    stage.choose(&["Album"]);
    assert!(!stage.items("item-menu").contains(&"i-tar".into()));
}

#[test]
fn files_are_compressed_and_archives_taken_apart() {
    let mut stage = Stage::of(some_files());
    stage.act(&["notes.md", "sea.png"], "i-compress");
    assert_eq!(stage.said(), "Compressed 2 items into \"Archive.zip\".");
    assert_eq!(stage.home.asked("compress").len(), 1);
    stage.act(&["backup.zip"], "i-extract");
    assert_eq!(stage.said(), "Extracted \"backup.zip\" into \"backup\".");
    assert_eq!(stage.chosen(), 1);
}

#[test]
fn a_picture_and_a_text_are_shown_in_front_of_the_folder() {
    let mut stage = Stage::of(some_files());
    stage.open("sea.png");
    assert_eq!(stage.dialog(), Some("sea.png"));
    assert!(matches!(stage.body(0, "d-picture"), Some(Body::Image(_))));
    stage.press("d-properties");
    assert!(stage.words().contains("Type image/png") && stage.words().contains("Sharing Private"));
    stage.close_dialog();
    stage.open("notes.md");
    assert_eq!(stage.home.texts[&(0, "d-text".into())], "# Notes\nFirst");
    assert!(
        matches!(stage.body(0, "d-loading"), Some(Body::Status(status)) if status.text.is_empty())
    );
    stage.press("d-download");
    assert_eq!(stage.home.saved[0].1, b"# Notes\r\nFirst");
}

#[test]
fn download_while_a_text_is_opening_does_not_leave_it_loading() {
    let mut home = Fake::new();
    let text = "word ".repeat(40_000);
    home.file(&docs("long.txt"), "text/plain", text.as_bytes());
    let mut stage = Stage::of(home);
    let begun = stage.home.steps;
    for at in begun + 1..begun + 80 {
        stage
            .home
            .cues
            .push_back((at, Happening::Pressed("d-download".into())));
    }
    stage.open("long.txt");
    let loading = match stage.body(0, "d-loading") {
        Some(Body::Status(status)) => status.text.as_str(),
        _ => "",
    };
    let shown = stage.home.texts.get(&(0, "d-text".into())).cloned();
    assert!(
        !stage.home.saved.is_empty(),
        "Download ran: lost={:?}",
        stage.home.lost
    );
    assert!(
        loading.is_empty() || stage.dialog().is_none(),
        "preview finished or closed, loading={loading:?} text={shown:?} lost={:?}",
        stage.home.lost
    );
}

#[test]
fn a_long_text_is_brought_in_parts_and_a_longer_one_is_offered_for_download() {
    let mut home = Fake::new();
    let long = "ä line of text\n".repeat(60_000);
    home.file(&docs("long.txt"), "text/plain", long.as_bytes());
    home.file(&docs("longer.txt"), "text/plain", &[b'a'; 1024 * 1024 + 1]);
    let mut stage = Stage::of(home);
    stage.open("long.txt");
    assert!(stage.home.texts[&(0, "d-text".into())] == long);
    stage.close_dialog();
    stage.open("longer.txt");
    assert!(stage
        .words()
        .contains("This file is too large to show here. Download it to see it."));
}

#[test]
fn a_file_opens_in_the_app_that_fits_and_in_library_when_that_does_not_go() {
    let mut home = some_files();
    let viewers = json!({"viewers": [{"id": "documents", "name": "Documents"}, {"id": "notes", "name": "Notes"}]});
    home.tree.get_mut(&docs("notes.md")).unwrap().more = viewers;
    let mut stage = Stage::of(home);
    stage.open("notes.md");
    assert_eq!((stage.home.apps.len(), stage.dialog()), (1, None));
    stage.act(&["notes.md"], "w-1");
    assert_eq!(stage.home.apps[1].0, "notes");
    stage.open("backup.zip");
    assert_eq!(stage.home.apps.len(), 3);
    stage
        .home
        .refuses
        .push(("show", Refused::not_found("no app opens this"), 2));
    stage.open("notes.md");
    assert_eq!(stage.dialog(), Some("notes.md"));
    stage.close_dialog();
    stage.open("backup.zip");
    assert!(stage
        .words()
        .contains("No app in Home opens this kind of file."));
    stage.close_dialog();
    stage.open("report.pdf");
    assert_eq!(stage.dialog(), Some("report.pdf"));
    stage.close_dialog();
    // Home is busy, or the file is gone. Neither means that no app opens it.
    let busy = Refused::new(
        elastos_capsule_os::v3::Why::Unavailable,
        "Home has no time right now.",
    );
    let gone = Refused::not_found("This item is no longer there.");
    for refused in [busy, gone] {
        let said = refused.said.clone();
        stage.home.refuses.push(("show", refused, 1));
        stage.open("backup.zip");
        assert_eq!((stage.dialog(), stage.said()), (None, &*said));
    }
}

#[test]
fn a_link_and_a_blocked_file_are_not_opened() {
    let mut home = some_files();
    home.tree.get_mut(&docs("sea.png")).unwrap().more =
        json!({"blocked": "Damaged or not readable here"});
    let mut stage = Stage::of(home);
    stage.open("shortcut");
    assert!(stage.said().starts_with("This is a link."));
    stage.open("sea.png");
    assert!(stage
        .words()
        .contains("Problem Damaged or not readable here"));
    stage.close_dialog();
    stage.choose(&["sea.png"]);
    assert_eq!(stage.items("item-menu"), ["i-properties"]);
    assert!(stage.home.asked("open").is_empty());
}

#[test]
fn a_file_for_sale_shows_its_status_and_another_is_listed_in_creator() {
    let mut home = some_files();
    home.tree.get_mut(&docs("sea.png")).unwrap().more =
        json!({"sharing": "protected", "can": ["unpublish"]});
    home.tree.get_mut(&docs("report.pdf")).unwrap().more = json!({"can": ["protect", "publish"]});
    let mut stage = Stage::of(home);
    stage.act(&["sea.png"], "i-status");
    assert!(stage.words().contains("Copies left 3"));
    stage.close_dialog();
    stage.open("sea.png");
    stage.act(&["report.pdf"], "i-protect");
    // What Creator does comes first, and nothing has happened by then.
    assert!(stage.words().contains("lists it for sale") && stage.home.apps.len() == 1);
    stage.close_dialog();
    assert_eq!(stage.home.apps.len(), 1);
    stage.act(&["report.pdf"], "i-protect");
    stage.press("d-creator");
    assert_eq!(
        stage.home.apps[1],
        ("creator".into(), json!({"id": docs("report.pdf")}))
    );
    assert!(stage
        .said()
        .starts_with("Go on in Creator: protect \"report.pdf\""));
    // It is a step of its own and never a look at the file.
    let gone = Refused::not_found("no app in Home lists this file");
    stage.home.refuses.push(("show", gone, 1));
    stage.act(&["report.pdf"], "i-protect");
    stage.press("d-creator");
    assert!(stage.bad() && stage.dialog().is_none());
    assert_eq!(
        stage.said(),
        "Creator did not open for \"report.pdf\". No app in Home lists this file."
    );
}

#[test]
fn a_file_from_a_chat_is_downloaded_or_kept() {
    let start = || json!({"cid": "bafy1", "name": "trip.txt", "size": "13"});
    let shared = || {
        let mut home = Fake::new();
        let link = "elastos://bafy1".to_string();
        home.shared.insert(link, b"from a friend".to_vec());
        Stage::with(home, start())
    };
    let mut stage = shared();
    assert_eq!(stage.dialog(), Some("trip.txt"));
    assert!(stage.words().contains("Size 13 B"));
    stage.press("d-keep");
    assert_eq!(
        stage.home.tree[&format!("{ROOT}/Downloads/trip.txt")].bytes,
        b"from a friend"
    );
    let mut stage = shared();
    stage.press("d-download");
    let (file, bytes) = &stage.home.saved[0];
    assert_eq!((file.name.as_str(), bytes.len()), ("trip.txt", 13));
    // The file is not in this Home any more.
    for button in ["d-download", "d-keep"] {
        let mut stage = Stage::with(Fake::new(), start());
        stage.press(button);
        assert!(stage.home.saved.is_empty(), "{button}");
        assert!(stage.said().contains("trip.txt"), "{}", stage.said());
        assert!(stage.home.calls.iter().all(|(name, _)| name != "keep"));
    }
}

#[test]
fn a_folder_that_home_did_not_finish_moving_stays_and_is_named() {
    let trash = |name: &str| format!("{ROOT}/.Trash/{name}");
    let mut home = some_files();
    home.folder(&trash("Holiday"));
    home.file(&trash("old.txt"), "text/plain", b"");
    home.tree.get_mut(&trash("Holiday")).unwrap().more = json!({"unfinished": true});
    let mut stage = Stage::of(home);
    stage.go("Trash");
    let row = stage.row("files", "Holiday");
    let (_, rows) = &stage.home.rows[&(0, "files".into())];
    let row = rows.values().find(|other| other.key == row).unwrap();
    let mut badges = row.badges.iter();
    assert!(badges.any(|badge| badge.label == "Maybe not whole"));
    stage.press("empty");
    let stays =
        "\"Holiday\" stays, because Home could not tell whether this folder is whole. Restore it.";
    assert_eq!(stage.said(), format!("Emptied Trash. {stays}"));
    assert!(stage.home.has(&trash("Holiday")) && !stage.home.has(&trash("old.txt")));
    // Nothing else is there, so nothing was emptied.
    stage.press("empty");
    assert_eq!(stage.said(), stays);
}

#[test]
fn friends_the_one_press_share_names_its_audience_before_the_press() {
    let mut stage = Stage::of(some_files());
    stage.choose(&["notes.md"]);
    let Some(Body::Button(button)) = stage.body(0, "one-share") else {
        panic!("missing share button")
    };
    assert_eq!(button.label, "Share with contacts");
    assert!(stage.items("item-menu").contains(&"i-one".into()));
    assert!(stage.home.asked("publish").is_empty());
}

#[test]
fn friends_properties_keep_the_individual_names_beside_contact_sharing() {
    for sharing in ["shared", "broken"] {
        let mut home = some_files();
        home.tree.get_mut(&docs("notes.md")).unwrap().more =
            json!({"sharing": sharing, "shared": true, "shared_with": ["Ada", "Bo"]});
        let mut stage = Stage::of(home);
        stage.act(&["notes.md"], "i-properties");
        let words = stage.words();
        assert!(words.contains("Shared with Ada, Bo"), "{words}");
        if sharing == "shared" {
            assert!(words.contains("Shared with your contacts"));
        } else {
            assert!(!words.contains("Not shared right now"));
        }
    }
}

#[test]
fn a_lost_rename_reply_is_checked_after_home_takes_the_upload() {
    let mut stage = Stage::of(some_files());
    let bytes = vec![7; elastos_capsule_os::v3::words::MAX_PART + 1];
    stage.home.names_content = true;
    stage.home.lose_rename_reply = true;
    stage.upload(&[("notes.md", &bytes)]);
    stage.press("d-replace");
    assert_eq!(stage.home.asked("rename").len(), 2);
    let source = stage.home.asked("keep")[0]["file"].as_str().unwrap();
    let grant = source
        .strip_prefix(elastos_capsule_os::v3::words::GIVEN)
        .unwrap();
    assert!(!stage.home.grants.contains_key(grant));
    assert_eq!(stage.home.tree[&docs("notes.md")].bytes, bytes);
    assert_eq!(
        stage.home.tree[&trash("notes.md")].bytes,
        b"# Notes\r\nFirst"
    );
    assert_eq!(
        (stage.said(), stage.bad()),
        ("Uploaded \"notes.md\".", false)
    );

    let mut stage = Stage::of(some_files());
    stage.home.names_content = true;
    stage.home.refuses.push(("rename", full(), 1));
    stage.upload(&[("notes.md", b"new")]);
    stage.press("d-replace");
    let again = stage
        .elements()
        .iter()
        .find(|it| it.id.starts_with("room-"))
        .unwrap()
        .id
        .clone();
    stage.home.tree.remove(&docs("notes 2.md"));
    stage.home.file(&docs("notes.md"), "text/plain", b"two");
    stage.press(&again);
    assert!(stage.bad() && !stage.said().contains("Uploaded"));
    assert_eq!(stage.home.tree[&docs("notes.md")].bytes, b"two");
}

#[test]
fn a_failed_replacement_look_does_not_stop_the_next_file() {
    for why in [Why::Timeout, Why::Invalid, Why::Internal] {
        let mut stage = Stage::of(some_files());
        stage.upload(&[("notes.md", b"new"), ("other.txt", b"next")]);
        stage
            .home
            .refuses
            .push(("look", Refused::new(why, "busy"), 1));
        stage.press("d-replace");
        assert_eq!(stage.home.asked("keep").len(), 2, "{why:?}");
        assert_eq!(stage.home.tree[&docs("other.txt")].bytes, b"next");
        if why == Why::Timeout {
            assert_eq!(stage.home.asked("look").len(), 2);
            assert_eq!(stage.said(), "Uploaded 2 files.");
            assert_eq!(stage.home.tree[&docs("notes.md")].bytes, b"new");
        } else {
            assert!(stage.bad() && stage.said().contains("1 of 2 could not be uploaded"));
            assert!(stage.home.asked("trash").is_empty());
            assert_eq!(
                stage.home.tree[&docs("notes.md")].bytes,
                b"# Notes\r\nFirst"
            );
            assert_eq!(stage.home.tree[&docs("notes 2.md")].bytes, b"new");
        }
    }
}

#[test]
fn a_stopped_replacement_leaves_another_windows_same_size_file_alone() {
    let mut stage = Stage::of(some_files());
    stage.home.slow = true;
    stage.upload(&[("notes.md", b"new")]);
    stage.press("d-replace");
    stage.home.file(&docs("notes 2.md"), "text/plain", b"two");
    stage.stop();
    assert_eq!(
        stage.home.tree[&docs("notes.md")].bytes,
        b"# Notes\r\nFirst"
    );
    assert_eq!(stage.home.tree[&docs("notes 2.md")].bytes, b"two");
    assert!(!stage.home.has(&trash("notes.md")));
    assert!(!stage.said().contains("Uploaded"));
}

#[test]
fn a_stopped_replacement_leaves_another_windows_identical_file_alone() {
    for bytes in [&b"new"[..], b""] {
        let mut stage = Stage::of(some_files());
        stage.home.slow = true;
        stage.upload(&[("notes.md", bytes)]);
        stage.press("d-replace");
        stage.home.file(&docs("notes 2.md"), "text/plain", bytes);
        stage.stop();
        assert_eq!(
            stage.home.tree[&docs("notes.md")].bytes,
            b"# Notes\r\nFirst"
        );
        assert_eq!(stage.home.tree[&docs("notes 2.md")].bytes, bytes);
        assert!(!stage.home.has(&trash("notes.md")));
        assert!(!stage.said().contains("Uploaded"), "{}", stage.said());
    }
}

#[test]
fn a_stopped_shared_file_is_not_taken_for_another_one() {
    let mut home = Fake::new();
    home.shared
        .insert("elastos://bafy1".into(), b"from a friend".to_vec());
    let mut stage = Stage::with(home, json!({"cid": "bafy1", "name": "trip.txt"}));
    stage.home.slow = true;
    stage.press("d-keep");
    // Home may let go of a file that it brought.
    stage.home.grants.clear();
    let there = format!("{ROOT}/Downloads/trip.txt");
    stage.home.file(&there, "text/plain", b"from a friend");
    stage.stop();
    assert!(!stage.said().contains("Uploaded"), "{}", stage.said());
    assert!(stage.said().contains("trip.txt"), "{}", stage.said());
}

#[test]
fn an_upload_goes_to_home_without_being_read_first() {
    let mut stage = Stage::of(some_files());
    let unread = Refused::invalid("this file was read");
    stage.home.refuses.push(("read-file", unread, 1));
    stage.upload(&[("fresh.txt", b"fresh"), ("notes.md", b"new")]);
    stage.press("d-replace");
    assert_eq!(stage.said(), "Uploaded 2 files.");
    assert_eq!(stage.home.refuses[0].2, 1);
    assert!(stage.home.asked("open").is_empty());
}

#[test]
fn making_room_does_not_rename_a_different_file() {
    let (mut stage, again) = waiting_to_rename();
    stage.home.file(&docs("notes 2.md"), "text/plain", b"two");
    stage.press(&again);
    assert!(stage.bad(), "{}", stage.said());
    assert_eq!(stage.home.tree[&docs("notes 2.md")].bytes, b"two");
    assert_eq!(
        stage.home.tree[&trash("notes.md")].bytes,
        b"# Notes\r\nFirst"
    );
    assert!(!stage.home.has(&docs("notes.md")));
}

#[test]
fn restoring_an_old_version_names_the_copy_that_came_back() {
    let mut stage = Stage::of(some_files());
    stage.act(&["notes.md"], "i-trash");
    stage.home.file(&docs("notes.md"), "text/plain", b"new");
    stage.go("Trash");
    stage.act(&["notes.md"], "i-restore");
    assert_eq!(stage.home.tree[&docs("notes.md")].bytes, b"new");
    assert_eq!(
        stage.home.tree[&docs("notes 2.md")].bytes,
        b"# Notes\r\nFirst"
    );
    assert!(stage.said().contains("notes 2.md"), "{}", stage.said());
}

#[test]
fn restoring_several_items_names_each_copy_that_came_back_renamed() {
    let mut stage = Stage::of(some_files());
    stage.act(&["notes.md", "sea.png", "report.pdf"], "i-trash");
    stage.home.file(&docs("notes.md"), "text/plain", b"new");
    stage.home.file(&docs("sea.png"), "image/png", b"new");
    stage.go("Trash");
    stage.act(&["notes.md", "sea.png", "report.pdf"], "i-restore");
    assert!(stage.home.has(&docs("notes 2.md")) && stage.home.has(&docs("sea 2.png")));
    let said = stage.said();
    assert!(said.starts_with("Restored 3 items."), "{said}");
    assert!(
        said.contains("\"notes 2.md\"") && said.contains("\"sea 2.png\""),
        "{said}"
    );
    assert!(!said.contains("report.pdf"), "{said}");
}

#[test]
fn an_unconfirmed_second_group_keeps_the_first_groups_refusal() {
    let mut home = Fake::new();
    for n in 0..1_002 {
        home.file(&docs(&format!("{n:04}.txt")), "text/plain", b"x");
    }
    let mut stage = Stage::of(home);
    stage.home.slow = true;
    stage.press("m-all");
    stage.press("i-trash");
    let refused = json!({"id": docs("0000.txt"), "why": "file is busy"});
    for answer in [json!({"refused": [refused]}), json!({})] {
        let task = *stage.home.running.first().unwrap();
        let bytes = answer.to_string().into_bytes();
        stage.home.end(task, Ending::Done(bytes.len() as u64));
        stage.home.tasks.insert(task, bytes);
        stage.settle();
    }
    assert!(stage.bad() && stage.said().contains("could not confirm"));
    assert!(
        stage
            .said()
            .contains("1 of 1002 items could not be moved to Trash"),
        "{}",
        stage.said()
    );
    assert!(stage.said().contains("\"0000.txt\": File is busy."));
    assert!(!stage.said().contains("Stopped"));
}

#[test]
fn an_unreadable_move_result_keeps_the_cut_files_available() {
    let mut stage = Stage::of(some_files());
    stage.act(&["notes.md", "sea.png"], "i-cut");
    stage.go("Pictures");
    stage.home.slow = true;
    stage.press("m-paste");
    let task = *stage.home.running.first().unwrap();
    stage.home.tasks.insert(task, b"not json".to_vec());
    stage.home.end(task, Ending::Done(8));
    stage.settle();
    assert!(stage.bad(), "{}", stage.said());
    assert!(stage.home.has(&docs("notes.md")) && stage.home.has(&docs("sea.png")));
    stage.home.slow = false;
    stage.press("m-paste");
    assert_eq!(stage.said(), "Moved 2 items to Pictures.");
}

#[test]
fn damaged_text_does_not_look_like_a_complete_document() {
    for bytes in [b"one\xfftwo", b"one\0two"] {
        let mut home = some_files();
        home.file(&docs("bad.txt"), "text/plain", bytes);
        let mut stage = Stage::of(home);
        stage.open("bad.txt");
        assert!(matches!(stage.body(0, "d-text"), Some(Body::Text(_))));
        assert!(stage.words().contains("text"));
        stage.press("d-download");
        assert_eq!(stage.home.saved[0].1, bytes);
    }
}

#[test]
fn a_text_that_came_short_says_that_it_did_not_come_whole() {
    let mut stage = Stage::of(some_files());
    let grant = stage.home.grant(b"only a part");
    let file = json!({"resource": format!("{}{grant}", elastos_capsule_os::v3::words::GIVEN),
        "name": "notes.md", "size": 100, "media_type": "text/plain"});
    stage.home.nonsense.insert("open", json!({"file": file}));
    stage.open("notes.md");
    let words = stage.words();
    assert!(words.contains("did not come whole"), "{words}");
    assert!(!words.contains("complete text"), "{words}");
}

#[test]
fn making_room_before_trash_keeps_the_old_file_if_the_upload_moved() {
    let mut stage = Stage::of(some_files());
    stage.home.refuses.push(("trash", full(), 1));
    stage.upload(&[("notes.md", b"new")]);
    stage.press("d-replace");
    let again = stage
        .elements()
        .iter()
        .find(|it| it.id.starts_with("room-"))
        .unwrap()
        .id
        .clone();
    stage.home.tree.remove(&docs("notes 2.md"));
    stage.press(&again);
    assert!(stage.bad());
    assert_eq!(
        stage.home.tree[&docs("notes.md")].bytes,
        b"# Notes\r\nFirst"
    );
    assert!(!stage.home.has(&trash("notes.md")));
}

#[test]
fn replace_of_one_name_leaves_the_file_that_differs_only_in_letter_case() {
    let mut home = Fake::new();
    home.file(&docs("Report.txt"), "text/plain", b"upper");
    home.file(&docs("report.txt"), "text/plain", b"lower");
    let mut stage = Stage::of(home);
    stage.upload(&[("Report.txt", b"new")]);
    assert_eq!(stage.dialog(), Some("\"Report.txt\" is there already"));
    stage.press("d-replace");
    assert_eq!(stage.home.tree[&docs("Report.txt")].bytes, b"new");
    assert_eq!(stage.home.tree[&docs("report.txt")].bytes, b"lower");
    assert!(stage.home.has(&trash("Report.txt")));
    assert!(!stage.home.has(&trash("report.txt")));
    assert!(!stage.home.has(&docs("Report 2.txt")));
}
