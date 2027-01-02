//! Calls a capsule may make. The host performs each one.

use std::future::Future;

use crate::messages::{not_made_for_messages, Delivery, MessageError, MessageEvent, Person};
use crate::ui::Document;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grant {
    pub id: String,
    pub resource: String,
    pub actions: Vec<String>,
    pub expires_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuntimeInfo {
    pub abi: String,
    pub runtime_version: String,
    pub capsule_cid: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IdentityContext {
    pub principal: Option<String>,
    /// The person's public identity, when Home has one to give.
    pub principal_did: Option<String>,
    pub capsule: String,
    pub session: String,
    pub device: Option<String>,
}

/// Home's answer to a paid app that asked whether its person holds the item it
/// sells. Home signed it over the app's own challenge; the app checks that
/// before it believes any of it. `elastos-pass` in the project does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PassProof {
    pub item_id: String,
    pub holder: String,
    pub block: u64,
    pub session: String,
    pub nonce: Vec<u8>,
    /// Both in Unix seconds.
    pub expires_at: u64,
    pub checked_at: u64,
    pub signer_did: String,
    pub signature: Vec<u8>,
}

/// Why Home did not do what the app asked. The text is for a person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    Denied(String),
    NotFound(String),
    Invalid(String),
    Unavailable(String),
    Timeout(String),
    Conflict(String),
    Internal(String),
}

impl std::fmt::Display for HostError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Denied(why)
        | Self::NotFound(why)
        | Self::Invalid(why)
        | Self::Unavailable(why)
        | Self::Timeout(why)
        | Self::Conflict(why)
        | Self::Internal(why)) = self;
        formatter.write_str(why)
    }
}

impl std::error::Error for HostError {}

/// A document that [`Document`] refused is the app's mistake.
impl From<String> for HostError {
    fn from(why: String) -> Self {
        Self::Invalid(why)
    }
}

/// The bytes of one read. They are handed out only when the whole read came,
/// within its limit, and Home confirmed it at the end.
#[derive(Debug)]
pub struct WholeRead {
    bytes: Vec<u8>,
    max: usize,
}

impl WholeRead {
    pub fn new(max: usize) -> Result<Self, HostError> {
        if max == 0 {
            return Err(HostError::Invalid(
                "a read names a positive byte cap".to_string(),
            ));
        }
        let bytes = Vec::new();
        Ok(Self { bytes, max })
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<(), HostError> {
        if chunk.len() > self.max - self.bytes.len() {
            let max = self.max;
            return Err(HostError::Invalid(format!(
                "Home sent more than the {max} bytes asked for; none are used"
            )));
        }
        self.bytes.extend_from_slice(chunk);
        Ok(())
    }

    pub fn finish(self, ending: Result<(), HostError>) -> Result<Vec<u8>, HostError> {
        ending.map(|()| self.bytes)
    }
}

/// `localhost://` or `elastos://`, one root, and segments under that root.
pub fn check_rooted_uri(uri: &str) -> Result<(), &'static str> {
    let Some((scheme, rest)) = uri.split_once("://") else {
        return Err("a resource uri names one root");
    };
    if !matches!(scheme, "localhost" | "elastos") || rest.contains("://") {
        return Err("a resource uri names one root");
    }
    let mut segments = rest.split('/');
    if !segment_ok(segments.next().unwrap_or("")) {
        return Err("a resource uri names one root");
    }
    if segments.any(|segment| !segment_ok(segment)) {
        return Err("a resource uri stays under its root");
    }
    Ok(())
}

fn segment_ok(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.chars().any(|ch| {
            // Ordinary ElastOS paths use space and ':' (DID segments). Reject
            // control and every other whitespace (tab, newline, …).
            (ch.is_whitespace() && ch != ' ')
                || ch.is_control()
                || matches!(ch, '\\' | '?' | '#' | '%')
        })
}

/// UTF-8 text under the shared control and length rules.
pub fn check_utf8_text(bytes: &[u8]) -> Result<&str, String> {
    let text =
        std::str::from_utf8(bytes).map_err(|_| "the bytes are not utf-8 text".to_string())?;
    if let Some(why) = elastos_frame_rules::control_refusal(text) {
        return Err(why.to_string());
    }
    let max = elastos_frame_rules::MAX_TEXT_BYTES;
    if text.len() > max {
        return Err(format!("a text has at most {max} bytes"));
    }
    Ok(text)
}

/// One call of a service that Home offers: an operation on a resource, with the
/// right to it, and JSON both ways.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub grant: String,
    pub resource: String,
    pub operation: String,
    /// A JSON object.
    pub params: Vec<u8>,
}

/// A call that Home answers when there is something new, and how long the app
/// lets some time pass before it: 0, or longer after Home gave no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct News {
    pub after_ms: u64,
    pub call: Call,
}

impl News {
    /// Only let some time pass, at least a second. The [`Event::News`] after it
    /// is empty.
    ///
    /// [`Event::News`]: crate::Event::News
    pub fn pause(after_ms: u64) -> Self {
        Self {
            after_ms: after_ms.max(1000),
            call: Call {
                grant: String::new(),
                resource: String::new(),
                operation: String::new(),
                params: Vec::new(),
            },
        }
    }
}

/// The most bytes of an answer that [`Bus::call`] takes.
pub const ANSWER_MAX: usize = 512 * 1024;

/// What a file the person handed over is read by. Its real name stays in Home.
pub const SHARED_FILE: &str = "localhost://picker/selection";

pub trait Bus {
    fn request_grant<'a>(
        &'a mut self,
        resource: &'a str,
        actions: &'a [&'a str],
        reason: &'a str,
    ) -> impl Future<Output = Result<Grant, HostError>> + 'a;

    fn read_bytes<'a>(
        &'a mut self,
        grant: &'a str,
        max_bytes: usize,
    ) -> impl Future<Output = Result<Vec<u8>, HostError>> + 'a;

    /// Call a service of Home. The answer is the service's own JSON. The call
    /// holds nothing of the app, so it can go on beside other work: see
    /// [`App::news`](crate::App::news).
    fn call(&mut self, call: Call) -> impl Future<Output = Result<Vec<u8>, HostError>> + 'static;

    fn present<'a>(
        &'a mut self,
        document: &'a Document,
    ) -> impl Future<Output = Result<(), HostError>> + 'a;

    /// How many screens this app has shown. The loop sees by it that the app
    /// showed one by itself, which is then not the one that the loop knows.
    fn screens(&self) -> u64 {
        0
    }

    /// What the person did on a screen that this app has replaced since, once.
    /// The loop brings it to [`App::late`](crate::App::late).
    fn late(&mut self) -> Vec<crate::Event> {
        Vec::new()
    }

    /// Run one of the app's own parts on `input`. Before the first one the app
    /// checks all of them itself, see [`parts`](crate::parts), and it asks Home to
    /// run exactly the bytes that it checked. Home checks them too.
    fn run_part<'a>(
        &'a mut self,
        name: &'a str,
        input: &'a [u8],
    ) -> impl Future<Output = Result<Vec<u8>, HostError>> + 'a;

    /// Home shows the person their contacts. They choose one, or nobody. The app
    /// gets no right to write to them with that.
    fn choose_person<'a>(
        &'a mut self,
        reason: &'a str,
    ) -> impl Future<Output = Result<Person, MessageError>> + 'a {
        let _ = reason;
        async { not_made_for_messages() }
    }

    /// The person of a conversation that this app kept. `Rejected`: nobody that
    /// this app knows, or no contact any more.
    fn person_again<'a>(
        &'a mut self,
        conversation: &'a str,
    ) -> impl Future<Output = Result<Person, MessageError>> + 'a {
        let _ = conversation;
        async { not_made_for_messages() }
    }

    /// Sends a message to the person of this conversation, with the right to
    /// send. An ID says that Home has stored the message and takes care of it.
    /// What becomes of it comes as [`MessageEvent::Changed`].
    fn send_message<'a>(
        &'a mut self,
        conversation: &'a str,
        grant: &'a str,
        body: &'a str,
        attachments: &'a [String],
    ) -> impl Future<Output = Result<String, MessageError>> + 'a {
        let _ = (conversation, grant, body, attachments);
        async { not_made_for_messages() }
    }

    /// What became of a message of this app, also of one from an earlier start,
    /// with the right to receive.
    fn message_state<'a>(
        &'a mut self,
        grant: &'a str,
        message: &'a str,
    ) -> impl Future<Output = Result<Delivery, MessageError>> + 'a {
        let _ = (grant, message);
        async { not_made_for_messages() }
    }

    /// The person has this message in front of them now. Its sender hears so,
    /// with the right to tell.
    fn message_shown<'a>(
        &'a mut self,
        grant: &'a str,
        message: &'a str,
    ) -> impl Future<Output = Result<(), MessageError>> + 'a {
        let _ = (grant, message);
        async { not_made_for_messages() }
    }

    /// The next message, or news about one of the app's own. The loop asks for
    /// it by itself, see [`App::messages`](crate::App::messages).
    fn next_message(
        &mut self,
        grant: &str,
    ) -> impl Future<Output = Result<MessageEvent, MessageError>> + 'static {
        let _ = grant;
        async { not_made_for_messages() }
    }

    /// Let some time pass. Like a call, it can go on beside other work.
    fn sleep(&mut self, ms: u64) -> impl Future<Output = ()> + 'static;

    /// The app's own clock. It starts at 0 and moves only while the app sleeps,
    /// so it is neither the time of day nor a way to measure work.
    fn now_ms(&self) -> u64;
    fn random_fill(&mut self, len: u32) -> Vec<u8>;
    fn runtime_info(&self) -> RuntimeInfo;
    fn identity_context(&self) -> IdentityContext;

    /// The person of this start, by a name that is good for this app and this
    /// start alone. Empty in an app that sells nothing.
    fn pass_holder(&self) -> String;

    /// Ask Home whether the person holds the item that this app sells. `nonce`
    /// is the app's own fresh challenge, 16 to 64 random bytes. The app names
    /// `elastos:access@0.1` and the item in its `capsule.json`.
    fn pass_proof<'a>(
        &'a mut self,
        nonce: &'a [u8],
    ) -> impl Future<Output = Result<PassProof, HostError>> + 'a;
}
