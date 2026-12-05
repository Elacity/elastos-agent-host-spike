//! Home-side types for worker frames, grants, and calls.
//!
//! Capability handlers and the local bridge call the grant book. Worker pipe
//! startup, codec dispatch, call dispatch, and resident-frame delivery still
//! need production integration. Slice 3 owns that integration and its journey
//! proof; these types alone establish neither worker isolation nor UI delivery.

mod calls;
// Both crates compile this shared source module; neither depends on the other.
pub mod codec;
mod grants;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub use calls::{
    arm_park_panic, arm_pause, pause_arrived, release_pause, take_park_panic, wait_park_pause,
    ParkPause,
};
pub use calls::{
    call_is_cancelled, cancel_call, clear_home, end_activation, park_activation, park_cancelled,
    park_ended, park_stopped, remove_activation as remove_call_activation, request_stop,
    start_call, RunningCall,
};
pub use codec::{
    decode_body, decode_with, legal_activation, CodecError, FrameDecoder, Message, Op, Phase,
    PhaseGuard, PipeBudget, Session, ACTIVATION_QUEUE, CODE_CAP, CONTROL_RESERVE, HOME_QUEUE,
    MAX_CALLS, MAX_CHUNK_FRAME, MAX_ENCODED_FRAME, REPLY_CAP,
};
pub use grants::{
    authority, session_holds_token, worker_capability_line, CompleteGrant, EventOutcome, GrantDeny,
    HiddenGrant, HomeGrants, WorkerPosture,
};

#[cfg(test)]
pub(crate) use grants::test_authority_guard;
