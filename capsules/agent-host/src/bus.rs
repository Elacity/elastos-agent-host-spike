//! The one place that joins the agent to Home. Each call that the journal
//! and the program make waits here for Home's answer. Home ends every open
//! call when it stops the agent, so such a wait never outlasts a stop.

wit_bindgen::generate!({
    path: ["../../elastos/wit/packages/core-0.1", "../../elastos/wit/packages/ui-0.2"],
    inline: "package elastos:agent-host-app; world app { include elastos:core/core@0.1.0; import elastos:ui/ui@0.2.0; }",
    world: "elastos:agent-host-app/app",
    generate_all,
    pub_export_macro: true,
    default_bindings_module: "crate::bus",
});

use std::collections::HashMap;

use elastos::core::handles::{self, Grant};
use elastos::core::providers::InvokeRequest;
use elastos::core::types::BusError;
use elastos::core::{clock, providers};
use elastos::ui::ui;
use exports::elastos::core::lifecycle::{Deed, Event};
use wit_bindgen::{block_on, StreamReader, StreamResult};

use super::program::{self, encode_base64, patient, FileText, Home, Line, Rights};
use super::{BusFailure, ResourceBus, JOURNAL_CAP};

/// Bytes asked for in one piece of an answer.
const PIECE: usize = 16 * 1024;
/// More than any answer that this program asks for.
const ANSWER_CAP: usize = 1024 * 1024;
const PAUSE_MS: u64 = 5_000;
const MAX_TEXT: usize = 1000;
/// The button that starts the next task.
const AGAIN: &str = "again";

/// The program that Home starts. `lib.rs` exports it.
pub(crate) struct AgentHost;

#[derive(Default)]
struct Owner {
    rights: Rights,
    /// The handle behind each right. The program and its journal know a right
    /// by a word, which is good for nothing outside of this file.
    grants: HashMap<String, Grant>,
}

/// The word for the right with this key.
fn word(key: u64) -> String {
    format!("right-{key}")
}

/// One call, whole: Home's status, and the bytes that it confirmed at the end.
fn call(
    resource: &str,
    operation: &str,
    params: Vec<u8>,
    grant: &Grant,
) -> Result<(String, Vec<u8>), BusError> {
    let request = InvokeRequest {
        resource: resource.to_string(),
        operation: operation.to_string(),
        on: grant,
        params,
    };
    block_on(async move {
        let (status, mut stream, ending) = providers::invoke(request, None).await?;
        let mut bytes = Vec::new();
        loop {
            let (result, piece) = stream.read(Vec::with_capacity(PIECE)).await;
            bytes.extend_from_slice(&piece);
            if bytes.len() > ANSWER_CAP {
                return Err(BusError::Invalid("the answer is too long".to_string()));
            }
            match result {
                StreamResult::Complete(_) => {}
                StreamResult::Dropped => break,
                StreamResult::Cancelled => {
                    return Err(BusError::Unavailable(
                        "the answer was cut short".to_string(),
                    ))
                }
            }
        }
        ending.await?;
        Ok((status.status, bytes))
    })
}

fn words(error: BusError) -> String {
    match error {
        BusError::Denied(why)
        | BusError::NotFound(why)
        | BusError::Invalid(why)
        | BusError::Unavailable(why)
        | BusError::Timeout(why)
        | BusError::Conflict(why)
        | BusError::Internal(why) => why,
    }
}

impl Owner {
    fn call(
        &self,
        resource: &str,
        operation: &str,
        params: Vec<u8>,
        grant: &str,
    ) -> Result<(String, Vec<u8>), BusError> {
        let gone = || BusError::Denied("this right is over".to_string());
        let grant = self.grants.get(grant).ok_or_else(gone)?;
        call(resource, operation, params, grant)
    }

    fn forget(&mut self, grant: &str) {
        self.rights.forget(grant);
        self.grants.remove(grant);
    }

    /// The refusal as the journal knows it. Only `Denied` and `Invalid` mean
    /// that nothing was stored.
    fn failure(&mut self, error: BusError, grant: &str) -> BusFailure {
        match error {
            BusError::Denied(why) => {
                self.forget(grant);
                BusFailure::DeniedMessage(why)
            }
            BusError::Invalid(_) => BusFailure::Invalid,
            _ => BusFailure::Other,
        }
    }

    /// A whole file with its revision, in the shape that the journal reads.
    fn read_file(&mut self, resource: &str, grant: &str) -> Result<Vec<u8>, BusFailure> {
        // One byte more than a journal may have, so that a longer one is seen.
        let params = format!(r#"{{"offset":0,"length":{}}}"#, JOURNAL_CAP + 1);
        let reply = match self.call(resource, "read", params.into_bytes(), grant) {
            Ok((status, bytes)) => serde_json::json!({
                "status": "ok",
                "data": {
                    "content": {"b64": encode_base64(&bytes)},
                    "revision": status.strip_prefix("ok;revision=").unwrap_or_default(),
                },
            }),
            Err(BusError::NotFound(_)) => {
                serde_json::json!({"status": "error", "code": "not_found"})
            }
            Err(error) => return Err(self.failure(error, grant)),
        };
        Ok(reply.to_string().into_bytes())
    }
}

impl ResourceBus for Owner {
    fn request_grant(
        &mut self,
        resource: &str,
        action: &str,
        reason: &str,
    ) -> Result<String, BusFailure> {
        if let Some(grant) = self.rights.held(resource, action) {
            return Ok(grant.to_string());
        }
        let mut handle = None;
        let grant = patient(|| {
            let actions = vec![action.to_string()];
            let asked = handles::request(resource.to_string(), actions, reason.to_string());
            match block_on(asked) {
                Ok(grant) if grant.resource() == resource && grant.actions() == [action] => {
                    let word = word(grant.key());
                    handle = Some(grant);
                    Ok(word)
                }
                Ok(_) => Err(BusFailure::Invalid),
                Err(BusError::Denied(_)) => Err(BusFailure::Denied),
                Err(BusError::Invalid(_)) => Err(BusFailure::Invalid),
                Err(_) => Err(BusFailure::Other),
            }
        })?;
        self.rights.hold(resource, action, &grant);
        self.grants
            .extend(handle.map(|handle| (grant.clone(), handle)));
        Ok(grant)
    }

    fn invoke(
        &mut self,
        resource: &str,
        operation: &str,
        body: &[u8],
        grant: &str,
    ) -> Result<Vec<u8>, BusFailure> {
        if operation == "read" && resource.starts_with("localhost://") {
            return self.read_file(resource, grant);
        }
        match self.call(resource, operation, body.to_vec(), grant) {
            Ok((_, bytes)) => Ok(bytes),
            Err(error) => Err(self.failure(error, grant)),
        }
    }
}

impl Home for Owner {
    fn show(&mut self, page: &[Line]) {
        let blocks = page.iter().map(block).collect();
        // The screen only tells. What the agent may do does not hang on it.
        let _ = block_on(ui::present(blocks));
    }

    fn read_text(&mut self, resource: &str, grant: &str, max: usize) -> FileText {
        let params = format!(r#"{{"max_bytes":{max}}}"#).into_bytes();
        match self.call(resource, "read", params, grant) {
            Ok((_, bytes)) => match String::from_utf8(bytes) {
                Ok(text) => FileText::Text(text),
                Err(_) => FileText::Failed("it is not text".to_string()),
            },
            Err(BusError::NotFound(_)) => FileText::Missing,
            Err(error) => {
                self.forget(grant);
                FileText::Failed(match error {
                    // Home's words for a fault of its own are not for a person.
                    BusError::Internal(_) => "Home could not open it. Please save it again.".into(),
                    error => words(error),
                })
            }
        }
    }

    fn submit(&mut self, body: &[u8], grant: &str) -> Result<Vec<u8>, String> {
        let handed_in = self.call(program::PLANS, "submit_agent_plan", body.to_vec(), grant);
        handed_in.map(|(_, bytes)| bytes).map_err(words)
    }

    fn pause(&mut self) {
        block_on(clock::sleep_until_ms(
            clock::now_ms().saturating_add(PAUSE_MS),
        ));
    }
}

/// Text that Home takes: at most 1000 bytes, and no control characters but a
/// new line and a tab.
fn plain(text: &str) -> Vec<ui::Span> {
    let mut kept = String::new();
    for letter in text
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
    {
        if kept.len() + letter.len_utf8() > MAX_TEXT - '…'.len_utf8() {
            kept.push('…');
            break;
        }
        kept.push(letter);
    }
    vec![ui::Span::Plain(kept)]
}

fn block(line: &Line) -> ui::Block<'static> {
    match line {
        Line::State(state, meaning) => ui::Block::StatusBadge(ui::StatusBadge {
            label: state.to_string(),
            state: meaning.to_string(),
        }),
        Line::Text(text) => ui::Block::Paragraph(plain(text)),
        Line::Again => ui::Block::Button(ui::Button {
            action: AGAIN.to_string(),
            label: plain("Read my task"),
            grant: None,
        }),
    }
}

impl exports::elastos::core::lifecycle::Guest for AgentHost {
    async fn run(mut events: StreamReader<Event>) -> Result<(), BusError> {
        let mut home = Owner::default();
        let mut agent = match program::begin(&mut home) {
            Ok(mut agent) => {
                let page = agent.work(&mut home);
                home.show(&page);
                Some(agent)
            }
            Err(page) => {
                home.show(&page);
                None
            }
        };
        while let Some(event) = events.next().await {
            match event {
                Event::StopRequested => break,
                Event::GrantRevoked(key) => home.forget(&word(key)),
                Event::Input(input)
                    if input.action == AGAIN && matches!(input.deed, Deed::Pressed) =>
                {
                    if let Some(agent) = agent.as_mut() {
                        let page = agent.work(&mut home);
                        home.show(&page);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}
