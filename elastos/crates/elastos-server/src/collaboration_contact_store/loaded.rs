//! What the contact files hold once they are read and verified, and the
//! contacts that follow from it.

use super::*;
use crate::collaboration_discovery_runtime::ProfileContactRequestRefusal;
use elastos_common::collaboration_protocol::MAX_COLLABORATION_CLOCK_SKEW_SECS;

/// The files of one person, verified.
pub(super) struct LoadedState {
    /// The v1 file, verified by exactly the v1 rules.
    pub(super) state: ContactStoreState,
    /// The sibling file for chains addressed by Profile DID.
    pub(super) profile_state: ProfileContactStoreState,
    /// The file that says which key speaks for whom.
    pub(super) identity_keys: IdentityKeyStoreState,
    pub(super) advertisements: HashMap<String, VerifiedCollaborationDiscoveryAdvertisement>,
    pub(super) requests: HashMap<String, VerifiedCollaborationContactRequest>,
    pub(super) decisions: HashMap<String, VerifiedCollaborationContactDecisionReceipt>,
    pub(super) profile_requests: HashMap<String, VerifiedCollaborationProfileContactRequest>,
    /// Receipt and deciding Profile per request hash addressed by DID.
    pub(super) profile_decisions: HashMap<
        String,
        (
            VerifiedCollaborationContactDecisionReceipt,
            VerifiedCollaborationProfileDocument,
        ),
    >,
    pub(super) revoked_request_hashes: HashSet<String>,
    /// Verified head per accepted Profile DID, with the device that delivered
    /// it and is therefore the contact's current delivery endpoint. Both
    /// files together.
    pub(super) accepted_profile_heads:
        HashMap<String, (VerifiedCollaborationProfileDocument, String)>,
    /// Verified removed relationship per remote Profile DID, both files.
    pub(super) removed_contacts: HashMap<String, LoadedRemovedContact>,
}

#[derive(Clone)]
pub(super) struct LoadedRemovedContact {
    pub(super) revocation: VerifiedCollaborationContactRevocation,
    pub(super) removed_by_local: bool,
    pub(super) revocation_settled: bool,
}

/// Only compare a request with actions by its sender. The other Home's
/// clock can be ahead or behind, and either file can hold the acceptance.
fn last_acceptance(loaded: &LoadedState, signer: &str, other: &str) -> Option<u64> {
    let by_id = loaded
        .profile_decisions
        .values()
        .map(|(receipt, _)| receipt);
    loaded
        .decisions
        .values()
        .chain(by_id)
        .filter_map(|receipt| {
            let answer = &receipt.envelope().payload;
            (answer.decision == CollaborationContactDecision::Accepted
                && answer.recipient_profile_did == signer
                && answer.requester_profile_did == other)
                .then_some(answer.decided_at)
        })
        .max()
}

pub(super) fn request_is_over(loaded: &LoadedState, request: &CollaborationMessage) -> bool {
    let sender = &request.sender_profile_did;
    let recipient = &request.recipient.id;
    let incoming = *recipient == loaded.state.binding.local_profile_did;
    let remote = if incoming { sender } else { recipient };
    let removal = loaded.removed_contacts.get(remote);
    if removal.is_some_and(|entry| {
        entry.revocation.revoking_profile_did() == sender
            && entry.revocation.removed_at() >= request.created_at
    }) {
        return true;
    }
    // Keep our outgoing chain while connected. A reply already on its way
    // can still carry the other person's Profile.
    (incoming || removal.is_some())
        && last_acceptance(loaded, sender, recipient).is_some_and(|at| at >= request.created_at)
}

impl CollaborationContactReadSnapshot<'_> {
    pub(crate) fn new_request_time(
        &self,
        remote: &str,
        now: u64,
    ) -> Result<u64, ProfileContactRequestRefusal> {
        let at = self.next_contact_time(remote, now);
        if at > now.saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS) {
            return Err(ProfileContactRequestRefusal::ClockWentBack);
        }
        Ok(at)
    }

    /// A local removal stops going out when we accept. A remote removal
    /// can still arrive again, so the acceptance must be newer than it.
    pub(crate) fn acceptance_time(
        &self,
        remote: &str,
        now: u64,
    ) -> Result<u64, ProfileContactRequestRefusal> {
        let latest = now.saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS);
        let at = self.next_contact_time(remote, now).min(latest);
        let removal = self
            .loaded
            .as_ref()
            .and_then(|state| state.removed_contacts.get(remote));
        let Some(entry) = removal.filter(|entry| !entry.removed_by_local) else {
            return Ok(at);
        };
        let removed = entry.revocation.removed_at();
        if removed >= latest {
            return Err(ProfileContactRequestRefusal::ClockWentBack);
        }
        Ok(at.max(removed + 1))
    }

    /// Keep local actions in order even within one second.
    pub(crate) fn next_contact_time(&self, remote: &str, now: u64) -> u64 {
        let Some(loaded) = &self.loaded else {
            return now;
        };
        let local = &self.store.local_profile_did;
        let listed = loaded.requests.values().map(|r| r.message());
        let by_id = loaded.profile_requests.values().map(|r| r.message());
        let open = listed.chain(by_id).filter_map(|message| {
            let hash = message.envelope_sha256();
            let request = &message.envelope().payload;
            (request.sender_profile_did == *local
                && request.recipient.id == remote
                && !loaded.decisions.contains_key(hash)
                && !loaded.profile_decisions.contains_key(hash)
                && !loaded.revoked_request_hashes.contains(hash))
            .then_some(request.created_at)
        });
        let removed = loaded
            .removed_contacts
            .get(remote)
            .filter(|entry| entry.removed_by_local)
            .map(|entry| entry.revocation.removed_at());
        let last = open
            .chain(last_acceptance(loaded, local, remote))
            .chain(removed)
            .max();
        last.map_or(now, |at| now.max(at.saturating_add(1)))
    }
}

/// The files a load changed to record each person once, not yet written.
#[derive(Clone, Copy, Default)]
pub(super) struct SettledFiles {
    pub(super) v1: bool,
    pub(super) sibling: bool,
}

impl SettledFiles {
    pub(super) fn any(self) -> bool {
        self.v1 || self.sibling
    }
}

/// One freshly verified protected read for a single presentation response.
/// It borrows its exact scoped store and supplies no mutation or send authority.
pub(crate) struct CollaborationContactReadSnapshot<'a> {
    pub(super) store: &'a CollaborationContactStore,
    pub(super) loaded: Option<LoadedState>,
    pub(super) blocked: blocked::Blocked,
}

/// One accepted request and its receipt, from either file. The recipient
/// Profile is the advertisement's for a Discovery chain and the Profile
/// delivered with the decision for a chain addressed by DID.
#[derive(Clone)]
pub(super) struct AcceptedChain {
    pub(super) request_hash: String,
    pub(super) network_id: String,
    pub(super) requester: VerifiedCollaborationProfileDocument,
    pub(super) recipient: VerifiedCollaborationProfileDocument,
    pub(super) decided_at: u64,
    /// The chain is in the v1 file.
    pub(super) v1: bool,
    /// One of its Profiles is signed with a key that does not count here.
    pub(super) foreign_key: bool,
}

#[derive(Clone)]
pub(super) struct RemotePresentation {
    pub(super) remote_profile_did: String,
    pub(super) remote_presence_device_did: String,
    pub(super) display_name: String,
    pub(super) handle: Option<String>,
    pub(super) profile_order: ProfileOrder,
    pub(super) decided_at: u64,
    pub(super) request_hash: String,
}

impl RemotePresentation {
    /// Which of one person's accepted Profiles stands: the newest, then the
    /// one accepted last.
    pub(super) fn order(&self) -> (ProfileOrder, u64, &str) {
        (self.profile_order, self.decided_at, &self.request_hash)
    }
}

/// What makes one signed Profile newer than another of the same person: the
/// later identity key, then the later signed update, then the revision. The
/// revision alone does not tell, because a Recovery Kit goes on from the
/// revision it was saved with. The key comes first, because whoever stole the
/// earlier one can sign any time and any revision with it.
pub(crate) type ProfileOrder = (usize, u64, u64);

/// Before every Profile whose key counts.
pub(super) const FOREIGN_KEY: usize = 0;

pub(crate) fn profile_order(profile: &VerifiedCollaborationProfileDocument) -> ProfileOrder {
    let document = profile.document();
    (
        profile.identity_step() + 1,
        document.updated_at,
        document.revision,
    )
}

pub(super) fn accepted_chains(loaded: &LoadedState) -> anyhow::Result<Vec<AcceptedChain>> {
    let foreign_key = |requester: &_, recipient: &_| {
        loaded.identity_keys.conflicts_with(requester)
            || loaded.identity_keys.conflicts_with(recipient)
    };
    let mut chains = Vec::new();
    for (request_hash, decision) in &loaded.decisions {
        if decision.envelope().payload.decision != CollaborationContactDecision::Accepted {
            continue;
        }
        let request = loaded
            .requests
            .get(request_hash)
            .ok_or_else(|| anyhow::anyhow!("accepted discovery request is missing"))?;
        let advertisement = loaded
            .advertisements
            .get(request.advertisement_envelope_sha256())
            .ok_or_else(|| anyhow::anyhow!("accepted discovery advertisement is missing"))?;
        let request_payload = &request.message().envelope().payload;
        chains.push(AcceptedChain {
            request_hash: request_hash.clone(),
            network_id: request_payload.network_id.clone(),
            requester: request.profile().clone(),
            recipient: advertisement.profile().clone(),
            decided_at: decision.envelope().payload.decided_at,
            v1: true,
            foreign_key: foreign_key(request.profile(), advertisement.profile()),
        });
    }
    for (request_hash, (decision, recipient)) in &loaded.profile_decisions {
        if decision.envelope().payload.decision != CollaborationContactDecision::Accepted {
            continue;
        }
        let request = loaded
            .profile_requests
            .get(request_hash)
            .ok_or_else(|| anyhow::anyhow!("accepted Profile contact request is missing"))?;
        let request_payload = &request.message().envelope().payload;
        chains.push(AcceptedChain {
            request_hash: request_hash.clone(),
            network_id: request_payload.network_id.clone(),
            requester: request.profile().clone(),
            recipient: recipient.clone(),
            decided_at: decision.envelope().payload.decided_at,
            v1: false,
            foreign_key: foreign_key(request.profile(), recipient),
        });
    }
    Ok(chains)
}

impl AcceptedChain {
    /// The other side's signed Profile as this chain carries it.
    pub(super) fn remote_profile(
        &self,
        local_profile_did: &str,
    ) -> anyhow::Result<&VerifiedCollaborationProfileDocument> {
        if self.recipient.document().profile_did == local_profile_did {
            Ok(&self.requester)
        } else if self.requester.document().profile_did == local_profile_did {
            Ok(&self.recipient)
        } else {
            anyhow::bail!("accepted discovery chain does not involve the local profile")
        }
    }
}

/// Revision and canonical signed bytes currently known for each accepted
/// contact, taking the retained head when it is newer than the accepted chain.
pub(super) fn current_profile_presentation(
    loaded: &LoadedState,
    local_profile_did: &str,
) -> anyhow::Result<HashMap<String, (u64, String)>> {
    let chains = accepted_chains(loaded)?;
    let mut newest: HashMap<String, (RemotePresentation, &VerifiedCollaborationProfileDocument)> =
        HashMap::new();
    for chain in &chains {
        let remote = remote_presentation(chain, local_profile_did)?;
        if newest
            .get(&remote.remote_profile_did)
            .is_none_or(|(known, _)| remote.order() > known.order())
        {
            let profile = chain.remote_profile(local_profile_did)?;
            newest.insert(remote.remote_profile_did.clone(), (remote, profile));
        }
    }
    newest
        .into_iter()
        .map(|(profile_did, (remote, accepted))| {
            let profile = match loaded.accepted_profile_heads.get(&profile_did) {
                Some((head, _)) if profile_order(head) > remote.profile_order => head,
                _ => accepted,
            };
            let signed = serde_json::to_string(profile.signed_envelope())?;
            Ok((profile_did, (profile.document().revision, signed)))
        })
        .collect()
}

/// The removed set: every ended pair, named from the same signed presentation
/// path the live contacts use — the retained head first, else the newest
/// chain presentation. Removal must not orphan the name.
pub(super) fn derive_removed_contacts(
    loaded: &LoadedState,
    local_profile_did: &str,
) -> anyhow::Result<Vec<CollaborationRemovedContact>> {
    let mut grouped: HashMap<String, Vec<RemotePresentation>> = HashMap::new();
    for chain in accepted_chains(loaded)? {
        let remote = remote_presentation(&chain, local_profile_did)?;
        if loaded
            .removed_contacts
            .contains_key(&remote.remote_profile_did)
        {
            grouped
                .entry(remote.remote_profile_did.clone())
                .or_default()
                .push(remote);
        }
    }
    let mut removed = Vec::new();
    for (remote_profile_did, entry) in &loaded.removed_contacts {
        let Some(candidates) = grouped.remove(remote_profile_did) else {
            anyhow::bail!("removed relationship has no signed acceptance chain");
        };
        let winner = choose_remote_presentation(candidates)?;
        let (display_name, handle, endpoint) =
            match loaded.accepted_profile_heads.get(remote_profile_did) {
                Some((verified, device_did)) if profile_order(verified) > winner.profile_order => (
                    verified.document().display_name.clone(),
                    verified.document().handle.clone(),
                    device_did.clone(),
                ),
                _ => (
                    winner.display_name.clone(),
                    winner.handle.clone(),
                    winner.remote_presence_device_did.clone(),
                ),
            };
        removed.push(CollaborationRemovedContact {
            remote_profile_did: remote_profile_did.clone(),
            remote_presence_device_did: endpoint,
            display_name,
            handle,
            conversation_id: stable_direct_conversation_id(
                &entry.revocation.message().envelope().payload.network_id,
                local_profile_did,
                remote_profile_did,
            )?,
            removed_at: entry.revocation.removed_at(),
            removed_by_local: entry.removed_by_local,
        });
    }
    removed.sort_by(|left, right| left.remote_profile_did.cmp(&right.remote_profile_did));
    Ok(removed)
}

/// The contacts this Home writes to and reads from.
pub(super) fn derive_contacts(
    loaded: &LoadedState,
    local_profile_did: &str,
) -> anyhow::Result<Vec<CollaborationAcceptedContact>> {
    let mut accepted = derive_accepted(loaded, local_profile_did)?;
    accepted.retain(|contact| {
        !loaded
            .identity_keys
            .is_on_hold(contact.remote_profile_did())
    });
    Ok(accepted)
}

/// Every contact, also those whose new key waits for a proof.
pub(super) fn derive_accepted(
    loaded: &LoadedState,
    local_profile_did: &str,
) -> anyhow::Result<Vec<CollaborationAcceptedContact>> {
    let mut grouped: HashMap<String, Vec<RemotePresentation>> = HashMap::new();
    let mut accepted_local: HashMap<String, ProfileOrder> = HashMap::new();
    for chain in accepted_chains(loaded)? {
        let remote = remote_presentation(&chain, local_profile_did)?;
        // A removed pair keeps its signed chain as history but is no longer a
        // contact: it surfaces through the removed set instead, and every
        // messaging path keyed on contacts() goes dark with it.
        if loaded
            .removed_contacts
            .contains_key(&remote.remote_profile_did)
        {
            continue;
        }
        // The other side of the contact is this Home. The contact's own store
        // goes by the newest of these too (`RemotePresentation::order`).
        let local = profile_order(chain.remote_profile(&remote.remote_profile_did)?);
        let accepted = accepted_local
            .entry(remote.remote_profile_did.clone())
            .or_insert(local);
        *accepted = local.max(*accepted);
        grouped
            .entry(stable_direct_conversation_id(
                &chain.network_id,
                &chain.requester.document().profile_did,
                &chain.recipient.document().profile_did,
            )?)
            .or_default()
            .push(remote);
    }

    let mut contacts = Vec::new();
    for (conversation_id, candidates) in grouped {
        let added_at = candidates
            .iter()
            .map(|candidate| candidate.decided_at)
            .max()
            .expect("contact candidates exist");
        let winner = choose_remote_presentation(candidates)?;
        // A retained head that is newer than the accepted chain supersedes the
        // name, handle, and delivery endpoint without changing the contact
        // identity or the stable conversation ID.
        let (display_name, handle, endpoint) = match loaded
            .accepted_profile_heads
            .get(&winner.remote_profile_did)
        {
            Some((verified, device_did)) if profile_order(verified) > winner.profile_order => (
                verified.document().display_name.clone(),
                verified.document().handle.clone(),
                device_did.clone(),
            ),
            _ => (
                winner.display_name,
                winner.handle,
                winner.remote_presence_device_did,
            ),
        };
        contacts.push(CollaborationAcceptedContact {
            accepted_local_profile: accepted_local[&winner.remote_profile_did],
            remote_profile_did: winner.remote_profile_did,
            remote_presence_device_did: endpoint,
            remote_display_name: display_name,
            remote_handle: handle,
            added_at,
            conversation_id,
        });
    }
    contacts.sort_by(|left, right| left.remote_profile_did.cmp(&right.remote_profile_did));
    Ok(contacts)
}

/// A person accepted more than once is one contact, by the Profile that
/// stands (`RemotePresentation::order`).
pub(super) fn choose_remote_presentation(
    candidates: Vec<RemotePresentation>,
) -> anyhow::Result<RemotePresentation> {
    candidates
        .into_iter()
        .max_by(|left, right| left.order().cmp(&right.order()))
        .ok_or_else(|| anyhow::anyhow!("contact candidates are missing"))
}

pub(super) fn remote_presentation(
    chain: &AcceptedChain,
    local_profile_did: &str,
) -> anyhow::Result<RemotePresentation> {
    let remote = chain.remote_profile(local_profile_did)?;
    let mut profile_order = profile_order(remote);
    if chain.foreign_key {
        profile_order.0 = FOREIGN_KEY;
    }
    Ok(RemotePresentation {
        remote_profile_did: remote.document().profile_did.clone(),
        remote_presence_device_did: remote.sole_endpoint_did()?.to_string(),
        display_name: remote.document().display_name.clone(),
        handle: remote.document().handle.clone(),
        profile_order,
        decided_at: chain.decided_at,
        request_hash: chain.request_hash.clone(),
    })
}
