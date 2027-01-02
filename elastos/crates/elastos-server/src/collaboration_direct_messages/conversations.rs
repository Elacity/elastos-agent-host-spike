//! The direct conversations that Chat lists.

use super::*;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct DirectConversationSummary {
    pub(crate) conversation_id: String,
    pub(crate) display_name: String,
    /// True once the relationship ended. The conversation stays listed —
    /// history is readable per the declared policy — but composing stops.
    pub(crate) removed: bool,
    /// The contact waits with a new key that nobody here has confirmed.
    /// Composing stops too, so `removed` is set with it. Released Chat pages
    /// refuse a field that they do not know, so it is there only then.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) on_hold: bool,
    /// A message arrived that this person has not opened yet.
    pub(crate) unread: bool,
    /// The newest message, for a list that shows it. Only when asked for:
    /// released Chat pages refuse a field that they do not know.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last: Option<DirectLastMessage>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct DirectLastMessage {
    /// Its beginning, on one line.
    pub(crate) text: String,
    pub(crate) created_at: u64,
    pub(crate) outgoing: bool,
    #[serde(skip)]
    pub(super) order_at: super::Place,
}

impl CollaborationDirectMessageService {
    pub(crate) fn conversation_summaries(
        &self,
        contact_store: &crate::collaboration_contact_store::CollaborationContactStore,
    ) -> Result<Vec<DirectConversationSummary>, DirectApiError> {
        let snapshot = contact_store
            .snapshot()
            .map_err(|_| DirectApiError::Internal)?;
        let mut conversations = snapshot
            .contacts()
            .iter()
            .map(|contact| DirectConversationSummary {
                conversation_id: contact.conversation_id().to_string(),
                display_name: contact.remote_display_name().to_string(),
                removed: false,
                on_hold: false,
                unread: false,
                last: None,
            })
            .collect::<Vec<_>>();
        // What was said stays readable while the contact waits for a proof of
        // their new key. Nothing can be written: they are not in `contacts`.
        conversations.extend(
            snapshot
                .on_hold()
                .iter()
                .map(|contact| DirectConversationSummary {
                    conversation_id: contact.conversation_id().to_string(),
                    display_name: contact.remote_display_name().to_string(),
                    removed: true,
                    on_hold: true,
                    unread: false,
                    last: None,
                }),
        );
        match DECLARED_DIRECT_HISTORY_POLICY {
            DirectHistoryPolicy::ReadableAfterRemoval => {
                conversations.extend(snapshot.removed().iter().map(|removed| {
                    DirectConversationSummary {
                        conversation_id: removed.conversation_id().to_string(),
                        display_name: removed.display_name().to_string(),
                        removed: true,
                        on_hold: false,
                        unread: false,
                        last: None,
                    }
                }));
            }
        }
        conversations.sort_by(|left, right| left.conversation_id.cmp(&right.conversation_id));
        Ok(conversations)
    }
}
