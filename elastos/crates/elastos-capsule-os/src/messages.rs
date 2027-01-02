//! People and messages, `elastos:messaging@0.1`.
//!
//! An app never learns who somebody is. It gets a name to show and the word of
//! a conversation, which it may keep: with it the app finds the same person
//! again when it is opened the next time. The word is no right to write to
//! them. An app that calls these functions says `export_app!(MyApp, messages);`.

use crate::host::HostError;

/// The rights, each asked for by itself with [`Bus::request_grant`] and the
/// action [`MESSAGE`].
///
/// [`Bus::request_grant`]: crate::Bus::request_grant
pub const MAY_SEND: &str = "elastos://messaging/inbox/send";
pub const MAY_RECEIVE: &str = "elastos://messaging/inbox/next_event";
/// To tell a sender that the person was shown a message.
pub const MAY_TELL: &str = "elastos://messaging/inbox/shown";
pub const MESSAGE: &str = "message";

/// Somebody, as this app knows them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Person {
    /// Another one in every app and on every Home.
    pub conversation: String,
    /// What the person who uses this app calls them.
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    /// Home says who it is, not the app that sent it.
    pub sender: Person,
    pub body: String,
    /// Names of files. No right to them comes along.
    pub attachments: Vec<String>,
}

/// What Home knows about a message of this app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// Home has it and goes on trying, also after it was started again.
    Waiting,
    /// The other person's Home has it on its disk. Nobody has to have seen it.
    Delivered,
    /// An app there says that it was on the screen, and its person allowed it
    /// to tell. Without that it stays at `Delivered`.
    Shown,
    /// Home has stopped trying, and why. It can still have arrived.
    Failed(String),
    /// The same after seven days.
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageEvent {
    Received(Message),
    /// What became of the message with this ID.
    Changed(String, Delivery),
}

/// Why a call about people or messages did not do what the app asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageError {
    Unreachable(String),
    Busy(String),
    Rejected(String),
    NoCapability(String),
    Offline(String),
    /// After a call to send, the text is the ID of the message. Nobody knows yet
    /// whether Home has it, so the app does not send it again and asks for its
    /// state later.
    Timeout(String),
    PayloadTooLarge(String),
}

impl MessageError {
    /// Whether Home may have a message for the same right later.
    pub(crate) fn passes(&self) -> bool {
        !matches!(self, Self::NoCapability(_) | Self::Offline(_))
    }
}

impl std::fmt::Display for MessageError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Unreachable(why)
        | Self::Busy(why)
        | Self::Rejected(why)
        | Self::NoCapability(why)
        | Self::Offline(why)
        | Self::Timeout(why)
        | Self::PayloadTooLarge(why)) = self;
        formatter.write_str(why)
    }
}

impl std::error::Error for MessageError {}

impl From<MessageError> for HostError {
    fn from(error: MessageError) -> Self {
        let why = error.to_string();
        match error {
            MessageError::NoCapability(_) => Self::Denied(why),
            MessageError::Rejected(_) | MessageError::PayloadTooLarge(_) => Self::Invalid(why),
            MessageError::Timeout(_) => Self::Timeout(why),
            MessageError::Unreachable(_) | MessageError::Busy(_) | MessageError::Offline(_) => {
                Self::Unavailable(why)
            }
        }
    }
}

/// What a program answers that was not made with `messages`.
pub(crate) fn not_made_for_messages<T>() -> Result<T, MessageError> {
    let why = "this app was not made for messages: write export_app!(MyApp, messages)";
    Err(MessageError::Offline(why.into()))
}
