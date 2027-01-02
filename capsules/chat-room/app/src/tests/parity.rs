//! What a person could do in Chat's page and must not lose here: their unsent
//! words, what they have not read, photos and answers between friends, a
//! search, and everything that one message leads to.

use super::*;

fn typed(words: &str) -> Happening {
    Happening::Typed("text".into(), words.into())
}

fn sends(words: &str) -> Happening {
    let value = Entry::Text(words.into());
    let id = "text".into();
    Happening::FormSent("write".into(), vec![FormValue { id, value }])
}

/// The form that stands in this window, by the name it has for this conversation.
fn on_screen(chat: &crate::chat::Chat, window: u32, what: Happening) -> Happening {
    match (what, chat.windows[&window].talk.as_deref()) {
        (Happening::FormSent(id, values), Some(talk)) if id == "write" => {
            Happening::FormSent(chat.write_id(talk), values)
        }
        (what, _) => what,
    }
}

/// What the person reads about their message, line by line.
fn said(test: &Test, window: u32) -> String {
    let there = ["said", "unsent"].into_iter();
    let there = there.filter(|id| test.has(window, id));
    let lines = there.map(|id| match test.body(window, id) {
        Body::Status(said) => said.text,
        _ => panic!("no line {id}"),
    });
    lines.collect::<Vec<_>>().join("\n")
}

fn menu_of(test: &Test, id: &str) -> Vec<String> {
    let Body::Menu(menu) = test.body(0, id) else {
        panic!("no menu {id}")
    };
    menu.items.into_iter().map(|item| item.id).collect()
}

/// Chat closes with its last window, and opens anew in the same sign-in.
fn opened_again(mut test: Test) -> Test {
    test.does(0, Happening::WindowClosed);
    opened_anew(test)
}

fn opened_anew(test: Test) -> Test {
    let home = test.home.clone();
    {
        let mut world = home.0.borrow_mut();
        world.open.clear();
        world.held.clear();
        world.queue.clear();
        world.tasks.clear();
        world.brought.clear();
        world.calls.clear();
    }
    let mut test = Test {
        program: Program::default(),
        home,
    };
    test.settle();
    test
}

// -- text that is not sent -------------------------------------------------------

#[test]
fn the_message_that_was_asked_for_last_is_shown() {
    let mut test = Test::of(community());
    let chat = &mut test.program.chat;
    let talk = SHARED.to_string();
    chat.take_acts();
    let answers = |key: &str| crate::chat::What::Place {
        window: 0,
        talk: SHARED.into(),
        key: key.into(),
    };
    chat.go_to(0, talk.clone(), "m1".into());
    chat.go_to(0, talk, "m2".into());
    chat.answered(answers("m2"), Ok(json!({ "at": 1 })));
    assert_eq!(chat.windows[&0].found.as_deref(), Some("m2"));
    chat.answered(answers("m1"), Ok(json!({ "at": 0 })));
    assert_eq!(chat.windows[&0].found.as_deref(), Some("m2"));
}

/// The words as the screen has them.
fn shown(words: &str) -> String {
    crate::words::Words::default().say(words)
}

#[test]
fn unsent_words_come_back_in_their_conversation_when_chat_is_opened_again() {
    let mut test = Test::of(community());
    test.does(0, typed("half a thought"));
    test.open_talk("direct:ann");
    test.does(0, typed("dear Ann"));
    test.does(0, typed("dear Ann,"));
    let mut test = opened_again(test);
    assert!(test.calls("send").is_empty());
    test.open_talk(SHARED);
    assert_eq!(test.draft(0), "half a thought");
    test.open_talk("direct:ann");
    assert_eq!(test.draft(0), "dear Ann,");
    // What was sent does not come back.
    test.write("dear Ann, hello");
    test.open_talk(SHARED);
    test.does(0, typed(""));
    let mut test = opened_again(test);
    for talk in [SHARED, "direct:ann"] {
        test.open_talk(talk);
        assert_eq!(test.draft(0), "", "{talk}");
    }
}

#[test]
fn a_message_whose_answer_was_lost_with_the_app_goes_under_the_same_name() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.say("send", error("timeout", "x"));
    test.write("did it arrive?");
    let first = test.calls("send")[0]["request"].clone();
    let mut test = opened_again(test);
    test.open_talk("direct:ann");
    assert_eq!(test.draft(0), "did it arrive?");
    test.write("did it arrive?");
    assert_eq!(test.calls("send")[0]["request"], first, "it arrives once");
    assert_eq!(test.draft(0), "");
}

/// Home got the first message, nobody heard so, and the person wrote on. Chat was
/// closed then, before Home had answered or after it did not.
#[test]
fn what_was_written_after_an_uncertain_message_stays_apart_when_chat_is_opened_again() {
    for answered in [true, false] {
        let mut test = Test::of(community());
        test.open_talk("direct:ann");
        test.change(|world| world.send_waits = true);
        test.write("one");
        test.does(0, typed("private note"));
        if answered {
            test.say("send", error("timeout", "x"));
            test.change(|world| world.send_waits = false);
            assert_eq!(test.draft(0), "one\nprivate note");
        }
        let first = test.calls("send")[0]["request"].clone();
        let mut test = opened_again(test);
        test.change(|world| world.send_waits = false);
        test.open_talk("direct:ann");
        assert_eq!(test.draft(0), "one\nprivate note", "{answered}");
        assert!(test.words(0).contains("could not be confirmed"));
        test.write("one\nprivate note");
        let sent = test.calls("send");
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(
            (&sent[0]["request"], &sent[0]["text"]),
            (&first, &json!("one"))
        );
        assert_eq!(test.draft(0), "private note", "nobody sent it");
        assert_eq!(test.world().unsent["direct:ann"].0, "private note");
        test.write("private note");
        assert_eq!(test.calls("send")[1]["text"], "private note");
        assert_eq!(test.draft(0), "");
    }
}

#[test]
fn a_retry_survives_closing_its_window_then_closing_chat() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.press("window");
    test.change(|world| world.send_waits = true);
    test.does(1, sends("one"));
    test.does(1, typed("private note"));
    test.say("send", error("timeout", "x"));
    test.change(|world| world.send_waits = false);
    let first = test.calls("send")[0].clone();
    test.does(1, Happening::WindowClosed);
    assert_eq!(test.draft(0), "one\nprivate note");
    assert!(said(&test, 0).contains("could not be confirmed"));
    let mut test = opened_again(test);
    test.open_talk("direct:ann");
    test.open_talk("direct:ben");
    assert!(!said(&test, 0).contains("could not be confirmed"));
    let start = br#"{"conversation_id":"direct:ann"}"#.to_vec();
    test.change(|world| world.queue.push_back(Event::Started(start)));
    assert!(said(&test, 0).contains("could not be confirmed"));
    test.write("one\nprivate note");
    assert_eq!(test.calls("send"), [first]);
    assert_eq!(test.draft(0), "private note");
    assert!(!said(&test, 0).contains("could not be confirmed"));
}

#[test]
fn a_late_draft_read_keeps_new_typing_out_of_the_retry() {
    use crate::chat::{Act, Chat, What};
    for rest in ["", "earlier note"] {
        let mut chat = Chat::new();
        chat.opened(true);
        chat.started(&json!({"conversation_id": "direct:ann"}));
        chat.hear(words::Event {
            window: 0,
            press: None,
            what: typed("new note"),
        });
        let mut old = json!({"conversation": "direct:ann", "text": "one", "request": "first"});
        if !rest.is_empty() {
            old["text"] = json!("one\nearlier note");
            old["tried"] = json!({"text": "one", "rest": rest});
        }
        chat.answered(What::Unsent, Ok(json!({"texts": [old]})));
        let mut world = community();
        for act in chat.take_acts() {
            if let Act::Ask {
                operation: "keep_text",
                params,
                ..
            } = act
            {
                world.answer("keep_text", &params);
            }
        }
        let mut test = Test::of(world);
        test.open_talk("direct:ann");
        let notes = format!("{rest}\nnew note").trim_start().to_string();
        let whole = format!("one\n{notes}");
        assert_eq!(test.draft(0), whole);
        test.write(&whole);
        let sent = test.calls("send");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["request"], "first");
        assert_eq!(sent[0]["text"], "one");
        assert_eq!(test.draft(0), notes);
    }
}

#[test]
fn unchanged_news_retries_the_draft_read_and_keeps_new_words() {
    use crate::chat::{Act, Chat, What};
    let mut chat = Chat::new();
    chat.opened(true);
    chat.open_talk(0, SHARED.into());
    let news = |chat: &mut Chat| {
        chat.take_acts()
            .into_iter()
            .rev()
            .find_map(|act| match act {
                Act::Ask {
                    what: what @ What::News(_),
                    ..
                } => Some(what),
                _ => None,
            })
            .unwrap()
    };
    let full = community().picture(&json!({ "open": [{ "id": SHARED }] }));
    let asked = news(&mut chat);
    chat.answered(asked, Ok(full));
    chat.answered(What::Unsent, Err(crate::facts::No::silent()));
    chat.hear(words::Event {
        window: 0,
        press: None,
        what: typed("quiet"),
    });
    let asked = news(&mut chat);
    chat.answered(asked, Ok(json!({ "seen": "same" })));
    let acts = chat.take_acts();
    assert!(acts.iter().any(|act| matches!(
        act,
        Act::Ask {
            what: What::Unsent,
            ..
        }
    )));
    chat.answered(What::Unsent, Ok(json!({ "texts": [] })));
    let mut world = community();
    for act in chat.take_acts() {
        if let Act::Ask {
            operation: "keep_text",
            params,
            ..
        } = act
        {
            world.answer("keep_text", &params);
        }
    }
    assert_eq!(world.unsent[SHARED].0, "quiet");
    let test = Test::of(world);
    assert_eq!(test.draft(0), "quiet");
}

#[test]
fn nothing_replaces_an_earlier_text_before_home_has_said_it() {
    let mut world = community();
    let left = ("from before".to_string(), None, json!(null), false);
    world.unsent.insert(SHARED.into(), left);
    let lost = VecDeque::from([error("unavailable", "x")]);
    world.says.insert("unsent".into(), lost);
    let mut test = Test::of(world);
    assert_eq!(test.draft(0), "from before", "asked again with the news");
    test.does(0, typed("from before and now"));
    assert_eq!(test.world().unsent[SHARED].0, "from before and now");

    // Written here while Home had not answered yet: both stay.
    let mut chat = crate::chat::Chat::new();
    chat.opened(true);
    chat.open_talk(0, SHARED.into());
    let event = words::Event {
        window: 0,
        press: None,
        what: typed("new"),
    };
    chat.hear(event);
    let kept = |chat: &mut crate::chat::Chat| {
        let acts = chat.take_acts().into_iter();
        let texts = acts.filter_map(|act| match act {
            crate::chat::Act::Ask {
                operation: "keep_text",
                params,
                ..
            } => Some(params["text"].clone()),
            _ => None,
        });
        texts.collect::<Vec<_>>()
    };
    assert_eq!(kept(&mut chat), [json!(null); 0]);
    let old = json!({ "texts": [{ "conversation": SHARED, "text": "old", "request": null }] });
    chat.answered(crate::chat::What::Unsent, Ok(old));
    assert_eq!(chat.windows[&0].draft(), "old\nnew");
    assert_eq!(kept(&mut chat), [json!("old\nnew")]);
}

/// Home does not keep these many texts, and says why.
fn keeps_not(test: &mut Test, code: &str, times: usize) {
    let no = VecDeque::from(vec![error(code, "x"); times]);
    test.home.0.borrow_mut().says.insert("keep_text".into(), no);
}

#[test]
fn a_text_that_home_did_not_keep_is_brought_again_without_another_letter() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    keeps_not(&mut test, "unavailable", 2);
    let before = test.world().now;
    test.does(0, typed("dear Ann"));
    assert_eq!(test.world().unsent["direct:ann"].0, "dear Ann");
    assert_eq!(test.calls("keep_text").len(), 3);
    assert!(test.world().now - before >= 13_000, "with pauses");
    assert!(!test.has(0, "unkept"));
    // An empty field is a text too: Home lets go of the one before.
    keeps_not(&mut test, "unavailable", 1);
    test.does(0, typed(""));
    assert!(!test.world().unsent.contains_key("direct:ann"));
}

#[test]
fn chat_says_so_while_home_has_not_kept_what_stands_in_the_field() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.does(0, typed("dear Ann"));
    assert!(!test.has(0, "unkept"));
    keeps_not(&mut test, "refused", 1);
    test.does(0, typed("dear Ann, and very much more"));
    let Body::Status(said) = test.body(0, "unkept") else {
        panic!("no sentence")
    };
    assert!(said
        .text
        .starts_with("Home has not kept what you wrote here yet."));
    assert_eq!(
        test.calls("keep_text").len(),
        2,
        "a no is no reason to ask again"
    );
    test.open_talk("direct:ben");
    assert!(!test.has(0, "unkept"), "it is about the other conversation");
    test.open_talk("direct:ann");
    assert!(test.has(0, "unkept"));
    // Nothing of the text that Home had comes back when the field is empty.
    test.does(0, typed(""));
    assert!(!test.has(0, "unkept"));
    assert!(!test.world().unsent.contains_key("direct:ann"));
}

#[test]
fn the_last_words_are_brought_again_when_chat_closes() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.does(0, typed("dear"));
    test.change(|world| world.silent = true);
    test.does(0, typed("dear Ann"));
    assert!(test.has(0, "unkept"));
    test.home.0.borrow_mut().silent = false;
    keeps_not(&mut test, "unavailable", 2);
    let mut test = opened_again(test);
    test.open_talk("direct:ann");
    assert_eq!(test.draft(0), "dear Ann");

    // A Home that keeps nothing does not hold Chat for ever.
    keeps_not(&mut test, "refused", 1);
    test.does(0, typed("dear Ann, more"));
    keeps_not(&mut test, "unavailable", 9);
    let before = test.calls("keep_text").len();
    test.does(0, Happening::WindowClosed);
    assert_eq!(test.calls("keep_text").len() - before, 4);
    let kept = &test.world().unsent["direct:ann"].0;
    assert_eq!(kept, "dear Ann", "what Home has stays");
}

/// The other windows close with the first one, so their words have no later
/// either.
#[test]
fn the_last_words_of_every_window_are_brought_when_the_first_one_closes() {
    for (window, other) in [(0, "direct:ben"), (1, "direct:ben"), (1, "direct:ann")] {
        let mut world = community();
        world.ends_with_the_first = true;
        let mut test = Test::of(world);
        test.open_talk("direct:ann");
        test.press("window");
        test.open_talk(other);
        let talk = if window == 0 { other } else { "direct:ann" };
        keeps_not(&mut test, "refused", 1);
        test.does(window, typed("dear"));
        assert!(!test.world().unsent.contains_key(talk));
        // One more no: a single try would not be enough.
        keeps_not(&mut test, "unavailable", 1);
        test.does(0, Happening::WindowClosed);
        let kept = test.world().unsent.get(talk).map(|it| it.0.clone());
        assert_eq!(kept.as_deref(), Some("dear"), "{window} {other}");
    }
    // Home had not said yet what an earlier run left.
    let mut world = community();
    (world.silent, world.ends_with_the_first) = (true, true);
    let mut test = Test::fresh(world);
    test.program.chat.window_opened(1, "direct:ann".into());
    test.does(1, typed("and now"));
    test.home.0.borrow_mut().silent = false;
    test.does(0, Happening::WindowClosed);
    let kept = test.world().unsent.get("direct:ann").map(|it| it.0.clone());
    assert_eq!(kept.as_deref(), Some("and now"));
}

#[test]
fn words_are_kept_when_chat_closes_before_home_has_said_what_was_left() {
    let mut world = community();
    let left = ("from before".to_string(), None, json!(null), false);
    world.unsent.insert("direct:ann".into(), left);
    world.silent = true;
    let mut test = Test::fresh(world);
    test.open_talk("direct:ann");
    test.does(0, typed("and now"));
    test.home.0.borrow_mut().silent = false;
    let mut test = opened_again(test);
    test.open_talk("direct:ann");
    assert_eq!(test.draft(0), "from before\nand now");
}

#[test]
fn chat_says_so_while_home_does_not_tell_what_was_left() {
    use crate::chat::{Act, Chat, What};
    let mut chat = Chat::new();
    chat.opened(true);
    chat.open_talk(0, SHARED.into());
    let asked = chat
        .take_acts()
        .into_iter()
        .rev()
        .find_map(|act| match act {
            Act::Ask {
                what: what @ What::News(_),
                ..
            } => Some(what),
            _ => None,
        });
    let full = community().picture(&json!({ "open": [{ "id": SHARED }] }));
    chat.answered(asked.unwrap(), Ok(full));
    let says = |chat: &Chat| {
        let screen = chat.screen(0);
        screen.iter().any(|element| element.id == "unkept")
    };
    chat.answered(What::Unsent, Err(crate::facts::No::silent()));
    assert!(!says(&chat), "nothing is written");
    let what = typed("quiet");
    chat.hear(words::Event {
        window: 0,
        press: None,
        what,
    });
    assert!(says(&chat));
    chat.answered(What::Unsent, Ok(json!({ "texts": [] })));
    assert!(!says(&chat));
}

#[test]
fn what_was_written_in_a_window_goes_to_the_one_that_stays() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.press("window");
    test.does(0, typed("first"));
    test.does(1, typed("second"));
    let kept = |test: &Test| test.world().unsent["direct:ann"].0.clone();
    assert_eq!(kept(&test), "first\nsecond");
    test.does(1, Happening::WindowClosed);
    assert_eq!(test.draft(0), "second\nfirst");
    test.does(0, typed("only this"));
    assert_eq!(kept(&test), "only this");
}

/// One message answers one other. When two windows come together, the choice
/// that does not stay is said, with what it was, and also when the person looks
/// at another conversation just then.
#[test]
fn an_answer_that_was_chosen_in_a_closed_window_is_not_dropped_without_a_word() {
    for elsewhere in [false, true] {
        for key in ["m3", "m4"] {
            let mut world = community();
            let more = text(false, "And the second question?", 4);
            world.messages.get_mut("direct:ben").unwrap().push(more);
            let mut test = Test::of(world);
            test.open_talk("direct:ben");
            test.press("window");
            for (window, key, words) in [(0, "m3", "yes"), (1, key, "no")] {
                let list = test.real(window, "messages");
                let answer = Happening::RowPressed(list, key.into(), "answer".into());
                test.does(window, answer);
                test.does(window, typed(words));
            }
            if elsewhere {
                test.open_talk("direct:ann");
            }
            test.does(1, Happening::WindowClosed);
            if elsewhere {
                assert_eq!(said(&test, 0), "", "it is about Ben");
                test.open_talk("direct:ben");
            }
            assert_eq!(test.draft(0), "no\nyes");
            let heard = said(&test, 0);
            if key == "m3" {
                assert_eq!(heard, "", "both are the same answer");
            } else {
                assert!(heard.contains("\"And the second question?\""), "{heard}");
                assert!(heard.contains("press Answer"), "{heard}");
            }
            test.write("no\nyes");
            let sent = test.calls("send").pop().unwrap();
            assert_eq!(sent["answers"], "m3", "what stands at the field goes");
        }
    }
}

#[test]
fn the_answer_that_does_not_stay_is_named_in_german_too() {
    let mut world = community();
    world.language = "de";
    let more = text(false, "And the second question?", 4);
    world.messages.get_mut("direct:ben").unwrap().push(more);
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    test.press("window");
    for (window, key) in [(0, "m3"), (1, "m4")] {
        let list = test.real(window, "messages");
        let answer = Happening::RowPressed(list, key.into(), "answer".into());
        test.does(window, answer);
    }
    test.does(1, Happening::WindowClosed);
    let heard = said(&test, 0);
    assert!(heard.starts_with("Im Fenster"), "{heard}");
    assert!(heard.contains("„And the second question?“"), "{heard}");
}

/// The first answer is on its way already, so it needs no place at the field.
#[test]
fn an_answer_that_is_on_its_way_makes_room_for_the_one_of_the_closed_window() {
    let mut world = community();
    let more = text(false, "And the second question?", 4);
    world.messages.get_mut("direct:ben").unwrap().push(more);
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    test.press("window");
    for (window, key, what) in [(0, "m3", sends("yes")), (1, "m4", typed("no"))] {
        let list = test.real(window, "messages");
        let answer = Happening::RowPressed(list, key.into(), "answer".into());
        before_reply_in(&mut test, window, answer);
        before_reply_in(&mut test, window, what);
    }
    let (first, params) = take_calls(&mut test, "send").pop().unwrap();
    assert_eq!(params["answers"], "m3");
    before_reply_in(&mut test, 1, Happening::WindowClosed);
    test.program.chat.answered(first, Ok(json!({})));
    before_reply(&mut test, sends("no"));
    let (_, second) = take_calls(&mut test, "send").pop().unwrap();
    assert_eq!(
        (&second["text"], &second["answers"]),
        (&json!("no"), &json!("m4"))
    );
}

/// Each text fits the field, and both together do not.
#[test]
fn two_long_texts_of_two_windows_stay_when_one_closes() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.press("window");
    let long = |letter: &str| letter.repeat(20 * 1024);
    test.does(0, typed(&long("a")));
    test.does(1, typed(&long("b")));
    test.does(1, Happening::WindowClosed);
    let whole = format!("{}\n{}", long("b"), long("a"));
    assert_eq!(test.program.chat.windows[&0].draft(), whole);
    assert_eq!(test.draft(0), whole);
}

/// Three texts have more than any field takes. What has no room comes as soon
/// as there is some, and not a letter is missing.
#[test]
fn what_has_no_room_in_the_field_comes_when_there_is_some() {
    // Signs of three bytes, so that the field ends inside one.
    let texts = ["a€", "b€", "c€"].map(|sign| sign.repeat(8_000));
    for moves_on in [false, true] {
        let mut test = Test::of(community());
        test.open_talk("direct:ann");
        for _ in 0..3 {
            test.press("window");
        }
        for (window, text) in (0..).zip(&texts) {
            test.does(window, typed(text));
        }
        test.does(1, Happening::WindowClosed);
        test.does(2, Happening::WindowClosed);
        let heard = said(&test, 0);
        assert!(heard.contains("The rest comes"), "{heard}");
        // What waits goes along when its window closes as well.
        let window = if moves_on { 3 } else { 0 };
        if moves_on {
            test.does(0, Happening::WindowClosed);
        }
        let mut found = String::new();
        while !test.draft(window).is_empty() {
            found += &test.draft(window);
            test.does(window, typed(""));
            assert!(found.len() < 200_000, "it comes once");
        }
        let whole = [&texts[2], &texts[1], &texts[0]];
        assert_eq!(found.replace('\n', ""), whole.map(String::as_str).concat());
    }
}

/// What has no room in the field is with Home too while nobody knows whether a
/// message before it has arrived, and that message keeps its name.
#[test]
fn what_waits_for_room_is_kept_beside_a_message_that_may_have_arrived() {
    let texts = ["a€", "b€", "c€"].map(|sign| sign.repeat(8_000));
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.press("window");
    test.press("window");
    for (window, text) in (0..).zip(&texts) {
        test.does(window, typed(text));
    }
    test.does(1, Happening::WindowClosed);
    test.does(2, Happening::WindowClosed);
    let waits = format!("{}\n{}", texts[1], texts[0]);
    assert_eq!(test.draft(0), texts[2]);
    assert_eq!(kept(&test), format!("{}\n{waits}", texts[2]));
    test.say("send", error("timeout", "x"));
    test.write("yes");
    let last = test.calls("keep_text").pop().unwrap();
    assert_eq!(last["text"], format!("yes\n{waits}"));
    assert_eq!(last["request"], test.calls("send")[0]["request"]);
    assert_eq!(last["tried"]["rest"], waits);
}

/// The words that did not go through were given up for others. The same words
/// later are a message of their own.
#[test]
fn whoever_writes_something_else_has_given_up_the_try() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.say("send", error("timeout", "x"));
    test.write("yes");
    test.does(0, typed("yes, but"));
    test.does(0, typed("yes"));
    test.does(0, sends("yes"));
    let sent = test.calls("send");
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0]["request"], sent[1]["request"]);
}

#[test]
fn a_sign_stands_apart_from_the_word_before_it() {
    let mut test = Test::of(community());
    for (before, after) in [("", "👍"), ("good", "good 👍"), ("good ", "good 👍")] {
        test.does(0, typed(before));
        test.press("emoji-thumbsup");
        assert_eq!(test.draft(0), after);
    }
}

// -- sent ------------------------------------------------------------------------

#[test]
fn everybody_hears_two_messages_that_follow_each_other_fast() {
    use crate::chat::{Act, Chat};
    let mut chat = Chat::new();
    chat.opened(true);
    chat.open_talk(0, SHARED.into());
    let news = community().picture(&json!({ "open": [{ "id": SHARED }] }));
    let number = |chat: &mut Chat| {
        let acts = chat.take_acts().into_iter();
        let mut asked = acts.filter_map(|act| match act {
            Act::Ask {
                what: what @ crate::chat::What::News(_),
                ..
            } => Some(what),
            _ => None,
        });
        asked.next_back().unwrap()
    };
    let asked = number(&mut chat);
    chat.answered(asked, Ok(news));
    let hear = |chat: &mut Chat, what| {
        chat.hear(words::Event {
            window: 0,
            press: Some(1),
            what: on_screen(chat, 0, what),
        });
        let acts = chat.take_acts().into_iter();
        let sent = acts.filter(|act| {
            matches!(
                act,
                Act::Ask {
                    operation: "send",
                    ..
                }
            )
        });
        sent.count()
    };
    assert_eq!(hear(&mut chat, sends("one")), 1);
    assert_eq!(hear(&mut chat, sends("one")), 0, "a second press is none");
    assert_eq!(hear(&mut chat, typed("two")), 0);
    assert_eq!(hear(&mut chat, sends("two")), 1);
}

const WAITS: &str = "One message is still being sent. Yours waits here: press Send again.";
const PERHAPS: &str = "This may have arrived already. Look in the chat before you send it again.";
const NOT_SENT: &str = "What stands here is not sent yet. Press Send to send it.";

/// Sends these words on a screen that has changed since, as Home hands it on.
fn sends_late(test: &mut Test, window: u32, form: &str, words: &str) {
    let Happening::FormSent(_, values) = sends(words) else {
        unreachable!()
    };
    test.home.0.borrow_mut().late.push(words::Event {
        window,
        press: Some(1),
        what: Happening::FormSent(form.into(), values),
    });
    test.settle();
}

fn texts_sent(test: &Test) -> Vec<Value> {
    let sent = test.calls("send").into_iter();
    sent.map(|sent| sent["text"].clone()).collect()
}

fn kept(test: &Test) -> Value {
    test.calls("keep_text").pop().unwrap()["text"].clone()
}

/// The button says "Sending" while a message goes out. What somebody sent before
/// they could see that stays in the field, and they read why.
#[test]
fn a_press_on_a_button_that_has_changed_leaves_the_words_and_says_so() {
    for talk in ["direct:ben", SHARED] {
        let mut test = Test::of(community());
        test.open_talk(talk);
        let form = test.program.chat.write_id(talk);
        test.home.0.borrow_mut().send_waits = true;
        test.write("one");
        sends_late(&mut test, 0, &form, "two");
        assert_eq!(
            (test.draft(0), said(&test, 0)),
            ("two".into(), WAITS.into())
        );
        assert_eq!(kept(&test), "one\ntwo", "{talk}: Home keeps both");
        // As Home's page says it: typed, and then sent.
        test.does(0, typed("two and"));
        assert_eq!(said(&test, 0), WAITS, "they write on");
        sends_late(&mut test, 0, &form, "two and");
        sends_late(&mut test, 0, &form, "three");
        assert_eq!(test.draft(0), "two and\nthree", "below, never over them");
        assert_eq!(said(&test, 0), WAITS);
        test.change(|world| world.send_waits = false);
        assert_eq!(texts_sent(&test), ["one"], "{talk}");
        assert_eq!(said(&test, 0), NOT_SENT, "the other one has gone");
        test.home.0.borrow_mut().send_waits = true;
        test.does(0, sends("two and\nthree"));
        assert_eq!(said(&test, 0), "", "it is on its way");
        test.change(|world| world.send_waits = false);
        assert_eq!(texts_sent(&test), ["one", "two and\nthree"]);
        assert_eq!((test.draft(0), said(&test, 0)), ("".into(), "".into()));
        // Whoever takes the words away reads nothing about them.
        sends_late(&mut test, 0, &form, "four");
        assert_eq!(said(&test, 0), NOT_SENT);
        test.does(0, typed(""));
        assert_eq!(said(&test, 0), "");
    }
}

#[test]
fn a_double_press_sends_one_message_and_the_same_words_again_another() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    let form = test.program.chat.write_id("direct:ben");
    test.home.0.borrow_mut().send_waits = true;
    test.write("ok");
    sends_late(&mut test, 0, &form, "ok");
    assert_eq!((test.draft(0), said(&test, 0)), ("ok".into(), WAITS.into()));
    test.does(0, sends("ok"));
    assert_eq!(said(&test, 0), WAITS, "a press on the same button too");
    test.change(|world| world.send_waits = false);
    assert_eq!(texts_sent(&test), ["ok"]);
    assert_eq!((test.draft(0), said(&test, 0)), ("".into(), "".into()));
    test.write("ok");
    assert_eq!(texts_sent(&test), ["ok", "ok"]);
    // The second press came when all was over: nobody knows, so it is asked.
    sends_late(&mut test, 0, &form, "ok");
    assert_eq!(
        (test.draft(0), said(&test, 0)),
        ("ok".into(), NOT_SENT.into())
    );
    assert_eq!(texts_sent(&test).len(), 2);
}

#[test]
fn words_for_a_chat_that_is_not_open_any_more_stand_in_that_chat() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    let form = test.program.chat.write_id("direct:ann");
    test.does(0, typed("half a"));
    test.open_talk("direct:ben");
    test.does(0, typed("for Ben"));
    sends_late(&mut test, 0, &form, "to Ann");
    assert_eq!(texts_sent(&test).len(), 0);
    assert_eq!(test.draft(0), "for Ben");
    let there = "Your message to Ann is not sent yet. It waits in that chat.";
    assert_eq!(said(&test, 0), there);
    test.open_talk("direct:ann");
    assert_eq!(test.draft(0), "half a\nto Ann");
    assert_eq!(said(&test, 0), NOT_SENT);
    // Home can bring somebody to a chat and hand on a press in the same moment.
    let ann = test.program.chat.write_id("direct:ann");
    test.open_talk("direct:ben");
    let Happening::FormSent(_, values) = sends("more") else {
        unreachable!()
    };
    test.does(0, Happening::FormSent(ann, values));
    assert_eq!(
        (test.draft(0), texts_sent(&test).len()),
        ("for Ben".into(), 0)
    );
    test.open_talk("direct:ann");
    assert_eq!(test.draft(0), "half a\nto Ann\nmore");
    test.does(0, typed("half a\nto Ann"));
    for _ in 0..200 {
        test.open_talk("direct:ben");
        test.open_talk("direct:ann");
    }
    assert!(test.program.chat.old_numbers.len() < 300);
    sends_late(&mut test, 0, "write-999999", "nobody");
    assert_eq!(test.draft(0), "half a\nto Ann");
}

#[test]
fn words_of_a_window_that_has_closed_stand_in_the_other_one() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    let form = test.program.chat.write_id("direct:ben");
    test.press("window");
    test.does(1, Happening::WindowClosed);
    sends_late(&mut test, 1, &form, "two");
    assert_eq!(
        (test.draft(0), said(&test, 0)),
        ("two".into(), NOT_SENT.into())
    );

    // The last window closes while a message goes out, and Chat goes on until
    // Home has answered.
    let unsure = "it arrives once";
    for (answer, shown, pressed, left, reads) in [
        (Ok(json!({})), false, true, "two", NOT_SENT),
        (Ok(json!({})), true, true, "two", NOT_SENT),
        (Ok(json!({})), false, false, "two", ""),
        (
            Err(crate::facts::No::silent()),
            false,
            true,
            "one\ntwo",
            unsure,
        ),
    ] {
        let mut test = Test::of(community());
        test.open_talk("direct:ben");
        test.home.0.borrow_mut().send_waits = true;
        test.write("one");
        let form = test.program.chat.write_id("direct:ben");
        match pressed {
            true => sends_late(&mut test, 0, &form, "two"),
            false => test.does(0, typed("two")),
        }
        assert_eq!(kept(&test), "one\ntwo");
        let request = test.calls("send")[0]["request"]
            .as_str()
            .unwrap()
            .to_string();
        let mut row = text(true, "one", 9);
        row["request"] = json!(request);
        let what = crate::chat::What::Send(request);
        before_reply(&mut test, Happening::WindowClosed);
        if shown {
            // Home's rows have it before Home answers.
            let rows = serde_json::from_value(json!([row])).unwrap();
            let rows: Vec<crate::facts::Message> = rows;
            test.program.chat.home_has("direct:ben", &rows);
            assert!(take_calls(&mut test, "keep_text").is_empty());
        }
        test.program.chat.answered(what, answer);
        for (_, params) in take_calls(&mut test, "keep_text") {
            test.home.0.borrow_mut().answer("keep_text", &params);
        }
        // Whoever opens Chat again reads what became of their press.
        let mut test = opened_anew(test);
        test.open_talk("direct:ben");
        assert_eq!(test.draft(0), left);
        let now = said(&test, 0);
        assert!(
            now == reads || reads == unsure && now.contains(unsure),
            "{now}"
        );
    }
}

/// The sentence goes with the words that it speaks of, and comes back with them.
#[test]
fn what_is_not_sent_says_so_also_after_chat_was_closed() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    let form = test.program.chat.write_id("direct:ben");
    sends_late(&mut test, 0, &form, "two");
    let mut test = opened_again(test);
    let there = "Your message to Ben is not sent yet. It waits in that chat.";
    assert_eq!(said(&test, 0), there);
    test.open_talk("direct:ben");
    assert_eq!(
        (test.draft(0), said(&test, 0)),
        ("two".into(), NOT_SENT.into())
    );
    // Words that nobody pressed Send for are only words.
    test.does(0, typed(""));
    test.does(0, typed("three"));
    let mut test = opened_again(test);
    test.open_talk("direct:ben");
    assert_eq!((test.draft(0), said(&test, 0)), ("three".into(), "".into()));
}

#[test]
fn the_sentence_does_not_outlive_its_message() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    let form = test.program.chat.write_id("direct:ann");
    // A double press: the message goes, and nothing is left there.
    test.home.0.borrow_mut().send_waits = true;
    test.write("ok");
    sends_late(&mut test, 0, &form, "ok");
    test.change(|world| world.send_waits = false);
    sends_late(&mut test, 0, &form, " ");
    let photo = vec![file("g1", "sun.png", 5)];
    let button = test.real(0, "attach");
    before_reply(&mut test, Happening::FilesChosen(button, photo));
    let notice = |test: &Test| test.program.chat.unsent_notice(0, false);
    assert_eq!(notice(&test), None, "nobody pressed Send for the photo");
    // A photo alone is left there, and then it cannot go along.
    let (photo, _) = take_calls(&mut test, "friend_file").pop().unwrap();
    before_reply(&mut test, sends(""));
    before_reply(&mut test, sends(""));
    assert_eq!(notice(&test).as_deref(), Some(WAITS));
    let no = Err(crate::facts::No::silent());
    test.program.chat.answered(photo, no);
    assert_eq!(notice(&test), None, "nothing stands there");

    // The uncertain message goes once more, alone.
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    let form = test.program.chat.write_id("direct:ben");
    test.say("send", error("timeout", "x"));
    test.write("one");
    sends_late(&mut test, 0, &form, "one");
    test.home.0.borrow_mut().send_waits = true;
    test.does(0, sends("one"));
    assert_eq!(texts_sent(&test), ["one", "one"]);
    assert_eq!(said(&test, 0), "", "nothing waits after it");
}

/// What Home really does: it ends Chat with its last window, and takes the
/// message that was on its way after that.
#[test]
fn home_takes_the_first_after_chat_has_ended_and_the_second_still_says_so() {
    for pressed in [true, false] {
        let mut test = Test::of(community());
        test.open_talk("direct:ben");
        let form = test.program.chat.write_id("direct:ben");
        test.home.0.borrow_mut().send_waits = true;
        test.write("one");
        match pressed {
            true => sends_late(&mut test, 0, &form, "two"),
            false => test.does(0, typed("two")),
        }
        test.does(0, Happening::WindowClosed);
        let sent = test.calls("send").pop().unwrap();
        test.home.0.borrow_mut().answer("send", &sent);
        let mut test = opened_anew(test);
        test.open_talk("direct:ben");
        let reads = if pressed { NOT_SENT } else { "" };
        assert_eq!(
            (test.draft(0), said(&test, 0)),
            ("two".into(), reads.into())
        );
    }
}

/// Home keeps the words that Chat has told it by now. The messages that go out
/// come back from here.
fn home_hears(test: &mut Test) -> Vec<(crate::chat::What, Value)> {
    let mut sends = Vec::new();
    for act in test.program.chat.take_acts() {
        let crate::chat::Act::Ask {
            what,
            operation,
            params,
            ..
        } = act
        else {
            continue;
        };
        match operation {
            "keep_text" => _ = test.home.0.borrow_mut().answer(operation, &params),
            "send" => sends.push((what, params)),
            _ => {}
        }
    }
    sends
}

/// Chat ends with its last window, and what it knew alone is gone then.
fn closed_and_opened_again(mut test: Test, taken: Option<&Value>) -> (String, String) {
    before_reply(&mut test, Happening::WindowClosed);
    home_hears(&mut test);
    if let Some(sent) = taken {
        test.home.0.borrow_mut().answer("send", sent);
    }
    let mut test = opened_anew(test);
    test.open_talk("direct:ann");
    (test.draft(0), said(&test, 0))
}

/// The words under a photo go with it. Until then they wait, and that is said.
#[test]
fn words_under_a_photo_are_there_when_chat_was_closed() {
    // The photo is still coming.
    for (more, left) in [(None, "today"), (Some("tomorrow"), "today\ntomorrow")] {
        let mut test = Test::of(community());
        waiting_photo(&mut test, "today");
        if let Some(more) = more {
            before_reply(&mut test, typed(more));
        }
        let now = closed_and_opened_again(test, None);
        assert_eq!(now, (left.into(), NOT_SENT.into()));
    }

    // Nobody pressed Send for words that were written behind a photo alone.
    let mut test = Test::of(community());
    waiting_photo(&mut test, "");
    before_reply(&mut test, typed("tomorrow"));
    let now = closed_and_opened_again(test, None);
    assert_eq!(now, ("tomorrow".into(), "".into()));

    // It is on its way. Home takes the words along with it, or both are left.
    let on_its_way = |more: Option<&str>| {
        let mut test = Test::of(community());
        let photo = waiting_photo(&mut test, "today");
        test.program
            .chat
            .answered(photo, Ok(json!({ "id": "sun" })));
        let sent = home_hears(&mut test).pop().unwrap();
        before_reply(&mut test, sends("today"));
        if let Some(more) = more {
            before_reply(&mut test, typed(more));
        }
        (test, sent)
    };
    // The photo is not kept, so nobody calls the words alone that message.
    let alone = |said: &str| said.contains("Only its words are kept here.");
    let (test, (_, sent)) = on_its_way(None);
    let now = closed_and_opened_again(test, Some(&sent));
    assert_eq!(now, ("".into(), "".into()), "nobody asks for it again");
    let (test, (_, sent)) = on_its_way(Some("tomorrow"));
    let now = closed_and_opened_again(test, Some(&sent));
    assert_eq!(now, ("tomorrow".into(), "".into()));
    let (test, _) = on_its_way(Some("tomorrow"));
    let (left, now) = closed_and_opened_again(test, None);
    assert!(left == "today\ntomorrow" && alone(&now), "{left} {now}");

    // The field still shows the words that went, and the person wrote on behind
    // them. They are not there twice, and do not go twice.
    for (more, rest) in [("today we go", "we go"), ("today\ntomorrow", "tomorrow")] {
        let (test, (_, sent)) = on_its_way(Some(more));
        let now = closed_and_opened_again(test, Some(&sent));
        assert_eq!(now, (rest.into(), "".into()));
        let (test, _) = on_its_way(Some(more));
        let (left, now) = closed_and_opened_again(test, None);
        assert!(
            left == format!("today\n{rest}") && alone(&now),
            "{left} {now}"
        );
    }
    let (test, (_, sent)) = on_its_way(Some("todays"));
    let now = closed_and_opened_again(test, Some(&sent));
    assert_eq!(now.0, "todays", "another word");
    let (test, _) = on_its_way(Some("today "));
    assert_eq!(closed_and_opened_again(test, None).0.trim(), "today");

    // The person wrote on and took that away again.
    for taken in [true, false] {
        let (mut test, (_, sent)) = on_its_way(Some("tomorrow"));
        before_reply(&mut test, typed(""));
        let now = closed_and_opened_again(test, taken.then_some(&sent));
        assert_eq!(now.0, if taken { "" } else { "today" });
    }

    // A photo alone has no words that could go once more.
    let mut test = Test::of(community());
    let photo = waiting_photo(&mut test, "");
    let there = Ok(json!({ "id": "sun" }));
    test.program.chat.answered(photo, there);
    assert_eq!(home_hears(&mut test).len(), 1);
    before_reply(&mut test, typed("tomorrow"));
    let now = closed_and_opened_again(test, None);
    assert_eq!(now, ("tomorrow".into(), "".into()));

    // Its answer was lost. Then "two" was left there, below it.
    for more in [false, true] {
        let (mut test, (what, _)) = on_its_way(None);
        let lost = Err(crate::facts::No::silent());
        test.program.chat.answered(what, lost);
        if more {
            use elastos_capsule_os::v3::App;
            let press = on_screen(&test.program.chat, 0, sends("two"));
            test.program.late(words::Event {
                window: 0,
                press: Some(1),
                what: press,
            });
        }
        let (left, now) = closed_and_opened_again(test, None);
        assert_eq!(left, if more { "today\ntwo" } else { "today" });
        assert!(alone(&now) && !now.contains("arrives once"), "{now}");
    }
}

/// Chat was closed twice, and the words alone go out under the old name: when Home
/// had that message, nothing arrives a second time.
#[test]
fn the_words_of_a_photo_keep_their_name_and_their_warning() {
    let mut test = Test::of(community());
    let photo = waiting_photo(&mut test, "today");
    let there = Ok(json!({ "id": "sun" }));
    test.program.chat.answered(photo, there);
    let (_, sent) = home_hears(&mut test).pop().unwrap();
    assert!(!sent["files"].as_array().unwrap().is_empty());
    for _ in 0..2 {
        before_reply(&mut test, Happening::WindowClosed);
        home_hears(&mut test);
        test = opened_anew(test);
        test.open_talk("direct:ann");
        assert_eq!(test.draft(0), "today");
        let heard = said(&test, 0);
        assert!(heard.contains("Only its words are kept here."), "{heard}");
    }
    test.write("today");
    let again = test.calls("send").pop().unwrap();
    assert_eq!(
        (&again["text"], &again["request"]),
        (&json!("today"), &sent["request"])
    );
    assert_eq!(test.draft(0), "");
}

/// Another window begins with the very words that are on their way, and means
/// something else. Nothing of it goes.
#[test]
fn words_of_another_window_are_not_cut_by_the_message_before() {
    for taken in [true, false] {
        let mut test = Test::of(community());
        test.open_talk("direct:ann");
        test.press("window");
        before_reply(&mut test, sends("Do not"));
        let sent = home_hears(&mut test).pop().unwrap();
        before_reply_in(&mut test, 1, typed("Do not share this"));
        let (now, _) = closed_and_opened_again(test, taken.then_some(&sent.1));
        let whole = "Do not share this";
        let all = format!("Do not\n{whole}");
        assert_eq!(now, if taken { whole } else { &all });
    }
}

/// In Community nobody waits for the message before. What Home took of them or
/// not, when Chat closes nothing of it is lost.
#[test]
fn of_three_fast_messages_the_one_between_stays_too() {
    for (last, whole) in [
        (sends("three"), "one\ntwo\nthree"),
        (typed("three"), "one\ntwo\nthree"),
        (typed("two and more"), "one\ntwo\nand more"),
        (typed(""), "one\ntwo"),
    ] {
        let mut test = Test::of(community());
        test.open_talk(SHARED);
        before_reply(&mut test, sends("one"));
        before_reply(&mut test, sends("two"));
        before_reply(&mut test, last);
        assert!(home_hears(&mut test).len() >= 2);
        before_reply(&mut test, Happening::WindowClosed);
        home_hears(&mut test);
        let mut test = opened_anew(test);
        test.open_talk(SHARED);
        assert_eq!(test.draft(0), whole);
    }
}

/// Home has the same rule as Chat, in its own words. Both go through this one table:
/// here, and in Home's `gateway_chat_app_unsent.rs`.
#[test]
fn what_arrived_waits_no_more_by_the_table_that_home_has_too() {
    let rows: Vec<Value> = serde_json::from_str(include_str!("arrived.json")).unwrap();
    assert!(rows.len() >= 12);
    for row in rows {
        let read = |it: &Value| -> crate::facts::Unsent {
            let mut it = it.clone();
            it["conversation"] = json!(SHARED);
            serde_json::from_value(it).unwrap()
        };
        let (before, after) = (read(&row["before"]), read(&row["after"]));
        let mut it = before.clone();
        let here = it.arrived(row["arrives"].as_str().unwrap());
        assert_eq!(it, after, "{}", row["name"]);
        assert_eq!(here, before != after, "{}", row["name"]);
    }
}

/// The same, and one or more of them arrive when Chat has closed. Those do not come
/// back, and the others say that they may have arrived as well.
#[test]
fn of_three_fast_messages_only_those_come_back_that_did_not_arrive() {
    let words = ["one", "two", "three"];
    for taken in 0..8_usize {
        for alive in [false, true] {
            let mut test = Test::of(community());
            test.open_talk(SHARED);
            for word in words {
                before_reply(&mut test, sends(word));
            }
            before_reply(&mut test, typed("and more"));
            let sent = home_hears(&mut test);
            let name = |it: &Value| (it["text"].clone(), it["request"].clone());
            let names: Vec<_> = sent.iter().map(|it| name(&it.1)).collect();
            before_reply(&mut test, Happening::WindowClosed);
            home_hears(&mut test);
            let mut left = Vec::new();
            for (at, (what, params)) in sent.into_iter().enumerate() {
                if taken & 1 << at == 0 {
                    left.push(words[at]);
                } else if alive {
                    // Chat still hears it, without a window.
                    test.program.chat.answered(what, Ok(json!({})));
                    home_hears(&mut test);
                } else {
                    test.home.0.borrow_mut().answer("send", &params);
                }
            }
            let mut test = opened_anew(test);
            test.open_talk(SHARED);
            let sure = left.is_empty();
            left.push("and more");
            assert_eq!(test.draft(0), left.join("\n"), "{taken} {alive}");
            let heard = said(&test, 0);
            assert_eq!(heard.contains("could not be confirmed"), !sure, "{heard}");
            // Chat closes once more, and nothing of it is forgotten.
            let mut test = opened_again(test);
            test.open_talk(SHARED);
            assert_eq!(test.draft(0), left.join("\n"), "{taken} {alive}");
            if sure {
                continue;
            }
            // One press sends each of them under its old name, so one that arrived
            // after all arrives once. What was not sent before stays.
            test.write(&left.join("\n"));
            let again = test.calls("send");
            let again: Vec<_> = again
                .iter()
                .map(|it| (&it["text"], &it["request"]))
                .collect();
            let before: Vec<_> = (0..3).filter(|at| taken & 1 << at == 0).collect();
            let before: Vec<_> = before.iter().map(|at| &names[*at]).collect();
            assert_eq!(
                again,
                before.iter().map(|it| (&it.0, &it.1)).collect::<Vec<_>>()
            );
            assert_eq!(test.draft(0), "and more", "{taken} {alive}");
        }
    }
}

/// The first of two arrived after Chat had closed, and nobody knows that of the
/// second one. It comes back with a sentence, and a press sends it once at most.
/// Two orders in which Chat said nothing: orders 2029 and 9800 of 20,000.
#[test]
fn a_second_message_that_may_have_arrived_never_comes_back_without_a_word() {
    for (from, writes) in [(0, 0), (1, 0)] {
        for arrives in [false, true] {
            let mut test = Test::of(community());
            test.open_talk(SHARED);
            test.press("window");
            before_reply_in(&mut test, from, sends("one"));
            before_reply_in(&mut test, from, sends("two"));
            before_reply_in(&mut test, writes, typed("three"));
            let sent = home_hears(&mut test);
            before_reply(&mut test, Happening::WindowClosed);
            home_hears(&mut test);
            test.home.0.borrow_mut().answer("send", &sent[0].1);
            let mut test = opened_anew(test);
            test.open_talk(SHARED);
            assert_eq!(test.draft(0), "two\nthree", "{from}");
            let heard = said(&test, 0);
            assert!(heard.contains("could not be confirmed"), "{from}: {heard}");
            if arrives {
                test.home.0.borrow_mut().answer("send", &sent[1].1);
            }
            let field = test.draft(0);
            test.does(0, sends(&field));
            let rows = &test.world().messages[SHARED];
            let two = rows.iter().filter(|row| row["text"] == "two").count();
            assert_eq!(two, 1, "{from} {arrives}");
        }
    }
}

/// The answer about the first of two was lost, so its words come back before those
/// of the second one, which is still on its way. Each stands there once.
#[test]
fn a_message_on_its_way_stands_once_beside_one_that_came_back() {
    for code in ["invalid", "timeout"] {
        let mut test = Test::of(community());
        test.open_talk(SHARED);
        before_reply(&mut test, sends("one"));
        before_reply(&mut test, sends("two"));
        let first = home_hears(&mut test).remove(0);
        let no = error(code, "No.").to_string();
        let no = crate::facts::read(no.as_bytes());
        test.program.chat.answered(first.0, no);
        before_reply(&mut test, Happening::WindowClosed);
        home_hears(&mut test);
        let mut test = opened_anew(test);
        test.open_talk(SHARED);
        assert_eq!(test.draft(0), "one\ntwo", "{code}");
    }
}

/// A message of an earlier run goes out again and waits for the one before it. It
/// may have arrived long ago, so Chat does not call it unsent when it closes now.
#[test]
fn what_went_in_an_earlier_run_is_not_called_unsent_while_it_waits() {
    let mut world = community();
    let tried = json!({ "text": "one", "between": [{ "text": "two", "request": "r-2" }],
        "rest": "" });
    let left = ("one\ntwo".to_string(), Some("r-1".into()), tried, false);
    world.unsent.insert(SHARED.into(), left);
    let mut test = Test::of(world);
    test.open_talk(SHARED);
    before_reply(&mut test, sends("one\ntwo"));
    let sent = home_hears(&mut test).remove(0);
    assert_eq!(sent.1["request"], "r-1");
    before_reply(&mut test, Happening::WindowClosed);
    home_hears(&mut test);
    test.home.0.borrow_mut().answer("send", &sent.1);
    let mut test = opened_anew(test);
    test.open_talk(SHARED);
    assert_eq!(
        (test.draft(0), said(&test, 0)),
        ("two".into(), String::new())
    );
}

/// The same name goes twice, and Home says yes to both before its news show either.
/// It stands below the list once.
#[test]
fn a_name_that_home_took_twice_is_on_its_way_once() {
    let mut world = community();
    let tried = json!({ "text": "one", "between": [{ "text": "two", "request": "r-2" }],
        "rest": "two", "next": "r-2" });
    let left = (
        "one\ntwo\ntwo".to_string(),
        Some("r-1".into()),
        tried,
        false,
    );
    world.unsent.insert(SHARED.into(), left);
    let mut test = Test::of(world);
    test.open_talk(SHARED);
    let mut names = Vec::new();
    before_reply(&mut test, sends("one\ntwo\ntwo"));
    for again in [false, true] {
        // Now the second one is on its way again, and the field still has its words.
        if again {
            before_reply(&mut test, sends("two"));
        }
        for (what, params) in home_hears(&mut test) {
            names.push(params["request"].clone());
            test.program.chat.answered(what, Ok(json!({})));
        }
    }
    assert_eq!(names, ["r-1", "r-2", "r-2"]);
    let taken = test.program.chat.taken.iter().map(|it| it.1.as_str());
    assert_eq!(taken.collect::<Vec<_>>(), ["r-1", "r-2"]);
}

/// A text that fills the field, and the texts of two windows that are longer
/// together, are there again when Chat was closed.
#[test]
fn a_long_text_is_there_again_when_chat_was_closed() {
    let long = |letter: &str, count: usize| letter.repeat(count * 1024);
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.does(0, typed(&long("a", 60)));
    assert!(!test.has(0, "unkept"));
    let mut test = opened_again(test);
    test.open_talk("direct:ann");
    assert_eq!(test.draft(0), long("a", 60));
    test.press("window");
    test.does(1, typed(&long("b", 40)));
    assert!(!test.has(0, "unkept") && !test.has(1, "unkept"));
    let mut test = opened_again(test);
    test.open_talk("direct:ann");
    let whole = format!("{}\n{}", long("a", 60), long("b", 40));
    assert_eq!(emptied(&mut test), whole.replace('\n', ""));
}

/// All that comes out of this field, one after the other.
fn emptied(test: &mut Test) -> String {
    let mut found = String::new();
    while !test.draft(0).is_empty() {
        found += &test.draft(0);
        test.does(0, typed(""));
        assert!(found.len() < 400_000, "it comes once");
    }
    found.replace('\n', "")
}

/// Nobody knows whether a message has arrived, and two windows leave more words
/// than the field has room for. Then it has arrived after all, or goes once more.
#[test]
fn long_words_after_a_message_that_may_have_arrived_come_once() {
    let long = |letter: &str| letter.repeat(35 * 1024);
    for (arrives, closed) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut test = Test::of(community());
        test.open_talk("direct:ben");
        test.press("window");
        test.press("window");
        test.say("send", error("timeout", "x"));
        test.write("one");
        let name = test.calls("send")[0]["request"].clone();
        test.does(1, typed(&long("a")));
        test.does(2, typed(&long("b")));
        test.does(1, Happening::WindowClosed);
        test.does(2, Happening::WindowClosed);
        if closed {
            test = opened_again(test);
            test.open_talk("direct:ben");
        }
        if arrives {
            let mut row = text(true, "one", 9);
            row["request"] = name.clone();
            test.change(|world| {
                world.messages.get_mut("direct:ben").unwrap().push(row);
            });
        } else {
            let field = test.draft(0);
            test.does(0, sends(&field));
            let again = test.calls("send").pop().unwrap();
            assert_eq!((&again["text"], &again["request"]), (&json!("one"), &name));
        }
        let found = emptied(&mut test);
        let count = |letter: char| found.chars().filter(|it| *it == letter).count();
        let counts = (count('a'), count('b'), found.contains("one"));
        assert_eq!(counts, (35 * 1024, 35 * 1024, false), "{arrives} {closed}");
    }
}

/// "Send it again" is about the field. A message of the conversation has a button
/// of its own, and each sentence stands only while a press there does what it says.
#[test]
fn an_uncertain_message_says_which_press_sends_it_once() {
    let that = "That message could not be confirmed. Press the button beside it again; it \
        arrives once.";
    let field = "Your message could not be confirmed. Send it again; it arrives once.";
    let sent = |test: &Test| test.calls("send").pop().unwrap()["request"].clone();
    let is_now = |test: &mut Test, state: &str| {
        test.change(|world| {
            world.messages.get_mut("direct:ann").unwrap()[0]["state"] = json!(state)
        })
    };
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.write("see you");
    let key = test.rows_of(0, "messages")[0].key.clone();
    test.say("send", error("unavailable", "x"));
    test.row("messages", &key, "retry");
    assert_eq!(said(&test, 0), that);
    test.does(0, typed("another"));
    assert_eq!(said(&test, 0), that, "it is not about the field");
    // While Home does not answer, or while one goes out, there is nothing to press.
    test.program.chat.silent = true;
    assert_eq!(
        test.program
            .chat
            .still_said(&test.program.chat.windows[&0], true),
        ""
    );
    test.program.chat.silent = false;
    test.change(|world| world.send_waits = true);
    test.row("messages", &key, "retry");
    assert_eq!(said(&test, 0), "");
    test.say("send", error("unavailable", "x"));
    test.change(|world| world.send_waits = false);
    assert_eq!(said(&test, 0), that);
    // It has arrived after all.
    is_now(&mut test, "arrived");
    assert_eq!(said(&test, 0), "");

    // One that ended goes as a new message. The conversation shows that one.
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.write("see you");
    is_now(&mut test, "expired");
    let key = test.rows_of(0, "messages")[0].key.clone();
    test.say("send", error("unavailable", "x"));
    test.row("messages", &key, "again");
    assert_eq!(said(&test, 0), that);
    let name = sent(&test);
    test.change(|world| {
        let mut row = text(true, "see you", 9);
        row["request"] = name;
        world.messages.get_mut("direct:ann").unwrap().push(row);
    });
    assert_eq!(said(&test, 0), "");

    // Beside one in the conversation, the field has its own. When that one has
    // changed, nobody promises any more that it arrives once.
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.write("see you");
    let key = test.rows_of(0, "messages")[0].key.clone();
    test.say("send", error("unavailable", "x"));
    test.row("messages", &key, "retry");
    test.say("send", error("unavailable", "x"));
    test.write("today");
    assert_eq!(said(&test, 0), field);
    for (list, silent, there) in [
        (true, false, true),
        (true, true, false),
        (false, true, false),
    ] {
        let chat = &mut test.program.chat;
        chat.silent = silent;
        let now = chat.still_said(&chat.windows[&0], list);
        assert_eq!(now == field, there, "{list} {silent} {now}");
    }
    test.program.chat.silent = false;
    test.does(0, typed("tomorrow"));
    assert!(
        !said(&test, 0).contains("arrives once"),
        "{}",
        said(&test, 0)
    );
}

/// In Community the second message does not wait for the first. Whatever of them
/// Home has not taken is there again.
#[test]
fn two_fast_messages_to_community_are_both_kept() {
    for (taken, left) in [
        (vec![], "one\ntwo"),
        (vec![0], "two"),
        (vec![1], "one"),
        (vec![0, 1], ""),
        (vec![1, 0], ""),
    ] {
        let mut test = Test::of(community());
        test.open_talk(SHARED);
        before_reply(&mut test, sends("one"));
        before_reply(&mut test, sends("two"));
        let sent = home_hears(&mut test);
        assert_eq!(sent.len(), 2);
        before_reply(&mut test, Happening::WindowClosed);
        for at in &taken {
            test.home.0.borrow_mut().answer("send", &sent[*at].1);
        }
        let mut test = opened_anew(test);
        test.open_talk(SHARED);
        assert_eq!(test.draft(0), left, "{taken:?}");
        assert!(!said(&test, 0).contains("not sent"), "{taken:?}");
    }
}

/// Each of the two has its own name, also after Chat was closed. So the second
/// arrives once when Home had it and nobody heard so.
#[test]
fn the_second_of_two_fast_messages_goes_once_more_under_its_own_name() {
    for closed_first in [true, false] {
        let mut test = Test::of(community());
        test.open_talk(SHARED);
        before_reply(&mut test, sends("one"));
        before_reply(&mut test, sends("two"));
        let sent = home_hears(&mut test);
        let (first, second) = (sent[0].clone(), sent[1].1["request"].clone());
        if closed_first {
            before_reply(&mut test, Happening::WindowClosed);
        }
        test.home.0.borrow_mut().answer("send", &first.1);
        test.program.chat.answered(first.0, Ok(json!({})));
        home_hears(&mut test);
        if !closed_first {
            before_reply(&mut test, Happening::WindowClosed);
            home_hears(&mut test);
        }
        let mut test = opened_anew(test);
        test.open_talk(SHARED);
        assert_eq!(test.draft(0), "two");
        test.write("two");
        assert_eq!(test.calls("send").pop().unwrap()["request"], second);
        // And after that it is a new one.
        test.write("two");
        assert_ne!(test.calls("send").pop().unwrap()["request"], second);
    }

    // Neither was heard of. They go one after the other, each under its name, also
    // when the second has the same words or begins with them.
    for second in ["two", "one", "one two"] {
        let mut test = Test::of(community());
        test.open_talk(SHARED);
        before_reply(&mut test, sends("one"));
        before_reply(&mut test, typed(""));
        before_reply(&mut test, typed(second));
        before_reply(&mut test, sends(second));
        let name = |sent: &Value| (sent["text"].clone(), sent["request"].clone());
        let sent = home_hears(&mut test);
        let names: Vec<_> = sent.iter().map(|(_, sent)| name(sent)).collect();
        assert_eq!(names.len(), 2);
        before_reply(&mut test, Happening::WindowClosed);
        let mut test = opened_anew(test);
        test.open_talk(SHARED);
        for _ in 0..2 {
            let field = test.draft(0);
            test.write(&field);
        }
        let again: Vec<_> = test.calls("send").iter().map(name).collect();
        assert_eq!(again, names);
        assert_eq!(test.draft(0), "");
    }
}

/// The second one waits in another window, and its field is empty again. What has
/// arrived is not called unsent for its sake.
#[test]
fn a_message_that_waits_in_another_window_stays_apart_from_the_first() {
    for (taken, closed, left) in [
        (true, true, "two"),
        (true, false, "two"),
        (false, true, "one\ntwo"),
    ] {
        let mut test = Test::of(community());
        test.open_talk("direct:ann");
        test.press("window");
        before_reply(&mut test, sends("one"));
        let sent = home_hears(&mut test).pop().unwrap();
        before_reply_in(&mut test, 1, sends("two"));
        assert!(home_hears(&mut test).is_empty(), "it waits for the first");
        before_reply_in(&mut test, 1, typed(""));
        if closed {
            before_reply_in(&mut test, 1, Happening::WindowClosed);
        }
        let (now, said) = closed_and_opened_again(test, taken.then_some(&sent.1));
        assert_eq!(now, left);
        match taken {
            true => assert_eq!(said, NOT_SENT),
            false => assert!(said.contains("it arrives once"), "{said}"),
        }
    }
}

/// A message that waits still stands in its field, behind the words of another
/// window. It is kept once.
#[test]
fn a_message_that_waits_and_still_stands_in_its_field_is_kept_once() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.press("window");
    test.press("window");
    before_reply(&mut test, sends("one"));
    let sent = home_hears(&mut test).pop().unwrap();
    before_reply_in(&mut test, 1, typed("between"));
    before_reply_in(&mut test, 2, sends("two"));
    let (now, _) = closed_and_opened_again(test, Some(&sent.1));
    assert_eq!(now, "between\ntwo");
}

/// The last window has closed, and Chat still hears that the second one arrived.
#[test]
fn what_is_kept_of_two_fast_messages_follows_each_answer() {
    for order in [[0, 1], [1, 0]] {
        let mut test = Test::of(community());
        test.open_talk(SHARED);
        before_reply(&mut test, sends("one"));
        before_reply(&mut test, sends("two"));
        let sent = home_hears(&mut test);
        before_reply(&mut test, Happening::WindowClosed);
        let mut left = Vec::new();
        for at in order {
            let what = sent[at].0.clone();
            test.program.chat.answered(what, Ok(json!({})));
            let kept = take_calls(&mut test, "keep_text").pop().unwrap().1;
            left.push((kept["text"].clone(), kept["request"].clone()));
        }
        let other = &sent[order[1]].1;
        let first = (other["text"].clone(), other["request"].clone());
        assert_eq!(left, [first, (json!(""), Value::Null)]);
    }
}

/// The answer was lost, and then the conversation shows the message.
#[test]
fn a_message_that_shows_up_after_all_is_not_asked_for_again() {
    for (late, answers, left, reads) in [
        (false, false, "", ""),
        (true, false, "two", NOT_SENT),
        (false, true, "one", PERHAPS),
        (true, true, "one\ntwo", PERHAPS),
    ] {
        let mut test = Test::of(community());
        test.open_talk("direct:ben");
        let form = test.program.chat.write_id("direct:ben");
        test.say("send", error("timeout", "x"));
        test.write("one");
        if late {
            sends_late(&mut test, 0, &form, "two");
        }
        if answers {
            test.row("messages", "m3", "answer");
            assert_eq!(said(&test, 0), PERHAPS);
        } else {
            assert!(said(&test, 0).contains("it arrives once"));
        }
        let mut row = text(true, "one", 9);
        row["request"] = test.calls("send")[0]["request"].clone();
        test.change(|world| {
            let rows = world.messages.get_mut("direct:ben").unwrap();
            rows.push(row);
        });
        assert_eq!((test.draft(0), said(&test, 0)), (left.into(), reads.into()));
        let kept = test.world().unsent.get("direct:ben").cloned();
        assert_eq!(kept.map_or(String::new(), |it| it.0), left);
        if answers {
            // Without the answer it is that message again, and goes under its name.
            test.press("answer-drop");
            test.write(left);
            let sent = test.calls("send");
            assert_eq!(sent[0]["request"], sent[1]["request"]);
        }
    }
}

/// Chat was closed before anybody heard whether Home got it, and it shows up when
/// Chat is open again. Words that are something else by then stay.
#[test]
fn a_message_of_an_earlier_run_that_shows_up_leaves_the_field() {
    for (more, answers, left) in [
        (None, false, ""),
        (Some("one more"), false, "one more"),
        (None, true, "one"),
    ] {
        let mut test = Test::of(community());
        test.open_talk("direct:ben");
        test.say("send", error("timeout", "x"));
        test.write("one");
        let mut row = text(true, "one", 9);
        let name = test.calls("send")[0]["request"].clone();
        row["request"] = name.clone();
        let mut test = opened_again(test);
        test.open_talk("direct:ben");
        assert_eq!(test.draft(0), "one");
        if let Some(more) = more {
            test.does(0, typed(more));
        }
        if answers {
            test.row("messages", "m3", "answer");
        }
        test.change(|world| {
            let rows = world.messages.get_mut("direct:ben").unwrap();
            rows.push(row);
        });
        assert_eq!((test.draft(0), said(&test, 0)), (left.into(), "".into()));
        let kept = test.world().unsent.get("direct:ben").cloned();
        assert_eq!(kept.map_or(String::new(), |it| it.0), left);
        if left.is_empty() {
            // The same words once more are a message of their own.
            test.write("one");
            let sent = test.calls("send").pop().unwrap()["request"].clone();
            assert_ne!(sent, name);
        }
    }
}

/// The uncertain one answered another message. The same words alone are not that
/// message, and they stay until they are sent.
#[test]
fn the_same_words_without_the_answer_stay_when_the_answer_shows_up() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.row("messages", "m3", "answer");
    test.say("send", error("timeout", "x"));
    test.write("one");
    let mut row = text(true, "one", 9);
    row["request"] = test.calls("send")[0]["request"].clone();
    test.press("answer-drop");
    test.change(|world| world.send_waits = true);
    test.write("one");
    test.change(|world| {
        let rows = world.messages.get_mut("direct:ben").unwrap();
        rows.push(row);
    });
    let stands = &test.program.chat.windows[&0].drafts["direct:ben"].1;
    assert_eq!(stands, "one");
    let sent = test.calls("send");
    assert_eq!((sent.len(), &sent[1]["answers"]), (2, &Value::Null));
    assert_ne!(sent[0]["request"], sent[1]["request"]);
}

/// The same while the person had gone on: words that were sent after it, or
/// only written.
#[test]
fn what_came_after_a_message_that_shows_up_says_what_it_is() {
    for (more, reads) in [(sends("two"), NOT_SENT), (typed("two"), "")] {
        let mut test = Test::of(community());
        test.open_talk("direct:ben");
        test.home.0.borrow_mut().send_waits = true;
        test.write("one");
        test.does(0, more);
        test.say("send", error("timeout", "x"));
        test.change(|world| world.send_waits = false);
        assert_eq!(test.draft(0), "one\ntwo");
        let mut row = text(true, "one", 9);
        row["request"] = test.calls("send")[0]["request"].clone();
        test.change(|world| {
            let rows = world.messages.get_mut("direct:ben").unwrap();
            rows.push(row);
        });
        assert_eq!(
            (test.draft(0), said(&test, 0)),
            ("two".into(), reads.into())
        );
    }
    // Home shows it before it answers: nothing of it is left to keep.
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.home.0.borrow_mut().send_waits = true;
    test.write("one");
    let mut row = text(true, "one", 9);
    row["request"] = test.calls("send")[0]["request"].clone();
    test.change(|world| {
        let rows = world.messages.get_mut("direct:ben").unwrap();
        rows.push(row);
    });
    test.does(0, typed("x"));
    test.does(0, typed(""));
    assert!(!test.world().unsent.contains_key("direct:ben"));
}

/// Home did not answer whether it has a photo that was pressed twice. What is
/// put there after it is new.
#[test]
fn a_double_press_marks_nothing_after_a_lost_answer() {
    let lost = |words: &str| {
        let mut test = Test::of(community());
        let photo = waiting_photo(&mut test, words);
        test.program
            .chat
            .answered(photo, Ok(json!({ "id": "sun" })));
        let (send, _) = take_calls(&mut test, "send").pop().unwrap();
        before_reply(&mut test, sends(words));
        let no = Err(crate::facts::No::silent());
        test.program.chat.answered(send, no);
        let it = &test.program.chat.windows[&0];
        assert!(test.program.chat.retry_notice(it).is_some());
        test
    };
    let notice = |test: &Test| test.program.chat.unsent_notice(0, false);
    let mut test = lost("");
    let button = test.real(0, "attach");
    let another = vec![file("g2", "sea.png", 5)];
    before_reply(&mut test, Happening::FilesChosen(button, another));
    assert_eq!(notice(&test).as_deref(), Some(PERHAPS));
    let mut test = lost("today");
    before_reply(&mut test, typed("tomorrow"));
    assert_eq!(notice(&test), None);
    let mut test = lost("today");
    let number = test.program.chat.windows[&0].trays["direct:ann"].files[0].number;
    let out = Happening::Pressed(format!("take-out-{number}"));
    before_reply(&mut test, out);
    assert_eq!(notice(&test).as_deref(), Some(PERHAPS));
    test.program.chat.silent = true;
    let it = &test.program.chat.windows[&0];
    assert_eq!(test.program.chat.retry_notice(it), None);
    let mut test = lost("today");
    test.program.chat.silent = true;
    let it = &test.program.chat.windows[&0];
    assert_eq!(test.program.chat.retry_notice(it), None, "Send is off");
}

/// The same press once more leaves nothing. What the message on its way has is
/// not called unsent, and what is put there after it is new.
#[test]
fn a_double_press_marks_nothing_for_later() {
    // Home keeps words alone, so another photo beside them changes nothing.
    let mut test = Test::of(community());
    let photo = waiting_photo(&mut test, "look");
    let photo_is_there = Ok(json!({ "id": "sun" }));
    test.program.chat.answered(photo, photo_is_there);
    assert_eq!(take_calls(&mut test, "send").len(), 1);
    let button = test.real(0, "attach");
    let another = vec![file("g2", "sea.png", 5)];
    before_reply(&mut test, Happening::FilesChosen(button, another));
    before_reply(&mut test, sends("look"));
    assert_eq!(
        test.program.chat.unsent_notice(0, false).as_deref(),
        Some(WAITS)
    );
    for (_, params) in take_calls(&mut test, "keep_text") {
        assert_ne!(params["left"], true, "the same words again");
    }

    // Words that are written while a photo still waits.
    let mut test = Test::of(community());
    waiting_photo(&mut test, "");
    before_reply(&mut test, sends(""));
    before_reply(&mut test, typed("later"));
    assert_eq!(test.program.chat.unsent_notice(0, false), None);

    // A photo alone, and then another one.
    let mut test = Test::of(community());
    let photo = waiting_photo(&mut test, "");
    before_reply(&mut test, sends(""));
    let notice = |test: &Test| test.program.chat.unsent_notice(0, false);
    assert_eq!(notice(&test).as_deref(), Some(WAITS));
    test.program
        .chat
        .answered(photo, Ok(json!({ "id": "sun" })));
    let (send, _) = take_calls(&mut test, "send").pop().unwrap();
    let add = |test: &mut Test| {
        let button = test.real(0, "attach");
        let photo = vec![file("g2", "sea.png", 5)];
        before_reply(test, Happening::FilesChosen(button, photo));
    };
    add(&mut test);
    assert_eq!(notice(&test), None, "nobody pressed Send for the second");
    before_reply(&mut test, sends(""));
    assert_eq!(notice(&test).as_deref(), Some(WAITS), "now they did");
    test.program.chat.answered(send, Ok(json!({})));
    assert_eq!(notice(&test).as_deref(), Some(NOT_SENT));
    before_reply(&mut test, typed("the sea"));
    let now = notice(&test);
    assert_eq!(now.as_deref(), Some(NOT_SENT), "that photo is still there");

    // Words that are written after it.
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.home.0.borrow_mut().send_waits = true;
    test.write("ok");
    test.does(0, sends("ok"));
    assert_eq!(said(&test, 0), WAITS);
    test.does(0, typed("later"));
    assert_eq!(said(&test, 0), "");
}

/// Two windows of one chat: the mark of a double press in one is none for what
/// was only typed in the other one.
#[test]
fn a_window_that_closes_hands_on_only_what_was_left_there() {
    for (closes, stays) in [(0, 1), (1, 0)] {
        for (goes, second) in [(false, "one"), (true, "one"), (false, "two")] {
            let mut test = Test::of(community());
            test.open_talk("direct:ben");
            let form = test.program.chat.write_id("direct:ben");
            test.press("window");
            test.home.0.borrow_mut().send_waits = true;
            test.write("one");
            sends_late(&mut test, 0, &form, second);
            assert_eq!(said(&test, 0), WAITS);
            if goes {
                test.change(|world| world.send_waits = false);
            }
            test.does(1, typed("draft"));
            let kept = test.calls("keep_text").pop().unwrap();
            let left = second == "two";
            assert_eq!(kept["left"] == true, left, "{goes} {second}");
            test.does(closes, Happening::WindowClosed);
            test.change(|world| world.send_waits = false);
            let reads = if second == "two" { NOT_SENT } else { "" };
            assert_eq!(said(&test, stays), reads, "{closes} {goes} {second}");
            assert!(test.draft(stays).contains("draft"));
        }
    }
}

/// "It arrives once" stands there only while it is true, and an error beside it
/// hides nothing.
#[test]
fn after_a_lost_answer_each_sentence_is_true() {
    let lost = |talk: &str| {
        let mut test = Test::of(community());
        test.open_talk(talk);
        test.say("send", error("timeout", "x"));
        test.write("one");
        assert!(said(&test, 0).contains("it arrives once"));
        test
    };
    let mut test = lost("direct:ben");
    let form = test.program.chat.write_id("direct:ben");
    sends_late(&mut test, 0, &form, "two");
    assert!(said(&test, 0).contains("it arrives once"));
    test.row("messages", "m3", "answer");
    assert_eq!(said(&test, 0), PERHAPS, "it is another message now");

    // From another chat nobody hears that it is not sent.
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.home.0.borrow_mut().send_waits = true;
    test.write("one");
    test.does(0, sends("one"));
    test.say("send", error("timeout", "x"));
    test.change(|world| world.send_waits = false);
    test.open_talk("direct:ann");
    assert_eq!(said(&test, 0), "");

    // The answer was lost while another chat stood open.
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.home.0.borrow_mut().send_waits = true;
    test.write("one");
    let form = test.program.chat.write_id("direct:ben");
    test.open_talk("direct:ann");
    test.say("send", error("timeout", "x"));
    test.change(|world| world.send_waits = false);
    sends_late(&mut test, 0, &form, "two");
    test.open_talk("direct:ben");
    assert!(said(&test, 0).contains("it arrives once"));
    test.row("messages", "m3", "answer");
    assert_eq!(said(&test, 0), PERHAPS);

    // Where nobody can send, nobody is told to send it again.
    let mut test = lost(SHARED);
    test.does(0, Happening::PageShown("pages".into(), "people".into()));
    assert_eq!(said(&test, 0), "");

    // Other words are another message too.
    let mut test = lost("direct:ben");
    test.does(0, typed("one and more"));
    assert_eq!(said(&test, 0), "");

    // One that goes again from its row keeps its name too.
    let mut world = community();
    let mut old = text(true, "old", 5);
    old["state"] = json!("expired");
    old["request"] = json!("r5");
    world.messages.get_mut("direct:ben").unwrap().push(old);
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    test.say("send", error("timeout", "x"));
    test.row("messages", "m5", "again");
    assert!(said(&test, 0).contains("it arrives once"));
    // That is true of this chat alone.
    test.open_talk("direct:ann");
    test.write("hello");
    test.say("send", error("timeout", "x"));
    test.write("one");
    test.does(0, typed("two"));
    assert_eq!(said(&test, 0), "");
    test.open_talk("direct:ben");
    test.row("messages", "m5", "again");
    let sent = test.calls("send");
    assert_eq!(sent[0]["request"], sent[3]["request"]);

    // Home may have it, and that name stays with it when Chat is opened again.
    let mut test = lost("direct:ben");
    let form = test.program.chat.write_id("direct:ben");
    sends_late(&mut test, 0, &form, "one");
    let sent = test.calls("send").pop().unwrap();
    let mut test = opened_again(test);
    test.open_talk("direct:ben");
    assert!(!said(&test, 0).contains("not sent"), "nobody knows that");
    let form = test.program.chat.write_id("direct:ben");
    sends_late(&mut test, 0, &form, "one");
    let mut test = opened_again(test);
    test.open_talk("direct:ben");
    assert!(!said(&test, 0).contains("not sent"), "nor after that");
    test.does(0, sends("one"));
    assert_eq!(test.calls("send"), [sent]);

    let mut test = lost("direct:ann");
    let form = test.program.chat.write_id("direct:ann");
    let button = test.real(0, "attach");
    let photo = vec![file("g1", "sun.png", 5)];
    test.does(0, Happening::FilesChosen(button, photo));
    let why = said(&test, 0);
    let why = why.lines().next().unwrap().to_string();
    assert!(why.contains("gone"), "{why}");
    sends_late(&mut test, 0, &form, "two");
    let now = said(&test, 0);
    assert!(
        now.starts_with(&why) && now.ends_with("it arrives once."),
        "{now}"
    );
}

#[test]
fn a_message_that_is_too_long_says_so_and_not_press_send() {
    for (talk, why) in [
        ("direct:ann", "This message is too long. Send it in parts."),
        (SHARED, "A message has at most 2,000 characters."),
    ] {
        let mut test = Test::of(community());
        test.open_talk(talk);
        let form = test.program.chat.write_id(talk);
        sends_late(&mut test, 0, &form, &"x".repeat(9_000));
        assert_eq!(said(&test, 0), why);
        test.does(0, sends(&"x".repeat(9_000)));
        assert_eq!(said(&test, 0), why, "once");
    }
}

/// Nobody is told to press Send where that cannot be done.
#[test]
fn a_contact_who_left_leaves_the_words_there_without_a_button() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    let form = test.program.chat.write_id("direct:ann");
    sends_late(&mut test, 0, &form, "two");
    assert_eq!(said(&test, 0), NOT_SENT);
    test.change(|world| {
        for chat in &mut world.chats {
            chat["removed"] = json!(true);
        }
    });
    assert_eq!(said(&test, 0), "What stands here is not sent yet.");

    // Home does not answer, so Send is off.
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    sends_late(&mut test, 0, &form, "two");
    test.program.chat.silent = true;
    let notice = test.program.chat.unsent_notice(0, false).unwrap();
    assert_eq!(notice, "What stands here is not sent yet.");
}

/// Community has pages without a field.
#[test]
fn who_looks_at_the_people_of_community_reads_where_the_message_waits() {
    let mut test = Test::of(community());
    test.open_talk(SHARED);
    let form = test.program.chat.write_id(SHARED);
    sends_late(&mut test, 0, &form, "two");
    assert_eq!(said(&test, 0), NOT_SENT);
    test.does(0, Happening::PageShown("pages".into(), "people".into()));
    let there = "Your message to Community is not sent yet. It waits in that chat.";
    assert_eq!(said(&test, 0), there);
}

#[test]
fn a_press_while_another_message_waits_for_its_photo_says_so() {
    use elastos_capsule_os::v3::App;
    let mut test = Test::of(community());
    let photo = waiting_photo(&mut test, "look");
    let form = test.program.chat.write_id("direct:ann");
    let notice = |test: &Test| {
        test.program
            .chat
            .unsent_notice(0, false)
            .unwrap_or_default()
    };
    before_reply(&mut test, sends("two"));
    assert_eq!(notice(&test), WAITS);
    let press = |test: &mut Test, words: &str| {
        let Happening::FormSent(_, values) = sends(words) else {
            unreachable!()
        };
        let what = Happening::FormSent(form.clone(), values);
        test.program.late(words::Event {
            window: 0,
            press: Some(1),
            what,
        });
    };
    press(&mut test, "three");
    assert_eq!(test.program.chat.windows[&0].draft(), "two\nthree");
    before_reply(&mut test, typed(""));
    assert_eq!(notice(&test), "");
    press(&mut test, " ");
    assert_eq!(notice(&test), WAITS, "the photo is there");
    before_reply(&mut test, typed("two"));
    press(&mut test, "two");
    take_calls(&mut test, "send");
    test.program
        .chat
        .answered(photo, Ok(json!({ "id": "sun" })));
    let (what, params) = take_calls(&mut test, "send").pop().unwrap();
    assert_eq!(
        (&params["text"], &params["files"]),
        (&json!("look"), &json!(["sun"]))
    );
    test.program.chat.answered(what, Ok(json!({})));
    assert!(take_calls(&mut test, "send").is_empty());
    assert_eq!(notice(&test), NOT_SENT);
    before_reply(&mut test, typed(""));
    press(&mut test, " ");
    before_reply(&mut test, typed("new words"));
    assert_eq!(notice(&test), "", "nobody pressed Send for these");
}

/// A photo fails in the moment in which the next message is left in the field.
#[test]
fn an_error_and_a_message_that_waits_stand_beside_each_other() {
    for late_first in [true, false] {
        let mut test = Test::of(community());
        let photo = waiting_photo(&mut test, "look");
        let form = test.program.chat.write_id("direct:ann");
        let fails = |test: &mut Test| {
            let no = Err(crate::facts::No::silent());
            test.program.chat.answered(photo.clone(), no);
        };
        if !late_first {
            fails(&mut test);
        }
        sends_late(&mut test, 0, &form, "two");
        if late_first {
            fails(&mut test);
            test.does(0, Happening::WindowShown(WindowWidth::Wide));
        }
        let now = said(&test, 0);
        let lines: Vec<_> = now.lines().collect();
        assert_eq!(lines.len(), 2, "{now}");
        assert!(lines[0] != NOT_SENT && lines[1] == NOT_SENT, "{now}");
        assert_eq!(test.draft(0), "look\ntwo");
    }
}

/// On a phone the list of chats is a screen of its own.
#[test]
fn whoever_went_back_to_the_list_reads_there_which_message_waits() {
    let mut test = Test::of(community());
    test.does(0, Happening::WindowShown(WindowWidth::Compact));
    test.open_talk("direct:ben");
    let form = test.program.chat.write_id("direct:ben");
    test.does(0, Happening::Left("chat".into()));
    sends_late(&mut test, 0, &form, "two");
    let there = "Your message to Ben is not sent yet. It waits in that chat.";
    assert_eq!(said(&test, 0), there);
    test.open_talk("direct:ben");
    assert_eq!(
        (test.draft(0), said(&test, 0)),
        ("two".into(), NOT_SENT.into())
    );
    // The list can show others by then, and no name is better than a wrong one.
    test.open_talk("direct:ann");
    let chat = &mut test.program.chat;
    chat.chats = crate::list::List::new(9);
    chat.news.as_mut().unwrap().open.clear();
    let there = "Your message to this contact is not sent yet. It waits in that chat.";
    assert_eq!(chat.unsent_notice(0, false).unwrap(), there);
}

/// Home did not answer whether it has the first message. What comes after it
/// stands below it, and the first still goes under its name.
#[test]
fn a_late_press_after_a_message_that_did_not_go_takes_nothing_away() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    let form = test.program.chat.write_id("direct:ben");
    test.say("send", error("timeout", "x"));
    test.write("one");
    let why = said(&test, 0);
    assert!(why.contains("it arrives once"));
    for words in ["two", "two"] {
        sends_late(&mut test, 0, &form, words);
        assert_eq!(
            (test.draft(0), said(&test, 0)),
            ("one\ntwo".into(), why.clone())
        );
    }
    test.does(0, sends("one\ntwo"));
    let sent = test.calls("send");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["request"], sent[0]["request"], "it arrives once");
    assert_eq!(sent[1]["text"], "one");
    assert_eq!(
        (test.draft(0), said(&test, 0)),
        ("two".into(), NOT_SENT.into())
    );
    test.does(0, sends("two"));
    assert_eq!(texts_sent(&test), ["one", "one", "two"]);
    assert_eq!(said(&test, 0), "");

    // It comes back while the person has written on: nothing lies over nothing.
    test.home.0.borrow_mut().send_waits = true;
    test.write("three");
    test.does(0, typed("four"));
    test.say("send", error("timeout", "x"));
    test.change(|world| world.send_waits = false);
    assert_eq!(test.draft(0), "three\nfour");
    // The first goes under its name, and they read that the second did not.
    test.does(0, sends("three\nfour"));
    assert_eq!(
        (test.draft(0), said(&test, 0)),
        ("four".into(), NOT_SENT.into())
    );
}

/// To a contact the next message waits for the one before, in every window. If
/// that did not go, the words stay with the person, who hears so.
#[test]
fn a_message_that_follows_fast_goes_after_the_one_before() {
    use crate::chat::{Act, Chat, What};
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.press("window");
    let chat = &mut test.program.chat;
    let hear = |chat: &mut Chat, window, what| {
        chat.hear(words::Event {
            window,
            press: Some(1),
            what: on_screen(chat, window, what),
        });
    };
    let sent = |chat: &mut Chat| -> Vec<(What, Value)> {
        let acts = chat.take_acts().into_iter();
        let sent = acts.filter_map(|act| match act {
            Act::Ask {
                operation: "send",
                what,
                params,
                ..
            } => Some((what, params["text"].clone())),
            _ => None,
        });
        sent.collect()
    };
    for (window, words) in [(0, "one"), (1, "two")] {
        hear(chat, window, typed(words));
        hear(chat, window, sends(words));
    }
    hear(chat, 0, sends("one"));
    hear(chat, 0, typed("three"));
    assert!(!chat.is_going(0, "direct:ben"), "another text can be sent");
    hear(chat, 0, sends("three"));
    assert!(chat.is_going(0, "direct:ben"));
    for words in ["one", "two", "three"] {
        let (what, text) = sent(chat).try_into().map(|[it]: [_; 1]| it).unwrap();
        assert_eq!(text, words, "one at a time, and each once");
        chat.answered(what, Ok(json!({ "state": "sent" })));
    }
    assert_eq!(sent(chat), []);
    assert_eq!(
        [0, 1].map(|window| chat.windows[&window].draft().to_string()),
        ["", ""]
    );

    hear(chat, 0, typed("four"));
    hear(chat, 0, sends("four"));
    hear(chat, 0, typed("five"));
    hear(chat, 0, sends("five"));
    let (what, _) = sent(chat).pop().unwrap();
    chat.answered(what, Err(crate::facts::No::silent()));
    assert_eq!(sent(chat), [], "nothing goes behind the person's back");
    assert_eq!(chat.windows[&0].draft(), "four\nfive", "both are there");
    assert!(!chat.is_going(0, "direct:ben"));
    assert!(chat.windows[&0].said.contains("could not be confirmed"));

    // Cleared while it was on its way: it is there again, and goes once.
    hear(chat, 0, typed("six"));
    hear(chat, 0, sends("six"));
    let (first, _) = sent(chat).pop().unwrap();
    hear(chat, 0, typed(""));
    chat.answered(first.clone(), Err(crate::facts::No::silent()));
    assert_eq!(chat.windows[&0].draft(), "six");
    hear(chat, 0, sends("six"));
    assert_eq!(sent(chat).pop().unwrap().0, first, "under the same name");
}

/// A short word that did not go comes back even when the newer draft contains
/// those letters. "book the room" contains "ok", and that is not the same text.
#[test]
fn a_failed_short_word_comes_back_beside_the_newer_draft() {
    use crate::chat::{Act, What};
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    let hear = |test: &mut Test, what| {
        test.program.chat.hear(words::Event {
            window: 0,
            press: Some(9),
            what: on_screen(&test.program.chat, 0, what),
        });
        let acts = test.program.chat.take_acts();
        acts.into_iter()
            .filter_map(|act| match act {
                Act::Ask {
                    what, operation, ..
                } => Some((operation, what)),
                _ => None,
            })
            .collect::<Vec<(&str, What)>>()
    };
    let asked = hear(&mut test, sends("ok"));
    let send = asked
        .into_iter()
        .find(|(op, _)| *op == "send")
        .map(|(_, what)| what)
        .unwrap();
    hear(&mut test, typed("book the room"));
    test.program
        .chat
        .answered(send, Err(crate::facts::No::silent()));
    let draft = test.program.chat.windows[&0].draft();
    assert!(
        draft.contains("ok") && draft.contains("book the room"),
        "both stay: {draft:?}"
    );
    assert_eq!(draft, "ok\nbook the room");
}

#[test]
fn only_the_window_that_sent_moves_and_hears_why_not() {
    let mut world = community();
    let rows: Vec<Value> = (0..100)
        .map(|at| text(false, &format!("n{at}"), at))
        .collect();
    world.messages.insert(SHARED.into(), rows);
    let mut test = Test::of(world);
    test.press("window");
    let titles = [0, 1].map(|window| test.program.chat.window_title(window));
    assert_eq!(
        titles,
        ["", "Community"],
        "Home puts the name of the app behind it"
    );
    // Home moves to a row when it is told another one, or another version.
    let shows = |test: &Test, window| match test.body(window, "messages") {
        Body::Rows(rows) => (rows.version, rows.show),
        other => panic!("{other:?}"),
    };
    let before = shows(&test, 0);
    assert_eq!((before.1, shows(&test, 1)), (Some(99), before));
    test.does(1, sends("mine"));
    assert_eq!(shows(&test, 0), before, "whoever reads above stays there");
    // With another version Home would go back to where the person had read.
    assert_eq!(shows(&test, 1), (before.0, Some(100)));
    test.does(1, sends("one more"));
    assert_eq!(shows(&test, 1), (before.0, Some(101)));
    test.say("send", error("busy", "Slow down."));
    test.does(1, sends("again"));
    assert_eq!(
        (said(&test, 0), said(&test, 1)),
        ("".into(), "Slow down.".into())
    );
}

#[test]
fn a_message_that_home_has_taken_never_disappears() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.change(|world| world.news_waits = true);
    test.does(0, typed("see you"));
    test.does(0, sends("see you"));
    assert_eq!(test.draft(0), "");
    assert!(test.words(0).contains("On its way: see you"));
    test.change(|world| world.news_waits = false);
    assert!(!test.words(0).contains("On its way"));
    assert_eq!(test.rows_of(0, "messages").len(), 1);
}

// -- reading marks -----------------------------------------------------------------

#[test]
fn going_through_the_list_with_the_keys_reads_only_where_somebody_stays() {
    let mut test = Test::of(community());
    let before = test.calls("news").len();
    let step = |id: &str| Happening::RowsChosen("chats".into(), vec![id.into()]);
    {
        let mut world = test.home.0.borrow_mut();
        world.event(0, step("direct:ann"));
        world.event(0, step("direct:ben"));
    }
    test.settle();
    assert!(
        test.words(0).contains("are you there?"),
        "it is shown at once"
    );
    let looks = test.calls("news").split_off(before);
    let read = |id: &str| {
        let mut shown = looks
            .iter()
            .flat_map(|news| news["open"].as_array().unwrap());
        shown.any(|it| it["id"] == id && it["looks"] == true)
    };
    assert!(!read("direct:ann"), "only passed by");
    assert!(read("direct:ben"));
}

#[test]
fn the_first_unread_message_is_marked_until_the_chat_is_left() {
    let mut world = community();
    world.chats[2]["unread"] = json!(true);
    world.chats[2]["count"] = json!(2);
    world.chats[2]["first_unread"] = json!("m4");
    let rows = world.messages.get_mut("direct:ben").unwrap();
    rows.push(text(false, "hello?", 4));
    rows.push(text(false, "still there?", 5));
    let mut test = Test::of(world);
    let row = test.row_of(0, "chats", "direct:ben").unwrap();
    assert_eq!(row.badges[0].label, "2 unread");
    test.open_talk("direct:ben");
    // Home has marked them as read with that look.
    test.change(|world| {
        world.chats[2]["first_unread"] = Value::Null;
        world.chats[2]["unread"] = json!(false);
        world.chats[2]["count"] = json!(0);
    });
    let new = |test: &Test, key: &str| {
        let row = test.row_of(0, "messages", key).unwrap();
        row.badges
            .iter()
            .any(|badge| badge.label == "New from here")
    };
    assert!(new(&test, "m4") && !new(&test, "m3") && !new(&test, "m5"));
    test.open_talk(SHARED);
    test.open_talk("direct:ben");
    assert!(!new(&test, "m4"));
}

#[test]
fn a_chat_that_is_marked_unread_stays_so_until_it_is_opened_again() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    // How often Home heard so far that this chat was opened.
    let opened = |test: &Test| {
        let calls = test.calls("news").into_iter();
        let open = calls.map(|call| call["open"][0].clone());
        let ours = |it: &Value| it["id"] == "direct:ben" && it["opened"] == true;
        open.filter(ours).count()
    };
    assert_eq!(opened(&test), 1);
    test.does(0, Happening::WindowHidden);
    test.does(0, Happening::WindowShown(WindowWidth::Wide));
    assert_eq!(opened(&test), 1, "coming back to the window opens nothing");
    test.row("messages", "m3", "unread");
    let asked = json!({ "conversation": "direct:ben", "message": "m3" });
    assert_eq!(test.calls("mark_unread"), [asked]);
    assert_eq!(opened(&test), 1, "Home reads nothing for them meanwhile");
    assert!(said(&test, 0).contains("until you open this chat again"));
    test.open_talk(SHARED);
    test.open_talk("direct:ben");
    assert_eq!(opened(&test), 2);
    // They open it again and mark at once, before Home has answered.
    let list = test.real(0, "messages");
    let chat = &mut test.program.chat;
    for what in [
        Happening::RowOpened("chats".into(), "direct:ben".into()),
        Happening::RowPressed(list, "m3".into(), "unread".into()),
    ] {
        chat.hear(words::Event {
            window: 0,
            press: None,
            what: on_screen(chat, 0, what),
        });
    }
    let acts = chat.take_acts().into_iter().rev();
    let mut news = acts.filter_map(|act| match act {
        crate::chat::Act::Ask {
            operation: "news",
            params,
            ..
        } => Some(params),
        _ => None,
    });
    let last = news.next().unwrap();
    assert_eq!(last["open"][0]["opened"], false, "{last}");
    drop(news);
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    // Nothing of theirs comes after it.
    test.say("mark_unread", error("not_found", "Nothing comes after it."));
    test.row("messages", "m3", "unread");
    assert_eq!(said(&test, 0), "Nothing comes after it.");
}

// -- friends -----------------------------------------------------------------------

#[test]
fn an_answer_goes_with_its_message_and_leads_back_to_it() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.row("messages", "m3", "answer");
    assert!(test.words(0).contains("Answer to Ben"));
    assert_eq!(test.world().focused, 1, "the field has the keyboard");
    // It belongs to this conversation, wherever the person looks meanwhile.
    test.open_talk("direct:ann");
    assert!(!test.has(0, "tray"));
    test.open_talk("direct:ben");
    test.write("I am");
    let sent = test.calls("send").pop().unwrap();
    assert_eq!(
        (&sent["answers"], &sent["text"]),
        (&json!("m3"), &json!("I am"))
    );
    assert!(!test.has(0, "tray"));
    test.row("messages", "m3", "answer");
    test.press("answer-drop");
    assert!(!test.has(0, "tray"));

    test.change(|world| {
        let mut row = text(true, "and this one answers", 9);
        row["answers"] = json!({ "own": false, "message": "m3", "text": "are you there?" });
        let mut lost = text(false, "to something old", 10);
        lost["answers"] = json!({ "own": true, "message": null, "text": null });
        let rows = world.messages.get_mut("direct:ben").unwrap();
        rows.extend([row, lost]);
    });
    let quoted = test.row_of(0, "messages", "m9").unwrap();
    assert_eq!(quoted.cells[0][0].text, "Ben: “are you there?”\n");
    test.row("messages", "m9", "quote");
    let found = test.row_of(0, "messages", "m3").unwrap();
    assert!(found.badges.iter().any(|badge| badge.label == "Found"));
    let lost = test.row_of(0, "messages", "m10").unwrap();
    assert!(lost.cells[0][0].text.contains("not here any more"));
    assert!(lost.buttons.is_empty());
}

#[test]
fn photos_and_files_go_to_a_contact_with_the_words() {
    let mut world = community();
    let bytes: Vec<u8> = (0..2_500_u32).map(|at| (at % 251) as u8).collect();
    world.files.insert("g1".into(), bytes.clone());
    world.files.insert("g2".into(), vec![5; 10]);
    let mut test = Test::of(world);
    test.open_talk("direct:ann");
    test.does(0, typed("look"));
    test.does(
        0,
        chosen(vec![
            file("g1", "cat.png", 2_500),
            file("g2", "dog.png", 10),
            file("g3", "none.png", 0),
        ]),
    );
    assert_eq!(said(&test, 0), "“none.png” is empty.");
    let start = &test.calls("file_start")[0];
    assert_eq!(start["conversation"], "direct:ann");
    assert_eq!(test.world().uploads.values().next().unwrap(), &bytes);
    assert!(test.words(0).contains("cat.png") && test.words(0).contains("2.5 KB"));
    test.does(0, sends("look"));
    let sent = test.calls("send").pop().unwrap();
    assert_eq!(sent["files"].as_array().unwrap().len(), 2);
    assert_eq!(sent["text"], "look");
    assert!(!test.has(0, "tray") && test.draft(0).is_empty());
    // A photo needs no words. Ten go with one message.
    let many: Vec<FileRef> = (0..11).map(|_| file("g2", "dog.png", 10)).collect();
    test.does(0, chosen(many));
    assert_eq!(
        said(&test, 0),
        "One message takes up to 10 photos and files."
    );
    test.does(0, sends(""));
    let sent = test.calls("send").pop().unwrap();
    assert_eq!(sent["files"].as_array().unwrap().len(), 10);
}

/// A photo with no words is on its way. Send waits, and a second press sends
/// nothing more. Without that wait the second press queues an empty message.
#[test]
fn a_photo_without_words_goes_once_and_a_second_press_sends_nothing() {
    use crate::chat::{Act, What};
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    let hear = |test: &mut Test, what| {
        test.program.chat.hear(words::Event {
            window: 0,
            press: Some(9),
            what: on_screen(&test.program.chat, 0, what),
        });
        let acts = test.program.chat.take_acts();
        acts.into_iter()
            .filter_map(|act| match act {
                Act::Ask {
                    what, operation, ..
                } => Some((operation, what)),
                _ => None,
            })
            .collect::<Vec<(&str, What)>>()
    };
    let button = test.real(0, "attach");
    let asked = hear(
        &mut test,
        Happening::FilesChosen(button, vec![file("g1", "a.png", 5)]),
    );
    let (_, kept) = asked
        .into_iter()
        .find(|(op, _)| *op == "friend_file")
        .unwrap();
    test.program
        .chat
        .answered(kept, Ok(json!({ "id": "k1", "size": 5, "photo": true })));
    let _ = test.program.chat.take_acts();
    let asked = hear(&mut test, sends(""));
    assert!(
        asked.iter().any(|(op, _)| *op == "send"),
        "the photo goes: {asked:?}"
    );
    assert!(
        test.program.chat.is_going(0, "direct:ann"),
        "Send waits while the photo is on its way"
    );
    let again = hear(&mut test, sends(""));
    assert!(
        again.iter().all(|(op, _)| *op != "send"),
        "a second press is none: {again:?}"
    );
    let send = asked
        .into_iter()
        .find(|(op, _)| *op == "send")
        .map(|(_, what)| what)
        .unwrap();
    test.program.chat.answered(send, Ok(json!({})));
    let after = test.program.chat.take_acts();
    let empty = after.iter().any(|act| {
        matches!(
            act,
            Act::Ask {
                operation: "send",
                params,
                ..
            } if params["text"] == "" && params["files"] == json!([])
        )
    });
    assert!(
        !empty,
        "an empty message does not follow the photo: {after:?}"
    );
    assert!(!test.program.chat.is_going(0, "direct:ann"));
}

/// Send was pressed while a photo was on its way: both go, once, and a photo
/// that fails holds the message back with its words.
#[test]
fn a_file_that_home_refuses_twice_does_not_go_round_in_circles() {
    let mut world = community();
    world.files.insert("g1".into(), vec![7; 20]);
    let mut test = Test::of(world);
    test.open_talk("direct:ann");
    let no = || error("denied", "the person did not choose this file");
    test.say("friend_file", no());
    test.say("friend_file", no());
    test.does(0, chosen(vec![file("g1", "a.png", 20)]));
    assert_eq!(test.calls("friend_file").len(), 2);
    assert!(test.words(0).contains("“a.png” could not be added."));
}

#[test]
fn a_message_waits_for_its_photo_and_stays_when_it_fails() {
    use crate::chat::{Act, What};
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.does(0, typed("see"));
    let hear = |test: &mut Test, what| {
        test.program.chat.hear(words::Event {
            window: 0,
            press: Some(9),
            what: on_screen(&test.program.chat, 0, what),
        });
        let acts = test.program.chat.take_acts();
        acts.into_iter()
            .filter_map(|act| match act {
                Act::Ask {
                    what, operation, ..
                } => Some((operation, what)),
                _ => None,
            })
            .collect::<Vec<(&str, What)>>()
    };
    let button = test.real(0, "attach");
    let choose = Happening::FilesChosen(button, vec![file("g1", "a.png", 5)]);
    for ends_well in [true, false] {
        let asked = hear(&mut test, choose.clone());
        let (_, kept) = asked
            .into_iter()
            .find(|(op, _)| *op == "friend_file")
            .unwrap();
        let asked = hear(&mut test, sends("see"));
        assert!(asked.iter().all(|(op, _)| *op != "send"));
        assert!(test.program.chat.is_going(0, "direct:ann"));
        let answer = match ends_well {
            true => Ok(json!({ "id": "k1", "size": 5, "photo": true })),
            false => crate::facts::read(error("changed", "x").to_string().as_bytes()),
        };
        test.program.chat.answered(kept, answer);
        let acts = test.program.chat.take_acts();
        let send = acts.iter().find_map(|act| match act {
            Act::Ask {
                operation: "send",
                params,
                what,
                ..
            } => Some((params.clone(), what.clone())),
            _ => None,
        });
        assert_eq!(send.is_some(), ends_well);
        if let Some((params, what)) = send {
            assert_eq!(
                (&params["text"], &params["files"]),
                (&json!("see"), &json!(["k1"]))
            );
            test.program.chat.answered(what, Ok(json!({})));
            hear(&mut test, typed("see"));
        }
    }
    let window = &test.program.chat.windows[&0];
    assert_eq!(window.draft(), "see");
    assert_eq!(shown(&window.said), "“a.png” was changed. Choose it again.");
    assert!(!test.program.chat.is_going(0, "direct:ann"));
}

/// Home has the first rows, and asks for no row that comes later with its
/// block: its page has it already.
#[test]
fn a_photo_that_arrives_in_an_open_chat_is_shown() {
    let mut world = community();
    world.files.insert("f1".into(), vec![7; 20]);
    let talk = world.messages.get_mut("direct:ann").unwrap();
    talk.extend([text(false, "hello", 40), text(false, "are you there?", 41)]);
    let mut test = Test::of(world);
    test.open_talk("direct:ann");
    assert!(test.rows_of(0, "messages").len() >= 2);
    test.change(|world| {
        world.rows_come_first = true;
        let mut photo = text(false, "look", 60);
        photo["files"] = json!([{
            "attachment_id": "f1", "file_name": "lake.png", "size_bytes": 20,
            "mime_type": "image/png", "is_image": true,
        }]);
        world.messages.get_mut("direct:ann").unwrap().push(photo);
    });
    assert_eq!(test.calls("file_read").len(), 1);
    let row = test.row_of(0, "messages", "m60").unwrap();
    assert!(row.picture.is_some(), "{row:?}");
}

#[test]
fn photos_of_a_contact_are_shown_opened_and_saved() {
    let mut world = community();
    let photo = |id: &str, kind: &str| {
        json!({ "attachment_id": id, "file_name": format!("{id}.x"), "size_bytes": 2_000,
            "mime_type": kind, "is_image": kind.starts_with("image/") })
    };
    let mut one = text(false, "", 5);
    one["files"] = json!([photo("p1", "image/png")]);
    let mut many = text(false, "three", 6);
    many["files"] = json!([
        photo("p2", "audio/mpeg"),
        photo("p3", "image/jpeg"),
        photo("p4", "video/mp4")
    ]);
    let rows = world.messages.get_mut("direct:ben").unwrap();
    rows.extend([one, many]);
    for id in ["p1", "p2", "p3", "p4"] {
        world.files.insert(id.into(), vec![1; 2_000]);
    }
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    let reads = test.calls("file_read");
    let asked = json!({ "file": "p1", "from": 0, "conversation": "direct:ben", "message": "m5" });
    assert!(reads.contains(&asked), "{reads:?}");
    let row = test.row_of(0, "messages", "m5").unwrap();
    assert!(row.picture.is_some());
    test.row("messages", "m5", "open");
    assert!(matches!(test.body(0, "picture-large"), Body::Image(_)));
    test.does(0, Happening::Confirmed("picture".into()));
    let saved = test.world().saves.values().next().unwrap().1.clone();
    assert_eq!(saved, vec![1; 2_000]);

    test.row("messages", "m6", "files");
    let words = test.words(0);
    for said in ["2.0 KB · MPEG sound", "MP4 video", "JPEG picture"] {
        assert!(words.contains(said), "{said}: {words}");
    }
    assert!(test.has(0, "file-1-picture") && !test.has(0, "file-0-picture"));
    test.press("open-0");
    let kept = json!({ "file": "p2", "conversation": "direct:ben", "message": "m6" });
    assert_eq!(test.calls("file_keep"), [kept]);
    let start = json!({ "objectUri": "localhost://Users/me/Documents/a.txt", "action": "open" });
    assert_eq!(test.world().opened, [("library".into(), start)]);
}

#[test]
fn a_sound_in_the_room_of_a_home_opens_from_library() {
    let mut world = room();
    let mut row = text(false, "", 3);
    row["attachment"] = json!({ "attachment_id": "f1", "file_name": "song.mp3",
        "mime_type": "audio/mpeg", "size_bytes": 10, "is_image": false });
    world.messages.get_mut(SHARED).unwrap().push(row);
    let mut test = Test::of(world);
    test.row("messages", "m3", "open");
    assert_eq!(test.calls("file_keep"), [json!({ "file": "f1" })]);
    assert_eq!(test.world().opened.len(), 1);
    // Home has its reasons, and the person hears them.
    test.say(
        "file_keep",
        error("not_kept", "Home could not save this file."),
    );
    test.row("messages", "m3", "open");
    assert_eq!(said(&test, 0), "Home could not save this file.");
}

#[test]
fn a_message_is_deleted_after_a_question() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.row("messages", "m3", "answer");
    test.row("messages", "m3", "delete");
    assert!(test.words(0).contains("Ben keeps it."));
    test.does(0, Happening::Left("delete-message".into()));
    assert!(test.calls("delete_message").is_empty(), "a no is a no");
    test.row("messages", "m3", "delete");
    test.does(0, Happening::Confirmed("delete-message".into()));
    let asked = json!({ "conversation": "direct:ben", "message": "m3" });
    assert_eq!(test.calls("delete_message"), [asked]);
    assert!(test.rows_of(0, "messages").is_empty());
    assert!(!test.has(0, "tray"), "nobody can answer it any more");
    assert_eq!(said(&test, 0), "Deleted on your Home.");
}

#[test]
fn quiet_hours_are_set_changed_and_ended() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    assert!(test.words(0).contains("Quiet hours, off"));
    test.press("quiet");
    test.does(0, Happening::Chosen("quiet-to".into(), vec!["1320".into()]));
    test.does(0, Happening::Confirmed("quiet-hours".into()));
    assert!(test.words(0).contains("Choose two different times."));
    assert!(test.calls("quiet_hours").is_empty());
    test.does(0, Happening::Chosen("quiet-to".into(), vec!["390".into()]));
    test.say("quiet_hours", error("unavailable", "x"));
    test.does(0, Happening::Confirmed("quiet-hours".into()));
    assert!(test.words(0).contains("This could not be saved."));
    test.does(0, Happening::Confirmed("quiet-hours".into()));
    assert!(!test.has(0, "quiet-hours"));
    assert_eq!(said(&test, 0), "Quiet from 22:00 until 06:30.");
    assert!(test.words(0).contains("Quiet hours, 22:00 to 06:30"));
    test.press("quiet");
    test.press("quiet-off");
    assert_eq!(said(&test, 0), "Quiet hours are off.");
    assert_eq!(test.calls("quiet_hours").pop().unwrap(), json!({}));
}

#[test]
fn home_delivers_a_pending_message_without_asking_for_a_retry() {
    let mut world = community();
    let rows = world.messages.get_mut("direct:ben").unwrap();
    for (at, long) in [(5, false), (6, true)] {
        let mut row = text(true, "see you", at);
        row["state"] = json!("pending");
        row["request"] = json!(format!("r{at}"));
        row["home_delivers"] = json!(true);
        row["issue"] = json!("peer_unreachable");
        row["long"] = json!(long);
        rows.push(row);
    }
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    for key in ["m5", "m6"] {
        let row = test.row_of(0, "messages", key).unwrap();
        assert_eq!(row.badges.len(), 1);
        assert_eq!(row.badges[0].label, "Sending");
        assert_eq!(row.cells[0].len(), 1);
        assert_eq!(row.cells[0][0].text, "see you");
        assert!(row.buttons.is_empty(), "{:?}", row.buttons);
        test.row("messages", key, "arrival");
        assert!(test.words(0).contains("You need not do anything."));
        test.does(0, Happening::Left("message-state".into()));
    }
}

#[test]
fn what_became_of_a_message_is_told_in_words() {
    let mut world = community();
    let rows = world.messages.get_mut("direct:ben").unwrap();
    for (at, state, more) in [
        (5, "arrived", json!({ "arrived": 1_766_500_900 })),
        (6, "pending", json!({ "newer": true })),
        (7, "pending", json!({})),
        (8, "stopped", json!({})),
        (
            9,
            "",
            json!({ "own": false, "written": 1_766_000_000, "arrived": 1_766_500_009 }),
        ),
    ] {
        let mut row = text(true, "x", at);
        row["state"] = json!(state);
        for (key, value) in more.as_object().unwrap() {
            row[key] = value.clone();
        }
        rows.push(row);
    }
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    for (key, words) in [
        ("m5", "has confirmed it."),
        ("m6", "needs its next update"),
        ("m7", "as soon as it reaches Ben’s Home"),
        ("m8", "no longer delivers it"),
        ("m9", "It came later"),
    ] {
        test.row("messages", key, "arrival");
        assert!(test.words(0).contains(words), "{key}: {}", test.words(0));
        test.does(0, Happening::Left("message-state".into()));
    }
    let late = format!("{:?}", test.row_of(0, "messages", "m9").unwrap());
    assert!(late.contains("Arrived "), "{late}");
}

// -- a search ------------------------------------------------------------------------

#[test]
fn words_are_found_in_all_chats_and_shown_in_theirs() {
    let mut world = community();
    let rows: Vec<Value> = (0..300)
        .map(|at| text(false, &format!("message {at}"), at + 100))
        .collect();
    world.messages.insert("direct:ann".into(), rows);
    let mut test = Test::fresh(world);
    test.open_talk("direct:ann");
    let Body::Rows(list) = test.body(0, "messages") else {
        panic!("no messages")
    };
    let version = list.version;
    test.does(0, Happening::Typed("find".into(), "message 7".into()));
    let found = test.rows_of(0, "found");
    assert_eq!(found.len(), 11);
    assert_eq!(found[0].cells[0][0].text, "Ann");
    assert!(test.words(0).contains("11 messages"));
    test.does(0, Happening::RowOpened("found".into(), "hit-10".into()));
    let Body::Rows(list) = test.body(0, "messages") else {
        panic!("no messages")
    };
    assert_eq!(list.show, Some(79), "in the middle of a long conversation");
    assert_eq!(list.version, version, "the rows stay, so Home goes there");
    let row = test.row_of(0, "messages", "m179").unwrap();
    assert!(row.badges.iter().any(|badge| badge.label == "Found"));

    // Other words: what was found for the ones before is gone at once.
    let event = words::Event {
        window: 0,
        press: None,
        what: Happening::Typed("find".into(), "nothing like it".into()),
    };
    test.program.chat.hear(event);
    assert!(test.program.chat.found.hits.is_empty());
    test.does(0, Happening::WindowShown(WindowWidth::Wide));
    assert!(test.words(0).contains("No message has “nothing like it”."));
    test.say("find", error("unavailable", "x"));
    test.does(0, Happening::Typed("find".into(), "hello".into()));
    assert!(test.words(0).contains("could not look for this now"));
    test.press("find-again");
    assert_eq!(test.rows_of(0, "found").len(), 1);
}

#[test]
fn a_late_answer_to_other_words_changes_nothing() {
    use crate::chat::{Act, Chat, What};
    let mut chat = Chat::new();
    chat.opened(true);
    let mut look = |words: &str| {
        chat.hear(words::Event {
            window: 0,
            press: None,
            what: Happening::Typed("find".into(), words.into()),
        });
        let acts = chat.take_acts().into_iter();
        let mut asked = acts.filter_map(|act| match act {
            Act::Ask {
                what: what @ What::Find { .. },
                ..
            } => Some(what),
            _ => None,
        });
        asked.next().unwrap()
    };
    let (first, second) = (look("ca"), look("cat"));
    let hit = |key: &str| json!({ "found": 1, "messages": [{ "key": key, "conversation": SHARED, "text": key }] });
    chat.answered(second, Ok(hit("cat")));
    chat.answered(first, Ok(hit("car")));
    assert_eq!(chat.found.hits[0].key, "cat");
}

#[test]
fn one_conversation_has_a_search_of_its_own() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.press("search-open");
    test.does(0, Happening::Typed("search".into(), "there".into()));
    let asked = json!({ "text": "there", "conversation": "direct:ben" });
    assert_eq!(test.calls("find"), [asked]);
    let hits = test.rows_of(0, "hits");
    assert_eq!(hits.len(), 1);
    let strong: Vec<&str> = hits[0].cells[0]
        .iter()
        .filter(|span| span.style == elastos_frame_rules::v3::Style::STRONG)
        .map(|span| span.text.as_str())
        .collect();
    assert_eq!(strong, ["there"]);
    test.does(0, Happening::RowOpened("hits".into(), "hit-0".into()));
    assert!(!test.has(0, "search-bar"));
    test.press("search-open");
    test.press("search-close");
    assert!(!test.has(0, "search-bar"));
    // Another conversation begins without it.
    test.press("search-open");
    test.open_talk(SHARED);
    assert!(!test.has(0, "search-bar"));
}

#[test]
fn home_opens_chat_with_words_to_look_for() {
    let start = |value: Value| Event::Started(value.to_string().into_bytes());
    let mut world = community();
    world.queue.push_back(start(json!({ "find": "hello" })));
    let mut test = Test::fresh(world);
    assert_eq!(test.rows_of(0, "found").len(), 1);
    let words = json!({ "conversation_id": "direct:ben", "words": "there" });
    test.change(|world| world.queue.push_back(start(words)));
    assert_eq!(test.rows_of(0, "hits").len(), 1);
}

#[test]
fn a_conversation_opens_in_the_window_that_somebody_uses() {
    let mut test = Test::of(community());
    test.press("window");
    test.does(1, Happening::Typed("find".into(), "nobody".into()));
    test.does(1, typed("here I am"));
    let start = json!({ "conversation_id": "direct:ben" }).to_string();
    let start = Event::Started(start.into_bytes());
    test.change(|world| world.queue.push_back(start));
    assert!(test.words(1).contains("are you there?"));
    assert!(!test.words(0).contains("are you there?"));
    assert_eq!(test.program.chat.windows[&1].drafts[SHARED].1, "here I am");
    assert!(test.words(1).contains("No conversation has this name."));
    assert_eq!(test.world().front_window, Some(1));
    assert_eq!(test.world().front_talk, Some(vec!["direct:ben".into()]));
    assert_eq!(test.draft(1), "");
    test.does(1, Happening::Typed("find".into(), String::new()));
    test.does(1, Happening::RowOpened("chats".into(), SHARED.into()));
    assert_eq!(test.draft(1), "here I am");
}

// -- what one message leads to -----------------------------------------------------------

const OTHER: &str = "elastos://bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy";

/// The text of a message and its preview name the same file. Home refuses a
/// row that has one button twice, and with it the messages beside it.
#[test]
fn a_file_that_a_message_names_twice_hides_nothing() {
    let mut world = community();
    let mut row = text(false, LINK, 7);
    row["link"] = json!({ "url": LINK, "host": "", "title": "Shared file" });
    world.messages.get_mut(SHARED).unwrap().push(row);
    let test = Test::of(world);
    let rows = test.rows_of(0, "messages");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[2].buttons.len(), 1);
}

#[test]
fn a_row_that_home_would_refuse_leaves_the_others_readable() {
    let mut world = community();
    // More than one cell of a row may hold.
    let huge = "word ".repeat(20_000);
    world
        .messages
        .get_mut(SHARED)
        .unwrap()
        .push(text(false, &huge, 7));
    let test = Test::of(world);
    let rows = test.rows_of(0, "messages");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].cells[0][0].text, "hello");
    assert!(rows[2].cells[0][0].text.starts_with("word word"));
}

#[test]
fn every_file_and_every_id_of_a_message_can_be_opened() {
    let mut world = community();
    let rows = world.messages.get_mut(SHARED).unwrap();
    rows.push(text(false, &format!("{LINK} and {OTHER}"), 7));
    let ids = "did:key:z6Mka1b2c3 did:key:z6Mkd4e5f6";
    rows.push(text(false, &format!("{LINK} {OTHER} {ids}"), 8));
    let mut test = Test::of(world);
    test.say("shared_look", ok(json!({ "state": "not_shared" })));
    test.row("messages", "m7", "lead-1");
    assert_eq!(test.calls("shared_look")[0]["link"], OTHER);
    test.does(0, Happening::Left("shared".into()));
    test.row("messages", "m8", "leads");
    assert!(test.words(0).contains("Files and IDs in this message"));
    test.press("lead-3");
    let start = json!({ "did": "did:key:z6Mkd4e5f6" });
    assert_eq!(test.world().opened, [("people".into(), start)]);
    assert!(!test.has(0, "leads"));
}

#[test]
fn an_address_alone_is_shown_as_its_title_and_place() {
    let mut world = community();
    let url = "https://a.example/news";
    let mut row = text(false, url, 7);
    row["link"] = json!({ "url": url, "host": "a.example", "title": "The news" });
    world.messages.get_mut(SHARED).unwrap().push(row);
    let test = Test::of(world);
    let row = test.row_of(0, "messages", "m7").unwrap();
    assert_eq!(row.cells[0][0].text, "The news");
    assert_eq!(row.cells[0][0].link.as_deref(), Some(url));
    assert_eq!(row.cells[0][1].text, "\na.example");
}

#[test]
fn a_file_can_be_asked_for_while_its_sender_seems_to_be_away() {
    let mut world = community();
    world
        .messages
        .get_mut(SHARED)
        .unwrap()
        .push(text(false, LINK, 7));
    let mut test = Test::of(world);
    let away = json!({ "state": "sender_offline", "look": "c1", "size": 4_000, "sender": "Ben" });
    test.say("shared_look", ok(away));
    test.row("messages", "m7", "lead-0");
    let words = test.words(0);
    assert!(words.contains("4.0 KB") && words.contains(LINK), "{words}");
    test.say("shared_get", ok(json!({ "state": "timeout" })));
    test.does(0, Happening::Confirmed("shared".into()));
    assert_eq!(test.calls("shared_get"), [json!({ "look": "c1" })]);
    assert!(test.words(0).contains("This took too long."));
}

#[test]
fn whoever_closes_the_card_waits_for_no_file() {
    use crate::chat::{Act, What};
    let mut world = community();
    world
        .messages
        .get_mut(SHARED)
        .unwrap()
        .push(text(false, LINK, 7));
    let mut test = Test::of(world);
    let found = json!({ "state": "available", "look": "c1", "sender": "Ben" });
    test.say("shared_look", ok(found));
    test.row("messages", "m7", "lead-0");
    let hear = |test: &mut Test, what| {
        test.program.chat.hear(words::Event {
            window: 0,
            press: Some(3),
            what: on_screen(&test.program.chat, 0, what),
        });
        test.program.chat.take_acts()
    };
    hear(&mut test, Happening::Confirmed("shared".into()));
    let acts = hear(&mut test, Happening::Left("shared".into()));
    let stops = |act: &Act| matches!(act, Act::Stop(What::SharedGet { .. }));
    assert!(acts.iter().any(stops), "{acts:?}");
}

// -- files for Community ------------------------------------------------------------------

#[test]
fn a_file_that_was_stopped_leaves_room_for_the_next() {
    use crate::chat::{Act, What};
    let mut test = Test::of(community());
    test.say("file_look", error("not_in_library", "x"));
    test.does(0, chosen(vec![file("g1", "a.png", 9)]));
    let hear = |test: &mut Test, what| {
        test.program.chat.hear(words::Event {
            window: 0,
            press: Some(3),
            what: on_screen(&test.program.chat, 0, what),
        });
        test.program.chat.take_acts()
    };
    let acts = hear(&mut test, Happening::Confirmed("post".into()));
    let start = acts.into_iter().find_map(|act| match act {
        Act::Ask {
            what: what @ What::FileStart(_),
            ..
        } => Some(what),
        _ => None,
    });
    hear(&mut test, Happening::Left("bringing".into()));
    assert!(test.program.chat.posts.is_empty() && test.program.chat.bringing.is_none());
    assert_eq!(
        shown(&test.program.chat.windows[&0].said),
        "a.png was not sent."
    );
    // The answer to the one that was stopped is no answer to the next.
    let button = test.real(0, "attach");
    hear(
        &mut test,
        Happening::FilesChosen(button, vec![file("g2", "b.png", 9)]),
    );
    assert_eq!(test.program.chat.posts[&0].name, "b.png");
    let answer = json!({ "upload": "u1", "part": 5 });
    test.program.chat.answered(start.unwrap(), Ok(answer));
    let acts = test.program.chat.take_acts();
    assert!(!acts.iter().any(|act| matches!(act, Act::ReadFile { .. })));
}

#[test]
fn each_window_has_its_own_file_for_community() {
    let mut test = Test::of(community());
    test.press("window");
    test.does(0, chosen(vec![file("g1", "first.png", 4)]));
    test.does(1, chosen(vec![file("g2", "second.png", 4)]));
    for (window, name) in [(0, "first.png"), (1, "second.png")] {
        let Body::Dialog(dialog) = test.body(window, "post") else {
            panic!("no question")
        };
        assert_eq!(dialog.title, format!("Post \"{name}\" in Community?"));
    }
    // One that waits for an answer is not thrown away for another one.
    test.does(1, chosen(vec![file("g3", "third.png", 4)]));
    assert_eq!(said(&test, 1), "Finish the other file first, or close it.");
}

#[test]
fn the_question_about_a_post_stays_in_community_when_its_window_closes() {
    let mut test = Test::of(community());
    test.press("window");
    test.press("window");
    test.open_talk("direct:ann");
    test.does(1, chosen(vec![file("g1", "first.png", 4)]));
    test.does(1, Happening::WindowClosed);
    assert!(!test.has(0, "post"));
    assert!(test.has(2, "post"));
    test.does(2, Happening::Confirmed("post".into()));
    assert!(test.words(2).contains("Posted in Community"));
}

#[test]
fn a_finished_post_makes_room_for_a_retry_in_community() {
    for finished in [vec![2], vec![0, 2]] {
        let mut test = Test::of(community());
        test.press("window");
        test.press("window");
        for window in finished {
            test.does(window, chosen(vec![file("g1", "over.png", 4)]));
            test.does(window, Happening::Confirmed("post".into()));
            assert!(test.words(window).contains("Posted in Community"));
        }
        test.open_talk("direct:ann");
        test.say("file_post", error("timeout", "x"));
        test.does(1, chosen(vec![file("g2", "retry.png", 4)]));
        test.does(1, Happening::Confirmed("post".into()));
        let before = test.calls("file_post");
        test.does(1, Happening::WindowClosed);
        assert!(test.has(2, "post-retry"));
        assert!(test.words(2).contains("retry.png"));
        test.does(2, Happening::Pressed("post-retry".into()));
        let posts = test.calls("file_post");
        assert_eq!(posts.len(), before.len() + 1);
        assert_eq!(posts.last(), before.last());
        assert!(test.words(2).contains("Posted in Community"));
    }
}

#[test]
fn a_new_window_shows_a_waiting_post_before_the_next_event() {
    let mut test = Test::of(community());
    test.press("window");
    test.does(0, chosen(vec![file("g1", "first.png", 4)]));
    test.does(1, chosen(vec![file("g2", "second.png", 4)]));
    test.does(1, Happening::WindowClosed);
    let chat = &mut test.program.chat;
    let waiting = chat.posts[&1].clone();
    // Asking for rows would give the post another chance to move.
    chat.window_opened(2, SHARED.into());
    assert_eq!(chat.posts.get(&2), Some(&waiting));
    assert!(!chat.posts.contains_key(&1));
    assert_eq!(chat.posts[&0].name, "first.png");
    assert!(chat.screen(2).iter().any(|item| item.id == "post"));
}

/// Its window closes while the file is on its way, and the other window still
/// says what became of an earlier one.
#[test]
fn a_post_on_its_way_goes_on_when_its_window_closes() {
    let mut world = community();
    world.files.insert("g2".into(), vec![7; 2_500]);
    let mut test = Test::of(world);
    test.press("window");
    test.say("file_post", error("too_large", "x"));
    test.does(1, chosen(vec![file("g1", "a.png", 4)]));
    test.does(1, Happening::Confirmed("post".into()));
    assert!(test.words(1).contains("too large to share"));

    test.say("file_look", error("not_in_library", "x"));
    test.does(0, chosen(vec![file("g2", "b.png", 2_500)]));
    test.home.0.borrow_mut().at_the_second = Some(("file_part", Happening::WindowClosed));
    test.does(0, Happening::Confirmed("post".into()));
    let upload = test.world().uploads.keys().next().unwrap().clone();
    let posts = test.calls("file_post");
    assert_eq!(posts.len(), 2, "{posts:?}");
    assert_eq!(posts[1]["file"], json!({ "upload": upload }));
    let words = test.words(1);
    assert!(words.contains("Posted in Community"), "{words}");
    assert!(words.contains("b.png") && !words.contains("a.png"));
}

/// The way to try again and the address stay, also when each window has a post
/// that waits for its person.
#[test]
fn a_post_that_waits_for_its_person_outlives_its_window() {
    let lost = |test: &mut Test, window: u32, name: &str| {
        test.say("file_post", error("timeout", "x"));
        test.does(window, chosen(vec![file("g1", name, 4)]));
        test.does(window, Happening::Confirmed("post".into()));
        assert!(test.has(window, "post-retry"));
    };
    // One that is over makes room at once.
    let mut test = Test::of(community());
    test.press("window");
    test.say("file_post", error("too_large", "x"));
    test.does(0, chosen(vec![file("g1", "over.png", 4)]));
    test.does(0, Happening::Confirmed("post".into()));
    assert!(!test.has(0, "post-retry"));
    lost(&mut test, 1, "second.png");
    test.does(1, Happening::WindowClosed);
    assert!(test.has(0, "post-retry"));
    assert!(test.words(0).contains("second.png"));

    // One that waits too keeps its place, and the other one comes after it.
    let mut test = Test::of(community());
    test.press("window");
    lost(&mut test, 0, "first.png");
    lost(&mut test, 1, "second.png");
    test.does(1, Happening::WindowClosed);
    let words = test.words(0);
    assert!(words.contains("first.png") && !words.contains("second.png"));
    test.press("post-close");
    assert!(test.words(0).contains("second.png"));
    test.press("post-retry");
    let posts = test.calls("file_post");
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[2]["request"], posts[1]["request"], "posted once");
    assert!(test.words(0).contains("Posted in Community"));
    test.press("post-close");
    assert!(!test.has(0, "post-panel"));

    // One that is over takes nobody's place, and does not come back.
    let mut test = Test::of(community());
    test.press("window");
    lost(&mut test, 0, "first.png");
    test.does(1, chosen(vec![file("g1", "posted.png", 4)]));
    test.does(1, Happening::Confirmed("post".into()));
    assert!(test.words(1).contains("Posted in Community"));
    test.does(1, Happening::WindowClosed);
    assert!(test.words(0).contains("first.png"));
    test.press("post-close");
    assert!(!test.has(0, "post-panel"));
}

/// The same for a file into the room of a Home: a no is heard where somebody is.
#[test]
fn a_file_that_was_refused_after_its_window_closed_is_told_in_the_other() {
    let mut test = Test::of(room());
    test.press("window");
    test.does(1, Happening::WindowClosed);
    let what = crate::chat::What::FileSend { window: 1 };
    let no = crate::facts::No::silent();
    test.program.chat.answered(what, Err(no.clone()));
    assert_eq!(test.program.chat.windows[&0].said, no.said());
}

#[test]
fn an_address_that_home_gave_stays_when_a_later_answer_is_lost() {
    let mut test = Test::of(community());
    test.say(
        "file_look",
        ok(json!({ "name": "a.txt", "size": 4, "revision": "r" })),
    );
    test.does(0, chosen(vec![file("g1", "a.txt", 4)]));
    let mut failed = error("post_failed", "x");
    failed["data"] = json!({ "link": LINK, "folder": "f" });
    test.say("file_post", failed);
    test.does(0, Happening::Confirmed("post".into()));
    test.say("file_post", error("timeout", "x"));
    test.press("post-retry");
    assert!(test.words(0).contains(&format!("Shared: {LINK}")));
    assert!(test.has(0, "post-library"));
}

/// Home counts the parts of a minute. A large file waits a little and goes on.
#[test]
fn a_large_file_goes_on_when_home_had_too_many_parts() {
    let mut world = room();
    world.files.insert("g1".into(), vec![3; 2_500]);
    let mut test = Test::of(world);
    test.say("file_part", ok(json!({ "from": 0 })));
    test.say("file_part", error("busy", "Too many files at once."));
    test.does(0, chosen(vec![file("g1", "big", 2_500)]));
    assert_eq!(test.calls("file_send").len(), 1);
    assert_eq!(test.world().uploads.values().next().unwrap().len(), 2_500);
    assert!(test.world().now >= 2_000, "it waited");
}

// -- the first day, and trouble ---------------------------------------------------------------

#[test]
fn somebody_without_chats_is_shown_how_to_begin() {
    let mut world = community();
    world.chats.truncate(1);
    let mut test = Test::fresh(world);
    let words = test.words(0);
    assert!(words.contains("Your chats will be here"), "{words}");
    test.press("start-invite");
    assert_eq!(test.world().opened, [("people".into(), json!({}))]);
    test.change(|world| world.chats.push(contact("direct:ann", "Ann")));
    assert!(test.words(0).contains("Choose a chat from the list."));
    test.press("invite");

    // Where there is no way to others, nobody is asked to invite somebody.
    let mut world = community();
    world.chats.truncate(1);
    world.alone = true;
    world.state = "not_joined".into();
    world.detail = Some("This Home has no chats with other people.".into());
    let mut test = Test::fresh(world);
    assert!(!test.has(0, "invite") && !test.has(0, "start-invite"));
    assert!(test.words(0).contains("no chats with other people"));
    test.open_talk(SHARED);
    assert!(test.words(0).contains("no chats with other people"));
}

#[test]
fn a_home_with_one_conversation_shows_it() {
    let mut world = room();
    world.chats.truncate(1);
    let test = Test::fresh(world);
    assert!(test.has(0, "write"));
    // Community waits for a choice: opening it marks its messages as read.
    let mut world = community();
    world.chats.truncate(1);
    assert!(!Test::fresh(world).has(0, "write"));
}

#[test]
fn a_row_shows_the_newest_line_and_when_it_came() {
    let mut world = community();
    world.chats[1]["last"] =
        json!({ "text": "see you\ntomorrow", "at": 1_766_500_000, "own": true });
    world.chats[2]["last"] = json!({ "text": "are you there?", "at": 1_766_500_003, "own": false });
    let test = Test::fresh(world);
    let row = test.row_of(0, "chats", "direct:ann").unwrap();
    assert_eq!(row.cells[1][0].text, "You: see you tomorrow");
    assert_eq!(row.cells[0][0].text, "Ann");
    assert_eq!(row.cells[0][1].when.unwrap().at_ms, 1_766_500_000_000);
    let row = test.row_of(0, "chats", "direct:ben").unwrap();
    assert_eq!(row.cells[1][0].text, "are you there?");

    // A photo without words, and a line that Home could not read: neither is
    // "No messages yet".
    let mut world = community();
    world.chats[1]["last"] = json!({ "text": "", "at": 1_766_500_000, "own": false });
    world.chats[2]["last_unknown"] = json!(true);
    let test = Test::fresh(world);
    let says = |id: &str| {
        let row = test.row_of(0, "chats", id).unwrap();
        row.cells[1][0].text.clone()
    };
    assert_eq!(says("direct:ann"), "Message");
    assert_eq!(says("direct:ben"), "Direct message");
}

#[test]
fn chats_that_home_cannot_read_now_stay_in_the_list() {
    let mut test = Test::of(community());
    test.change(|world| {
        world.chats[2]["unread"] = json!(true);
    });
    assert_eq!(test.world().badge, 1);
    test.change(|world| world.chats_failed = true);
    assert!(test.words(0).contains("could not be read just now"));
    assert_eq!(test.rows_of(0, "chats").len(), 3, "unknown is not none");
    assert_eq!(test.world().badge, 1);
    test.change(|world| world.chats_failed = false);
    assert!(!test.words(0).contains("could not be read just now"));
    // Community is there although the others are not known yet.
    let mut world = community();
    world.chats_failed = true;
    let mut test = Test::fresh(world);
    assert_eq!(test.rows_of(0, "chats").len(), 1);
    test.open_talk(SHARED);
    assert!(test.words(0).contains("hello"));
}

#[test]
fn the_first_read_failure_offers_retry_without_a_loading_or_empty_claim() {
    let mut world = community();
    world.unreadable = vec!["direct:ann"];
    let mut test = Test::fresh(world);
    test.open_talk("direct:ann");
    assert!(test.words(0).contains("Some messages could not be loaded"));
    assert!(test.has(0, "read-again"));
    let Body::Rows(list) = test.body(0, "messages") else {
        panic!()
    };
    assert!(list.empty.is_empty(), "{}", list.empty);
    test.home.0.borrow_mut().unreadable.clear();
    test.press("read-again");
    assert!(!test.has(0, "read-again"));
    let Body::Rows(list) = test.body(0, "messages") else {
        panic!()
    };
    assert_eq!(list.empty, "No messages yet.");
}

#[test]
fn messages_that_did_not_come_are_named_and_asked_for_again() {
    let mut world = community();
    let rows: Vec<Value> = (0..200)
        .map(|at| text(false, &format!("n{at}"), at))
        .collect();
    world.messages.insert("direct:ben".into(), rows);
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    let Body::Rows(list) = test.body(0, "messages") else {
        panic!("no messages")
    };
    test.say("rows", error("unavailable", "x"));
    test.does(
        0,
        Happening::RowsWanted("messages".into(), list.version, 0, 8),
    );
    assert!(test.words(0).contains("Some messages could not be loaded"));
    test.press("read-again");
    assert!(!test.has(0, "read-again"));
    // One conversation that Home cannot read takes nothing from the others.
    test.change(|world| world.unreadable = vec!["direct:ben"]);
    assert!(test.has(0, "read-again"));
    assert!(!test.words(0).contains(crate::facts::SILENT));
    test.open_talk(SHARED);
    assert!(!test.has(0, "read-again") && test.words(0).contains("hello"));
}

#[test]
fn a_phone_shows_trouble_where_the_person_is() {
    let mut test = Test::fresh(community());
    test.does(0, Happening::WindowShown(WindowWidth::Compact));
    let start = json!({ "conversation_id": "direct:nobody" }).to_string();
    let start = Event::Started(start.into_bytes());
    test.change(|world| world.queue.push_back(start));
    let parent = |test: &Test, id: &str| {
        let world = test.world();
        let found = world.open[&0].iter().find(|element| element.id == id);
        found.and_then(|element| element.parent.clone())
    };
    assert!(said(&test, 0).contains("no longer available"));
    assert_eq!(parent(&test, "said").as_deref(), Some("side"));
    test.change(|world| world.silent = true);
    test.does(0, Happening::WindowHidden);
    test.does(0, Happening::WindowShown(WindowWidth::Compact));
    assert_eq!(parent(&test, "again").as_deref(), Some("side"));
    assert!(test.words(0).contains(crate::facts::SILENT));
}

/// A late answer about one person never stands on the card of another.
#[test]
fn an_answer_belongs_to_the_person_whose_card_it_is_for() {
    use crate::chat::{Act, What};
    let mut world = community();
    let ann = json!({ "key": "contact:ann", "person": "contact:ann", "name": "Ann",
        "relationship": "none", "can_add": true });
    world.people.push(ann);
    let mut test = Test::of(world);
    let hear = |test: &mut Test, what| {
        test.program.chat.hear(words::Event {
            window: 0,
            press: Some(3),
            what: on_screen(&test.program.chat, 0, what),
        });
        let acts = test.program.chat.take_acts().into_iter();
        let mut asked = acts.filter_map(|act| match act {
            Act::Ask { what, .. } => Some(what),
            _ => None,
        });
        asked.next()
    };
    let card = |id: &str| Happening::RowOpened("people-list".into(), id.into());
    hear(&mut test, card("contact:ben"));
    let added = hear(&mut test, Happening::Confirmed("person".into())).unwrap();
    let copies = hear(&mut test, Happening::Pressed("copy-id".into())).unwrap();
    hear(&mut test, Happening::Left("person".into()));
    hear(&mut test, card("contact:ann"));
    let done = json!({ "status": "requested", "message": "Request sent to Ben." });
    test.program.chat.answered(added, Ok(done));
    assert!(matches!(copies, What::PersonId { .. }));
    let id = json!({ "id": "did:key:z6Mk" });
    test.program.chat.answered(copies, Ok(id));
    assert!(
        test.program.chat.take_acts().is_empty(),
        "nothing is copied"
    );
    test.settle();
    let words = format!("{:?}", test.body(0, "person"));
    assert!(
        words.contains("Ann") && words.contains("Add contact"),
        "{words}"
    );
    assert!(!test.words(0).contains("Request sent to Ben."));
}

#[test]
fn somebody_far_down_in_the_list_has_a_whole_card() {
    let mut world = community();
    world.people = (0..5_000)
        .map(|at| {
            json!({ "key": format!("p{at}"), "person": format!("p{at}"), "name": format!("P {at}"),
                "relationship": "none", "can_add": true })
        })
        .collect();
    let mut row = text(false, "hello from below", 7);
    row["person"] = json!("p4321");
    world.messages.get_mut(SHARED).unwrap().push(row);
    let mut test = Test::of(world);
    test.row("messages", "m7", "who-wrote");
    let Body::Dialog(card) = test.body(0, "person") else {
        panic!("no card")
    };
    assert_eq!(
        (card.title.as_str(), card.confirm.as_str()),
        ("P 4321", "Add contact")
    );
}

#[test]
fn community_says_who_reads_it_and_left_community_has_no_people() {
    let mut test = Test::of(community());
    assert!(test.words(0).contains("It cannot be taken back."));
    test.does(0, Happening::PageShown("pages".into(), "people".into()));
    test.change(|world| world.state = "left".into());
    assert!(!test.has(0, "people-list"));
    let Body::Tabs(tabs) = test.body(0, "pages") else {
        panic!("no tabs")
    };
    assert_eq!(tabs.chosen, "talk");
    let room = Test::of(room());
    assert!(!room.words(0).contains("It cannot be taken back."));
}

#[test]
fn each_conversation_has_its_own_list_of_messages() {
    let mut test = Test::of(community());
    let first = test.real(0, "messages");
    let menu = menu_of(&test, "message-menu");
    assert_eq!(menu, ["copy", "who-wrote"]);
    test.open_talk("direct:ben");
    let second = test.real(0, "messages");
    assert_ne!(
        first, second,
        "no row of the one before stands there meanwhile"
    );
    let menu = menu_of(&test, "message-menu");
    assert_eq!(menu, ["answer", "copy", "unread", "arrival", "delete"]);
    // A file for the conversation before goes nowhere.
    let old = first.replace("messages", "attach");
    let late = Happening::FilesChosen(old, vec![file("g1", "a.png", 4)]);
    test.does(0, late);
    assert!(!test.has(0, "tray") && test.calls("friend_file").is_empty());
}

#[test]
fn a_picture_that_failed_is_tried_again_after_a_while() {
    let mut world = room();
    world.files.insert("f1".into(), vec![1; 10]);
    let mut row = text(false, "", 3);
    row["attachment"] = json!({ "attachment_id": "f1", "file_name": "a.png",
        "mime_type": "image/png", "size_bytes": 10, "is_image": true });
    world.messages.get_mut(SHARED).unwrap().push(row);
    let lost: Vec<Value> = (0..3).map(|_| error("unavailable", "x")).collect();
    world.says.insert("file_read".into(), lost.into());
    let test = Test::of(world);
    assert!(test.row_of(0, "messages", "m3").unwrap().picture.is_some());
    assert!(test.world().now >= 7_000, "with longer pauses each time");
}

// Hold Home's replies until the next action in the same window.
fn before_reply(test: &mut Test, what: Happening) {
    before_reply_in(test, 0, what);
}

fn before_reply_in(test: &mut Test, window: u32, what: Happening) {
    test.program.chat.hear(words::Event {
        window,
        press: Some(9),
        what: on_screen(&test.program.chat, window, what),
    });
}

fn take_calls(test: &mut Test, name: &str) -> Vec<(crate::chat::What, Value)> {
    test.program
        .chat
        .take_acts()
        .into_iter()
        .filter_map(|act| match act {
            crate::chat::Act::Ask {
                what,
                operation,
                params,
                ..
            } if operation == name => Some((what, params)),
            _ => None,
        })
        .collect()
}

fn waiting_photo(test: &mut Test, caption: &str) -> crate::chat::What {
    test.open_talk("direct:ann");
    let button = test.real(0, "attach");
    before_reply(
        test,
        Happening::FilesChosen(button, vec![file("g1", "sun.png", 5)]),
    );
    let (photo, _) = take_calls(test, "friend_file").pop().unwrap();
    before_reply(test, sends(caption));
    assert!(test.program.chat.is_going(0, "direct:ann"));
    photo
}

#[test]
fn a_fast_follow_up_does_not_repeat_the_first_reply() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    test.row("messages", "m3", "answer");
    before_reply(&mut test, sends("one"));
    let (first, params) = take_calls(&mut test, "send").pop().unwrap();
    assert_eq!(params["answers"], "m3");
    before_reply(&mut test, sends("two"));
    assert!(take_calls(&mut test, "send").is_empty());
    test.program.chat.answered(first, Ok(json!({})));
    let sent = take_calls(&mut test, "send");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["text"], "two");
    assert_eq!(sent[0].1["answers"], Value::Null);
}

#[test]
fn sending_an_old_reply_again_leaves_the_new_reply_in_the_tray() {
    let mut world = community();
    let mut old = text(true, "old", 5);
    old["state"] = json!("expired");
    old["request"] = json!("r5");
    old["answers"] = json!({ "own": false, "message": "m3", "text": "are you there?" });
    world.messages.get_mut("direct:ben").unwrap().push(old);
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    let list = test.real(0, "messages");
    let again = Happening::RowPressed(list.clone(), "m5".into(), "again".into());
    before_reply(&mut test, again);
    let (first, params) = take_calls(&mut test, "send").pop().unwrap();
    assert_eq!(params["answers"], "m3");
    let answer = Happening::RowPressed(list, "m3".into(), "answer".into());
    before_reply(&mut test, answer);
    before_reply(&mut test, sends("new"));
    assert!(take_calls(&mut test, "send").is_empty());
    test.program.chat.answered(first, Ok(json!({})));
    let sent = take_calls(&mut test, "send");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["text"], "new");
    assert_eq!(sent[0].1["answers"], "m3");
    let tray = &test.program.chat.windows[&0].trays["direct:ben"];
    assert_eq!(tray.answers.as_ref().unwrap().message, "m3");
    test.program.chat.answered(sent[0].0.clone(), Ok(json!({})));
    let window = &test.program.chat.windows[&0];
    assert!(!window.trays.contains_key("direct:ben"));
}

#[test]
fn closing_a_sending_window_leaves_only_the_other_draft() {
    for photo in [false, true] {
        let mut test = Test::of(community());
        test.open_talk("direct:ann");
        test.press("window");
        test.does(0, typed("note"));
        if photo {
            let button = test.real(1, "attach");
            let chosen = Happening::FilesChosen(button, vec![file("g", "sun.png", 5)]);
            before_reply_in(&mut test, 1, chosen);
        }
        before_reply_in(&mut test, 1, sends("today"));
        before_reply_in(&mut test, 1, Happening::WindowClosed);
        if photo {
            let (upload, _) = take_calls(&mut test, "friend_file").pop().unwrap();
            test.program.chat.answered(upload, Ok(json!({"id": "sun"})));
        }
        let sent = take_calls(&mut test, "send");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1["text"], "today");
        if photo {
            assert_eq!(sent[0].1["files"], json!(["sun"]));
        }
        test.program.chat.answered(sent[0].0.clone(), Ok(json!({})));
        assert_eq!(test.program.chat.windows[&0].draft(), "note");
        assert!(take_calls(&mut test, "send").is_empty());
    }
}

#[test]
fn closing_an_unsent_draft_keeps_it_while_the_other_window_sends() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.press("window");
    before_reply(&mut test, sends("today"));
    let (sent, params) = take_calls(&mut test, "send").pop().unwrap();
    assert_eq!(params["text"], "today");
    before_reply_in(&mut test, 1, typed("note"));
    before_reply_in(&mut test, 1, Happening::WindowClosed);
    test.program.chat.answered(sent, Ok(json!({})));
    assert_eq!(test.program.chat.windows[&0].draft(), "note");
    assert!(take_calls(&mut test, "send").is_empty());
}

fn two_windows_with_a_lost_answer(next: Happening) -> (Test, Value) {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.press("window");
    before_reply(&mut test, sends("one"));
    let (first, params) = take_calls(&mut test, "send").pop().unwrap();
    before_reply(&mut test, next);
    test.program
        .chat
        .answered(first, Err(crate::facts::No::silent()));
    assert_eq!(test.program.chat.windows[&0].draft(), "one\nnote");
    (test, params)
}

#[test]
fn closing_another_draft_keeps_the_open_windows_retry() {
    for queued in [false, true] {
        let next = if queued { sends("note") } else { typed("note") };
        let (mut test, original) = two_windows_with_a_lost_answer(next);
        before_reply_in(&mut test, 1, typed("more"));
        before_reply_in(&mut test, 1, Happening::WindowClosed);
        assert_eq!(test.program.chat.windows[&0].draft(), "more\none\nnote");
        before_reply(&mut test, sends("more\none\nnote"));
        let (retry, params) = take_calls(&mut test, "send").pop().unwrap();
        assert_eq!(params, original);
        test.program.chat.answered(retry, Ok(json!({})));
        let sent = take_calls(&mut test, "send");
        if queued {
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].1["text"], "note");
            test.program.chat.answered(sent[0].0.clone(), Ok(json!({})));
            assert_eq!(test.program.chat.windows[&0].draft(), "more");
        } else {
            assert!(sent.is_empty());
            assert_eq!(test.program.chat.windows[&0].draft(), "more\nnote");
        }
    }
}

/// After a lost answer the person takes the quoted message away, or answers
/// another one. What goes out then is what stands on the screen.
#[test]
fn a_retry_never_brings_back_a_reply_that_the_person_changed() {
    for other in [None, Some("m4")] {
        let mut world = community();
        let more = text(false, "B", 4);
        world.messages.get_mut("direct:ben").unwrap().push(more);
        let mut test = Test::of(world);
        test.open_talk("direct:ben");
        test.row("messages", "m3", "answer");
        before_reply(&mut test, sends("one"));
        let (first, params) = take_calls(&mut test, "send").pop().unwrap();
        assert_eq!(params["answers"], "m3");
        before_reply(&mut test, typed("note"));
        let lost = Err(crate::facts::No::silent());
        test.program.chat.answered(first, lost);
        match other {
            None => before_reply(&mut test, Happening::Pressed("answer-drop".into())),
            Some(key) => {
                let list = test.real(0, "messages");
                let answer = Happening::RowPressed(list, key.into(), "answer".into());
                before_reply(&mut test, answer);
            }
        }
        before_reply(&mut test, sends("one\nnote"));
        let (_, again) = take_calls(&mut test, "send").pop().unwrap();
        assert_eq!(again["text"], "one\nnote");
        assert_eq!(again["answers"].as_str(), other);
        assert_ne!(again["request"], params["request"]);
    }
}

/// The person sees the photo beside the words and presses Send. All of it goes,
/// and not the uncertain message once more without the photo.
#[test]
fn a_photo_added_after_a_lost_answer_goes_with_the_next_press() {
    for size in [5, 0] {
        let mut test = Test::of(community());
        test.open_talk("direct:ann");
        before_reply(&mut test, sends("one"));
        let (first, params) = take_calls(&mut test, "send").pop().unwrap();
        before_reply(&mut test, typed("note"));
        let lost = Err(crate::facts::No::silent());
        test.program.chat.answered(first, lost);
        let button = test.real(0, "attach");
        let photo = vec![file("g", "sun.png", size)];
        before_reply(&mut test, Happening::FilesChosen(button, photo));
        for (photo, _) in take_calls(&mut test, "friend_file") {
            let kept = Ok(json!({"id": "sun"}));
            test.program.chat.answered(photo, kept);
        }
        before_reply(&mut test, sends("one\nnote"));
        let (_, again) = take_calls(&mut test, "send").pop().unwrap();
        if size == 0 {
            // An empty file is refused and changes nothing.
            assert_eq!(again, params);
            continue;
        }
        assert_eq!(again["text"], "one\nnote");
        assert_eq!(again["files"], json!(["sun"]));
        assert_ne!(again["request"], params["request"]);
    }
}

/// What was put beside the words and is gone again changes nothing: the same
/// message goes under its first name, so it arrives once.
#[test]
fn a_lost_message_keeps_its_name_when_what_was_added_goes_again() {
    for wrote_on in [false, true] {
        for added in [
            "taken out",
            "refused",
            "refused after Send",
            "answer dropped",
        ] {
            let mut test = Test::of(community());
            test.open_talk("direct:ben");
            before_reply(&mut test, sends("one"));
            let (first, params) = take_calls(&mut test, "send").pop().unwrap();
            if wrote_on {
                before_reply(&mut test, typed("note"));
            }
            let lost = Err(crate::facts::No::silent());
            test.program.chat.answered(first, lost);
            let field = if wrote_on { "one\nnote" } else { "one" };
            if added == "answer dropped" {
                let list = test.real(0, "messages");
                let answer = Happening::RowPressed(list, "m3".into(), "answer".into());
                before_reply(&mut test, answer);
                before_reply(&mut test, Happening::Pressed("answer-drop".into()));
            } else {
                let button = test.real(0, "attach");
                let photo = vec![file("g", "sun.png", 5)];
                before_reply(&mut test, Happening::FilesChosen(button, photo));
                let (photo, _) = take_calls(&mut test, "friend_file").pop().unwrap();
                if added == "refused after Send" {
                    before_reply(&mut test, sends(field));
                    assert!(test.program.chat.is_going(0, "direct:ben"));
                    assert!(take_calls(&mut test, "send").is_empty());
                }
                let taken = added == "taken out";
                let answer = match taken {
                    true => Ok(json!({"id": "sun"})),
                    false => Err(crate::facts::No {
                        code: "not_allowed_here".into(),
                        ..crate::facts::No::silent()
                    }),
                };
                test.program.chat.answered(photo, answer);
                if taken {
                    let tray = &test.program.chat.windows[&0].trays["direct:ben"];
                    let out = format!("take-out-{}", tray.files[0].number);
                    before_reply(&mut test, Happening::Pressed(out));
                }
            }
            assert!(take_calls(&mut test, "send").is_empty());
            assert_eq!(test.program.chat.windows[&0].draft(), field, "{added}");
            before_reply(&mut test, sends(field));
            let (retry, again) = take_calls(&mut test, "send").pop().unwrap();
            assert_eq!(again, params, "{added}, wrote on: {wrote_on}");
            test.program.chat.answered(retry, Ok(json!({})));
            assert!(take_calls(&mut test, "send").is_empty());
            let rest = if wrote_on { "note" } else { "" };
            assert_eq!(test.program.chat.windows[&0].draft(), rest);
        }
    }
}

#[test]
fn a_photo_only_retry_keeps_the_other_windows_words() {
    for photo in [0, 1] {
        let mut test = Test::of(community());
        test.open_talk("direct:ann");
        test.press("window");
        test.say("friend_file", ok(json!({"id": "sun"})));
        test.does(photo, chosen(vec![file("g", "sun.png", 5)]));
        test.say("send", error("timeout", "x"));
        test.does(photo, sends(""));
        test.does(1 - photo, typed("more"));
        test.does(1, Happening::WindowClosed);
        assert_eq!(test.draft(0), "more");
        test.does(0, sends("more"));
        let sent = test.calls("send");
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["files"], json!(["sun"]));
        assert_eq!(sent[1], sent[0]);
        assert_eq!(test.draft(0), "more", "photo in window {photo}");
        assert_eq!(test.world().unsent["direct:ann"].0, "more");
    }
}

#[test]
fn a_photo_only_retry_keeps_words_returned_after_the_window_closed() {
    for (photo, queued) in [(0, false), (1, false), (0, true), (1, true)] {
        let mut test = Test::of(community());
        test.open_talk("direct:ann");
        test.press("window");
        test.say("friend_file", ok(json!({"id": "sun"})));
        test.does(photo, chosen(vec![file("g", "sun.png", 5)]));
        test.say("send", error("timeout", "x"));
        test.does(photo, sends(""));

        let other = 1 - photo;
        let button = test.real(other, "attach");
        let send = on_screen(&test.program.chat, other, sends("one"));
        let operation = if queued { "friend_file" } else { "send" };
        test.say(operation, error("refused", "x"));
        test.change(|world| {
            if queued {
                let moon = vec![file("m", "moon.png", 5)];
                world.event(other, Happening::FilesChosen(button, moon));
            }
            world.event(other, send);
            world.event(1, Happening::WindowClosed);
        });
        assert_eq!(test.draft(0), "one");
        test.does(0, sends("one"));
        let sent = test.calls("send");
        assert_eq!(sent.len(), if queued { 2 } else { 3 });
        assert_eq!(sent.last().unwrap(), &sent[0]);
        assert_eq!(test.draft(0), "one", "photo in {photo}, queued {queued}");
        assert_eq!(test.world().unsent["direct:ann"].0, "one");
    }
}

#[test]
fn retrying_two_photos_keeps_words_returned_after_the_window_closed() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.press("window");
    test.change(|world| world.send_waits = true);
    test.say("friend_file", ok(json!({"id": "sun"})));
    test.does(0, chosen(vec![file("g", "sun.png", 5)]));
    test.does(0, sends(""));
    test.say("friend_file", ok(json!({"id": "star"})));
    test.does(0, chosen(vec![file("s", "star.png", 5)]));
    test.write(" ");
    test.does(0, typed(""));
    test.say("send", error("timeout", "x"));
    test.change(|world| world.send_waits = false);

    let send = on_screen(&test.program.chat, 1, sends("one"));
    test.say("send", error("refused", "x"));
    test.change(|world| {
        world.event(1, send);
        world.event(1, Happening::WindowClosed);
    });
    assert_eq!(test.draft(0), "one");
    test.does(0, sends("one"));
    let sent = test.calls("send");
    assert_eq!(sent.len(), 4);
    assert_eq!(sent[0]["files"], json!(["sun"]));
    assert_eq!(sent[1]["text"], "one");
    assert_eq!(sent[2], sent[0]);
    assert_eq!(sent[2]["text"], "");
    assert_eq!(sent[3]["files"], json!(["star"]));
    assert_eq!(sent[3]["text"], "");
    assert_eq!(test.draft(0), "one");
    assert_eq!(test.world().unsent["direct:ann"].0, "one");
}

#[test]
fn taking_out_a_queued_photo_leaves_both_messages_ready_to_send() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.home.0.borrow_mut().send_waits = true;
    test.write("one");
    test.say("friend_file", ok(json!({"id": "moon"})));
    test.does(0, chosen(vec![file("m", "moon.png", 5)]));
    test.write("two");
    assert!(test.program.chat.is_going(0, "direct:ann"));
    test.say("send", error("timeout", "x"));
    test.change(|world| world.send_waits = false);
    let number = test.program.chat.windows[&0].trays["direct:ann"].files[0].number;
    test.press(&format!("take-out-{number}"));
    assert_eq!(test.draft(0), "one\ntwo");
    test.does(0, sends("one\ntwo"));
    assert!(!test.program.chat.is_going(0, "direct:ann"));
    let sent = test.calls("send");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["text"], "one\ntwo");
    assert_eq!(sent[1]["files"], json!([]));
    assert_eq!(test.draft(0), "");
}

#[test]
fn taking_out_a_ready_photo_only_cancels_a_retry_that_sent_it() {
    for original in [false, true] {
        let mut test = Test::of(community());
        test.open_talk("direct:ann");
        test.press("window");
        test.say("friend_file", ok(json!({"id": "sun"})));
        let window = if original { 0 } else { 1 };
        test.does(window, chosen(vec![file("g", "sun.png", 5)]));
        test.say("send", error("timeout", "x"));
        test.write("one");
        test.does(1, typed("more"));
        test.does(1, Happening::WindowClosed);
        assert_eq!(test.draft(0), "more\none");
        let number = test.program.chat.windows[&0].trays["direct:ann"].files[0].number;
        test.press(&format!("take-out-{number}"));
        let chat = &test.program.chat;
        assert_eq!(chat.retry_notice(&chat.windows[&0]).is_some(), !original);
        test.does(0, sends("more\none"));
        let sent = test.calls("send");
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1]["files"], json!([]));
        if original {
            assert_ne!(sent[1]["request"], sent[0]["request"]);
            assert_eq!(sent[1]["text"], "more\none");
        } else {
            assert_eq!(sent[1], sent[0]);
            assert_eq!(test.draft(0), "more");
        }
    }
}

/// The photo of a window that closes comes beside the words here. The person did
/// not change the uncertain message, so it goes first and the photo stays.
#[test]
fn a_photo_from_a_closed_window_changes_no_retry() {
    for (more, note, photo_state) in [
        ("", "note", "adding"),
        ("more", "note", "ready"),
        ("more", "", "ready"),
        ("more", "note", "refused"),
    ] {
        let mut test = Test::of(community());
        test.open_talk("direct:ann");
        test.press("window");
        before_reply(&mut test, sends("one"));
        let (first, original) = take_calls(&mut test, "send").pop().unwrap();
        if !note.is_empty() {
            before_reply(&mut test, typed(note));
        }
        let lost = Err(crate::facts::No::silent());
        test.program.chat.answered(first, lost);
        if !more.is_empty() {
            before_reply_in(&mut test, 1, typed(more));
        }
        let button = test.real(1, "attach");
        let photo = vec![file("g", "sun.png", 5)];
        before_reply_in(&mut test, 1, Happening::FilesChosen(button, photo));
        let (photo, _) = take_calls(&mut test, "friend_file").pop().unwrap();
        before_reply_in(&mut test, 1, Happening::WindowClosed);
        if photo_state == "ready" {
            test.program.chat.answered(photo, Ok(json!({"id": "sun"})));
        } else if photo_state == "refused" {
            let refused = Err(crate::facts::No::silent());
            test.program.chat.answered(photo, refused);
        }
        let merged = format!("{more}\none\n{note}");
        let merged = merged.trim();
        assert_eq!(test.program.chat.windows[&0].draft(), merged);
        before_reply(&mut test, sends(merged));
        let mut sent = take_calls(&mut test, "send");
        assert_eq!(sent.len(), 1);
        let (retry, params) = sent.pop().unwrap();
        assert_eq!(params, original);
        test.program.chat.answered(retry, Ok(json!({})));
        assert!(take_calls(&mut test, "send").is_empty());
        let window = &test.program.chat.windows[&0];
        assert_eq!(window.draft(), format!("{more}\n{note}").trim());
        let tray = window.trays.get("direct:ann");
        let files = tray.map_or(0, |tray| tray.files.len());
        assert_eq!(files, usize::from(photo_state != "refused"));
    }
}

/// Home has the words with the photo now. The same words later are a message of
/// their own, and not the uncertain one from before.
#[test]
fn the_name_of_a_lost_message_ends_with_the_next_that_arrives() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.say("send", error("timeout", "x"));
    test.write("one");
    let params = test.calls("send")[0].clone();
    test.say("friend_file", ok(json!({"id": "sun"})));
    test.does(0, chosen(vec![file("g", "sun.png", 5)]));
    test.change(|world| world.send_waits = true);
    test.does(0, sends("one"));
    let sent = test.calls("send")[1].clone();
    assert_eq!(sent["files"], json!(["sun"]));
    assert_ne!(sent["request"], params["request"]);
    // Home can still restore the original while the replacement waits.
    let saved = test.world().unsent["direct:ann"].1.clone();
    assert_eq!(saved.as_deref(), params["request"].as_str());
    test.change(|world| world.send_waits = false);
    assert_eq!(test.draft(0), "");
    test.write("one");
    let later = test.calls("send")[2].clone();
    assert_eq!(later["files"], json!([]));
    assert_ne!(later["request"], params["request"]);
    assert_ne!(later["request"], sent["request"]);
}

#[test]
fn a_retry_during_another_send_explains_when_to_try_again() {
    let (mut test, original) = two_windows_with_a_lost_answer(typed("note"));
    before_reply_in(&mut test, 1, sends("today"));
    let (other, _) = take_calls(&mut test, "send").pop().unwrap();
    before_reply(&mut test, sends("one\nnote"));
    assert!(take_calls(&mut test, "send").is_empty());
    assert_eq!(
        test.program.chat.windows[&0].said,
        "Wait for the other message to finish sending, then try again."
    );
    test.program.chat.answered(other, Ok(json!({})));
    before_reply(&mut test, sends("one\nnote"));
    let (retry, params) = take_calls(&mut test, "send").pop().unwrap();
    assert_eq!(params, original);
    test.program.chat.answered(retry, Ok(json!({})));
    assert_eq!(test.program.chat.windows[&0].draft(), "note");
}

#[test]
fn closing_a_window_keeps_the_caption_separate_from_the_next_draft() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.press("window");
    let button = test.real(1, "attach");
    let mut hear = |what| {
        test.program.chat.hear(words::Event {
            window: 1,
            press: Some(9),
            what: on_screen(&test.program.chat, 1, what),
        });
    };
    hear(Happening::FilesChosen(
        button,
        vec![file("g", "sun.png", 5)],
    ));
    hear(sends("today"));
    hear(typed("tomorrow"));
    hear(Happening::WindowClosed);
    let (photo, _) = take_calls(&mut test, "friend_file").pop().unwrap();
    test.program.chat.answered(photo, Ok(json!({"id": "sun"})));
    let sent = take_calls(&mut test, "send");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["text"], "today");
    assert_eq!(sent[0].1["files"], json!(["sun"]));
    test.program.chat.answered(sent[0].0.clone(), Ok(json!({})));
    assert_eq!(test.program.chat.windows[&0].draft(), "tomorrow");
}

/// Two people can have the same name, so nothing on the screen but the names of
/// its elements says for whom a form is. Home refuses words and presses for a
/// form that is gone, and so does Chat.
#[test]
fn words_for_one_person_never_go_to_another_one_of_the_same_name() {
    let mut world = community();
    world.chats[2]["name"] = world.chats[1]["name"].clone();
    let mut test = Test::of(world);
    let form = |test: &Test| {
        let world = test.world();
        let text = world.open[&0].iter().find(|element| element.id == "text");
        text.unwrap().parent.clone().unwrap()
    };
    test.open_talk("direct:ann");
    let first = form(&test);
    test.open_talk("direct:ben");
    assert_ne!(form(&test), first);
    let Happening::FormSent(_, values) = sends("only for the first") else {
        unreachable!()
    };
    test.does(0, Happening::FormSent(first, values));
    assert!(test.calls("send").is_empty());
    assert_eq!(test.draft(0), "");
}

#[test]
fn a_waiting_photo_answers_only_the_message_chosen_at_send() {
    let mut world = community();
    world
        .messages
        .get_mut("direct:ben")
        .unwrap()
        .push(text(false, "B", 4));
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    test.row("messages", "m3", "answer");
    let button = test.real(0, "attach");
    let list = test.real(0, "messages");
    let files = Happening::FilesChosen(button, vec![file("g", "sun.png", 5)]);
    before_reply(&mut test, files);
    let (photo, _) = take_calls(&mut test, "friend_file").pop().unwrap();
    before_reply(&mut test, sends("yes"));
    let second = Happening::RowPressed(list, "m4".into(), "answer".into());
    before_reply(&mut test, second);
    test.program.chat.answered(photo, Ok(json!({"id": "sun"})));
    let sent = take_calls(&mut test, "send");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["answers"], "m3");
    test.program.chat.answered(sent[0].0.clone(), Ok(json!({})));
    let tray = &test.program.chat.windows[&0].trays["direct:ben"];
    assert_eq!(tray.answers.as_ref().unwrap().message, "m4");
}

#[test]
fn friends_a_later_file_needs_its_own_send() {
    let mut test = Test::of(community());
    let photo = waiting_photo(&mut test, "today");
    let button = test.real(0, "attach");
    before_reply(
        &mut test,
        Happening::FilesChosen(button, vec![file("g2", "plan.txt", 8)]),
    );
    let later = take_calls(&mut test, "friend_file");
    test.program.chat.answered(photo, Ok(json!({"id": "sun"})));
    for (file, _) in later {
        test.program.chat.answered(file, Ok(json!({"id": "plan"})));
    }
    let sent = take_calls(&mut test, "send");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1["files"], json!(["sun"]));
    assert!(!test.program.chat.windows[&0].said.is_empty());
}

/// Home ends Chat with its first window, and a file that goes in parts with it.
/// The person reads that while it can still help them.
#[test]
fn a_file_on_its_way_asks_the_person_to_keep_chat_open() {
    let mut test = Test::of(community());
    let says = |test: &Test| {
        let screen = test.program.chat.screen(0);
        screen.iter().any(|element| {
            matches!(&element.body, Body::Text(text)
                if text.spans.iter().any(|span| span.text.contains("Keep Chat open")))
        })
    };
    let photo = waiting_photo(&mut test, "today");
    assert!(!says(&test));
    let from_device = crate::facts::read(error("not_in_library", "x").to_string().as_bytes());
    test.program.chat.answered(photo, from_device);
    assert!(says(&test));
    before_reply(&mut test, Happening::Left("bringing".into()));
    assert!(!says(&test), "it is stopped");
}

#[test]
fn friends_stopping_a_transfer_after_switching_chats_stops_the_original_file() {
    let mut test = Test::of(community());
    let photo = waiting_photo(&mut test, "today");
    let from_device = crate::facts::read(error("not_in_library", "x").to_string().as_bytes());
    test.program.chat.answered(photo, from_device);
    let (start, _) = take_calls(&mut test, "file_start").pop().unwrap();
    test.program.chat.open_talk(0, "direct:ben".into());
    before_reply(&mut test, Happening::Left("bringing".into()));
    test.program
        .chat
        .answered(start, Ok(json!({"upload":"u", "part": 5})));
    assert!(test.program.chat.bringing.is_none());
    assert!(!test.program.chat.is_going(0, "direct:ann"));
    test.program.chat.open_talk(0, "direct:ann".into());
    assert_eq!(test.program.chat.windows[&0].draft(), "today");
    assert!(take_calls(&mut test, "send").is_empty());
}

#[test]
fn friends_removing_the_last_photo_cancels_the_waiting_send() {
    let mut test = Test::of(community());
    let photo = waiting_photo(&mut test, "");
    let number = test.program.chat.windows[&0].trays["direct:ann"].files[0].number;
    before_reply(&mut test, Happening::Pressed(format!("take-out-{number}")));
    test.program.chat.answered(photo, Ok(json!({"id": "sun"})));
    assert!(take_calls(&mut test, "send").is_empty());
    assert!(!test.program.chat.is_going(0, "direct:ann"));
}

#[test]
fn friends_a_failed_photo_keeps_its_caption_beside_new_words() {
    let mut test = Test::of(community());
    let photo = waiting_photo(&mut test, "today");
    before_reply(&mut test, typed("tomorrow"));
    test.program
        .chat
        .answered(photo, Err(crate::facts::No::silent()));
    assert_eq!(test.program.chat.windows[&0].draft(), "today\ntomorrow");
    let saved = take_calls(&mut test, "keep_text");
    assert_eq!(saved.last().unwrap().1["text"], "today\ntomorrow");
}

#[test]
fn friends_an_earlier_failure_keeps_all_three_messages_in_order() {
    let mut test = Test::of(community());
    test.open_talk("direct:ben");
    before_reply(&mut test, sends("one"));
    let (first, stored) = take_calls(&mut test, "send").pop().unwrap();
    test.home.0.borrow_mut().answer("send", &stored);
    before_reply(&mut test, sends("two"));
    before_reply(&mut test, typed("three"));
    test.program
        .chat
        .answered(first, Err(crate::facts::No::silent()));
    assert_eq!(test.program.chat.windows[&0].draft(), "one\ntwo\nthree");
    assert!(take_calls(&mut test, "send").is_empty());

    before_reply(&mut test, sends("one\ntwo\nthree"));
    for words in ["one", "two"] {
        let mut sent = take_calls(&mut test, "send");
        assert_eq!(sent.len(), 1);
        let (what, params) = sent.pop().unwrap();
        assert_eq!(params["text"], words);
        if words == "one" {
            assert_eq!(params, stored);
        }
        test.home.0.borrow_mut().answer("send", &params);
        test.program.chat.answered(what, Ok(json!({})));
    }
    assert!(take_calls(&mut test, "send").is_empty());
    let world = test.world();
    let rows = &world.messages["direct:ben"];
    let sent: Vec<_> = rows.iter().skip(1).map(|row| row["text"].clone()).collect();
    assert_eq!(sent, [json!("one"), json!("two")]);
    assert_eq!(test.program.chat.windows[&0].draft(), "three");
}

#[test]
fn friends_a_retry_after_closing_the_second_window_still_arrives_once() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.press("window");
    test.say("send", error("timeout", "x"));
    test.does(1, sends("see you"));
    test.does(1, Happening::WindowClosed);
    assert_eq!(test.draft(0), "see you");
    test.write("see you");
    let sent = test.calls("send");
    assert_eq!(sent[0]["request"], sent[1]["request"]);
}

#[test]
fn friends_a_waiting_warning_follows_the_draft_into_the_open_chat_once() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.press("window");
    test.say("send", error("timeout", "x"));
    let sent = on_screen(&test.program.chat, 1, sends("hello"));
    test.change(|world| {
        world.event(1, sent);
        world.event(1, Happening::RowOpened("chats".into(), "direct:ben".into()));
    });
    assert!(said(&test, 1).is_empty());
    test.does(1, Happening::WindowClosed);
    assert_eq!(test.draft(0), "hello");
    assert!(said(&test, 0).contains("could not be confirmed"));
    test.write("hello");
    assert_eq!(test.draft(0), "");
    test.open_talk("direct:ben");
    test.open_talk("direct:ann");
    assert!(said(&test, 0).is_empty());
}

#[test]
fn friends_a_retry_keeps_its_request_when_the_window_closes_before_timeout() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.press("window");
    test.say("send", error("timeout", "x"));
    let sent = on_screen(&test.program.chat, 1, sends("see you"));
    test.change(|world| {
        world.event(1, sent);
        world.event(1, Happening::WindowClosed);
    });
    assert_eq!(test.draft(0), "see you");
    assert!(said(&test, 0).contains("could not be confirmed"));
    test.write("see you");
    let sent = test.calls("send");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["request"], sent[1]["request"]);
}

#[test]
fn friends_a_delivery_card_follows_the_receipt_while_open() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.write("see you");
    test.row("messages", "k0", "arrival");
    assert!(test.words(0).contains("Not there yet"));
    test.change(|world| {
        let message = &mut world.messages.get_mut("direct:ann").unwrap()[0];
        message["state"] = json!("arrived");
        message["arrived"] = json!(1_766_700_000);
    });
    assert_eq!(test.rows_of(0, "messages")[0].badges[0].label, "Arrived");
    assert!(test.words(0).contains("Ann’s Home has confirmed it."));
    assert!(!test.words(0).contains("Not there yet"));
}

#[test]
fn friends_the_delete_dialog_follows_the_receipt_while_open() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    test.write("see you");
    test.row("messages", "k0", "delete");
    assert!(test.words(0).contains("Your Home stops delivering it."));
    test.change(|world| {
        let message = &mut world.messages.get_mut("direct:ann").unwrap()[0];
        message["state"] = json!("arrived");
        message["arrived"] = json!(1_766_700_000);
    });
    assert!(test.words(0).contains("Ann keeps it."));
    assert!(!test.words(0).contains("Your Home stops delivering it."));
}

#[test]
fn friends_a_failure_waits_in_the_chat_that_sent_it() {
    let mut test = Test::of(community());
    test.open_talk("direct:ann");
    before_reply(&mut test, sends("today"));
    let (send, _) = take_calls(&mut test, "send").pop().unwrap();
    let chat = &mut test.program.chat;
    chat.open_talk(0, "direct:ben".into());
    chat.answered(send, Err(crate::facts::No::silent()));
    assert!(chat.windows[&0].said.is_empty());
    chat.open_talk(0, "direct:ann".into());
    assert_eq!(chat.windows[&0].draft(), "today");
    assert!(chat.windows[&0].said.contains("could not be confirmed"));
}

#[test]
fn friends_deleting_a_stopped_message_does_not_claim_the_friend_got_it() {
    let mut world = community();
    world.chats[2]["removed"] = json!(true);
    let mut row = text(true, "still there?", 4);
    row["state"] = json!("stopped");
    world.messages.get_mut("direct:ben").unwrap().push(row);
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    test.row("messages", "m4", "delete");
    assert!(!test.words(0).contains("Ben keeps it."));
    assert!(test.words(0).contains("nobody confirmed that it arrived"));
}

/// It goes out later, so nothing says that it does not.
#[test]
fn friends_a_message_that_home_holds_back_says_when_it_goes() {
    for (state, on_hold, why) in [
        ("held", false, "You blocked Ben"),
        ("pending", true, "Ben has a new key"),
    ] {
        let mut world = community();
        world.chats[2]["removed"] = json!(true);
        world.chats[2]["on_hold"] = json!(on_hold);
        let mut row = text(true, "never again", 4);
        row["state"] = json!(state);
        row["request"] = json!("r4");
        world.messages.get_mut("direct:ben").unwrap().push(row);
        let mut test = Test::of(world);
        test.open_talk("direct:ben");
        let row = test.row_of(0, "messages", "m4").unwrap();
        assert_eq!(row.badges.len(), 1, "{state}");
        assert_eq!(row.badges[0].label, "Not there yet");
        assert!(row.buttons.is_empty(), "{state}");
        test.row("messages", "m4", "arrival");
        let words = test.words(0);
        for part in [why, "holds it back. It goes out when you", "Delete it if"] {
            assert!(words.contains(part), "{part}: {words}");
        }
        assert!(!words.contains("no longer delivers"), "{words}");
        assert!(!words.contains("You need not do anything"), "{words}");
        // The same in German, with the name in it.
        test.change(|world| world.language = "de");
        let words = test.words(0);
        assert!(
            words.contains("hält dein Home die Nachricht zurück"),
            "{words}"
        );
        assert!(words.contains("Ben") && !words.contains("holds it back"));
        test.change(|world| world.language = "en");
        test.does(0, Happening::Left("message-state".into()));

        test.row("messages", "m4", "delete");
        let words = test.words(0);
        assert!(words.contains("Your Home stops delivering it."), "{words}");
        assert!(!words.contains("no longer delivers") && !words.contains("Ben keeps it."));
    }
}

#[test]
fn friends_removal_while_loading_a_file_stops_the_waiting_send() {
    let mut test = Test::of(community());
    let photo = waiting_photo(&mut test, "today");
    let open = &mut test.program.chat.news.as_mut().unwrap().open;
    open.get_mut("direct:ann")
        .unwrap()
        .as_mut()
        .unwrap()
        .removed = true;
    test.program.chat.answered(photo, Ok(json!({"id": "sun"})));
    assert!(take_calls(&mut test, "send").is_empty());
    let chat = &test.program.chat;
    assert!(!chat.is_going(0, "direct:ann"));
    assert_eq!(chat.windows[&0].draft(), "today");
    assert!(chat.windows[&0].said.contains("no longer connected"));
}

#[test]
fn friends_a_file_waiting_for_an_update_says_why_in_the_conversation() {
    let mut world = community();
    let mut row = text(true, "today", 5);
    row["state"] = json!("pending");
    row["home_delivers"] = json!(true);
    row["newer"] = json!(true);
    row["files"] = json!([{"attachment_id":"p1", "file_name":"plan.txt",
        "size_bytes":5, "mime_type":"text/plain", "is_image":false}]);
    world.messages.get_mut("direct:ben").unwrap().push(row);
    let mut test = Test::of(world);
    test.open_talk("direct:ben");
    let row = test.row_of(0, "messages", "m5").unwrap();
    assert!(row.cells[0]
        .iter()
        .any(|span| span.text.contains("Ben’s Home needs its next update")));
    assert!(!row.buttons.iter().any(|button| button.id == "retry"));
    test.change(|world| world.messages.get_mut("direct:ben").unwrap()[1]["newer"] = json!(false));
    assert!(!test.words(0).contains("needs its next update"));
}
