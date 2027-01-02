//! How a request to be a contact ends.
use super::{CollaborationDiscoveryService, ProfileContactRequestRefusal};
use crate::collaboration_contact_store::{
    CollaborationContactRelationship, CollaborationContactStore,
};

/// The result of asking to add someone by their Profile DID. Every variant is
/// a success for the caller: the request is queued, or nothing needs sending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProfileContactRequestOutcome {
    /// A new request is queued; the outbox delivers it through the relay.
    Requested,
    /// An unexpired, undecided request to this Profile already exists.
    AlreadyRequested,
    /// The Profile is already an accepted contact.
    AlreadyContact { conversation_id: String },
    /// A contact whose new key waits for the digits.
    OnHold,
    /// They already asked; the answer belongs in Inbox, keyed by this hash.
    PendingFromThem { request_hash: String },
    /// The DID is this Home's own Profile.
    OwnProfile,
}

impl ProfileContactRequestOutcome {
    /// The `status` field of the gateway response.
    pub(crate) fn status(&self) -> &'static str {
        match self {
            Self::Requested => "requested",
            Self::AlreadyRequested => "already_requested",
            Self::AlreadyContact { .. } => "already_contact",
            Self::OnHold => "on_hold",
            Self::PendingFromThem { .. } => "pending_from_them",
            Self::OwnProfile => "own_profile",
        }
    }
}

impl CollaborationDiscoveryService {
    /// The outcome when this Home's own records already settle a request to
    /// this Profile, whatever the Community node can deliver.
    pub(super) fn known_profile_contact(
        &self,
        store: &CollaborationContactStore,
        recipient_profile_did: &str,
        now: u64,
    ) -> anyhow::Result<Option<ProfileContactRequestOutcome>> {
        Ok(
            match store
                .read_only_snapshot()?
                .relationship_with(recipient_profile_did, now)?
            {
                CollaborationContactRelationship::OwnProfile => {
                    Some(ProfileContactRequestOutcome::OwnProfile)
                }
                CollaborationContactRelationship::OnHold { .. } => {
                    Some(ProfileContactRequestOutcome::OnHold)
                }
                CollaborationContactRelationship::Contact { conversation_id } => {
                    Some(ProfileContactRequestOutcome::AlreadyContact { conversation_id })
                }
                CollaborationContactRelationship::PendingFromThem { request_hash } => {
                    Some(ProfileContactRequestOutcome::PendingFromThem { request_hash })
                }
                CollaborationContactRelationship::Requested => {
                    Some(ProfileContactRequestOutcome::AlreadyRequested)
                }
                CollaborationContactRelationship::Blocked => {
                    return Err(ProfileContactRequestRefusal::Blocked.into())
                }
                CollaborationContactRelationship::None
                | CollaborationContactRelationship::Removed { .. }
                | CollaborationContactRelationship::Declined => None,
            },
        )
    }

    /// The same for a contact, on hold or not: nothing is asked of them, so
    /// Community has no part in it.
    pub(super) fn accepted_profile_contact(
        &self,
        store: &CollaborationContactStore,
        recipient_profile_did: &str,
        now: u64,
    ) -> anyhow::Result<Option<ProfileContactRequestOutcome>> {
        use ProfileContactRequestOutcome::{AlreadyContact, OnHold};
        let known = self.known_profile_contact(store, recipient_profile_did, now)?;
        Ok(known.filter(|outcome| matches!(outcome, AlreadyContact { .. } | OnHold)))
    }
}
