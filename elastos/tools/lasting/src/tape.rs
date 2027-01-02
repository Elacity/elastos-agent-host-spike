//! A tape: one JSON object per line, in the order in which things happened.
//!
//! It is written in the words of the frozen interface and not in those of the
//! pipe between Home and an app's process. That pipe belongs to one version and
//! may change; `wire.rs` translates.
//!
//! A tape names no point in time. A right with an end would be over one day.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What a file on the shelf may be, so that a wrong path is not read whole.
const MAX_TAPE_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Line {
    /// Home does something.
    Home(Home),
    /// The app does something, and Home sees it.
    App(App),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Home {
    /// Always the first line.
    Start {
        person: Option<String>,
        app: String,
        session: String,
        device: Option<String>,
    },
    Event(Event),
    Answer {
        /// The number of the app's call, counted from 1.
        call: u64,
        with: Answer,
    },
}

/// `elastos:core/types.event`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Event {
    StopRequested,
    UserInput(Bytes),
    Message(Bytes),
    GrantRevoked(String),
    Opened,
    Closed,
    Pressed(String),
    TextSubmitted(String, String),
    TabSelected(String),
    Confirmed(String),
    ToggleChanged(String, bool),
    SelectChanged(String, String),
    Cancelled(String),
    FilePicked(String, String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum App {
    /// `ui.present`
    Present { call: u64, document: Value },
    /// `capabilities.request`
    Request {
        call: u64,
        resource: String,
        actions: Vec<String>,
        reason: String,
    },
    /// `providers.invoke`: `sent` is the body, or the params when there is none.
    Invoke {
        call: u64,
        resource: String,
        operation: String,
        grant: Option<String>,
        body: bool,
        sent: Bytes,
    },
    /// `inbox.send`
    Send {
        call: u64,
        to: String,
        body: Bytes,
        attachments: Vec<String>,
    },
    /// `inbox.next-event`. `finished` is the last event the app is done with.
    NextEvent { call: u64, finished: Option<u64> },
    /// `proof.check` of a paid app.
    Proof { call: u64, nonce: Bytes },
    /// The app ended by itself. An app that Home closes has no such line.
    Ended { how: Ending, why: Option<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Ending {
    Returned,
    Failed,
    OverItsLimit,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Answer {
    Presented,
    Granted {
        id: String,
        person_did: Option<String>,
    },
    Invoked {
        status: String,
        audit: Option<String>,
        bytes: Bytes,
    },
    Sent {
        message_id: String,
    },
    Inbox {
        /// The number of this event, for `finished`.
        number: u64,
        event: InboxEvent,
    },
    NotSent {
        why: Undelivered,
        text: String,
    },
    Refused {
        why: Refusal,
        text: String,
    },
}

/// `elastos:messaging/types.inbox-event`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum InboxEvent {
    Received {
        message_id: String,
        from: String,
        body: String,
        attachments: Vec<String>,
    },
    Delivered(String),
    Read(String),
}

/// `elastos:core/types.bus-error`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Refusal {
    Denied,
    NotFound,
    Invalid,
    Unavailable,
    Timeout,
    Conflict,
    Internal,
}

/// `elastos:messaging/types.messaging-error`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Undelivered {
    Unreachable,
    Busy,
    Rejected,
    NoCapability,
    Offline,
    Timeout,
    PayloadTooLarge,
}

/// Bytes that a person can read are written as text, all others in hex.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum Bytes {
    Text(String),
    Hex(String),
}

impl Bytes {
    pub fn of(bytes: &[u8]) -> Self {
        let plain = |ch: char| !ch.is_control() || matches!(ch, '\n' | '\t');
        match std::str::from_utf8(bytes) {
            Ok(text) if text.chars().all(plain) => Self::Text(text.to_string()),
            _ => Self::Hex(hex::encode(bytes)),
        }
    }

    pub fn bytes(&self) -> Result<Vec<u8>, String> {
        match self {
            Self::Text(text) => Ok(text.as_bytes().to_vec()),
            Self::Hex(text) => hex::decode(text).map_err(|error| format!("{text}: {error}")),
        }
    }
}

/// One spelling for one value: the keys of every object in order.
fn in_order(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let entries = entries
                .into_iter()
                .map(|(key, value)| (key, in_order(value)));
            Value::Object(entries.collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(in_order).collect()),
        other => other,
    }
}

impl Line {
    /// The line as it stands on a tape. Two lines are alike when these are.
    pub fn text(&self) -> String {
        in_order(serde_json::to_value(self).expect("a line")).to_string()
    }
}

pub fn parse(text: &str) -> Result<Vec<Line>, String> {
    text.lines()
        .enumerate()
        .map(|(number, line)| {
            serde_json::from_str(line).map_err(|error| format!("line {}: {error}", number + 1))
        })
        .collect()
}

pub fn text(lines: &[Line]) -> String {
    lines.iter().map(|line| line.text() + "\n").collect()
}

pub fn read(file: &Path) -> Result<Vec<Line>, String> {
    let named = |error: String| format!("{}: {error}", file.display());
    let size = std::fs::metadata(file).map_err(|error| named(error.to_string()))?;
    if size.len() > MAX_TAPE_BYTES {
        return Err(named("it is too large for a tape".into()));
    }
    let text = std::fs::read_to_string(file).map_err(|error| named(error.to_string()))?;
    parse(&text).map_err(named)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tape_reads_back_as_it_was_written() {
        let lines = vec![
            Line::Home(Home::Event(Event::TextSubmitted(
                "note".into(),
                "ä\n".into(),
            ))),
            Line::App(App::Invoke {
                call: 2,
                resource: "localhost://x".into(),
                operation: "read".into(),
                grant: None,
                body: false,
                sent: Bytes::of(b"\0\xff"),
            }),
            Line::Home(Home::Answer {
                call: 2,
                with: Answer::Presented,
            }),
        ];
        let written = text(&lines);
        assert_eq!(parse(&written).unwrap(), lines);
        assert!(written.contains(r#""sent":{"hex":"00ff"}"#), "{written}");
        assert!(parse("{\"home\":\"start\"}").is_err());
        assert!(
            parse("{\"app\":{\"ended\":{\"how\":\"returned\",\"why\":null,\"x\":1}}}").is_err()
        );
    }

    #[test]
    fn bytes_are_the_same_after_either_spelling() {
        for bytes in [
            &b"plain text"[..],
            b"",
            b"\0",
            b"tab\there\n",
            b"\xc3\x28",
            b"\x1b[0m",
        ] {
            assert_eq!(Bytes::of(bytes).bytes().unwrap(), bytes);
        }
        assert!(Bytes::Hex("0g".into()).bytes().is_err());
    }
}
