//! An edition: what a maker offers, signed once and never changed.

use super::Refusal;
use crate::signature_envelope::{sign_envelope, verify_envelope, SignaturePolicy};
use elastos_common::owned_copy::{MAX_COPIES, OWNED_COPIES_CHAIN};
use elastos_common::AccessPolicy;
use serde::{Deserialize, Serialize};

const SCHEMA: &str = "elastos.owned-copies.edition/v1";
const DOMAIN: &str = "elastos.owned-copies.edition/v1";
pub(crate) const MAX_PRICE: u64 = 1_000_000;
pub(crate) const MAX_LOAN_DAYS: u16 = 365;
/// Of a resale. The person who sells always gets at least half.
pub(crate) const MAX_MAKER_SHARE: u8 = 50;
const MAX_TITLE: usize = 80;

/// What an owner may do with a copy. Opening it is always allowed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allowed {
    pub give: bool,
    /// The longest loan. 0 means that a copy cannot be lent.
    pub lend_days: u16,
    pub sell: bool,
    /// The maker's part of the price when an owner sells a copy on, in percent.
    pub maker_share: u8,
}

/// The terms of an edition, as its maker signs them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edition {
    schema: String,
    /// The key that also signs the maker's apps.
    pub maker: String,
    /// Which of this maker's editions it is.
    pub item: u32,
    pub title: String,
    pub copies: u32,
    /// What the maker takes for a copy that nobody had before, in test coins.
    pub price: u64,
    pub may: Allowed,
}

impl Edition {
    pub fn new(
        maker: &str,
        item: u32,
        title: &str,
        copies: u32,
        price: u64,
        may: Allowed,
    ) -> Result<Self, Refusal> {
        let edition = Self {
            schema: SCHEMA.into(),
            maker: maker.into(),
            item,
            title: title.trim().into(),
            copies,
            price,
            may,
        };
        edition.check()?;
        Ok(edition)
    }

    fn check(&self) -> Result<(), Refusal> {
        let title = &self.title;
        let shown = title.trim() == title && !title.is_empty() && title.len() <= MAX_TITLE;
        let wrong = if self.schema != SCHEMA || crate::crypto::decode_did_key(&self.maker).is_err()
        {
            say!("server.it_is_not_an_edition_that_this_home_knows")
        } else if self.item == 0 {
            say!("server.the_number_of_an_edition_starts_at_1")
        } else if !shown || title.chars().any(char::is_control) {
            say!("server.the_title_needs_1_to_80_letters_on_one_line")
        } else if !(1..=MAX_COPIES).contains(&self.copies) {
            say!("server.an_edition_has_1_to_10000_copies")
        } else if self.price > MAX_PRICE {
            say!("server.the_price_is_at_most_1000000_test_coins")
        } else if self.may.lend_days > MAX_LOAN_DAYS {
            say!("server.a_loan_lasts_at_most_365_days")
        } else if self.may.maker_share > MAX_MAKER_SHARE {
            say!("server.the_makers_share_of_a_resale_is_at_most_50")
        } else {
            return Ok(());
        };
        Err(Refusal::BadTerms(wrong))
    }

    /// The item that an app of this edition names in its signed manifest. It
    /// comes from the maker's key, so nobody else can issue it.
    pub fn policy(&self) -> AccessPolicy {
        use sha2::Digest;
        let mut hash = sha2::Sha256::new_with_prefix(b"elastos.owned-copies.maker/v1\0");
        hash.update(&self.maker);
        AccessPolicy {
            chain: OWNED_COPIES_CHAIN.into(),
            contract: format!("0x{}", hex::encode(&hash.finalize()[..20])),
            item_id: self.item.to_string(),
            witnesses: Vec::new(),
        }
    }

    /// The name of the edition in the register.
    pub(crate) fn id(&self) -> String {
        self.policy().canonical_item_id()
    }

    pub(crate) fn sign(&self, key: &ed25519_dalek::SigningKey) -> anyhow::Result<String> {
        let signed = String::from_utf8(sign_envelope(key, &serde_json::to_vec(self)?, DOMAIN)?)?;
        // Another key than the maker's makes nothing that anybody accepts.
        Self::open(&signed)?;
        Ok(signed)
    }

    /// The terms, when the maker they name signed exactly them.
    pub(crate) fn open(signed: &str) -> Result<Self, Refusal> {
        let policy = SignaturePolicy {
            required: &["ed25519"],
            optional: &[],
        };
        let not_signed = Refusal::BadTerms(say!("server.the_maker_did_not_sign_these_terms"));
        let Ok((bytes, signer)) = verify_envelope(signed.as_bytes(), DOMAIN, &policy) else {
            return Err(not_signed);
        };
        let edition: Self = serde_json::from_slice(&bytes)
            .map_err(|_| Refusal::BadTerms(say!("server.unknown_terms")))?;
        if signer != edition.maker {
            return Err(not_signed);
        }
        edition.check()?;
        Ok(edition)
    }
}
