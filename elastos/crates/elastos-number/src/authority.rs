//! A number can be assigned to a person in three ways:
//! one key, a numbering plan that gives
//! blocks to several issuers, and a public record, for example on a chain.

use serde::{Deserialize, Serialize};

use crate::paper::{Card, Signed};
use crate::ElastosNumber;

const PLAN_SCHEMA: &str = "elastos.number.plan/v1";
const PLAN_DOMAIN: &str = "elastos.number.plan.v1";

pub trait Authority {
    /// Until when a card that `signer` signed may hold. `None`: `signer` may
    /// not say this.
    fn until(&self, signer: &str, card: &Card) -> Option<u64>;
}

/// One key signs every card: that of a Home, or of a connection's publisher.
impl Authority for String {
    fn until(&self, signer: &str, card: &Card) -> Option<u64> {
        (signer == self).then_some(card.until)
    }
}

/// Numbers that begin with `starts` are given out by `issuer` alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Block {
    pub starts: String,
    pub issuer: String,
}

/// Which issuer has which numbers, as with telephone numbers. One key signs it,
/// and each number has one issuer in the whole world.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    schema: String,
    blocks: Vec<Block>,
}

impl Plan {
    /// `None` when two blocks hold the same numbers, or one holds no digits.
    pub fn new(blocks: Vec<Block>) -> Option<Self> {
        let digits = |block: &Block| {
            !block.starts.is_empty() && block.starts.bytes().all(|b| b.is_ascii_digit())
        };
        let apart = blocks.iter().enumerate().all(|(at, one)| {
            blocks[at + 1..].iter().all(|other| {
                !one.starts.starts_with(&other.starts) && !other.starts.starts_with(&one.starts)
            })
        });
        (apart && blocks.iter().all(digits)).then(|| Self {
            schema: PLAN_SCHEMA.into(),
            blocks,
        })
    }

    pub fn sign(&self, keeper: &impl crate::Signs) -> Signed {
        Signed::new(PLAN_DOMAIN, self, keeper)
    }

    /// The plan, when `keeper` signed it.
    pub fn read(signed: &Signed, keeper: &str) -> Option<Self> {
        let plan: Self = signed.open(PLAN_DOMAIN)?;
        let good = signed.signer == keeper && plan.schema == PLAN_SCHEMA;
        Self::new(plan.blocks).filter(|_| good)
    }
}

impl Authority for Plan {
    fn until(&self, signer: &str, card: &Card) -> Option<u64> {
        let digits = card.number.digits();
        let mut blocks = self.blocks.iter();
        let block = blocks.find(|block| digits.starts_with(&block.starts))?;
        (block.issuer == signer).then_some(card.until)
    }
}

/// What a public record says of a number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recorded {
    pub person: String,
    pub turn: u64,
    /// The end of the time that is paid for.
    pub until: u64,
}

/// A record that everybody can read. It does not matter who signed the card:
/// the record has to say the same, and the card ends when the record does. The
/// closure is the caller's look at the record; `None` when it has no such number
/// or could not be read.
pub struct Record<F>(pub F);

impl<F: Fn(&ElastosNumber) -> Option<Recorded>> Authority for Record<F> {
    fn until(&self, _signer: &str, card: &Card) -> Option<u64> {
        let record = (self.0)(&card.number)?;
        (record.person == card.person && record.turn == card.turn).then_some(record.until)
    }
}
