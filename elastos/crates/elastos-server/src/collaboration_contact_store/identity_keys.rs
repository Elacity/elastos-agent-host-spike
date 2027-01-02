//! Which key speaks for a contact, and what happens when that changes.
//!
//! A stolen key signs as well as the person does, so a new key counts only
//! with a proof the thief does not have: the renewal key this Home was told of
//! before, or the digits that somebody on this Home typed in after asking the
//! person. Without either, the contact waits on hold: the old key is in two
//! hands, and nothing goes out to or comes in from either of them.
//!
//! All of this lives in a file of its own. The two contact files keep the last
//! Profile from before the exchange, so a Home of an earlier version can still
//! read them.

use super::*;
use crate::identity_renewal::{
    chain_relation, clean_identity_key_digits, identity_key_digits, verify_renewal_chain,
    verify_renewal_key_notice, ChainRelation, SignedRenewalKeyNotice, SignedRenewalStep,
};

const IDENTITY_KEY_STORE_SCHEMA: &str = "elastos.people.identity-key-store/v1";
const PEOPLE_IDENTITY_KEY_STATE_OBJECT_PATH: &str =
    ".AppData/ElastOS/People/identity-key-state.json";
/// Contacts, removed contacts and requests by ID together stay below this.
const MAX_KNOWN_IDENTITIES: usize = 256;
const MAX_CLAIMED_DIGITS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct IdentityKeyStoreState {
    schema: String,
    binding: ContactStoreBinding,
    /// Sorted by ID, one record each.
    identities: Vec<KnownIdentity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct KnownIdentity {
    profile_did: String,
    /// The renewal key this contact named before any exchange. The first one
    /// stands: a thief could name another.
    renewal_key_notice: Option<SignedRenewalKeyNotice>,
    /// The steps this Home accepted, up to the key that counts now.
    renewals: Vec<SignedRenewalStep>,
    /// The newest Profile signed with the key that counts now, once there was
    /// an exchange.
    head: Option<StoredAcceptedProfileHead>,
    on_hold: bool,
    /// The digits of the new keys that came while on hold, the newest last.
    /// They only tell a typing mistake at once and are never shown.
    claimed_digits: Vec<String>,
    /// What somebody on this Home typed in. Only the key with these digits
    /// counts then, also when it comes later.
    typed_digits: Option<String>,
    /// The key itself, when they came with an ID that names it. What this Home
    /// seals for the person before their key arrives is sealed for this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    handed_over_key: Option<String>,
}

impl KnownIdentity {
    fn new(profile_did: &str) -> Self {
        Self {
            profile_did: profile_did.to_string(),
            renewal_key_notice: None,
            renewals: Vec::new(),
            head: None,
            on_hold: false,
            claimed_digits: Vec::new(),
            typed_digits: None,
            handed_over_key: None,
        }
    }

    /// The renewal key that has to sign the next step, as far as it is known.
    fn expected_renewal_key(&self) -> Option<&str> {
        match self.renewals.last() {
            Some(last) => Some(&last.statement.next_renewal_key_did),
            None => (self.renewal_key_notice.as_ref()).map(|notice| &*notice.renewal_key_did),
        }
    }
}

/// What a signed Profile says about the key of the identity it is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyVerdict {
    /// The key that counts here already.
    Known,
    /// A new key with a proof.
    Proven,
    /// A new key, and nothing here can tell whose it is.
    Unproven,
}

/// What typing the digits led to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TypedDigits {
    /// A key with these digits came already; it counts as soon as it comes again.
    Fit,
    /// No key with these digits came yet. Home goes on waiting for it.
    NotSeenYet,
}

impl IdentityKeyStoreState {
    fn position(&self, profile_did: &str) -> Result<usize, usize> {
        self.identities
            .binary_search_by(|known| known.profile_did.as_str().cmp(profile_did))
    }

    fn get(&self, profile_did: &str) -> Option<&KnownIdentity> {
        self.position(profile_did)
            .ok()
            .map(|position| &self.identities[position])
    }

    pub(super) fn is_on_hold(&self, profile_did: &str) -> bool {
        self.get(profile_did).is_some_and(|known| known.on_hold)
    }

    fn renewals(&self, profile_did: &str) -> &[SignedRenewalStep] {
        self.get(profile_did)
            .map_or(&[], |known| known.renewals.as_slice())
    }

    /// Signed by a key that parts from the one that counts here.
    pub(super) fn conflicts_with(&self, profile: &VerifiedCollaborationProfileDocument) -> bool {
        let document = profile.document();
        chain_relation(
            self.renewals(&document.profile_did),
            &document.identity_renewals,
        ) == ChainRelation::Conflict
    }
}

fn chain_has_digits(profile_did: &str, chain: &[SignedRenewalStep], digits: &str) -> bool {
    chain
        .iter()
        .any(|step| identity_key_digits(profile_did, &step.statement.new_key_did) == digits)
}

/// Judges the key of a verified Profile against what this Home knows. The
/// number of the step decides which key is later; no time does.
pub(super) fn judge_identity_key(
    loaded: &LoadedState,
    profile: &VerifiedCollaborationProfileDocument,
) -> anyhow::Result<KeyVerdict> {
    let document = profile.document();
    let shown = &document.identity_renewals;
    let Some(known) = loaded.identity_keys.get(&document.profile_did) else {
        return Ok(if shown.is_empty() {
            KeyVerdict::Known
        } else {
            KeyVerdict::Unproven
        });
    };
    let relation = chain_relation(&known.renewals, shown);
    if relation == ChainRelation::Earlier {
        anyhow::bail!("this Profile is signed with a key that was exchanged");
    }
    if let Some(typed) = &known.typed_digits {
        // Somebody asked the person: this outweighs whatever came by itself.
        if chain_has_digits(&document.profile_did, shown, typed) {
            return Ok(KeyVerdict::Proven);
        }
        anyhow::bail!("this Profile is not signed with the key that was confirmed here");
    }
    match relation {
        ChainRelation::Same if known.on_hold => {
            anyhow::bail!("this contact waits until their new key is confirmed")
        }
        ChainRelation::Same => Ok(KeyVerdict::Known),
        ChainRelation::Later => {
            let next = &shown[known.renewals.len()].statement;
            match known.expected_renewal_key() {
                Some(expected) if expected == next.renewal_key_did => Ok(KeyVerdict::Proven),
                Some(_) => anyhow::bail!("this new key was not made with the known renewal key"),
                None => Ok(KeyVerdict::Unproven),
            }
        }
        ChainRelation::Conflict | ChainRelation::Earlier => {
            anyhow::bail!("this Profile is signed with a key that does not count here")
        }
    }
}

/// The same for the key of a request or an answer. A new key of somebody this
/// Home never met is as good as a first key; of somebody it has met, it needs a
/// proof.
fn judge_key_of_request(
    loaded: &LoadedState,
    profile: &VerifiedCollaborationProfileDocument,
) -> anyhow::Result<KeyVerdict> {
    let document = profile.document();
    let verdict = judge_identity_key(loaded, profile)?;
    let met_with_another_key = || {
        held_profiles(loaded).any(|held| {
            held.document().profile_did == document.profile_did
                && held.document().identity_renewals != document.identity_renewals
        })
    };
    if verdict == KeyVerdict::Unproven && met_with_another_key() {
        anyhow::bail!("a known person shows a new key without a proof");
    }
    Ok(verdict)
}

/// Refuses a request or an answer whose key does not count. Without a proof of
/// this person's own, what this whole Home has seen in Community counts too.
/// [`CollaborationContactReadSnapshot::request_key_counts`] foretells the answer.
pub(super) fn require_identity_key(
    data_root: &Path,
    loaded: &LoadedState,
    profile: &VerifiedCollaborationProfileDocument,
) -> anyhow::Result<()> {
    // Before `admit`, which remembers the exchange for this whole Home.
    if judge_key_of_request(loaded, profile)? == KeyVerdict::Proven {
        return Ok(());
    }
    if !crate::known_identity_keys::admit(data_root, profile)? {
        anyhow::bail!("this person has exchanged the key of this Profile");
    }
    Ok(())
}

/// The key of an accepted Profile counts from now on.
pub(super) fn accept_identity_key(
    loaded: &mut LoadedState,
    profile: &VerifiedCollaborationProfileDocument,
) -> anyhow::Result<()> {
    let document = profile.document();
    if document.identity_renewals.is_empty()
        && loaded.identity_keys.get(&document.profile_did).is_none()
    {
        return Ok(());
    }
    let known = known_identity_mut(loaded, &document.profile_did)?;
    if known.renewals != document.identity_renewals {
        known.renewals = document.identity_renewals.clone();
        known.head = None;
    }
    known.on_hold = false;
    known.claimed_digits.clear();
    known.typed_digits = None;
    known.handed_over_key = None;
    Ok(())
}

fn known_identity_mut<'a>(
    loaded: &'a mut LoadedState,
    profile_did: &str,
) -> anyhow::Result<&'a mut KnownIdentity> {
    if loaded.identity_keys.position(profile_did).is_err()
        && loaded.identity_keys.identities.len() >= MAX_KNOWN_IDENTITIES
    {
        // Somebody whom nothing here speaks of any more gives their place back.
        let met: HashSet<String> = held_profiles(loaded)
            .map(|held| held.document().profile_did.clone())
            .chain(
                loaded
                    .profile_requests
                    .values()
                    .map(|request| request.recipient_profile_did().to_string()),
            )
            .collect();
        loaded
            .identity_keys
            .identities
            .retain(|known| met.contains(&known.profile_did));
        if loaded.identity_keys.identities.len() >= MAX_KNOWN_IDENTITIES {
            anyhow::bail!("too many identity keys are known here");
        }
    }
    let position = match loaded.identity_keys.position(profile_did) {
        Ok(position) => position,
        Err(position) => {
            loaded
                .identity_keys
                .identities
                .insert(position, KnownIdentity::new(profile_did));
            position
        }
    };
    Ok(&mut loaded.identity_keys.identities[position])
}

impl CollaborationContactReadSnapshot<'_> {
    /// Whether this Home goes by `key_did` for this ID already, because it took
    /// the key or because somebody handed over an ID that names it. What was
    /// handed over last counts alone. `asked_in` is their request that waits
    /// for an answer here, if any; it brings a key of its own.
    pub(crate) fn expects_identity_key(
        &self,
        profile_did: &str,
        key_did: &str,
        asked_in: Option<&str>,
    ) -> bool {
        let Some(loaded) = self.loaded.as_ref() else {
            return false;
        };
        let known = loaded.identity_keys.get(profile_did);
        if let Some(typed) = known.and_then(|known| known.typed_digits.as_deref()) {
            return typed == identity_key_digits(profile_did, key_did);
        }
        names_key(loaded.identity_keys.renewals(profile_did), key_did)
            || asked_in.is_some_and(|request| self.request_names_identity_key(request, key_did))
    }

    /// Whether the person who sent this request has or had `key_did`.
    pub(crate) fn request_names_identity_key(&self, request_hash: &str, key_did: &str) -> bool {
        self.request_profile(request_hash)
            .is_some_and(|(_, profile)| names_key(&profile.document().identity_renewals, key_did))
    }

    /// Whether this request, which waits in Inbox, can be accepted there as far
    /// as its key goes: what [`require_identity_key`] will say. An error says
    /// that this Home could not look.
    pub(crate) fn request_key_counts(&self, request_hash: &str) -> anyhow::Result<bool> {
        let Some((loaded, profile)) = self.request_profile(request_hash) else {
            return Ok(false);
        };
        match judge_key_of_request(loaded, profile) {
            Err(_) => Ok(false),
            Ok(KeyVerdict::Proven) => Ok(true),
            Ok(_) => crate::known_identity_keys::counts(&self.store.data_root, profile),
        }
    }

    fn request_profile(
        &self,
        request_hash: &str,
    ) -> Option<(&LoadedState, &VerifiedCollaborationProfileDocument)> {
        let loaded = self.loaded.as_ref()?;
        let by_did = loaded.profile_requests.get(request_hash);
        let profile = by_did.map(|request| request.profile()).or_else(|| {
            let listed = loaded.requests.get(request_hash);
            listed.map(|request| request.profile())
        })?;
        Some((loaded, profile))
    }
}

fn names_key(renewals: &[SignedRenewalStep], key_did: &str) -> bool {
    (renewals.iter()).any(|step| step.statement.new_key_did == key_did)
}

/// An ID that a person handed over after an exchange names their new key. Whoever
/// adds them by it accepts no other key for this ID. Answers whether that is new.
pub(super) fn go_by_handed_over_key(
    loaded: &mut LoadedState,
    local_profile_did: &str,
    profile_did: &str,
    key_did: &str,
) -> anyhow::Result<bool> {
    validate_canonical_did(profile_did, "expected identity")?;
    validate_canonical_did(key_did, "expected identity key")?;
    if names_key(loaded.identity_keys.renewals(profile_did), key_did) {
        // The key that this Home took already takes the place of a wrong one.
        let known = known_identity_mut(loaded, profile_did)?;
        let changed = known.typed_digits.take().is_some();
        known.handed_over_key = None;
        if changed {
            known.on_hold = !known.claimed_digits.is_empty();
        }
        return Ok(changed);
    }
    let is_contact = derive_contacts(loaded, local_profile_did)?
        .iter()
        .any(|contact| contact.remote_profile_did() == profile_did);
    let digits = identity_key_digits(profile_did, key_did);
    let known = known_identity_mut(loaded, profile_did)?;
    let changed = known.typed_digits.as_ref() != Some(&digits);
    known.typed_digits = Some(digits);
    known.handed_over_key = Some(key_did.to_string());
    // A contact whose new key was handed over, but did not come yet.
    known.on_hold |= is_contact;
    Ok(changed)
}

/// Community and rooms go by what this whole Home knows. A key that counts for
/// a contact here counts there too.
fn share_identity_key(
    data_dir: &Path,
    principal_id: &str,
    known: &KnownIdentity,
) -> anyhow::Result<()> {
    if known.renewals.is_empty() {
        return Ok(());
    }
    let admin = crate::custody_consent::principal_is_admin(data_dir, principal_id)?;
    crate::known_identity_keys::prove(data_dir, &known.profile_did, &known.renewals, admin)
}

impl CollaborationContactStore {
    pub(super) fn empty_identity_keys(&self) -> IdentityKeyStoreState {
        IdentityKeyStoreState {
            schema: IDENTITY_KEY_STORE_SCHEMA.to_string(),
            binding: self.state_binding(),
            identities: Vec::new(),
        }
    }

    /// The key to seal words for this person with: the one in the ID that they
    /// handed over, else the one that this person here knows, else the one that
    /// this whole Home has seen.
    pub(crate) fn key_to_write_to(&self, profile_did: &str) -> anyhow::Result<String> {
        let keys = self.read_identity_keys()?;
        let known = keys.get(profile_did);
        if let Some(handed_over) = known.and_then(|known| known.handed_over_key.clone()) {
            return Ok(handed_over);
        }
        match keys.renewals(profile_did).last() {
            Some(last) => Ok(last.statement.new_key_did.clone()),
            None => crate::known_identity_keys::current_key(&self.data_root, profile_did),
        }
    }

    pub(super) fn read_identity_keys(&self) -> anyhow::Result<IdentityKeyStoreState> {
        let uri = identity_key_state_object_uri(&self.localhost_root);
        let Some(bytes) = self.read_state_object(&uri)? else {
            return Ok(self.empty_identity_keys());
        };
        // Not compared byte for byte: a later version may have written fields
        // that this one does not know, and Undo brings this one back.
        serde_json::from_slice(&bytes).context("invalid identity key store")
    }

    pub(super) fn write_identity_keys(&self, state: &IdentityKeyStoreState) -> anyhow::Result<()> {
        let bytes = canonical_identity_key_bytes(state)?;
        if bytes.len() > MAX_CONTACT_STORE_STATE_BYTES {
            anyhow::bail!("identity key store exceeds its byte limit");
        }
        let uri = identity_key_state_object_uri(&self.localhost_root);
        write_protected_principal_root_object(
            &self.data_root,
            &self.principal_id,
            &self.localhost_root,
            &uri,
            &self.state_path_for_uri(&uri)?,
            &bytes,
        )
    }

    /// See [`share_identity_key`]. When that cannot be written, the first
    /// Profile with the new key brings it there.
    pub(super) fn share_new_identity_keys(
        &self,
        before: &IdentityKeyStoreState,
        now: &IdentityKeyStoreState,
    ) {
        for known in &now.identities {
            if before.renewals(&known.profile_did) == known.renewals {
                continue;
            }
            if let Err(error) = share_identity_key(&self.data_root, &self.principal_id, known) {
                tracing::warn!("a contact's new key is not known in Community yet: {error:#}");
            }
        }
    }

    /// Verifies the file and lets the Profiles after an exchange stand in
    /// front of those from before it.
    pub(super) fn load_identity_keys(
        &self,
        loaded: &mut LoadedState,
        state: IdentityKeyStoreState,
    ) -> anyhow::Result<()> {
        if state.binding != self.state_binding() {
            anyhow::bail!("identity key store belongs to another Profile");
        }
        verify_identity_keys(&state)?;
        for known in &state.identities {
            if let Some(head) = &known.head {
                let verified = stored_head_document(head)?;
                loaded.accepted_profile_heads.insert(
                    known.profile_did.clone(),
                    (verified, head.delivered_by_device_did.clone()),
                );
            }
        }
        loaded.identity_keys = state;
        Ok(())
    }

    /// The renewal key a contact names ahead of time. Only the first one
    /// counts, and only while their first key still does.
    pub(crate) fn apply_renewal_key_notice(
        &self,
        notice: &SignedRenewalKeyNotice,
        delivered_by_endpoint_did: &str,
        now: u64,
    ) -> anyhow::Result<ContactStoreWrite> {
        verify_renewal_key_notice(notice)?;
        self.with_mutation(now, |loaded| {
            let profile_did = notice.profile_did.as_str();
            let contacts = derive_contacts(loaded, &self.local_profile_did)?;
            let contact = contacts
                .iter()
                .find(|contact| contact.remote_profile_did() == profile_did)
                .ok_or_else(|| anyhow::anyhow!("renewal key does not belong to a contact"))?;
            if contact.remote_presence_device_did() != delivered_by_endpoint_did {
                anyhow::bail!("renewal key did not arrive from the contact's endpoint");
            }
            let known = loaded.identity_keys.get(profile_did);
            if known.is_some_and(|known| !known.renewals.is_empty()) {
                anyhow::bail!("this renewal key is signed with a key that was exchanged");
            }
            if let Some(first) = known.and_then(|known| known.renewal_key_notice.as_ref()) {
                if first.renewal_key_did != notice.renewal_key_did {
                    anyhow::bail!("this contact named another renewal key before");
                }
                return Ok((ContactStoreWrite::Replayed, false));
            }
            known_identity_mut(loaded, profile_did)?.renewal_key_notice = Some(notice.clone());
            Ok((ContactStoreWrite::Recorded, true))
        })
    }

    /// Takes the first Profile of a new key, or puts the contact on hold.
    /// `steps` was verified as one chain; its head is authorized for
    /// `delivered_by_endpoint_did`.
    pub(super) fn apply_new_identity_key(
        &self,
        loaded: &mut LoadedState,
        head: &VerifiedCollaborationProfileDocument,
        delivered_by_endpoint_did: &str,
        verdict: KeyVerdict,
    ) -> anyhow::Result<(ContactStoreWrite, bool)> {
        let document = head.document();
        let profile_did = document.profile_did.as_str();
        if verdict == KeyVerdict::Unproven {
            let digits = identity_key_digits(profile_did, head.signed_envelope().signer_did());
            let known = known_identity_mut(loaded, profile_did)?;
            let changed = !known.on_hold || known.claimed_digits.last() != Some(&digits);
            known.on_hold = true;
            known.claimed_digits.retain(|claimed| *claimed != digits);
            known.claimed_digits.push(digits);
            if known.claimed_digits.len() > MAX_CLAIMED_DIGITS {
                known.claimed_digits.remove(0);
            }
            return Ok((ContactStoreWrite::OnHold, changed));
        }
        accept_identity_key(loaded, head)?;
        self.record_renewed_head(loaded, head, delivered_by_endpoint_did)?;
        Ok((ContactStoreWrite::Recorded, true))
    }

    pub(super) fn record_renewed_head(
        &self,
        loaded: &mut LoadedState,
        head: &VerifiedCollaborationProfileDocument,
        delivered_by_endpoint_did: &str,
    ) -> anyhow::Result<()> {
        known_identity_mut(loaded, &head.document().profile_did)?.head =
            Some(StoredAcceptedProfileHead {
                signed_profile: serde_json::to_string(head.signed_envelope())?,
                delivered_by_device_did: delivered_by_endpoint_did.to_string(),
            });
        Ok(())
    }

    /// Somebody on this Home asked the contact and types the digits that the
    /// contact's Home shows. It is their proof, so nothing arrives with it.
    pub(crate) fn type_identity_digits(
        &self,
        profile_did: &str,
        typed: &str,
        now: u64,
    ) -> anyhow::Result<TypedDigits> {
        let digits = clean_identity_key_digits(typed)?;
        self.with_mutation(now, |loaded| {
            if !loaded.identity_keys.is_on_hold(profile_did) {
                return Err(crate::identity_renewal::RenewalRefusal::new(say!(
                    "server.this_contact_does_not_wait_for_a_new_key"
                ))
                .into());
            }
            let known = known_identity_mut(loaded, profile_did)?;
            let outcome = if known.claimed_digits.contains(&digits) {
                TypedDigits::Fit
            } else {
                TypedDigits::NotSeenYet
            };
            let changed = known.typed_digits.as_ref() != Some(&digits);
            known.typed_digits = Some(digits);
            if changed {
                known.handed_over_key = None;
            }
            Ok((outcome, changed))
        })
    }

    /// See [`go_by_handed_over_key`], for somebody who needs no request.
    pub(crate) fn expect_identity_key(
        &self,
        profile_did: &str,
        key_did: &str,
        now: u64,
    ) -> anyhow::Result<()> {
        self.with_mutation(now, |loaded| {
            let changed =
                go_by_handed_over_key(loaded, &self.local_profile_did, profile_did, key_did)?;
            Ok(((), changed))
        })
    }
}

fn verify_identity_keys(state: &IdentityKeyStoreState) -> anyhow::Result<()> {
    if state.schema != IDENTITY_KEY_STORE_SCHEMA {
        anyhow::bail!("identity key store schema is not current");
    }
    if state.identities.len() > MAX_KNOWN_IDENTITIES
        || state
            .identities
            .windows(2)
            .any(|pair| pair[0].profile_did >= pair[1].profile_did)
    {
        anyhow::bail!("identity key store is not one sorted record for each person");
    }
    for known in &state.identities {
        verify_renewal_chain(&known.profile_did, &known.renewals)?;
        if let Some(notice) = &known.renewal_key_notice {
            verify_renewal_key_notice(notice)?;
            if notice.profile_did != known.profile_did {
                anyhow::bail!("stored renewal key belongs to another identity");
            }
        }
        if let Some(head) = &known.head {
            let verified = stored_head_document(head)?;
            if verified.document().profile_did != known.profile_did
                || known.renewals.is_empty()
                || verified.document().identity_renewals != known.renewals
                || verified.sole_endpoint_did()? != head.delivered_by_device_did
            {
                anyhow::bail!("stored Profile does not fit the identity key that counts");
            }
        }
        if known.claimed_digits.len() > MAX_CLAIMED_DIGITS {
            anyhow::bail!("identity key store holds too many waiting keys");
        }
        if let Some(key_did) = &known.handed_over_key {
            validate_canonical_did(key_did, "handed over identity key")?;
            if known.typed_digits.as_deref()
                != Some(&*identity_key_digits(&known.profile_did, key_did))
            {
                anyhow::bail!("a handed over identity key does not fit its digits");
            }
        }
        for digits in known.claimed_digits.iter().chain(&known.typed_digits) {
            if clean_identity_key_digits(digits)? != *digits {
                anyhow::bail!("stored identity key digits are not canonical");
            }
        }
    }
    Ok(())
}

fn identity_key_state_object_uri(localhost_root: &str) -> String {
    format!("{localhost_root}/{PEOPLE_IDENTITY_KEY_STATE_OBJECT_PATH}")
}

fn canonical_identity_key_bytes(state: &IdentityKeyStoreState) -> anyhow::Result<Vec<u8>> {
    Ok(serde_json::to_vec(&serde_json::to_value(state)?)?)
}

fn read_identity_key_file(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<Option<(PathBuf, IdentityKeyStoreState)>> {
    let uri = identity_key_state_object_uri(localhost_root);
    let path = rooted_localhost_fs_path(data_dir, &uri)
        .ok_or_else(|| anyhow::anyhow!("invalid identity key store root"))?;
    if !path.exists() {
        return Ok(None);
    }
    let bytes = crate::auth::read_principal_root_object(
        data_dir,
        principal_id,
        localhost_root,
        &uri,
        &path,
    )?;
    let state = serde_json::from_slice(&bytes)
        .context("identity key store is not a current-schema store")?;
    verify_identity_keys(&state)?;
    Ok(Some((path, state)))
}

/// What this Home knows of its contacts' keys, for the Recovery Kit. `None`
/// when no contact ever named or exchanged a key.
pub(crate) fn export_identity_keys_for_recovery(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
) -> anyhow::Result<Option<serde_json::Value>> {
    read_identity_key_file(data_dir, principal_id, localhost_root)?
        .map(|(_, state)| serde_json::to_value(state).map_err(anyhow::Error::from))
        .transpose()
}

/// Joins what a Recovery Kit knew with what this Home knows. Nothing that is
/// known here goes: a Kit from before an exchange would bring a stolen key back.
/// Community and rooms on this Home hear of these keys too. Until they do, a
/// thief could speak there as a contact, so a failure is told.
pub(crate) fn restore_identity_keys_for_recovery(
    data_dir: &Path,
    principal_id: &str,
    localhost_root: &str,
    state_value: &serde_json::Value,
    expected_profile_did: &str,
) -> anyhow::Result<()> {
    let mut kit = validated_identity_keys_for_recovery(state_value, expected_profile_did)?;
    // As with the contacts, the Kit replaces a file that cannot be read.
    if let Ok(Some((_, here))) = read_identity_key_file(data_dir, principal_id, localhost_root) {
        for known in here.identities {
            match kit.position(&known.profile_did) {
                Err(position) => kit.identities.insert(position, known),
                Ok(position) => {
                    let theirs = &mut kit.identities[position];
                    if chain_relation(&known.renewals, &theirs.renewals) != ChainRelation::Later {
                        let named_in_kit = theirs.renewal_key_notice.take();
                        *theirs = known;
                        if theirs.renewal_key_notice.is_none() {
                            theirs.renewal_key_notice = named_in_kit;
                        }
                    }
                }
            }
        }
        verify_identity_keys(&kit)?;
    }
    let uri = identity_key_state_object_uri(localhost_root);
    let path = rooted_localhost_fs_path(data_dir, &uri)
        .ok_or_else(|| anyhow::anyhow!("invalid identity key store root"))?;
    write_protected_principal_root_object(
        data_dir,
        principal_id,
        localhost_root,
        &uri,
        &path,
        &canonical_identity_key_bytes(&kit)?,
    )?;
    kit.identities
        .iter()
        .try_for_each(|known| share_identity_key(data_dir, principal_id, known))
}

fn validated_identity_keys_for_recovery(
    state_value: &serde_json::Value,
    expected_profile_did: &str,
) -> anyhow::Result<IdentityKeyStoreState> {
    let state = IdentityKeyStoreState::deserialize(state_value)
        .context("recovered identity key store is not a current-schema store")?;
    if state.binding.local_profile_did != expected_profile_did {
        anyhow::bail!("recovered identity key store is bound to another Profile");
    }
    verify_identity_keys(&state)?;
    Ok(state)
}
