//! What is too long to be saved stays whole where the person wrote it, and a
//! sentence says how much fits.

use serde_json::json;

use crate::home::*;
use crate::tests::{full, Kept, Room};

fn in_field(room: &mut Room, id: &str) -> (String, String) {
    let screen = room.settle();
    let field = screen.into_iter().find_map(|element| match element.body {
        Body::Field(field) if element.id == id => Some((field.value, field.problem)),
        _ => None,
    });
    field.unwrap_or_else(|| panic!("no field {id}"))
}

fn at_the_instructions(room: &mut Room) {
    room.press("go-settings");
    room.tell(Happening::PageShown("settings".into(), "page-words".into()));
}

fn at_the_pictures() -> Room {
    let mut home = Kept {
        models: json!([{ "id": "p", "name": "Painter", "makes": "image", "where": "this-computer", "ready": true }]),
        ..Kept::default()
    };
    home.random = 1;
    let mut room = Room::with(home);
    room.press("go-pictures");
    room
}

#[test]
fn a_setting_that_is_too_long_stays_whole_and_says_how_much_fits() {
    // Letters are counted, not bytes: one of two bytes, and one of four.
    let settings = [
        ("notes", "agentNotes", 4_000, "4,000"),
        ("instruction", "systemPrompt", 8_000, "8,000"),
    ];
    let both = |letter| settings.map(|setting| (letter, setting));
    for (letter, (id, key, most, fits)) in both("\u{e9}").into_iter().chain(both("\u{1f600}")) {
        let mut room = Room::new();
        at_the_instructions(&mut room);
        room.write(id, "Before.");
        let long = letter.repeat(most + 1);
        room.write(id, &long);
        let (value, problem) = in_field(&mut room, id);
        assert_eq!(value, long, "{id}: the words of the person stay whole");
        assert!(
            problem.contains(fits) && problem.contains(&fits.replace("000", "001")),
            "{id}: {problem:?}"
        );
        room.kept();
        assert_eq!(room.home.document[key], "Before.", "{id}: nothing is cut");
        // The window can close; the words are there again, and so is the sentence.
        let mut room = room.again();
        at_the_instructions(&mut room);
        assert_eq!(in_field(&mut room, id), (long, problem));
        room.press("to-chat");
        room.send("Hello");
        let system = room.home.begun[0]["messages"][0]["text"].as_str().unwrap();
        assert!(system.contains("Before."), "{id}: {system}");
        room.answers("Hi");
        // One letter less fits.
        at_the_instructions(&mut room);
        let fitting = letter.repeat(most);
        room.write(id, &fitting);
        assert_eq!(in_field(&mut room, id), (fitting.clone(), String::new()));
        room.kept();
        assert_eq!(room.home.document[key], fitting);
        let mut room = room.again();
        at_the_instructions(&mut room);
        assert_eq!(in_field(&mut room, id), (fitting, String::new()));
    }
}

#[test]
fn spaces_beside_a_setting_that_fits_take_no_letter_of_it() {
    let mut room = Room::new();
    at_the_instructions(&mut room);
    for (id, key, most) in [
        ("notes", "agentNotes", 4_000),
        ("instruction", "systemPrompt", 8_000),
    ] {
        let fitting = "\u{1f600}".repeat(most);
        room.write(id, &format!("  \n{fitting} "));
        assert_eq!(in_field(&mut room, id), (fitting.clone(), String::new()));
        room.kept();
        assert_eq!(room.home.document[key], fitting, "{id}");
    }
}

#[test]
fn a_field_that_is_full_never_takes_the_place_of_what_was_saved() {
    // Home's page cuts at the end of the field. What is left can look short.
    let spaces = format!("The start.{}The end.", " ".repeat(MAX_LINES));
    let emoji = format!("x{}", "\u{1f600}".repeat(MAX_LINES / 4));
    for (id, key) in [("notes", "agentNotes"), ("instruction", "systemPrompt")] {
        for long in [&spaces, &emoji] {
            let mut room = Room::new();
            at_the_instructions(&mut room);
            room.write(id, "Before.");
            room.write(id, long);
            let (value, problem) = in_field(&mut room, id);
            assert!(long.starts_with(&value) && value.len() > MAX_LINES - 4);
            assert!(problem.contains("The field is full"), "{id}: {problem:?}");
            room.kept();
            assert_eq!(room.home.document[key], "Before.", "{id}");
        }
    }
}

/// Spaces alone count as no instructions. What stands in the field is not
/// called the usual words then, and no count says that all is well.
#[test]
fn a_field_that_is_full_of_spaces_says_only_what_is_wrong() {
    let mut room = Room::new();
    at_the_instructions(&mut room);
    room.write("instruction", "Before.");
    assert!(room.words().contains("7 of 8000 letters"));
    for start in ["", "The start."] {
        room.write("instruction", &format!("{start}{}", " ".repeat(MAX_LINES)));
        let (value, problem) = in_field(&mut room, "instruction");
        assert!(
            value.starts_with(start) && value.ends_with(' '),
            "{start:?}"
        );
        assert!(problem.contains("The field is full"), "{problem:?}");
        assert!(!room.words().contains("of 8000 letters"), "{start:?}");
        room.press("usual-words");
        assert_eq!(in_field(&mut room, "instruction").1, "");
        room.write("instruction", "Before.");
    }
}

#[test]
fn a_record_that_is_longer_than_the_field_stays_whole_beside_it() {
    let long = "\u{1f600}".repeat(MAX_LINES / 4 + 1);
    let record = json!({ "v": 1, "agentNotes": long, "systemPrompt": long, "sessions": [] });
    let mut room = Room::of(record);
    at_the_instructions(&mut room);
    for (id, key) in [("notes", "agentNotes"), ("instruction", "systemPrompt")] {
        let (value, problem) = in_field(&mut room, id);
        assert_eq!(value, long[..MAX_LINES], "{id}");
        assert!(problem.contains("16,385 letters"), "{id}: {problem:?}");
        assert!(
            problem.contains("shows only its beginning"),
            "{id}: {problem:?}"
        );
        room.write(id, &format!("{}!", &value[..MAX_LINES - 8]));
        room.kept();
        assert_eq!(room.home.document[key], long, "{id}: a change cuts nothing");
    }
}

#[test]
fn a_name_that_fits_keeps_its_last_letter_whatever_stands_beside_it() {
    let fits = "\u{1f600}".repeat(48);
    let far = format!("Garden{}and house", " ".repeat(5_000));
    for way in ["own-rename", "new-project", "project-rename"] {
        let mut room = Room::of(full());
        match way {
            "project-rename" => drop(room.row("chats", "project:p1", way)),
            _ => drop(room.press(way)),
        }
        room.write("asked-name", &format!("{fits}\u{1f600}"));
        room.sees("This name has 49 letters, and 48 fit.");
        room.confirms();
        assert!(room.has("asked-name"), "{way}");
        // The page cut this one, and what is left looks as if it fits.
        room.write("asked-name", &far);
        room.sees("The field is full");
        room.confirms();
        assert!(room.has("asked-name"), "{way}");
        room.write("asked-name", &format!("{}{fits}", " ".repeat(12)));
        room.confirms();
        assert!(!room.has("asked-name"), "{way}");
        room.kept();
        let document = room.home.document.to_string();
        assert!(document.contains(&format!("\"{fits}\"")), "{way}");
    }
}

#[test]
fn the_usual_instructions_take_the_place_of_some_that_are_too_long() {
    let mut room = Room::new();
    at_the_instructions(&mut room);
    room.write("instruction", &"x".repeat(9_000));
    room.press("usual-words");
    let (value, problem) = in_field(&mut room, "instruction");
    assert!(value.starts_with("You are the ElastOS Home Agent") && problem.is_empty());
}

#[test]
fn notes_that_an_older_page_kept_too_long_say_what_models_get_of_them() {
    let long = "x".repeat(5_000);
    let mut room = Room::of(json!({ "v": 1, "agentNotes": long, "sessions": [] }));
    at_the_instructions(&mut room);
    let (value, problem) = in_field(&mut room, "notes");
    assert_eq!(value, long);
    assert!(problem.contains("first 4,000"), "{problem:?}");
}

#[test]
fn a_name_that_is_too_long_stays_in_the_dialog() {
    let long = "The name of all that we want to do in our garden this year";
    let fits = &long[..48];
    for way in ["own-rename", "new-project", "project-rename"] {
        let mut room = Room::of(full());
        match way {
            "project-rename" => drop(room.row("chats", "project:p1", way)),
            _ => drop(room.press(way)),
        }
        room.write("asked-name", long);
        room.sees("This name has 58 letters, and 48 fit.");
        room.confirms();
        let (value, problem) = in_field(&mut room, "asked-name");
        assert_eq!(value, long, "{way}");
        assert!(problem.contains("48 fit"), "{way}: {problem:?}");
        room.kept();
        let document = room.home.document.to_string();
        assert!(!document.contains(fits), "{way}: no part of it is saved");
        room.write("asked-name", fits);
        room.sees_not("48 fit");
        room.confirms();
        assert!(!room.has("asked-name"), "{way}");
        room.kept();
        let document = room.home.document.to_string();
        assert!(document.contains(&format!("\"{fits}\"")), "{way}");
    }
}

#[test]
fn a_longest_answer_that_cannot_be_says_so() {
    let mut room = Room::new();
    at_the_instructions(&mut room);
    for (typed, said, saved) in [
        ("4096", false, 4_096),
        ("9000", true, 8_192),
        ("many", true, 8_192),
        ("NaN", true, 8_192),
        ("3", true, 16),
        ("inf", true, 16),
    ] {
        room.app.note = None;
        room.write("tokens", typed);
        let told = room.words().contains("is a number from 16 to 8192");
        assert_eq!(told, said, "{typed}");
        room.kept();
        assert_eq!(room.home.document["maxTokens"], saved, "{typed}");
    }
}

#[test]
fn the_words_of_a_picture_come_back_whole() {
    let mut room = at_the_pictures();
    let long = format!("a red fox {}in the snow", "and a hare ".repeat(80));
    room.write("picture-words", &long);
    room.press("make-picture");
    room.answers(r#"{"resource":"bafyfox","picture":"assistant/bafyfox"}"#);
    room.write("picture-words", "");
    room.row("made", "made-0", "made-words");
    assert_eq!(in_field(&mut room, "picture-words").0, long);
}

#[test]
fn words_of_a_picture_that_the_field_cannot_show_whole_say_so() {
    let mut room = at_the_pictures();
    room.write("picture-words", &"x".repeat(MAX_LINES + 1));
    let (_, problem) = in_field(&mut room, "picture-words");
    assert!(problem.contains("The field is full"), "{problem:?}");
    room.write("picture-words", "a red fox");
    assert_eq!(in_field(&mut room, "picture-words").1, "");
    let long = "x".repeat(MAX_LINES + 1);
    room.app.picture_typed(&long);
    let (_, problem) = in_field(&mut room, "picture-words");
    assert!(problem.contains("only the beginning"), "{problem:?}");
}

/// Two windows wrote before either saw the other. The words of both can be
/// found, and the person hears of it.
#[test]
fn a_long_text_of_another_window_does_not_hide_what_was_written_here() {
    let mut room = Room::of(json!({ "v": 1, "agentNotes": "Before.", "sessions": [] }));
    at_the_instructions(&mut room);
    let long = "x".repeat(5_000);
    room.home.document["agentNotesTooLong"] = json!(long);
    room.home.revision += 1;
    room.write("notes", "Written here.");
    room.kept();
    assert_eq!(in_field(&mut room, "notes").0, "Written here.");
    let document = &room.home.document;
    assert_eq!(document["agentNotes"], "Written here.");
    assert!(document["sessions"].to_string().contains(&long));
    room.press("to-chat");
    room.sees("Both versions are in the list");
}
