use elastos_capsule_os::v3::words::{check_part, check_screen, Body, Element, OptionRow, RowsPart};

use super::*;

const URI: &str = "localhost://Users/me/Downloads/Holiday photos.zip";

fn row(shown: &str) -> Value {
    json!({"shown": shown, "size": 2048, "modified": 1_700_000_000})
}

fn blocked(shown: &str) -> Value {
    json!({"shown": shown, "blocked": true})
}

fn folders() -> Value {
    json!([
        {"id": "archive-folder", "label": "the folder of this archive"},
        {"id": "documents", "label": "Documents"},
    ])
}

fn listed(rows: Vec<Value>) -> Value {
    json!({"status": "ok", "data": {
        "revision": "rev:1", "name": "Holiday photos.zip", "from": 0, "total": rows.len(),
        "entries": rows, "truncated": false, "folders": folders(),
    }})
}

/// The app and what it asked last, as Home sees it. After each step Home's own
/// checks go over the screen and every row.
#[derive(Default)]
struct Home {
    app: Archives,
    asked: Vec<Ask>,
}

impl Home {
    fn step(&mut self) {
        self.asked = self.app.asks();
        let screen = self.screen();
        check_screen(&screen).unwrap_or_else(|why| panic!("{why}"));
        for element in &screen {
            if let Body::Rows(rows) = &element.body {
                assert_eq!(self.rows(&element.id).len(), rows.total as usize);
            }
        }
    }

    fn screen(&self) -> Vec<Element> {
        let mut page = Screen::default();
        self.app.screen(&mut page);
        page.elements().to_vec()
    }

    /// All rows of a list, asked for in parts as Home's page does.
    fn rows(&self, list: &str) -> Vec<Row> {
        let screen = self.screen();
        let body = screen.into_iter().find(|element| element.id == list);
        let Some(Body::Rows(rows)) = body.map(|element| element.body) else {
            panic!("no list {list}");
        };
        let mut found: Vec<Row> = Vec::new();
        while found.len() < rows.total as usize {
            let part = RowsPart {
                id: list.into(),
                version: rows.version,
                first: found.len() as u32,
                rows: self.app.rows(list, found.len(), 50),
            };
            assert!(!part.rows.is_empty(), "no rows from {} on", part.first);
            assert!(part.rows.iter().all(|row| row.cells.len() == 3));
            check_part(&part).unwrap_or_else(|why| panic!("{list}: {why}"));
            found.extend(part.rows);
        }
        found
    }

    fn message(&mut self, uri: &str) {
        let message = json!({ "archive": uri }).to_string();
        self.app.message(message.as_bytes());
        self.step();
    }

    fn hear(&mut self, what: Happening) {
        self.app.hear(&Event {
            window: 0,
            press: Some(1),
            what,
        });
        self.step();
    }

    fn press(&mut self, id: &str) {
        self.usable(id);
        self.hear(Happening::Pressed(id.into()));
    }

    fn confirm(&mut self, dialog: &str) {
        let screen = self.screen();
        let found = screen.iter().find(|element| element.id == dialog);
        match found.map(|element| &element.body) {
            Some(Body::Dialog(dialog)) => assert!(dialog.enabled, "{dialog:?}"),
            other => panic!("no dialog {dialog}: {other:?}"),
        }
        self.hear(Happening::Confirmed(dialog.into()));
    }

    /// A person can press only what is there and not grey.
    fn usable(&self, id: &str) {
        assert_eq!(self.is_usable(id), Some(true), "{id}");
    }

    fn is_usable(&self, id: &str) -> Option<bool> {
        self.screen()
            .iter()
            .find_map(|element| match &element.body {
                Body::Button(button) if element.id == id => Some(button.enabled),
                Body::Menu(menu) => {
                    let item = menu.items.iter().find(|item| item.id == id);
                    item.map(|item| item.enabled)
                }
                _ => None,
            })
    }

    fn has(&self, id: &str) -> bool {
        self.screen().iter().any(|element| element.id == id)
    }

    /// What is in this field now.
    fn typed(&self, id: &str) -> String {
        let screen = self.screen();
        let field = screen.into_iter().find(|element| element.id == id);
        match field.map(|element| element.body) {
            Some(Body::Field(field)) => field.value,
            other => panic!("no field {id}: {other:?}"),
        }
    }

    /// The one question to Home about an archive.
    fn question(&self) -> (u64, &'static str, Value) {
        let mut found = self.asked.iter().filter_map(|ask| match ask {
            Ask::Archive {
                tag,
                operation,
                action,
                params,
            } => {
                assert_eq!(*action == "write", *operation == COPY);
                Some((*tag, *operation, params.clone()))
            }
            _ => None,
        });
        let first = found.next();
        assert!(found.next().is_none(), "{:?}", self.asked);
        first.unwrap_or_else(|| panic!("no question: {:?}", self.asked))
    }

    fn library(&self) -> (u64, &'static str, bool, Value) {
        let found = self.asked.iter().find_map(|ask| match ask {
            Ask::Library {
                tag,
                operation,
                change,
                params,
            } => Some((*tag, *operation, *change, params.clone())),
            _ => None,
        });
        found.unwrap_or_else(|| panic!("nothing of Library: {:?}", self.asked))
    }

    /// Home's answer to the question that was asked last.
    fn answers(&mut self, answer: Value) {
        let (tag, ..) = self.question();
        self.app.told(tag, Ok(answer));
        self.step();
    }

    fn library_answers(&mut self, answer: Result<Value, &str>) {
        let (tag, ..) = self.library();
        self.app.told(tag, answer.map_err(String::from));
        self.step();
    }

    fn opened(answer: Value) -> Self {
        let mut home = Self::default();
        home.message(URI);
        assert_eq!(home.question().1, LIST);
        assert!(home.text().contains("Reading the archive…"));
        home.answers(answer);
        home
    }

    /// Everything a window says, in order.
    fn text(&self) -> String {
        let mut said = Vec::new();
        for element in self.screen() {
            match element.body {
                Body::Text(text) => said.extend(text.spans.into_iter().map(|span| span.text)),
                Body::Status(status) => said.push(status.text),
                Body::Button(button) => said.push(button.label),
                Body::Progress(progress) => said.push(progress.label),
                Body::Dialog(dialog) => said.push(dialog.title),
                Body::Rows(rows) if rows.total == 0 => said.push(rows.empty),
                Body::Field(field) => said.push(field.problem),
                Body::Choice(choice) => {
                    let chosen = |option: &OptionRow| choice.chosen.contains(&option.key);
                    said.extend(
                        choice
                            .options
                            .into_iter()
                            .map(|option| match chosen(&option) {
                                true => format!("({})", option.label),
                                false => option.label,
                            }),
                    );
                }
                _ => {}
            }
        }
        said.join("\n")
    }

    /// The rows as `level name note`, each with its key.
    fn names(&self) -> Vec<(String, String)> {
        let line = |row: Row| {
            let words = [0, 1].map(|at| row.cells[at].first().map_or("", |span| &span.text));
            let line = format!("{} {} {}", row.level, words[0], words[1]);
            (line, row.key)
        };
        self.rows(archive::ITEMS).into_iter().map(line).collect()
    }

    fn key(&self, name: &str) -> String {
        let names = self.names();
        let found = names.iter().find(|(line, _)| line.contains(name));
        found
            .unwrap_or_else(|| panic!("no {name} in {names:?}"))
            .1
            .clone()
    }

    fn choose(&mut self, names: &[&str]) {
        let keys = names.iter().map(|name| self.key(name)).collect();
        self.hear(Happening::RowsChosen(archive::ITEMS.into(), keys));
    }

    fn search(&mut self, words: &str) {
        self.hear(Happening::Typed(archive::SEARCH.into(), words.into()));
    }

    /// Presses Extract, says yes, and gives what Home is asked.
    fn extract(&mut self) -> Value {
        self.press("extract");
        self.confirm(archive::EXTRACT);
        let (_, operation, params) = self.question();
        assert_eq!((operation, &params["uri"]), (COPY, &json!(URI)));
        params
    }
}

fn done(written: u64) -> Value {
    json!({"status": "ok", "data": {"folder": "Documents", "written": written, "skipped": 0, "blocked": 0}})
}

fn refusal(code: &str, message: &str) -> Value {
    json!({"status": "error", "code": code, "message": message})
}

#[test]
fn without_an_archive_the_window_offers_to_open_one_or_to_make_one() {
    let mut home = Home::default();
    home.step();
    assert!(home.text().contains("No archive is open"));
    for message in [
        "",
        "not json",
        "{}",
        r#"{"archive":""}"#,
        r#"{"archive":7}"#,
    ] {
        home.app.message(message.as_bytes());
        home.step();
        assert_eq!(home.asked, []);
    }
    for id in ["extract", "choose.all", "again", "made.open", "nothing"] {
        home.hear(Happening::Pressed(id.into()));
        home.hear(Happening::Confirmed(archive::EXTRACT.into()));
        assert_eq!(home.asked, []);
    }
    home.usable("open");
    home.usable("new");
}

#[test]
fn an_archive_shows_folders_files_sizes_dates_and_what_is_blocked() {
    let rows = vec![
        row("work.md"),
        row("Trip/a.txt"),
        blocked("../c.txt"),
        row("Trip/b.txt"),
    ];
    let mut home = Home::opened(listed(rows));
    let names: Vec<_> = home.names().into_iter().map(|(line, _)| line).collect();
    let wanted = [
        "0 Trip 2 files",
        "1 a.txt 2.0 KB",
        "1 b.txt 2.0 KB",
        "0 ../c.txt ",
        "0 work.md 2.0 KB",
    ];
    assert_eq!(names, wanted);
    let shown = home.rows(archive::ITEMS);
    assert_eq!(shown[0].unfolded, Some(true));
    assert_eq!(shown[1].cells[2][0].when.unwrap().at_ms, 1_700_000_000_000);
    assert!(shown[0].cells[2].is_empty(), "this folder has no date");
    assert!(!shown[3].enabled && shown[3].badges[0].label == "Blocked");
    let said = home.text();
    assert!(
        said.contains("4 items in this archive. 1 item is blocked."),
        "{said}"
    );
    assert!(said.starts_with("Holiday photos.zip\n"), "{said}");

    let trip = home.key("Trip");
    home.hear(Happening::RowUnfolded(
        archive::ITEMS.into(),
        trip.clone(),
        false,
    ));
    assert_eq!(home.names().len(), 3);
    home.hear(Happening::RowUnfolded(archive::ITEMS.into(), trip, true));
    assert_eq!(home.names().len(), 5);
}

#[test]
fn a_file_shows_its_beginning_and_a_folder_what_is_in_it() {
    let rows = vec![
        row("Trip/a.txt"),
        row("Trip/b.png"),
        row("c.md"),
        blocked("../way out"),
    ];
    let mut home = Home::opened(listed(rows));
    assert!(!home.has("look"), "the list has the whole window");
    let open = |home: &mut Home, name: &str| {
        let key = home.key(name);
        home.hear(Happening::RowOpened(archive::ITEMS.into(), key));
    };
    open(&mut home, "c.md");
    assert!(home.text().contains("Reading this file…"));
    let (_, operation, params) = home.question();
    assert_eq!(operation, LOOK);
    assert_eq!(
        params,
        json!({"uri": URI, "number": 2, "revision": "rev:1"})
    );
    home.answers(json!({"status": "ok", "data": {"text": "one\r\n\u{7}two", "truncated": true}}));
    let said = home.text();
    assert!(said.contains("one\n\u{fffd}two"), "{said}");
    assert!(
        said.contains("This is only the beginning of the file."),
        "{said}"
    );

    for (text, words) in [
        (
            json!(null),
            "This file is not plain text. Extract it to open it from Library.",
        ),
        (json!(""), "is empty"),
    ] {
        open(&mut home, "b.png");
        home.answers(json!({"status": "ok", "data": {"text": text, "truncated": false}}));
        assert!(home.text().contains(words));
    }
    open(&mut home, "b.png");
    home.answers(refusal("refused", "Home cannot read it."));
    assert!(home.text().contains("Home cannot read it."));

    // An answer that comes after the person went on is not shown.
    open(&mut home, "a.txt");
    let (late, ..) = home.question();
    open(&mut home, "Trip");
    assert_eq!(home.asked, []);
    home.app
        .told(late, Ok(json!({"status": "ok", "data": {"text": "late"}})));
    home.step();
    let said = home.text();
    assert!(
        said.contains("A folder with 2 files.") && !said.contains("late"),
        "{said}"
    );
    open(&mut home, "way out");
    assert_eq!(home.asked, [], "a blocked item is not read");
    // The way back of a phone, and the button beside the list on a desk.
    // Home's page itself brings the keyboard back on a phone, and the person may
    // be further by now.
    let to_the_list = [Ask::Focus(archive::ITEMS)];
    for (back, keyboard) in [
        (Happening::Left(archive::PANES.into()), &[][..]),
        (Happening::Pressed("look.close".into()), &to_the_list[..]),
    ] {
        assert!(home.has("look"));
        home.hear(back);
        assert!(!home.has("look"));
        assert_eq!(home.asked, keyboard, "where the keyboard goes");
        let screen = home.screen();
        let list = screen.iter().find(|element| element.id == archive::ITEMS);
        let Some(Body::Rows(list)) = list.map(|list| &list.body) else {
            panic!("no list");
        };
        assert_eq!(list.show, Some(0), "at the item that was open");
        open(&mut home, "Trip");
        assert_eq!(home.asked.len(), 1);
    }
    // On a phone the file has the window alone, so the keyboard stays with it.
    home.hear(Happening::Left(archive::PANES.into()));
    home.hear(Happening::WindowShown(WindowWidth::Compact));
    open(&mut home, "Trip");
    assert_eq!(home.asked, []);
}

/// Text of the largest size that Home gives, in the characters that take the
/// most room.
#[test]
fn the_longest_beginning_of_a_file_fits_the_window() {
    let mut home = Home::opened(listed(vec![row("a.txt")]));
    for text in ["x", "\u{1}", "\n", "🍋", "é\n"] {
        let key = home.key("a.txt");
        home.hear(Happening::RowOpened(archive::ITEMS.into(), key));
        let text = text.repeat(64 * 1024 / text.len());
        home.answers(json!({"status": "ok", "data": {"text": text, "truncated": false}}));
        assert!(home.text().len() >= 40 * 1024 || text.trim().is_empty());
    }
}

#[test]
fn extract_takes_what_was_chosen_else_what_was_found_else_everything() {
    let rows = vec![
        row("Trip/a.txt"),
        row("Trip/b.md"),
        blocked("Trip/link"),
        row("work.md"),
        row("z.txt"),
    ];
    let mut home = Home::opened(listed(rows));
    let all = home.extract();
    assert_eq!(
        (&all["everything"], &all["items"]),
        (&json!(true), &json!([]))
    );
    assert_eq!(all["revision"], "rev:1");
    assert_eq!(
        all["folder"], "archive-folder",
        "2.0.2 starts with this folder too"
    );
    assert_eq!(
        all["same_name"], "keep_both",
        "2.0.2 starts with this rule too"
    );
    home.answers(done(4));
    assert!(home.text().contains("4 items copied to Documents."));

    home.search(" .MD ");
    assert!(
        home.text().contains("2 of 5 items found."),
        "{}",
        home.text()
    );
    let found = home.extract();
    assert_eq!(
        (&found["everything"], &found["items"]),
        (&json!(false), &json!([[1, 1], [3, 3]]))
    );
    home.answers(done(2));

    home.choose(&["work.md"]);
    let chosen = home.extract();
    assert_eq!(chosen["items"], json!([[3, 3]]));
    home.answers(done(1));

    // A folder stands for all in it, and what is blocked is none of it.
    home.search("");
    home.choose(&["Trip", "z.txt"]);
    assert!(
        home.text().contains("You chose 3 files."),
        "{}",
        home.text()
    );
    home.press("extract");
    let said = home.text();
    assert!(
        said.contains("(What you chose: 3 files)\nEverything: 4 files"),
        "{said}"
    );
    home.hear(Happening::Chosen(
        "extract.what".into(),
        vec!["everything".into()],
    ));
    assert!(home.text().contains("(Everything: 4 files)"));
    home.hear(Happening::Chosen(
        "extract.what".into(),
        vec!["chosen".into()],
    ));
    home.confirm(archive::EXTRACT);
    assert_eq!(home.question().2["items"], json!([[0, 1], [4, 4]]));
}

#[test]
fn a_choice_stays_while_the_person_searches_and_folds() {
    let rows = vec![row("Trip/a.txt"), row("Trip/b.md"), row("work.md")];
    let mut home = Home::opened(listed(rows));
    home.choose(&["a.txt"]);
    home.search("md");
    home.choose(&["work.md"]);
    home.search("");
    let key = home.key("Trip");
    home.hear(Happening::RowUnfolded(archive::ITEMS.into(), key, false));
    assert!(home.text().contains("You chose 2 files."));
    home.choose(&[]);
    assert!(
        home.text().contains("You chose 1 file."),
        "the one that was not in the list"
    );
    home.press("choose.all");
    assert!(home.text().contains("You chose 3 files."));
    assert_eq!(home.is_usable("choose.none"), Some(true));
    home.press("choose.none");
    assert!(!home.text().contains("You chose"));
    assert_eq!(home.is_usable("choose.none"), Some(false));
}

#[test]
fn an_item_is_chosen_from_its_menu_as_on_a_phone() {
    let rows = vec![row("a.txt"), row("b.txt"), blocked("../way out")];
    let mut home = Home::opened(listed(rows));
    let turn = |home: &mut Home, name: &str| {
        let key = home.key(name);
        let item = Happening::RowPressed(archive::ITEMS.into(), key, "row.choose".into());
        home.hear(item);
    };
    turn(&mut home, "a.txt");
    turn(&mut home, "b.txt");
    assert!(home.text().contains("You chose 2 files."));
    turn(&mut home, "a.txt");
    turn(&mut home, "way out");
    assert!(home.text().contains("You chose 1 file."));
    assert_eq!(home.extract()["items"], json!([[1, 1]]));
}

#[test]
fn one_item_is_extracted_from_its_menu_and_from_its_preview() {
    let rows = vec![row("Trip/a.txt"), row("b.txt"), blocked("../way out")];
    let mut home = Home::opened(listed(rows));
    home.choose(&["a.txt"]);
    let pressed = |key| Happening::RowPressed(archive::ITEMS.into(), key, "row.extract".into());
    let key = home.key("b.txt");
    home.hear(pressed(key));
    home.confirm(archive::EXTRACT);
    assert_eq!(home.question().2["items"], json!([[1, 1]]));
    home.answers(done(1));
    let key = home.key("Trip");
    home.hear(Happening::RowOpened(archive::ITEMS.into(), key));
    home.press("look.extract");
    home.confirm(archive::EXTRACT);
    assert_eq!(home.question().2["items"], json!([[0, 0]]));
    home.answers(done(1));
    let key = home.key("way out");
    home.hear(pressed(key));
    assert!(
        !home.text().contains("Extract from"),
        "a blocked item is not offered"
    );
}

#[test]
fn the_folder_the_new_folder_and_the_rule_for_same_names_are_the_persons_choice() {
    let mut home = Home::opened(listed(vec![row("a.txt")]));
    home.press("extract");
    let said = home.text();
    assert!(said.contains("Extract from Holiday photos.zip"), "{said}");
    assert!(
        said.contains("(the folder of this archive)\nDocuments"),
        "{said}"
    );
    assert!(said.contains("(Keep both)\nReplace\nLeave out"), "{said}");
    let chosen = |id: &str, key: &str| Happening::Chosen(id.into(), vec![key.into()]);
    home.hear(chosen("extract.folder", "documents"));
    home.hear(chosen("extract.folder", "/etc"));
    home.hear(chosen("extract.same-name", "skip"));
    home.hear(chosen("extract.same-name", "burn"));
    let typed = |name: &str| Happening::Typed("extract.inside".into(), name.into());
    for bad in ["a/b", "..", "a\\b", "C:"] {
        home.hear(typed(bad));
        assert!(home.text().contains("A folder's name has at most"), "{bad}");
        // Home takes no yes to a grey dialog. If one comes, nothing is asked.
        let dialog = Happening::Confirmed(archive::EXTRACT.into());
        home.hear(dialog);
        assert_eq!(home.asked, []);
        home.press("extract");
    }
    home.hear(typed(" 2026 "));
    home.confirm(archive::EXTRACT);
    let (_, _, asked) = home.question();
    assert_eq!(asked["folder"], "documents");
    assert_eq!(asked["inside"], "2026");
    assert_eq!(asked["same_name"], "skip");
    assert!(home.text().contains("Copying to Documents/2026…"));
    // What the person set stays for the next time.
    home.answers(done(1));
    home.press("extract");
    assert!(home.text().contains("(Documents)"));
    home.hear(Happening::Left(archive::EXTRACT.into()));
    assert!(!home.text().contains("Extract from"));
    assert_eq!(home.asked, []);
}

#[test]
fn a_long_copy_says_how_far_it_is_and_stops_when_the_person_says_so() {
    let mut home = Home::opened(listed(vec![row("a.txt"), row("b.txt")]));
    home.extract();
    assert_eq!(home.is_usable("extract"), Some(false));
    let working = |done: u64| json!({"status": "error", "code": "working", "message": "…", "done": done, "of": 5_000});
    home.answers(working(0));
    assert_eq!(home.question().2, json!({"uri": URI, "copying": "wait"}));
    home.answers(working(1_250));
    let said = home.text();
    let far = "Copying to the folder of this archive: 1,250 of 5,000 items";
    assert!(said.contains(far), "{said}");
    // The list and the files can be looked at in the meantime.
    let (copying, ..) = home.question();
    let key = home.key("a.txt");
    home.hear(Happening::RowOpened(archive::ITEMS.into(), key));
    assert_eq!(home.question().1, LOOK);
    home.answers(json!({"status": "ok", "data": {"text": "hello", "truncated": false}}));
    assert!(home.text().contains("hello"));

    home.hear(Happening::Left(archive::COPYING.into()));
    assert_eq!(home.question().2, json!({"uri": URI, "copying": "stop"}));
    assert!(home.text().contains("Stopping…"));
    home.answers(json!({"status": "ok", "data": {}}));
    home.hear(Happening::Left(archive::COPYING.into()));
    assert_eq!(home.asked, [], "one stop is enough");
    let mut stopped = done(1_300);
    stopped["data"]["stopped"] = json!(true);
    home.app.told(copying, Ok(stopped));
    home.step();
    let said = home.text();
    assert!(
        said.contains("1,300 items copied to Documents. You stopped it."),
        "{said}"
    );
    assert_eq!(home.is_usable("extract"), Some(true));
}

#[test]
fn the_end_of_a_copy_says_what_was_left_out_and_why() {
    let mut home = Home::opened(listed(vec![row("a.txt"), row("b.txt")]));
    let mut counts = done(1);
    counts["data"]["skipped"] = json!(2);
    counts["data"]["blocked"] = json!(1);
    counts["data"]["why"] = json!("Your disk is full.");
    for (answer, said) in [
        (counts, "1 item copied to Documents. 2 items not copied. 1 item blocked. The rest was not copied: Your disk is full."),
        (done(0), "Nothing was copied to Documents."),
        (refusal("not_confirmed", "Home has no confirmation from you."), "Home has no confirmation from you."),
        (refusal("not_opened", "Open this archive from Library."), "Open this archive from Library."),
        (json!({}), NO_ANSWER),
    ] {
        home.choose(&["a.txt"]);
        home.extract();
        home.answers(answer);
        assert!(home.text().contains(said), "{said} is not in {}", home.text());
        assert!(home.text().contains("You chose 1 file."), "the choice is kept to try again");
    }
    let (tag, ..) = {
        home.extract();
        home.question()
    };
    home.app.told(tag, Err("Home is locked.".into()));
    home.step();
    assert!(home.text().contains("Home is locked."));
}

#[test]
fn thousands_of_items_come_in_parts_and_are_all_there() {
    let of = 10_000;
    let rows: Vec<_> = (0..of)
        .map(|at| row(&format!("{:02}/{at}.jpg", at % 40)))
        .collect();
    let mut home = Home::default();
    home.message(URI);
    let mut from = 0;
    for part in rows.chunks(1_700) {
        let (_, _, params) = home.question();
        assert_eq!(params["from"], from);
        assert_eq!(params["revision"], if from == 0 { "" } else { "rev:1" });
        let mut answer = listed(part.to_vec());
        answer["data"]["from"] = json!(from);
        answer["data"]["total"] = json!(of);
        if from > 0 {
            answer["data"].as_object_mut().unwrap().remove("folders");
        }
        home.answers(answer);
        from += part.len();
        let ready = home.is_usable("extract").is_some();
        assert_eq!(ready, from == of);
    }
    assert_eq!(home.names().len(), 40, "a large archive opens folded");
    assert!(home.text().contains("10,000 items in this archive."));
    home.search("JPG");
    assert_eq!(home.names().len(), of);
    assert_eq!(
        home.is_usable("choose.all"),
        Some(false),
        "Home shows 1,000 as chosen"
    );
    let found = home.extract();
    assert_eq!(found["items"], json!([[0, of - 1]]));
    home.answers(done(of as u64));
    assert!(home.text().contains("10,000 items copied"));
    home.search("");
    home.press("choose.all");
    assert!(home.text().contains("You chose 10,000 files."));
    // Every second one of a folder: many short ranges still fit a question.
    home.search("0/");
    let keys: Vec<_> = home
        .names()
        .into_iter()
        .map(|(_, key)| key)
        .step_by(2)
        .collect();
    home.press("choose.none");
    home.hear(Happening::RowsChosen(archive::ITEMS.into(), keys));
    assert!(home.extract().to_string().len() < 64 * 1024);
}

#[test]
fn entry_limit_keeps_preview_and_stops_copy_before_confirmation() {
    let mut answer = listed(vec![row("a.txt")]);
    answer["data"]["truncated"] = json!(true);
    answer["data"]["truncated_reason"] = json!("entry_limit");
    let mut home = Home::opened(answer);
    assert_eq!(home.is_usable("extract"), Some(false));
    assert_eq!(home.is_usable("row.extract"), Some(false));
    assert!(home.text().contains("too many items"));
    home.press("choose.all");
    home.search("a.txt");
    assert_eq!(home.is_usable("extract"), Some(false));
    home.hear(Happening::Pressed("extract".into()));
    assert!(!home.has(archive::EXTRACT));
    let key = home.key("a.txt");
    home.hear(Happening::RowOpened(archive::ITEMS.into(), key));
    assert_eq!(home.question().1, LOOK);
    home.answers(json!({"status": "ok", "data": {"text": "first"}}));
    assert_eq!(home.is_usable("look.extract"), Some(false));
    assert!(home.has("look.limit"));
}

#[test]
fn binary_preview_only_suggests_extraction_when_available() {
    for (reason, why) in [
        ("entry_limit", "too many items"),
        ("expanded_limit", "too large"),
    ] {
        let mut answer = listed(vec![row("image.png")]);
        answer["data"]["truncated"] = json!(true);
        answer["data"]["truncated_reason"] = json!(reason);
        let mut home = Home::opened(answer);
        assert_eq!(home.is_usable("extract"), Some(false));
        assert_eq!(home.is_usable("row.extract"), Some(false));
        let key = home.key("image.png");
        home.hear(Happening::RowOpened(archive::ITEMS.into(), key));
        assert_eq!(home.question().1, LOOK);
        home.answers(json!({"status": "ok", "data": {"text": null}}));
        assert_eq!(home.is_usable("look.extract"), Some(false));
        assert!(home.has("look.limit"));
        let said = home.text();
        assert!(said.contains(why), "{said}");
        assert!(said.contains("This file is not plain text."), "{said}");
        assert!(!said.contains("Extract it"), "{said}");
    }
}

#[test]
fn an_archive_with_more_than_home_lists_is_still_copied_whole() {
    let mut answer = listed(vec![blocked("../x")]);
    answer["data"]["truncated"] = json!(true);
    let mut home = Home::opened(answer);
    let said = home.text();
    assert!(said.contains("This list ends at 1 item."), "{said}");
    assert_eq!(home.extract()["everything"], json!(true));
    home.answers(done(12_000));
    let mut home = Home::opened(listed(vec![blocked("../x")]));
    assert_eq!(
        home.is_usable("extract"),
        Some(false),
        "nothing in it can be copied"
    );
    let empty = Home::opened(listed(vec![]));
    assert!(empty.text().contains("This archive is empty."));
    assert_eq!(empty.is_usable("extract"), Some(false));
    home.hear(Happening::Pressed("extract".into()));
    assert_eq!(home.asked, []);
}

/// The search looks through the items that Home listed. The window goes on
/// saying that the archive has more, and offers to copy all of it.
#[test]
fn a_search_in_a_list_that_ends_early_says_that_the_archive_has_more() {
    let mut answer = listed(vec![row("a.txt"), row("b.txt"), row("c.md")]);
    answer["data"]["truncated"] = json!(true);
    let mut home = Home::opened(answer);
    let ends = "This list ends at 3 items. The archive has more.";
    home.search("zzz-last");
    let said = home.text();
    let found = format!("0 of 3 items found. {ends}");
    assert!(said.contains(&found), "{said}");
    let none = "Nothing in this list has “zzz-last” in its name.";
    assert!(said.contains(none), "{said}");
    home.press("extract");
    let said = home.text();
    assert!(said.contains("(Everything in the archive)"), "{said}");
    home.hear(Happening::Left(archive::EXTRACT.into()));

    home.search("txt");
    let said = home.text();
    let found = format!("2 of 3 items found. {ends}");
    assert!(said.contains(&found), "{said}");
    home.press("extract");
    let said = home.text();
    let offers = "(What the search found in this list: 2 files)\nEverything in the archive";
    assert!(said.contains(offers), "{said}");
    // A list with all in it promises no more than there is.
    let mut home = Home::opened(listed(vec![row("a.txt"), row("b.txt")]));
    home.search("a.txt");
    let said = home.text();
    assert!(said.contains("1 of 2 items found."), "{said}");
    assert!(!said.contains("has more"), "{said}");
}

#[test]
fn homes_words_are_shown_when_an_archive_cannot_be_read_and_the_person_can_try_again() {
    let mut home = Home::default();
    home.message(URI);
    home.answers(refusal("working", "Home is still working on this archive."));
    assert_eq!(home.question().1, LIST, "the app asks again");
    home.answers(refusal("unsupported", "Archive opens ZIP files."));
    assert!(home.text().contains("Archive opens ZIP files."));
    home.press("again");
    assert_eq!(home.question().1, LIST);
    let (tag, ..) = home.question();
    home.app.told(tag, Err("this app is stopping".into()));
    home.step();
    assert!(home.text().contains("this app is stopping"));
    home.message("localhost://Users/me/b.tar");
    home.answers(listed(vec![]));
    // Home that never gets done is not asked for ever.
    home.press("open");
    home.hear(Happening::Left(chooser::DIALOG.into()));
    home.message("localhost://Users/me/b.tar");
    for _ in 0..PATIENCE {
        home.answers(refusal("working", "Home is still working on this archive."));
    }
    home.answers(refusal("working", "Home is still working on this archive."));
    assert!(home
        .text()
        .contains("Home is still working on this archive."));
    assert_eq!(home.asked, []);
}

#[test]
fn an_archive_that_changed_is_read_again_and_nothing_is_copied() {
    let mut home = Home::opened(listed(vec![row("a.txt")]));
    home.extract();
    home.answers(refusal("changed", "This archive was changed."));
    assert_eq!(home.question().1, LIST);
    home.answers(listed(vec![row("other.txt")]));
    let said = home.text();
    assert!(
        said.contains("This archive was changed. This is what is in it now."),
        "{said}"
    );
    assert!(home.names()[0].0.contains("other.txt"));
    // Also between two parts of the list.
    home.message(URI);
    let mut part = listed(vec![row("a.txt")]);
    part["data"]["total"] = json!(2);
    home.answers(part);
    assert_eq!(home.question().2["from"], 1);
    home.answers(refusal("changed", "This archive was changed."));
    assert_eq!(home.question().2["from"], 0);
    home.answers(listed(vec![row("b.txt")]));
    assert_eq!(home.names().len(), 1);
}

/// The file is replaced while a copy goes on, and the person opens an item. The
/// copy stays in sight with its Stop, and the new list comes when it has ended.
#[test]
fn a_copy_stays_in_sight_when_the_archive_changes_meanwhile() {
    let later = "What is in it now is shown when this copy is done.";
    let now = "This archive was changed. This is what is in it now.";
    let far = "Copying to the folder of this archive: 40 of 120 items";
    let working = json!({"status": "error", "code": "working", "done": 40, "of": 120});
    let gone = "This archive is not in your Library any more.";
    for renewed in [listed(vec![row("other.txt")]), refusal("missing", gone)] {
        let mut home = Home::opened(listed(vec![row("a.txt"), row("b.txt")]));
        home.extract();
        home.answers(working.clone());
        let (copy, ..) = home.question();
        let key = home.key("a.txt");
        home.hear(Happening::RowOpened(archive::ITEMS.into(), key));
        home.answers(refusal(
            "changed",
            "This archive was changed. Open it again.",
        ));
        assert_eq!(home.asked, [], "the list waits for the copy");
        let said = home.text();
        assert!(said.contains(far) && said.contains(later), "{said}");
        assert!(!said.contains("Reading this file…"), "{said}");
        assert_eq!(home.is_usable("extract"), Some(false));
        home.hear(Happening::Left(archive::COPYING.into()));
        assert_eq!(home.question().2, json!({"uri": URI, "copying": "stop"}));
        assert!(home.text().contains("Stopping…"));
        home.answers(json!({"status": "ok", "data": {}}));

        // What the person chooses for a new ZIP file is not lost with the list.
        home.press("new");
        let mut stopped = done(50);
        stopped["data"]["stopped"] = json!(true);
        home.app.told(copy, Ok(stopped));
        home.step();
        assert_eq!(home.question().1, LIST, "now it is read again");
        assert!(home.has(chooser::DIALOG));
        let ended = "50 items copied to Documents. You stopped it.";
        assert!(home.text().contains(ended), "{}", home.text());
        let is_there = renewed["status"] == "ok";
        home.answers(renewed);
        let said = home.text();
        assert!(said.contains(ended), "{said}");
        assert_eq!(said.contains(now), is_there, "{said}");
        assert_eq!(said.contains(gone), !is_there, "{said}");
        assert!(!said.contains("Copying") && !said.contains(later), "{said}");
        if is_there {
            assert!(home.names()[0].0.contains("other.txt"));
            home.hear(Happening::Left(chooser::DIALOG.into()));
            home.extract();
            assert!(!home.text().contains(now), "it is said until the next copy");
            home.answers(done(1));
            assert_eq!(home.asked, [], "it is not read once more");
        }
    }
}

/// Home gives each archive a window of its own. If one comes here all the same,
/// a copy that goes on is not disturbed.
#[test]
fn a_copy_goes_on_when_an_archive_is_opened_in_the_same_window() {
    let mut home = Home::opened(listed(vec![row("a.txt")]));
    home.extract();
    let (copy, ..) = home.question();
    home.message(URI);
    assert_eq!(home.asked, []);
    home.message("localhost://Users/me/b.zip");
    assert_eq!(home.asked, []);
    assert!(home.text().contains(STILL_COPIES));
    home.app.told(copy, Ok(done(1)));
    home.step();
    assert!(home.text().contains("1 item copied to Documents."));
    home.message("localhost://Users/me/b.zip");
    home.answers(listed(vec![row("b.txt")]));
    assert_eq!(home.names().len(), 1);
    assert!(!home.text().contains("copied"));
}

fn places() -> Value {
    json!({"places": [
        {"id": "localhost://Users/me/Documents", "name": "Documents", "kind": "directory"},
        {"id": "localhost://WebSpaces", "name": "Spaces", "kind": "webspace-root"},
        {"id": "localhost://Users/me/.Trash", "name": "Trash", "kind": "directory"},
    ]})
}

fn object(name: &str, kind: &str) -> Value {
    let id = format!("localhost://Users/me/Documents/{name}");
    json!({"id": id, "name": name, "kind": kind, "size": 5_000, "media_type": "x/y"})
}

fn list_names(home: &Home) -> Vec<String> {
    let rows = home.rows(chooser::LIST);
    rows.into_iter()
        .map(|row| row.cells[0][0].text.clone())
        .collect()
}

fn open_row(home: &mut Home, name: &str) {
    let rows = home.rows(chooser::LIST);
    let row = rows.iter().find(|row| row.cells[0][0].text == name);
    let key = row.unwrap_or_else(|| panic!("no {name}")).key.clone();
    home.hear(Happening::RowOpened(chooser::LIST.into(), key));
}

#[test]
fn any_folder_of_the_library_can_be_the_one_to_copy_to() {
    let mut home = Home::opened(listed(vec![row("a.txt")]));
    home.press("extract");
    home.press("extract.other");
    assert!(home.text().contains("Copy to which folder?"));
    assert!(
        !home.text().contains("Extract from"),
        "one dialog at a time"
    );
    let (_, operation, change, params) = home.library();
    assert_eq!((operation, change, params), ("places", false, json!({})));
    home.library_answers(Ok(places()));
    assert_eq!(
        list_names(&home),
        ["Documents", "Spaces"],
        "nothing goes into Trash"
    );
    open_row(&mut home, "Documents");
    let (_, operation, _, params) = home.library();
    assert_eq!(operation, "list");
    assert_eq!(
        params,
        json!({"id": "localhost://Users/me/Documents", "from": 0, "max": 500})
    );
    let objects = [
        object("Trips", "folder"),
        object("a.zip", "file"),
        object("b", "link"),
    ];
    home.library_answers(Ok(json!({"total": 3, "objects": objects})));
    assert_eq!(list_names(&home), ["Trips"]);
    open_row(&mut home, "Trips");
    home.library_answers(Ok(json!({"total": 0, "objects": []})));
    assert!(home.text().contains("There is no folder in here."));
    home.confirm(chooser::DIALOG);
    assert!(home.text().contains("(Documents/Trips)"), "{}", home.text());
    home.confirm(archive::EXTRACT);
    let (_, _, asked) = home.question();
    assert_eq!(asked["folder"], "localhost://Users/me/Documents/Trips");
}

#[test]
fn a_space_only_replaces_and_the_dialog_says_so() {
    let mut home = Home::opened(listed(vec![row("a.txt")]));
    home.press("extract");
    home.press("extract.other");
    home.library_answers(Ok(places()));
    open_row(&mut home, "Spaces");
    let mut space = object("Projects", "folder");
    space["id"] = json!("localhost://WebSpaces/Operator/Projects");
    home.library_answers(Ok(json!({"total": 1, "objects": [space]})));
    open_row(&mut home, "Projects");
    home.library_answers(Ok(json!({"total": 0, "objects": []})));
    home.confirm(chooser::DIALOG);
    let said = home.text();
    assert!(
        said.contains("In a Space, a new file takes the place"),
        "{said}"
    );
    assert!(!said.contains("Keep both"), "{said}");
    home.confirm(archive::EXTRACT);
    assert_eq!(home.question().2["same_name"], "replace");
}

/// Home makes no new folder in a Space, and the dialog asks for none there. A
/// name that was typed for a folder before is not sent, and is still there when
/// the person goes back to a folder.
#[test]
fn a_name_for_a_new_folder_does_not_go_along_into_a_space() {
    let typed = |name: &str| Happening::Typed("extract.inside".into(), name.into());
    let to = |key: &str| Happening::Chosen("extract.folder".into(), vec![key.into()]);
    for name in ["Trip", "a/b"] {
        let mut home = Home::opened(listed(vec![row("a.txt")]));
        home.press("extract");
        home.hear(to("documents"));
        home.hear(typed(name));
        home.press("extract.other");
        home.library_answers(Ok(places()));
        open_row(&mut home, "Spaces");
        let mut space = object("Projects", "folder");
        space["id"] = json!("localhost://WebSpaces/Operator/Projects");
        home.library_answers(Ok(json!({"total": 1, "objects": [space]})));
        open_row(&mut home, "Projects");
        home.library_answers(Ok(json!({"total": 0, "objects": []})));
        home.confirm(chooser::DIALOG);
        assert!(!home.has("extract.inside"), "{name}");
        // The button is not grey for a field that nobody sees.
        home.confirm(archive::EXTRACT);
        let (_, _, asked) = home.question();
        assert_eq!(asked["folder"], "localhost://WebSpaces/Operator/Projects");
        assert_eq!(asked["inside"], "", "{name}");
        assert!(home.text().contains("Copying to Spaces/Projects…"));
        home.answers(done(1));
        home.press("extract");
        home.hear(to("documents"));
        assert_eq!(home.typed("extract.inside"), name);
    }
}

#[test]
fn another_archive_is_opened_by_home_and_comes_as_a_message() {
    let mut home = Home::default();
    home.step();
    home.press("open");
    home.library_answers(Err("Allow Archive to look into your Library first."));
    assert!(home
        .text()
        .contains("Allow Archive to look into your Library first."));
    // A no takes nothing away: Library itself opens archives and makes ZIPs.
    home.press(chooser::LIBRARY);
    let library = Ask::App {
        press: Some(1),
        app: "library",
    };
    assert_eq!(home.asked, [library]);
    home.app.refused("Library is not here now.".into());
    home.step();
    assert!(home.text().contains("Library is not here now."));
    home.press("open");
    home.library_answers(Err("Allow Archive to look into your Library first."));
    home.hear(Happening::Left(chooser::DIALOG.into()));
    assert!(!home.text().contains("Allow Archive"));
    home.press("open");
    home.library_answers(Ok(places()));
    open_row(&mut home, "Documents");
    let mut refused = object("no.zip", "file");
    refused["blocked"] = json!("not yours");
    let objects = [
        object("Old.TAR.GZ", "file"),
        object("a.txt", "file"),
        object("In", "folder"),
        refused,
    ];
    home.library_answers(Ok(json!({"total": 4, "objects": objects})));
    assert_eq!(list_names(&home), ["Old.TAR.GZ", "In"]);
    open_row(&mut home, "In");
    home.library_answers(Ok(json!({"total": 0, "objects": []})));
    assert!(home
        .text()
        .contains("There is no archive and no folder in here."));
    home.press(chooser::UP);
    home.library_answers(Ok(
        json!({"total": 1, "objects": [object("Old.TAR.GZ", "file")]}),
    ));
    // It can be opened as a row, or chosen and then opened.
    home.hear(Happening::RowsChosen(
        chooser::LIST.into(),
        vec!["0".into()],
    ));
    home.confirm(chooser::DIALOG);
    let (_, operation, change, params) = home.library();
    assert_eq!((operation, change), ("show", false));
    assert_eq!(
        params,
        json!({"id": "localhost://Users/me/Documents/Old.TAR.GZ"})
    );
    home.library_answers(Err("This file is gone."));
    assert!(home.text().contains("This file is gone."));
    home.message("localhost://Users/me/Documents/Old.TAR.GZ");
    assert_eq!(home.question().1, LIST);
}

#[test]
fn a_new_zip_is_made_of_what_the_person_chose_and_opens() {
    let mut home = Home::opened(listed(vec![row("a.txt")]));
    home.press("new");
    home.library_answers(Ok(places()));
    // A whole place of the person is not one of the choices.
    home.hear(Happening::RowsChosen(
        chooser::LIST.into(),
        vec!["0".into()],
    ));
    home.hear(Happening::Confirmed(chooser::DIALOG.into()));
    assert_eq!(home.asked, []);
    open_row(&mut home, "Documents");
    let objects = [
        object("In", "folder"),
        object("a.txt", "file"),
        object("b", "link"),
    ];
    home.library_answers(Ok(json!({"total": 3, "objects": objects})));
    assert_eq!(list_names(&home), ["In", "a.txt"]);
    let both = vec!["0".into(), "1".into(), "7".into()];
    home.hear(Happening::RowsChosen(chooser::LIST.into(), both));
    assert!(home.text().contains("2 items chosen"));
    home.confirm(chooser::DIALOG);
    let (_, operation, change, params) = home.library();
    assert_eq!((operation, change), ("compress", true));
    let ids = [
        "localhost://Users/me/Documents/In",
        "localhost://Users/me/Documents/a.txt",
    ];
    assert_eq!(params, json!({ "ids": ids }));
    assert!(home.text().contains("Making the ZIP file…"));
    home.library_answers(Ok(json!({"object": object("Documents.zip", "file")})));
    assert!(home.text().contains("“Documents.zip” is in your Library."));
    // Home opens it by itself when it was quick, else after a press.
    assert_eq!(home.library().1, "show");
    home.library_answers(Err("this needs a press of the person"));
    assert!(!home.text().contains("needs a press"));
    home.press("made.open");
    home.library_answers(Err("Home is busy."));
    assert!(home.text().contains("Home is busy."));
    home.press("made.open");
    home.library_answers(Ok(json!({})));
    assert_eq!(home.is_usable("made.open"), None);

    home.press("new");
    home.library_answers(Ok(places()));
    open_row(&mut home, "Documents");
    home.library_answers(Ok(
        json!({"total": 1, "objects": [object("a.txt", "file")]}),
    ));
    home.hear(Happening::RowsChosen(
        chooser::LIST.into(),
        vec!["0".into()],
    ));
    home.confirm(chooser::DIALOG);
    home.library_answers(Err("These files are more than 100 MiB."));
    assert!(home.text().contains("These files are more than 100 MiB."));
}

#[test]
fn a_folder_of_thousands_comes_in_parts_and_an_earlier_answer_does_not_count() {
    let mut home = Home::default();
    home.step();
    home.press("new");
    let (late, ..) = home.library();
    home.hear(Happening::Left(chooser::DIALOG.into()));
    home.press("new");
    home.app.told(
        late,
        Ok(json!({"places": [{"id": "x", "name": "Late", "kind": "directory"}]})),
    );
    let (tag, ..) = home.library();
    home.step();
    assert!(list_names(&home).is_empty());
    home.app.told(tag, Ok(places()));
    home.step();
    open_row(&mut home, "Documents");
    let all: Vec<_> = (0..3_200)
        .map(|at| object(&format!("{at}.jpg"), "file"))
        .collect();
    for part in all.chunks(500) {
        let (_, operation, _, params) = home.library();
        assert_eq!((operation, &params["max"]), ("list", &json!(500)));
        home.library_answers(Ok(json!({"total": 3_200, "objects": part})));
    }
    assert_eq!(list_names(&home).len(), 3_200);
    assert_eq!(home.asked, []);
}

/// Names of any length, in any letters, and names that are only spaces.
#[test]
fn every_name_is_shown_and_no_window_is_refused_for_one() {
    let long = "é".repeat(2_000);
    let names = [
        long.as_str(),
        " ",
        "a\u{202e}b",
        "\u{1}\n\t",
        "//",
        "",
        "🍋/ /x",
    ];
    let mut rows: Vec<_> = names.iter().map(|name| row(name)).collect();
    rows.extend(names.iter().map(|name| blocked(name)));
    let mut answer = listed(rows);
    answer["data"]["name"] = json!(long);
    answer["data"]["folders"][1]["label"] = json!(long);
    let mut home = Home::opened(answer);
    for (_, key) in home.names() {
        home.hear(Happening::RowOpened(archive::ITEMS.into(), key.clone()));
        let item = Happening::RowPressed(archive::ITEMS.into(), key, "row.extract".into());
        home.hear(item);
        home.hear(Happening::Left(archive::EXTRACT.into()));
    }
    home.search(&"x".repeat(1_000));
    home.search("");
    home.press("choose.none");
    let everything = home.extract();
    assert_eq!(everything["everything"], json!(true));
}

#[path = "screens_tests.rs"]
mod screens;

#[test]
fn a_late_page_of_a_folder_stays_out_of_the_next_folder() {
    let mut home = Home::default();
    home.step();
    home.press("open");
    home.library_answers(Ok(places()));
    open_row(&mut home, "Documents");
    home.library_answers(Ok(json!({"total": 2, "objects": [object("In", "folder")]})));
    let (old, ..) = home.library();
    open_row(&mut home, "In");
    home.library_answers(Ok(
        json!({"total": 1, "objects": [object("inside.zip", "file")]}),
    ));
    home.app.told(
        old,
        Ok(json!({"total": 2, "objects": [object("outside.zip", "file")]})),
    );
    home.step();
    assert_eq!(list_names(&home), ["inside.zip"]);
    home.press(chooser::UP);
    let (left, ..) = home.library();
    home.press(chooser::UP);
    home.library_answers(Ok(places()));
    home.app.told(left, Err("Old folder is gone.".into()));
    home.step();
    assert!(!home.text().contains("Old folder is gone."));
}

#[test]
fn a_failed_stop_leaves_the_copy_in_view_and_stop_available() {
    let mut home = Home::opened(listed(vec![row("a.txt")]));
    home.extract();
    let (copy, ..) = home.question();
    home.hear(Happening::Left(archive::COPYING.into()));
    home.answers(refusal("unavailable", "Home is busy."));
    assert!(home.text().contains("Home is busy."));
    assert!(!home.text().contains("Stopping…"));
    home.hear(Happening::Left(archive::COPYING.into()));
    assert_eq!(home.question().2["copying"], "stop");
    home.answers(json!({"status":"ok", "data":{}}));
    home.app.told(copy, Ok(done(1)));
    home.step();
    assert!(home.text().contains("1 item copied"));
}

#[test]
fn a_stop_after_the_copy_ended_waits_for_how_the_copy_ended() {
    for code in ["nothing", "not_opened", "changed"] {
        let mut home = Home::opened(listed(vec![row("a.txt")]));
        home.extract();
        let (copy, ..) = home.question();
        home.hear(Happening::Left(archive::COPYING.into()));
        home.answers(refusal(code, "Home copies nothing now."));
        assert!(!home.text().contains("Could not stop"), "{code}");
        assert!(home.text().contains("Stopping…"), "{code}");
        home.app.told(copy, Ok(done(1)));
        home.step();
        assert!(home.text().contains("1 item copied"), "{code}");
    }
}

#[test]
fn a_stop_that_came_before_the_copy_began_is_sent_again() {
    let mut home = Home::opened(listed(vec![row("a.txt")]));
    home.extract();
    let (copy, ..) = home.question();
    home.hear(Happening::Left(archive::COPYING.into()));
    home.answers(refusal("nothing", "Home copies nothing now."));
    let working = json!({"status": "error", "code": "working", "message": "…", "done": 0, "of": 1});
    home.app.told(copy, Ok(working));
    home.step();
    let asked: Vec<_> = home
        .asked
        .iter()
        .filter_map(|ask| match ask {
            Ask::Archive { params, .. } => params["copying"].as_str(),
            _ => None,
        })
        .collect();
    assert_eq!(asked, ["wait", "stop"]);
}

#[test]
fn a_partial_copy_keeps_the_choice_and_warns_even_without_an_error_message() {
    for count in ["skipped", "blocked"] {
        let mut home = Home::opened(listed(vec![row("a.txt"), row("b.txt")]));
        home.choose(&["a.txt", "b.txt"]);
        home.extract();
        let mut result = done(1);
        result["data"][count] = json!(1);
        home.answers(result);
        assert!(home.text().contains("You chose 2 files."));
        assert!(home.screen().iter().any(|element| element.id == "notice"
            && matches!(&element.body, Body::Status(status) if status.tone == Tone::Warning)));
    }
}
