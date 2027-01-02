//! The words of a tape on one side, the pipe of this version on the other.
//!
//! When the pipe changes, this file changes with it and no tape does. Every
//! match here names each case, so a new one does not compile until somebody
//! decides what an old tape says about it.

use elastos_common::worker_load::app as pipe;
use elastos_compute::providers::bus2_ui::{Block, Choice, FrameControl, Item, Span};
use serde_json::{json, Value};

use crate::tape::{Answer, App, Bytes, Event, InboxEvent, Refusal, Undelivered};

/// The event for the pipe, and the bytes beside it.
pub fn event(event: &Event) -> Result<(pipe::Input, Vec<u8>), String> {
    use pipe::Input;
    let own = |text: &String| text.clone();
    let input = match event {
        Event::StopRequested => Input::StopRequested,
        Event::Opened => Input::Opened,
        Event::Closed => Input::Closed,
        Event::GrantRevoked(grant) => Input::GrantRevoked(own(grant)),
        Event::Pressed(action) => Input::Pressed(own(action)),
        Event::TextSubmitted(action, text) => Input::TextSubmitted(own(action), own(text)),
        Event::TabSelected(action) => Input::TabSelected(own(action)),
        Event::Confirmed(action) => Input::Confirmed(own(action)),
        Event::ToggleChanged(action, on) => Input::ToggleChanged(own(action), *on),
        Event::SelectChanged(action, option) => Input::SelectChanged(own(action), own(option)),
        Event::Cancelled(action) => Input::Cancelled(own(action)),
        Event::FilePicked(action, grant) => Input::FilePicked(own(action), own(grant)),
        Event::UserInput(bytes) => return Ok((Input::UserInput {}, bytes.bytes()?)),
        Event::Message(bytes) => {
            return Ok((Input::Message { selector: false }, bytes.bytes()?));
        }
    };
    Ok((input, Vec::new()))
}

/// The answer for the pipe, and the bytes beside it.
pub fn answer(answer: &Answer) -> Result<(pipe::Answer, Vec<u8>), String> {
    let (answer, bytes) = match answer {
        Answer::Presented => (pipe::Answer::Presented { revision: 0 }, Vec::new()),
        Answer::Granted { id, person_did } => (
            pipe::Answer::Granted {
                id: id.clone(),
                expires_at_ms: None,
                person_did: person_did.clone(),
            },
            Vec::new(),
        ),
        Answer::Invoked {
            status,
            audit,
            bytes,
        } => (
            pipe::Answer::Invoked {
                status: status.clone(),
                audit: audit.clone(),
            },
            bytes.bytes()?,
        ),
        Answer::Sent { message_id } => {
            let id = message_id.clone();
            (pipe::Answer::MessageSent { id }, Vec::new())
        }
        Answer::Inbox { number, event } => {
            let mut event = match event {
                InboxEvent::Received {
                    message_id,
                    from,
                    body,
                    attachments,
                } => json!({"kind": "received", "message_id": message_id, "from": from,
                    "body": body, "attachments": attachments}),
                InboxEvent::Delivered(id) => json!({"kind": "delivered", "message_id": id}),
                InboxEvent::Read(id) => json!({"kind": "read", "message_id": id}),
            };
            event["loan"] = json!(number);
            (
                pipe::Answer::MessageEvent {},
                event.to_string().into_bytes(),
            )
        }
        Answer::NotSent { why, text } => {
            use pipe::Undelivered as Wire;
            let why = match why {
                Undelivered::Unreachable => Wire::Unreachable,
                Undelivered::Busy => Wire::Busy,
                Undelivered::Rejected => Wire::Rejected,
                Undelivered::NoCapability => Wire::NoCapability,
                Undelivered::Offline => Wire::Offline,
                Undelivered::Timeout => Wire::Timeout,
                Undelivered::PayloadTooLarge => Wire::PayloadTooLarge,
            };
            let message = text.clone();
            (pipe::Answer::MessageRefused { why, message }, Vec::new())
        }
        Answer::Refused { why, text } => {
            use pipe::Refusal as Wire;
            let why = match why {
                Refusal::Denied => Wire::Denied,
                Refusal::NotFound => Wire::NotFound,
                Refusal::Invalid => Wire::Invalid,
                Refusal::Unavailable => Wire::Unavailable,
                Refusal::Timeout => Wire::Timeout,
                Refusal::Conflict => Wire::Conflict,
                Refusal::Internal => Wire::Internal,
            };
            let message = text.clone();
            (pipe::Answer::Refused { why, message }, Vec::new())
        }
    };
    Ok((answer, bytes))
}

/// What an app asked, as a tape says it. `None` is a question that the program
/// around the app asks for itself, which no interface knows.
pub fn asked(call: u64, ask: pipe::Ask<Block>, bytes: &[u8]) -> Result<Option<App>, String> {
    Ok(Some(match ask {
        pipe::Ask::Line {} => return Err("an app of the interface before 3.0".into()),
        pipe::Ask::MayInvoke { .. } => return Ok(None),
        pipe::Ask::Request {
            resource,
            actions,
            reason,
        } => App::Request {
            call,
            resource,
            actions,
            reason,
        },
        pipe::Ask::Invoke {
            resource,
            operation,
            grant,
            streamed,
        } => App::Invoke {
            call,
            resource,
            operation,
            grant,
            body: streamed,
            sent: Bytes::of(bytes),
        },
        pipe::Ask::Present { blocks } => App::Present {
            call,
            document: blocks.iter().map(block).collect(),
        },
        pipe::Ask::SendMessage { to, attachments } => App::Send {
            call,
            to,
            body: Bytes::of(bytes),
            attachments,
        },
        pipe::Ask::NextMessage { finished } => App::NextEvent { call, finished },
        pipe::Ask::AccessProof { nonce } => App::Proof {
            call,
            nonce: Bytes::of(&nonce),
        },
        // The frozen apps are from 3.0. Nobody froze one that asks these.
        pipe::Ask::ShowDesk {}
        | pipe::Ask::Messaging { .. }
        | pipe::Ask::Screen { .. }
        | pipe::Ask::Command { .. }
        | pipe::Ask::Media { .. } => return Err("an app of an interface after 3.0".into()),
    }))
}

fn span(span: &Span) -> Value {
    match span {
        Span::Plain(text) => json!({ "plain": text }),
        Span::Strong(text) => json!({ "strong": text }),
        Span::Emphasis(text) => json!({ "emphasis": text }),
        Span::Code(text) => json!({ "code": text }),
    }
}

fn spans(list: &[Span]) -> Value {
    list.iter().map(span).collect()
}

fn paragraphs(list: &[Vec<Span>]) -> Value {
    list.iter().map(|line| spans(line)).collect()
}

fn button(action: &str, label: &[Span], grant: &Option<String>) -> Value {
    json!({"action": action, "label": spans(label), "grant": grant})
}

fn item(item: &Item) -> Value {
    match item {
        Item::Spans(text) => json!({ "spans": spans(text) }),
        Item::Blocks(blocks) => json!({ "blocks": blocks.iter().map(block).collect::<Value>() }),
    }
}

/// One `elastos:ui/ui.block`. What Home adds for itself (`disabled`, the name of
/// a file) is not the app's word and does not stand on a tape.
fn block(block: &Block) -> Value {
    match block {
        Block::Heading { level, spans: text } => json!({ "heading": [level, spans(text)] }),
        Block::Paragraph { spans: text } => json!({ "paragraph": spans(text) }),
        Block::Code { text } => json!({ "code-block": text }),
        Block::Quote { paragraphs: text } => json!({ "quote": paragraphs(text) }),
        Block::List { ordered, items } => {
            json!({ "list": [ordered, items.iter().map(item).collect::<Value>()] })
        }
        Block::Table(headers, rows) => json!({ "table": {"headers": headers, "rows": rows} }),
        Block::Card(title, body) => json!({ "card": {"title": title, "body": body} }),
        Block::StatusBadge(label, state) => {
            json!({ "status-badge": {"label": label, "state": state} })
        }
        Block::Rule => json!("rule"),
        Block::Button {
            action,
            spans,
            grant,
            disabled: _,
        } => json!({ "button": button(action, spans, grant) }),
        Block::Composer {
            action,
            spans,
            grant,
            disabled: _,
        } => json!({ "composer": button(action, spans, grant) }),
        Block::FilePickerIntent {
            action,
            spans,
            grant,
            disabled: _,
        } => json!({ "file-picker-intent": button(action, spans, grant) }),
        Block::Choice {
            action,
            spans,
            grant,
            disabled: _,
            state,
        } => {
            let state = match state {
                Choice::Toggle(on) => json!({ "toggle": on }),
                Choice::Select { options, selected } => {
                    json!({ "select": {"options": options, "selected": selected} })
                }
            };
            json!({ "choice": {"control": button(action, spans, grant), "state": state} })
        }
        Block::Tabs { tabs } => {
            let tab = |tab: &elastos_compute::providers::bus2_ui::Tab| {
                let selection = tab.selection.as_ref();
                let selection = selection.map(
                    |FrameControl { action, grant, .. }| json!({"action": action, "grant": grant}),
                );
                json!({"label": spans(&tab.spans), "content": spans(&tab.content),
                    "selection": selection})
            };
            json!({ "tabs": tabs.iter().map(tab).collect::<Value>() })
        }
        Block::ModalConfirm {
            spans: label,
            prompt,
            control,
        } => json!({ "modal-confirm": {
            "opener": button(&control.action, label, &control.grant), "prompt": spans(prompt)} }),
        Block::Image { grant, alt, .. } => json!({ "image": {"grant": grant, "alt": alt} }),
        Block::MediaSurface { grant, alt, .. } => {
            json!({ "media-surface": {"grant": grant, "alt": alt} })
        }
    }
}
