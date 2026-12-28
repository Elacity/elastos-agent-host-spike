//! What is written in Chat and not sent: one text for each conversation, and the
//! one in the composer. A text stays with its conversation, and Home keeps it
//! for the time after this window (chat-view.js).

use super::*;

/// Gives the composer's new content a revision no earlier content had.
pub(super) fn note_composer_edit(state: &mut AppState) {
    state.composer_edits += 1;
    state.composer_revision = state.composer_edits;
}

/// Keeps unsent text with its conversation. When the selection has moved, the
/// composer's text is saved under the conversation it belonged to, and the
/// draft of the newly selected conversation is returned for the composer.
pub(super) fn switch_composer_draft(state: &mut AppState, composer: &str) -> Option<String> {
    let selected = state.direct.selected_conversation_id.clone();
    if state.composer_conversation == selected {
        return None;
    }
    let leaving = std::mem::replace(&mut state.composer_conversation, selected.clone());
    if composer.trim().is_empty() {
        state.drafts.remove(&leaving);
    } else {
        state
            .drafts
            .insert(leaving, (composer.to_string(), state.composer_revision));
    }
    match state.drafts.remove(&selected) {
        Some((draft, revision)) => {
            state.composer_revision = revision;
            Some(draft)
        }
        None => {
            note_composer_edit(state);
            Some(String::new())
        }
    }
}

/// Text that is written and not sent, with its conversation; `None` is
/// Community.
pub(super) type Drafts = Vec<(Option<String>, String)>;

pub(super) fn unsent_drafts(state: &AppState, composer: &str) -> Drafts {
    let saved = state.drafts.iter();
    let mut drafts: Drafts = saved
        .map(|(conversation, (text, _))| (conversation.clone(), text.clone()))
        .collect();
    if !composer.trim().is_empty() {
        drafts.push((state.composer_conversation.clone(), composer.to_string()));
    }
    drafts
}

/// Puts what earlier windows left back where it was written. Nothing that is
/// written here already goes away for it. Returns the composer's new text.
pub(super) fn take_left_drafts(
    state: &mut AppState,
    composer: &str,
    left: Drafts,
) -> Option<String> {
    let both = |left: String, here: &str| match here.trim() {
        "" => left,
        _ if left == here => left,
        _ => format!("{left}\n{here}"),
    };
    let mut text = composer.to_string();
    for (conversation, draft) in left {
        if conversation == state.composer_conversation {
            text = both(draft, &text);
            continue;
        }
        state.composer_edits += 1;
        let revision = state.composer_edits;
        let (saved, at) = state.drafts.entry(conversation).or_default();
        *saved = both(draft, saved);
        *at = revision;
    }
    (text != composer).then(|| {
        note_composer_edit(state);
        text
    })
}

/// After a send is accepted, the composer is cleared only while it still
/// shows that conversation at the revision that was sent; newer typing, even
/// the same words, stays, and a second response for the same send finds the
/// cleared revision gone. A saved draft still at the sent revision is
/// dropped, so the message does not come back after A -> B -> A.
pub(super) fn settle_sent_draft(
    state: &mut AppState,
    sent_conversation: &Option<String>,
    sent_revision: u64,
) -> bool {
    if state.composer_conversation == *sent_conversation {
        if state.composer_revision != sent_revision {
            return false;
        }
        note_composer_edit(state);
        return true;
    }
    if state
        .drafts
        .get(sent_conversation)
        .is_some_and(|(_, revision)| *revision == sent_revision)
    {
        state.drafts.remove(sent_conversation);
    }
    false
}
