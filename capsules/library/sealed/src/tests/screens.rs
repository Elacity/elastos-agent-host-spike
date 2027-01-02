//! The screens that `scripts/library-screen-layout-smoke.mjs` draws in Home's
//! own page, in a real browser. They are kept in `screens.json`, and this test
//! holds them to what Library shows. `UPDATE_SCREENS=1 cargo test kept_screens
//! -- --nocapture` prints them anew between two lines of `=`.

use elastos_capsule_os::v3::Refused;

use super::*;

/// What Home's page has of the first window: its elements and the rows.
fn kept(stage: &mut Stage) -> Value {
    for list in ["places", "files"] {
        if stage.body(0, list).is_some() {
            stage.rows(0, list);
        }
    }
    let mut rows = json!({});
    for ((window, list), (version, kept)) in &stage.home.rows {
        let shown = match stage.body(0, list) {
            Some(Body::Rows(shown)) => shown.version == *version && shown.total > 0,
            _ => false,
        };
        if *window == 0 && shown {
            let kept: Vec<_> = kept.iter().take(400).collect();
            rows[list] = json!({"version": version, "rows": kept});
        }
    }
    json!({"title": stage.home.titles[&0], "elements": stage.elements(), "rows": rows})
}

fn all() -> Value {
    let mut screens = json!({});
    let mut keep = |name: &str, stage: &mut Stage| screens[name] = kept(stage);

    let mut stage = Stage::of(some_files());
    keep("folder", &mut stage);
    stage.press("v-icons");
    keep("icons", &mut stage);
    stage.press("v-details");
    stage.choose(&["notes.md", "sea.png"]);
    stage.press("find");
    keep("chosen", &mut stage);
    stage.press("n-folder");
    stage.write_name("Album");
    keep("new-folder", &mut stage);
    stage.close_dialog();
    stage.upload(&[("notes.md", b"new"), ("sea.png", b"new")]);
    keep("same-name", &mut stage);
    stage.close_dialog();
    stage.act(&["report.pdf"], "i-properties");
    keep("properties", &mut stage);
    stage.close_dialog();
    stage.open("sea.png");
    keep("picture", &mut stage);
    stage.close_dialog();
    stage.open("notes.md");
    keep("text", &mut stage);
    stage.close_dialog();
    stage.open("report.pdf");
    keep("download", &mut stage);
    stage.close_dialog();

    let row = stage.row("files", "report.pdf");
    stage.event(
        0,
        None,
        Happening::RowPressed("files".into(), row, "i-download".into()),
    );
    stage.home.slow = true;
    stage.act(&["notes.md", "sea.png"], "i-compress");
    let task = *stage.home.running.first().unwrap();
    stage.event(0, None, Happening::Moved(task, 7, Some(20)));
    keep("works", &mut stage);

    let mut stage = Stage::of(some_files());
    stage.act(&["notes.md"], "i-share");
    stage.act(&["notes.md", "report.pdf", "Album"], "i-trash");
    keep("trouble", &mut stage);
    stage.go("Trash");
    keep("trash", &mut stage);
    stage.event(0, None, Happening::Left("split".into()));
    keep("places", &mut stage);

    let mut stage = Stage::of(Fake::new());
    keep("empty", &mut stage);
    stage
        .home
        .refuses
        .push(("list", Refused::invalid("this folder is locked"), 99));
    stage.go("Pictures");
    keep("not-there", &mut stage);

    let mut home = Fake::new();
    for number in 0..5_000 {
        home.file(
            &docs(&format!("photo {number:04}.png")),
            "image/png",
            b"\x89PNG",
        );
    }
    keep("many", &mut Stage::of(home));

    let mut home = Fake::new();
    let mut at = docs("A folder with a long name for a long way");
    home.folder(&at);
    for part in [
        "Zweiter Ordner mit einem langen Namen",
        "third",
        "fourth",
        "fifth",
    ] {
        at = format!("{at}/{part}");
        home.folder(&at);
    }
    home.file(
        &format!("{at}/{}.txt", "a long name ".repeat(15)),
        "text/plain",
        b"long",
    );
    keep("deep", &mut Stage::with(home, json!({ "uri": at })));

    let mut home = Fake::new();
    for number in 0..40 {
        let name = format!("{ROOT}/Pictures/IMG_{number:04}.jpg");
        home.file(&name, "image/jpeg", &[9; 2_400_000]);
    }
    let mut stage = Stage::of(home);
    stage.go("Photos");
    keep("photos", &mut stage);
    stage.open("IMG_0020.jpg");
    keep("photo", &mut stage);
    stage.close_dialog();
    stage.choose(&["IMG_0020.jpg"]);
    keep("photo-chosen", &mut stage);
    let mut stage = Stage::of(Fake::new());
    stage.go("Photos");
    keep("no-photos", &mut stage);

    let start = json!({"cid": "bafy1", "name": "trip.txt", "size": "13"});
    keep("shared", &mut Stage::with(Fake::new(), start));

    let mut home = some_files();
    home.allows.clear();
    keep("refused", &mut Stage::of(home));
    screens
}

#[test]
fn the_kept_screens_are_those_of_library() {
    let now = all();
    if std::env::var_os("UPDATE_SCREENS").is_some() {
        println!("{line}\n{now}\n{line}", line = "=".repeat(20));
        return;
    }
    let kept: Value = serde_json::from_str(include_str!("screens.json")).unwrap();
    let names =
        |screens: &Value| -> Vec<String> { screens.as_object().unwrap().keys().cloned().collect() };
    assert_eq!(names(&kept), names(&now));
    for name in names(&now) {
        assert_eq!(
            kept[&name], now[&name],
            "the screen {name} is another one; see the top of this file"
        );
    }
}
