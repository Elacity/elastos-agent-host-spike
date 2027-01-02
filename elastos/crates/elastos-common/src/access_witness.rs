//! A paid app that does not have to believe its Home.
//!
//! The app's signed manifest names 3 to 7 witnesses: other nodes that look at
//! the chain themselves and sign an [`AccessProof`] over the app's own
//! challenge. The app has the same manifest compiled in, so Home cannot name
//! other ones. More than half of them have to say yes.
//!
//! An app has no clock of its own, so it does not judge a time. Its challenge
//! is new for every question, and that is what makes an answer a new one.

use crate::access_proof::{
    decode_did_key_ed25519, verify, AccessProof, AccessProofChallenge, AccessProofError,
};
use serde::{Deserialize, Serialize};

pub const MIN_WITNESSES: usize = 3;
pub const MAX_WITNESSES: usize = 7;
/// Where a witness answers, after its address.
pub const WITNESS_PATH: &str = "/api/paid-witness";
/// Of the address of a witness, in bytes.
const MAX_ADDRESS: usize = 200;

/// A node that a paid app believes about its item.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AccessWitness {
    /// Its public name, an Ed25519 `did:key`. It signs with this key.
    pub key: String,
    /// `https://` and a host, with no path.
    pub address: String,
}

/// How many of `witnesses` have to say yes: more than half.
pub const fn needed(witnesses: usize) -> usize {
    witnesses / 2 + 1
}

/// The witnesses of a manifest, when it names any: 3 to 7, each with one key
/// and one address of its own, so that nobody counts twice.
pub(crate) fn check(witnesses: &[AccessWitness]) -> Result<(), String> {
    if witnesses.is_empty() {
        return Ok(());
    }
    if !(MIN_WITNESSES..=MAX_WITNESSES).contains(&witnesses.len()) {
        return Err(format!(
            "access_policy_invalid_witnesses: {} is not {MIN_WITNESSES} to {MAX_WITNESSES}",
            witnesses.len()
        ));
    }
    for (index, witness) in witnesses.iter().enumerate() {
        let AccessWitness { key, address } = witness;
        if decode_did_key_ed25519(key).is_err() {
            return Err(format!(
                "access_policy_invalid_witnesses: {key:?} is not an Ed25519 did:key"
            ));
        }
        if !plain_address(address) {
            return Err(format!(
                "access_policy_invalid_witnesses: {address:?} is not https:// and a lowercase host"
            ));
        }
        let earlier = &witnesses[..index];
        if earlier
            .iter()
            .any(|it| it.key == *key || it.address == *address)
        {
            return Err(format!(
                "access_policy_invalid_witnesses: {key} or its address is named twice"
            ));
        }
    }
    Ok(())
}

/// One spelling for one place: lowercase, no name and password, no path, no
/// port that `https` has anyway. Plain `http` only on this computer, for tests.
fn plain_address(address: &str) -> bool {
    let (rest, own) = match address.strip_prefix("https://") {
        Some(rest) => (rest, false),
        None => (address.strip_prefix("http://").unwrap_or_default(), true),
    };
    let (host, port) = match rest.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    };
    let label = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let port_fits = |port: &str| {
        let number = port.parse::<u16>().ok().filter(|port| *port > 0);
        number.is_some_and(|number| number.to_string() == port && (own || number != 443))
    };
    address.len() <= MAX_ADDRESS
        && host.split('.').all(label)
        && port.is_none_or(port_fits)
        && (!own || host == "127.0.0.1")
}

/// The paid item and its witnesses, out of the `capsule.json` that an app has
/// compiled in: `include_str!("../capsule.json")`.
pub fn policy_of(manifest: &str) -> Option<crate::AccessPolicy> {
    let mut manifest: serde_json::Value = serde_json::from_str(manifest).ok()?;
    serde_json::from_value(manifest.get_mut("access")?.take()).ok()
}

/// What the app asked, and who may answer. Everything in it is the app's own:
/// compiled in, or known before the question was sent.
#[derive(Debug, Clone, Copy)]
pub struct WitnessQuestion<'a> {
    pub witnesses: &'a [AccessWitness],
    pub item_id: &'a str,
    pub holder: &'a str,
    pub session: &'a str,
    pub nonce: &'a [u8],
}

/// Counts the witnesses that say yes to one question.
#[derive(Debug, Clone)]
pub struct WitnessCount<'a> {
    question: WitnessQuestion<'a>,
    yes: Vec<&'a str>,
}

impl<'a> WitnessCount<'a> {
    pub fn new(question: WitnessQuestion<'a>) -> Self {
        let yes = Vec::new();
        Self { question, yes }
    }

    /// Counts `proof` when one of the witnesses signed it for this question.
    /// The same witness again changes nothing.
    pub fn add(&mut self, proof: &AccessProof, signature: &[u8]) -> Result<(), AccessProofError> {
        let question = self.question;
        let names: Vec<&str> = question.witnesses.iter().map(|it| &*it.key).collect();
        let challenge = AccessProofChallenge {
            trusted_signer_dids: &names,
            expected_item_id: question.item_id,
            expected_holder_did: question.holder,
            expected_session: question.session,
            expected_nonce: question.nonce,
            // An app cannot know the time. The challenge makes the answer new.
            now_unix_secs: 0,
        };
        verify(proof, signature, &challenge)?;
        let signer = names.into_iter().find(|name| *name == proof.signer_did);
        self.yes
            .extend(signer.filter(|name| !self.yes.contains(name)));
        Ok(())
    }

    /// Whether more than half of the witnesses said yes. A list that a
    /// manifest may not have is never enough.
    pub fn enough(&self) -> bool {
        let witnesses = self.question.witnesses;
        !witnesses.is_empty()
            && check(witnesses).is_ok()
            && self.yes.len() >= needed(witnesses.len())
    }

    pub fn yes(&self) -> usize {
        self.yes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // elastos-server counts signed answers in `paid_witness/tests.rs`; this
    // crate has no signer.
    const KEYS: [&str; 8] = [
        "did:key:z6MkrzEPjDQjBMrTLPmefeBNeL2QayEaiGbftBM8DyJNF32L",
        "did:key:z6MkjC4vxyhE6h3mY9WCMQFRjthF1du1HySeH3sMqNz7Ggkv",
        "did:key:z6MksYbwh9BreY1Yq2ec7ikrtkjHLjBg6QqXWdUuFp1dFmGi",
        "did:key:z6Mkt58AjtEZiQsGZTpBaP2u77qPRMCAG25vUyhSK7gMNMpE",
        "did:key:z6MkwTE67mjCUJteZqLjV5j8He3K6kYLoT7J368fEGJRchjk",
        "did:key:z6Mkk5GewPNGPSdY4iLCCo4CUYymkBLgieaQ2TyizSZi5FPn",
        "did:key:z6MkmnhZECQ2mPrH66Rf6qCHnEJqbSfv5Rs8c6HonPxRgfTk",
        "did:key:z6Mkv1fH9ArbTZrdS3mo3vgWzVF8ryFY2NofFtEg9jFTBEZ9",
    ];

    fn witness(key: &str) -> AccessWitness {
        AccessWitness {
            key: key.into(),
            address: format!("https://{}.example", key[8..20].to_lowercase()),
        }
    }

    #[test]
    fn more_than_half_is_needed() {
        assert_eq!((3..=7).map(needed).collect::<Vec<_>>(), [2, 3, 3, 4, 4]);
    }

    #[test]
    fn a_manifest_names_three_to_seven_different_witnesses() {
        let list = |size: usize| {
            KEYS[..size]
                .iter()
                .map(|key| witness(key))
                .collect::<Vec<_>>()
        };
        for (size, fits) in [
            (0, true),
            (1, false),
            (2, false),
            (3, true),
            (7, true),
            (8, false),
        ] {
            assert_eq!(check(&list(size)).is_ok(), fits, "{size}");
        }
        let changed = |change: fn(&mut Vec<AccessWitness>)| {
            let mut witnesses = list(3);
            change(&mut witnesses);
            check(&witnesses)
        };
        assert!(changed(|it| it[2].key = it[0].key.clone()).is_err());
        assert!(changed(|it| it[2].address = it[0].address.clone()).is_err());
        assert!(changed(|it| it[2].key = "did:key:zother".into()).is_err());
        for (address, fits) in [
            ("https://a.example", true),
            ("https://a.example:8443", true),
            ("http://127.0.0.1:4000", true),
            ("https://a.example:443", false),
            ("https://a.example:08443", false),
            ("https://a.example:0", false),
            ("https://a.example:", false),
            ("https://a.example/", false),
            ("https://A.example", false),
            ("https://a..example", false),
            ("https://a.example.", false),
            ("https://-a.example", false),
            ("https://me@a.example", false),
            ("https://a.example?x", false),
            ("https://", false),
            ("http://a.example", false),
            ("http://localhost:1", false),
            ("ftp://a.example", false),
            ("", false),
        ] {
            assert_eq!(plain_address(address), fits, "{address:?}");
        }
        let long = format!("https://{}.example", "a".repeat(MAX_ADDRESS));
        assert!(!plain_address(&long));
    }
}
