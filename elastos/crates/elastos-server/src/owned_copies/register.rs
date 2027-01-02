//! The register: which person holds which numbered copy.
//!
//! It stands in for a chain. It is one file of entries, each naming the hash of
//! the one before, and who holds what follows from reading them all in order.
//! The rules are applied again at every read, so an entry that breaks one is
//! found and the register is not used. No entry takes a copy from its owner:
//! only the owner's own offer, taken by the other person, moves it.

use super::edition::{Edition, MAX_PRICE};
use super::Refusal;
use elastos_common::owned_copy::OwnedCopyName;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

const SCHEMA: &str = "elastos.owned-copies.register/v1";
const FILE: &str = "register.json";
/// Every person starts with this many test coins. They are not money.
pub(crate) const START_COINS: u64 = 100;
const MAX_ENTRIES: usize = 5_000;
const MAX_BYTES: u64 = 8 * 1024 * 1024;

/// One copy: the edition's item and the number in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CopyId {
    pub edition: String,
    pub number: u32,
}

/// What an owner offers. Nothing moves until the other person takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Offer {
    Gift {},
    Loan { minutes: u32 },
    Sale { price: u64 },
}

/// One step in the register.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Change {
    /// A maker's signed terms.
    Issued {
        signed: String,
    },
    /// A copy that nobody had before, from its maker.
    Bought {
        copy: CopyId,
        by: String,
        price: u64,
    },
    Offered {
        copy: CopyId,
        by: String,
        /// `None`: whoever pays the price first.
        to: Option<String>,
        offer: Offer,
    },
    Withdrawn {
        copy: CopyId,
        by: String,
    },
    Taken {
        copy: CopyId,
        by: String,
    },
    /// A borrower gives the copy back before the loan ends.
    Returned {
        copy: CopyId,
        by: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    height: u64,
    /// Unix seconds, never before the entry in front of it.
    at: u64,
    previous: String,
    what: Change,
}

impl Entry {
    fn hash(&self) -> String {
        let bytes = serde_json::to_vec(self).expect("an entry is plain JSON");
        hex::encode(Sha256::digest(bytes))
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    schema: String,
    /// The hash of the last entry, so a lost end is noticed.
    head: String,
    entries: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Loan {
    pub to: String,
    pub until: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Open {
    pub to: Option<String>,
    pub offer: Offer,
}

/// A copy that has an owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Copy {
    /// Everybody it belonged to and since when. The last one owns it.
    owners: Vec<(String, u64)>,
    loan: Option<Loan>,
    open: Option<Open>,
}

impl Copy {
    pub(crate) fn owner(&self) -> &str {
        &self.owners.last().expect("a copy has an owner").0
    }

    pub(crate) fn owners(&self) -> &[(String, u64)] {
        &self.owners
    }

    pub(crate) fn loan(&self, now: u64) -> Option<&Loan> {
        self.loan.as_ref().filter(|loan| now < loan.until)
    }

    pub(crate) fn open(&self) -> Option<&Open> {
        self.open.as_ref()
    }
}

pub(crate) struct Issued {
    pub terms: Edition,
    pub copies: BTreeMap<u32, Copy>,
}

impl Issued {
    /// The first copy that nobody has yet.
    pub(crate) fn free(&self) -> Option<u32> {
        (1..=self.terms.copies).find(|number| !self.copies.contains_key(number))
    }
}

/// Everything the register says, after all its entries.
#[derive(Default)]
pub(crate) struct Book {
    pub editions: BTreeMap<String, Issued>,
    coins: BTreeMap<String, u64>,
    /// What each maker earned, by the maker's key.
    earned: BTreeMap<String, u64>,
    entries: Vec<Entry>,
}

impl Book {
    pub(crate) fn height(&self) -> u64 {
        self.entries.len() as u64
    }

    /// The register's own time never goes back, so neither does the end of a loan.
    pub(crate) fn time(&self, now: u64) -> u64 {
        self.entries.last().map_or(now, |last| last.at.max(now))
    }

    pub(crate) fn coins(&self, person: &str) -> u64 {
        self.coins.get(person).copied().unwrap_or(START_COINS)
    }

    pub(crate) fn earned(&self, maker: &str) -> u64 {
        self.earned.get(maker).copied().unwrap_or_default()
    }

    pub(crate) fn copy(&self, id: &CopyId) -> Option<&Copy> {
        self.editions.get(&id.edition)?.copies.get(&id.number)
    }

    /// The copy of this edition that the person can open now: their own first,
    /// and otherwise one that is lent to them.
    pub(crate) fn opens(&self, edition: &str, person: &str, now: u64) -> Option<OwnedCopyName> {
        let now = self.time(now);
        let issued = self.editions.get(edition)?;
        let name = |number: &u32, lent_until| OwnedCopyName {
            item: edition.to_string(),
            number: *number,
            copies: issued.terms.copies,
            lent_until,
        };
        let copies = || issued.copies.iter();
        let mut own = copies().filter(|(_, it)| it.owner() == person && it.loan(now).is_none());
        if let Some((number, _)) = own.next() {
            return Some(name(number, None));
        }
        copies()
            .filter_map(|(number, it)| Some((number, it.loan(now)?)))
            .filter(|(_, loan)| loan.to == person)
            .max_by_key(|(_, loan)| loan.until)
            .map(|(number, loan)| name(number, Some(loan.until)))
    }

    fn owned(&mut self, id: &CopyId, by: &str) -> Result<(&Edition, &mut Copy), Refusal> {
        let issued = self.editions.get_mut(&id.edition);
        let issued = issued.ok_or(Refusal::NoEdition)?;
        let copy = issued.copies.get_mut(&id.number);
        let copy = copy.filter(|copy| copy.owner() == by);
        Ok((&issued.terms, copy.ok_or(Refusal::NotYours)?))
    }

    fn pay(&mut self, from: &str, price: u64) -> Result<(), Refusal> {
        let have = self.coins(from);
        let left = have.checked_sub(price);
        let left = left.ok_or(Refusal::NotEnough { price, have })?;
        self.coins.insert(from.into(), left);
        Ok(())
    }

    fn earn(&mut self, maker: &str, coins: u64) {
        *self.earned.entry(maker.into()).or_default() += coins;
    }

    /// The rules. An entry that breaks one changes nothing.
    fn apply(&mut self, what: &Change, at: u64) -> Result<(), Refusal> {
        match what {
            Change::Issued { signed } => {
                let terms = Edition::open(signed)?;
                let id = terms.id();
                if self.editions.contains_key(&id) {
                    return Err(Refusal::Exists);
                }
                let copies = BTreeMap::new();
                self.editions.insert(id, Issued { terms, copies });
            }
            Change::Bought { copy, by, price } => {
                let issued = self.editions.get(&copy.edition);
                let issued = issued.ok_or(Refusal::NoEdition)?;
                let there = (1..=issued.terms.copies).contains(&copy.number);
                if !there || issued.copies.contains_key(&copy.number) {
                    return Err(Refusal::SoldOut);
                }
                if *price != issued.terms.price {
                    return Err(Refusal::Changed);
                }
                let maker = issued.terms.maker.clone();
                self.pay(by, *price)?;
                self.earn(&maker, *price);
                let new = Copy {
                    owners: vec![(by.clone(), at)],
                    loan: None,
                    open: None,
                };
                let issued = self.editions.get_mut(&copy.edition);
                let issued = issued.ok_or(Refusal::NoEdition)?;
                issued.copies.insert(copy.number, new);
            }
            Change::Offered {
                copy,
                by,
                to,
                offer,
            } => {
                let (terms, copy) = self.owned(copy, by)?;
                if copy.loan(at).is_some() {
                    return Err(Refusal::Lent);
                }
                if copy.open.is_some() {
                    return Err(Refusal::OnOffer);
                }
                let may = terms.may;
                match offer {
                    Offer::Gift {} if !may.give => return Err(Refusal::NotAllowed("give it away")),
                    Offer::Loan { .. } if may.lend_days == 0 => {
                        return Err(Refusal::NotAllowed("lend it"));
                    }
                    Offer::Loan { minutes } => {
                        let most = u32::from(may.lend_days) * 24 * 60;
                        if !(1..=most).contains(minutes) {
                            return Err(Refusal::TooLong(may.lend_days));
                        }
                    }
                    Offer::Sale { .. } if !may.sell => {
                        return Err(Refusal::NotAllowed("sell it on"));
                    }
                    Offer::Sale { price } if *price > MAX_PRICE => {
                        return Err(Refusal::BadTerms(say!(
                            "server.the_price_is_at_most_1000000_test_coins"
                        )));
                    }
                    Offer::Gift {} | Offer::Sale { .. } => {}
                }
                match to {
                    Some(to) if to == by => return Err(Refusal::Own),
                    Some(to) if crate::crypto::decode_did_key(to).is_err() => {
                        return Err(Refusal::NoPerson);
                    }
                    None if !matches!(offer, Offer::Sale { .. }) => return Err(Refusal::NoPerson),
                    _ => {}
                }
                copy.open = Some(Open {
                    to: to.clone(),
                    offer: offer.clone(),
                });
            }
            Change::Withdrawn { copy, by } => {
                let (_, copy) = self.owned(copy, by)?;
                copy.open.take().ok_or(Refusal::NotOnOffer)?;
            }
            Change::Taken { copy: id, by } => {
                let issued = self.editions.get(&id.edition);
                let issued = issued.ok_or(Refusal::NoEdition)?;
                let copy = issued.copies.get(&id.number).ok_or(Refusal::NotOnOffer)?;
                let open = copy.open.clone().ok_or(Refusal::NotOnOffer)?;
                if copy.owner() == by {
                    return Err(Refusal::Own);
                }
                if open.to.as_ref().is_some_and(|to| to != by) {
                    return Err(Refusal::NotForYou);
                }
                let (maker, seller) = (issued.terms.maker.clone(), copy.owner().to_string());
                if let Offer::Sale { price } = open.offer {
                    let share = price * u64::from(issued.terms.may.maker_share) / 100;
                    self.pay(by, price)?;
                    let had = self.coins(&seller);
                    self.coins.insert(seller, had + price - share);
                    self.earn(&maker, share);
                }
                let copy = self.editions.get_mut(&id.edition);
                let copy = copy.and_then(|issued| issued.copies.get_mut(&id.number));
                let copy = copy.ok_or(Refusal::NotOnOffer)?;
                copy.open = None;
                if let Offer::Loan { minutes } = open.offer {
                    let (to, until) = (by.clone(), at + u64::from(minutes) * 60);
                    copy.loan = Some(Loan { to, until });
                } else {
                    copy.loan = None;
                    copy.owners.push((by.clone(), at));
                }
            }
            Change::Returned { copy, by } => {
                let issued = self.editions.get_mut(&copy.edition);
                let issued = issued.ok_or(Refusal::NoEdition)?;
                let copy = issued.copies.get_mut(&copy.number);
                let lent = copy.filter(|copy| copy.loan(at).is_some_and(|loan| loan.to == *by));
                lent.ok_or(Refusal::NotLent)?.loan = None;
            }
        }
        Ok(())
    }

    fn head(&self) -> String {
        self.entries.last().map(Entry::hash).unwrap_or_default()
    }

    pub(super) fn enter(&mut self, what: Change, now: u64) -> Result<(), Refusal> {
        if self.entries.len() >= MAX_ENTRIES {
            return Err(Refusal::Full);
        }
        let at = self.time(now);
        self.apply(&what, at)?;
        self.entries.push(Entry {
            height: self.height() + 1,
            at,
            previous: self.head(),
            what,
        });
        Ok(())
    }

    /// Reads every entry again, by the same rules.
    fn replay(stored: Stored) -> Result<Self, Refusal> {
        let damaged = || Refusal::Unreadable;
        if stored.schema != SCHEMA || stored.entries.len() > MAX_ENTRIES {
            return Err(damaged());
        }
        let mut book = Self::default();
        let mut previous = String::new();
        for entry in stored.entries {
            let next = entry.height == book.height() + 1
                && entry.previous == previous
                && entry.at == book.time(entry.at);
            if !next || book.apply(&entry.what, entry.at).is_err() {
                tracing::warn!(height = entry.height, "the register of copies is damaged");
                return Err(damaged());
            }
            previous = entry.hash();
            book.entries.push(entry);
        }
        (previous == stored.head)
            .then_some(book)
            .ok_or_else(damaged)
    }
}

/// The register's file in one folder.
pub(crate) struct Register(pub(super) PathBuf);

impl Register {
    /// A register that nobody wrote to yet is empty. One that cannot be read is
    /// not: then nobody is told that they hold nothing.
    pub(crate) fn read(&self) -> Result<Book, Refusal> {
        let file = match std::fs::File::open(self.0.join(FILE)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Book::default());
            }
            Err(error) => return Err(unreadable(&error)),
        };
        let mut text = Vec::new();
        let read = file.take(MAX_BYTES + 1).read_to_end(&mut text);
        read.map_err(|error| unreadable(&error))?;
        if text.len() as u64 > MAX_BYTES {
            return Err(Refusal::Unreadable);
        }
        let stored = serde_json::from_slice(&text).map_err(|error| unreadable(&error))?;
        Book::replay(stored)
    }

    /// Enter what `choose` makes of the register as it is now. One change at a
    /// time, also from two programs, and the file is whole at every moment.
    pub(crate) fn change(
        &self,
        now: u64,
        choose: impl FnOnce(&Book, u64) -> Result<Change, Refusal>,
    ) -> Result<Book, Refusal> {
        let folder: &Path = &self.0;
        std::fs::create_dir_all(folder).map_err(|error| unreadable(&error))?;
        let lock = folder.join(".register.lock");
        let lock = crate::auth_state_files::open_regular_lock_file(&lock, "register");
        let lock = lock.map_err(|error| unreadable(&error))?;
        let _one = crate::host_lock::FileLock::exclusive(lock).map_err(|e| unreadable(&e))?;
        let mut book = self.read()?;
        let what = choose(&book, book.time(now))?;
        book.enter(what, now)?;
        let stored = Stored {
            schema: SCHEMA.into(),
            head: book.head(),
            entries: std::mem::take(&mut book.entries),
        };
        let bytes = serde_json::to_vec(&stored).map_err(|error| unreadable(&error))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(Refusal::Full);
        }
        book.entries = stored.entries;
        crate::auth::atomic_write(&folder.join(FILE), &bytes).map_err(|e| unreadable(&e))?;
        Ok(book)
    }
}

fn unreadable(error: &dyn std::fmt::Display) -> Refusal {
    tracing::warn!(%error, "the register of copies cannot be used");
    Refusal::Unreadable
}
