//! A long list that Home keeps and this app reads in blocks.
//!
//! The screen asks for rows by their place. The app has the blocks that were
//! asked for and reads a block again when Home gives it another mark. When a
//! row stands in another place than before, the list gets a new version, and
//! the screen asks again.

use std::collections::{BTreeMap, BTreeSet};

use crate::facts::{Keyed, Parts};

/// Blocks that one question brings at most.
const AT_ONCE: u32 = 8;
/// Blocks of names or messages kept here. The rest is read again.
const KEPT: usize = 48;

#[derive(Debug)]
pub struct List<R> {
    /// Another one means that the screen forgets the rows it has.
    pub version: u64,
    pub total: u32,
    in_block: u32,
    marks: Vec<String>,
    blocks: BTreeMap<u32, (String, Vec<R>)>,
    asked: BTreeSet<u32>,
    /// Blocks that the screen has rows of.
    told: BTreeSet<u32>,
    /// Whether Home has said what is in the list.
    pub known: bool,
    /// Some of it did not come when the screen asked for it.
    pub lacks: bool,
}

/// What to do for the screen.
#[derive(Debug, PartialEq, Eq)]
pub enum Do {
    /// Ask Home for this block and so many after it.
    Read { block: u32, more: u32 },
    /// Give the screen the rows of this block.
    Tell(u32),
}

/// What a block that came means for the screen.
#[derive(Debug, PartialEq, Eq)]
pub enum Came {
    /// The same rows as before.
    Same,
    /// Rows changed in their places.
    Changed,
    /// Rows moved. The list has a new version.
    Moved,
}

impl<R: Keyed + Clone + PartialEq> List<R> {
    pub fn new(version: u64) -> Self {
        Self {
            version,
            total: 0,
            in_block: 1,
            marks: Vec::new(),
            blocks: BTreeMap::new(),
            asked: BTreeSet::new(),
            told: BTreeSet::new(),
            known: false,
            lacks: false,
        }
    }

    /// Home's list is another one now. Says what the screen needs again.
    pub fn news(&mut self, parts: Parts, version: impl FnOnce() -> u64) -> Vec<Do> {
        let known = std::mem::replace(&mut self.known, true);
        if known && self.total == parts.total && self.marks == parts.blocks {
            return Vec::new();
        }
        let in_block = parts.in_block.max(1);
        if parts.total < self.total || (known && in_block != self.in_block) {
            self.forget(version());
        }
        self.total = parts.total;
        self.in_block = in_block;
        self.marks = parts.blocks;
        let changed = |block: &u32| {
            let have = self.blocks.get(block).map(|(mark, _)| mark);
            have.is_none() || have != self.marks.get(*block as usize)
        };
        let again: Vec<u32> = self.told.iter().copied().filter(changed).collect();
        self.read(again)
    }

    /// Forgets which rows the screen has, for instance when they moved.
    fn forget(&mut self, version: u64) {
        self.version = version;
        self.told.clear();
    }

    /// The same rows, and the screen shows the one that it is told to again.
    pub fn renew(&mut self, version: u64) {
        self.forget(version);
    }

    /// These rows and the others of their blocks.
    pub fn in_blocks(&self, first: u32, count: u32) -> std::ops::Range<u32> {
        let end = first.saturating_add(count).div_ceil(self.in_block);
        first / self.in_block * self.in_block..end.saturating_mul(self.in_block)
    }

    /// Joins blocks that stand together into one question.
    fn read(&mut self, blocks: Vec<u32>) -> Vec<Do> {
        let mut found: Vec<Do> = Vec::new();
        for block in blocks {
            if !self.asked.insert(block) {
                continue;
            }
            if let Some(Do::Read { block: first, more }) = found.last_mut() {
                if *first + *more + 1 == block && *more + 1 < AT_ONCE {
                    *more += 1;
                    continue;
                }
            }
            found.push(Do::Read { block, more: 0 });
        }
        found
    }

    /// The screen wants these rows.
    pub fn want(&mut self, first: u32, count: u32) -> Vec<Do> {
        if count == 0 || first >= self.total {
            return Vec::new();
        }
        let last = first.saturating_add(count - 1).min(self.total - 1);
        let mut found = Vec::new();
        let mut missing = Vec::new();
        for block in first / self.in_block..=last / self.in_block {
            self.told.insert(block);
            let mark = self.marks.get(block as usize);
            match self.blocks.get(&block) {
                Some((have, _)) if Some(have) == mark => found.push(Do::Tell(block)),
                _ => missing.push(block),
            }
        }
        found.extend(self.read(missing));
        found
    }

    /// Home's answer to [`Do::Read`]: one block of it.
    pub fn came(
        &mut self,
        block: u32,
        mark: String,
        rows: Vec<R>,
        version: impl FnOnce() -> u64,
    ) -> Came {
        self.asked.remove(&block);
        self.lacks = false;
        let old = self.blocks.insert(block, (mark.clone(), rows.clone()));
        if let Some(known) = self.marks.get_mut(block as usize) {
            *known = mark;
        }
        while self.blocks.len() > KEPT {
            // The farthest from the one that just came goes first.
            let farthest = self.blocks.keys().copied();
            let Some(gone) = farthest.max_by_key(|have| have.abs_diff(block)) else {
                break;
            };
            self.blocks.remove(&gone);
        }
        let Some((_, old)) = old else {
            return Came::Changed;
        };
        if old == rows {
            return Came::Same;
        }
        let moved = old
            .iter()
            .zip(&rows)
            .any(|(old, new)| old.key() != new.key());
        if moved || rows.len() < old.len() {
            // Other blocks can still have the old positions. Keep the new one.
            self.blocks.retain(|at, _| *at == block);
            self.forget(version());
            return Came::Moved;
        }
        Came::Changed
    }

    /// Home did not answer for these blocks. They can be asked for again.
    pub fn failed(&mut self, block: u32, more: u32) {
        self.asked
            .retain(|asked| !(block..=block + more).contains(asked));
        self.lacks = true;
    }

    /// The rows of a block, and the place of its first one.
    pub fn block(&self, block: u32) -> Option<(u32, &[R])> {
        let (_, rows) = self.blocks.get(&block)?;
        Some((block * self.in_block, rows))
    }

    pub fn told(&self) -> impl Iterator<Item = u32> + '_ {
        self.told.iter().copied()
    }

    /// All rows that this app has now.
    pub fn rows(&self) -> impl Iterator<Item = &R> {
        self.blocks.values().flat_map(|(_, rows)| rows)
    }

    pub fn find(&self, key: &str) -> Option<&R> {
        self.rows().find(|row| row.key() == key)
    }

    /// The block that has this row, when the screen has it too.
    pub fn told_block_of(&self, key: &str) -> Option<u32> {
        let holds = |block: &u32| {
            let rows = self.blocks.get(block).map(|(_, rows)| rows);
            rows.is_some_and(|rows| rows.iter().any(|row| row.key() == key))
        };
        self.told.iter().copied().find(holds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq)]
    struct Row(String, u32);

    impl Keyed for Row {
        fn key(&self) -> &str {
            &self.0
        }
    }

    fn parts(total: u32, marks: &[&str]) -> Parts {
        Parts {
            total,
            in_block: 10,
            blocks: marks.iter().map(|mark| mark.to_string()).collect(),
        }
    }

    fn rows(from: u32, count: u32) -> Vec<Row> {
        (from..from + count)
            .map(|at| Row(format!("r{at}"), 0))
            .collect()
    }

    fn never() -> u64 {
        panic!("the list keeps its version")
    }

    /// 25 rows in three blocks, all with the screen.
    fn full() -> List<Row> {
        let mut list = List::new(1);
        assert!(list.news(parts(25, &["a", "b", "c"]), never).is_empty());
        assert_eq!(list.want(0, 25), [Do::Read { block: 0, more: 2 }]);
        assert!(list.want(5, 5).is_empty(), "asked once");
        for (block, mark, count) in [(0, "a", 10), (1, "b", 10), (2, "c", 5)] {
            let came = list.came(block, mark.into(), rows(block * 10, count), never);
            assert_eq!(came, Came::Changed);
        }
        list
    }

    #[test]
    fn rows_come_when_the_screen_asks_and_once() {
        let mut list = full();
        assert_eq!(list.want(8, 4), [Do::Tell(0), Do::Tell(1)]);
        assert_eq!(list.block(2).unwrap().0, 20);
        assert!(list.want(25, 5).is_empty(), "beyond the end");
        assert_eq!(list.want(24, u32::MAX), [Do::Tell(2)]);
    }

    #[test]
    fn a_row_more_reads_the_last_block_alone_and_keeps_the_version() {
        let mut list = full();
        let again = list.news(parts(26, &["a", "b", "c2"]), never);
        assert_eq!(again, [Do::Read { block: 2, more: 0 }]);
        assert_eq!(list.came(2, "c2".into(), rows(20, 6), never), Came::Changed);
        assert_eq!((list.version, list.total), (1, 26));
        assert!(list.news(parts(26, &["a", "b", "c2"]), never).is_empty());
    }

    #[test]
    fn rows_that_moved_make_a_new_version() {
        let mut list = full();
        list.news(parts(25, &["x", "y", "z"]), never);
        assert_eq!(list.came(0, "x".into(), rows(1, 10), || 7), Came::Moved);
        assert_eq!(list.version, 7);
        assert_eq!(list.told().count(), 0);
        // Fewer rows than before: the places are other ones for sure.
        let mut list = full();
        assert!(list.news(parts(12, &["a", "b"]), || 9).is_empty());
        assert_eq!((list.version, list.total), (9, 12));
    }

    #[test]
    fn a_shift_in_a_full_list_resets_the_screen_only_once() {
        let mut list = full();
        list.renew(2);
        list.news(parts(25, &["x", "y", "z"]), never);
        list.want(20, 5);
        assert_eq!(list.came(2, "z".into(), rows(21, 5), || 3), Came::Moved);
        assert_eq!(list.want(20, 5), [Do::Tell(2)]);
        assert_eq!(list.want(10, 10), [Do::Read { block: 1, more: 0 }]);
        assert_eq!(list.came(1, "y".into(), rows(11, 10), never), Came::Changed);
        assert_eq!(list.version, 3);
    }

    #[test]
    fn a_block_that_home_did_not_bring_can_be_asked_for_again() {
        let mut list: List<Row> = List::new(1);
        list.news(parts(30, &["a", "b", "c"]), never);
        assert_eq!(list.want(0, 30), [Do::Read { block: 0, more: 2 }]);
        list.failed(0, 2);
        assert_eq!(list.want(0, 30), [Do::Read { block: 0, more: 2 }]);
    }

    #[test]
    fn a_very_long_list_keeps_a_bounded_part() {
        let marks: Vec<String> = (0..2_000).map(|block| format!("m{block}")).collect();
        let long = Parts {
            total: 20_000,
            in_block: 10,
            blocks: marks.clone(),
        };
        let mut list: List<Row> = List::new(1);
        list.news(long, never);
        for block in 0..2_000 {
            list.want(block * 10, 10);
            let mark = marks[block as usize].clone();
            list.came(block, mark, rows(block * 10, 10), never);
        }
        assert_eq!(list.blocks.len(), KEPT);
        assert!(list.find("r19999").is_some());
        assert_eq!(list.want(0, 10), [Do::Read { block: 0, more: 0 }]);
        assert_eq!(list.want(100, 800).len(), 10, "at most eight in one answer");
    }
}
