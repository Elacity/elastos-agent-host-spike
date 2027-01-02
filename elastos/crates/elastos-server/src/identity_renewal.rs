//! A new key for the same identity.
//!
//! A person's ID is the name of their first signing key and never changes.
//! When that key is stolen, a signed step names a new key that speaks for the
//! ID from then on. The thief has everything the Recovery Kit has, so the step
//! needs a second secret that is in no Kit and on no device: the renewal key,
//! which the person keeps in a file of its own. The key until now signs too,
//! so that file alone is not enough either.
//!
//! Which of two keys is the later one follows from the number of the step and
//! never from a clock.

use anyhow::Context;
use elastos_runtime::signature::SigningKey;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::crypto::{
    decode_did_key, domain_separated_digest, encode_signing_key_did, sign_in_domain,
    verify_domain_separated_signature, DomainSigner,
};

const RENEWAL_STEP_SCHEMA_V1: &str = "elastos.identity-renewal-step/v1";
const RENEWAL_STEP_DOMAIN_V1: &str = "elastos.identity-renewal-step.v1";
const RENEWAL_KEY_NOTICE_SCHEMA_V1: &str = "elastos.identity-renewal-key/v1";
const RENEWAL_KEY_NOTICE_DOMAIN_V1: &str = "elastos.identity-renewal-key.v1";
const RENEWAL_FILE_SCHEMA_V1: &str = "elastos.identity-renewal-file/v1";
const KEY_DIGITS_DOMAIN_V1: &str = "elastos.identity-key-digits.v1";
const RENEWAL_FILE_NOTE: &str = say!("server.keep_this_file_apart_from_your_recovery_kit");
/// Every step travels inside each signed Profile, so their number is bounded.
pub(crate) const MAX_RENEWAL_STEPS: usize = 8;
pub(crate) const MAX_RENEWAL_FILE_BYTES: usize = 4 * 1024;
const KEY_DIGITS: usize = 24;

/// A refusal in words for the person who asked. Every other error is Home's
/// own trouble.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RenewalRefusal(String);

impl RenewalRefusal {
    pub(crate) fn new(words: impl Into<String>) -> Self {
        Self(words.into())
    }
}

impl std::fmt::Display for RenewalRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RenewalRefusal {}

fn refused<T>(words: &str) -> anyhow::Result<T> {
    Err(RenewalRefusal::new(words).into())
}

/// What the three signatures of one step cover. The fields of a step and of its
/// statement stand in the order of their names: a signed message carries them
/// as canonical JSON.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct RenewalStatement {
    pub(crate) new_key_did: String,
    /// The renewal key that has to sign the step after this one.
    pub(crate) next_renewal_key_did: String,
    pub(crate) previous_key_did: String,
    pub(crate) profile_did: String,
    pub(crate) renewal_key_did: String,
    pub(crate) schema: String,
    /// 1 for the first renewal of an identity.
    pub(crate) step: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct SignedRenewalStep {
    new_key_signature: String,
    previous_key_signature: String,
    renewal_key_signature: String,
    pub(crate) statement: RenewalStatement,
}

/// The key that speaks for an identity after a verified chain of steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CurrentIdentityKey {
    pub(crate) key_did: String,
    pub(crate) step: u64,
    /// Named by the last step; an identity without a step has none here.
    pub(crate) next_renewal_key_did: Option<String>,
}

/// The first renewal key of an identity, told to contacts before it is needed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct SignedRenewalKeyNotice {
    pub(crate) profile_did: String,
    pub(crate) renewal_key_did: String,
    pub(crate) schema: String,
    signature: String,
}

#[derive(Serialize)]
struct RenewalKeyNoticePayload<'a> {
    profile_did: &'a str,
    renewal_key_did: &'a str,
    schema: &'a str,
}

/// The file only the person keeps. Home makes it, hands it over once and
/// writes it nowhere.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RenewalFile {
    schema: String,
    note: String,
    id: String,
    /// The step this file can sign.
    step: u64,
    renewal_secret_hex: String,
}

impl Drop for RenewalFile {
    fn drop(&mut self) {
        self.renewal_secret_hex.zeroize();
    }
}

impl std::fmt::Debug for RenewalFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RenewalFile(step {})", self.step)
    }
}

impl RenewalFile {
    pub(crate) fn new(profile_did: &str, step: u64) -> anyhow::Result<Self> {
        decode_did_key(profile_did).context("invalid identity")?;
        let mut seed = Zeroizing::new([0u8; 32]);
        getrandom::getrandom(seed.as_mut_slice())
            .context("OS randomness unavailable for the renewal file")?;
        Ok(Self {
            schema: RENEWAL_FILE_SCHEMA_V1.to_string(),
            note: RENEWAL_FILE_NOTE.to_string(),
            id: profile_did.to_string(),
            step,
            renewal_secret_hex: hex::encode(seed.as_slice()),
        })
    }

    pub(crate) fn to_bytes(&self) -> anyhow::Result<Zeroizing<Vec<u8>>> {
        Ok(Zeroizing::new(serde_json::to_vec_pretty(self)?))
    }

    /// Reads a file that a person gave back. It has to be for this identity
    /// and for exactly `step`.
    pub(crate) fn read(bytes: &[u8], profile_did: &str, step: u64) -> anyhow::Result<Self> {
        if bytes.len() > MAX_RENEWAL_FILE_BYTES {
            return refused(say!("server.this_is_not_a_renewal_file"));
        }
        let file: Self = serde_json::from_slice(bytes)
            .map_err(|_| RenewalRefusal::new(say!("server.this_is_not_a_renewal_file")))?;
        if file.schema != RENEWAL_FILE_SCHEMA_V1 {
            return refused(say!("server.this_renewal_file_was_made_by_another_version"));
        }
        if file.id != profile_did {
            return refused(say!("server.this_renewal_file_belongs_to_another_id"));
        }
        if file.step < step {
            return refused(say!("server.this_renewal_file_was_used_already_use_the"));
        }
        if file.step > step {
            return refused(say!("server.this_renewal_file_is_for_a_later_renewal"));
        }
        file.signing_key()?;
        Ok(file)
    }

    pub(crate) fn signing_key(&self) -> anyhow::Result<SigningKey> {
        let mut seed = Zeroizing::new([0u8; 32]);
        hex::decode_to_slice(self.renewal_secret_hex.as_bytes(), seed.as_mut_slice())
            .map_err(|_| RenewalRefusal::new(say!("server.this_renewal_file_is_damaged")))?;
        Ok(SigningKey::from_bytes(&seed))
    }

    pub(crate) fn key_did(&self) -> anyhow::Result<String> {
        Ok(encode_signing_key_did(&self.signing_key()?))
    }
}

/// Signs the step after `chain`. The result is verified with the whole chain
/// before it is returned.
pub(crate) fn sign_renewal_step(
    profile_did: &str,
    chain: &[SignedRenewalStep],
    previous_key: &impl DomainSigner,
    renewal_key: &SigningKey,
    new_key: &impl DomainSigner,
    next_renewal_key_did: &str,
) -> anyhow::Result<Vec<SignedRenewalStep>> {
    let current = verify_renewal_chain(profile_did, chain)?;
    if chain.len() >= MAX_RENEWAL_STEPS {
        return refused(say!("server.this_key_was_exchanged_as_often_as_it_can_be"));
    }
    let statement = RenewalStatement {
        new_key_did: new_key.signer_did(),
        next_renewal_key_did: next_renewal_key_did.to_string(),
        previous_key_did: previous_key.signer_did(),
        profile_did: profile_did.to_string(),
        renewal_key_did: encode_signing_key_did(renewal_key),
        schema: RENEWAL_STEP_SCHEMA_V1.to_string(),
        step: current.step + 1,
    };
    let payload = serde_json::to_vec(&statement)?;
    // What keeps the keys of this Home asks for whom it signs.
    let new_key = new_key.on_behalf_of(profile_did);
    let previous_key = previous_key.on_behalf_of(profile_did);
    let mut renewed = chain.to_vec();
    renewed.push(SignedRenewalStep {
        new_key_signature: sign_in_domain(&new_key, RENEWAL_STEP_DOMAIN_V1, &payload)?.0,
        previous_key_signature: sign_in_domain(&previous_key, RENEWAL_STEP_DOMAIN_V1, &payload)?.0,
        renewal_key_signature: sign_in_domain(renewal_key, RENEWAL_STEP_DOMAIN_V1, &payload)?.0,
        statement,
    });
    verify_renewal_chain(profile_did, &renewed)?;
    Ok(renewed)
}

/// Checks every step from the identity's first key on and returns the key
/// that speaks for it now. No step means the first key.
pub(crate) fn verify_renewal_chain(
    profile_did: &str,
    chain: &[SignedRenewalStep],
) -> anyhow::Result<CurrentIdentityKey> {
    if chain.len() > MAX_RENEWAL_STEPS {
        anyhow::bail!("identity renewal chain is too long");
    }
    let mut current = CurrentIdentityKey {
        key_did: profile_did.to_string(),
        step: 0,
        next_renewal_key_did: None,
    };
    let mut seen = std::collections::BTreeSet::from([profile_did.to_string()]);
    for signed in chain {
        let statement = &signed.statement;
        if statement.schema != RENEWAL_STEP_SCHEMA_V1
            || statement.profile_did != profile_did
            || statement.step != current.step + 1
        {
            anyhow::bail!("identity renewal step does not belong here");
        }
        if statement.previous_key_did != current.key_did {
            anyhow::bail!("identity renewal step replaces another key");
        }
        match &current.next_renewal_key_did {
            Some(expected) if *expected != statement.renewal_key_did => {
                anyhow::bail!("identity renewal step is not signed by the named renewal key")
            }
            Some(_) => {}
            None => {
                if !seen.insert(statement.renewal_key_did.clone()) {
                    anyhow::bail!("identity renewal step uses one key twice");
                }
            }
        }
        // A key that had a part before could be in the thief's hands.
        for fresh in [&statement.new_key_did, &statement.next_renewal_key_did] {
            if !seen.insert(fresh.clone()) {
                anyhow::bail!("identity renewal step uses one key twice");
            }
        }
        decode_did_key(&statement.next_renewal_key_did)
            .context("invalid next identity renewal key")?;
        let payload = serde_json::to_vec(statement)?;
        for (key, signature) in [
            (&statement.previous_key_did, &signed.previous_key_signature),
            (&statement.renewal_key_did, &signed.renewal_key_signature),
            (&statement.new_key_did, &signed.new_key_signature),
        ] {
            verify_domain_separated_signature(key, RENEWAL_STEP_DOMAIN_V1, &payload, signature)
                .context("identity renewal step has an invalid signature")?;
        }
        current = CurrentIdentityKey {
            key_did: statement.new_key_did.clone(),
            step: statement.step,
            next_renewal_key_did: Some(statement.next_renewal_key_did.clone()),
        };
    }
    Ok(current)
}

pub(crate) fn sign_renewal_key_notice(
    identity_key: &impl DomainSigner,
    renewal_key_did: &str,
) -> anyhow::Result<SignedRenewalKeyNotice> {
    let profile_did = identity_key.signer_did();
    let identity_key = identity_key.on_behalf_of(&profile_did);
    let payload = serde_json::to_vec(&RenewalKeyNoticePayload {
        profile_did: &profile_did,
        renewal_key_did,
        schema: RENEWAL_KEY_NOTICE_SCHEMA_V1,
    })?;
    let notice = SignedRenewalKeyNotice {
        renewal_key_did: renewal_key_did.to_string(),
        schema: RENEWAL_KEY_NOTICE_SCHEMA_V1.to_string(),
        signature: sign_in_domain(&identity_key, RENEWAL_KEY_NOTICE_DOMAIN_V1, &payload)?.0,
        profile_did,
    };
    verify_renewal_key_notice(&notice)?;
    Ok(notice)
}

/// Only an identity's first key signs a notice; every later renewal key is
/// named by the step before it.
pub(crate) fn verify_renewal_key_notice(notice: &SignedRenewalKeyNotice) -> anyhow::Result<()> {
    if notice.schema != RENEWAL_KEY_NOTICE_SCHEMA_V1 {
        anyhow::bail!("unsupported identity renewal key notice");
    }
    decode_did_key(&notice.renewal_key_did).context("invalid identity renewal key")?;
    if notice.renewal_key_did == notice.profile_did {
        anyhow::bail!("an identity key cannot be its own renewal key");
    }
    let payload = serde_json::to_vec(&RenewalKeyNoticePayload {
        profile_did: &notice.profile_did,
        renewal_key_did: &notice.renewal_key_did,
        schema: &notice.schema,
    })?;
    verify_domain_separated_signature(
        &notice.profile_did,
        RENEWAL_KEY_NOTICE_DOMAIN_V1,
        &payload,
        &notice.signature,
    )
}

/// The ID that a person hands out. After an exchange it names their key too,
/// so whoever adds them by it reaches no thief with the earlier key. The key
/// stands first: a Home of an earlier version reads up to the `#`, and asks a
/// key that answers nobody instead of the one that was stolen.
pub(crate) fn shared_id(profile_did: &str, key_did: &str) -> String {
    match profile_did.strip_prefix("did:key:") {
        Some(name) if key_did != profile_did => format!("{key_did}#{name}"),
        _ => profile_did.to_string(),
    }
}

/// The identity in a handed-out ID, and the key it names, if any. Whether both
/// are valid is for the caller to check.
pub(crate) fn read_shared_id(shared: &str) -> (String, Option<String>) {
    match shared.trim().split_once('#') {
        Some((key_did, name)) => (format!("did:key:{name}"), Some(key_did.to_string())),
        None => (shared.trim().to_string(), None),
    }
}

/// How a chain that somebody shows stands to the one known here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChainRelation {
    Same,
    /// It goes on from the known one.
    Later,
    /// The known one goes on from it.
    Earlier,
    /// They part somewhere.
    Conflict,
}

pub(crate) fn chain_relation(
    known: &[SignedRenewalStep],
    shown: &[SignedRenewalStep],
) -> ChainRelation {
    if known
        .iter()
        .zip(shown)
        .any(|(known, shown)| known.statement != shown.statement)
    {
        return ChainRelation::Conflict;
    }
    match shown.len().cmp(&known.len()) {
        std::cmp::Ordering::Equal => ChainRelation::Same,
        std::cmp::Ordering::Greater => ChainRelation::Later,
        std::cmp::Ordering::Less => ChainRelation::Earlier,
    }
}

/// The digits a person reads out so that a contact can tell their new key from
/// the one of a thief. They stand for the ID and the key together.
pub(crate) fn identity_key_digits(profile_did: &str, key_did: &str) -> String {
    let digest = domain_separated_digest(
        KEY_DIGITS_DOMAIN_V1,
        format!("{profile_did}\n{key_did}").as_bytes(),
    );
    let mut number = [0u8; 16];
    number.copy_from_slice(&digest[..16]);
    let digits = format!(
        "{:0width$}",
        u128::from_be_bytes(number) % 10u128.pow(KEY_DIGITS as u32),
        width = KEY_DIGITS
    );
    digits
        .as_bytes()
        .chunks(4)
        .map(|group| String::from_utf8_lossy(group).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// What somebody typed, in the form of `identity_key_digits`. Spaces and
/// dashes do not count.
pub(crate) fn clean_identity_key_digits(typed: &str) -> anyhow::Result<String> {
    let digits: String = typed
        .chars()
        .filter(|character| !character.is_whitespace() && *character != '-')
        .collect();
    if digits.len() != KEY_DIGITS || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return refused(say!("server.type_all_24_digits"));
    }
    Ok(digits
        .as_bytes()
        .chunks(4)
        .map(|group| String::from_utf8_lossy(group).into_owned())
        .collect::<Vec<_>>()
        .join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn did(seed: u8) -> String {
        encode_signing_key_did(&key(seed))
    }

    /// 1 is the first key, 2 and 4 are renewal keys, 3 and 5 new keys.
    fn first_step() -> Vec<SignedRenewalStep> {
        sign_renewal_step(&did(1), &[], &key(1), &key(2), &key(3), &did(4)).unwrap()
    }

    fn two_steps() -> Vec<SignedRenewalStep> {
        sign_renewal_step(&did(1), &first_step(), &key(3), &key(4), &key(5), &did(6)).unwrap()
    }

    #[test]
    fn an_identity_without_a_step_speaks_with_its_first_key() {
        let current = verify_renewal_chain(&did(1), &[]).unwrap();
        assert_eq!(current.key_did, did(1));
        assert_eq!(current.step, 0);
        assert_eq!(current.next_renewal_key_did, None);
    }

    #[test]
    fn each_step_hands_the_same_identity_to_the_new_key() {
        let current = verify_renewal_chain(&did(1), &first_step()).unwrap();
        assert_eq!((current.key_did, current.step), (did(3), 1));
        assert_eq!(current.next_renewal_key_did, Some(did(4)));
        let current = verify_renewal_chain(&did(1), &two_steps()).unwrap();
        assert_eq!((current.key_did, current.step), (did(5), 2));
    }

    #[test]
    fn a_chain_is_canonical_json() {
        let chain = two_steps();
        let notice = sign_renewal_key_notice(&key(1), &did(2)).unwrap();
        for (typed, value) in [
            (serde_json::to_vec(&chain), serde_json::to_value(&chain)),
            (serde_json::to_vec(&notice), serde_json::to_value(&notice)),
        ] {
            assert_eq!(typed.unwrap(), serde_json::to_vec(&value.unwrap()).unwrap());
        }
    }

    #[test]
    fn neither_the_kit_nor_the_renewal_file_alone_can_take_the_next_step() {
        // The thief has the current key 3 and makes up a renewal key.
        let kit_only =
            sign_renewal_step(&did(1), &first_step(), &key(3), &key(9), &key(8), &did(7));
        assert!(kit_only
            .unwrap_err()
            .to_string()
            .contains("not signed by the named renewal key"));
        // The finder of the renewal file has key 4 and makes up the current one.
        let file_only =
            sign_renewal_step(&did(1), &first_step(), &key(9), &key(4), &key(8), &did(7));
        assert!(file_only.unwrap_err().to_string().contains("another key"));
    }

    #[test]
    fn a_step_with_one_changed_part_is_refused() {
        let good = first_step();
        type Change = fn(&mut SignedRenewalStep);
        let changes: [(&str, Change); 9] = [
            ("new key", |step| step.statement.new_key_did = did(9)),
            ("next renewal key", |step| {
                step.statement.next_renewal_key_did = did(9)
            }),
            ("renewal key", |step| {
                step.statement.renewal_key_did = did(9)
            }),
            ("previous key", |step| {
                step.statement.previous_key_did = did(9)
            }),
            ("identity", |step| step.statement.profile_did = did(9)),
            ("number", |step| step.statement.step = 2),
            ("previous signature", |step| {
                step.previous_key_signature = step.new_key_signature.clone()
            }),
            ("renewal signature", |step| {
                step.renewal_key_signature = step.previous_key_signature.clone()
            }),
            ("new signature", |step| {
                step.new_key_signature = step.previous_key_signature.clone()
            }),
        ];
        for (what, change) in changes {
            let mut bad = good.clone();
            change(&mut bad[0]);
            assert!(
                verify_renewal_chain(&did(1), &bad).is_err(),
                "changed {what}"
            );
        }
        assert!(verify_renewal_chain(&did(9), &good).is_err());
        // The second step alone, or the two in the wrong order.
        let two = two_steps();
        assert!(verify_renewal_chain(&did(1), &two[1..]).is_err());
        assert!(verify_renewal_chain(&did(1), &[two[1].clone(), two[0].clone()]).is_err());
    }

    /// Undo brings this version back after a later one wrote. A field it does
    /// not know is no reason to lose the chain; one that was signed is.
    #[test]
    fn a_field_of_a_later_version_is_read_past_unless_it_was_signed() {
        let good = first_step();
        let mut later = serde_json::to_value(&good).unwrap();
        later[0]["seen_at"] = 5.into();
        let read: Vec<SignedRenewalStep> = serde_json::from_value(later.clone()).unwrap();
        assert_eq!(read, good);
        verify_renewal_chain(&did(1), &read).unwrap();

        let statement = &mut later[0]["statement"];
        statement["valid_for"] = "one device".into();
        let payload = serde_json::to_vec(statement).unwrap();
        for (field, seed) in [("previous", 1), ("renewal", 2), ("new", 3)] {
            later[0][format!("{field}_key_signature")] =
                crate::crypto::domain_separated_sign(&key(seed), RENEWAL_STEP_DOMAIN_V1, &payload)
                    .0
                    .into();
        }
        let read: Vec<SignedRenewalStep> = serde_json::from_value(later).unwrap();
        assert!(verify_renewal_chain(&did(1), &read).is_err());
    }

    #[test]
    fn a_key_that_had_a_part_before_cannot_come_back() {
        for (new_key, next_renewal) in [(1, 6), (2, 6), (3, 6), (4, 6), (5, 2), (5, 4), (5, 5)] {
            assert!(
                sign_renewal_step(
                    &did(1),
                    &first_step(),
                    &key(3),
                    &key(4),
                    &key(new_key),
                    &did(next_renewal),
                )
                .is_err(),
                "new key {new_key}, next renewal key {next_renewal}"
            );
        }
        assert!(sign_renewal_step(&did(1), &[], &key(1), &key(1), &key(3), &did(4)).is_err());
    }

    #[test]
    fn the_number_of_steps_is_bounded() {
        let mut chain = Vec::new();
        let mut previous = key(1);
        let mut renewal = key(2);
        for step in 0..MAX_RENEWAL_STEPS as u8 {
            let (new_key, next_renewal) = (key(100 + 2 * step), key(101 + 2 * step));
            chain = sign_renewal_step(
                &did(1),
                &chain,
                &previous,
                &renewal,
                &new_key,
                &encode_signing_key_did(&next_renewal),
            )
            .unwrap();
            (previous, renewal) = (new_key, next_renewal);
        }
        assert!(
            sign_renewal_step(&did(1), &chain, &previous, &renewal, &key(90), &did(91)).is_err()
        );
        let mut too_long = chain.clone();
        too_long.push(chain[0].clone());
        assert!(verify_renewal_chain(&did(1), &too_long).is_err());
    }

    #[test]
    fn two_chains_are_compared_by_their_steps() {
        let (one, two) = (first_step(), two_steps());
        let thief = sign_renewal_step(&did(1), &[], &key(1), &key(9), &key(8), &did(7)).unwrap();
        assert_eq!(chain_relation(&[], &one), ChainRelation::Later);
        assert_eq!(chain_relation(&one, &two), ChainRelation::Later);
        assert_eq!(chain_relation(&two, &one), ChainRelation::Earlier);
        assert_eq!(chain_relation(&one, &[]), ChainRelation::Earlier);
        assert_eq!(chain_relation(&two, &two), ChainRelation::Same);
        assert_eq!(chain_relation(&one, &thief), ChainRelation::Conflict);
        assert_eq!(chain_relation(&two, &thief), ChainRelation::Conflict);
        assert_eq!(chain_relation(&thief, &two), ChainRelation::Conflict);
    }

    #[test]
    fn a_notice_counts_only_when_the_identity_key_signed_it() {
        let notice = sign_renewal_key_notice(&key(1), &did(2)).unwrap();
        assert_eq!(notice.profile_did, did(1));
        let mut other = notice.clone();
        other.renewal_key_did = did(9);
        assert!(verify_renewal_key_notice(&other).is_err());
        let mut other = notice;
        other.profile_did = did(9);
        assert!(verify_renewal_key_notice(&other).is_err());
        assert!(sign_renewal_key_notice(&key(1), &did(1)).is_err());
    }

    #[test]
    fn a_renewal_file_comes_back_only_for_its_own_id_and_step() {
        let file = RenewalFile::new(&did(1), 1).unwrap();
        let bytes = file.to_bytes().unwrap();
        let read = RenewalFile::read(&bytes, &did(1), 1).unwrap();
        assert_eq!(read.key_did().unwrap(), file.key_did().unwrap());
        for (id, step, words) in [
            (did(9), 1, "another ID"),
            (did(1), 2, "used already"),
            (did(1), 0, "later renewal"),
        ] {
            let refused = RenewalFile::read(&bytes, &id, step)
                .unwrap_err()
                .to_string();
            assert!(refused.contains(words), "{refused}");
        }
        assert!(RenewalFile::read(b"{}", &did(1), 1).is_err());
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        let damaged = text.replace(&file.renewal_secret_hex, "00");
        assert!(RenewalFile::read(damaged.as_bytes(), &did(1), 1).is_err());
        // Nothing prints the secret by accident.
        assert!(!format!("{file:?}").contains(&file.renewal_secret_hex));
        assert_ne!(
            file.key_did().unwrap(),
            RenewalFile::new(&did(1), 1).unwrap().key_did().unwrap()
        );
    }

    #[test]
    fn a_handed_out_id_names_the_key_only_after_an_exchange() {
        assert_eq!(shared_id(&did(1), &did(1)), did(1));
        assert_eq!(read_shared_id(&format!(" {} ", did(1))), (did(1), None));
        let shared = shared_id(&did(1), &did(3));
        assert_eq!(read_shared_id(&shared), (did(1), Some(did(3))));
        // What an earlier version finds in it is not the stolen key.
        let found = shared
            .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != ':')
            .find(|word| word.starts_with("did:key:z"));
        assert_eq!(found, Some(did(3).as_str()));
    }

    #[test]
    fn the_digits_stand_for_the_id_and_the_key() {
        let digits = identity_key_digits(&did(1), &did(3));
        assert_eq!(digits.len(), 29);
        assert_eq!(digits, identity_key_digits(&did(1), &did(3)));
        assert_ne!(digits, identity_key_digits(&did(1), &did(8)));
        assert_ne!(digits, identity_key_digits(&did(2), &did(3)));
        let typed = format!("  {} ", digits.replace(' ', "-"));
        assert_eq!(clean_identity_key_digits(&typed).unwrap(), digits);
        for wrong in [
            "",
            "1234",
            &digits[1..],
            &format!("{digits}1"),
            &digits.replace(' ', "x"),
        ] {
            assert!(clean_identity_key_digits(wrong).is_err(), "{wrong}");
        }
    }
}
