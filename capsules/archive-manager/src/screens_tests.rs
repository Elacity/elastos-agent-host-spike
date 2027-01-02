//! Every screen of the app, for the test of Home's page in a real browser
//! (`scripts/archive-screens-smoke.mjs`). `screens.json` has them; this test
//! holds it to what the app says now. To write it anew:
//! `UPDATE_SCREENS=1 cargo test screens -- --nocapture`, and take the line.

use super::*;

/// What the window shows after a step, with the first rows of each list.
fn kept(home: &Home, name: &str) -> Value {
    let elements = home.screen();
    let lists = elements.iter().filter_map(|element| match &element.body {
        Body::Rows(rows) => Some((element.id.clone(), rows)),
        _ => None,
    });
    let rows = lists.map(|(id, rows)| {
        let first = home.app.rows(&id, 0, 60);
        (id, json!({"version": rows.version, "rows": first}))
    });
    let rows: serde_json::Map<_, _> = rows.collect();
    json!({"name": name, "elements": elements, "rows": rows})
}

fn trip() -> Value {
    let mut empty = row("Letters");
    empty["folder"] = json!(true);
    let mut rows = vec![
        row("Read me first.txt"),
        row("Day one/Plan of the day, with a name that is longer than a phone is wide.txt"),
        row("Day one/In the train/Window seat.jpg"),
        empty,
        blocked("../way out.txt"),
    ];
    rows.extend((1..=5).map(|at| row(&format!("Photos/Photo {at:02}.jpg"))));
    listed(rows)
}

/// All of them, in a window as wide as a desk or as narrow as a phone.
fn screens(width: WindowWidth) -> Vec<Value> {
    let mut all = Vec::new();
    let mut home = Home::default();
    home.hear(Happening::WindowShown(width));
    all.push(kept(&home, "nothing is open"));
    home.message(URI);
    all.push(kept(&home, "the archive is read"));
    home.answers(refusal(
        "unsupported",
        "Archive opens ZIP, TAR, TAR.GZ and TGZ files.",
    ));
    all.push(kept(&home, "an archive cannot be opened"));

    let mut home = Home::default();
    home.hear(Happening::WindowShown(width));
    home.message(URI);
    home.answers(trip());
    all.push(kept(&home, "an archive"));
    home.search("jpg");
    all.push(kept(&home, "a search"));
    home.search("nothing like it");
    all.push(kept(&home, "a search without an answer"));
    home.search("");
    let plan = home.key("Plan of the day");
    home.hear(Happening::RowOpened(archive::ITEMS.into(), plan));
    let text = "Breakfast at eight.\n\tThen the train.\n".repeat(40);
    home.answers(json!({"status": "ok", "data": {"text": text, "truncated": true}}));
    all.push(kept(&home, "a file in the archive"));
    home.hear(Happening::Left(archive::PANES.into()));
    home.choose(&["Photo 03", "Photo 04"]);
    all.push(kept(&home, "two chosen files"));
    home.press("extract");
    all.push(kept(&home, "the question before a copy"));
    home.hear(Happening::Typed("extract.inside".into(), "a/b".into()));
    all.push(kept(&home, "a name that is no folder's"));
    home.hear(Happening::Typed("extract.inside".into(), String::new()));
    home.press("extract.other");
    all.push(kept(&home, "Home asks whether Archive may see Library"));
    home.library_answers(Ok(places()));
    all.push(kept(&home, "the person's places"));
    open_row(&mut home, "Documents");
    let folders = ["Letters", "Trips"].map(|name| object(name, "folder"));
    home.library_answers(Ok(json!({"total": 2, "objects": folders})));
    all.push(kept(&home, "a folder to copy to"));
    home.confirm(chooser::DIALOG);
    home.confirm(archive::EXTRACT);
    let working = json!({"status": "error", "code": "working", "done": 40, "of": 120});
    home.answers(working);
    all.push(kept(&home, "a copy that goes on"));
    home.answers(done(120));
    all.push(kept(&home, "a copy that is done"));

    home.press("open");
    home.library_answers(Err("Archive may not see your Library."));
    all.push(kept(&home, "the person said no"));
    home.hear(Happening::Left(chooser::DIALOG.into()));
    home.press("new");
    home.library_answers(Ok(places()));
    open_row(&mut home, "Documents");
    let inside = [object("Trips", "folder"), object("Plan.txt", "file")];
    home.library_answers(Ok(json!({"total": 2, "objects": inside})));
    home.hear(Happening::RowsChosen(
        chooser::LIST.into(),
        vec!["0".into()],
    ));
    all.push(kept(&home, "what goes into a new ZIP file"));
    home.confirm(chooser::DIALOG);
    home.library_answers(Ok(json!({"object": object("Trips.zip", "file")})));
    all.push(kept(&home, "a new ZIP file"));
    all
}

#[test]
fn the_recorded_screens_are_the_ones_of_this_app() {
    let now = json!({
        "desk": screens(WindowWidth::Wide),
        "phone": screens(WindowWidth::Compact),
    });
    if std::env::var_os("UPDATE_SCREENS").is_some() {
        println!("SCREENS {now}");
        return;
    }
    let recorded: Value = serde_json::from_str(include_str!("screens.json")).unwrap();
    for width in ["desk", "phone"] {
        let of = |all: &Value| all[width].as_array().cloned().unwrap_or_default();
        let (now, recorded) = (of(&now), of(&recorded));
        let names = |all: &[Value]| -> Vec<Value> {
            all.iter().map(|screen| screen["name"].clone()).collect()
        };
        assert_eq!(names(&now), names(&recorded), "{width}");
        for (now, recorded) in now.iter().zip(&recorded) {
            assert_eq!(now, recorded, "{width}: {}", now["name"]);
        }
    }
}
