//! A host double for native tests of UI state and refusals.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;

use elastos_frame_rules::action_refusal;

use crate::host::{
    check_rooted_uri, check_utf8_text, Bus, Call, Grant, HostError, IdentityContext, PassProof,
    RuntimeInfo, SHARED_FILE,
};
use crate::messages::{Delivery, MessageError, MessageEvent, Person, MESSAGE};
use crate::ui::{Block, Document};

#[derive(Clone, Debug, Default)]
pub struct FakeHost {
    pub now: u64,
    pub random: Vec<u8>,
    pub info: RuntimeInfo,
    pub identity: IdentityContext,
    pub bytes: Vec<u8>,
    pub deny_grants: bool,
    pub deny_present: bool,
    /// Rights that have ended: a picture that uses one is refused.
    pub ended: Vec<String>,
    /// What each part of the app answers.
    pub parts: BTreeMap<String, Vec<u8>>,
    /// What the calls of each operation are answered with, in this order. A call
    /// that finds nothing here stays open.
    pub answers: BTreeMap<String, VecDeque<Result<Vec<u8>, HostError>>>,
    /// Every call the app made.
    pub calls: Vec<Call>,
    /// Home's answers about the pass, in this order. After them Home says no.
    pub passes: VecDeque<Result<PassProof, HostError>>,
    pub pass_holder: String,
    /// The contacts of the person. They choose the first one, or nobody.
    pub contacts: Vec<Person>,
    /// What comes to the app next. After that the app waits.
    pub messages: VecDeque<Result<MessageEvent, MessageError>>,
    /// Every message that the app sent: the conversation and the text. The IDs
    /// are "sent-0" and so on.
    pub sent: Vec<(String, String)>,
    /// What became of these. The others wait.
    pub delivery: BTreeMap<String, Delivery>,
    /// The messages that the app called shown.
    pub shown: Vec<String>,
    grants: Vec<Grant>,
    presented: Vec<Document>,
}

/// Run a future of the app against [`FakeHost`], which answers at once.
pub fn drive<T>(future: impl Future<Output = T>) -> T {
    use std::task::{Context, Poll};
    let mut future = std::pin::pin!(future);
    let mut context = Context::from_waker(std::task::Waker::noop());
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("the app waits for something that FakeHost does not give"),
    }
}

impl FakeHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn grants(&self) -> &[Grant] {
        &self.grants
    }

    /// The person chose a file: the grant for an [`Event::FilePicked`](crate::Event).
    pub fn hand_over_a_file(&mut self) -> String {
        let id = format!("shared-file:{}", self.grants.len());
        self.grants.push(Grant {
            id: id.clone(),
            resource: SHARED_FILE.into(),
            actions: vec!["read".into()],
            expires_at_ms: None,
        });
        id
    }

    pub fn presented(&self) -> &[Document] {
        &self.presented
    }
}

impl Bus for FakeHost {
    fn request_grant<'a>(
        &'a mut self,
        resource: &'a str,
        actions: &'a [&'a str],
        reason: &'a str,
    ) -> impl Future<Output = Result<Grant, HostError>> + 'a {
        std::future::ready(self.grant(resource, actions, reason))
    }

    fn read_bytes<'a>(
        &'a mut self,
        grant: &'a str,
        max_bytes: usize,
    ) -> impl Future<Output = Result<Vec<u8>, HostError>> + 'a {
        std::future::ready(self.read(grant, max_bytes))
    }

    fn call(&mut self, call: Call) -> impl Future<Output = Result<Vec<u8>, HostError>> + 'static {
        let answer = self.answer(&call);
        self.calls.push(call);
        async move {
            match answer {
                Some(answer) => answer,
                None => std::future::pending().await,
            }
        }
    }

    fn sleep(&mut self, ms: u64) -> impl Future<Output = ()> + 'static {
        self.now += ms;
        std::future::ready(())
    }

    fn present<'a>(
        &'a mut self,
        document: &'a Document,
    ) -> impl Future<Output = Result<(), HostError>> + 'a {
        std::future::ready(self.show(document))
    }

    fn screens(&self) -> u64 {
        self.presented.len() as u64
    }

    fn run_part<'a>(
        &'a mut self,
        name: &'a str,
        _input: &'a [u8],
    ) -> impl Future<Output = Result<Vec<u8>, HostError>> + 'a {
        let answer = self.parts.get(name).cloned();
        let missing = || HostError::NotFound(format!("the app has no part named {name}"));
        std::future::ready(answer.ok_or_else(missing))
    }

    fn now_ms(&self) -> u64 {
        self.now
    }

    fn random_fill(&mut self, len: u32) -> Vec<u8> {
        let mut out = self.random.clone();
        out.resize(len as usize, 0);
        out
    }

    fn runtime_info(&self) -> RuntimeInfo {
        self.info.clone()
    }

    fn identity_context(&self) -> IdentityContext {
        self.identity.clone()
    }

    fn pass_holder(&self) -> String {
        self.pass_holder.clone()
    }

    fn pass_proof<'a>(
        &'a mut self,
        _nonce: &'a [u8],
    ) -> impl Future<Output = Result<PassProof, HostError>> + 'a {
        let no = || HostError::Denied("this person does not hold the paid item".into());
        std::future::ready(self.passes.pop_front().unwrap_or_else(|| Err(no())))
    }

    async fn choose_person<'a>(&'a mut self, _reason: &'a str) -> Result<Person, MessageError> {
        let nobody = || MessageError::NoCapability("the person chose nobody".into());
        self.contacts.first().cloned().ok_or_else(nobody)
    }

    async fn person_again<'a>(&'a mut self, conversation: &'a str) -> Result<Person, MessageError> {
        self.contact(conversation).cloned()
    }

    async fn send_message<'a>(
        &'a mut self,
        conversation: &'a str,
        grant: &'a str,
        body: &'a str,
        _attachments: &'a [String],
    ) -> Result<String, MessageError> {
        self.may(grant, crate::messages::MAY_SEND)?;
        self.contact(conversation)?;
        self.sent.push((conversation.into(), body.into()));
        Ok(format!("sent-{}", self.sent.len() - 1))
    }

    async fn message_state<'a>(
        &'a mut self,
        grant: &'a str,
        message: &'a str,
    ) -> Result<Delivery, MessageError> {
        self.may(grant, crate::messages::MAY_RECEIVE)?;
        let known = (0..self.sent.len()).any(|number| message == format!("sent-{number}"));
        let state = self.delivery.get(message).cloned();
        let unknown = || MessageError::Rejected("Home knows no such message of this app".into());
        known
            .then(|| state.unwrap_or(Delivery::Waiting))
            .ok_or_else(unknown)
    }

    async fn message_shown<'a>(
        &'a mut self,
        grant: &'a str,
        message: &'a str,
    ) -> Result<(), MessageError> {
        self.may(grant, crate::messages::MAY_TELL)?;
        self.shown.push(message.into());
        Ok(())
    }

    fn next_message(
        &mut self,
        grant: &str,
    ) -> impl Future<Output = Result<MessageEvent, MessageError>> + 'static {
        let may = self.may(grant, crate::messages::MAY_RECEIVE);
        let next = may.map_or_else(|why| Some(Err(why)), |()| self.messages.pop_front());
        async move {
            match next {
                Some(next) => next,
                None => std::future::pending().await,
            }
        }
    }
}

impl FakeHost {
    /// Whether this grant is the right that a call about messages needs.
    fn may(&self, grant: &str, resource: &str) -> Result<(), MessageError> {
        let is = |held: &&Grant| {
            held.id == grant && held.resource == resource && held.actions == [MESSAGE]
        };
        let missing = || MessageError::NoCapability("this is no right for that".into());
        self.grants.iter().find(is).map(|_| ()).ok_or_else(missing)
    }

    fn contact(&self, conversation: &str) -> Result<&Person, MessageError> {
        let mut contacts = self.contacts.iter();
        let nobody = || MessageError::Rejected("this person is not one of your contacts".into());
        contacts
            .find(|person| person.conversation == conversation)
            .ok_or_else(nobody)
    }

    fn grant(
        &mut self,
        resource: &str,
        actions: &[&str],
        reason: &str,
    ) -> Result<Grant, HostError> {
        check_rooted_uri(resource).map_err(|why| HostError::Invalid(why.to_string()))?;
        check_utf8_text(reason.as_bytes()).map_err(HostError::Invalid)?;
        let bad = actions.is_empty() || actions.iter().any(|act| action_refusal(act).is_some());
        if bad {
            let why = "an action has 1 to 64 bytes from [a-z0-9._-]";
            return Err(HostError::Invalid(why.to_string()));
        }
        if self.deny_grants {
            return Err(HostError::Denied("the host refused the grant".to_string()));
        }
        let grant = Grant {
            id: format!("g{}", self.grants.len()),
            resource: resource.to_string(),
            actions: actions.iter().map(|act| (*act).to_string()).collect(),
            expires_at_ms: None,
        };
        self.grants.push(grant.clone());
        Ok(grant)
    }

    fn answer(&mut self, call: &Call) -> Option<Result<Vec<u8>, HostError>> {
        if !self.grants.iter().any(|held| held.id == call.grant) {
            return Some(Err(HostError::Denied("the grant is not held".to_string())));
        }
        self.answers.get_mut(&call.operation)?.pop_front()
    }

    fn read(&self, grant: &str, max_bytes: usize) -> Result<Vec<u8>, HostError> {
        let Some(held) = self.grants.iter().find(|held| held.id == grant) else {
            return Err(HostError::Denied("the grant is not held".to_string()));
        };
        if !held.actions.iter().any(|act| act == "read") {
            return Err(HostError::Denied(
                "the grant does not allow read".to_string(),
            ));
        }
        if max_bytes == 0 {
            return Err(HostError::Invalid(
                "a read names a positive byte cap".to_string(),
            ));
        }
        if self.bytes.len() > max_bytes {
            return Err(HostError::Invalid(
                "the read is over its byte cap".to_string(),
            ));
        }
        Ok(self.bytes.clone())
    }

    fn show(&mut self, document: &Document) -> Result<(), HostError> {
        if document.blocks().is_empty() || self.deny_present {
            return Err(HostError::Denied(
                "the host refused the document".to_string(),
            ));
        }
        let gone = |block: &Block| matches!(block, Block::Picture { grant, .. } if self.ended.contains(grant));
        if document.blocks().iter().any(gone) {
            return Err(HostError::Denied("the grant is closed".to_string()));
        }
        self.presented.push(document.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{check_rooted_uri, check_utf8_text};

    #[test]
    fn fake_host_denies_grant_read_and_present() {
        assert!(check_rooted_uri("localhost://Users/self/note.txt").is_ok());
        assert!(check_rooted_uri("elastos://namespace/item").is_ok());
        for uri in [
            "https://example",
            "localhost://",
            "localhost://Users/../x",
            "nope",
        ] {
            assert!(check_rooted_uri(uri).is_err(), "{uri}");
        }
        assert_eq!(check_utf8_text(b"ok\n\t").unwrap(), "ok\n\t");
        assert!(check_utf8_text(&[0xff]).is_err());
        assert!(check_utf8_text(&[0x01]).is_err());

        let mut host = FakeHost::new();
        assert!(drive(host.request_grant("https://example", &["read"], "show")).is_err());
        assert!(host.grants().is_empty());
        host.deny_grants = true;
        let note = "localhost://Users/note";
        assert!(drive(host.request_grant(note, &["read"], "show")).is_err());
        host.deny_grants = false;
        let grant = drive(host.request_grant(note, &["read"], "show")).unwrap();
        host.bytes = b"abcd".to_vec();
        assert!(drive(host.read_bytes("missing", 4)).is_err());
        assert!(drive(host.read_bytes(&grant.id, 3)).is_err());
        assert_eq!(drive(host.read_bytes(&grant.id, 4)).unwrap(), b"abcd");
        assert!(drive(host.present(&Document::new())).is_err());
        let mut document = Document::new();
        document.push(Block::Rule).unwrap();
        host.deny_present = true;
        assert!(drive(host.present(&document)).is_err());
        assert!(host.presented().is_empty());
        host.deny_present = false;
        drive(host.present(&document)).unwrap();
        assert_eq!(host.presented().len(), 1);
        host.now = 9;
        host.random = vec![1, 2];
        assert_eq!(host.now_ms(), 9);
        assert_eq!(host.random_fill(3), vec![1, 2, 0]);
    }

    #[test]
    fn rooted_uri_allows_space_and_colon_segments() {
        for uri in [
            "localhost://Users/alice/Documents/My Report.md",
            "localhost://WebSpaces/Cloud Drive/Project X/file.pdf",
            "localhost://ElastOS/Documents/did:key:z6Mkexample",
            "elastos://did/did:key:z6Mkexample",
        ] {
            assert!(check_rooted_uri(uri).is_ok(), "{uri}");
        }
        for uri in [
            "localhost://Users/alice/Documents/My\tReport.md",
            "localhost://Users/alice/Documents/My\nReport.md",
            "localhost://Users/alice/a%20b",
            "localhost://Users/alice/a?b",
            "localhost://Users/alice/a#b",
            "localhost://Users/alice/a\\b",
        ] {
            assert!(check_rooted_uri(uri).is_err(), "{uri}");
        }
    }

    #[test]
    fn fake_host_read_requires_read_action_and_positive_cap() {
        let mut host = FakeHost::new();
        let note = "localhost://Users/note";
        let write_only = drive(host.request_grant(note, &["write"], "save")).unwrap();
        host.bytes = b"abcd".to_vec();
        assert!(matches!(
            drive(host.read_bytes(&write_only.id, 4)),
            Err(HostError::Denied(_))
        ));
        let read_grant = drive(host.request_grant(note, &["read"], "show")).unwrap();
        assert!(matches!(
            drive(host.read_bytes(&read_grant.id, 0)),
            Err(HostError::Invalid(_))
        ));
        assert_eq!(drive(host.read_bytes(&read_grant.id, 4)).unwrap(), b"abcd");
    }

    #[test]
    fn check_utf8_text_refuses_over_max_text_bytes() {
        let over = vec![b'a'; elastos_frame_rules::MAX_TEXT_BYTES + 1];
        let err = check_utf8_text(&over).unwrap_err();
        assert!(err.contains("at most"), "{err}");
        assert!(err.contains("bytes"), "{err}");
    }
}
