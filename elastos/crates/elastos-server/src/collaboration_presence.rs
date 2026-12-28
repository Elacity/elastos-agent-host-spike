//! Typed presence projection for the verified default collaboration conversation.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Context;
use elastos_common::collaboration_protocol::{
    canonical_signed_collaboration_message_bytes, MAX_COLLABORATION_CLOCK_SKEW_SECS,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::collaboration_core::{
    ensure_owner_only_directory, lock_owner_only_file, random_hex_128,
    validate_owner_only_directory, validate_owner_only_regular_file, CollaborationCore,
    DurableOutgoingMessage, PendingProductHandoff, DEFAULT_CONVERSATION_SEND_METHOD,
};
use crate::collaboration_product::{CHAT_INTERFACE, CHAT_ROOM_CAPSULE, CHAT_SERVICE};
use crate::esp_binding::{esp_request_binding, EspRequestBinding};

pub(crate) const PRESENCE_PAYLOAD_TYPE: &str = "elastos.chat.presence/v1";
const PRESENCE_RESOURCE: &str = "elastos://chat/presence";
pub(crate) const PRESENCE_TTL_SECS: u64 = 45;
const PRESENCE_STATE_SCHEMA: &str = "elastos.chat.presence-state/v1";
const PRESENCE_STATE_PARENT: &str = "collaboration/default-conversation-presence";
const PRESENCE_STATE_FILE: &str = "presence-v1.json";
const PRESENCE_LOCK_FILE: &str = "presence-v1.lock";
const PRESENCE_NAMESPACE_DOMAIN: &[u8] = b"elastos.chat.presence-state.v1";
const MAX_PRESENCE_RECORDS: usize = 256;
// Record count and bytes are independent bounds. Three KiB per slot admits the
// normal signed Profile envelope while oversized valid Profiles exhaust the
// byte budget before they exhaust record capacity.
const MAX_PRESENCE_STATE_BYTES: usize = MAX_PRESENCE_RECORDS * 3 * 1024;

#[derive(Clone)]
pub struct CollaborationPresenceProductPort {
    core: Arc<CollaborationCore>,
    read_model: Arc<PresenceReadModel>,
    /// The Runtime publisher's last pass: `Some(true)` it announced someone,
    /// `Some(false)` nobody here has a presence grant, `None` unknown.
    local_publication: Arc<std::sync::Mutex<Option<bool>>>,
    /// When a person on this Home last had Community open. The Home page
    /// heartbeat sets it, and History reads it to ask for earlier posts while
    /// somebody is reading Community.
    community_open_at: Arc<std::sync::Mutex<Option<u64>>>,
    /// Mints and validates Community presence grants with the Runtime's
    /// capability manager. `None` (standalone gateway, most tests): no grant
    /// can be made or honoured, so nobody is announced.
    presence_authority: Option<Arc<crate::collaboration_presence_grant::PresenceAuthority>>,
    /// Which person on this Home signed each of its own presence records
    /// (Profile DID → principal), learned when the record is prepared. The
    /// only way to use an own record off the Home is `own_history_presence`
    /// or the queued send boundary, and both re-validate that person's grant.
    own_principals: Arc<Mutex<std::collections::HashMap<String, String>>>,
}

#[derive(Clone)]
pub struct PreparedCollaborationPresence {
    core: Arc<CollaborationCore>,
    envelope_bytes: Vec<u8>,
    envelope_sha256: String,
    principal_id: String,
    sender_profile_did: String,
    display_name: String,
    handle: Option<String>,
    issued_at: u64,
    expires_at: u64,
}

pub struct CollaborationPresenceHandoff {
    core: Arc<CollaborationCore>,
    envelope_bytes: Vec<u8>,
    envelope_sha256: String,
    sender_profile_did: String,
    display_name: String,
    handle: Option<String>,
    issued_at: u64,
    expires_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollaborationPresenceProjectionOutcome {
    Applied,
    Unchanged,
    Superseded,
    Expired,
    /// Every place is taken by somebody who is here now, so this person is
    /// not shown. Their next presence asks again.
    NoRoom,
}

/// The read model refuses a new person while every place is taken.
#[derive(Debug)]
struct NoRoomForPresence;

impl std::fmt::Display for NoRoomForPresence {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("presence read model record capacity is exhausted")
    }
}

impl std::error::Error for NoRoomForPresence {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollaborationPresenceSnapshot {
    records: Vec<CollaborationPresenceSnapshotRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollaborationPresenceSnapshotRecord {
    sender_profile_did: String,
    display_name: String,
    handle: Option<String>,
    last_seen_at: u64,
    expires_at: u64,
}

/// Internal route evidence: where a live member can be reached. It carries no
/// presence record; this Home's own record leaves only as `UsableOwnPresence`.
#[derive(Clone)]
pub(crate) struct HistoryParticipant {
    pub(crate) endpoint_did: String,
}

/// This Home's own signed presence, obtainable only from
/// `own_history_presence`, after its person's grant validated just now.
pub(crate) struct UsableOwnPresence {
    envelope: String,
}

impl UsableOwnPresence {
    pub(crate) fn into_envelope(self) -> String {
        self.envelope
    }

    /// Receiver tests build requests from arbitrary records.
    #[cfg(test)]
    pub(crate) fn test_unchecked(envelope: String) -> Self {
        Self { envelope }
    }
}

pub(crate) enum OwnHistoryPresence {
    /// A live own record whose person's grant validates now.
    Usable(UsableOwnPresence),
    /// Live own records exist, but no person behind them may be shown now.
    NotUsable,
    /// No live own record.
    Absent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresencePayload {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresenceState {
    schema: String,
    binding: PresenceStateBinding,
    records: Vec<PresenceRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresenceStateBinding {
    network_id: String,
    conversation_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PresenceRecord {
    envelope: String,
}

struct PresenceReadModel {
    core: Arc<CollaborationCore>,
    state_dir: PathBuf,
    mutation_mutex: Mutex<()>,
    /// The newest received record of each listed sender since the last save.
    /// Every other Home renews its record every 15 s and it is valid for 45 s,
    /// so a renewal is not saved. The next save takes these along.
    renewed: Mutex<std::collections::HashMap<String, PresenceRecord>>,
}

struct VerifiedPresence {
    envelope_bytes: Vec<u8>,
    envelope_sha256: String,
    sender_profile_did: String,
    display_name: String,
    handle: Option<String>,
    issued_at: u64,
    expires_at: u64,
}

impl CollaborationPresenceProductPort {
    pub(crate) fn new(core: Arc<CollaborationCore>) -> anyhow::Result<Self> {
        if core.sender_service() != CHAT_SERVICE {
            anyhow::bail!("default collaboration conversation is not owned by Chat");
        }
        let read_model = Arc::new(PresenceReadModel::new(core.clone()));
        Ok(Self {
            core,
            read_model,
            local_publication: Arc::new(std::sync::Mutex::new(None)),
            community_open_at: Arc::new(std::sync::Mutex::new(None)),
            presence_authority: None,
            own_principals: Arc::new(Mutex::new(std::collections::HashMap::new())),
        })
    }

    pub(crate) fn with_capability_manager(
        mut self,
        capability_manager: Option<Arc<elastos_runtime::capability::CapabilityManager>>,
    ) -> Self {
        self.presence_authority = capability_manager.map(|manager| {
            Arc::new(crate::collaboration_presence_grant::PresenceAuthority::new(
                manager,
            ))
        });
        self
    }

    #[cfg(test)]
    pub(crate) fn with_presence_authority(
        mut self,
        authority: Arc<crate::collaboration_presence_grant::PresenceAuthority>,
    ) -> Self {
        self.presence_authority = Some(authority);
        self
    }

    pub(crate) fn presence_authority(
        &self,
    ) -> Option<&Arc<crate::collaboration_presence_grant::PresenceAuthority>> {
        self.presence_authority.as_ref()
    }

    /// Leaving Community stops presence for everyone on this Home.
    pub(crate) fn community_joined(&self) -> bool {
        self.core.community_membership().joined()
    }

    /// The scope a presence grant names: this Community conversation.
    pub(crate) fn presence_scope(&self) -> crate::collaboration_presence_grant::PresenceScope {
        let (network_id, conversation_id) = self.core.conversation_scope();
        crate::collaboration_presence_grant::PresenceScope {
            network_id: network_id.to_string(),
            conversation_id: conversation_id.to_string(),
        }
    }

    /// Drops this person's queued presence announcements.
    pub(crate) fn retire_outgoing_presence(&self, principal_id: &str) -> anyhow::Result<()> {
        self.core.retire_outgoing_presence(principal_id)?;
        Ok(())
    }

    /// The person left Always/Only while open: their queued announcements and
    /// this Home's projected record of them are removed at once, so nothing
    /// signed under the old answer is shown, sent or carried by history.
    pub(crate) fn retire_own_presence(
        &self,
        principal_id: &str,
        profile_did: &str,
    ) -> anyhow::Result<()> {
        self.retire_outgoing_presence(principal_id)?;
        let profiles = {
            let mut principals = self
                .own_principals
                .lock()
                .map_err(|_| anyhow::anyhow!("own presence lock is poisoned"))?;
            let profiles = principals
                .iter()
                .filter(|(_, principal)| principal.as_str() == principal_id)
                .map(|(profile, _)| profile.clone())
                .collect::<Vec<_>>();
            principals.retain(|_, principal| principal != principal_id);
            if principals.is_empty() {
                self.record_local_publication(Some(false));
            }
            profiles
        };
        for profile in profiles {
            self.read_model.remove_sender(&profile, None)?;
        }
        self.read_model.remove_sender(profile_did, None)?;
        Ok(())
    }

    /// Publisher maintenance retires a person's state after a current denial.
    /// Effects separately present their immutable operation binding.
    pub(crate) async fn retire_denied_current_presence(
        &self,
        principal_id: &str,
        profile_did: &str,
        now: u64,
    ) -> bool {
        let allowed = async {
            let authority = self.presence_authority()?;
            if !self.community_joined() {
                return None;
            }
            // The grant is bound to the current Profile, not the Profile in
            // an old envelope. A replacement Profile revokes the old grant.
            let root = crate::auth::principal_stored_localhost_root(
                Some(self.core.data_root()),
                principal_id,
            )
            .inspect_err(
                |error| tracing::warn!(%error, "Community presence denies unresolved principal"),
            )
            .ok()?;
            let profile = crate::collaboration_profile_authority::load_profile_authority(
                self.core.data_root(),
                principal_id,
                &root,
            )
            .ok()??;
            let granted = crate::collaboration_presence_grant::current_presence_grant_usable(
                authority,
                self.core.data_root(),
                principal_id,
                &profile.document().profile_did,
                &self.presence_scope(),
                now,
            )
            .await;
            // A stale effect may name an old Profile; its caller retires only
            // that operation when the current Profile still has a valid grant.
            Some(granted)
        }
        .await
        .unwrap_or(false);
        if !allowed {
            // Denial also retires local state; the next publisher can replace
            // it only after presenting a current grant.
            if let Err(error) = self.retire_own_presence(principal_id, profile_did) {
                tracing::warn!(%error, "Community presence retirement failed");
            }
        }
        allowed
    }

    async fn check_own_operation(
        &self,
        operation: &EspRequestBinding,
        profile_did: &str,
        now: u64,
        retire_denied: bool,
    ) -> bool {
        async {
            let authority = self.presence_authority()?;
            if !self.community_joined() {
                return None;
            }
            let principal = &operation.principal;
            let root = crate::auth::principal_stored_localhost_root(
                Some(self.core.data_root()),
                principal,
            )
            .inspect_err(
                |error| tracing::warn!(%error, "Community presence denies unresolved principal"),
            )
            .ok()?;
            let profile = crate::collaboration_profile_authority::load_profile_authority(
                self.core.data_root(),
                principal,
                &root,
            )
            .ok()??;
            Some(
                crate::collaboration_presence_grant::own_presence_operation_authorized(
                    authority,
                    self.core.data_root(),
                    operation,
                    &profile.document().profile_did,
                    &self.presence_scope(),
                    now,
                    retire_denied,
                )
                .await
                    && profile.document().profile_did == profile_did,
            )
        }
        .await
        .unwrap_or(false)
    }

    fn retire_own_operation(&self, profile_did: &str, envelope_hash: &str) -> anyhow::Result<()> {
        self.core
            .retire_outgoing_presence_operation(envelope_hash)?;
        self.read_model
            .remove_sender(profile_did, Some(envelope_hash))?;
        Ok(())
    }

    pub(crate) async fn own_presence_effect_usable(
        &self,
        envelope_hash: &str,
        profile_did: &str,
        now: u64,
    ) -> anyhow::Result<bool> {
        let operations = self.core.own_presence_operations(now)?;
        let allowed = match operations.get(envelope_hash) {
            Some(operation) => {
                self.check_own_operation(operation, profile_did, now, true)
                    .await
            }
            None => false,
        };
        if !allowed {
            if let Some(operation) = operations.get(envelope_hash).cloned() {
                // A live replacement grant keeps its own prepared work. No
                // grant at all, including Hidden, retires every announcement
                // for this person.
                if self
                    .retire_denied_current_presence(&operation.principal, profile_did, now)
                    .await
                {
                    self.retire_own_operation(profile_did, envelope_hash)?;
                }
            } else {
                self.retire_own_operation(profile_did, envelope_hash)?;
            }
        }
        Ok(allowed)
    }

    /// Verify each local record against the live grant at the read boundary.
    /// Reads filter denied records; history effects also retire them.
    async fn authorized_records(
        &self,
        now: u64,
        retire_denied: bool,
    ) -> anyhow::Result<(Vec<(VerifiedPresence, bool)>, bool)> {
        let local = self.core.local_device_did();
        let state = self
            .read_model
            .load_state()?
            .unwrap_or_else(|| self.read_model.empty_state());
        let mut records = Vec::new();
        let mut own_seen = false;
        let mut own_operations = None;
        for record in state.records {
            let presence = self.read_model.verify_record(&record)?;
            if presence.expires_at <= now
                || presence.issued_at > now.saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS)
            {
                continue;
            }
            let authorized = self
                .core
                .authorize_stored_product_message(record.envelope.as_bytes())?;
            let principal = self
                .own_principals
                .lock()
                .ok()
                .and_then(|principals| principals.get(&presence.sender_profile_did).cloned());
            let own =
                principal.is_some() || authorized.sender_profile().authorizes_endpoint(&local);
            if own {
                own_seen = true;
                // Recovery reads verified operation bindings once, including
                // after restart. It never persists core handoff repair.
                if own_operations.is_none() {
                    own_operations = Some(self.core.own_presence_operations(now)?);
                }
                let allowed = match own_operations
                    .as_ref()
                    .unwrap()
                    .get(&presence.envelope_sha256)
                {
                    Some(operation) => {
                        self.check_own_operation(
                            operation,
                            &presence.sender_profile_did,
                            now,
                            retire_denied,
                        )
                        .await
                    }
                    None => false,
                };
                if !allowed {
                    if retire_denied {
                        self.retire_own_operation(
                            &presence.sender_profile_did,
                            &presence.envelope_sha256,
                        )?;
                    }
                    continue;
                }
            }
            records.push((presence, own));
        }
        Ok((records, own_seen))
    }

    /// Each history request consumes a fresh, validated own record. Remote
    /// participant handles contain routes only and cannot supply this record.
    pub(crate) async fn own_history_presence(
        &self,
        now: u64,
    ) -> anyhow::Result<OwnHistoryPresence> {
        if self
            .core
            .is_bootstrap_endpoint(&self.core.local_device_did())
        {
            return Ok(OwnHistoryPresence::Absent);
        }
        let (records, own_seen) = self.authorized_records(now, true).await?;
        if let Some((record, _)) = records.into_iter().find(|(_, own)| *own) {
            return Ok(OwnHistoryPresence::Usable(UsableOwnPresence {
                envelope: String::from_utf8(record.envelope_bytes)?,
            }));
        }
        Ok(if own_seen {
            OwnHistoryPresence::NotUsable
        } else {
            OwnHistoryPresence::Absent
        })
    }

    /// A person has Community in front of them right now. The Home page
    /// heartbeat reports this every `HOME_PRESENCE_HEARTBEAT_MS`, so History
    /// can ask for earlier posts while somebody is reading them.
    pub(crate) fn record_community_open(&self, now: u64) {
        if let Ok(mut current) = self.community_open_at.lock() {
            *current = Some(now);
        }
    }

    /// When a person last had Community open on this Home.
    pub(crate) fn community_open_at(&self) -> Option<u64> {
        self.community_open_at.lock().ok().and_then(|at| *at)
    }

    pub(crate) fn record_local_publication(&self, state: Option<bool>) {
        if let Ok(mut current) = self.local_publication.lock() {
            *current = state;
        }
    }

    /// `Some(false)`: the Runtime announces nobody here, because nobody on
    /// this Home has granted Community presence.
    pub(crate) fn local_publication(&self) -> Option<bool> {
        self.local_publication.lock().ok().and_then(|state| *state)
    }

    #[cfg(test)]
    pub(crate) fn test_shares_core_with(&self, core: &Arc<CollaborationCore>) -> bool {
        Arc::ptr_eq(&self.core, core)
    }

    #[cfg(test)]
    pub(crate) fn test_core(&self) -> &Arc<CollaborationCore> {
        &self.core
    }

    pub(crate) fn prepare_presence(
        &self,
        operation: EspRequestBinding,
        profile: &crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
        now: u64,
    ) -> anyhow::Result<PreparedCollaborationPresence> {
        let payload = PresencePayload {};
        let expected =
            presence_request_binding(&operation.request_id, &operation.principal, profile)?;
        if operation != expected {
            anyhow::bail!("Chat presence request binding is invalid");
        }
        let principal_id = operation.principal.clone();
        let prepared = self.core.prepare_profile_outgoing(
            operation,
            profile,
            PRESENCE_PAYLOAD_TYPE,
            serde_json::to_value(payload)?,
            now,
            PRESENCE_TTL_SECS,
        )?;
        let prepared = prepared_presence(self.core.clone(), &prepared)?;
        if let Ok(mut principals) = self.own_principals.lock() {
            principals.retain(|_, principal| principal != &principal_id);
            principals.insert(prepared.sender_profile_did.clone(), principal_id);
        }
        Ok(prepared)
    }

    pub(crate) fn pending_outgoing_presences(
        &self,
        now: u64,
    ) -> anyhow::Result<Vec<PreparedCollaborationPresence>> {
        Ok(self
            .core
            .pending_outgoing_product_projections(now)?
            .iter()
            .filter_map(|pending| prepared_presence(self.core.clone(), pending.outgoing()).ok())
            .collect())
    }

    pub(crate) async fn project_authorized_presence(
        &self,
        prepared: &PreparedCollaborationPresence,
        now: u64,
    ) -> anyhow::Result<()> {
        self.require_prepared(prepared)?;
        if self
            .own_presence_effect_usable(
                &prepared.envelope_sha256,
                &prepared.sender_profile_did,
                now,
            )
            .await?
        {
            self.own_principals
                .lock()
                .map_err(|_| anyhow::anyhow!("own presence lock is poisoned"))?
                .insert(
                    prepared.sender_profile_did.clone(),
                    prepared.principal_id.clone(),
                );
            self.project_prepared_presence_inner(prepared, now)?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn project_prepared_presence(
        &self,
        prepared: &PreparedCollaborationPresence,
        now: u64,
    ) -> anyhow::Result<CollaborationPresenceProjectionOutcome> {
        self.project_prepared_presence_inner(prepared, now)
    }

    fn project_prepared_presence_inner(
        &self,
        prepared: &PreparedCollaborationPresence,
        now: u64,
    ) -> anyhow::Result<CollaborationPresenceProjectionOutcome> {
        self.require_prepared(prepared)?;
        let outcome = self.read_model.project(&prepared.envelope_bytes, now)?;
        self.core
            .acknowledge_outgoing_product_projection(&prepared.envelope_sha256)?;
        Ok(outcome)
    }

    pub fn pending_presences(&self) -> anyhow::Result<Vec<CollaborationPresenceHandoff>> {
        Ok(self
            .core
            .pending_product_handoffs()?
            .into_iter()
            .filter_map(|pending| presence_handoff(self.core.clone(), pending))
            .collect())
    }

    pub(crate) async fn project_authorized_handoff(
        &self,
        handoff: &CollaborationPresenceHandoff,
        now: u64,
    ) -> anyhow::Result<()> {
        self.require_handoff(handoff)?;
        let authorized = self
            .core
            .authorize_stored_product_message(&handoff.envelope_bytes)?;
        if authorized
            .sender_profile()
            .authorizes_endpoint(&self.core.local_device_did())
        {
            let allowed = self
                .own_presence_effect_usable(
                    &handoff.envelope_sha256,
                    &handoff.sender_profile_did,
                    now,
                )
                .await?;
            if !allowed {
                self.read_model
                    .remove_sender(&handoff.sender_profile_did, Some(&handoff.envelope_sha256))?;
                self.core
                    .acknowledge_product_handoff(&handoff.envelope_sha256)?;
                return Ok(());
            }
        }
        self.project_handoff_inner(handoff, now)?;
        Ok(())
    }

    #[cfg(test)]
    pub fn project_handoff(
        &self,
        handoff: &CollaborationPresenceHandoff,
        now: u64,
    ) -> anyhow::Result<CollaborationPresenceProjectionOutcome> {
        self.project_handoff_inner(handoff, now)
    }

    fn project_handoff_inner(
        &self,
        handoff: &CollaborationPresenceHandoff,
        now: u64,
    ) -> anyhow::Result<CollaborationPresenceProjectionOutcome> {
        self.require_handoff(handoff)?;
        // Posts and presence wait in one small intake. A presence there is no
        // room for leaves it at once, so the posts behind it still arrive.
        let outcome = match self
            .read_model
            .project_received(&handoff.envelope_bytes, now)
        {
            Err(error) if error.is::<NoRoomForPresence>() => {
                CollaborationPresenceProjectionOutcome::NoRoom
            }
            projected => projected?,
        };
        self.core
            .acknowledge_product_handoff(&handoff.envelope_sha256)?;
        Ok(outcome)
    }

    /// Reads filter local records whose live grant fails without writing state.
    /// Remote records retain their signed TTL and Profile authority.
    pub(crate) async fn authorized_snapshot(
        &self,
        now: u64,
    ) -> anyhow::Result<CollaborationPresenceSnapshot> {
        let (records, _) = self.authorized_records(now, false).await?;
        let mut records = records
            .into_iter()
            .map(|(record, _)| CollaborationPresenceSnapshotRecord {
                sender_profile_did: record.sender_profile_did,
                display_name: record.display_name,
                handle: record.handle,
                last_seen_at: record.issued_at,
                expires_at: record.expires_at,
            })
            .collect::<Vec<_>>();
        records.sort_by(|left, right| left.sender_profile_did.cmp(&right.sender_profile_did));
        Ok(CollaborationPresenceSnapshot { records })
    }

    #[cfg(test)]
    pub fn snapshot(&self, now: u64) -> anyhow::Result<CollaborationPresenceSnapshot> {
        self.read_model.snapshot(now)
    }

    pub(crate) fn history_participants(&self, now: u64) -> anyhow::Result<Vec<HistoryParticipant>> {
        let mut peers = self
            .live_presence_endpoints(now)?
            .into_iter()
            .map(|(_, endpoint_did)| HistoryParticipant { endpoint_did })
            .collect::<Vec<_>>();
        peers.sort_by(|left, right| left.endpoint_did.cmp(&right.endpoint_did));
        peers.dedup_by(|left, right| left.endpoint_did == right.endpoint_did);
        Ok(peers)
    }

    /// The devices that signed the live presence this Home holds, leaving
    /// out one that is also that member's Profile DID. Only the signature is
    /// evidence of a device; a DID a Profile merely declares is not.
    pub(crate) fn seen_device_dids(&self, now: u64) -> anyhow::Result<Vec<String>> {
        let state = self
            .read_model
            .load_state()?
            .unwrap_or_else(|| self.read_model.empty_state());
        let mut signers = Vec::new();
        for record in state.records {
            let presence = self.read_model.verify_record(&record)?;
            if presence.expires_at <= now
                || presence.issued_at > now.saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS)
            {
                continue;
            }
            let authorized = self
                .core
                .authorize_stored_product_message(record.envelope.as_bytes())?;
            let signer = &authorized.message().envelope().signer_did;
            if *signer != presence.sender_profile_did {
                signers.push(signer.clone());
            }
        }
        Ok(signers)
    }

    /// `(Profile DID, sole endpoint DID)` of every live, non-bootstrap
    /// presence this Home holds.
    fn live_presence_endpoints(&self, now: u64) -> anyhow::Result<Vec<(String, String)>> {
        let state = self
            .read_model
            .load_state()?
            .unwrap_or_else(|| self.read_model.empty_state());
        let mut endpoints = Vec::new();
        for record in state.records {
            let presence = self.read_model.verify_record(&record)?;
            if presence.expires_at <= now
                || presence.issued_at > now.saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS)
            {
                continue;
            }
            let authorized = self
                .core
                .authorize_stored_product_message(record.envelope.as_bytes())?;
            if let Ok(endpoint) = authorized.sender_profile().sole_endpoint_did() {
                if self.core.is_bootstrap_endpoint(endpoint) {
                    continue;
                }
                endpoints.push((presence.sender_profile_did, endpoint.to_string()));
            }
        }
        Ok(endpoints)
    }

    /// The request carries its own live signed presence, avoiding a race with
    /// the receiver's next gossip projection. Carrier owns the source fact.
    pub(crate) fn authorize_history_requester(
        &self,
        envelope_bytes: &[u8],
        source_endpoint_did: &str,
        now: u64,
    ) -> anyhow::Result<()> {
        if self.core.is_bootstrap_endpoint(source_endpoint_did)
            || self
                .core
                .is_bootstrap_endpoint(&self.core.local_device_did())
        {
            anyhow::bail!("Community bootstrap endpoints carry discovery metadata only");
        }
        let presence = self.read_model.verify_envelope(envelope_bytes)?;
        if presence.expires_at <= now
            || presence.issued_at > now.saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS)
        {
            anyhow::bail!("history requester presence is unavailable");
        }
        let authorized = self.core.authorize_stored_product_message(envelope_bytes)?;
        if !authorized
            .sender_profile()
            .authorizes_endpoint(source_endpoint_did)
        {
            anyhow::bail!("history requester source is outside its signed Profile");
        }
        Ok(())
    }

    fn require_prepared(&self, prepared: &PreparedCollaborationPresence) -> anyhow::Result<()> {
        if !Arc::ptr_eq(&self.core, &prepared.core) {
            anyhow::bail!("prepared presence belongs to another collaboration product port");
        }
        Ok(())
    }

    fn require_handoff(&self, handoff: &CollaborationPresenceHandoff) -> anyhow::Result<()> {
        if !Arc::ptr_eq(&self.core, &handoff.core) {
            anyhow::bail!("presence handoff belongs to another collaboration product port");
        }
        Ok(())
    }
}

pub(crate) fn presence_request_binding(
    request_id: &str,
    principal: &str,
    profile: &crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
) -> anyhow::Result<EspRequestBinding> {
    let payload =
        crate::collaboration_default_conversation::profile_authenticated_conversation_payload(
            profile,
            serde_json::json!({}),
        )?;
    let intent = serde_json::json!({
        "payload_type": PRESENCE_PAYLOAD_TYPE,
        "payload": payload,
        "ttl_secs": PRESENCE_TTL_SECS,
    });
    Ok(esp_request_binding(
        request_id,
        principal,
        CHAT_ROOM_CAPSULE,
        Some(CHAT_INTERFACE),
        DEFAULT_CONVERSATION_SEND_METHOD,
        [PRESENCE_RESOURCE.to_string()],
        &intent,
    ))
}

impl CollaborationPresenceSnapshot {
    pub fn records(&self) -> &[CollaborationPresenceSnapshotRecord] {
        &self.records
    }

    #[cfg(test)]
    pub(crate) fn for_test(records: Vec<CollaborationPresenceSnapshotRecord>) -> Self {
        Self { records }
    }
}

impl CollaborationPresenceSnapshotRecord {
    #[cfg(test)]
    pub(crate) fn for_test(sender_profile_did: &str, last_seen_at: u64, expires_at: u64) -> Self {
        Self {
            sender_profile_did: sender_profile_did.to_string(),
            display_name: "Remote".to_string(),
            handle: None,
            last_seen_at,
            expires_at,
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test_named(
        sender_profile_did: &str,
        display_name: &str,
        handle: Option<&str>,
        last_seen_at: u64,
        expires_at: u64,
    ) -> Self {
        Self {
            sender_profile_did: sender_profile_did.to_string(),
            display_name: display_name.to_string(),
            handle: handle.map(str::to_string),
            last_seen_at,
            expires_at,
        }
    }

    pub fn sender_profile_did(&self) -> &str {
        &self.sender_profile_did
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn handle(&self) -> Option<&str> {
        self.handle.as_deref()
    }

    pub fn last_seen_at(&self) -> u64 {
        self.last_seen_at
    }

    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }
}

impl PreparedCollaborationPresence {
    pub fn envelope_sha256(&self) -> &str {
        &self.envelope_sha256
    }

    pub fn sender_profile_did(&self) -> &str {
        &self.sender_profile_did
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn handle(&self) -> Option<&str> {
        self.handle.as_deref()
    }

    pub fn issued_at(&self) -> u64 {
        self.issued_at
    }

    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }

    #[cfg(test)]
    pub(crate) fn test_envelope_bytes(&self) -> &[u8] {
        &self.envelope_bytes
    }
}

impl CollaborationPresenceHandoff {
    pub fn envelope_sha256(&self) -> &str {
        &self.envelope_sha256
    }

    pub fn sender_profile_did(&self) -> &str {
        &self.sender_profile_did
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn handle(&self) -> Option<&str> {
        self.handle.as_deref()
    }

    pub fn issued_at(&self) -> u64 {
        self.issued_at
    }

    pub fn expires_at(&self) -> u64 {
        self.expires_at
    }
}

impl PresenceReadModel {
    fn new(core: Arc<CollaborationCore>) -> Self {
        let (network_id, conversation_id) = core.conversation_scope();
        let namespace = presence_namespace(network_id, conversation_id);
        let state_dir = core
            .product_data_root()
            .join(PRESENCE_STATE_PARENT)
            .join(namespace);
        Self {
            core,
            state_dir,
            mutation_mutex: Mutex::new(()),
            renewed: Mutex::default(),
        }
    }

    fn renewed(
        &self,
    ) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, PresenceRecord>> {
        self.renewed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[cfg(test)]
    fn snapshot(&self, now: u64) -> anyhow::Result<CollaborationPresenceSnapshot> {
        let state = self.load_state()?.unwrap_or_else(|| self.empty_state());
        let mut records = state
            .records
            .iter()
            .map(|record| self.verify_record(record))
            .collect::<anyhow::Result<Vec<_>>>()?
            .into_iter()
            .filter(|record| {
                record.expires_at > now
                    && record.issued_at <= now.saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS)
            })
            .map(|record| CollaborationPresenceSnapshotRecord {
                sender_profile_did: record.sender_profile_did,
                display_name: record.display_name,
                handle: record.handle,
                last_seen_at: record.issued_at,
                expires_at: record.expires_at,
            })
            .collect::<Vec<_>>();
        records.sort_by(|left, right| left.sender_profile_did.cmp(&right.sender_profile_did));
        Ok(CollaborationPresenceSnapshot { records })
    }

    fn project(
        &self,
        envelope_bytes: &[u8],
        now: u64,
    ) -> anyhow::Result<CollaborationPresenceProjectionOutcome> {
        self.project_record(envelope_bytes, now, false)
    }

    /// Presence from another Home. Only a sender who is not listed is saved.
    fn project_received(
        &self,
        envelope_bytes: &[u8],
        now: u64,
    ) -> anyhow::Result<CollaborationPresenceProjectionOutcome> {
        self.project_record(envelope_bytes, now, true)
    }

    fn project_record(
        &self,
        envelope_bytes: &[u8],
        now: u64,
        received: bool,
    ) -> anyhow::Result<CollaborationPresenceProjectionOutcome> {
        let incoming = self.verify_envelope(envelope_bytes)?;
        if incoming.issued_at > now.saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS) {
            anyhow::bail!("presence envelope is future-dated beyond the allowed clock skew");
        }
        if incoming.expires_at <= now {
            let _ = self.load_state()?;
            return Ok(CollaborationPresenceProjectionOutcome::Expired);
        }
        let envelope = String::from_utf8(envelope_bytes.to_vec())
            .context("canonical presence envelope is not UTF-8")?;

        let _in_process = self
            .mutation_mutex
            .lock()
            .map_err(|_| anyhow::anyhow!("presence mutation lock is poisoned"))?;
        self.ensure_state_directory()?;
        let _file_lock = lock_owner_only_file(&self.lock_path())?;
        let mut state = self.load_state()?.unwrap_or_else(|| self.empty_state());
        let before = state.records.len();
        state.records.retain(|record| {
            self.verify_record(record)
                .map(|existing| existing.expires_at > now)
                .unwrap_or(true)
        });
        let pruned = state.records.len() != before;

        let existing = state.records.iter().position(|record| {
            self.verify_record(record)
                .map(|existing| existing.sender_profile_did == incoming.sender_profile_did)
                .unwrap_or(false)
        });
        let (changed, outcome) = if let Some(index) = existing {
            let current = self.verify_record(&state.records[index])?;
            if state.records[index].envelope.as_bytes() == envelope_bytes {
                (false, CollaborationPresenceProjectionOutcome::Unchanged)
            } else if incoming.issued_at <= current.issued_at {
                (false, CollaborationPresenceProjectionOutcome::Superseded)
            } else {
                state.records[index] = PresenceRecord { envelope };
                (true, CollaborationPresenceProjectionOutcome::Applied)
            }
        } else {
            if state.records.len() >= MAX_PRESENCE_RECORDS {
                return Err(NoRoomForPresence.into());
            }
            state.records.push(PresenceRecord { envelope });
            (true, CollaborationPresenceProjectionOutcome::Applied)
        };

        if received && existing.is_some() {
            if changed {
                self.validate_state(&state)?;
                let sender = incoming.sender_profile_did;
                let renewed = String::from_utf8(envelope_bytes.to_vec())?;
                self.renewed()
                    .insert(sender, PresenceRecord { envelope: renewed });
            }
        } else if changed || pruned {
            let mut keyed = state
                .records
                .drain(..)
                .map(|record| {
                    let sender = self.verify_record(&record)?.sender_profile_did;
                    Ok((sender, record))
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            keyed.sort_by(|left, right| left.0.cmp(&right.0));
            state.records = keyed.into_iter().map(|(_, record)| record).collect();
            if canonical_state_bytes(&state)?.len() > MAX_PRESENCE_STATE_BYTES {
                return Err(NoRoomForPresence.into());
            }
            self.validate_state(&state)?;
            self.write_state(&state)?;
        }
        Ok(outcome)
    }

    /// An operation denial removes only that operation's current projection.
    /// A person's explicit answer passes None to remove all their projections.
    fn remove_sender(
        &self,
        profile_did: &str,
        envelope_hash: Option<&str>,
    ) -> anyhow::Result<bool> {
        let _in_process = self
            .mutation_mutex
            .lock()
            .map_err(|_| anyhow::anyhow!("presence mutation lock is poisoned"))?;
        self.ensure_state_directory()?;
        let _file_lock = lock_owner_only_file(&self.lock_path())?;
        let Some(mut state) = self.load_state()? else {
            return Ok(false);
        };
        let before = state.records.len();
        state.records.retain(|record| {
            self.verify_record(record)
                .map(|existing| {
                    existing.sender_profile_did != profile_did
                        || envelope_hash.is_some_and(|hash| existing.envelope_sha256 != hash)
                })
                .unwrap_or(true)
        });
        if state.records.len() == before {
            return Ok(false);
        }
        self.validate_state(&state)?;
        self.write_state(&state)?;
        Ok(true)
    }

    fn verify_envelope(&self, envelope_bytes: &[u8]) -> anyhow::Result<VerifiedPresence> {
        let authorized = self.core.authorize_stored_product_message(envelope_bytes)?;
        let message = authorized.message().envelope();
        if message.payload.payload_type != PRESENCE_PAYLOAD_TYPE {
            anyhow::bail!("collaboration payload is not Chat presence");
        }
        presence_from_authorized(envelope_bytes, &authorized)
    }

    fn verify_record(&self, record: &PresenceRecord) -> anyhow::Result<VerifiedPresence> {
        self.verify_envelope(record.envelope.as_bytes())
    }

    /// The saved list with what was renewed since. A sender who left the saved
    /// list stays away.
    fn load_state(&self) -> anyhow::Result<Option<PresenceState>> {
        let Some(mut state) = self.load_saved_state()? else {
            return Ok(None);
        };
        let renewed = self.renewed().clone();
        if !renewed.is_empty() {
            for record in &mut state.records {
                let saved = self.verify_record(record)?;
                if let Some(newer) = renewed.get(&saved.sender_profile_did) {
                    if self.verify_record(newer)?.issued_at > saved.issued_at {
                        *record = newer.clone();
                    }
                }
            }
        }
        Ok(Some(state))
    }

    fn load_saved_state(&self) -> anyhow::Result<Option<PresenceState>> {
        if !self.validate_existing_ancestors()? {
            return Ok(None);
        }
        let path = self.state_path();
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        validate_owner_only_regular_file(&path, &metadata)?;
        if metadata.len() as usize > MAX_PRESENCE_STATE_BYTES {
            anyhow::bail!("presence read model exceeds its byte limit");
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options.open(&path)?;
        validate_owner_only_regular_file(&path, &file.metadata()?)?;
        let mut bytes = Vec::with_capacity(metadata.len() as usize);
        file.read_to_end(&mut bytes)?;
        if bytes.len() > MAX_PRESENCE_STATE_BYTES {
            anyhow::bail!("presence read model exceeds its byte limit");
        }
        let state: PresenceState =
            serde_json::from_slice(&bytes).context("invalid presence read model")?;
        if canonical_state_bytes(&state)? != bytes {
            anyhow::bail!("presence read model is not canonical JSON");
        }
        self.validate_state(&state)?;
        Ok(Some(state))
    }

    fn validate_existing_ancestors(&self) -> anyhow::Result<bool> {
        let data_root = self.core.product_data_root();
        match fs::symlink_metadata(data_root) {
            Ok(metadata) if !metadata.file_type().is_symlink() && metadata.is_dir() => {}
            Ok(_) => anyhow::bail!("presence data root must be a real directory"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        for path in [
            data_root.join("collaboration"),
            data_root.join(PRESENCE_STATE_PARENT),
            self.state_dir.clone(),
        ] {
            match fs::symlink_metadata(&path) {
                Ok(metadata) => validate_owner_only_directory(&path, &metadata)?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(true)
    }

    fn validate_state(&self, state: &PresenceState) -> anyhow::Result<()> {
        if state.schema != PRESENCE_STATE_SCHEMA || state.binding != self.state_binding() {
            anyhow::bail!("presence read model binding or schema mismatch");
        }
        if state.records.len() > MAX_PRESENCE_RECORDS
            || canonical_state_bytes(state)?.len() > MAX_PRESENCE_STATE_BYTES
        {
            anyhow::bail!("presence read model exceeds its bounds");
        }
        let mut senders = HashSet::new();
        for record in &state.records {
            let presence = self.verify_record(record)?;
            if !senders.insert(presence.sender_profile_did) {
                anyhow::bail!("presence read model has duplicate Profile records");
            }
        }
        Ok(())
    }

    fn empty_state(&self) -> PresenceState {
        PresenceState {
            schema: PRESENCE_STATE_SCHEMA.to_string(),
            binding: self.state_binding(),
            records: Vec::new(),
        }
    }

    fn state_binding(&self) -> PresenceStateBinding {
        let (network_id, conversation_id) = self.core.conversation_scope();
        PresenceStateBinding {
            network_id: network_id.to_string(),
            conversation_id: conversation_id.to_string(),
        }
    }

    fn ensure_state_directory(&self) -> anyhow::Result<()> {
        let data_root = self.core.product_data_root();
        let root = fs::symlink_metadata(data_root).context("presence data root does not exist")?;
        if root.file_type().is_symlink() || !root.is_dir() {
            anyhow::bail!("presence data root must be a real directory");
        }
        ensure_owner_only_directory(&data_root.join("collaboration"))?;
        ensure_owner_only_directory(&data_root.join(PRESENCE_STATE_PARENT))?;
        ensure_owner_only_directory(&self.state_dir)
    }

    fn state_path(&self) -> PathBuf {
        self.state_dir.join(PRESENCE_STATE_FILE)
    }

    fn lock_path(&self) -> PathBuf {
        self.state_dir.join(PRESENCE_LOCK_FILE)
    }

    fn write_state(&self, state: &PresenceState) -> anyhow::Result<()> {
        let bytes = canonical_state_bytes(state)?;
        if bytes.len() > MAX_PRESENCE_STATE_BYTES {
            anyhow::bail!("presence read model exceeds its byte limit");
        }
        let temp = self
            .state_dir
            .join(format!(".{PRESENCE_STATE_FILE}.{}.tmp", random_hex_128()?));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut renamed = false;
        let result = (|| -> anyhow::Result<()> {
            let mut file = options.open(&temp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            validate_owner_only_regular_file(&temp, &file.metadata()?)?;
            if let Ok(metadata) = fs::symlink_metadata(self.state_path()) {
                validate_owner_only_regular_file(&self.state_path(), &metadata)?;
            }
            fs::rename(&temp, self.state_path())?;
            renamed = true;
            self.renewed().clear();
            File::open(&self.state_dir)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() && !renamed {
            let _ = fs::remove_file(&temp);
        }
        result
    }
}

fn prepared_presence(
    core: Arc<CollaborationCore>,
    prepared: &DurableOutgoingMessage,
) -> anyhow::Result<PreparedCollaborationPresence> {
    let authorized = core.authorize_stored_product_message(prepared.envelope_bytes())?;
    let presence = presence_from_authorized(prepared.envelope_bytes(), &authorized)?;
    let principal_id = prepared
        .presence_sender()
        .ok_or_else(|| anyhow::anyhow!("presence has no principal binding"))?
        .0
        .to_string();
    Ok(PreparedCollaborationPresence {
        core,
        principal_id,
        envelope_bytes: presence.envelope_bytes,
        envelope_sha256: presence.envelope_sha256,
        sender_profile_did: presence.sender_profile_did,
        display_name: presence.display_name,
        handle: presence.handle,
        issued_at: presence.issued_at,
        expires_at: presence.expires_at,
    })
}

fn presence_handoff(
    core: Arc<CollaborationCore>,
    pending: PendingProductHandoff,
) -> Option<CollaborationPresenceHandoff> {
    let authorized = pending.authorized_message();
    let message = authorized.message();
    let envelope_bytes = canonical_signed_collaboration_message_bytes(message.envelope()).ok()?;
    let presence = presence_from_authorized(&envelope_bytes, authorized).ok()?;
    Some(CollaborationPresenceHandoff {
        core,
        envelope_bytes: presence.envelope_bytes,
        envelope_sha256: presence.envelope_sha256,
        sender_profile_did: presence.sender_profile_did,
        display_name: presence.display_name,
        handle: presence.handle,
        issued_at: presence.issued_at,
        expires_at: presence.expires_at,
    })
}

fn presence_from_authorized(
    envelope_bytes: &[u8],
    authorized: &crate::collaboration_default_conversation::AuthorizedDefaultConversationMessage,
) -> anyhow::Result<VerifiedPresence> {
    let message = &authorized.message().envelope().payload;
    if message.payload_type != PRESENCE_PAYLOAD_TYPE {
        anyhow::bail!("collaboration payload is not Chat presence");
    }
    validate_presence_payload(authorized.product_payload())?;
    let profile = authorized.sender_profile();
    Ok(VerifiedPresence {
        envelope_bytes: envelope_bytes.to_vec(),
        envelope_sha256: authorized.message().envelope_sha256().to_string(),
        sender_profile_did: profile.document().profile_did.clone(),
        display_name: profile.document().display_name.clone(),
        handle: profile.document().handle.clone(),
        issued_at: message.created_at,
        expires_at: message.expires_at,
    })
}

/// Runtime admission and Presence projection use the same exact DTO.
pub(crate) fn validate_presence_payload(value: &serde_json::Value) -> anyhow::Result<()> {
    exact_presence_payload(value).map(|_| ())
}

fn exact_presence_payload(value: &serde_json::Value) -> anyhow::Result<PresencePayload> {
    let payload: PresencePayload =
        serde_json::from_value(value.clone()).context("Chat presence payload is malformed")?;
    if serde_json::to_value(&payload)? != *value {
        anyhow::bail!("Chat presence payload is not canonical");
    }
    Ok(payload)
}

fn presence_namespace(network_id: &str, conversation_id: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(PRESENCE_NAMESPACE_DOMAIN);
    digest.update([0]);
    digest.update(network_id.as_bytes());
    digest.update([0]);
    digest.update(conversation_id.as_bytes());
    hex::encode(digest.finalize())
}

fn canonical_state_bytes(state: &PresenceState) -> anyhow::Result<Vec<u8>> {
    Ok(serde_json::to_vec(&serde_json::to_value(state)?)?)
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;

    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::Path;

    use elastos_common::collaboration_protocol::SignedCollaborationMessage;
    use elastos_runtime::signature::{generate_keypair, SigningKey};

    use crate::collaboration_default_conversation::{
        canonical_default_conversation_grant_bytes, verify_default_conversation_grant,
        DefaultConversationAdmissionPolicy, DefaultConversationGrant,
        VerifiedDefaultConversationGrant, DEFAULT_CONVERSATION_GRANT_SCHEMA_V1,
    };
    use crate::collaboration_device_authority::DefaultConversationDeviceAuthority;
    use crate::collaboration_network::{
        canonical_collaboration_network_profile_payload_bytes,
        validate_collaboration_network_profile, CollaborationNetworkProfile,
        CollaborationNetworkProfileMode, DefaultConversationGrantDescriptor,
        SignedCollaborationNetworkProfile, VerifiedCollaborationNetworkProfile,
        COLLABORATION_NETWORK_PROFILE_SCHEMA, COLLABORATION_NETWORK_PROFILE_SIGNATURE_DOMAIN,
    };
    use crate::collaboration_product::CollaborationChatProductPort;

    const NETWORK: &str = "presence-product-test";
    const CONVERSATION: &str = "default-conversation";
    const NOW: u64 = 1_800_000_000;

    struct Fixture {
        data_root: PathBuf,
        device_key: SigningKey,
        profile: VerifiedCollaborationNetworkProfile,
        grant: VerifiedDefaultConversationGrant,
        person_profile:
            crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
        core: Arc<CollaborationCore>,
        chat: CollaborationChatProductPort,
        presence: CollaborationPresenceProductPort,
    }

    fn fixture_at(data_root: &Path) -> Fixture {
        fs::create_dir_all(data_root).unwrap();
        let grant_bytes = canonical_default_conversation_grant_bytes(&DefaultConversationGrant {
            schema: DEFAULT_CONVERSATION_GRANT_SCHEMA_V1.to_string(),
            network_id: NETWORK.to_string(),
            conversation_id: CONVERSATION.to_string(),
            sender_service: CHAT_SERVICE.to_string(),
            admission_policy: DefaultConversationAdmissionPolicy::ProfileScopedSigner,
        })
        .unwrap();
        let digest = Sha256::digest(&grant_bytes);
        let grant_cid = cid::Cid::new_v1(
            0x55,
            cid::multihash::Multihash::<64>::wrap(0x12, digest.as_slice()).unwrap(),
        )
        .to_string();
        let (profile_signer, _) = generate_keypair();
        let signer_did = crate::crypto::encode_signing_key_did(&profile_signer);
        let payload = CollaborationNetworkProfile {
            schema: COLLABORATION_NETWORK_PROFILE_SCHEMA.to_string(),
            network_id: NETWORK.to_string(),
            revision: 1,
            previous_profile_sha256: None,
            signer_did: signer_did.clone(),
            bootstrap_peers: Vec::new(),
            default_conversation: Some(DefaultConversationGrantDescriptor { grant_cid }),
        };
        let payload_bytes =
            canonical_collaboration_network_profile_payload_bytes(&payload).unwrap();
        let (signature, envelope_signer) = crate::crypto::domain_separated_sign(
            &profile_signer,
            COLLABORATION_NETWORK_PROFILE_SIGNATURE_DOMAIN,
            &payload_bytes,
        );
        let profile_bytes = serde_json::to_vec(
            &serde_json::to_value(SignedCollaborationNetworkProfile {
                payload,
                signature,
                signer_did: envelope_signer,
            })
            .unwrap(),
        )
        .unwrap();
        let CollaborationNetworkProfileMode::Configured(profile) =
            validate_collaboration_network_profile(
                Some(&profile_bytes),
                NETWORK,
                &[signer_did],
                None,
            )
            .unwrap()
        else {
            panic!("test profile must be configured");
        };
        let grant = verify_default_conversation_grant(&profile, &grant_bytes).unwrap();
        let (device_key, _) = generate_keypair();
        let device_did = crate::crypto::encode_signing_key_did(&device_key);
        let (person_key, _) = generate_keypair();
        let person_profile =
            crate::collaboration_profile_authority::signed_profile_document_for_test(
                &person_key,
                "Alice",
                Some("alice"),
                1,
                None,
                NOW,
                vec![device_did],
            )
            .unwrap();
        let core = Arc::new(
            CollaborationCore::new(
                data_root,
                device_key.clone(),
                profile.clone(),
                grant.clone(),
                CHAT_ROOM_CAPSULE,
            )
            .unwrap(),
        );
        let chat = CollaborationChatProductPort::new(core.clone()).unwrap();
        let presence = CollaborationPresenceProductPort::new(core.clone()).unwrap();
        Fixture {
            data_root: data_root.to_path_buf(),
            device_key,
            profile,
            grant,
            person_profile,
            core,
            chat,
            presence,
        }
    }

    async fn r6_own_presence_case(
        kind: crate::auth::PrincipalKind,
    ) -> (
        tempfile::TempDir,
        CollaborationPresenceProductPort,
        crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
        crate::esp_binding::EspRequestBinding,
    ) {
        const ID: &str = "person:local:d27da763b7a38c5ef54051faf2ce09ef";
        const HUMAN_ROOT: &str = "localhost://Users/5dca74bd48d800a148776e87";
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        }
        elastos_identity::load_or_create_did(dir.path()).unwrap();
        let fixture = fixture_at(dir.path());
        let (principal_id, profile) = if kind == crate::auth::PrincipalKind::Agent {
            let agent = crate::auth::valid_agent::plant(dir.path());
            let root = crate::auth::valid_agent::ROOT;
            crate::auth::store_test_principal_root_protection_for(
                dir.path(),
                &agent.principal_id,
                root,
            );
            let profile = crate::collaboration_profile_authority::test_plant_profile_authority(
                dir.path(),
                &agent.principal_id,
                root,
                "R6",
                None,
                NOW,
            )
            .unwrap();
            (agent.principal_id, profile)
        } else {
            let binding = elastos_runtime::auth::ProofBinding::passkey_webauthn(
                elastos_runtime::auth::PasskeyWebAuthnBinding {
                    credential_id: "r4-presence-agent".into(),
                    public_key: "r4-key".into(),
                    sign_count: 1,
                    user_verified: true,
                    origin: "https://elastos.elacitylabs.com".into(),
                    rp_id: "elastos.elacitylabs.com".into(),
                    created_at: NOW,
                    last_used_at: NOW,
                    revoked_at: None,
                },
            );
            let record = crate::auth::upsert_principal_for_binding_as_role_named(
                dir.path(),
                binding,
                ID.into(),
                crate::auth::RuntimePrincipalRole::Admin,
                Some("R6"),
                NOW,
            )
            .unwrap();
            crate::auth::r4_fixture::set_kind(dir.path(), ID, kind, HUMAN_ROOT);
            crate::auth::store_test_principal_root_protection_for(dir.path(), ID, HUMAN_ROOT);
            let profile = crate::collaboration_profile_authority::update_profile_authority(
                dir.path(),
                ID,
                HUMAN_ROOT,
                &record.proof_binding_id,
                "R6",
                None,
                NOW,
            )
            .unwrap();
            (ID.to_string(), profile)
        };
        let authority = crate::collaboration_presence_grant::test_authority();
        let port = fixture.presence.with_presence_authority(authority.clone());
        crate::collaboration_presence_grant::set_presence_grant(
            &authority,
            dir.path(),
            &principal_id,
            &profile.document().profile_did,
            &port.presence_scope(),
            crate::collaboration_presence_grant::PresenceDecision::Always,
            NOW,
        )
        .await
        .unwrap();
        let granted = crate::collaboration_presence_grant::presence_grant(
            &authority,
            dir.path(),
            &principal_id,
            &profile.document().profile_did,
            &port.presence_scope(),
            crate::collaboration_presence_grant::PresencePublisher::Runtime,
            NOW,
        )
        .await
        .unwrap();
        let mut operation = presence_request_binding("r6-own", &principal_id, &profile).unwrap();
        operation.request_id = granted.bind_request_id("r6-own");
        (dir, port, profile, operation)
    }

    #[derive(Clone)]
    struct R6WarningWriter(Arc<Mutex<Vec<u8>>>);

    impl Write for R6WarningWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn r6_capture_warnings() -> (
        Arc<Mutex<Vec<u8>>>,
        crate::isolated_test_subscriber::IsolatedTestSubscriber,
    ) {
        let output = Arc::new(Mutex::new(Vec::new()));
        let writer = R6WarningWriter(output.clone());
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .without_time()
            .with_writer(move || writer.clone())
            .finish();
        (
            output,
            crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber),
        )
    }

    fn r6_assert_unresolved_warning(output: &Arc<Mutex<Vec<u8>>>) {
        let log = String::from_utf8(output.lock().unwrap().clone()).unwrap();
        assert!(
            log.contains("Community presence denies unresolved principal")
                && log.contains("has no stored record"),
            "expected unresolved-principal denial warning: {log}"
        );
    }

    /// Protected principal-root objects opened since `before` (the production
    /// open path records each one per data root under cfg(test)).
    fn r6_opens_since(data_root: &Path, before: usize) -> Vec<String> {
        crate::auth::principal_root_object_opens(data_root)[before..].to_vec()
    }

    // The id-rule (Users) root's Profile, written independently of the code.
    const R6_ID_RULE_PROFILE: &str =
        "localhost://Users/5dca74bd48d800a148776e87/.AppData/ElastOS/Profile/profile-authority.json";

    #[tokio::test]
    async fn r6_retire_denied_current_presence_uses_stored_kind() {
        const ID: &str = "person:local:d27da763b7a38c5ef54051faf2ce09ef";
        for kind in [
            crate::auth::PrincipalKind::Agent,
            crate::auth::PrincipalKind::Human,
        ] {
            let (_dir, port, profile, operation) = r6_own_presence_case(kind).await;
            let result = port
                .retire_denied_current_presence(
                    &operation.principal,
                    &profile.document().profile_did,
                    NOW,
                )
                .await;
            assert!(
                result,
                "stored {kind:?} current presence must remain granted"
            );
        }
        // The Human id-rule root has a valid Profile and grant. Only the
        // missing stored record may deny this previously granted presence.
        let (missing, port, profile, _) =
            r6_own_presence_case(crate::auth::PrincipalKind::Human).await;
        let profile_did = &profile.document().profile_did;
        let before = crate::auth::principal_root_object_opens(missing.path()).len();
        assert!(
            port.retire_denied_current_presence(ID, profile_did, NOW)
                .await
        );
        // Live channel: the granted call reads this Human's id-rule Profile.
        assert!(r6_opens_since(missing.path(), before).contains(&R6_ID_RULE_PROFILE.to_string()));
        crate::auth::r4_fixture::remove(missing.path(), ID);
        let (warnings, _guard) = r6_capture_warnings();
        let before = crate::auth::principal_root_object_opens(missing.path()).len();
        assert!(
            !port
                .retire_denied_current_presence(ID, profile_did, NOW)
                .await
        );
        let opened = r6_opens_since(missing.path(), before);
        assert!(
            opened.is_empty(),
            "unresolved presence must read no principal-root object, not the id-rule Profile: {opened:?}"
        );
        r6_assert_unresolved_warning(&warnings);
    }

    #[tokio::test]
    async fn r6_check_own_operation_uses_stored_kind() {
        for kind in [
            crate::auth::PrincipalKind::Agent,
            crate::auth::PrincipalKind::Human,
        ] {
            let (_dir, port, profile, operation) = r6_own_presence_case(kind).await;
            let result = port
                .check_own_operation(&operation, &profile.document().profile_did, NOW, false)
                .await;
            assert!(result, "stored {kind:?} operation must remain granted");
        }
        let (missing, port, profile, operation) =
            r6_own_presence_case(crate::auth::PrincipalKind::Human).await;
        let profile_did = &profile.document().profile_did;
        let before = crate::auth::principal_root_object_opens(missing.path()).len();
        assert!(
            port.check_own_operation(&operation, profile_did, NOW, false)
                .await
        );
        // Live channel: the granted call reads this Human's id-rule Profile.
        assert!(r6_opens_since(missing.path(), before).contains(&R6_ID_RULE_PROFILE.to_string()));
        crate::auth::r4_fixture::remove(missing.path(), &operation.principal);
        let (warnings, _guard) = r6_capture_warnings();
        let before = crate::auth::principal_root_object_opens(missing.path()).len();
        assert!(
            !port
                .check_own_operation(&operation, profile_did, NOW, false)
                .await
        );
        let opened = r6_opens_since(missing.path(), before);
        assert!(
            opened.is_empty(),
            "unresolved operation must read no principal-root object, not the id-rule Profile: {opened:?}"
        );
        r6_assert_unresolved_warning(&warnings);
    }

    fn remote_authority(
        fixture: &Fixture,
        display_name: &str,
        handle: Option<&str>,
    ) -> (
        DefaultConversationDeviceAuthority,
        crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
    ) {
        let (key, _) = generate_keypair();
        let device_did = crate::crypto::encode_signing_key_did(&key);
        let (person_key, _) = generate_keypair();
        let person_profile =
            crate::collaboration_profile_authority::signed_profile_document_for_test(
                &person_key,
                display_name,
                handle,
                1,
                None,
                NOW,
                vec![device_did],
            )
            .unwrap();
        let authority = DefaultConversationDeviceAuthority::new(
            key,
            fixture.profile.clone(),
            fixture.grant.clone(),
        )
        .unwrap();
        (authority, person_profile)
    }

    fn remote_presence(
        fixture: &Fixture,
        display_name: &str,
        handle: Option<&str>,
        now: u64,
    ) -> crate::collaboration_device_authority::PreparedDefaultConversationMessage {
        let (remote, remote_profile) = remote_authority(fixture, display_name, handle);
        remote
            .prepare_profile_outgoing(
                &remote_profile,
                CHAT_SERVICE,
                PRESENCE_PAYLOAD_TYPE,
                serde_json::json!({}),
                now,
                PRESENCE_TTL_SECS,
            )
            .unwrap()
    }

    fn binding(fixture: &Fixture, request_id: &str) -> EspRequestBinding {
        presence_request_binding(request_id, "runtime-principal", &fixture.person_profile).unwrap()
    }

    #[test]
    fn presence_authority_binding_and_explicit_nested_root_are_exact() {
        let temp = tempfile::tempdir().unwrap();
        let nested = temp.path().join("unusual/deep/runtime-data-root");
        let fixture = fixture_at(&nested);
        assert!(fixture
            .presence
            .test_shares_core_with(fixture.chat.test_core()));
        assert_eq!(fixture.core.product_data_root(), nested);
        assert!(fixture.presence.snapshot(NOW).unwrap().records().is_empty());
        assert!(!nested.join("collaboration").exists());

        let prepared = fixture
            .presence
            .prepare_presence(
                binding(&fixture, "presence-one"),
                &fixture.person_profile,
                NOW,
            )
            .unwrap();
        assert_eq!(prepared.display_name(), "Alice");
        assert_eq!(prepared.handle(), Some("alice"));
        assert_eq!(prepared.issued_at(), NOW);
        assert_eq!(prepared.expires_at(), NOW + PRESENCE_TTL_SECS);
        assert_eq!(
            prepared.sender_profile_did(),
            fixture.person_profile.document().profile_did
        );
        let signed: SignedCollaborationMessage =
            serde_json::from_slice(&prepared.envelope_bytes).unwrap();
        assert_eq!(signed.payload.network_id, NETWORK);
        assert_eq!(signed.payload.conversation_id, CONVERSATION);
        assert_eq!(signed.payload.sender_service, CHAT_SERVICE);
        assert_eq!(signed.payload.payload_type, PRESENCE_PAYLOAD_TYPE);
        assert_eq!(
            signed.payload.expires_at - signed.payload.created_at,
            PRESENCE_TTL_SECS
        );
        assert!(signed.payload.payload.get("network_id").is_none());
        assert!(signed.payload.payload.get("conversation_id").is_none());
        assert!(signed.payload.payload.get("sender_profile_did").is_none());

        let replay = fixture
            .presence
            .prepare_presence(
                binding(&fixture, "presence-one"),
                &fixture.person_profile,
                NOW,
            )
            .unwrap();
        assert_eq!(replay.envelope_sha256(), prepared.envelope_sha256());
        let (alternate_profile_key, _) = generate_keypair();
        let alternate_profile =
            crate::collaboration_profile_authority::signed_profile_document_for_test(
                &alternate_profile_key,
                "Changed",
                Some("alice"),
                1,
                None,
                NOW,
                vec![crate::crypto::encode_signing_key_did(&fixture.device_key)],
            )
            .unwrap();
        assert!(fixture
            .presence
            .prepare_presence(binding(&fixture, "presence-one"), &alternate_profile, NOW,)
            .is_err());
        let mut wrong = binding(&fixture, "wrong-context");
        wrong.resources = vec!["elastos://chat/message".to_string()];
        assert!(fixture
            .presence
            .prepare_presence(wrong, &fixture.person_profile, NOW)
            .is_err());

        let other_temp = tempfile::tempdir().unwrap();
        let other = fixture_at(other_temp.path());
        assert!(other
            .presence
            .project_prepared_presence(&prepared, NOW)
            .is_err());
        assert!(other.presence.snapshot(NOW).unwrap().records().is_empty());
    }

    #[test]
    fn chat_presence_and_unknown_handoffs_coexist_without_cross_consumption() {
        let temp = tempfile::tempdir().unwrap();
        let fixture = fixture_at(temp.path());
        let (remote, remote_profile) = remote_authority(&fixture, "Remote", Some("remote"));
        let presence = remote
            .prepare_profile_outgoing(
                &remote_profile,
                CHAT_SERVICE,
                PRESENCE_PAYLOAD_TYPE,
                serde_json::json!({}),
                NOW,
                PRESENCE_TTL_SECS,
            )
            .unwrap();
        let chat = remote
            .prepare_profile_outgoing(
                &remote_profile,
                CHAT_SERVICE,
                "elastos.chat.message/v1",
                serde_json::json!({"body":"hello"}),
                NOW + 1,
                300,
            )
            .unwrap();
        assert!(remote
            .prepare_profile_outgoing(
                &remote_profile,
                CHAT_SERVICE,
                "elastos.chat.future/v1",
                serde_json::json!({"value":true}),
                NOW + 2,
                300,
            )
            .is_err());
        let malformed_presence = remote
            .prepare_profile_outgoing(
                &remote_profile,
                CHAT_SERVICE,
                PRESENCE_PAYLOAD_TYPE,
                serde_json::json!({"extra":true}),
                NOW + 3,
                PRESENCE_TTL_SECS,
            )
            .unwrap();
        for message in [&presence, &chat] {
            fixture
                .core
                .accept_incoming_from_signed_source_for_test(message.envelope_bytes(), NOW + 4)
                .unwrap();
        }
        assert!(fixture
            .core
            .accept_incoming_from_signed_source_for_test(
                malformed_presence.envelope_bytes(),
                NOW + 4,
            )
            .is_err());
        assert_eq!(fixture.chat.pending_messages().unwrap().len(), 1);
        assert_eq!(fixture.presence.pending_presences().unwrap().len(), 1);
        assert_eq!(fixture.core.summary().unwrap().pending_product_handoffs, 2);

        let other_temp = tempfile::tempdir().unwrap();
        let other = fixture_at(other_temp.path());
        let handoffs = fixture.presence.pending_presences().unwrap();
        assert!(other
            .presence
            .project_handoff(&handoffs[0], NOW + 4)
            .is_err());
        fixture
            .presence
            .project_handoff(&handoffs[0], NOW + 4)
            .unwrap();
        assert_eq!(fixture.core.summary().unwrap().pending_product_handoffs, 1);
        assert_eq!(fixture.chat.pending_messages().unwrap().len(), 1);

        let chat_handoffs = fixture.chat.pending_messages().unwrap();
        fixture
            .chat
            .project_handoff(&fixture.data_root, &chat_handoffs[0])
            .unwrap();
        assert_eq!(fixture.core.summary().unwrap().pending_product_handoffs, 0);
        assert!(fixture.chat.pending_messages().unwrap().is_empty());
        assert!(fixture.presence.pending_presences().unwrap().is_empty());
        let snapshot = fixture.presence.snapshot(NOW + 4).unwrap();
        assert_eq!(snapshot.records().len(), 1);
        assert_eq!(snapshot.records()[0].display_name(), "Remote");
        assert_eq!(snapshot.records()[0].handle(), Some("remote"));
        assert_eq!(snapshot.records()[0].last_seen_at(), NOW);

        let restarted_core = Arc::new(
            CollaborationCore::new(
                &fixture.data_root,
                fixture.device_key.clone(),
                fixture.profile.clone(),
                fixture.grant.clone(),
                CHAT_ROOM_CAPSULE,
            )
            .unwrap(),
        );
        let restarted_presence =
            CollaborationPresenceProductPort::new(restarted_core.clone()).unwrap();
        assert_eq!(restarted_presence.snapshot(NOW + 4).unwrap(), snapshot);
        assert_eq!(
            restarted_core.summary().unwrap().pending_product_handoffs,
            0
        );
    }

    #[test]
    fn local_presence_projection_is_restart_safe_reordered_safe_and_expires_without_leave() {
        let temp = tempfile::tempdir().unwrap();
        let fixture = fixture_at(temp.path());
        let first = fixture
            .presence
            .prepare_presence(
                binding(&fixture, "local-first"),
                &fixture.person_profile,
                NOW,
            )
            .unwrap();
        assert!(fixture
            .chat
            .pending_outgoing_messages(NOW)
            .unwrap()
            .is_empty());
        assert_eq!(
            fixture
                .presence
                .pending_outgoing_presences(NOW)
                .unwrap()
                .len(),
            1
        );
        assert!(fixture.core.pending_outgoing(NOW).unwrap().is_empty());
        fixture
            .presence
            .project_prepared_presence(&first, NOW)
            .unwrap();
        fixture
            .presence
            .project_prepared_presence(&first, NOW)
            .unwrap();
        assert_eq!(fixture.core.pending_outgoing(NOW).unwrap().len(), 1);

        let newer = fixture
            .presence
            .prepare_presence(
                binding(&fixture, "local-newer"),
                &fixture.person_profile,
                NOW + 10,
            )
            .unwrap();
        fixture
            .presence
            .project_prepared_presence(&newer, NOW + 10)
            .unwrap();
        let before_reordered = fs::read(fixture.presence.read_model.state_path()).unwrap();
        let stale = fixture
            .presence
            .prepare_presence(
                binding(&fixture, "local-stale"),
                &fixture.person_profile,
                NOW + 5,
            )
            .unwrap();
        assert_eq!(
            fixture
                .presence
                .project_prepared_presence(&stale, NOW + 10)
                .unwrap(),
            CollaborationPresenceProjectionOutcome::Superseded
        );
        let equal_conflict = fixture
            .presence
            .prepare_presence(
                binding(&fixture, "local-equal"),
                &fixture.person_profile,
                NOW + 10,
            )
            .unwrap();
        assert_eq!(
            fixture
                .presence
                .project_prepared_presence(&equal_conflict, NOW + 10)
                .unwrap(),
            CollaborationPresenceProjectionOutcome::Superseded
        );
        assert_eq!(
            fs::read(fixture.presence.read_model.state_path()).unwrap(),
            before_reordered
        );
        assert!(fixture
            .core
            .pending_outgoing_product_projections(NOW + 10)
            .unwrap()
            .is_empty());
        let snapshot = fixture.presence.snapshot(NOW + 10).unwrap();
        assert_eq!(snapshot.records().len(), 1);
        assert_eq!(snapshot.records()[0].display_name(), "Alice");

        let restarted_core = Arc::new(
            CollaborationCore::new(
                &fixture.data_root,
                fixture.device_key,
                fixture.profile,
                fixture.grant,
                CHAT_ROOM_CAPSULE,
            )
            .unwrap(),
        );
        let restarted = CollaborationPresenceProductPort::new(restarted_core).unwrap();
        assert_eq!(restarted.snapshot(NOW + 10).unwrap(), snapshot);
        assert!(restarted
            .snapshot(NOW + 10 + PRESENCE_TTL_SECS)
            .unwrap()
            .records()
            .is_empty());
    }

    #[test]
    fn reordered_and_expired_incoming_presence_is_terminal_without_rollback() {
        let temp = tempfile::tempdir().unwrap();
        let fixture = fixture_at(&temp.path().join("reordered"));
        let (remote, remote_profile) = remote_authority(&fixture, "Newest", None);
        let newer = remote
            .prepare_profile_outgoing(
                &remote_profile,
                CHAT_SERVICE,
                PRESENCE_PAYLOAD_TYPE,
                serde_json::json!({}),
                NOW + 10,
                PRESENCE_TTL_SECS,
            )
            .unwrap();
        let older = remote
            .prepare_profile_outgoing(
                &remote_profile,
                CHAT_SERVICE,
                PRESENCE_PAYLOAD_TYPE,
                serde_json::json!({}),
                NOW + 5,
                PRESENCE_TTL_SECS,
            )
            .unwrap();
        let equal_conflict = remote
            .prepare_profile_outgoing(
                &remote_profile,
                CHAT_SERVICE,
                PRESENCE_PAYLOAD_TYPE,
                serde_json::json!({}),
                NOW + 10,
                PRESENCE_TTL_SECS,
            )
            .unwrap();
        for message in [&newer, &older, &equal_conflict] {
            fixture
                .core
                .accept_incoming_from_signed_source_for_test(message.envelope_bytes(), NOW + 11)
                .unwrap();
        }
        let handoffs = fixture.presence.pending_presences().unwrap();
        assert_eq!(handoffs.len(), 3);
        assert_eq!(
            fixture
                .presence
                .project_handoff(&handoffs[0], NOW + 11)
                .unwrap(),
            CollaborationPresenceProjectionOutcome::Applied
        );
        let newest_bytes = fs::read(fixture.presence.read_model.state_path()).unwrap();
        assert_eq!(
            fixture
                .presence
                .project_handoff(&handoffs[1], NOW + 11)
                .unwrap(),
            CollaborationPresenceProjectionOutcome::Superseded
        );
        assert_eq!(
            fixture
                .presence
                .project_handoff(&handoffs[2], NOW + 11)
                .unwrap(),
            CollaborationPresenceProjectionOutcome::Superseded
        );
        assert_eq!(
            fs::read(fixture.presence.read_model.state_path()).unwrap(),
            newest_bytes
        );
        assert_eq!(fixture.core.summary().unwrap().pending_product_handoffs, 0);
        let snapshot = fixture.presence.snapshot(NOW + 11).unwrap();
        assert_eq!(snapshot.records().len(), 1);
        assert_eq!(snapshot.records()[0].display_name(), "Newest");

        let expired_fixture = fixture_at(&temp.path().join("expired"));
        let expired = remote_presence(&expired_fixture, "Too late", None, NOW);
        expired_fixture
            .core
            .accept_incoming_from_signed_source_for_test(expired.envelope_bytes(), NOW + 1)
            .unwrap();
        let handoff = expired_fixture
            .presence
            .pending_presences()
            .unwrap()
            .remove(0);
        assert_eq!(
            expired_fixture
                .presence
                .project_handoff(&handoff, NOW + PRESENCE_TTL_SECS)
                .unwrap(),
            CollaborationPresenceProjectionOutcome::Expired
        );
        assert_eq!(
            expired_fixture
                .core
                .summary()
                .unwrap()
                .pending_product_handoffs,
            0
        );
        assert!(expired_fixture
            .presence
            .snapshot(NOW + PRESENCE_TTL_SECS)
            .unwrap()
            .records()
            .is_empty());
        assert!(!expired_fixture
            .data_root
            .join(PRESENCE_STATE_PARENT)
            .exists());
    }

    /// Other Homes say every 15 s that they are still there. Only their first
    /// word is saved; the list follows each of them all the same.
    #[test]
    fn renewed_presence_of_other_homes_saves_nothing() {
        fn saved(folder: &Path, into: &mut Vec<(PathBuf, u64, Vec<u8>)>) {
            use std::os::unix::fs::MetadataExt;
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                let metadata = fs::metadata(&path).unwrap();
                match metadata.is_dir() {
                    true => saved(&path, into),
                    // Each save puts another file in the place of this one.
                    false => into.push((path.clone(), metadata.ino(), fs::read(&path).unwrap())),
                }
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let fixture = fixture_at(temp.path());
        let folder = fixture.data_root.join("collaboration");
        let files = || {
            let mut files = Vec::new();
            saved(&folder, &mut files);
            files.sort();
            files
        };
        let homes: Vec<_> = ["Anna", "Ben"]
            .map(|name| remote_authority(&fixture, name, None))
            .into_iter()
            .collect();
        let announce = |(remote, profile): &(_, _), now: u64| {
            let remote: &DefaultConversationDeviceAuthority = remote;
            remote
                .prepare_profile_outgoing(
                    profile,
                    CHAT_SERVICE,
                    PRESENCE_PAYLOAD_TYPE,
                    serde_json::json!({}),
                    now,
                    PRESENCE_TTL_SECS,
                )
                .unwrap()
        };
        let receive = |now: u64| {
            for home in &homes {
                let message = announce(home, now);
                let accept = || {
                    let bytes = message.envelope_bytes();
                    let core = &fixture.core;
                    core.accept_incoming_from_signed_source_for_test(bytes, now)
                };
                assert!(accept().unwrap().product_handoff_pending());
                assert!(accept().unwrap().product_handoff_pending(), "it waits once");
            }
            let summary = fixture.core.summary().unwrap();
            assert_eq!(summary.pending_product_handoffs, homes.len());
            for handoff in fixture.presence.pending_presences().unwrap() {
                let outcome = fixture.presence.project_handoff(&handoff, now).unwrap();
                assert_eq!(outcome, CollaborationPresenceProjectionOutcome::Applied);
            }
            assert!(fixture.presence.pending_presences().unwrap().is_empty());
        };
        receive(NOW);
        let before = files();
        assert!(before.len() >= 2, "the first word of each Home is saved");
        for round in 1..=50 {
            receive(NOW + round * 15);
        }
        assert_eq!(files(), before, "100 announcements saved something");
        let now = NOW + 50 * 15;
        let snapshot = fixture.presence.snapshot(now).unwrap();
        assert_eq!(snapshot.records().len(), 2);
        assert!(snapshot.records().iter().all(|r| r.last_seen_at() == now));
        assert_eq!(fixture.presence.seen_device_dids(now).unwrap().len(), 2);

        // A late older word does not turn the list back, and a Home that is no
        // longer allowed leaves it.
        let late = announce(&homes[0], now - 5);
        let core = &fixture.core;
        core.accept_incoming_from_signed_source_for_test(late.envelope_bytes(), now)
            .unwrap();
        let handoff = fixture.presence.pending_presences().unwrap().remove(0);
        assert_eq!(
            fixture.presence.project_handoff(&handoff, now).unwrap(),
            CollaborationPresenceProjectionOutcome::Superseded
        );
        let gone = &homes[1].1.document().profile_did;
        assert!(fixture
            .presence
            .read_model
            .remove_sender(gone, None)
            .unwrap());
        let snapshot = fixture.presence.snapshot(now).unwrap();
        assert_eq!(snapshot.records().len(), 1);
        assert_eq!(snapshot.records()[0].last_seen_at(), now);
    }

    /// A member seen live in presence yields their device DID, never their
    /// Profile DID, until the presence expires.
    #[test]
    fn seen_device_dids_are_live_members_device_dids() {
        let temp = tempfile::tempdir().unwrap();
        let fixture = fixture_at(temp.path());
        assert!(fixture.presence.seen_device_dids(NOW).unwrap().is_empty());
        let (remote, remote_profile) = remote_authority(&fixture, "Seen", None);
        let message = remote
            .prepare_profile_outgoing(
                &remote_profile,
                CHAT_SERVICE,
                PRESENCE_PAYLOAD_TYPE,
                serde_json::json!({}),
                NOW,
                PRESENCE_TTL_SECS,
            )
            .unwrap();
        fixture
            .core
            .accept_incoming_from_signed_source_for_test(message.envelope_bytes(), NOW)
            .unwrap();
        let handoffs = fixture.presence.pending_presences().unwrap();
        assert_eq!(handoffs.len(), 1);
        assert_eq!(
            fixture.presence.project_handoff(&handoffs[0], NOW).unwrap(),
            CollaborationPresenceProjectionOutcome::Applied
        );
        assert_eq!(
            fixture.presence.seen_device_dids(NOW + 1).unwrap(),
            vec![remote_profile.sole_endpoint_did().unwrap().to_string()]
        );
        assert!(fixture
            .presence
            .seen_device_dids(NOW + PRESENCE_TTL_SECS)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn presence_capacity_prunes_expired_records_and_byte_overflow_fails_closed() {
        let temp = tempfile::tempdir().unwrap();
        let fixture = fixture_at(temp.path());
        for index in 0..MAX_PRESENCE_RECORDS {
            let message = remote_presence(&fixture, &format!("Peer {index}"), None, NOW);
            if let Err(error) = fixture
                .presence
                .read_model
                .project(message.envelope_bytes(), NOW)
            {
                let state_bytes = fs::metadata(fixture.presence.read_model.state_path())
                    .map(|metadata| metadata.len())
                    .unwrap_or_default();
                panic!(
                    "presence record {index} exceeded the state after {state_bytes} bytes: {error}"
                );
            }
        }
        assert_eq!(
            fixture.presence.snapshot(NOW).unwrap().records().len(),
            MAX_PRESENCE_RECORDS
        );
        let overflow = remote_presence(&fixture, "Overflow", None, NOW);
        let before = fs::read(fixture.presence.read_model.state_path()).unwrap();
        assert!(fixture
            .presence
            .read_model
            .project(overflow.envelope_bytes(), NOW)
            .is_err());
        assert_eq!(
            fs::read(fixture.presence.read_model.state_path()).unwrap(),
            before
        );

        let replacement = remote_presence(&fixture, "After expiry", None, NOW + PRESENCE_TTL_SECS);
        fixture
            .presence
            .read_model
            .project(replacement.envelope_bytes(), NOW + PRESENCE_TTL_SECS)
            .unwrap();
        let snapshot = fixture.presence.snapshot(NOW + PRESENCE_TTL_SECS).unwrap();
        assert_eq!(snapshot.records().len(), 1);
        assert_eq!(snapshot.records()[0].display_name(), "After expiry");

        let oversized = vec![b'x'; MAX_PRESENCE_STATE_BYTES + 1];
        fs::write(fixture.presence.read_model.state_path(), &oversized).unwrap();
        assert!(fixture.presence.snapshot(NOW + PRESENCE_TTL_SECS).is_err());
        assert_eq!(
            fs::read(fixture.presence.read_model.state_path()).unwrap(),
            oversized
        );
    }

    /// Home's list is full, by people or by the size of their Profiles, and
    /// 40 more people arrive. Those already shown stay, and a post written
    /// after that still reaches Chat.
    #[tokio::test]
    async fn a_post_arrives_while_more_people_are_here_than_home_can_show() {
        for devices in [1, 8] {
            let temp = tempfile::tempdir().unwrap();
            let fixture = fixture_at(temp.path());
            let sent = |name: &str, payload_type: &str, payload: serde_json::Value, ttl: u64| {
                let (device, _) = generate_keypair();
                let endpoints = std::iter::once(device.clone())
                    .chain((1..devices).map(|_| generate_keypair().0))
                    .map(|key| crate::crypto::encode_signing_key_did(&key))
                    .collect();
                let profile =
                    crate::collaboration_profile_authority::signed_profile_document_for_test(
                        &generate_keypair().0,
                        name,
                        None,
                        1,
                        None,
                        NOW,
                        endpoints,
                    )
                    .unwrap();
                DefaultConversationDeviceAuthority::new(
                    device,
                    fixture.profile.clone(),
                    fixture.grant.clone(),
                )
                .unwrap()
                .prepare_profile_outgoing(&profile, CHAT_SERVICE, payload_type, payload, NOW, ttl)
                .unwrap()
            };
            let here = |name: &str| {
                sent(
                    name,
                    PRESENCE_PAYLOAD_TYPE,
                    serde_json::json!({}),
                    PRESENCE_TTL_SECS,
                )
            };
            let refused = loop {
                let message = here("Shown");
                let book = &fixture.presence.read_model;
                if let Err(error) = book.project(message.envelope_bytes(), NOW) {
                    break error;
                }
            };
            assert!(refused.is::<NoRoomForPresence>(), "{refused:#}");
            let shown = fixture.presence.snapshot(NOW).unwrap();
            assert_eq!(shown.records().len() == MAX_PRESENCE_RECORDS, devices == 1);

            for late in 0..40 {
                let message = here("Later");
                fixture
                    .core
                    .accept_incoming_from_signed_source_for_test(message.envelope_bytes(), NOW)
                    .unwrap_or_else(|error| panic!("late person {late}: {error:#}"));
                // The worker projects what waits, and goes on after a refusal.
                for handoff in fixture.presence.pending_presences().unwrap() {
                    let _ = fixture
                        .presence
                        .project_authorized_handoff(&handoff, NOW)
                        .await;
                }
            }
            assert!(fixture.presence.pending_presences().unwrap().is_empty());
            assert_eq!(fixture.presence.snapshot(NOW).unwrap(), shown);

            let post = sent(
                "Author",
                "elastos.chat.message/v1",
                serde_json::json!({ "body": "still here" }),
                crate::collaboration_product::CHAT_MESSAGE_TTL_SECS,
            );
            fixture
                .core
                .accept_incoming_from_signed_source_for_test(post.envelope_bytes(), NOW)
                .unwrap();
            assert_eq!(fixture.chat.pending_messages().unwrap().len(), 1);
        }
    }

    #[test]
    fn presence_read_model_is_owner_only_symlink_safe_and_corruption_preserving() {
        let temp = tempfile::tempdir().unwrap();
        let empty = fixture_at(&temp.path().join("empty"));
        assert!(empty.presence.snapshot(NOW).unwrap().records().is_empty());
        assert!(!empty.data_root.join("collaboration").exists());

        let symlink_root = temp.path().join("symlink-root");
        let target = temp.path().join("symlink-target");
        fs::create_dir_all(&symlink_root).unwrap();
        fs::create_dir_all(&target).unwrap();
        symlink(&target, symlink_root.join("collaboration")).unwrap();
        let symlink_fixture = fixture_at(&symlink_root);
        assert!(symlink_fixture.presence.snapshot(NOW).is_err());
        assert!(!target.join("default-conversation-presence").exists());

        let managed = fixture_at(&temp.path().join("managed"));
        let prepared = managed
            .presence
            .prepare_presence(binding(&managed, "managed"), &managed.person_profile, NOW)
            .unwrap();
        managed
            .presence
            .project_prepared_presence(&prepared, NOW)
            .unwrap();
        let state_path = managed.presence.read_model.state_path();
        let lock_path = managed.presence.read_model.lock_path();
        assert_eq!(
            fs::metadata(&state_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&lock_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(state_path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );

        let original = fs::read(&state_path).unwrap();
        fs::set_permissions(&state_path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(managed.presence.snapshot(NOW).is_err());
        assert_eq!(fs::read(&state_path).unwrap(), original);
        fs::set_permissions(&state_path, fs::Permissions::from_mode(0o600)).unwrap();

        fs::write(&state_path, b"{}").unwrap();
        assert!(managed.presence.snapshot(NOW).is_err());
        assert_eq!(fs::read(&state_path).unwrap(), b"{}");
        fs::write(&state_path, &original).unwrap();

        let state_target = temp.path().join("presence-state-target");
        fs::write(&state_target, &original).unwrap();
        fs::remove_file(&state_path).unwrap();
        symlink(&state_target, &state_path).unwrap();
        assert!(managed.presence.snapshot(NOW).is_err());
        fs::remove_file(&state_path).unwrap();
        fs::write(&state_path, &original).unwrap();
        fs::set_permissions(&state_path, fs::Permissions::from_mode(0o600)).unwrap();

        let lock_target = temp.path().join("presence-lock-target");
        fs::write(&lock_target, b"").unwrap();
        fs::remove_file(&lock_path).unwrap();
        symlink(&lock_target, &lock_path).unwrap();
        let newer = managed
            .presence
            .prepare_presence(
                binding(&managed, "managed-newer"),
                &managed.person_profile,
                NOW + 1,
            )
            .unwrap();
        assert!(managed
            .presence
            .project_prepared_presence(&newer, NOW + 1)
            .is_err());
        assert_eq!(fs::read(&state_path).unwrap(), original);
    }
}
