//! Numbered copies of apps and works that a person owns: to keep, to give away,
//! to lend for a time and to sell on, as far as the maker's terms allow.
//!
//! Switched off unless the owner of this Home sets `owned_copies`. Everything
//! here runs on a test register with test coins. It stands in for a chain, and
//! `docs/OWNED_COPIES.md` says what that leaves open.
//!
//! An app or a work of an edition is a paid app like any other: its signed
//! manifest names the edition's item, Home asks [`CopiesGate`] before every
//! start, and the running app asks again for a signed proof. That proof names
//! the number of the copy and never lasts longer than a loan.

mod edition;
mod register;

pub use edition::{Allowed, Edition};
pub(crate) use register::{Book, Change, Copy, CopyId, Offer};

use crate::access_gate::{AccessDenial, AccessGate, AccessGrant, AccessQuery};
use elastos_common::owned_copy::OWNED_COPIES_CHAIN;
use register::Register;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// `config.toml` key for `elastos config set`: the one switch.
pub const ENABLED_CONFIG_KEY: &str = "owned_copies";
/// A folder that several Homes of one computer share as their register. For
/// tests; without it each Home has a register of its own.
const REGISTER_CONFIG_KEY: &str = "owned_copies_register";
const FOLDER: &str = "ElastOS/System/OwnedCopies";

/// Why a change was not entered. Nothing changed then. The text is for the
/// person who asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NoEdition,
    SoldOut,
    NotYours,
    NotLent,
    Lent,
    OnOffer,
    NotOnOffer,
    NotForYou,
    NoPerson,
    Own,
    NotAllowed(&'static str),
    TooLong(u16),
    Changed,
    NotEnough { price: u64, have: u64 },
    Exists,
    BadTerms(&'static str),
    Full,
    Unreadable,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::NoEdition => say!("server.the_register_does_not_know_this_edition"),
            Self::SoldOut => say!("server.every_copy_of_this_edition_has_an_owner"),
            Self::NotYours => say!("server.this_copy_is_not_yours"),
            Self::NotLent => say!("server.this_copy_is_not_lent_to_you"),
            Self::Lent => say!("server.this_copy_is_lent_it_comes_back_to_you_by"),
            Self::OnOffer => say!("server.you_offered_this_copy_already_take_that_offer"),
            Self::NotOnOffer => say!("server.this_offer_has_ended"),
            Self::NotForYou => say!("server.this_offer_is_for_somebody_else"),
            Self::NoPerson => say!("server.choose_who_gets_the_copy"),
            Self::Own => say!("server.this_copy_is_yours_already"),
            Self::NotAllowed(what) => {
                return write!(
                    formatter,
                    say!("server.the_maker_does_not_let_an_owner_what"),
                    what = what
                );
            }
            Self::TooLong(days) => {
                return write!(
                    formatter,
                    say!("server.the_maker_allows_loans_of_up_to_days_days"),
                    days = days
                );
            }
            Self::Changed => say!("server.the_offer_changed_look_at_it_again_before_you"),
            Self::NotEnough { price, have } => {
                return write!(
                    formatter,
                    say!("server.this_costs_price_test_coins_and_you_have_have"),
                    price = price,
                    have = have
                );
            }
            Self::Exists => say!("server.this_edition_exists_already_its_terms_never"),
            Self::BadTerms(why) => why,
            Self::Full => say!("server.the_test_register_is_full"),
            Self::Unreadable => say!("server.home_cannot_read_the_register_of_copies"),
        };
        formatter.write_str(text)
    }
}

impl std::error::Error for Refusal {}

impl Refusal {
    /// The name of this refusal for Home's page.
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::NoEdition => "no_edition",
            Self::SoldOut => "sold_out",
            Self::NotYours => "not_yours",
            Self::NotLent => "not_lent",
            Self::Lent => "lent",
            Self::OnOffer => "on_offer",
            Self::NotOnOffer => "not_on_offer",
            Self::NotForYou => "not_for_you",
            Self::NoPerson => "no_person",
            Self::Own => "own",
            Self::NotAllowed(_) => "not_allowed",
            Self::TooLong(_) => "too_long",
            Self::Changed => "changed",
            Self::NotEnough { .. } => "not_enough_coins",
            Self::Exists => "exists",
            Self::BadTerms(_) => "bad_terms",
            Self::Full => "full",
            Self::Unreadable => "unreadable",
        }
    }
}

fn config(home: &Path) -> toml::Table {
    crate::config_file::read(home).unwrap_or_default()
}

/// Off when the key is absent, is no boolean, or cannot be read.
pub fn enabled(home: &Path) -> bool {
    let on = config(home).get(ENABLED_CONFIG_KEY).cloned();
    on.and_then(|on| on.as_bool()).unwrap_or(false)
}

/// The register that this Home uses. A shared folder has to be named in full,
/// and a wrong name stops the register instead of starting an empty one.
fn book_of(home: &Path) -> Result<Register, Refusal> {
    match config(home).get(REGISTER_CONFIG_KEY) {
        None => Ok(Register(home.join(FOLDER))),
        Some(shared) => shared
            .as_str()
            .map(PathBuf::from)
            .filter(|folder| folder.is_absolute() && folder.is_dir())
            .map(Register)
            .ok_or(Refusal::Unreadable),
    }
}

pub(crate) fn read(home: &Path) -> Result<Book, Refusal> {
    book_of(home)?.read()
}

pub(crate) fn change(
    home: &Path,
    now: u64,
    choose: impl FnOnce(&Book, u64) -> Result<Change, Refusal>,
) -> Result<Book, Refusal> {
    book_of(home)?.change(now, choose)
}

/// Sign the terms with this Home's publisher key and enter them.
pub fn issue(
    home: &Path,
    key: &ed25519_dalek::SigningKey,
    edition: &Edition,
) -> anyhow::Result<()> {
    let signed = edition.sign(key)?;
    change(home, crate::auth::now_ts(), |_, _| {
        Ok(Change::Issued { signed })
    })?;
    Ok(())
}

/// The editions of one maker, and what they earned.
pub struct Made {
    /// The terms, and how many copies have an owner. The oldest edition is first.
    pub editions: Vec<(Edition, usize)>,
    pub earned: u64,
}

impl Made {
    /// The number for the next edition of this maker.
    pub fn next_item(&self) -> u32 {
        let last = self.editions.last().map(|(terms, _)| terms.item);
        last.unwrap_or_default().saturating_add(1)
    }
}

pub fn made_by(home: &Path, maker: &str) -> Result<Made, Refusal> {
    let book = read(home)?;
    let own = book.editions.values().filter(|it| it.terms.maker == maker);
    let own = own.map(|issued| (issued.terms.clone(), issued.copies.len()));
    let mut editions: Vec<_> = own.collect();
    editions.sort_by_key(|(terms, _)| terms.item);
    let earned = book.earned(maker);
    Ok(Made { editions, earned })
}

/// Buy the first copy that nobody has yet, at the price the person saw.
pub(crate) fn buy(home: &Path, person: &str, edition: &str, price: u64) -> Result<Book, Refusal> {
    change(home, crate::auth::now_ts(), |book, _| {
        let issued = book.editions.get(edition).ok_or(Refusal::NoEdition)?;
        Ok(Change::Bought {
            copy: CopyId {
                edition: edition.into(),
                number: issued.free().ok_or(Refusal::SoldOut)?,
            },
            by: person.into(),
            price,
        })
    })
}

/// Take what an owner offers, if it is still what the person saw.
pub(crate) fn take(home: &Path, person: &str, copy: CopyId, seen: &Offer) -> Result<Book, Refusal> {
    change(home, crate::auth::now_ts(), |book, _| {
        let open = book.copy(&copy).and_then(Copy::open);
        if open.ok_or(Refusal::NotOnOffer)?.offer != *seen {
            return Err(Refusal::Changed);
        }
        let by = person.into();
        Ok(Change::Taken { copy, by })
    })
}

/// Answers for numbered copies while the switch is on, and passes every other
/// question on as it came.
struct CopiesGate {
    others: Arc<dyn AccessGate>,
    home: PathBuf,
}

pub(crate) fn gate(others: Arc<dyn AccessGate>, home: PathBuf) -> Arc<dyn AccessGate> {
    Arc::new(CopiesGate { others, home })
}

#[async_trait::async_trait]
impl AccessGate for CopiesGate {
    async fn check_access(&self, query: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
        if query.policy.chain != OWNED_COPIES_CHAIN || !enabled(&self.home) {
            return self.others.check_access(query).await;
        }
        let (home, query) = (self.home.clone(), query.clone());
        tokio::task::spawn_blocking(move || held(&home, &query))
            .await
            .unwrap_or_else(|_| Err(AccessDenial::Unavailable("the check stopped".into())))
    }

    /// The register is one of this Home alone, so no other node can look at it.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    async fn ask_witnesses(
        &self,
        query: &AccessQuery,
        ask: Option<&crate::paid_witness::WitnessAsk>,
    ) -> Result<Vec<crate::paid_witness::WitnessYes>, AccessDenial> {
        self.others.ask_witnesses(query, ask).await
    }
}

fn held(home: &Path, query: &AccessQuery) -> Result<AccessGrant, AccessDenial> {
    let holder_did = profile_of(home, &query.principal_id)
        .ok_or_else(|| AccessDenial::Unavailable("the signed profile could not be read".into()))?;
    let book = read(home).map_err(|why| AccessDenial::Unavailable(why.to_string()))?;
    let now = crate::auth::now_ts();
    let copy = book.opens(&query.policy.canonical_item_id(), &holder_did, now);
    Ok(AccessGrant {
        copy: Some(copy.ok_or(AccessDenial::NoCopy)?),
        holder_did,
        block: book.height(),
        checked_at: now,
    })
}

/// The signed profile that stands for this person in the register.
pub(crate) fn profile_of(home: &Path, person: &str) -> Option<String> {
    crate::protected_content_runtime::load_runtime_custody_profile_did(home, person).ok()
}

#[cfg(all(test, unix))]
mod tests;
