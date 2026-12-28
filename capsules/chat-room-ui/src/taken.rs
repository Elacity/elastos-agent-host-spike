//! A direct message that Home has taken, until Home's own list shows it.

use super::*;

impl App {
    /// Shows the message where the person wrote it, then looks for Home's own
    /// record of it. The person may have opened the conversation once more
    /// meanwhile.
    pub(super) async fn show_taken_message(
        &self,
        request_id: &str,
        conversation_id: &str,
        text: &str,
        status: direct::DirectSendStatus,
    ) {
        let now = (js_sys::Date::now() / 1000.0) as u64;
        let guard = {
            let mut state = self.state.borrow_mut();
            let place = &mut state.direct;
            if !direct::add_taken_message(place, request_id, conversation_id, text, status, now) {
                return;
            }
            state.force_message_follow = true;
            current_selection_guard(&state)
        };
        let _ = self.render();
        let _ = self.refresh_direct_messages_for_guard(&guard).await;
    }
}
