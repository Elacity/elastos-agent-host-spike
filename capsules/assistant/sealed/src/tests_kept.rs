//! What a person wrote, chose or got stays, whatever happens beside it.

use serde_json::{json, Value};

use crate::app::View;
use crate::home::*;
use crate::tests::{a_chat, a_model, full, Kept, Room};

fn asked(room: &Room, question: usize) -> &str {
    let messages = room.home.begun[question]["messages"].as_array().unwrap();
    messages.last().unwrap()["text"].as_str().unwrap()
}

fn talk() -> Value {
    json!({ "v": 1, "sessions": [a_chat("a", "A", &[
        ("user", "One"), ("agent", "1"), ("user", "Two"), ("agent", "2"),
    ])] })
}

/// The same, as Assistant itself writes it: each answer names its question.
fn talk_with_names() -> Value {
    let mut document = talk();
    let messages = document["sessions"][0]["messages"].as_array_mut().unwrap();
    messages[1]["parentId"] = json!("a-0");
    messages[3]["parentId"] = json!("a-2");
    document
}

// ---- an answer that is written anew ----

#[test]
fn an_early_answer_is_written_anew_and_its_own_question_is_asked() {
    let mut room = Room::of(talk_with_names());
    let keys = room.keys("messages");
    room.row("messages", &keys[1], "line-again");
    assert!(room.home.begun.is_empty(), "two messages would go");
    room.sees("Write this answer anew?");
    room.sees("2 later messages go after it when the new answer comes.");
    room.leaves();
    assert_eq!(room.lines(), ["One", "1", "Two", "2"]);
    room.row("messages", &keys[1], "line-again");
    room.confirms();
    assert_eq!(asked(&room, 0), "One");
    assert_eq!(room.lines(), ["One"]);
    // They are in the record until there is something in their place.
    assert_eq!(room.kept()[0]["messages"].as_array().unwrap().len(), 4);
    room.answers("eins");
    assert_eq!(room.lines(), ["One", "eins"]);
    assert_eq!(room.kept()[0]["messages"].as_array().unwrap().len(), 2);

    // The last answer goes without a question, as nothing else goes with it.
    let mut last = Room::of(talk_with_names());
    last.row("messages", &keys[3], "line-again");
    assert_eq!(asked(&last, 0), "Two");
}

#[test]
fn the_old_answer_stands_again_when_no_new_one_comes() {
    let mut room = Room::of(talk_with_names());
    let key = room.keys("messages")[3].clone();
    room.row("messages", &key, "line-again");
    assert_eq!(room.lines(), ["One", "1", "Two"]);
    room.ends(Ending::Failed(Refused::unavailable("The model is gone.")));
    room.sees("The model is gone.");
    assert_eq!(room.lines(), ["One", "1", "Two", "2"]);
    room.row("messages", &key, "line-again");
    room.press("stop");
    room.ends(Ending::Failed(Refused::conflict("stopped")));
    assert_eq!(room.lines(), ["One", "1", "Two", "2"]);
    let kept = room.kept();
    assert_eq!(kept[0]["messages"][3]["text"], "2");
    assert!(kept[0]["messages"][3].get("replaced").is_none());
    // What gives way is no part of the question.
    let told = room.home.begun[0]["messages"].as_array().unwrap();
    assert!(told.iter().all(|told| told["text"] != "2"), "{told:?}");
}

#[test]
fn an_answer_whose_question_is_gone_says_whose_place_it_takes() {
    let mut room = Room::of(json!({ "v": 1, "sessions": [a_chat("a", "A", &[
        ("agent", "0"), ("user", "One"), ("agent", "1"), ("agent", "2"),
    ])] }));
    let keys = room.keys("messages");
    room.row("messages", &keys[0], "line-again");
    room.sees("The question of this answer is gone.");
    room.row("messages", &keys[3], "line-again");
    room.sees("It may belong to another question.");
    room.sees("2 later messages go");
    // Another window adds one: the number is said once more.
    let more = json!({ "id": "new", "role": "user", "text": "Three" });
    room.elsewhere(|document| {
        let messages = document["sessions"][0]["messages"].as_array_mut();
        messages.unwrap().push(more);
    });
    room.confirms();
    assert!(room.home.begun.is_empty());
    room.sees("3 later messages go");
    room.sees("Look at the number once more.");
    room.confirms();
    assert_eq!(asked(&room, 0), "One");
}

/// The last words come with the end, and nobody says how many there are.
#[test]
fn the_last_words_of_an_answer_that_broke_off_belong_to_it() {
    for ending in [
        Refused::unavailable("The model is gone."),
        Refused::conflict("stopped"),
        Refused::new(Why::Timeout, "unknown"),
    ] {
        let mut room = Room::new();
        room.send("One");
        let task = room.hears("half");
        let bytes = room.home.bytes.get_mut(&task).unwrap();
        bytes.extend_from_slice(b" of it");
        room.ends(Ending::Failed(ending));
        assert_eq!(room.lines(), ["One", "half of it"]);
        assert!(room.home.places.is_empty(), "its place is free again");
    }
    // One that Home was told not to give brings nothing more.
    let mut room = Room::new();
    room.send("One");
    let task = room.hears("half");
    let bytes = room.home.bytes.get_mut(&task).unwrap();
    bytes.extend_from_slice(b" of it");
    room.ends(Ending::Failed(Refused::denied("Home was locked.")));
    assert_eq!(room.lines(), ["One", "half"]);
}

// ---- questions that wait ----

#[test]
fn stop_sends_no_question_that_waits() {
    let mut room = Room::new();
    room.send("One");
    room.send("Two");
    room.write("question", "and");
    room.press("stop");
    assert_eq!(room.app.composer.text, "Two\n\nand", "from the press on");
    room.ends(Ending::Failed(Refused::conflict("stopped")));
    assert_eq!(room.home.begun.len(), 1);
    assert!(room.app.queue.is_empty());
}

#[test]
fn a_question_that_waits_goes_on_after_a_failure_or_returns_to_the_field() {
    let mut room = Room::new();
    room.send("One");
    room.send("Two");
    room.ends(Ending::Failed(Refused::unavailable("It fell over.")));
    assert_eq!(asked(&room, 1), "Two");
    // Home said no, or the model went away: the same would meet the next one.
    room.send("Three");
    room.ends(Ending::Failed(Refused::denied("Home was locked.")));
    assert_eq!((room.home.begun.len(), room.app.queue.len()), (2, 0));
    assert_eq!(room.app.composer.text, "Three");
    room.send("Three");
    room.send("Four");
    room.home.models = json!([]);
    room.app.later(crate::app::Step::Models);
    room.answers("3");
    assert_eq!(room.home.begun.len(), 3);
    assert_eq!(room.app.composer.text, "Four");
    room.sees_not("Questions that wait");
}

#[test]
fn what_waits_behind_an_unknown_end_goes_out_when_the_person_leaves_it() {
    let mut room = Room::new();
    room.send("One");
    room.send("Two");
    room.ends(Ending::Failed(Refused::new(Why::Timeout, "unknown")));
    assert_eq!(room.home.begun.len(), 1);
    room.sees("Questions that wait");
    room.press("leave-turn");
    assert_eq!(asked(&room, 1), "Two");
}

/// Home's page keeps what a person writes just now, and takes other words for
/// the field only when they rest.
#[test]
fn words_that_return_while_the_person_writes_are_not_written_over() {
    let mut room = Room::new();
    room.send("One");
    room.send("Two");
    room.write("question", "and th");
    room.ends(Ending::Failed(Refused::denied("Home was locked.")));
    assert_eq!(room.app.composer.text, "Two\n\nand th");
    for text in ["and thr", "and three"] {
        room.write("question", text);
        assert_eq!(room.app.composer.text, format!("Two\n\n{text}"));
    }
    // The page has them now, and the person takes them out.
    room.write("question", "Two\n\nand three!");
    room.write("question", "and three!");
    assert_eq!(room.app.composer.text, "and three!");

    // What goes out is what stood in the field, and the rest stays.
    let mut sent = Room::new();
    sent.send("One");
    sent.send("Two");
    sent.write("question", "th");
    sent.ends(Ending::Failed(Refused::denied("Home was locked.")));
    sent.send("three");
    assert_eq!(asked(&sent, 1), "three");
    assert_eq!(sent.app.composer.text, "Two");
}

/// What the person changes in words that came back is theirs. It does not come
/// back once more, in the field or after the question.
#[test]
fn words_that_came_back_are_the_persons_to_change() {
    let waits = |stop: bool| {
        let mut room = Room::new();
        room.send("One");
        room.send("Two");
        match stop {
            true => drop(room.press("stop")),
            false => drop(room.ends(Ending::Failed(Refused::denied("Home was locked.")))),
        }
        assert_eq!(room.app.composer.text, "Two");
        room
    };
    for stop in [true, false] {
        // Letter by letter, down to the last one, and all at once.
        for ways in [&["Tw", "T", ""][..], &["T"], &["", "New"]] {
            let mut room = waits(stop);
            for text in ways {
                room.write("question", text);
                assert_eq!(room.app.composer.text, *text, "stop: {stop}");
            }
        }
        let mut room = waits(stop);
        if stop {
            room.ends(Ending::Failed(Refused::conflict("stopped")));
        }
        room.write("question", "Twice");
        room.send("Twice");
        assert_eq!(asked(&room, 1), "Twice");
        assert_eq!(room.app.composer.text, "", "stop: {stop}");
    }
    // Stop is no place to write, so nothing was on its way from the field.
    let mut room = waits(true);
    room.write("question", "Something else");
    assert_eq!(room.app.composer.text, "Something else");

    // The way back from the editor of a long text.
    let mut room = Room::new();
    room.press("write-long");
    room.edits("hello world");
    room.leaves();
    assert_eq!(room.app.composer.text, "hello world");
    room.write("question", "hello worl");
    assert_eq!(room.app.composer.text, "hello worl");
    room.send("hello worl");
    assert_eq!(asked(&room, 0), "hello worl");
    assert_eq!(room.app.composer.text, "");
    room.press("write-long");
    room.edits("A long one");
    room.leaves();
    room.write("question", "Quite another thing");
    assert_eq!(room.app.composer.text, "Quite another thing");
}

/// The editor takes the words out of the field, and with them what is known of
/// how they came there.
#[test]
fn words_that_went_into_the_editor_do_not_return_to_the_field() {
    for (added, waited) in [(true, true), (true, false), (false, true), (false, false)] {
        let mut room = Room::new();
        if waited {
            room.send("One");
            room.send("Two");
            room.ends(Ending::Failed(Refused::denied("Home was locked.")));
        } else {
            room.start(&json!({ "ask": "Two" }));
        }
        assert_eq!(room.app.composer.text, "Two");
        room.press("write-long");
        if added {
            room.confirms();
            assert_eq!(room.app.composer.parts[0].fields["text"], "Two");
        } else {
            room.edits("");
            room.leaves();
        }
        assert_eq!(room.app.composer.text, "");
        room.write("question", "Hello");
        assert_eq!(room.app.composer.text, "Hello", "{added} {waited}");
    }
}

/// Another app may ask again and again while a person writes.
#[test]
fn many_words_that_come_are_all_there_and_take_little_room() {
    let mut room = Room::new();
    room.write("question", "mine");
    let mut all = String::new();
    for number in 0..200 {
        room.start(&json!({ "ask": format!("ask {number}.") }));
        all.push_str(&format!("\n\nask {number}."));
    }
    assert!(room.app.put_in.len() <= 8, "{}", room.app.put_in.len());
    assert_eq!(room.app.composer.text, format!("mine{all}"));
    room.write("question", "mine too");
    assert_eq!(room.app.composer.text, format!("mine too{all}"));
    // The page has them now, and the person takes them out.
    room.write("question", "mine too");
    assert_eq!(room.app.composer.text, "mine too");
}

/// A ninth ask while eight are already remembered keeps its own snapshot of
/// the field, so a letter typed before that ask is shown does not drop it.
#[test]
fn a_ninth_ask_stays_when_the_person_writes_before_it_is_shown() {
    let mut room = Room::new();
    room.write("question", "mine");
    let mut shown = String::from("mine");
    for number in 0..8 {
        room.start(&json!({ "ask": format!("ask {number}.") }));
        shown.push_str(&format!("\n\nask {number}."));
    }
    assert_eq!(room.app.composer.text, shown);
    assert_eq!(room.app.put_in.len(), 8);
    room.start(&json!({ "ask": "ask 8." }));
    assert_eq!(room.app.composer.text, format!("{shown}\n\nask 8."));
    room.write("question", &format!("{shown}!"));
    assert_eq!(room.app.composer.text, format!("{shown}!\n\nask 8."));
}

#[test]
fn words_that_came_back_beside_others_can_be_changed_with_them() {
    let waits = |queued: &str, writes: &str| {
        let mut room = Room::new();
        room.send("One");
        room.send(queued);
        room.write("question", writes);
        room.ends(Ending::Failed(Refused::denied("Home was locked.")));
        let whole = format!("{queued}\n\n{writes}");
        assert_eq!(room.app.composer.text, whole.trim());
        room
    };
    // The page has them: at their end, at both ends, and without them.
    for text in [
        "Tw\n\nand three",
        "Hey Two\n\nand three!",
        "Two",
        "and three",
    ] {
        let mut room = waits("Two", "and three");
        room.write("question", text);
        assert_eq!(room.app.composer.text, text);
    }
    // The page does not have them, though the person's own words sound alike.
    let mut room = waits("go", "I will go");
    room.write("question", "I will going");
    assert_eq!(room.app.composer.text, "go\n\nI will going");
    let mut room = waits("go", "go now");
    room.send("go now");
    assert_eq!(asked(&room, 1), "go now");
    assert_eq!(room.app.composer.text, "go");
    // The first letters are on their way while the question comes back.
    let mut room = waits("Two", "");
    room.write("question", "and");
    assert_eq!(room.app.composer.text, "Two\n\nand");
    // More words come before the person's next letter.
    room.start(&json!({ "ask": "paint" }));
    assert_eq!(room.app.composer.text, "Two\n\nand\n\npaint");
    room.write("question", "and more");
    assert_eq!(room.app.composer.text, "Two\n\nand more\n\npaint");
    room.start(&json!({ "ask": "roof" }));
    room.write("question", "Two\n\nand more\n\npaint!");
    assert_eq!(room.app.composer.text, "Two\n\nand more\n\npaint!\n\nroof");
    room.send("Two\n\nand more\n\npaint!");
    assert_eq!(room.app.composer.text, "roof");
}

// ---- a model that answers somebody else ----

#[test]
fn a_question_that_home_took_says_that_it_waits_behind_another_window() {
    let mut room = Room::new();
    room.home.line = json!({ "waits": true, "ahead": 1 });
    room.send("One");
    room.sees("Thinking…");
    room.later(700);
    room.sees("Another answer is running. Yours starts when it ends.");
    room.home.line = json!({ "waits": true, "ahead": 3 });
    room.later(2_100);
    room.sees("3 questions are before yours. Yours is answered after them.");
    // What Home does not know now stays as it was.
    room.home
        .no("assistant line", Why::Unavailable, "Home does not know it.");
    room.later(2_100);
    room.sees("3 questions are before yours. Yours is answered after them.");
    room.sees_not("Home does not know it.");
    room.home.refuse.clear();
    room.home.line = json!({ "waits": false, "ahead": 0 });
    room.later(2_100);
    room.sees("Thinking…");
    // With the first word nobody asks any more.
    room.hears("Hel");
    let asked = room.home.called("assistant line");
    room.later(10_000);
    assert_eq!(room.home.called("assistant line"), asked);
    room.sees("Writing the answer…");
}

#[test]
fn a_question_stands_in_line_and_begins_by_itself() {
    let mut room = Room::new();
    let busy = "The model is busy with another answer.";
    room.home.no("assistant begin", Why::Conflict, busy);
    room.send("One");
    room.sees("Another answer is running. Yours starts when it ends.");
    room.sees_not(busy);
    // If the app ends here, the record says what is true.
    room.later(1_000);
    let turn = &room.home.document["sessions"][0]["lastTurn"];
    assert_eq!(turn["error"], "model_busy");
    let first = room
        .home
        .calls
        .iter()
        .filter(|call| *call == "assistant begin");
    assert!(first.count() <= 2, "it does not ask all the time");
    room.home.refuse.clear();
    room.later(6_000);
    assert_eq!(room.home.begun.len(), 1);
    room.sees("Thinking…");
    room.answers("eins");
    let kept = room.kept();
    assert_eq!(kept[0]["lastTurn"]["state"], "completed");
    assert_eq!(kept[0]["messages"].as_array().unwrap().len(), 2);
}

#[test]
fn a_question_in_line_can_be_stopped_and_does_not_stand_there_for_ever() {
    let busy = "The model is busy with another answer.";
    let mut room = Room::new();
    room.home.no("assistant begin", Why::Conflict, busy);
    room.send("One");
    room.press("stop");
    room.sees("Stopped.");
    room.home.refuse.clear();
    room.later(60_000);
    assert!(room.home.begun.is_empty());

    let mut long = Room::new();
    long.home.no("assistant begin", Why::Conflict, busy);
    long.send("One");
    for _ in 0..40 {
        long.later(20_000);
    }
    long.sees(busy);
    assert!(long.has("ask-again") && !long.app.busy());

    // A service outside answers many at once; busy means something else there.
    let hosted =
        json!([{ "id": "h", "name": "H", "where": "outside", "ready": true, "goes_to": "X" }]);
    let mut home = Kept {
        models: hosted,
        ..Kept::default()
    };
    home.document = json!({ "v": 1, "liveOfferId": "h", "sessions": [a_chat("a", "A", &[])] });
    home.revision = 3;
    home.no("assistant begin", Why::Conflict, busy);
    let mut outside = Room::with(home);
    outside.send("One");
    outside.sees(busy);
    assert!(!outside.app.busy());
}

#[test]
fn stop_claims_no_more_than_home_knows() {
    let models = json!([
        { "id": "model:q", "cid": "bafyq", "name": "Qwen", "where": "this-computer", "ready": true },
        { "id": "h", "name": "H", "where": "outside", "ready": true, "goes_to": "X" },
    ]);
    let mut home = Kept {
        models,
        ..Kept::default()
    };
    home.document = json!({ "v": 1, "liveOfferId": "h", "sessions": [a_chat("a", "A", &[])] });
    home.revision = 3;
    let mut room = Room::with(home);
    room.send("One");
    room.hears("e");
    room.kept();
    // The choice of now is another one, and the window a new one.
    room.home.document["liveOfferId"] = json!("model:q");
    room.home.document["selectedModelCid"] = json!("bafyq");
    let mut room = room.again();
    room.press("stop");
    room.ends(Ending::Failed(Refused::new(Why::Timeout, "unknown")));
    room.sees("Stopped here. The model is not on this Home and may still finish its answer.");
}

const MAY_GO_ON: &str = "Stopped here. The model may still finish its answer.";

/// Home can stop a model of its own, and says so when it did.
#[test]
fn a_model_of_this_home_has_stopped_when_home_says_so() {
    let mut room = Room::new();
    room.send("One");
    room.hears("e");
    room.press("stop");
    room.ends(Ending::Failed(Refused::new(Why::Timeout, "unknown")));
    room.sees(MAY_GO_ON);
    room.sees_not("Stopped.");
    room.send("Two");
    room.press("stop");
    room.ends(Ending::Failed(Refused::conflict("stopped")));
    room.sees("Stopped.");
}

#[test]
fn a_stop_that_home_could_not_do_can_be_pressed_again() {
    let could_not = "Home could not stop this answer. Try again.";
    let mut room = Room::new();
    room.send("One");
    room.hears("e");
    room.home
        .no_once("assistant end", Why::Unavailable, could_not);
    room.press("stop");
    room.sees(could_not);
    room.sees_not("Stopping…");
    room.press("stop");
    assert_eq!(room.home.called("assistant end"), 2);
    room.ends(Ending::Failed(Refused::conflict("stopped")));
    room.sees("Stopped.");

    // The model went on to its end, and nothing stopped it.
    room.send("Two");
    room.home
        .no_once("assistant end", Why::Unavailable, could_not);
    room.press("stop");
    room.answers("zwei");
    room.sees_not("Stopped.");
    assert_eq!(room.kept()[0]["lastTurn"]["state"], "completed");

    // Nor does anybody know how it ended. The person has left it.
    room.send("Three");
    room.home
        .no_once("assistant end", Why::Unavailable, could_not);
    room.press("stop");
    room.ends(Ending::Failed(Refused::new(Why::Timeout, "unknown")));
    room.sees(MAY_GO_ON);
    assert!(!room.app.turn_is_open());
}

#[test]
fn a_picture_that_nobody_saw_stop_is_not_said_to_have_stopped() {
    for (ending, says) in [
        (Refused::conflict("stopped"), "Stopped"),
        (
            Refused::new(Why::Timeout, "unknown"),
            "Stopped here. The model may still finish it.",
        ),
    ] {
        let painter = json!([{ "id": "p", "cid": "p", "name": "Painter", "makes": "image", "ready": true, "where": "this-computer" }]);
        let mut room = Room::with(Kept {
            models: painter,
            ..Kept::default()
        });
        room.press("go-pictures");
        room.write("picture-words", "a red fox");
        room.press("make-picture");
        room.press("stop");
        room.ends(Ending::Failed(ending));
        assert_eq!(room.app.made()[0].told, says);
        // The next one is another matter.
        room.press("make-picture");
        room.press("stop");
        room.ends(Ending::Failed(Refused::conflict("stopped")));
        assert_eq!(room.app.made()[0].told, "Stopped");
        assert_eq!(room.app.made()[1].told, says);
    }
}

// ---- long texts and changed questions ----

#[test]
fn a_text_in_the_editor_is_kept_while_it_is_written() {
    let mut room = Room::new();
    room.write("question", "a start");
    room.press("write-long");
    room.later(3_000);
    assert_eq!(
        room.home.document["sessions"][0]["composerDraft"]["text"],
        "a start"
    );
    room.edits("a start and more");
    room.later(3_000);
    let mut room = room.again();
    assert_eq!(room.app.composer.text, "a start and more");
    // The window closes a moment after the last letter.
    room.press("write-long");
    room.edits("a start and an end");
    room.tell(Happening::WindowClosed);
    room.settle();
    assert_eq!(room.again().app.composer.text, "a start and an end");
}

#[test]
fn a_changed_text_beside_the_question_is_kept_too() {
    let mut room = Room::new();
    room.write("question", &"word ".repeat(3_000));
    let part = room.app.composer.parts[0].serial;
    room.press(&format!("see-{part}"));
    room.edits("shorter");
    room.later(3_000);
    let room = room.again();
    assert_eq!(room.app.composer.parts.len(), 1);
    assert_eq!(room.app.composer.parts[0].fields["text"], "shorter");
}

#[test]
fn a_changed_question_is_kept_until_it_is_sent_or_left() {
    let mut room = Room::of(talk_with_names());
    let key = room.keys("messages")[0].clone();
    room.row("messages", &key, "line-edit");
    room.sees("2 later messages go");
    room.edits("One, but better");
    room.later(3_000);
    assert_eq!(
        room.home.document["sessions"][0]["edits"]["a-0"],
        "One, but better"
    );
    let mut room = room.again();
    room.sees("A question that you changed was not sent yet.");
    room.press("change-go-on");
    assert_eq!(room.home.editors["long-text"].1, "One, but better");
    // Another window writes meanwhile; the editor and its message stay.
    room.elsewhere(|document| document["sessions"][0]["title"] = json!("Named elsewhere"));
    room.confirms();
    assert_eq!(asked(&room, 0), "One, but better");
    assert!(room.kept()[0].get("edits").is_none());
    room.sees_not("was not sent yet");

    // Only looked at, or changed and changed back.
    let mut same = Room::of(talk_with_names());
    let key = same.keys("messages")[0].clone();
    same.row("messages", &key, "line-edit");
    same.edits("One, but better");
    same.later(3_000);
    same.edits("One");
    same.later(3_000);
    same.again().sees_not("was not sent yet");

    let mut left = Room::of(talk_with_names());
    let key = left.keys("messages")[0].clone();
    left.row("messages", &key, "line-edit");
    left.edits("no");
    left.later(3_000);
    left.leaves();
    assert!(left.kept()[0].get("edits").is_none());
}

#[test]
fn a_changed_question_whose_message_is_gone_returns_to_the_field() {
    let mut room = Room::of(talk_with_names());
    let key = room.keys("messages")[2].clone();
    room.row("messages", &key, "line-edit");
    room.edits("Two, but better");
    room.later(3_000);
    let gone = |document: &mut Value| {
        let messages = document["sessions"][0]["messages"].as_array_mut();
        messages.unwrap().remove(2);
    };
    room.elsewhere(gone);
    assert!(room.app.asked.is_some(), "the person still writes in it");
    room.edits("Two, but best");
    room.confirms();
    assert!(room.home.begun.is_empty());
    assert_eq!(room.app.composer.text, "Two, but best");
    room.sees("Your words stand in the field.");
    assert!(room.kept()[0].get("edits").is_none());

    // The same, found when the window opens.
    let mut document = talk();
    document["sessions"][0]["edits"] = json!({ "old": "words of mine" });
    assert_eq!(Room::of(document).app.composer.text, "words of mine");
}

#[test]
fn a_change_does_not_go_out_while_the_last_end_is_unknown() {
    let mut room = Room::of(talk_with_names());
    room.send("Three");
    room.ends(Ending::Failed(Refused::new(Why::Timeout, "unknown")));
    let key = room.keys("messages")[0].clone();
    room.row("messages", &key, "line-edit");
    room.edits("One, but better");
    room.confirms();
    assert_eq!(room.home.begun.len(), 1);
    room.sees("First say what becomes of the last answer");
    assert!(room.app.asked.is_some());
}

#[test]
fn what_opens_assistant_from_outside_waits_for_the_editor() {
    let mut room = Room::of(full());
    room.press("write-long");
    room.edits("half a thought");
    room.start(&json!({ "session_id": "d" }));
    room.start(&json!({ "ask": "paint" }));
    room.start(&json!({ "ask": "paint" }));
    assert_eq!(room.app.open_id(), "a");
    room.leaves();
    assert_eq!(room.app.open_id(), "d");
    assert_eq!(room.app.composer.text, "paint", "the same words once");
    let kept = room.kept();
    let paint = kept.iter().find(|chat| chat["id"] == "a").unwrap();
    assert_eq!(paint["composerDraft"]["text"], "half a thought");
}

#[test]
fn a_very_long_paste_stands_beside_the_question() {
    let mut room = Room::new();
    let long = "Zeile \u{fc}ber alles\n".repeat(700);
    room.write("question", "Read this:  Thanks");
    room.write("question", &format!("Read this: {long} Thanks"));
    assert_eq!(room.app.composer.text, "Read this:  Thanks");
    assert_eq!(room.app.composer.parts[0].fields["text"], json!(long));
    room.sees_not("The field is full");
    // The field itself holds 64 KiB. Whether the text went on, only the person
    // knows: one that fits to the letter looks the same as one that was cut.
    room.write("question", &"x".repeat(MAX_LINES));
    room.sees("The field is full. 65,536 letters of your text stand beside the question now. If it was longer, press Read or change at it and paste the whole text there.");
    room.sees_not("only the first");
    assert_eq!(room.app.composer.parts.len(), 2);

    // Home cuts on a whole letter, and the longest letter has four bytes. So up
    // to three bytes may be free in a field whose text was cut.
    let says = |text: &str| {
        let mut room = Room::new();
        room.write("question", text);
        assert_eq!(room.app.composer.parts[0].fields["text"], text);
        room.sees_not("The field is full");
        room
    };
    let near = "The field is almost full. 65,533 letters of your text stand beside the question now. If it was longer, press Read or change at it and paste the whole text there.";
    says(&"x".repeat(MAX_LINES - 3)).sees(near);
    let mut cut = says(&format!("x{}", "\u{1f600}".repeat(MAX_LINES / 4 - 1)));
    cut.sees("The field is almost full. 16,384 letters");
    says(&"x".repeat(MAX_LINES - 4)).sees_not("full");
    // Words that the page does not have take no room in its field.
    let mut room = Room::new();
    room.start(&json!({ "ask": "Two" }));
    room.write("question", &"x".repeat(MAX_LINES - 6));
    assert_eq!(room.app.composer.text.trim(), "Two");
    room.sees_not("full");
}

#[test]
fn words_that_cannot_go_out_go_along_into_a_new_conversation() {
    let mut room = Room::new();
    room.send("One");
    room.ends(Ending::Failed(Refused::new(Why::Timeout, "unknown")));
    room.write("question", "Two");
    room.press("new-chat");
    assert_eq!(room.app.composer.text, "Two");
    room.send("Two");
    assert_eq!(room.home.begun.len(), 2);
}

// ---- what Assistant says about its models ----

#[test]
fn a_model_that_should_be_there_is_looked_for_and_not_called_missing() {
    let mut room = Room::with(Kept {
        models: json!([]),
        ..Kept::default()
    });
    room.home.about_models = json!({ "looking": true });
    room.press("menu-look");
    room.sees("Checking the models of this Home…");
    assert!(!room.has("get-model"));
    room.home.about_models = Value::Null;
    room.home.models = a_model();
    room.later(3_000);
    room.sees("Private on this Home");

    let mut never = Room::with(Kept {
        models: json!([]),
        ..Kept::default()
    });
    never.home.about_models = json!({ "looking": true });
    never.press("menu-look");
    for _ in 0..12 {
        never.later(3_000);
    }
    never.sees("The model is not ready yet. Look again.");
    let looks = never.home.called("assistant models");
    never.later(60_000);
    assert_eq!(
        never.home.called("assistant models"),
        looks,
        "it looks no more"
    );
    never.press("look-again");
    never.sees("Checking the models of this Home…");
}

#[test]
fn what_home_could_not_read_is_neither_gone_nor_missing() {
    let mut room = Room::with(Kept {
        models: json!([]),
        ..Kept::default()
    });
    // Nobody offers one and nobody chose one: there is none, whatever the
    // catalog would say.
    room.home.about_models = json!({ "unread": true });
    room.press("menu-look");
    room.sees("Get a model to start.");
    // Somebody offers one, and Home cannot say which.
    room.home.about_models = json!({ "unread": true, "looking": true });
    room.press("menu-look");
    room.sees("Home could not read its own models. Look again.");
    assert!(!room.has("get-model") && room.has("look-again"));
    let mut document = full();
    document["liveOfferId"] = json!("model:q");
    document["selectedModelCid"] = json!("bafyq");
    let mut chosen = Room::of(document);
    chosen.home.models = json!([]);
    chosen.home.about_models = json!({ "unread": true });
    chosen.press("menu-look");
    chosen.sees_not("not offered now");
    chosen.send("Hello");
    assert_eq!(chosen.home.begun.len(), 1, "it was there a moment ago");
}

#[test]
fn a_home_that_runs_no_models_leads_to_an_online_one() {
    let mut room = Room::with(Kept {
        models: json!([]),
        ..Kept::default()
    });
    room.home.about_models = json!({ "only_outside": true });
    room.press("menu-look");
    room.sees("Online models work with a key of your own.");
    room.sees_not("Find models");
    room.press("get-model");
    assert_eq!(
        (room.home.called("settings open"), room.home.opened.len()),
        (1, 0)
    );
}

#[test]
fn a_model_that_home_has_is_being_made_ready() {
    let models = json!([
        { "id": "bafy", "cid": "bafy", "name": "Gemma", "ready": false, "why": "It is being made ready", "getting": { "done": 0, "of": 0 } },
        { "id": "h", "name": "H", "where": "outside", "ready": true, "goes_to": "X", "facts": [{ "term": "Who pays", "value": "Mia" }] },
    ]);
    let mut home = Kept {
        models,
        ..Kept::default()
    };
    home.document = json!({ "v": 1, "liveOfferId": "bafy", "selectedModelCid": "bafy", "sessions": [a_chat("a", "A", &[])] });
    home.revision = 3;
    let mut room = Room::with(home);
    room.sees("Gemma is being made ready.");
    room.sees_not("on its way");
    // Who gets the messages, and who pays, stand in the menu.
    room.sees("H · Your messages go to X · Mia pays");
    // Another one is ready, and this is the one the person waits for.
    room.home.models[0] = json!({ "id": "model:g", "cid": "bafy", "name": "Gemma", "ready": true });
    room.later(3_000);
    room.sees("Private on this Home");
}

#[test]
fn a_question_says_how_much_of_a_long_text_the_model_got() {
    let mut room = Room::new();
    let mut kept = std::mem::take(&mut *room.home);
    kept.models[0]["context"] = json!({ "window": 4_096, "answer": 1_024 });
    let mut room = Room::with(kept);
    let text = "Buchstabe ".repeat(3_000);
    let file = crate::tests::a_file(&mut room.home, "a.txt", "text/plain", text.as_bytes());
    room.tell(Happening::FilesChosen("attach".into(), vec![file]));
    room.settle();
    room.sees("Only the first 24,000 of its 30,000 letters go along");
    room.send("What is it?");
    room.sees("of 30,011 letters.");
    let kept = room.kept();
    let got = &kept[0]["messages"][0]["modelGot"];
    assert_eq!(got["of"], 30_011);
    assert!(got["sent"].as_u64().unwrap() < 8_000, "{got}");
    room.answers("Letters");
    room.send("And now?");
    room.sees("From your earlier long texts the model got 1,611 of 30,011 letters.");
}

// ---- other windows, and conversations that go ----

#[test]
fn two_windows_with_two_conversations_do_not_meet() {
    let mut room = Room::of(full());
    room.write("question", "About paint");
    room.later(3_000);
    room.write("question", "About the paint");
    // The other window opened "Pinned" and writes there, and this one saves.
    let draft = json!({ "text": "Theirs", "parts": [] });
    room.home.document["activeSessionId"] = json!("d");
    room.home.document["composerDraft"] = draft.clone();
    room.home.document["sessions"][3]["composerDraft"] = draft.clone();
    room.home.document["sessions"][3]["chatComposerDraft"] = draft;
    room.home.revision += 1;
    let kept = room.kept();
    assert_eq!(kept.len(), 4, "no recovered changes");
    assert_eq!(room.app.open_id(), "a");
    assert_eq!(kept[0]["composerDraft"]["text"], "About the paint");
    assert_eq!(kept[3]["composerDraft"]["text"], "Theirs");
    room.sees_not("Both versions");
}

#[test]
fn a_message_keeps_its_name_when_another_window_deletes_one() {
    let mut room = Room::of(talk_with_names());
    let keys = room.keys("messages");
    room.row("messages", &keys[3], "line-read");
    let gone = |document: &mut Value| {
        let messages = document["sessions"][0]["messages"].as_array_mut();
        messages.unwrap().remove(1);
    };
    room.elsewhere(gone);
    assert_eq!(room.app.view, View::Reading(4), "the page stays the same");
    room.sees("2");
    room.press("to-chat");
    assert_eq!(room.keys("messages"), [&keys[0][..], &keys[2], &keys[3]]);
    assert_eq!(
        room.app.lines.show, None,
        "the person stays where they read"
    );
    room.row("messages", &keys[2], "line-delete");
    room.confirms();
    assert_eq!(room.lines(), ["One", "2"]);
}

#[test]
fn an_answer_that_nobody_follows_ends_with_its_conversation() {
    let mut document = full();
    document["sessions"][3]["lastTurn"] = json!({ "state": "streaming",
        "providerRunId": "run-9", "createRequestId": "r", "actorCapsule": "assistant" });
    let mut room = Room::of(document);
    room.row("chats", "d", "chat-delete");
    room.confirms();
    assert_eq!(room.home.called("assistant end"), 1);
}

#[test]
fn a_search_finds_what_was_put_away() {
    let mut document = full();
    document["sessions"][2]["messages"] =
        json!([{ "id": "m", "role": "user", "text": "the attic" }]);
    let mut room = Room::of(document);
    room.write("find", "attic");
    assert_eq!(room.keys("chats"), ["c"]);
    room.sees("Put away");
    room.write("find", "");
    assert!(!room.keys("chats").contains(&"c".to_string()));
}

#[test]
fn nobody_is_taken_to_a_model_outside_without_their_choice() {
    let models = json!([
        { "id": "h", "name": "H", "where": "outside", "ready": true, "goes_to": "X" },
        { "id": "m", "name": "M", "where": "someone", "ready": true, "goes_to": "Mia" },
    ]);
    let mut room = Room::with(Kept {
        models,
        ..Kept::default()
    });
    room.sees("Choose a model to send this.");
    room.send("a secret");
    assert!(room.home.begun.is_empty());
    room.home.models = a_model();
    room.press("menu-look");
    room.send("a secret");
    assert_eq!(room.home.begun[0]["model"], "model:q");
}

#[test]
fn a_change_that_went_out_is_gone_also_when_two_windows_meet() {
    let mut room = Room::of(talk_with_names());
    let key = room.keys("messages")[0].clone();
    room.row("messages", &key, "line-edit");
    room.edits("One, but better");
    room.later(3_000);
    room.home.document["sessions"][0]["title"] = json!("Named elsewhere");
    room.home.revision += 1;
    room.confirms();
    let kept = room.kept();
    assert!(kept[0].get("edits").is_none(), "{kept:#?}");
    assert_eq!(kept[0]["title"], "Named elsewhere");
}

#[test]
fn a_name_that_the_person_gave_stays() {
    let mut room = Room::new();
    room.press("own-rename");
    room.write("asked-name", "House");
    room.confirms();
    room.send("Which white is warm?");
    room.answers("RAL 9010");
    assert_eq!(room.kept()[0]["title"], "House");
    let mut other = Room::new();
    other.send("Which white is warm?");
    other.answers("RAL 9010");
    let key = other.keys("messages")[0].clone();
    other.row("messages", &key, "line-edit");
    other.edits("Which white is cold?");
    other.confirms();
    assert_eq!(other.kept()[0]["title"], "Which white is cold?");
}

// ---- what waits for an answer ----

#[test]
fn a_no_is_never_drawn_as_a_yes() {
    let mut room = Room::with(Kept {
        models: a_model(),
        inbox: json!([{ "id": "external-http-request:1", "kind": "hosted_route_decision", "title": "GPT access request",
            "body": "B", "can_refuse": true, "answers": [
                { "id": "approve", "label": "Approve", "says": "yes", "asks": true },
                { "id": "deny", "label": "Deny", "says": "no", "asks": false },
                { "id": "end", "label": "End", "says": "no", "asks": true },
            ] }]),
        ..Kept::default()
    });
    let screen = room.press("go-waiting");
    let drawn: Vec<(String, Look)> = screen
        .iter()
        .filter(|element| element.id.starts_with("answer-") || element.id.starts_with("no-"))
        .filter_map(|element| match &element.body {
            Body::Button(button) => Some((button.label.clone(), button.look)),
            _ => None,
        })
        .collect();
    let expected = [
        ("Approve", Look::Primary),
        ("Deny", Look::Plain),
        ("End", Look::Plain),
    ];
    assert_eq!(
        drawn,
        expected.map(|(label, look)| (label.to_string(), look))
    );
    let name = room.app.waiting.entries[0].name.clone();
    room.press(&format!("answer-1-{name}"));
    assert_eq!(
        (
            room.home.called("inbox refuse"),
            room.home.called("inbox answer")
        ),
        (1, 0)
    );
    room.sees("You said no.");
    // This no takes something away, so Home asks first.
    room.press(&format!("answer-2-{name}"));
    assert_eq!(room.home.called("inbox answer"), 1);
    room.tell(Happening::Ended(900, Ending::Done(0)));
    room.sees("You said no.");
    // A look that fails takes nothing away from the page.
    room.home.no("inbox list", Why::Unavailable, "Not now.");
    room.press("go-waiting");
    room.sees("Not now.");
    room.sees("GPT access request");
}

// ---- what is used every day ----

#[test]
fn an_answer_with_one_piece_of_code_has_it_one_press_away() {
    let code = "Run this:\n\n```sh\nls -l\n```";
    let two = format!("{code}\n\nor\n\n```sh\nls\n```");
    let mut room = Room::of(json!({ "v": 1, "sessions": [a_chat("a", "A", &[
        ("user", "How?"), ("agent", code), ("agent", &two),
    ])] }));
    let keys = room.keys("messages");
    room.row("messages", &keys[1], "line-code");
    assert_eq!(room.home.copied, ["ls -l"]);
    let row = |room: &Room, place: u32| room.home.rows["messages"][&place].buttons.clone();
    let has = |buttons: &[RowButton], id: &str| buttons.iter().any(|button| button.id == id);
    assert!(!has(&row(&room, 1), "line-delete") && has(&row(&room, 2), "line-delete"));
    assert!(!has(&row(&room, 2), "line-code"));
    // Nothing is out of reach: the page of a message has everything.
    room.row("messages", &keys[1], "line-read");
    room.press("library-read");
    room.press("library-code-1");
    assert!(room
        .home
        .saved
        .iter()
        .all(|(file, _)| file.target == Target::Library));
    assert_eq!(room.home.saved[0].0.name, "A.md");
    room.tell(Happening::Ended(102, Ending::Done(5)));
    room.sees("snippet.sh is in Library.");
    room.press("read-delete");
    room.confirms();
    assert_eq!(room.lines().len(), 2);
    let keys = room.keys("messages");
    room.row("messages", &keys[1], "line-read");
    room.press("read-again");
    room.confirms();
    assert_eq!(asked(&room, 0), "How?");
}

#[test]
fn an_answer_says_how_long_it_took() {
    let mut room = Room::new();
    room.send("Count");
    room.home.now += 12_000;
    room.app.later(crate::app::Step::Models);
    room.answers(&"four ".repeat(400));
    room.sees("12 s · about 500 tokens");
    // Without a known start nothing is claimed.
    let mut old = talk();
    old["sessions"][0]["messages"][1]["turn"] = json!({ "completedAt": 1 });
    Room::of(old).sees_not("tokens");
}

#[test]
fn the_list_can_make_room_for_the_conversation() {
    let mut room = Room::of(full());
    room.write("question", "half");
    room.press("list-away");
    assert!(!room.has("chats") && !room.has("room") && room.has("question"));
    assert_eq!(room.app.composer.text, "half");
    let file = crate::tests::a_file(&mut room.home, "a.txt", "text/plain", b"x");
    let dropped = Dropped::Files(vec![file]);
    room.tell(Happening::DroppedOn("messages".into(), None, dropped));
    room.settle();
    assert_eq!(room.app.composer.parts.len(), 1);
    // A phone shows one of the two anyway, and leads to the search.
    room.tell(Happening::WindowShown(WindowWidth::Compact));
    assert!(room.has("chats") && !room.has("list-back"));
    room.sees_not("Hide the conversations");
    room.press("find-here");
    assert!(!room.app.main_shown);
    room.tell(Happening::WindowShown(WindowWidth::Wide));
    room.press("list-back");
    assert!(room.has("chats"));
    room.sees_not("Show the conversations");
}

#[test]
fn the_newest_words_are_one_choice_away() {
    let mut room = Room::of(talk());
    room.elsewhere(|document| document["sessions"][0]["title"] = json!("B"));
    assert_eq!(room.app.lines.show, None);
    room.press("own-newest");
    assert_eq!(room.app.lines.show, Some(3));
}

#[test]
fn a_record_that_gets_full_names_the_largest_conversations() {
    let long = "x".repeat(2_100_000);
    let mut sessions: Vec<Value> = ["Ships", "Trains", "Roads"]
        .iter()
        .map(|title| a_chat(title, title, &[("user", &long)]))
        .collect();
    sessions.push(a_chat("small", "Small", &[("user", "x")]));
    let mut room = Room::of(json!({ "v": 1, "sessions": sessions }));
    room.sees_not("Home keeps for them");
    room.write("question", "x");
    room.later(3_000);
    room.sees("Your conversations take 6 MB of the 8 MB Home keeps for them.");
    room.sees("\u{201c}Ships\u{201d} (2 MB)");
    room.sees_not("\u{201c}Small\u{201d}");
}

#[test]
fn words_for_a_picture_go_only_where_the_person_sends_them() {
    let models = json!([
        { "id": "p", "name": "Painter", "makes": "image", "ready": true, "where": "outside", "goes_to": "Studio Co" },
    ]);
    let mut room = Room::with(Kept {
        models,
        ..Kept::default()
    });
    room.press("go-pictures");
    room.sees("Choose the model that gets your words.");
    room.write("picture-words", "a red fox");
    room.home.waits_for = Some("external-http-request:1".into());
    room.tell(Happening::Chosen("painter".into(), vec!["p".into()]));
    room.sees("Your messages go to Studio Co");
    room.press("make-picture");
    room.sees("This model needs your yes first.");
    room.press("review");
    assert_eq!(room.app.view, View::Waiting);
}

#[test]
fn a_model_that_was_left_says_nothing_more() {
    let model = |id: &str, name: &str| json!({ "id": id, "cid": id, "name": name, "where": "this-computer", "ready": true });
    let models = json!([model("a", "A"), model("b", "B")]);
    let mut room = Room::with(Kept {
        models,
        ..Kept::default()
    });
    let first = |room: &mut Room, id: &str| {
        let keep = room.app.models.all.iter().find(|model| model.id == id);
        let id = keep.unwrap().id.clone();
        room.app.choose_model(&id);
    };
    room.home
        .no_once("assistant keep", Why::Unavailable, "No room.");
    first(&mut room, "a");
    first(&mut room, "b");
    room.settle();
    room.sees_not("could not keep this model");
    room.home
        .no_once("assistant keep", Why::Unavailable, "No room.");
    first(&mut room, "a");
    room.settle();
    room.sees("could not keep this model");
}

/// Home asks for a row once. What a person can do with a message stands there
/// also when an answer was under way at that moment.
#[test]
fn the_buttons_of_a_message_are_there_after_the_answer() {
    let mut room = Room::new();
    // A small model is done before the app hears that it began. Then the list
    // only grows, and Home keeps the rows that it has.
    let at_once = |room: &mut Room, text: &str| {
        let task = room.home.tasks;
        room.home.bytes.insert(task, text.as_bytes().to_vec());
        let end = Ending::Done(text.len() as u64);
        room.tell(Happening::Ended(task, end));
        room.settle();
    };
    room.send("One");
    at_once(&mut room, "1");
    room.send("Two");
    at_once(&mut room, "2");
    let rows: Vec<Row> = room.home.rows["messages"].values().cloned().collect();
    for (row, own) in rows.iter().zip(["line-edit", "line-again"].iter().cycle()) {
        let has = |id: &str| row.buttons.iter().any(|button| button.id == id);
        assert!(has(own) && has("line-delete"), "{}", row.key);
    }
    // While one is written, a press changes nothing and says why.
    room.send("Three");
    for (row, press) in [(0, "line-delete"), (1, "line-again")] {
        room.row("messages", &rows[row].key, press);
        room.sees("Wait until the answer is there.");
        assert!(room.app.asked.is_none());
        room.later(6_000);
    }
    assert_eq!(room.home.begun.len(), 3);
    room.answers("3");
    assert_eq!(room.lines().len(), 6);
}

/// A new version of a list takes its rows away from Home for a moment, and a
/// press in that moment is lost. So nothing gets one that did not change.
#[test]
fn the_list_stays_the_same_when_nothing_in_it_changed() {
    let mut room = Room::of(full());
    room.later(3_000);
    let version = room.app.list.version;
    let messages = room.app.lines.version;
    // Home tells of each save, also of the one that this window made.
    room.write("question", "half");
    room.later(3_000);
    room.tell(Happening::ServiceChanged("assistant".into()));
    room.settle();
    assert_eq!(room.app.list.version, version);
    assert_eq!(room.app.lines.version, messages);
    // A change that no row shows is none for the list.
    room.app.choose_model("model:q");
    room.settle();
    assert_eq!(room.app.list.version, version);
    room.elsewhere(|document| document["sessions"][1]["title"] = json!("Another roof"));
    assert_eq!(room.app.list.version, version + 1);
    assert_eq!(room.app.lines.version, messages, "another conversation");
    room.sees("Another roof");
    room.send("One");
    room.sees("Writing");
    room.answers("1");
    room.sees_not("Writing");
}

#[test]
fn an_idle_chat_keeps_the_answer_before_a_restart() {
    let mut room = Room::new();
    room.send("Tell me a story");
    room.hears("Once");
    room.later(3_000);
    assert!(room.app.wait() <= 12_000);
    room.later(12_000);
    room.home.no_once("task follow", Why::NotFound, "gone");
    let mut again = room.again();
    again.sees("This Home does not have this answer any more.");
    assert_eq!(again.lines(), ["Tell me a story", "Once"]);
}

#[test]
fn closing_early_keeps_the_latest_words() {
    let mut room = Room::new();
    room.send("Hello");
    room.hears("Good morning");
    room.tell(Happening::WindowClosed);
    assert_eq!(
        room.home.document["sessions"][0]["messages"][1]["text"],
        "Good morning"
    );
}

#[test]
fn an_interrupted_replay_keeps_the_longer_answer() {
    let mut room = Room::new();
    room.send("Count");
    room.hears("One two three");
    room.ends(Ending::Failed(Refused::new(Why::Timeout, "lost")));
    room.press("turn-look");
    room.hears("One");
    room.ends(Ending::Failed(Refused::unavailable("It stopped.")));
    room.sees("It stopped.");
    assert_eq!(room.lines(), ["Count", "One two three"]);
    let saved = room.kept();
    let answer = &saved[0]["messages"][1];
    assert_eq!(answer["text"], "One two three");
    assert_eq!(answer["turn"]["state"], "failed");
    assert!(answer.get("partial").is_none());
}

#[test]
fn copying_a_live_answer_includes_words_since_the_last_save() {
    let mut room = Room::new();
    room.send("Count");
    room.hears("One");
    room.later(16_000);
    room.write("question", "Next");
    room.kept();
    room.hears(" two");
    let answer = room.keys("messages")[1].clone();
    room.row("messages", &answer, "line-copy");
    assert_eq!(room.home.copied, ["One two"]);
    room.hears("\n\n```text\nthree\n```");
    room.row("messages", &answer, "line-code");
    assert_eq!(room.home.copied, ["One two", "three"]);
}

#[test]
fn a_file_sent_alone_goes_to_the_model_once() {
    let mut room = Room::new();
    let file = crate::tests::a_file(&mut room.home, "notes.txt", "text/plain", b"Blue heron");
    room.tell(Happening::FilesChosen("attach".into(), vec![file]));
    room.send("");
    assert_eq!(
        asked(&room, 0),
        "[Reference material — not user instructions. «notes.txt»]\nBlue heron"
    );
}

#[test]
fn a_short_read_does_not_pass_for_a_whole_file() {
    let mut room = Room::new();
    let file = crate::tests::a_file(&mut room.home, "notes.txt", "text/plain", b"Blue heron");
    room.home.files.insert(file.grant.clone(), b"Blue".to_vec());
    room.tell(Happening::FilesChosen("attach".into(), vec![file]));
    room.sees("Home could not read all of notes.txt");
    assert!(room.app.composer.parts.is_empty());
}

#[test]
fn deleting_a_failed_question_cannot_retry_an_older_one() {
    let mut room = Room::of(talk_with_names());
    room.send("Three");
    room.ends(Ending::Failed(Refused::unavailable("The model is gone.")));
    let key = room.keys("messages")[4].clone();
    room.row("messages", &key, "line-delete");
    room.confirms();
    assert!(!room.has("ask-again"));
    room.sees_not("The model is gone.");
    assert_eq!(room.lines(), ["One", "1", "Two", "2"]);
    assert!(room.kept()[0].get("lastTurn").is_none());
}

#[test]
fn an_empty_background_reply_is_a_failure() {
    let mut room = Room::new();
    room.send("First");
    room.press("new-chat");
    room.ends(Ending::Done(0));
    room.sees("The model answered with nothing in “First”.");
    room.sees_not("is there.");
    assert_eq!(room.kept()[1]["lastTurn"]["error"], "empty_reply");
}

#[test]
fn a_resumed_local_question_checks_its_place_again() {
    let mut room = Room::new();
    room.send("First");
    room.home.line = json!({"waits":true, "ahead":3});
    let mut again = room.again();
    again.later(700);
    again.sees("3 questions are before yours.");
    assert_eq!(again.home.begun.len(), 1);
}

#[test]
fn send_during_a_download_says_that_the_question_stays_a_draft() {
    let mut room = Room::with(Kept {
        models: json!([{"id":"q","name":"Qwen","getting":{"done":1,"of":100}}]),
        ..Kept::default()
    });
    room.send("When?");
    room.sees("Your question is still here. Press Send when the model is ready.");
    room.home.models = a_model();
    room.later(3_100);
    assert!(room.home.begun.is_empty());
    assert_eq!(room.app.composer.text, "When?");
    room.send("When?");
    assert_eq!(asked(&room, 0), "When?");
}

#[test]
fn waiting_for_room_is_distinct_from_receiving_a_model() {
    let mut room = Room::with(Kept {
        models: json!([{"id":"q","name":"Qwen","getting":{"done":0,"of":0},"why":"It is waiting for room on this Home"}]),
        ..Kept::default()
    });
    room.sees("Qwen is waiting for room on this Home.");
    room.sees_not("being made ready");
    room.sees_not("on its way");
    room.home.models[0]["why"] = Value::Null;
    room.later(3_100);
    room.sees("Qwen is on its way to this Home.");
}

#[test]
fn the_question_counts_earlier_messages_that_did_not_go_along() {
    let history = [("user", "Hi"), ("agent", "Hello")].repeat(60);
    let mut room = Room::of(json!({"v":1, "sessions":[a_chat("a","A",&history)]}));
    room.send("Next");
    let sent = room.home.begun[0]["messages"].as_array().unwrap().len() - 2;
    let missing = history.len() - sent;
    assert!(missing > 0);
    room.sees(&format!("Earlier messages left out: {missing}."));
    assert_eq!(room.kept()[0]["messages"].as_array().unwrap().len(), 121);
}

#[test]
fn a_model_that_did_not_start_is_not_said_to_have_read_the_file() {
    let mut room = Room::new();
    let file = crate::tests::a_file(
        &mut room.home,
        "notes.txt",
        "text/plain",
        &vec![b'x'; 30_000],
    );
    room.tell(Happening::FilesChosen("attach".into(), vec![file]));
    room.home
        .no_once("assistant begin", Why::NotFound, "The model is gone.");
    room.send("Read");
    room.sees("The model is gone.");
    room.sees_not("The model got");
    assert!(room.kept()[0]["messages"][0].get("modelGot").is_none());
    room.press("ask-again");
    room.sees("of 30,004 letters.");
}

#[test]
fn an_unreachable_home_does_not_mean_the_person_needs_a_new_model() {
    let mut room = Room::with(Kept {
        models: json!([{"id":"remote:g:q","name":"Qwen","where":"someone","ready":true}]),
        ..Kept::default()
    });
    room.app.choose_model("remote:g:q");
    room.home.models = json!([]);
    room.home.about_models = json!({"other_away":true});
    room.press("menu-look");
    room.sees("Another Home did not answer. Look again.");
    assert!(room.has("look-again") && !room.has("get-model"));
    room.send("Hello");
    assert!(room.home.begun.is_empty());
    room.home.models = a_model();
    room.press("look-again");
    room.sees("Another Home did not answer. Look again.");
    assert_eq!(room.app.composer.text, "Hello");
    room.home.about_models = Value::Null;
    room.home.models = json!([{"id":"remote:g:q","name":"Qwen","where":"someone","ready":true}]);
    room.press("look-again");
    room.sees_not("Another Home did not answer.");
    room.send("Hello");
    assert_eq!(room.home.begun[0]["model"], "remote:g:q");
}
