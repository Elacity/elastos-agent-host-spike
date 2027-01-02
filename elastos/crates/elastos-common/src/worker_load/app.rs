//! Bus traffic of one running app, on the same pipe as its lifecycle records.
//!
//! A lifecycle record is JSON, so its first byte is `{`. An app frame starts
//! with [`MORE`] or [`LAST`] instead, and the rest is a part of one message.
//! Each side sends one message at a time, and a lifecycle record may stand
//! between two parts. Home decides every call. The worker holds no authority.
use super::{check_length, WireError, MAX_FRAME_BODY};
use crate::command_set::{Command, CommandError, MediaCall, Outcome, Service};
use serde::{Deserialize, Serialize};

/// The engine crate derives on its own types with this crate's serde.
pub use serde;

const MORE: u8 = 0;
const LAST: u8 = 1;
/// The largest body is one 16 MiB read, which is 22 MiB in the base64 of a Bus
/// v1 answer. The rest is room for its JSON part.
pub const MAX_MESSAGE: usize = 24 * 1024 * 1024;
/// The JSON part of a message. Bytes travel beside it, not inside it.
pub const MAX_JSON: usize = 1024 * 1024;
/// The longest reason an app may give for its own end.
pub const MAX_WORDS: usize = 2048;
/// Calls one app may have open. A guest holds at most 32 grants.
pub const MAX_CALLS: usize = 32;

/// Who this app runs for, sent once before the guest is compiled.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    pub principal: Option<String>,
    pub capsule: String,
    pub session: String,
    pub device: Option<String>,
    pub cid: Option<String>,
    /// The public identity of an agent, whose program this is. A person's is
    /// never here: it comes with their permission, see [`Answer::Granted`].
    pub agent_did: Option<String>,
    pub sealed: bool,
    /// Only for an app whose signed manifest names a paid item, which may ask
    /// for a proof: its person, or an empty name that no proof fits.
    pub holder: Option<String>,
    /// The interface packages this app names. An app of ElastOS 2.0.2 names
    /// none. Home has checked the app's imports against them.
    pub pins: Vec<String>,
    /// The app holds its rights as handles: see [`crate::Form`].
    pub handles: bool,
    /// Whose signature Home accepted for this app's parts. The worker checks
    /// the parts it got against that signature once more.
    pub creators: Vec<String>,
    /// What this app may hold. Zero means one app's full share.
    #[serde(default)]
    pub may: u64,
}

/// What a compiling worker is given: the app's own bytes, then its parts.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    /// The name and size of each part, in the order of their bytes.
    pub parts: Vec<(String, usize)>,
}

/// What a compiling worker answers. The app's program is followed by the
/// program of each part that has one, and then, for an app with parts, by the
/// source it was made from.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub made: super::MadeFor,
    /// The size of the app's own program.
    pub size: usize,
    /// Each part's name with the size of its program, or why it has none.
    pub parts: Vec<(String, Result<usize, String>)>,
    /// The programs do not fit into [`MAX_MESSAGE`], so none follows.
    pub too_large: bool,
}

/// What Home sends a program that answers questions. The bytes stand beside it.
/// Home asks the next question after the answer to this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ToAnswerer {
    Asked {
        number: u64,
    },
    /// What the program wanted for the question with this number.
    Given {
        number: u64,
    },
}

/// What such a program sends about the question with this number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FromAnswerer {
    /// The bytes are the answer.
    Said { number: u64 },
    /// It came to no answer. The bytes say why, in the worker's words.
    Broke { number: u64 },
    /// It wants something from Home first. Only a part may.
    Wants { number: u64 },
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Ask<Block> {
    /// Bus v1: the bytes are one bridge request line.
    Line {},
    Request {
        resource: String,
        actions: Vec<String>,
        reason: String,
    },
    /// Whether an Invoke of this resource with this grant would be let in. The
    /// worker asks before it waits for the app's body. The Invoke itself is
    /// checked again.
    MayInvoke {
        resource: String,
        grant: Option<String>,
    },
    /// The bytes are the streamed body, or the params when there was none.
    Invoke {
        resource: String,
        operation: String,
        grant: Option<String>,
        streamed: bool,
    },
    Present {
        blocks: Vec<Block>,
    },
    /// The scene of Home's desktop view. The bytes are the scene.
    ShowDesk {},
    /// A message to a person. The bytes are its text. Home names it.
    SendMessage {
        to: String,
        attachments: Vec<String>,
    },
    /// The next event of this person's messages. `finished` is the loan of the
    /// last event that reached the app. One wait at a time.
    NextMessage {
        finished: Option<u64>,
    },
    /// The same and more in the agreed form of the interfaces, where an app
    /// names a person by a handle and lends the right of each call.
    Messaging {
        call: Messaging,
    },
    /// A signed proof that this app's person holds its paid item. The app names
    /// only its challenge.
    AccessProof {
        nonce: Vec<u8>,
    },
    /// One call of the larger screen, as `elastos-frame-rules` writes it. Its
    /// long bytes travel beside it.
    Screen {
        call: serde_json::Value,
    },
    /// A command of `elastos:commands`, with the grant that the app names.
    /// `events` belongs to no one service.
    Command {
        service: Option<Service>,
        capability: String,
        command: Command,
    },
    /// A frame, or a wait for one.
    Media {
        capability: String,
        call: MediaCall,
    },
}

/// One call about people and messages. `permission` is the name of a right in
/// Home's book of this run. A person is named by the conversation that this app
/// has with them. Home looks at both again.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Messaging {
    /// The bytes are the app's reason.
    Choose {},
    Again {
        conversation: String,
    },
    /// The bytes are the text.
    Send {
        conversation: String,
        permission: String,
        attachments: Vec<String>,
    },
    /// As [`Ask::NextMessage`].
    NextEvent {
        permission: String,
        finished: Option<u64>,
    },
    LookUp {
        permission: String,
        message: String,
    },
    Shown {
        permission: String,
        message: String,
    },
}

impl<Block> Ask<Block> {
    /// Whether this is the app's one wait for a message.
    pub fn waits_for_a_message(&self) -> bool {
        let next = |call: &Messaging| matches!(call, Messaging::NextEvent { .. });
        match self {
            Self::NextMessage { .. } => true,
            Self::Messaging { call } => next(call),
            _ => false,
        }
    }

    /// Whether this is a question to the person. An app that stops waiting for
    /// it takes it back.
    pub fn asks_a_person(&self) -> bool {
        match self {
            Self::Request { .. } => true,
            Self::Messaging { call } => matches!(call, Messaging::Choose {}),
            _ => false,
        }
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FromWorker<Block> {
    Ask {
        id: u64,
        ask: Ask<Block>,
    },
    /// The app no longer waits for this call, for a message or for a person.
    /// Its answer still comes, and nobody reads it.
    GaveUp {
        id: u64,
    },
    /// The guest took one launch selector from its events.
    SelectorRead {},
    /// The app ended with an error, in its own words. Sent once, just before
    /// the worker's own record of the end.
    EndedSaying {
        why: String,
    },
    /// The app stands still, as [`FromHome::Rest`] asked, and holds this many
    /// bytes of memory.
    Rested {
        holds: u64,
    },
    /// The app is at work, so it does not rest now.
    Works {},
    /// That work is done. Sent once after each [`FromWorker::Works`], unless the
    /// app had to rest in the meantime.
    Idle {},
    /// Something of the app's own is ready while it rests, such as a timer.
    /// Sent at most once for each rest.
    Stirred {},
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    Denied,
    NotFound,
    Invalid,
    Unavailable,
    Timeout,
    Conflict,
    Internal,
}

/// What became of a call for messages, as the messaging interface names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Undelivered {
    Unreachable,
    Busy,
    Rejected,
    NoCapability,
    Offline,
    /// The message may have arrived. The text is its ID.
    Timeout,
    PayloadTooLarge,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Answer {
    /// Bus v1: the bytes are the bridge response line.
    Line {},
    Granted {
        id: String,
        expires_at_ms: Option<u64>,
        /// The person's public identity, when that is what they allowed.
        person_did: Option<String>,
    },
    MayInvoke {},
    /// The bytes are the result the guest streams.
    Invoked {
        status: String,
        audit: Option<String>,
    },
    /// The revision of the screen, or 0 for the desktop of a view.
    Presented {
        revision: u64,
    },
    MessageSent {
        id: String,
    },
    /// The bytes are the event, with the number of its loan.
    MessageEvent {},
    /// What came of [`Ask::Messaging`]. The bytes are what Home said.
    Messaging {},
    /// The bytes are the signed fields, their signature and the time of the check.
    AccessProof {},
    /// The answer to a call of the larger screen, with its long bytes beside it.
    Screen {
        reply: serde_json::Value,
    },
    MessageRefused {
        why: Undelivered,
        message: String,
    },
    /// What came of a [`Ask::Command`] or an [`Ask::Media`].
    Commanded(Outcome),
    CommandRefused {
        why: CommandError,
        words: String,
    },
    Refused {
        why: Refusal,
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Input {
    Opened,
    Closed,
    StopRequested,
    Pressed(String),
    TextSubmitted(String, String),
    TabSelected(String),
    Confirmed(String),
    ToggleChanged(String, bool),
    SelectChanged(String, String),
    GrantRevoked(String),
    /// The action, and the name of the grant for the one file a person chose.
    FilePicked(String, String),
    /// The person closed the file picker of this action.
    Cancelled(String),
    /// The bytes are the input.
    UserInput {},
    /// The bytes are the message. `selector` marks a launch selector.
    Message {
        selector: bool,
    },
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FromHome {
    Start(Context),
    Answer {
        id: u64,
        answer: Answer,
    },
    /// `revision` is the screen on which a person did it, or 0.
    Event {
        revision: u64,
        input: Input,
    },
    /// Every grant this app holds ended together.
    RevokedAll {},
    /// How much an app of the larger screen may work from now on, in steps a
    /// second. Home decides by who looks at it.
    Work {
        per_second: u64,
    },
    /// The app is to stand still where it is. Nothing of it is lost. Unless it
    /// must do so `now`, it finishes its work first.
    Rest {
        now: bool,
    },
    /// The app has a place again and goes on. It may hold this many bytes.
    Wake {
        may: u64,
    },
}

/// One message: the JSON length, the JSON, then the bytes beside it.
pub fn pack(json: &impl Serialize, bytes: &[u8]) -> Result<Vec<u8>, WireError> {
    let json = serde_json::to_vec(json)?;
    if json.len() > MAX_JSON || 4 + json.len() + bytes.len() > MAX_MESSAGE {
        return Err(WireError::Oversize);
    }
    let mut message = Vec::with_capacity(4 + json.len() + bytes.len());
    message.extend((json.len() as u32).to_be_bytes());
    message.extend(json);
    message.extend(bytes);
    Ok(message)
}

pub fn unpack<T: serde::de::DeserializeOwned>(
    mut message: Vec<u8>,
) -> Result<(T, Vec<u8>), WireError> {
    let size = message.first_chunk::<4>().ok_or(WireError::Empty)?;
    let end = 4 + u32::from_be_bytes(*size) as usize;
    if end > 4 + MAX_JSON || end > message.len() {
        return Err(WireError::Oversize);
    }
    let value = serde_json::from_slice(&message[4..end])?;
    message.drain(..end);
    Ok((value, message))
}

/// The next frame of `message` from `sent`, ready for the pipe.
pub fn next_frame(message: &[u8], sent: &mut usize) -> Vec<u8> {
    let end = message.len().min(*sent + MAX_FRAME_BODY - 1);
    let part = &message[*sent..end];
    *sent = end;
    let mut frame = Vec::with_capacity(5 + part.len());
    frame.extend((part.len() as u32 + 1).to_be_bytes());
    frame.push(if end == message.len() { LAST } else { MORE });
    frame.extend(part);
    frame
}

/// A frame of app traffic, as opposed to a lifecycle record.
pub fn is_app_frame(body: &[u8]) -> bool {
    matches!(body.first(), Some(&MORE | &LAST))
}

/// The parts of the one message this direction is sending.
#[derive(Default)]
pub struct Assembly(Vec<u8>);

impl Assembly {
    pub fn is_partial(&self) -> bool {
        !self.0.is_empty()
    }

    pub fn push(&mut self, body: &[u8]) -> Result<Option<Vec<u8>>, WireError> {
        check_length(body.len())?;
        let (&tag, part) = body.split_first().ok_or(WireError::Empty)?;
        if part.is_empty() || !is_app_frame(body) {
            return Err(WireError::Field("app frame"));
        }
        if self.0.len() + part.len() > MAX_MESSAGE {
            return Err(WireError::Oversize);
        }
        self.0.extend_from_slice(part);
        Ok((tag == LAST).then(|| std::mem::take(&mut self.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(message: &[u8]) -> Vec<Vec<u8>> {
        let (mut sent, mut out) = (0, Vec::new());
        while sent < message.len() {
            out.push(next_frame(message, &mut sent));
        }
        out
    }

    #[test]
    fn a_whole_read_crosses_in_bounded_frames() {
        let bytes: Vec<u8> = (0..16 * 1024 * 1024).map(|i| i as u8).collect();
        let answer = FromHome::Answer {
            id: 7,
            answer: Answer::Invoked {
                status: "ok".into(),
                audit: None,
            },
        };
        let message = pack(&answer, &bytes).unwrap();
        let mut inbox = Assembly::default();
        let mut whole = None;
        for frame in frames(&message) {
            assert!(whole.is_none());
            let body = super::super::read_frame(&mut frame.as_slice())
                .unwrap()
                .unwrap();
            assert!(is_app_frame(&body));
            whole = inbox.push(&body).unwrap();
        }
        assert!(!inbox.is_partial());
        let (found, beside): (FromHome, _) = unpack(whole.unwrap()).unwrap();
        assert_eq!(found, answer);
        assert_eq!(beside, bytes);
    }

    #[test]
    fn malformed_messages_are_refused() {
        let mut inbox = Assembly::default();
        for body in [&b""[..], b"\x00", b"\x01", b"\x02x", b"{}"] {
            assert!(inbox.push(body).is_err(), "{body:?}");
        }
        let full = [&[MORE][..], &[0; MAX_FRAME_BODY - 1]].concat();
        let parts = MAX_MESSAGE / (MAX_FRAME_BODY - 1);
        for _ in 0..parts {
            assert_eq!(inbox.push(&full).unwrap(), None);
        }
        assert!(matches!(inbox.push(&full), Err(WireError::Oversize)));

        let over = vec![0; MAX_MESSAGE];
        assert!(matches!(
            pack(&FromHome::RevokedAll {}, &over),
            Err(WireError::Oversize)
        ));
        for message in [
            &b""[..],
            b"\0\0\0",
            b"\0\0\0\x09{}",
            b"\xff\xff\xff\xff{}",
            b"\0\0\0\x02{}",
            b"\0\0\0\x18{\"revoked_all\":{\"x\":true}}",
        ] {
            assert!(unpack::<FromHome>(message.to_vec()).is_err(), "{message:?}");
        }
    }
}
