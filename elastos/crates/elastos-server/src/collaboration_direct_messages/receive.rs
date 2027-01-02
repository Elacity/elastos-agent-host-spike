//! What a friend's Home may ask of this one beside delivering a message: what
//! it takes, and to keep a part of a file. Only the Home of an accepted contact
//! gets an answer, and every refusal reads the same.

use super::app_inbox::verified_device;
use super::content::DirectFile;
use super::*;
use serde_json::{json, Value};

/// Which fields of a message this Home takes. A Home that does not know the
/// question reads the plain form only.
pub(crate) const ABLE_OP: &str = "able";
pub(crate) const FILE_PART_OP: &str = "file_part";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AbleQuestion {
    pub(super) op: String,
    pub(super) to: String,
    pub(super) from: String,
}

/// One part of a file. Without `index` and `bytes` it asks which part is next.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FilePart {
    pub(super) op: String,
    pub(super) to: String,
    pub(super) from: String,
    /// The request id of the message that names the file.
    pub(super) message: String,
    pub(super) file: DirectFile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) index: Option<u32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(super) bytes: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FileAnswer {
    pub(super) status: String,
    pub(super) next: u32,
}

impl DirectMessageStore {
    /// Whether this message is here already, or was here until the person
    /// deleted it. A friend's Home signs a waiting message again after a day,
    /// and the second envelope can come although the first one arrived. This
    /// Home may also have stopped after it stored the message and before it
    /// stored the receipt. So a yes comes only once what was found lasts.
    pub(super) fn has_message_of(
        &self,
        message: &CollaborationMessage,
        content: &DirectMessageContent,
    ) -> anyhow::Result<bool> {
        let state = self.load()?;
        let messages = state.as_ref().map_or(&[][..], |state| &state.messages);
        let found = self.already_received(messages, message, content)?;
        if found {
            self.confirm()?;
        }
        Ok(found)
    }

    /// Asked again under the lock that writes: a message and the same one signed
    /// anew can come together. Only the same words are the same message, also when
    /// the person deleted it. Anything else under this name is stored as a message
    /// of its own.
    pub(super) fn already_received(
        &self,
        messages: &[StoredMessage],
        message: &CollaborationMessage,
        content: &DirectMessageContent,
    ) -> anyhow::Result<bool> {
        let notes = self.notes()?;
        if notes.is_deleted(&message.conversation_id, content, true) {
            return Ok(true);
        }
        for entry in messages.iter().filter(|entry| entry.incoming) {
            let (_, known) = stored_message(entry)?;
            if known.sender_profile_did == message.sender_profile_did
                && known.conversation_id == message.conversation_id
                && DirectMessageContent::of(&known)?.says_the_same(content)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The stored envelope of this message, when Home stopped before it stored the
    /// receipt. It comes after the person was told, so perhaps nobody told them. A
    /// message that they deleted stays quiet.
    pub(super) fn taken_in_halfway(
        &self,
        message: &CollaborationMessage,
        content: &DirectMessageContent,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        let deleted = self
            .notes()?
            .is_deleted(&message.conversation_id, content, true);
        let Some(state) = self.load()?.filter(|_| !deleted) else {
            return Ok(None);
        };
        for entry in state.messages.iter().filter(|entry| entry.incoming) {
            let (hash, known) = stored_message(entry)?;
            let same = known.sender_profile_did == message.sender_profile_did
                && known.conversation_id == message.conversation_id
                && DirectMessageContent::of(&known)?.says_the_same(content);
            if same {
                let mut receipts = state.receipts.iter();
                let told = receipts.any(|receipt| receipt.message_envelope_sha256 == hash);
                return match told {
                    true => Ok(None),
                    false => decode(&entry.envelope, "direct message").map(Some),
                };
            }
        }
        Ok(None)
    }
}

impl CollaborationDirectMessageService {
    pub(super) async fn answer_friends_home(&self, request: Value, source_device: &str) -> Value {
        let answer = if request["op"] == ABLE_OP {
            self.say_what_it_takes(request, source_device)
        } else {
            self.keep_file_part(request, source_device).await
        };
        answer.unwrap_or_else(|error| {
            tracing::debug!(%error, "a question of a friend's Home is refused");
            json!({"status": "error"})
        })
    }

    fn say_what_it_takes(&self, request: Value, source_device: &str) -> anyhow::Result<Value> {
        let question: AbleQuestion = serde_json::from_value(request)?;
        self.friends_context(&question.to, &question.from, source_device)?;
        Ok(json!({"status": "ok", "takes": ["written_at", "place", "reply_to", "files"]}))
    }

    async fn keep_file_part(&self, request: Value, source_device: &str) -> anyhow::Result<Value> {
        let part: FilePart = serde_json::from_value(request)?;
        let (store, conversation) = self.friends_context(&part.to, &part.from, source_device)?;
        part.file.check()?;
        anyhow::ensure!(
            part.index.is_some() != part.bytes.is_empty(),
            "a part of a file has a number and bytes"
        );
        let bytes = decode(&part.bytes, "chat file part")?;
        let next = tokio::task::spawn_blocking(move || {
            let given = part.index.map(|index| (index, bytes.as_slice()));
            store.keep_part(&conversation, &part.message, &part.file, given, now_ts())
        })
        .await??;
        Ok(json!(FileAnswer {
            status: "ok".to_string(),
            next,
        }))
    }

    /// The message store of the person who is asked for, and the conversation
    /// with whoever asks, if both accepted each other and this is their Home.
    fn friends_context(
        &self,
        to: &str,
        from: &str,
        source_device: &str,
    ) -> anyhow::Result<(Arc<DirectMessageStore>, String)> {
        let context = self.context(to, now_ts())?;
        let device =
            verified_device(&context, from).map_err(|(_, reason)| anyhow::anyhow!("{reason}"))?;
        anyhow::ensure!(
            device == source_device,
            "this is not the Home of the contact"
        );
        let contacts = context.contact_store.snapshot()?;
        let contact = contacts
            .contacts()
            .iter()
            .find(|contact| contact.remote_profile_did() == from)
            .ok_or_else(|| anyhow::anyhow!("this person is no contact"))?;
        self.heard_from(contact.conversation_id());
        Ok((
            context.message_store.clone(),
            contact.conversation_id().to_string(),
        ))
    }
}

#[cfg(all(test, unix))]
#[path = "restart_tests.rs"]
mod restart_tests;
