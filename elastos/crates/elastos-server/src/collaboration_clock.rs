//! Whether the clock of this Home differs from the clocks of other Homes.
//!
//! A present Home signs an online sign with the time every 15 s. One Home can
//! be wrong by itself. When several are off in the same direction and none
//! agrees with the clock here, the clock here is the likely one, and the
//! person reads that instead of a reason that does not help.
//! This only chooses words: it admits and refuses nothing.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use elastos_common::collaboration_protocol::MAX_COLLABORATION_CLOCK_SKEW_SECS;

use crate::collaboration_presence::PRESENCE_TTL_SECS;

pub(crate) const CLOCK_SEEMS_WRONG_DETAIL: &str =
    "The clock of the computer that runs Home seems to be wrong. Set its date and time to automatic.";
/// How many other Homes have to be off before the person reads about it.
const HOMES: usize = 3;
/// How long one sign counts. Running time, so a corrected clock changes nothing.
const REMEMBERED: Duration = Duration::from_secs(120);
const MAX_HOMES: usize = 64;

struct Sign {
    seen: Instant,
    signed_at: u64,
    /// The first of its latest signs that all were behind the clock here.
    behind_since: Option<u64>,
    /// The clock of that Home against the one here, once its signs tell.
    side: Option<Ordering>,
}

#[derive(Default)]
pub(crate) struct OtherClocks {
    signs: Mutex<HashMap<String, Sign>>,
}

impl OtherClocks {
    /// Notes one online sign that `device` signed at `signed_at`. A sign that
    /// may only have come late counts when all signs of that Home have been
    /// behind for longer than one sign lives. Until then the side stays.
    pub(crate) fn note(&self, device: &str, signed_at: u64, now: u64, may_be_late: bool) {
        let seen = Instant::now();
        let mut signs = self.signs.lock().unwrap_or_else(PoisonError::into_inner);
        signs.retain(|_, sign| seen.saturating_duration_since(sign.seen) <= REMEMBERED);
        // A copy that took a longer way says nothing about the clocks.
        let last = signs.get(device);
        let first_copy = last.map_or(signs.len() < MAX_HOMES, |sign| sign.signed_at < signed_at);
        if !first_copy {
            return;
        }
        let side = if signed_at > now.saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS) {
            Ordering::Greater
        } else if signed_at.saturating_add(MAX_COLLABORATION_CLOCK_SKEW_SECS) < now {
            Ordering::Less
        } else {
            Ordering::Equal
        };
        let behind_since = (side == Ordering::Less)
            .then(|| last.and_then(|sign| sign.behind_since).unwrap_or(signed_at));
        let lasts = behind_since.is_some_and(|since| signed_at - since > PRESENCE_TTL_SECS);
        let side = if may_be_late && !lasts {
            last.and_then(|sign| sign.side)
        } else {
            Some(side)
        };
        signs.insert(
            device.to_string(),
            Sign {
                seen,
                signed_at,
                behind_since,
                side,
            },
        );
    }

    pub(crate) fn this_clock_seems_wrong(&self) -> bool {
        let now = Instant::now();
        let signs = self.signs.lock().unwrap_or_else(PoisonError::into_inner);
        let sides = || {
            signs
                .values()
                .filter(|sign| now.saturating_duration_since(sign.seen) <= REMEMBERED)
                .filter_map(|sign| sign.side)
        };
        sides().count() >= HOMES
            && [Ordering::Greater, Ordering::Less]
                .iter()
                .any(|side| sides().all(|other| other == *side))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn seems_wrong(signs: &[(&str, u64)]) -> bool {
        let clocks = OtherClocks::default();
        for (device, signed_at) in signs {
            clocks.note(device, *signed_at, NOW, false);
        }
        clocks.this_clock_seems_wrong()
    }

    #[test]
    fn three_homes_on_one_side_name_the_clock_here() {
        assert!(!seems_wrong(&[]));
        for off in [NOW + 31, NOW - 31, NOW + 7_200, NOW - 7_200] {
            assert!(seems_wrong(&[("a", off), ("b", off), ("c", off)]));
            assert!(
                !seems_wrong(&[("a", off), ("b", off)]),
                "two are not enough"
            );
            assert!(
                !seems_wrong(&[("a", off), ("a", off + 15), ("a", off + 30)]),
                "one Home counts once"
            );
            assert!(
                !seems_wrong(&[("a", off), ("b", off), ("c", off), ("d", NOW - 2)]),
                "a Home that agrees speaks for the clock here"
            );
        }
        // Homes that differ among themselves say nothing about the clock here.
        assert!(!seems_wrong(&[
            ("a", NOW + 60),
            ("b", NOW + 60),
            ("c", NOW - 60)
        ]));
        // The usual few seconds are no difference.
        assert!(!seems_wrong(&[
            ("a", NOW + 30),
            ("b", NOW - 30),
            ("c", NOW - 30)
        ]));
    }

    #[test]
    fn a_late_copy_of_a_sign_changes_nothing_and_a_corrected_clock_does() {
        let clocks = OtherClocks::default();
        for device in ["a", "b", "c"] {
            clocks.note(device, NOW, NOW, false);
            clocks.note(device, NOW, NOW + 40, true);
        }
        assert!(!clocks.this_clock_seems_wrong());
        for device in ["a", "b", "c"] {
            clocks.note(device, NOW + 15, NOW + 135, false);
        }
        assert!(clocks.this_clock_seems_wrong());
        clocks.note("b", NOW + 30, NOW + 30, false);
        assert!(!clocks.this_clock_seems_wrong());
    }

    /// Signs 40 seconds old say nothing while they may only have come late. One
    /// Home whose sign comes in time starts again, and speaks for the clock here
    /// until its own signs stay behind too.
    #[test]
    fn signs_that_may_be_late_count_once_they_stay_behind_longer_than_one_lives() {
        let clocks = OtherClocks::default();
        let hear = |device: &str, tick: u64, age: u64| {
            let signed_at = NOW + tick * 15;
            clocks.note(device, signed_at, signed_at + age, age > 30);
        };
        for tick in 0..=6 {
            hear("a", tick, 40);
            hear("b", tick, 31);
            hear("c", tick, 44);
            hear("d", tick, if tick == 2 { 30 } else { 40 });
            // The first three count from tick 4, and d began again at 3.
            assert!(!clocks.this_clock_seems_wrong(), "{tick}");
        }
        hear("d", 7, 40);
        assert!(clocks.this_clock_seems_wrong());
        hear("a", 7, 2);
        assert!(!clocks.this_clock_seems_wrong());
    }
}
