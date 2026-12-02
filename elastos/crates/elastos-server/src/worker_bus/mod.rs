//! Bus behavior that stays in Home: frames, grants, and the call table.

mod calls;
mod codec;
mod grants;

#[cfg(test)]
mod tests;

pub use calls::{
    arm_park_panic, arm_pause, call_is_cancelled, cancel_call, clear_home, end_activation,
    park_activation, park_cancelled, park_ended, park_stopped, pause_arrived, release_pause,
    request_stop, start_call, take_park_panic, wait_park_pause, ParkPause, RunningCall,
};
pub use codec::{
    decode_body, decode_with, legal_activation, CodecError, FrameDecoder, Message, Op, PipeBudget,
    Session, ACTIVATION_QUEUE, CODE_CAP, CONTROL_RESERVE, HOME_QUEUE, MAX_CALLS, MAX_CHUNK_FRAME,
    MAX_ENCODED_FRAME, REPLY_CAP,
};
pub use grants::{
    authority, session_holds_token, worker_capability_line, CompleteGrant, EventOutcome, GrantDeny,
    HiddenGrant, HomeGrants,
};
