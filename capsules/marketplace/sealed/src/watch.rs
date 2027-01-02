//! What the chain says about the items in view: whether the person has one,
//! and whether a new one is final. Both come with the same question to Home,
//! so one watch asks it: only for rows in view, a few at a time, again after
//! a while, and never in a circle.
//!
//! All times are milliseconds of the app's own clock. A finality time is in
//! seconds of the day, as Home gives it; `Watch::seconds` leads from one to
//! the other.

use std::collections::{BTreeMap, BTreeSet};

use crate::media::{Access, Listing, Opens};

/// Questions under way at once. Home takes eight tasks of an app, and a press
/// of the person must never wait for a card.
const AT_ONCE: usize = 4;
/// How long an answer about access is good.
const SETTLED: u64 = 5 * 60_000;
/// When a question that failed is asked again, each time once.
const AGAIN: [u64; 3] = [15_000, 60_000, 5 * 60_000];
/// The first look at an item that is not final is never sooner than this.
const FIRST_LOOK: u64 = 15_000;
const NEXT_LOOK: u64 = 60_000;
/// Looks at one item that is not final before the watch gives its row back.
const MOST_LOOKS: u32 = 30;
/// Until when an item is new.
const NEW_FOR: u64 = 30 * 60;

/// What a row offers for an item that this Home holds no copy of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Nothing is known yet, and a question is under way or will be.
    Checking,
    Available,
    Held,
    /// This Home has no account to ask the chain about.
    NoAccount,
    /// The chain could not say.
    Unknown,
    /// Whoever keeps the keys cannot be reached from here.
    KeysAway,
    /// The last question failed; the person may ask again at once.
    Failed,
    /// Final for now: nobody serves it, or it is no item of this market.
    Unavailable,
}

/// What Home answered about one item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Said {
    Listing(Box<Listing>),
    /// Final at this time of the day, in seconds.
    Pending(u64),
    Never,
    Failed,
}

impl Said {
    pub fn read(answer: &serde_json::Value) -> Self {
        if let Some(listing) = Listing::read(&answer["listing"]) {
            return Self::Listing(Box::new(listing));
        }
        match (answer["code"].as_str(), answer["ready_at"].as_u64()) {
            (Some("pending_finality"), Some(at)) if at > 0 => Self::Pending(at),
            (Some("no_holder" | "unbound" | "asset_mismatch" | "legacy_listing"), _) => Self::Never,
            _ => Self::Failed,
        }
    }
}

#[derive(Clone, Debug)]
enum State {
    /// The listing it was read from, and until when that is good.
    Settled(Box<Listing>, u64),
    /// How often it failed, and when to ask again. None waits for a press.
    Failed(usize, Option<u64>),
    Unavailable,
}

/// An item that is not final yet, or may not be.
#[derive(Clone, Debug)]
struct Pending {
    /// Seconds of the day.
    ready_at: u64,
    /// The market's own time says it is new; nobody asked Home yet.
    guessed: bool,
    looks: u32,
    due: u64,
}

#[derive(Debug, Default)]
pub struct Watch {
    states: BTreeMap<String, State>,
    pending: BTreeMap<String, Pending>,
    /// Items that an answer cleared. A guess never marks them again.
    cleared: BTreeSet<String>,
    /// The account that each chain answers for, and when that was asked.
    accounts: BTreeMap<String, (Option<String>, u64)>,
    shown: BTreeSet<String>,
    asking: BTreeMap<String, u64>,
    hidden: bool,
    /// A time of the day in seconds, and the app's clock at that time.
    day: Option<(u64, u64)>,
}

impl Watch {
    pub fn set_day(&mut self, seconds: u64, now: u64) {
        self.day = Some((seconds, now));
    }

    /// The time of the day in seconds, once Home told one.
    pub fn seconds(&self, now: u64) -> Option<u64> {
        self.day
            .map(|(seconds, at)| seconds + now.saturating_sub(at) / 1000)
    }

    /// The market's time of an item: new ones wait until Home was asked. `wait`:
    /// how many seconds that usually takes; none when Home does not wait.
    pub fn guess(&mut self, asset: &str, published_at: u64, wait: u64, now: u64) {
        let Some(day) = self.seconds(now).filter(|_| wait > 0) else {
            return;
        };
        let new = published_at > 0
            && published_at > day.saturating_sub(NEW_FOR)
            && published_at <= day + NEW_FOR;
        if new && !self.cleared.contains(asset) && !self.pending.contains_key(asset) {
            let ready_at = published_at + wait;
            let pending = Pending {
                ready_at,
                guessed: true,
                looks: 0,
                due: now,
            };
            self.pending.insert(asset.into(), pending);
        }
    }

    /// The items in view now. Nothing else is asked about.
    pub fn show(&mut self, assets: impl IntoIterator<Item = String>) {
        self.shown = assets.into_iter().collect();
    }

    pub fn hide(&mut self, hidden: bool, now: u64) {
        let back = self.hidden && !hidden;
        self.hidden = hidden;
        // The person may have changed their account in Wallet meanwhile, and
        // nothing says so here. One answer tells it for every other row.
        if back {
            let settled = |state: &&mut State| matches!(state, State::Settled(..));
            let shown = &self.shown;
            let mut states = self
                .states
                .iter_mut()
                .filter(|(key, _)| shown.contains(*key));
            if let Some(State::Settled(_, good_until)) =
                states.find_map(|(_, state)| Some(state).filter(|state| settled(state)))
            {
                *good_until = now;
            }
        }
    }

    fn is_valid(&self, listing: &Listing) -> bool {
        let account = self.accounts.get(&listing.name.chain);
        account.is_none_or(|(account, _)| *account == listing.account)
    }

    fn settled(&self, asset: &str) -> Option<&Listing> {
        match self.states.get(asset)? {
            State::Settled(listing, _) if self.is_valid(listing) => Some(listing),
            _ => None,
        }
    }

    /// The listing that the row's answer comes from.
    pub fn listing(&self, asset: &str) -> Option<&Listing> {
        self.settled(asset)
    }

    pub fn standing(&self, asset: &str) -> Standing {
        match self.states.get(asset) {
            Some(State::Settled(listing, _)) if self.is_valid(listing) => standing(listing),
            Some(State::Unavailable) => Standing::Unavailable,
            Some(State::Failed(..)) if !self.asking.contains_key(asset) => Standing::Failed,
            _ => Standing::Checking,
        }
    }

    /// Seconds of the day when an item is final; none when it is.
    pub fn pending(&self, asset: &str) -> Option<u64> {
        self.pending.get(asset).map(|pending| pending.ready_at)
    }

    /// "ready in about 7 min", never shorter than it is.
    pub fn pending_says(&self, asset: &str, now: u64) -> Option<String> {
        let ready_at = self.pending(asset)?;
        let left = ready_at.saturating_sub(self.seconds(now).unwrap_or(ready_at));
        Some(match left {
            0 => "Confirming on Base · ready any moment now".into(),
            left => format!(
                "Confirming on Base · ready in about {} min",
                left.div_ceil(60)
            ),
        })
    }

    fn due(&self, asset: &str) -> Option<u64> {
        if self.asking.contains_key(asset) {
            return None;
        }
        if let Some(pending) = self.pending.get(asset) {
            return Some(pending.due);
        }
        match self.states.get(asset) {
            None => Some(0),
            Some(State::Settled(listing, _)) if !self.is_valid(listing) => Some(0),
            Some(State::Settled(_, good_until)) => Some(*good_until),
            Some(State::Failed(_, due)) => *due,
            Some(State::Unavailable) => None,
        }
    }

    /// The items to ask about now. They count as asked from here on.
    pub fn take(&mut self, now: u64) -> Vec<String> {
        if self.hidden {
            return Vec::new();
        }
        let free = AT_ONCE.saturating_sub(self.asking.len());
        let due = |asset: &&String| self.due(asset).is_some_and(|due| due <= now);
        let taken: Vec<_> = self.shown.iter().filter(due).take(free).cloned().collect();
        self.asking
            .extend(taken.iter().map(|asset| (asset.clone(), now)));
        taken
    }

    /// When there is something to ask next.
    pub fn next(&self) -> Option<u64> {
        if self.hidden || self.asking.len() >= AT_ONCE {
            return None;
        }
        self.shown.iter().filter_map(|asset| self.due(asset)).min()
    }

    /// An answer that this watch asked for.
    pub fn answered(&mut self, asset: &str, said: Said, now: u64) {
        let asked = self.asking.remove(asset).unwrap_or(now);
        match said {
            Said::Listing(listing) => self.note(asset, *listing, asked, now),
            Said::Pending(ready_at) => self.mark_pending(asset, ready_at, now),
            Said::Never => {
                self.clear(asset);
                self.states.insert(asset.into(), State::Unavailable);
            }
            Said::Failed if self.pending.contains_key(asset) => self.look_again(asset, None, now),
            Said::Failed => {
                let before = match self.states.get(asset) {
                    Some(State::Failed(count, _)) => *count,
                    _ => 0,
                };
                let state = match AGAIN.get(before) {
                    Some(wait) => State::Failed(before + 1, Some(now + wait)),
                    None => State::Unavailable,
                };
                self.states.insert(asset.into(), state);
            }
        }
    }

    fn clear(&mut self, asset: &str) {
        self.pending.remove(asset);
        self.cleared.insert(asset.into());
    }

    /// Home said that this item is not final yet.
    pub fn mark_pending(&mut self, asset: &str, ready_at: u64, now: u64) {
        self.cleared.remove(asset);
        self.states.remove(asset);
        self.look_again(asset, Some(ready_at), now);
    }

    fn look_again(&mut self, asset: &str, ready_at: Option<u64>, now: u64) {
        let before = self.pending.get(asset).cloned();
        let looks = before.as_ref().map_or(0, |pending| pending.looks) + 1;
        if looks > MOST_LOOKS {
            // The controls come back, and a press asks Home again.
            self.clear(asset);
            self.states.insert(asset.into(), State::Failed(0, None));
            return;
        }
        // The market's guess counts from the item itself, Home's from the
        // moment it looked: the earlier one is nearer to the truth.
        let guess = before.as_ref().map(|pending| pending.ready_at);
        let Some(ready_at) = ready_at.into_iter().chain(guess).min() else {
            return;
        };
        let wait = match before {
            Some(pending) if !pending.guessed => NEXT_LOOK,
            _ => {
                let left = ready_at.saturating_sub(self.seconds(now).unwrap_or(ready_at));
                (left * 1000).max(FIRST_LOOK)
            }
        };
        let pending = Pending {
            ready_at,
            guessed: false,
            looks,
            due: now + wait,
        };
        self.pending.insert(asset.into(), pending);
    }

    /// A listing that somebody else read, such as the sheet of the item: the
    /// row and the sheet never differ.
    pub fn note(&mut self, asset: &str, listing: Listing, asked: u64, now: u64) {
        self.clear(asset);
        let speaks = listing.account.is_some() || listing.access_unknown;
        let chain = listing.name.chain.clone();
        let newer = self.accounts.get(&chain).is_none_or(|(_, at)| asked >= *at);
        if speaks && newer {
            self.accounts
                .insert(chain, (listing.account.clone(), asked));
        }
        self.states.insert(
            asset.into(),
            State::Settled(Box::new(listing), now + SETTLED),
        );
    }

    /// Home cannot reach whoever keeps the keys: a purchase or a copy said so.
    pub fn keys_away(&mut self, asset: &str) {
        if let Some(State::Settled(listing, _)) = self.states.get_mut(asset) {
            listing.keys_away = true;
        }
    }

    pub fn opens(&self, asset: &str) -> Opens {
        self.listing(asset)
            .map_or(Opens::Unknown, |listing| listing.opens)
    }

    /// Ask again at once: one row, or all of them.
    pub fn forget(&mut self, asset: Option<&str>) {
        match asset {
            Some(asset) => {
                self.states.remove(asset);
            }
            None => self.states.clear(),
        }
    }

    /// Whether a text with minutes in it is in view.
    pub fn counts_down(&self) -> bool {
        !self.hidden
            && self
                .shown
                .iter()
                .any(|asset| self.pending.contains_key(asset))
    }
}

fn standing(listing: &Listing) -> Standing {
    match listing.access {
        _ if listing.keys_away => Standing::KeysAway,
        Access::Purchased | Access::Creator => Standing::Held,
        // Home names the account whenever it had one to ask about.
        _ if listing.access_unknown && listing.account.is_some() => Standing::Unknown,
        _ if listing.access_unknown => Standing::NoAccount,
        Access::Available => Standing::Available,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::tests::listing;

    const DAY: u64 = 1_800_000_000;

    fn of(number: u32, access: &str) -> Listing {
        Listing::read(&listing(number, access)).unwrap()
    }

    fn said(number: u32, access: &str) -> Said {
        Said::Listing(Box::new(of(number, access)))
    }

    fn watch(names: &[&str]) -> Watch {
        let mut watch = Watch::default();
        watch.set_day(DAY, 0);
        watch.show(names.iter().map(|name| name.to_string()));
        watch
    }

    #[test]
    fn only_rows_in_view_are_asked_about_and_only_a_few_at_once() {
        let names: Vec<_> = (0..9).map(|number| format!("item-{number}")).collect();
        let mut watch = watch(&names.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(watch.take(0).len(), AT_ONCE);
        assert!(watch.take(0).is_empty());
        assert_eq!(watch.next(), None);
        watch.answered("item-0", said(0, "available"), 5);
        assert_eq!(watch.standing("item-0"), Standing::Available);
        assert_eq!(watch.standing("item-8"), Standing::Checking);
        assert_eq!(watch.take(5), ["item-4"]);
        watch.show(["item-8".to_string()]);
        for name in ["item-1", "item-2", "item-3", "item-4"] {
            watch.answered(name, said(1, "purchased"), 6);
        }
        assert_eq!(watch.take(6), ["item-8"]);
    }

    #[test]
    fn an_answer_is_good_for_five_minutes_and_for_one_account() {
        let mut watch = watch(&["a", "b"]);
        watch.take(0);
        watch.answered("a", said(1, "available"), 10);
        watch.answered("b", said(2, "purchased"), 10);
        assert!(watch.take(10 + SETTLED - 1).is_empty());
        assert_eq!(watch.next(), Some(10 + SETTLED));
        assert_eq!(watch.take(10 + SETTLED), ["a", "b"]);
        // "a" now answers for another account, so what "b" said is void.
        let mut other = of(1, "available");
        other.account = Some("f".repeat(32));
        watch.answered("a", Said::Listing(Box::new(other)), 20 + SETTLED);
        assert_eq!(watch.standing("b"), Standing::Checking);
        assert_eq!(watch.standing("a"), Standing::Available);
    }

    #[test]
    fn a_question_that_fails_is_asked_three_more_times_and_then_rests() {
        let mut watch = watch(&["a"]);
        let mut now = 0;
        for wait in AGAIN {
            assert_eq!(watch.take(now), ["a"]);
            assert_eq!(watch.standing("a"), Standing::Checking);
            watch.answered("a", Said::Failed, now);
            assert_eq!(watch.standing("a"), Standing::Failed);
            assert!(watch.take(now + wait - 1).is_empty());
            now += wait;
        }
        assert_eq!(watch.take(now), ["a"]);
        watch.answered("a", Said::Failed, now);
        assert_eq!(watch.standing("a"), Standing::Unavailable);
        assert_eq!(watch.next(), None);
        watch.forget(Some("a"));
        assert_eq!(watch.take(now), ["a"]);
    }

    #[test]
    fn a_new_item_waits_until_it_is_final() {
        let mut watch = watch(&["a"]);
        // A Home that takes an item at once has nothing that waits.
        watch.guess("a", DAY - 60, 0, 0);
        assert!(watch.pending("a").is_none());
        watch.guess("a", DAY - 60, 20 * 60, 0);
        watch.guess("old", DAY - 2 * NEW_FOR, 20 * 60, 0);
        assert!(watch.pending("old").is_none());
        assert_eq!(
            watch.pending_says("a", 0).unwrap(),
            "Confirming on Base · ready in about 19 min"
        );
        assert_eq!(watch.take(0), ["a"]);
        watch.answered("a", Said::Pending(DAY + 1_200), 1_000);
        // The guess is earlier than Home's time, so it counts.
        assert_eq!(watch.next(), Some(1_000 + (19 * 60 - 1) * 1000));
        let at = watch.next().unwrap();
        assert_eq!(watch.take(at), ["a"]);
        watch.answered("a", Said::Failed, at);
        assert_eq!(watch.next(), Some(at + NEXT_LOOK));
        assert_eq!(
            watch.pending_says("a", at + 60_000).unwrap(),
            "Confirming on Base · ready any moment now"
        );
        assert_eq!(watch.take(at + NEXT_LOOK), ["a"]);
        watch.answered("a", said(1, "available"), at + NEXT_LOOK);
        assert_eq!(
            (watch.pending("a"), watch.standing("a")),
            (None, Standing::Available)
        );
        // The market still says it is new; the answer counts more.
        watch.guess("a", DAY - 60, 20 * 60, 0);
        assert_eq!(watch.pending("a"), None);
    }

    #[test]
    fn looking_ends_after_thirty_times() {
        let mut watch = watch(&["a"]);
        let mut now = 0;
        for _ in 0..=MOST_LOOKS {
            assert_eq!(watch.take(now), ["a"], "{now}");
            watch.answered("a", Said::Pending(DAY), now);
            now = watch.next().unwrap_or(now);
        }
        assert_eq!(watch.pending("a"), None);
        assert_eq!(watch.next(), None);
        assert!(watch.take(now).is_empty());
        assert_eq!(watch.standing("a"), Standing::Failed);
        watch.forget(Some("a"));
        assert_eq!(watch.take(now), ["a"]);
    }

    #[test]
    fn a_window_nobody_sees_asks_nothing() {
        let mut watch = watch(&["a"]);
        watch.hide(true, 0);
        assert!(watch.take(0).is_empty() && watch.next().is_none());
        watch.hide(false, 1);
        watch.take(1);
        watch.answered("a", said(1, "available"), 1);
        watch.hide(true, 2);
        watch.hide(false, 3 + SETTLED / 2);
        assert_eq!(watch.take(3 + SETTLED / 2), ["a"]);
    }

    #[test]
    fn each_answer_of_the_chain_has_its_standing() {
        let mut item = of(1, "available");
        assert_eq!(standing(&item), Standing::Available);
        item.access_unknown = true;
        assert_eq!(standing(&item), Standing::Unknown);
        item.account = None;
        assert_eq!(standing(&item), Standing::NoAccount);
        item.keys_away = true;
        assert_eq!(standing(&item), Standing::KeysAway);
        assert_eq!(standing(&of(1, "creator")), Standing::Held);
        for (code, expected) in [
            ("no_holder", Said::Never),
            ("unbound", Said::Never),
            ("asset_mismatch", Said::Never),
            ("legacy_listing", Said::Never),
            ("unavailable", Said::Failed),
            ("", Said::Failed),
        ] {
            assert_eq!(
                Said::read(&serde_json::json!({"code": code})),
                expected,
                "{code}"
            );
        }
        let pending = serde_json::json!({"code": "pending_finality", "ready_at": 7});
        assert_eq!(Said::read(&pending), Said::Pending(7));
    }
}
