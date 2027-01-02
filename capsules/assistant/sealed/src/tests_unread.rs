//! A long text in the open editor when Home cannot read it, keep it or fill it.
//! The words stay where they are, Assistant says so, and it tries again.

use crate::home::*;
use crate::tests::{full, Room};

const READ: &str = "read text long-text";
const FILL: &str = "write text long-text";

/// Somebody wrote more in the editor than Assistant has read.
fn writes_on(more: &str) -> Room {
    let mut room = Room::of(full());
    room.write("question", "A start");
    room.press("write-long");
    room.edits(more);
    room
}

fn draft(room: &Room) -> &str {
    let draft = &room.home.document["sessions"][0]["chatComposerDraft"]["text"];
    draft.as_str().unwrap_or_default()
}

#[test]
fn a_text_that_home_cannot_read_stays_in_its_editor() {
    let mut room = writes_on("A start and the end");
    room.home.no(READ, Why::Unavailable, "Not now.");
    for more in ["A start and the last", "A start and the very end"] {
        room.leaves();
        assert!(room.has("long-text"), "the editor stays open");
        room.sees("It still stands here. Copy it, or press Leave anyway");
        assert_eq!(room.app.composer.text, "");
        // What was wrong is not said of what the person writes after it, and
        // that is not lost with the next press.
        room.edits(more);
        room.sees_not("It still stands here.");
    }
    room.home.refuse.clear();
    room.leaves();
    assert!(!room.has("long-text"));
    assert_eq!(room.app.composer.text, "A start and the very end");
    room.later(2_000);
    assert_eq!(draft(&room), "A start and the very end");
}

/// They were told, and press again: a Home that never reads the text holds
/// nobody in the editor.
#[test]
fn the_second_press_of_back_leads_out_with_what_was_kept() {
    let mut room = writes_on("A start and more");
    room.later(2_000);
    room.edits("A start and more and the end");
    room.home.no(READ, Why::Unavailable, "Not now.");
    room.leaves();
    assert!(room.has("long-text"));
    room.leaves();
    assert!(!room.has("long-text"));
    assert_eq!(room.app.composer.text, "A start and more");
    room.sees("could not read the last words of your text");
    // The next editor begins anew: its first press only says it.
    room.home.refuse.clear();
    room.press("write-long");
    room.edits("Something else");
    room.home.no(READ, Why::Unavailable, "Not now.");
    room.leaves();
    assert!(room.has("long-text"));
}

/// Two quick presses on "Back" are no yes to words that nobody has read yet:
/// the way out has another name by then, and Home and the library ask for which
/// one a press was made.
#[test]
fn a_press_from_before_the_warning_does_not_lead_out() {
    let mut room = writes_on("A start and more");
    room.home.no(READ, Why::Unavailable, "Not now.");
    let left = Happening::Left("asked".into());
    let mut meant = elastos_frame_rules::v3::Meant::default();
    let before = room.show();
    meant.renew(&[], &before, 1);
    let warned = room.leaves();
    meant.renew(&before, &warned, 2);
    assert!(room.has("long-text"));
    assert!(!meant.fits(&warned, &left, 1), "it was a press on Back");
    assert!(meant.fits(&warned, &left, 2), "this one has read it");
    // Whoever writes on has not agreed to lose that.
    room.edits("A start and more words");
    let writes = room.show();
    meant.renew(&warned, &writes, 3);
    assert!(!meant.fits(&writes, &left, 2));
}

#[test]
fn an_editor_that_is_gone_gives_what_was_kept_and_says_so() {
    let mut room = writes_on("A start and more");
    room.later(2_000);
    room.edits("A start and more and the end");
    room.home.no(READ, Why::NotFound, "Gone.");
    room.leaves();
    assert_eq!(room.app.composer.text, "A start and more");
    room.sees("could not read the last words of your text");
}

#[test]
fn words_that_home_could_not_read_are_not_called_saved_and_are_tried_again() {
    let mut room = writes_on("A start and more");
    room.home.no(READ, Why::Unavailable, "Not now.");
    room.later(2_000);
    room.sees("Your words stand here, but Home could not keep them yet. Not now.");
    assert_eq!(draft(&room), "A start", "the rest is kept");
    // It asks less and less often, and nobody has to write another letter.
    let before = room.home.called(READ);
    for _ in 0..60 {
        room.later(1_000);
    }
    let asked = room.home.called(READ) - before;
    assert!((3..=5).contains(&asked), "{asked}");
    room.home.refuse.clear();
    room.later(60_000);
    assert_eq!(draft(&room), "A start and more");
    room.sees_not("Home could not keep them yet");
    // The same for a save that Home refuses while the editor is open.
    room.home.no("put", Why::Unavailable, "The disk is full.");
    room.edits("A start and more words");
    room.later(2_000);
    room.sees("Home could not keep them yet. The disk is full.");
    room.home.refuse.clear();
    room.later(3_000);
    assert_eq!(draft(&room), "A start and more words");
    room.sees_not("Home could not keep them yet");
}

#[test]
fn a_changed_question_that_home_could_not_read_is_kept_later() {
    let mut room = Room::of(full());
    let row = room.app.open.as_ref().unwrap().serials[0];
    room.row("messages", &format!("m{row}"), "line-edit");
    room.edits("Which white is warm?");
    room.home.no_once(READ, Why::Timeout, "Slow.");
    room.later(2_000);
    assert!(room.home.document["sessions"][0].get("edits").is_none());
    room.sees("Home could not keep them yet");
    room.later(3_000);
    let edits = room.home.document["sessions"][0]["edits"].to_string();
    assert!(edits.contains("Which white is warm?"), "{edits}");
}

/// Nobody waits for an editor that is gone: Home is not asked again and again.
#[test]
fn an_editor_that_is_gone_is_not_read_for_ever() {
    let mut room = writes_on("A start and more");
    room.home.no(READ, Why::NotFound, "Gone.");
    room.later(2_000);
    room.sees("Your words stand here, but Home could not keep them yet. Gone.");
    let before = room.home.called(READ);
    for _ in 0..90 {
        room.later(1_000);
    }
    assert_eq!(room.home.called(READ), before);
    room.tell(Happening::WindowClosed);
    room.settle();
    assert_eq!(room.home.called(READ), before + 1, "no time went by");
}

/// Somebody wrote in the editor before the text was there, and Home gives
/// neither.
#[test]
fn words_in_an_editor_that_home_neither_fills_nor_reads_are_not_lost_in_silence() {
    let mut room = Room::of(full());
    room.write("question", "All that I wrote");
    room.home.no_once(FILL, Why::Conflict, "It changed.");
    room.home.no_once(READ, Why::Unavailable, "Not now.");
    room.press("write-long");
    assert_eq!(room.app.composer.text, "All that I wrote");
    room.sees("could not read the last words of your text");
}

#[test]
fn a_window_that_closes_asks_home_again_for_the_last_words() {
    for call in [READ, "put"] {
        let mut room = writes_on("A start and the end");
        room.home.no_once(call, Why::Unavailable, "Not now.");
        room.tell(Happening::WindowClosed);
        room.settle();
        assert_eq!(draft(&room), "A start and the end", "{call}");
        assert_eq!(room.home.called("put"), 2, "{call}: no time went by");
    }
    // A Home that keeps nothing does not hold the window for ever.
    let mut room = writes_on("A start and the end");
    room.home.no("put", Why::Unavailable, "Not now.");
    let before = room.home.called("put");
    room.tell(Happening::WindowClosed);
    room.settle();
    assert_eq!(room.home.called("put") - before, 4);
    // Home waits 20 seconds, and a slow one uses them up with fewer tries.
    let mut room = writes_on("A start and the end");
    room.home.no("put", Why::Unavailable, "Not now.");
    (room.home.slow, room.home.now) = (3_000, 1_000_000);
    let before = room.home.called("put");
    room.tell(Happening::WindowClosed);
    room.settle();
    assert_eq!(room.home.called("put") - before, 2);
    assert!(room.home.now < 1_020_000, "{}", room.home.now);
}

#[test]
fn an_editor_that_home_does_not_fill_gives_the_words_back() {
    let mut room = Room::of(full());
    room.write("question", "All that I wrote");
    room.home.no_once(FILL, Why::Unavailable, "Not now.");
    room.press("write-long");
    assert!(!room.has("long-text"));
    room.sees("Not now.");
    assert_eq!(room.app.composer.text, "All that I wrote");
    room.later(2_000);
    assert_eq!(draft(&room), "All that I wrote");
    // Somebody wrote in the editor before the words were there.
    let editor = (1, "and more".to_string());
    room.home.editors.insert("long-text".into(), editor);
    room.home.no_once(FILL, Why::Conflict, "It changed.");
    room.press("write-long");
    assert_eq!(room.app.composer.text, "All that I wrote\n\nand more");
}
