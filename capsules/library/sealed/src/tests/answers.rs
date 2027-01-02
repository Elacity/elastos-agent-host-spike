//! Every answer that Home can give, and works that are stopped or cut off.

use elastos_capsule_os::v3::{Ending, Refused, Why};

use super::*;

const WHYS: [Why; 7] = [
    Why::Denied,
    Why::NotFound,
    Why::Invalid,
    Why::Unavailable,
    Why::Timeout,
    Why::Conflict,
    Why::Internal,
];

/// A person tries it, Home refuses, and Library says so in plain words, shows
/// its files and goes on.
fn refused(operation: &'static str, act: fn(&mut Stage)) {
    for why in WHYS {
        for said in [
            "the object provider at localhost://x failed: 500",
            "this folder is locked for now",
            "",
        ] {
            let mut home = some_files();
            home.file(&format!("{ROOT}/.Trash/old.txt"), "text/plain", b"");
            let mut stage = Stage::of(home);
            stage
                .home
                .refuses
                .push((operation, Refused::new(why, said), usize::MAX));
            let before: Vec<String> = stage.home.tree.keys().cloned().collect();
            act(&mut stage);
            let problem = stage.app.0.windows[&0]
                .dialog
                .as_ref()
                .map(|_| stage.words())
                .unwrap_or_default();
            let field = match stage.body(0, "d-name") {
                Some(Body::Field(field)) => field.problem.clone(),
                _ => String::new(),
            };
            let words = format!("{}{}{problem}{field}", stage.said(), stage.words());
            let told = stage.bad()
                || !field.is_empty()
                || stage.body(0, "trouble").is_some()
                || stage.dialog().is_some();
            assert!(told, "{operation} {why:?} {said:?} is not told: {words}");
            for hidden in ["provider", "localhost", "500", "library has"] {
                assert!(!words.contains(hidden), "{hidden} in {words}");
            }
            let after: Vec<String> = stage.home.tree.keys().cloned().collect();
            assert_eq!(before, after, "a refused {operation} changes nothing");
            // What waits for one more press is put away with one.
            let waits = stage.app.0.jobs.first().map(|job| job.id);
            if let Some(job) = waits.filter(|_| why == Why::Unavailable) {
                stage.press(&format!("stop-{job}"));
            }
            assert!(
                stage.app.0.jobs.is_empty(),
                "{operation} {why:?} leaves something behind"
            );
            // Library is still there.
            stage.home.refuses.clear();
            if stage.dialog().is_some() {
                stage.close_dialog();
            }
            stage.go("Pictures");
            stage.go("Documents");
            assert_eq!(stage.names_in(0).len(), 7);
        }
    }
}

#[test]
fn every_refusal_of_a_look_is_told() {
    refused("list", |stage| stage.open("Letters"));
    refused("look", |stage| stage.act(&["notes.md"], "i-properties"));
    refused("open", |stage| stage.open("notes.md"));
    refused("open", |stage| stage.act(&["notes.md"], "i-download"));
    refused("pack", |stage| stage.act(&["Letters"], "i-zip"));
    refused("start-save", |stage| stage.act(&["notes.md"], "i-download"));
    refused("read-file", |stage| stage.act(&["notes.md"], "i-download"));
}

#[test]
fn every_refusal_of_a_change_is_told() {
    refused("trash", |stage| {
        stage.act(&["notes.md", "sea.png"], "i-trash")
    });
    refused("trash", |stage| stage.act(&["notes.md"], "i-trash"));
    refused("move", |stage| {
        stage.drop_on(&["notes.md"], "files", "Album")
    });
    refused("copy", |stage| {
        stage.act(&["notes.md"], "i-copy");
        stage.act(&["Album"], "i-paste");
    });
    refused("publish", |stage| stage.act(&["notes.md"], "i-share"));
    refused("compress", |stage| stage.act(&["notes.md"], "i-compress"));
    refused("extract", |stage| stage.act(&["backup.zip"], "i-extract"));
    refused("keep", |stage| stage.upload(&[("new.txt", b"new")]));
    refused("make-folder", |stage| {
        stage.press("n-folder");
        stage.write_name("Plans");
    });
    refused("make-file", |stage| {
        stage.press("n-text");
        stage.write_name("Plans.txt");
    });
    refused("rename", |stage| {
        stage.act(&["notes.md"], "i-rename");
        stage.write_name("other.md");
    });
    refused("restore", |stage| {
        stage.go("Trash");
        stage.act(&["old.txt"], "i-restore");
    });
    refused("delete", |stage| {
        stage.go("Trash");
        stage.act(&["old.txt"], "i-delete");
    });
    refused("empty-trash", |stage| {
        stage.go("Trash");
        stage.press("empty");
    });
}

#[test]
fn a_busy_home_is_asked_again_and_not_hurried() {
    let mut stage = Stage::of(some_files());
    let busy =
        || Refused::unavailable("240 calls in a minute are the most; ask again in 20 seconds");
    stage.home.refuses.push(("trash", busy(), 3));
    let rested = stage.home.rested;
    stage.act(&["notes.md"], "i-trash");
    assert_eq!(
        (stage.said(), stage.home.rested - rested),
        ("Moved \"notes.md\" to Trash.", 15_000)
    );
    stage.home.refuses.push(("list", busy(), 5));
    stage.open("Letters");
    assert_eq!(stage.names(), "one.txt");
}

#[test]
fn a_home_that_answers_with_nonsense_does_not_end_library() {
    let odd = [
        json!(null),
        json!("text"),
        json!({"places": 3, "objects": "x", "object": [], "file": 1}),
        json!({"places": [{"name": "x"}, "y"], "objects": [1, {"id": ""}], "total": -1, "object": {}, "file": {"resource": ""}}),
    ];
    for nonsense in odd {
        for operation in [
            "places",
            "list",
            "look",
            "open",
            "changes",
            "make-folder",
            "rename",
        ] {
            let mut home = some_files();
            home.nonsense.insert(operation, nonsense.clone());
            let mut stage = Stage::of(home);
            if operation == "places" {
                assert!(stage.body(0, "retry").is_some(), "{nonsense}");
                stage.home.nonsense.clear();
                stage.press("retry");
                assert_eq!(stage.names_in(0).len(), 7);
                continue;
            }
            if operation == "list" {
                assert_eq!(stage.names_in(0).len(), 0);
                stage.home.nonsense.clear();
                stage.press("m-refresh");
            }
            stage.act(&["notes.md"], "i-properties");
            stage.act(&["notes.md"], "i-download");
            stage.act(&["notes.md"], "i-rename");
            stage.write_name("other.md");
            stage.event(0, None, Happening::ServiceChanged("library".into()));
            stage.home.nonsense.clear();
            stage.press("m-refresh");
            assert_eq!(stage.names_in(0).len(), 7, "{operation} {nonsense}");
        }
    }
    // A task that ends without a word of what it did: the folder tells.
    let mut stage = Stage::of(some_files());
    stage.home.slow = true;
    stage.act(&["notes.md"], "i-trash");
    let task = *stage.home.running.first().unwrap();
    stage.home.tree.remove(&docs("notes.md"));
    stage.home.tasks.insert(task, b"not json".to_vec());
    stage.home.end(task, Ending::Done(8));
    stage.settle();
    assert_eq!(stage.said(), "Moved \"notes.md\" to Trash.");
    assert!(!stage.names().contains("notes.md"));
}

#[test]
fn a_work_shows_how_far_it_is_and_stops_when_the_person_wants() {
    let mut stage = Stage::of(some_files());
    stage.home.slow = true;
    stage.act(&["notes.md", "sea.png"], "i-compress");
    let task = *stage.home.running.first().unwrap();
    stage.event(0, None, Happening::Moved(task, 5, Some(20)));
    let line = |stage: &Stage| {
        let line = stage
            .elements()
            .iter()
            .find(|it| it.id.starts_with("work-"))?;
        match &line.body {
            Body::Progress(progress) => Some((line.id.clone(), progress.clone())),
            _ => None,
        }
    };
    let (id, progress) = line(&stage).unwrap();
    assert_eq!(
        (
            progress.label.as_str(),
            progress.done,
            progress.of,
            progress.cancel
        ),
        ("Compressing 2 items", 5, 20, true)
    );
    // Meanwhile the person goes on.
    stage.open("Letters");
    assert_eq!(stage.names(), "one.txt");
    stage.event(0, None, Happening::Left(id));
    // Home may have been in the middle of it, so no number is told.
    assert_eq!(stage.said(), "Stopped. They may already be compressed.");
    assert!(line(&stage).is_none() && stage.home.running.is_empty());
}

#[test]
fn a_stop_in_the_middle_never_says_that_nothing_happened() {
    let names = ["a.txt", "b.txt", "c.txt"];
    let mut home = Fake::new();
    for name in names {
        home.file(&docs(name), "text/plain", b"x");
    }
    let mut stage = Stage::of(home);
    stage.home.slow = true;
    stage.act(&names, "i-trash");
    // Home has moved one of them when it hears of the stop.
    let gone = stage.home.tree.remove(&docs("a.txt")).unwrap();
    stage.home.tree.insert(format!("{ROOT}/.Trash/a.txt"), gone);
    stage.stop();
    assert_eq!(
        stage.said(),
        "Stopped. Some of them may already be moved to Trash."
    );
    assert_eq!(stage.names(), "b.txt c.txt", "the folder tells the rest");
    assert!(stage.home.running.is_empty() && stage.app.0.jobs.is_empty());
    stage.act(&["b.txt"], "i-trash");
    stage.stop();
    assert_eq!(
        stage.said(),
        "Stopped. \"b.txt\" may already be moved to Trash."
    );
    // A Home that takes them one by one: the first one is counted.
    stage.home.lacks.insert("ids");
    stage.app.0.lacks.insert("ids");
    stage.act(&["b.txt", "c.txt"], "i-trash");
    stage.home.finish();
    stage.settle();
    stage.stop();
    assert_eq!(
        stage.said(),
        "Moved 1 item to Trash. Stopped. Some of the others may already be moved to Trash."
    );
    stage.go("Trash");
    stage.press("empty");
    stage.stop();
    assert_eq!(stage.said(), "Stopped. Trash may already be emptied.");
}

#[test]
fn a_file_that_takes_the_place_of_another_is_not_stopped_between_the_two() {
    let mut stage = Stage::of(some_files());
    stage.home.slow = true;
    stage.upload(&[("notes.md", b"new"), ("one more.txt", b"more")]);
    stage.press("d-replace");
    // Until the new one is there nothing has happened to the old one.
    assert!(!stage.home.has(&format!("{ROOT}/.Trash/notes.md")));
    let old = stage.home.tree[&docs("notes.md")].bytes.clone();
    stage.stop();
    assert_eq!(stage.said(), "Stopped. 0 of 2 are there.");
    assert_eq!(stage.home.tree[&docs("notes.md")].bytes, old);
    // Home had the new one already: then it takes its place, and that is the end.
    stage.upload(&[("notes.md", b"new"), ("one more.txt", b"more")]);
    stage.press("d-replace");
    stage.home.keep_before_stop();
    stage.stop();
    assert_eq!(stage.said(), "Uploaded 1 file. Stopped. 1 of 2 are there.");
    assert_eq!(stage.home.tree[&docs("notes.md")].bytes, b"new");
    assert!(stage.home.has(&format!("{ROOT}/.Trash/notes.md")));
    assert!(!stage.home.has(&docs("notes 2.md")));
}

#[test]
fn an_upload_that_is_stopped_says_what_is_there() {
    let mut stage = Stage::of(some_files());
    stage.home.slow = true;
    stage.upload(&[("a.txt", b"a"), ("b.txt", b"b")]);
    assert!(stage.words().contains("Uploading 1 of 2: \"a.txt\""));
    let work = stage
        .elements()
        .iter()
        .find(|it| it.id.starts_with("work-"))
        .unwrap()
        .id
        .clone();
    stage.event(0, None, Happening::Left(work));
    assert_eq!(stage.said(), "Stopped. 0 of 2 are there.");
    // Home had kept the first one when it heard of the stop.
    stage.upload(&[("a.txt", b"a"), ("b.txt", b"b")]);
    stage.home.keep_before_stop();
    stage.stop();
    assert_eq!(stage.said(), "Uploaded 1 file. Stopped. 1 of 2 are there.");
}

#[test]
fn a_batch_replaces_each_old_file_once_and_exact_spelling_wins() {
    for reverse in [false, true] {
        let mut home = Fake::new();
        home.file(&docs("Report.txt"), "text/plain", b"same");
        let mut stage = Stage::of(home);
        let mut files: [(&str, &[u8]); 2] = [("Report.txt", b"same"), ("report.txt", b"other")];
        if reverse {
            files.reverse();
        }
        stage.upload(&files);
        stage.press("d-replace");
        assert_eq!(stage.home.asked("trash").len(), 1);
        assert_eq!(stage.home.tree[&docs("Report.txt")].bytes, b"same");
        assert_eq!(stage.home.tree[&docs("report 2.txt")].bytes, b"other");
        assert_eq!(stage.said(), "Uploaded 2 files.");
    }
}

#[test]
fn stop_then_disk_full_ends_the_upload_and_keeps_the_old_file() {
    let mut stage = Stage::of(some_files());
    stage.home.slow = true;
    stage.upload(&[("notes.md", b"new"), ("next.txt", b"next")]);
    stage.press("d-replace");
    let task = *stage.home.running.first().unwrap();
    let work = stage
        .elements()
        .iter()
        .find(|it| it.id.starts_with("work-"))
        .unwrap()
        .id
        .clone();
    stage.home.event(0, None, Happening::Left(work));
    let full = Refused::invalid("The disk of this Home is full. Make room on it, then try again.");
    stage.home.end(task, Ending::Failed(full));
    stage.settle();
    assert!(stage.app.0.jobs.is_empty(), "{}", stage.words());
    assert!(stage.said().contains("Stopped. 0 of 2"));
    assert!(!stage.words().contains("Stopping"));
    assert_eq!(
        stage.home.tree[&docs("notes.md")].bytes,
        b"# Notes\r\nFirst"
    );
    assert!(!stage.home.has(&docs("next.txt")));
    assert!(stage.home.asked("trash").is_empty());
}

#[test]
fn stop_then_the_end_of_the_upload_does_not_wait_for_another_end() {
    let mut stage = Stage::of(some_files());
    stage.home.slow = true;
    stage.upload(&[("fresh.txt", b"fresh")]);
    let task = *stage.home.running.first().unwrap();
    stage.home.keep_before_stop();
    let answer = json!({"object": stage.home.object(&docs("fresh.txt"))});
    let bytes = answer.to_string().into_bytes();
    let size = bytes.len() as u64;
    stage.home.tasks.insert(task, bytes);
    let work = stage
        .elements()
        .iter()
        .find(|it| it.id.starts_with("work-"))
        .unwrap()
        .id
        .clone();
    stage.home.event(0, None, Happening::Left(work));
    stage.home.end(task, Ending::Done(size));
    stage.settle();
    assert!(
        stage.app.0.jobs.is_empty(),
        "the upload ends: {}",
        stage.words()
    );
    assert!(
        !stage.words().contains("Stopping"),
        "Stopping does not stay: {}",
        stage.words()
    );
    assert!(stage.home.has(&docs("fresh.txt")));
}

#[test]
fn a_right_that_is_taken_back_leaves_nothing_on_the_screen() {
    let mut stage = Stage::of(some_files());
    stage.home.slow = true;
    stage.act(&["notes.md"], "i-trash");
    stage
        .home
        .events
        .push_back(Event::GrantEnded("right to read".into()));
    stage.settle();
    assert!(stage
        .words()
        .contains("Library may no longer use your files."));
    assert!(stage.body(0, "files").is_none() && stage.app.0.jobs.is_empty());
    let words = format!("{:?}", stage.elements());
    assert!(!words.contains("notes") && !words.contains("Documents"));
    stage.home.slow = false;
    stage.press("again");
    assert_eq!(stage.names_in(0).len(), 7);
}

#[test]
fn a_window_that_closes_ends_what_it_showed_and_not_what_it_changes() {
    let mut stage = Stage::of(some_files());
    stage.act(&["Letters"], "i-window");
    stage.home.slow = true;
    let press = stage.home.press();
    stage.press_in(1, "n-folder");
    let _ = press;
    let files = vec![stage.home.device_file("late.txt", b"late")];
    stage.event(1, None, Happening::FilesChosen("upload".into(), files));
    stage.event(1, None, Happening::WindowClosed);
    let task = *stage.home.running.first().unwrap();
    stage.home.slow = false;
    stage
        .home
        .end(task, Ending::Failed(Refused::unavailable("one moment")));
    stage.settle();
    assert_eq!(
        stage.said(),
        "Uploaded \"late.txt\".",
        "the other window tells it"
    );
    assert!(stage.home.has(&docs("Letters/late.txt")));
    stage.event(0, None, Happening::WindowClosed);
    assert!(stage.app.0.windows.is_empty());
}

#[test]
fn a_ninth_window_is_refused_in_words() {
    let mut stage = Stage::of(some_files());
    for _ in 0..8 {
        stage.act(&["Letters"], "i-window");
    }
    assert_eq!(stage.said(), "An app has at most 8 windows.");
    assert_eq!(stage.app.0.windows.len(), 8);
}

#[test]
fn a_file_that_changed_since_it_was_shown_is_not_deleted() {
    let mut stage = Stage::of(some_files());
    let row = stage.row("files", "notes.md");
    stage
        .home
        .file(&docs("notes.md"), "text/plain", b"newer words");
    stage.event(
        0,
        None,
        Happening::RowPressed("files".into(), row, "i-trash".into()),
    );
    assert_eq!(
        stage.said(),
        "\"notes.md\" could not be moved to Trash. This changed in the meantime. Try again."
    );
    assert_eq!(stage.home.tree[&docs("notes.md")].bytes, b"newer words");
    stage.act(&["notes.md"], "i-trash");
    assert_eq!(stage.said(), "Moved \"notes.md\" to Trash.");
}
