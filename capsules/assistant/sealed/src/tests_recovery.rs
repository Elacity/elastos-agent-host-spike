use crate::app::Step;
use crate::home::{Ending, Happening, Refused, Why};
use crate::tests::{a_chat, a_model, full, Room};
use serde_json::{json, Value};

#[test]
fn the_active_chat_keeps_the_old_workspace_draft_through_a_save() {
    let draft = json!({"text": "Check these words", "parts": [
        {"kind": "file", "title": "notes.txt", "name": "notes.txt", "text": "One\nTwo",
         "id": "part-1", "semanticRole": "reference_material", "authority": "untrusted_content"}
    ]});
    let mut room = Room::of(json!({
        "v": 1, "activeSessionId": "b", "composerDraft": draft,
        "sessions": [a_chat("a", "A", &[]), a_chat("b", "B", &[])]
    }));
    assert_eq!(room.app.draft(), draft);
    let saved = room.kept();
    assert_eq!(saved[1]["chatComposerDraft"], draft);
    assert!(saved[0].get("chatComposerDraft").is_none());
    assert_eq!(room.again().app.draft(), draft);
}

#[test]
fn a_workspace_draft_can_precede_the_first_conversation() {
    let draft = json!({"text": "First words", "parts": []});
    let mut room = Room::of(json!({"v": 1, "sessions": [], "composerDraft": draft}));
    assert_eq!(room.app.draft(), draft);
    assert_eq!(room.kept()[0]["chatComposerDraft"], draft);
    assert_eq!(room.again().app.draft(), draft);
}

#[test]
fn a_null_chat_draft_leaves_the_workspace_draft_in_place() {
    let mut chat = a_chat("a", "A", &[]);
    chat["chatComposerDraft"] = json!(null);
    let draft = json!({"text": "Still writing", "parts": []});
    let mut room = Room::of(json!({
        "v": 1, "activeSessionId": "a", "sessions": [chat], "composerDraft": draft
    }));
    assert_eq!(room.app.draft(), draft);
    assert_eq!(room.kept()[0]["chatComposerDraft"], draft);
    assert_eq!(room.again().app.draft(), draft);
}

#[test]
fn an_explicit_empty_chat_draft_wins_over_old_workspace_words() {
    let mut chat = a_chat("a", "A", &[]);
    chat["chatComposerDraft"] = json!({"text": "", "parts": []});
    let room = Room::of(json!({
        "v": 1, "activeSessionId": "a", "sessions": [chat],
        "composerDraft": {"text": "Already sent", "parts": []}
    }));
    assert_eq!(room.app.draft(), json!({"text": "", "parts": []}));
}

#[test]
fn a_refused_save_keeps_the_question_here_until_a_saved_retry() {
    let mut room = Room::new();
    room.home.no("put", Why::Unavailable, "The disk is full.");
    room.send("Keep this");
    room.later(4_000);
    assert_eq!(room.home.called("assistant begin"), 0);
    assert_eq!(room.home.called("task follow"), 0);
    room.home.refuse.clear();
    room.press("save-now");
    let messages = &room.home.document["sessions"][0]["messages"];
    assert_eq!(messages[0]["text"], "Keep this");
    assert!(room.home.begun.is_empty());
    room.press("ask-again");
    assert_eq!(room.home.begun.len(), 1);
    room.answers("Kept");
    assert_eq!(room.again().lines(), ["Keep this", "Kept"]);
}

#[test]
fn a_save_retry_keeps_the_warning_until_home_accepts_the_save() {
    let mut room = Room::new();
    room.home.no("put", Why::Unavailable, "The disk is full.");
    room.send("Keep this");
    assert!(room.has("save-now"));
    let attempts = room.home.called("put");
    // One step runs with the press. Keep the save queued until the next beat.
    room.app.later(Step::Models);
    room.tell(Happening::Pressed("save-now".into()));
    assert_eq!(room.home.called("put"), attempts);
    assert!(room.has("save-now"));
    room.settle();
    assert_eq!(room.home.called("put"), attempts + 1);
    assert!(room.has("save-now"));
    assert!(room.home.begun.is_empty());
    room.home.refuse.clear();
    room.press("save-now");
    assert!(!room.has("save-now"));
}

#[test]
fn a_second_follower_cannot_repeat_a_saved_answer() {
    let mut first = Room::new();
    first.send("Which finish?");
    let mut second = Room::of(first.home.document.clone());
    assert_eq!(second.home.called("task follow"), 1);
    first.answers("Satin");
    second.elsewhere(|document| *document = first.home.document.clone());
    second.answers("Satin");
    let left = second.home.places.is_empty();
    assert!(left, "the late end gives its place back");
    let mut reopened = second.again();
    assert_eq!(reopened.lines(), ["Which finish?", "Satin"]);
    let saved = reopened.kept();
    assert_eq!(saved.len(), 1);
    let messages = &saved[0]["messages"];
    assert_eq!(messages.as_array().unwrap().len(), 2);
    assert_eq!(messages[1]["parentId"], messages[0]["id"]);
    let original = &first.home.document["sessions"][0]["messages"][1];
    assert_eq!(messages[1]["id"], original["id"]);
}

#[test]
fn a_long_talk_never_runs_out_of_places() {
    let mut room = Room::new();
    for number in 1..=20 {
        room.send(&format!("Question {number}"));
        room.answers(&format!("Answer {number}"));
        assert_eq!(room.lines().len(), 2 * number);
        assert!(room.home.places.is_empty(), "after answer {number}");
    }
}

/// Nobody waits for the rest once the conversation is gone, and a look at it
/// can fail. Home gets the place back all the same.
#[test]
fn an_answer_whose_rest_nobody_reads_gives_its_place_back() {
    for deleted in [true, false] {
        for ending in [
            Ending::Failed(Refused::conflict("stopped")),
            Ending::Done(10),
        ] {
            let mut room = Room::new();
            room.send("One");
            let task = room.hears("half");
            let bytes = room.home.bytes.get_mut(&task).unwrap();
            bytes.extend_from_slice(b" of it");
            if deleted {
                let chat = room.keys("chats")[0].clone();
                room.row("chats", &chat, "chat-delete");
                room.confirms();
                assert!(room.app.lives.is_empty());
            } else {
                room.home.no_once("read task", Why::Unavailable, "Not now.");
            }
            room.ends(ending);
            assert!(room.home.places.is_empty(), "deleted: {deleted}");
        }
    }
}

#[test]
fn a_second_follower_cannot_repeat_words_saved_before_the_run_ended() {
    for (refused, state) in [
        (Refused::conflict("stopped"), "stopped"),
        (Refused::new(Why::Unavailable, "failed"), "failed"),
        (Refused::new(Why::NotFound, "gone"), "interrupted"),
    ] {
        let mut first = Room::new();
        first.send("Which finish?");
        let mut second = Room::of(first.home.document.clone());
        first.hears("Sat");
        second.hears("Sat");
        first.ends(Ending::Failed(refused));
        let saved = &first.home.document["sessions"][0]["messages"][1];
        assert_eq!(saved["turn"]["state"], state);
        second.elsewhere(|document| *document = first.home.document.clone());
        second.ends(Ending::Failed(Refused::conflict("stopped")));
        let mut reopened = second.again();
        assert_eq!(reopened.lines(), ["Which finish?", "Sat"], "{state}");
        assert_eq!(&reopened.kept()[0]["messages"][1], saved);
    }
}

#[test]
fn only_the_recovered_question_resumes_its_run() {
    let mut room = Room::of(full());
    room.home.document["sessions"][0]["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "o", "role": "user", "text": "elsewhere"}));
    room.home.revision += 1;
    room.send("here");
    let run = room.home.task_of[&1].clone();
    let mut again = room.again();
    assert_eq!(again.home.called("task follow"), 2);
    assert_eq!(again.home.task_of[&2], run);
    again.answers("yes");
    assert_eq!(again.home.begun.len(), 1);
    assert_eq!(again.lines(), ["Which white?", "RAL 9010", "here", "yes"]);
    assert_eq!(again.kept()[0]["messages"][2]["text"], "elsewhere");
}

#[test]
fn an_unresolved_question_stays_with_its_answer() {
    let mut room = Room::new();
    for (question, answer) in [("One", "1"), ("Two", "2")] {
        room.send(question);
        room.answers(answer);
    }
    room.send("Three");
    room.ends(Ending::Failed(Refused::new(Why::Timeout, "unknown")));
    let key = room.keys("messages")[4].clone();
    room.row("messages", &key, "line-delete");
    room.confirms();
    room.sees(crate::turn::OPEN_TURN);
    assert_eq!(room.lines(), ["One", "1", "Two", "2", "Three"]);
    room.press("turn-look");
    room.answers("3");
    let saved = room.kept();
    let messages = &saved[0]["messages"];
    assert_eq!(messages[5]["parentId"], messages[4]["id"]);
    assert_eq!(room.home.begun.len(), 3);
}

#[test]
fn a_retry_after_a_refused_deletion_asks_the_same_question() {
    let mut room = Room::new();
    room.send("Earlier");
    room.answers("Done");
    room.send("Later");
    room.ends(Ending::Failed(Refused::new(Why::Timeout, "unknown")));
    let key = room.keys("messages")[2].clone();
    room.row("messages", &key, "line-delete");
    room.confirms();
    room.press("ask-again");
    let messages = room.home.begun[2]["messages"].as_array().unwrap();
    assert_eq!(messages.last().unwrap()["text"], "Later");
}

#[test]
fn a_failed_refresh_keeps_the_choice_but_cannot_offer_the_old_model() {
    let mut room = Room::new();
    room.app.choose_model("model:q");
    room.home.models = json!([]);
    room.home
        .no_once("assistant models", Why::Unavailable, "Try again.");
    room.press("go-settings");
    room.sees("Try again.");
    assert!(!room.has("model-facts"));
    assert!(room.app.models.get("model:q").is_none());
    let choice = room.app.choice();
    assert_eq!(choice.selected_model_cid.as_deref(), Some("bafyq"));
    room.home.models = a_model();
    room.press("look-again");
    room.sees("Qwen");
    assert!(room.has("model-facts"));
}

/// Two windows follow one answer, and each gave the conversation another name.
/// The copy that keeps the second name does not get the answer as well.
#[test]
fn a_shared_answer_stands_in_one_conversation_only() {
    let mut first = Room::new();
    first.send("Which finish?");
    let mut second = Room::of(first.home.document.clone());
    let name = |room: &mut Room, title: &str| {
        let id = room.app.open_id().to_string();
        let title = json!(title);
        room.app.change_chat(&id, |fields| {
            fields.insert("title".into(), title);
        });
    };
    name(&mut first, "Paint");
    first.answers("Satin");
    first.later(4_000);
    second.hears("Sat");
    name(&mut second, "Colours");
    // The other window has saved, and this one meets that with its own save.
    second.home.document = first.home.document.clone();
    second.home.revision += 1;
    second.later(4_000);
    assert_eq!(
        second.home.document["sessions"].as_array().unwrap().len(),
        2
    );
    second.answers("in");
    second.later(4_000);
    let saved = second.kept();
    let with = |chat: &&Value| chat["messages"].to_string().contains("Satin");
    assert_eq!(saved.iter().filter(with).count(), 1);
}
