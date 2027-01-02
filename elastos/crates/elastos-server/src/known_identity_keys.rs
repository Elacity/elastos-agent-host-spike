//! The identity keys that this Home has seen exchanged, for everybody it meets
//! in Community and in rooms, contact or not.
//!
//! An exchange carries the signature of the key it replaces. So whoever shows
//! one tells every Home that the earlier key is finished, and this Home takes
//! nothing signed with that key any more. Of two exchanges that part from each
//! other, the first one stands here; a proof that somebody on this Home gave
//! for a contact (`collaboration_contact_store::identity_keys`) outweighs it.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::collaboration_core::{
    ensure_owner_only_directory, lock_owner_only_file, validate_owner_only_regular_file,
};
use crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument;
use crate::identity_renewal::{
    chain_relation, verify_renewal_chain, ChainRelation, SignedRenewalStep,
};

const KNOWN_KEYS_SCHEMA: &str = "elastos.known-identity-keys/v1";
const KNOWN_KEYS_DIR: &str = "collaboration";
const KNOWN_KEYS_FILE: &str = "known-identity-keys.json";
const KNOWN_KEYS_LOCK_FILE: &str = "known-identity-keys.lock";
const MAX_KNOWN_KEYS: usize = 512;
const MAX_KNOWN_KEYS_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct KnownKeys {
    schema: String,
    /// In the order in which this Home met them.
    identities: Vec<KnownKey>,
}

#[derive(Serialize, Deserialize)]
struct KnownKey {
    profile_did: String,
    renewals: Vec<SignedRenewalStep>,
    /// Somebody on this Home has a proof, so a flood of strangers does not
    /// push this one out.
    proven: bool,
}

/// Whether the key of a verified Profile counts here, for somebody this Home
/// meets; it remembers their exchange. An error says that this Home could not
/// look, which is neither yes nor no.
pub(crate) fn admit(
    data_root: &Path,
    profile: &VerifiedCollaborationProfileDocument,
) -> anyhow::Result<bool> {
    let document = profile.document();
    match relation(&load(data_root)?, profile) {
        ChainRelation::Same => return Ok(true),
        ChainRelation::Earlier | ChainRelation::Conflict => return Ok(false),
        ChainRelation::Later => {}
    }
    change(data_root, |known| {
        // Somebody else may have come first since.
        let relation = relation(known, profile);
        if relation == ChainRelation::Later {
            put(
                known,
                &document.profile_did,
                &document.identity_renewals,
                false,
            );
        }
        Ok(matches!(
            relation,
            ChainRelation::Later | ChainRelation::Same
        ))
    })
}

/// The answer that [`admit`] would give, for a mere look: nothing is remembered.
pub(crate) fn counts(
    data_root: &Path,
    profile: &VerifiedCollaborationProfileDocument,
) -> anyhow::Result<bool> {
    Ok(matches!(
        relation(&load(data_root)?, profile),
        ChainRelation::Later | ChainRelation::Same
    ))
}

fn relation(known: &KnownKeys, profile: &VerifiedCollaborationProfileDocument) -> ChainRelation {
    let document = profile.document();
    let known = known
        .identities
        .iter()
        .find(|known| known.profile_did == document.profile_did)
        .map_or(&[][..], |known| &known.renewals);
    chain_relation(known, &document.identity_renewals)
}

/// The ID to hand on for somebody whom this Home met. It names the key they
/// have now, so nobody who gets it reaches a thief with the earlier one.
pub(crate) fn shared_id(data_root: &Path, profile_did: &str) -> anyhow::Result<String> {
    let key_did = current_key(data_root, profile_did)?;
    Ok(crate::identity_renewal::shared_id(profile_did, &key_did))
}

/// The same for everybody whom this Home saw exchange their key, by their ID.
pub(crate) fn shared_ids(
    data_root: &Path,
) -> anyhow::Result<std::collections::HashMap<String, String>> {
    let known = load(data_root)?;
    let shared = known.identities.iter().filter_map(|known| {
        let last = &known.renewals.last()?.statement.new_key_did;
        let shared = crate::identity_renewal::shared_id(&known.profile_did, last);
        Some((known.profile_did.clone(), shared))
    });
    Ok(shared.collect())
}

/// The key that speaks for this person now, as far as this Home has seen. What
/// is sealed for them is sealed for this one: whoever stole an earlier key
/// reads nothing with it.
pub(crate) fn current_key(data_root: &Path, profile_did: &str) -> anyhow::Result<String> {
    let known = load(data_root)?;
    let exchanged = known
        .identities
        .iter()
        .find(|known| known.profile_did == profile_did)
        .and_then(|known| known.renewals.last());
    Ok(exchanged.map_or_else(
        || profile_did.to_string(),
        |last| last.statement.new_key_did.clone(),
    ))
}

/// Whether this Home saw this person exchange their key for `key_did`.
pub(crate) fn has_seen(data_root: &Path, profile_did: &str, key_did: &str) -> anyhow::Result<bool> {
    Ok(load(data_root)?.identities.iter().any(|known| {
        known.profile_did == profile_did
            && (known.renewals.iter()).any(|step| step.statement.new_key_did == key_did)
    }))
}

/// A key that somebody on this Home has a proof for. `may_replace` says
/// whether that proof also counts against another exchange seen first: only an
/// admin decides that for everybody here.
pub(crate) fn prove(
    data_root: &Path,
    profile_did: &str,
    renewals: &[SignedRenewalStep],
    may_replace: bool,
) -> anyhow::Result<()> {
    if renewals.is_empty() {
        return Ok(());
    }
    change(data_root, |known| {
        let seen = known
            .identities
            .iter()
            .find(|known| known.profile_did == profile_did);
        let relation = seen.map(|seen| chain_relation(&seen.renewals, renewals));
        match relation {
            Some(ChainRelation::Conflict) if !may_replace => {}
            // What this Home knows goes further, but the same way.
            Some(ChainRelation::Earlier) => {
                let further = seen.map(|seen| seen.renewals.clone()).unwrap_or_default();
                put(known, profile_did, &further, true);
            }
            _ => put(known, profile_did, renewals, true),
        }
        Ok(())
    })
}

fn put(known: &mut KnownKeys, profile_did: &str, renewals: &[SignedRenewalStep], proven: bool) {
    let was_proven = known
        .identities
        .iter()
        .any(|known| known.profile_did == profile_did && known.proven);
    known
        .identities
        .retain(|known| known.profile_did != profile_did);
    if known.identities.len() >= MAX_KNOWN_KEYS {
        let leaves = known
            .identities
            .iter()
            .position(|known| !known.proven)
            .unwrap_or(0);
        known.identities.remove(leaves);
    }
    known.identities.push(KnownKey {
        profile_did: profile_did.to_string(),
        renewals: renewals.to_vec(),
        proven: proven || was_proven,
    });
}

fn change<T>(
    data_root: &Path,
    change: impl FnOnce(&mut KnownKeys) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let dir = data_root.join(KNOWN_KEYS_DIR);
    ensure_owner_only_directory(&dir)?;
    let _lock = lock_owner_only_file(&dir.join(KNOWN_KEYS_LOCK_FILE))?;
    let mut known = load(data_root)?;
    let before = serde_json::to_vec(&known)?;
    let answer = change(&mut known)?;
    let after = serde_json::to_vec(&known)?;
    if after != before {
        crate::auth::atomic_write(&path(data_root), &after)?;
    }
    Ok(answer)
}

fn path(data_root: &Path) -> PathBuf {
    data_root.join(KNOWN_KEYS_DIR).join(KNOWN_KEYS_FILE)
}

/// A file that is there and cannot be read is an error: a finished key must
/// not come back because of it.
fn load(data_root: &Path) -> anyhow::Result<KnownKeys> {
    let path = path(data_root);
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(KnownKeys {
                schema: KNOWN_KEYS_SCHEMA.to_string(),
                identities: Vec::new(),
            })
        }
        Err(error) => return Err(error).context("known identity keys cannot be looked at"),
    };
    validate_owner_only_regular_file(&path, &metadata)?;
    if metadata.len() > MAX_KNOWN_KEYS_BYTES {
        anyhow::bail!("known identity keys are too large");
    }
    let known: KnownKeys = serde_json::from_slice(&std::fs::read(&path)?)
        .context("known identity keys cannot be read")?;
    if known.schema != KNOWN_KEYS_SCHEMA || known.identities.len() > MAX_KNOWN_KEYS {
        anyhow::bail!("known identity keys are of another version");
    }
    for known in &known.identities {
        verify_renewal_chain(&known.profile_did, &known.renewals)?;
        anyhow::ensure!(
            !known.renewals.is_empty(),
            "a known identity key has no exchange"
        );
    }
    Ok(known)
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::collaboration_profile_authority::{
        renewed_profile_for_test, signed_profile_document_for_test,
    };
    use crate::crypto::encode_signing_key_did as did;
    use crate::identity_renewal::sign_renewal_step;
    use elastos_runtime::signature::{generate_keypair, SigningKey};

    fn key() -> SigningKey {
        generate_keypair().0
    }

    fn home() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        std::fs::set_permissions(home.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        home
    }

    struct Person {
        first: SigningKey,
        device: String,
        profile: VerifiedCollaborationProfileDocument,
    }

    impl Person {
        fn new() -> Self {
            let (first, device) = (key(), did(&key()));
            let profile = signed_profile_document_for_test(
                &first,
                "Alice",
                None,
                1,
                None,
                1_800_000_000,
                vec![device.clone()],
            )
            .unwrap();
            Self {
                first,
                device,
                profile,
            }
        }

        /// The Profile after `steps` exchanges that begin with a renewal key
        /// made up now: each call parts from every other one.
        fn exchanged(&self, steps: usize) -> VerifiedCollaborationProfileDocument {
            let (mut current, mut renewal, mut chain) = (self.first.clone(), key(), Vec::new());
            for _ in 0..steps {
                let (new, next) = (key(), key());
                chain = sign_renewal_step(
                    &self.profile.document().profile_did,
                    &chain,
                    &current,
                    &renewal,
                    &new,
                    &did(&next),
                )
                .unwrap();
                (current, renewal) = (new, next);
            }
            renewed_profile_for_test(&current, &self.profile, &chain, &self.device, 1_800_000_001)
                .unwrap()
        }
    }

    #[test]
    fn a_key_is_finished_once_its_exchange_was_seen() {
        let home = home();
        let alice = Person::new();
        assert!(admit(home.path(), &alice.profile).unwrap());
        assert!(!path(home.path()).exists(), "nothing to remember yet");
        let new = alice.exchanged(1);
        assert!(admit(home.path(), &new).unwrap());
        assert!(admit(home.path(), &new).unwrap());
        assert!(!admit(home.path(), &alice.profile).unwrap());
        // Another exchange of the same key does not take the place.
        assert!(!admit(home.path(), &alice.exchanged(1)).unwrap());
        assert!(!admit(home.path(), &alice.exchanged(3)).unwrap());
        let did = &alice.profile.document().profile_did;
        assert_eq!(
            shared_id(home.path(), did).unwrap(),
            crate::identity_renewal::shared_id(did, new.signed_envelope().signer_did())
        );
        let stranger = Person::new().profile.document().profile_did.clone();
        assert_eq!(shared_id(home.path(), &stranger).unwrap(), stranger);
        // Everybody else is as before.
        assert!(admit(home.path(), &Person::new().profile).unwrap());
        assert!(admit(home.path(), &Person::new().exchanged(2)).unwrap());
    }

    #[test]
    fn a_proof_of_an_admin_outweighs_what_was_seen_first() {
        let home = home();
        let alice = Person::new();
        let (thief, mine) = (alice.exchanged(1), alice.exchanged(1));
        let did = &alice.profile.document().profile_did;
        assert!(admit(home.path(), &thief).unwrap());
        let renewals = &mine.document().identity_renewals;
        prove(home.path(), did, renewals, false).unwrap();
        assert!(!admit(home.path(), &mine).unwrap());
        prove(home.path(), did, renewals, true).unwrap();
        assert!(admit(home.path(), &mine).unwrap());
        assert!(!admit(home.path(), &thief).unwrap());
    }

    #[test]
    fn a_flood_of_strangers_does_not_push_a_proven_key_out() {
        let alice = Person::new();
        let mine = alice.exchanged(1);
        let renewals = &mine.document().identity_renewals;
        let mut known = KnownKeys {
            schema: KNOWN_KEYS_SCHEMA.to_string(),
            identities: Vec::new(),
        };
        put(&mut known, "alice", renewals, true);
        for number in 0..2 * MAX_KNOWN_KEYS {
            put(&mut known, &format!("stranger {number}"), renewals, false);
        }
        assert_eq!(known.identities.len(), MAX_KNOWN_KEYS);
        assert_eq!(known.identities[0].profile_did, "alice");
        // Seen again without a proof, it stays proven.
        put(&mut known, "alice", renewals, false);
        assert!(known.identities.last().unwrap().proven);
    }

    #[test]
    fn a_file_of_a_later_version_still_keeps_the_exchanged_key_out() {
        let home = home();
        let alice = Person::new();
        let new = alice.exchanged(1);
        admit(home.path(), &new).unwrap();
        let bytes = std::fs::read(path(home.path())).unwrap();
        let mut later: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        later["written_by"] = "a later version".into();
        later["identities"][0]["seen_in"] = "a room".into();
        std::fs::write(path(home.path()), later.to_string()).unwrap();
        assert!(!admit(home.path(), &alice.profile).unwrap());
        assert!(admit(home.path(), &new).unwrap());
    }

    #[test]
    fn a_damaged_file_refuses_instead_of_forgetting() {
        let home = home();
        let alice = Person::new();
        admit(home.path(), &alice.exchanged(1)).unwrap();
        std::fs::write(path(home.path()), b"{}").unwrap();
        assert!(admit(home.path(), &alice.profile).is_err());
    }
}
