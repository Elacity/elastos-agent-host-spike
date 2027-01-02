//! The long lists. Home keeps the rows it shows and asks for more of them;
//! Wallet sends a row again only when it reads differently.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

use elastos_frame_rules::v3::{Row, RowsPart, MAX_KEPT_ROWS, MAX_PART_BYTES, MAX_PART_ROWS};

use crate::data::Method;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum List {
    Addresses,
    Waiting,
    Activity,
    SendFrom,
    /// The addresses that cannot pay from Home, each with its reason.
    CannotSend,
    Signers(Method),
}

impl List {
    pub fn id(self) -> &'static str {
        match self {
            Self::Addresses => "addresses",
            Self::Waiting => "waiting",
            Self::Activity => "activity.rows",
            Self::SendFrom => "send.from",
            Self::CannotSend => "send.cannot",
            Self::Signers(Method::BuiltIn) => "signers.built-in",
            Self::Signers(Method::MetaMask) => "signers.metamask",
            Self::Signers(Method::UniSat) => "signers.unisat",
            Self::Signers(Method::WalletConnect) => "signers.walletconnect",
            Self::Signers(Method::Other) => "signers.other",
        }
    }

    pub fn named(id: &str) -> Option<Self> {
        [
            Self::Addresses,
            Self::Waiting,
            Self::Activity,
            Self::SendFrom,
            Self::CannotSend,
        ]
        .into_iter()
        .chain(Method::ALL.map(Self::Signers))
        .find(|list| list.id() == id)
    }
}

#[derive(Default)]
struct Kept {
    version: u64,
    keys: u64,
    /// The rows Home has, as they were sent. `None` goes out next.
    held: BTreeMap<u32, Option<Row>>,
}

#[derive(Default)]
pub struct Lists(BTreeMap<List, Kept>);

impl Lists {
    /// A new version when the rows or their order changed.
    pub fn keep<'a>(&mut self, list: List, keys: impl Iterator<Item = &'a str>) {
        let mut hasher = DefaultHasher::new();
        keys.for_each(|key| key.hash(&mut hasher));
        let keys = hasher.finish();
        if self.0.get(&list).is_none_or(|kept| kept.keys != keys) {
            self.renew(list);
            self.0.entry(list).or_default().keys = keys;
        }
    }

    pub fn renew(&mut self, list: List) {
        let kept = self.0.entry(list).or_default();
        kept.version += 1;
        kept.held.clear();
    }

    pub fn version(&self, list: List) -> u64 {
        self.0.get(&list).map_or(0, |kept| kept.version)
    }

    pub fn is_now(&self, list: List, version: u64) -> bool {
        self.version(list) == version
    }

    pub fn wanted(&mut self, list: List, places: Range<u32>) {
        let held = &mut self.0.entry(list).or_default().held;
        held.extend(places.clone().map(|place| (place, None)));
        // Home lets go of the rows farthest from the view as well.
        while held.len() > MAX_KEPT_ROWS {
            let (Some(first), Some(last)) = (
                held.keys().next().copied(),
                held.keys().next_back().copied(),
            ) else {
                return;
            };
            let above = places.start.saturating_sub(first);
            let below = last.saturating_sub(places.end);
            held.remove(if above > below { &first } else { &last });
        }
    }

    /// The rows that Home has to show anew. `rows` gives them for the places.
    pub fn changed(&mut self, rows: impl Fn(List, &[u32]) -> Vec<Option<Row>>) -> Vec<RowsPart> {
        let mut parts = Vec::new();
        for (list, kept) in &mut self.0 {
            let places: Vec<u32> = kept.held.keys().copied().collect();
            if places.is_empty() {
                continue;
            }
            let mut part: Option<(RowsPart, usize)> = None;
            for (place, row) in places.iter().zip(rows(*list, &places)) {
                let Some(row) = row else { continue };
                let held = kept.held.entry(*place).or_default();
                if held.as_ref() == Some(&row) {
                    continue;
                }
                *held = Some(row.clone());
                let weight = weight(&row);
                let fits = part.as_ref().is_some_and(|(part, all)| {
                    part.first + part.rows.len() as u32 == *place
                        && part.rows.len() < MAX_PART_ROWS
                        && all + weight <= MAX_PART_BYTES / 2
                });
                if !fits {
                    parts.extend(part.take().map(|(part, _)| part));
                }
                let (part, all) = part.get_or_insert_with(|| {
                    let id = list.id().to_string();
                    (
                        RowsPart {
                            id,
                            version: kept.version,
                            first: *place,
                            rows: Vec::new(),
                        },
                        0,
                    )
                });
                part.rows.push(row);
                *all += weight;
            }
            parts.extend(part.map(|(part, _)| part));
        }
        parts
    }
}

/// About what a row weighs on its way to Home.
fn weight(row: &Row) -> usize {
    let words: usize = row.cells.iter().flatten().map(|span| span.text.len()).sum();
    let badges: usize = row.badges.iter().map(|badge| badge.label.len()).sum();
    256 + row.key.len() + words + badges
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::plain;

    fn row(place: u32, text: &str) -> Option<Row> {
        let cells = vec![vec![plain(format!("{text} {place}"))]];
        Some(Row {
            key: format!("k{place}"),
            cells,
            ..Row::default()
        })
    }

    #[test]
    fn a_row_goes_out_again_only_when_it_differs() {
        let mut lists = Lists::default();
        lists.keep(List::Addresses, ["a", "b", "c"].into_iter());
        assert_eq!(lists.version(List::Addresses), 1);
        lists.wanted(List::Addresses, 0..3);
        let show = |text: &'static str| {
            move |_, places: &[u32]| {
                places
                    .iter()
                    .map(|place| row(*place, if *place == 1 { text } else { "x" }))
                    .collect()
            }
        };
        let parts = lists.changed(show("one"));
        assert_eq!(
            (parts.len(), parts[0].first, parts[0].rows.len()),
            (1, 0, 3)
        );
        assert!(lists.changed(show("one")).is_empty());
        let parts = lists.changed(show("two"));
        assert_eq!(
            (parts.len(), parts[0].first, parts[0].rows.len()),
            (1, 1, 1)
        );
        // The same rows: the same version. Other rows: a new one, and an empty hand.
        lists.keep(List::Addresses, ["a", "b", "c"].into_iter());
        assert_eq!(lists.version(List::Addresses), 1);
        lists.keep(List::Addresses, ["b", "a", "c"].into_iter());
        assert_eq!(lists.version(List::Addresses), 2);
        assert!(lists.changed(show("three")).is_empty());
        // Rows that Home asks for once more go out once more.
        lists.wanted(List::Addresses, 0..1);
        assert_eq!(lists.changed(show("two")).len(), 1);
        lists.wanted(List::Addresses, 0..1);
        assert_eq!(lists.changed(show("two")).len(), 1);
    }

    #[test]
    fn long_lists_go_in_parts_and_do_not_grow() {
        let mut lists = Lists::default();
        lists.keep(List::Activity, std::iter::once("all"));
        for start in (0..10_000).step_by(500) {
            lists.wanted(List::Activity, start..start + 500);
        }
        assert_eq!(lists.0[&List::Activity].held.len(), MAX_KEPT_ROWS);
        assert_eq!(
            lists.0[&List::Activity].held.keys().next_back(),
            Some(&9_999)
        );
        let parts = lists.changed(|_, places| places.iter().map(|at| row(*at, "x")).collect());
        assert_eq!(
            parts.iter().map(|part| part.rows.len()).sum::<usize>(),
            MAX_KEPT_ROWS
        );
        assert!(parts.iter().all(|part| part.rows.len() <= MAX_PART_ROWS));
        for list in [
            List::Addresses,
            List::Activity,
            List::Signers(Method::UniSat),
        ] {
            assert_eq!(List::named(list.id()), Some(list));
        }
        assert_eq!(List::named("something"), None);
    }
}
