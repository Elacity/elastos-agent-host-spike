//! What Community tells Runtime about the rows that the person has seen.

use super::*;

/// The cursor and read flag for a Community poll. Runtime counts only the rows
/// in the answer to a marking poll as read, so such a poll asks from the last
/// row that one brought, and not from the last row that Chat holds.
pub(crate) fn community_poll_cursor(state: &AppState, since: u64, mark_read: bool) -> (u64, bool) {
    let from = match mark_read {
        true => since.min(state.community_read_through),
        false => since,
    };
    (from, mark_read)
}

/// Runtime answered a Community poll. A marking one counted the rows from
/// `since` to `latest_seq` as read, whatever other polls brought meanwhile.
pub(crate) fn community_poll_answered(
    state: &mut AppState,
    since: u64,
    mark_read: bool,
    latest_seq: u64,
) {
    if mark_read && since <= state.community_read_through {
        state.community_read_through = state.community_read_through.max(latest_seq);
    }
}

/// A new session can be another person's, and the rows that come with it are
/// not marked read by it.
pub(crate) fn apply_session_start(
    state: &mut AppState,
    guard: &PollRequestGuard,
    poll: RoomPollView,
) -> Option<bool> {
    let changed = apply_active_poll_if_current(state, guard, poll)?;
    state.community_read_through = 0;
    Some(changed)
}
