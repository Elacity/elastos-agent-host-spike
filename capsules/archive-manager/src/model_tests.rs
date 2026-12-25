use super::*;
use elastos_frame_rules::{action_refusal, control_refusal, MAX_BLOCKS, MAX_SPANS};

const URI: &str = "localhost://Users/me/Downloads/Holiday photos.zip";

fn row(path: &str) -> Value {
    json!({"path": path, "shown": path, "folder": false, "size": 2048, "blocked": false})
}

fn list(rows: Vec<Value>) -> Value {
    json!({
        "revision": "rev:1", "entries": rows, "truncated": false,
        "folders": [
            {"id": "archive-folder", "label": "the folder of this archive"},
            {"id": "documents", "label": "Documents"},
        ],
    })
}

/// The app as the person sees it once Home listed the archive.
fn opened(list: Value) -> Model {
    let mut model = Model::default();
    let question = model
        .event(&message(URI))
        .expect("Archive asks for the list");
    assert_eq!(question.operation, "archive_entries");
    assert_eq!(question.body, json!({ "uri": URI }));
    assert!(text(&model).contains("Reading the archive"));
    model.told(&question, Ok(list));
    model
}

fn message(uri: &str) -> Event {
    Event::Message(json!({ "archive": uri }).to_string().into_bytes())
}

fn pressed(action: &str) -> Event {
    Event::Pressed(action.into())
}

fn selected(action: &str, value: &str) -> Event {
    Event::SelectChanged((action.into(), value.into()))
}

/// Opens one item. Archive waits for Home's answer before it takes the next event.
fn look_at(model: &mut Model, number: &str) {
    if let Some(question) = model.event(&selected("archive.item", number)) {
        model.told(&question, Ok(json!({"text": "", "truncated": false})));
    }
}

fn words(spans: &[Span]) -> String {
    let said = |span: &Span| match span {
        Span::Plain(text) | Span::Strong(text) | Span::Emphasis(text) | Span::Code(text) => {
            text.clone()
        }
    };
    spans.iter().map(said).collect()
}

/// Everything a page says, in order.
fn text(model: &Model) -> String {
    let mut all = String::new();
    for block in model.page() {
        let said = match &block {
            Block::Heading((_, spans)) | Block::Paragraph(spans) => words(spans),
            Block::CodeBlock(text) => text.clone(),
            Block::Button(button) | Block::Composer(button) => words(&button.label),
            Block::Choice(choice) => words(&choice.control.label),
            Block::ModalConfirm(confirm) => {
                format!(
                    "{}\n{}",
                    words(&confirm.opener.label),
                    words(&confirm.prompt)
                )
            }
            Block::Table(table) => {
                let rows = table.rows.iter().map(|row| row.join("|"));
                rows.collect::<Vec<_>>().join("\n")
            }
            other => panic!("Archive shows no {other:?}"),
        };
        all.push_str(&said);
        all.push('\n');
    }
    all
}

fn select_of(model: &Model, action: &str) -> Option<(Vec<String>, String)> {
    model.page().into_iter().find_map(|block| match block {
        Block::Choice(choice) if choice.control.action == action => match choice.state {
            ChoiceState::Select(select) => Some((select.options, select.selected)),
            ChoiceState::Toggle(_) => None,
        },
        _ => None,
    })
}

/// Home refuses a page that breaks one of these. The page would stay as it was.
fn home_takes(model: &Model) {
    let page = model.page();
    assert!(page.len() <= MAX_BLOCKS, "{} blocks", page.len());
    let (mut size, mut spans, mut actions) = (0, 0, BTreeSet::new());
    let mut takes = |text: &str| {
        assert!(control_refusal(text).is_none(), "{text:?}");
        assert!(text.len() <= MAX_TEXT_BYTES, "{} bytes", text.len());
        size += text.len();
    };
    for block in &page {
        let control = match block {
            Block::Heading((_, said)) | Block::Paragraph(said) => {
                spans += said.len();
                takes(&words(said));
                None
            }
            Block::CodeBlock(text) => {
                takes(text);
                None
            }
            Block::Table(table) => {
                let columns = table.headers.len();
                assert!(table.rows.iter().all(|row| row.len() == columns));
                for cell in table.headers.iter().chain(table.rows.iter().flatten()) {
                    takes(cell);
                }
                None
            }
            Block::Button(button) | Block::Composer(button) => Some(button),
            Block::Choice(choice) => {
                if let ChoiceState::Select(select) = &choice.state {
                    assert!((1..=MAX_OPTIONS).contains(&select.options.len()));
                    assert!(select.options.contains(&select.selected));
                    for option in &select.options {
                        assert!(action_refusal(option).is_none(), "{option}");
                        takes(option);
                    }
                    takes(&select.selected);
                }
                Some(&choice.control)
            }
            Block::ModalConfirm(confirm) => {
                spans += confirm.prompt.len();
                takes(&words(&confirm.prompt));
                Some(&confirm.opener)
            }
            other => panic!("Archive shows no {other:?}"),
        };
        if let Some(control) = control {
            assert!(action_refusal(&control.action).is_none());
            assert!(
                actions.insert(control.action.clone()),
                "{} twice",
                control.action
            );
            spans += control.label.len();
            takes(&control.action);
            takes(&words(&control.label));
        }
    }
    assert!(actions.len() <= MAX_BUTTONS, "{actions:?}");
    assert!(
        spans <= MAX_SPANS && size <= MAX_DOCUMENT_BYTES,
        "{size} bytes"
    );
}

#[test]
fn without_an_archive_the_page_says_where_to_open_one() {
    let mut model = Model::default();
    home_takes(&model);
    assert!(text(&model).contains("Open a ZIP, TAR, TAR.GZ or TGZ file from Library."));
    for event in [
        Event::Message(b"not json".to_vec()),
        Event::Message(br#"{"did":"x"}"#.to_vec()),
        Event::Confirmed(EXTRACT.into()),
        pressed("archive.next"),
        selected("archive.item", "1"),
    ] {
        assert_eq!(model.event(&event), None);
        home_takes(&model);
    }
}

#[test]
fn all_that_is_inside_is_listed_with_its_size_and_blocked_items_stay_visible() {
    let mut blocked = row("../outside.txt");
    blocked["blocked"] = json!(true);
    let mut folder = row("Trip");
    folder["folder"] = json!(true);
    folder["size"] = Value::Null;
    let model = opened(list(vec![folder, row("Trip/one.txt"), blocked]));
    let page = text(&model);
    for line in [
        "Holiday photos.zip",
        "3 items in this archive. 1 item blocked.",
        "1|../outside.txt|blocked\n",
        "2|Trip|folder\n",
        "3|Trip/one.txt|2.0 KB\n",
        "Extract everything",
    ] {
        assert!(page.contains(line), "{line} is not in\n{page}");
    }
    home_takes(&model);
}

/// By folder and name, whatever order the archive has them in.
#[test]
fn the_list_is_in_the_order_of_folders_and_names() {
    let names = ["b/2.txt", "b-side/x.txt", "B/1.txt", "a.txt", "b"];
    let mut rows: Vec<_> = names.iter().map(|name| row(name)).collect();
    rows[4]["folder"] = json!(true);
    let mut model = opened(list(rows));
    let page = text(&model);
    let shown: Vec<_> = page.lines().filter(|line| line.contains('|')).collect();
    assert_eq!(
        shown,
        [
            "1|a.txt|2.0 KB",
            "2|b|folder",
            "3|B/1.txt|2.0 KB",
            "4|b/2.txt|2.0 KB",
            "5|b-side/x.txt|2.0 KB",
        ]
    );
    // The number on the page is the item that opens.
    let question = model.event(&selected("archive.item", "4")).unwrap();
    assert_eq!(question.body["entry"], "b/2.txt");
}

#[test]
fn a_file_is_shown_and_can_be_chosen_from_its_own_page() {
    let mut model = opened(list(vec![row("a.txt"), row("b.txt")]));
    let question = model.event(&selected("archive.item", "2")).unwrap();
    assert_eq!(question.operation, "archive_preview_entry");
    assert_eq!(question.action, "read");
    assert_eq!(question.body, json!({"uri": URI, "entry": "b.txt"}));
    let read = json!({"text": "line one\r\n\u{7}line two", "truncated": true});
    model.told(&question, Ok(read));
    let page = text(&model);
    assert!(page.contains("line one\n\u{fffd}line two"), "{page}");
    assert!(
        page.contains("This is only the beginning of the file."),
        "{page}"
    );
    home_takes(&model);

    let choose = |on| Event::ToggleChanged(("archive.choose".into(), on));
    assert_eq!(model.event(&choose(true)), None);
    model.event(&pressed("archive.back"));
    let page = text(&model);
    assert!(page.contains("2|b.txt|2.0 KB, chosen\n"), "{page}");
    assert!(page.contains("Extract the 1 item you chose"), "{page}");
    look_at(&mut model, "2");
    assert!(text(&model).contains("This file is empty."));
    model.event(&choose(false));
    model.event(&pressed("archive.back"));
    assert!(text(&model).contains("Extract everything"));
}

#[test]
fn a_folder_and_a_blocked_item_need_no_answer_from_home() {
    let mut folder = row("Trip");
    folder["folder"] = json!(true);
    let mut blocked = row("way out");
    blocked["blocked"] = json!(true);
    let mut model = opened(list(vec![folder, blocked]));
    assert_eq!(model.event(&selected("archive.item", "1")), None);
    assert!(text(&model).contains("This is a folder."));
    assert!(text(&model).contains("Choose this item for Extract"));
    assert_eq!(model.event(&selected("archive.item", "2")), None);
    assert!(text(&model).contains(
        "This item is blocked: its name, its place or its kind is not safe. It is not copied."
    ));
    assert!(!text(&model).contains("Choose this item for Extract"));
    for unknown in [NONE, "0", "3", "-1", ""] {
        model.event(&pressed("archive.back"));
        assert_eq!(model.event(&selected("archive.item", unknown)), None);
        assert!(text(&model).contains("Extract everything"), "{unknown}");
    }
}

#[test]
fn extract_asks_home_for_the_chosen_items_the_found_ones_or_all() {
    let mut blocked = row("Trip/link");
    blocked["blocked"] = json!(true);
    let rows = vec![row("Trip/a.txt"), row("Trip/b.md"), blocked, row("work.md")];
    let mut model = opened(list(rows));
    let entries = |model: &mut Model| {
        let question = model.event(&Event::Confirmed(EXTRACT.into())).unwrap();
        assert_eq!(question.operation, "archive_extract_entries");
        assert_eq!(question.action, "write");
        assert_eq!(question.body["revision"], "rev:1");
        model.told(&question, Err("no".into()));
        question.body["entries"].clone()
    };
    // In a whole list the names at the top stand for all that is below them.
    assert_eq!(entries(&mut model), json!(["Trip", "work.md"]));
    model.event(&Event::TextSubmitted((
        "archive.find".into(),
        " .MD ".into(),
    )));
    assert_eq!(entries(&mut model), json!(["Trip/b.md", "work.md"]));
    assert!(text(&model).contains("2 items of 4 with “.MD” in the name."));
    assert!(!text(&model).contains("Trip/a.txt"));
    look_at(&mut model, "2");
    model.event(&Event::ToggleChanged(("archive.choose".into(), true)));
    model.event(&pressed("archive.back"));
    assert_eq!(entries(&mut model), json!(["Trip/b.md"]));
    model.event(&pressed("archive.none"));
    model.event(&pressed("archive.all"));
    assert_eq!(entries(&mut model), json!(["Trip", "work.md"]));
}

/// Home copies all below a folder that Archive names, also what is not listed.
#[test]
fn of_a_list_that_is_not_whole_only_its_files_and_a_chosen_folder_are_copied() {
    let mut rows = vec![row("Trip"), row("Trip/a.txt"), row("Trip/link"), row("Zoo")];
    rows[0]["folder"] = json!(true);
    rows[2]["blocked"] = json!(true);
    rows[3]["folder"] = json!(true);
    rows.push(row("work.md"));
    let mut list = list(rows);
    list["truncated"] = json!(true);
    let mut model = opened(list);
    let entries = |model: &mut Model, words: &str| {
        let page = text(model);
        assert!(page.contains(words), "{words} is not in\n{page}");
        home_takes(model);
        let question = model.event(&Event::Confirmed(EXTRACT.into()))?;
        model.told(&question, Err("no".into()));
        Some(question.body["entries"].clone())
    };
    let find = |name: &str| Event::TextSubmitted(("archive.find".into(), name.into()));
    let all = entries(&mut model, "Copy the files in this list from Holiday");
    assert_eq!(all, Some(json!(["Trip/a.txt", "work.md"])));
    model.event(&find("trip"));
    let found = entries(&mut model, "Copy the files found from Holiday");
    assert_eq!(found, Some(json!(["Trip/a.txt"])));
    model.event(&find("zoo"));
    let none = entries(&mut model, "There is no file here to copy out.");
    assert_eq!(none, None);
    // A folder is copied when the person chose it and read what that means.
    model.event(&pressed("archive.all"));
    look_at(&mut model, "1");
    let page = text(&model);
    assert!(
        page.contains("all that is in it, also what this list does not have"),
        "{page}"
    );
    model.event(&Event::ToggleChanged(("archive.choose".into(), true)));
    model.event(&pressed("archive.back"));
    let chosen = entries(&mut model, "Copy the 1 item you chose");
    assert_eq!(chosen, Some(json!(["Trip"])));
}

/// What the page shows as chosen is what is copied, also when one item of a
/// chosen folder is not.
#[test]
fn an_item_that_is_not_chosen_is_not_copied_with_its_folder() {
    let mut rows = Vec::from(
        [
            "Work",
            "Work/notes.txt",
            "Work/old",
            "Work/old/plan.txt",
            "Work/plan.txt",
            "Work/way out",
            "Workshop.txt",
        ]
        .map(row),
    );
    rows[0]["folder"] = json!(true);
    rows[2]["folder"] = json!(true);
    rows[5]["blocked"] = json!(true);
    let mut model = opened(list(rows));
    for (number, on, shown, copied) in [
        ("1", true, "12345", json!(["Work"])),
        ("4", false, "25", json!(["Work/notes.txt", "Work/plan.txt"])),
        (
            "4",
            true,
            "245",
            json!(["Work/notes.txt", "Work/old/plan.txt", "Work/plan.txt"]),
        ),
        ("1", true, "12345", json!(["Work"])),
        ("5", false, "234", json!(["Work/notes.txt", "Work/old"])),
        ("3", false, "2", json!(["Work/notes.txt"])),
        ("1", true, "12345", json!(["Work"])),
        ("1", false, "", json!(["Work", "Workshop.txt"])),
    ] {
        look_at(&mut model, number);
        model.event(&Event::ToggleChanged(("archive.choose".into(), on)));
        model.event(&pressed("archive.back"));
        let page = text(&model);
        let chosen = page.lines().filter(|line| line.ends_with("chosen"));
        let chosen: String = chosen.filter_map(|line| line.split('|').next()).collect();
        assert_eq!(chosen, shown, "{number} {on}\n{page}");
        home_takes(&model);
        let question = model.event(&Event::Confirmed(EXTRACT.into())).unwrap();
        model.told(&question, Err("no".into()));
        assert_eq!(question.body["entries"], copied, "{number} {on}");
    }
}

#[test]
fn the_folder_and_the_rule_for_same_names_are_the_persons_choice() {
    let mut model = opened(list(vec![row("a.txt")]));
    let (folders, chosen) = select_of(&model, "archive.folder").unwrap();
    assert_eq!(folders, ["archive-folder", "documents"]);
    assert_eq!(
        chosen, "archive-folder",
        "2.0.2 starts with this folder too"
    );
    model.event(&selected("archive.folder", "documents"));
    model.event(&selected("archive.folder", "/etc"));
    let same = select_of(&model, "archive.same-name").unwrap();
    assert_eq!(same.0, ["keep-both", "replace", "skip"]);
    assert_eq!(same.1, "keep-both", "2.0.2 starts with this rule too");
    model.event(&selected("archive.same-name", "replace"));
    assert!(text(&model).contains(
        "Copy everything from Holiday photos.zip to Documents? A file with the same name is replaced."
    ));
    let question = model.event(&Event::Confirmed(EXTRACT.into())).unwrap();
    assert_eq!(question.body["folder"], "documents");
    assert_eq!(question.body["same_name"], "replace");
    assert!(text(&model).contains("Copying the files"));
    let done = json!({"folder": "Documents", "written": 1, "skipped": 2, "blocked": 0});
    model.told(&question, Ok(done));
    assert!(text(&model).contains("1 item copied to Documents. 2 items not copied."));
    home_takes(&model);
}

#[test]
fn an_item_that_was_not_written_is_named_with_the_reason() {
    let mut model = opened(list(vec![row("Holiday"), row("way")]));
    let question = model.event(&Event::Confirmed(EXTRACT.into())).unwrap();
    let done = json!({
        "folder": "Documents", "written": 1, "skipped": 0, "blocked": 2,
        "first_blocked": {"path": "Holiday", "reason": "A folder or a link has this name and stays as it is"},
    });
    model.told(&question, Ok(done));
    assert!(text(&model).contains(
        "1 item copied to Documents. 2 items blocked. First blocked: Holiday. A folder or a link has this name and stays as it is."
    ));
    home_takes(&model);
}

#[test]
fn only_the_confirmed_button_extracts() {
    let mut model = opened(list(vec![row("a.txt")]));
    let page = model.page();
    let button = |block: &Block| matches!(block, Block::Button(b) if b.action == EXTRACT);
    assert!(!page.iter().any(button), "a plain button never extracts");
    assert!(page
        .iter()
        .any(|block| matches!(block, Block::ModalConfirm(c) if c.opener.action == EXTRACT)));
    for event in [
        pressed(EXTRACT),
        Event::Confirmed("archive.all".into()),
        Event::TextSubmitted((EXTRACT.into(), "x".into())),
        selected(EXTRACT, "x"),
    ] {
        assert_eq!(model.event(&event), None, "{event:?}");
    }
}

#[test]
fn homes_words_are_shown_when_an_archive_cannot_be_read() {
    let mut model = Model::default();
    let question = model.event(&message(URI)).unwrap();
    model.told(&question, Err("Archive opens ZIP files.".into()));
    assert!(text(&model).contains("Archive opens ZIP files."));
    assert!(select_of(&model, "archive.folder").is_none());
    home_takes(&model);
    // The next archive starts from nothing.
    let next = model.event(&message("localhost://Users/me/b.tar")).unwrap();
    model.told(&next, Ok(list(vec![])));
    let page = text(&model);
    assert!(page.contains("This archive is empty."), "{page}");
    assert!(!page.contains("Archive opens ZIP files."), "{page}");
    assert_eq!(model.event(&Event::Confirmed(EXTRACT.into())), None);
}

#[test]
fn the_fullest_pages_are_taken_by_home() {
    let long = format!("{}/{}.txt", "é".repeat(400), "ordner".repeat(300));
    let mut full = list((0..512).map(|at| row(&format!("{long}{at}"))).collect());
    full["truncated"] = json!(true);
    full["folders"] = (0..MAX_OPTIONS)
        .map(|at| json!({"id": format!("place-{at}"), "label": "F".repeat(200)}))
        .collect();
    let mut model = opened(full);
    model.notice = Some("n".repeat(5000));
    look_at(&mut model, "1");
    model.event(&Event::ToggleChanged(("archive.choose".into(), true)));
    model.event(&pressed("archive.back"));
    // 34 pages of 15 items and one of 2.
    for _ in 0..40 {
        model.event(&pressed("archive.next"));
        home_takes(&model);
    }
    assert!(
        text(&model).contains("You see 511 to 512."),
        "{}",
        text(&model)
    );
    model.event(&Event::TextSubmitted((
        "archive.find".into(),
        "ORDNER".into(),
    )));
    model.event(&pressed("archive.next"));
    home_takes(&model);
    let question = model.event(&selected("archive.item", "16")).unwrap();
    for text in [
        "x".repeat(64 * 1024),
        "🍋".repeat(8000),
        "\u{1}\"\\\n".repeat(9000),
        "\n".repeat(9000),
    ] {
        model.told(&question, Ok(json!({"text": text, "truncated": false})));
        home_takes(&model);
    }
}

/// Home says when a ZIP writes its names in an older way. Archive shows that
/// above the list, also after a copy, and says nothing for any other archive.
#[test]
fn archive_says_when_the_names_of_a_zip_may_look_wrong() {
    let note = "This ZIP writes its names in an older way, so some letters may look wrong.";
    let mut older = list(vec![row("a.txt")]);
    older["note"] = json!(note);
    let mut model = opened(older);
    assert!(text(&model).contains(note), "{}", text(&model));
    let question = model.event(&Event::Confirmed(EXTRACT.into())).unwrap();
    model.told(&question, Err("no".into()));
    assert!(text(&model).contains(note), "{}", text(&model));
    let mut plain = list(vec![row("a.txt")]);
    plain["note"] = Value::Null;
    assert!(!text(&opened(plain)).contains("older way"));
}
