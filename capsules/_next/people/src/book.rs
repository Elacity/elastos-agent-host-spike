//! A long list of Home, of which this app holds the parts that Home's page
//! asked for.

use std::collections::BTreeMap;

/// Home gives and takes at most this many rows at once.
pub const PART: usize = 200;
/// Home's page keeps 2,000 rows of a list. A press can come from any of them.
const KEPT: usize = 2_400;

pub struct Book<T> {
    /// Home's name for the whole list, and this app's number for it. A new
    /// number makes Home's page ask for its rows again.
    at: String,
    pub version: u64,
    /// What was looked for.
    pub find: String,
    /// Everybody, and those that were found.
    pub total: usize,
    pub found: usize,
    rows: BTreeMap<usize, T>,
}

impl<T> Default for Book<T> {
    fn default() -> Self {
        Self {
            at: String::new(),
            version: 0,
            find: String::new(),
            total: 0,
            found: 0,
            rows: BTreeMap::new(),
        }
    }
}

/// One answer of Home: a part of a list, and what is known of the whole.
pub struct Look<T> {
    pub at: String,
    pub total: usize,
    pub found: usize,
    pub first: usize,
    pub rows: Vec<T>,
}

impl<T> Book<T> {
    /// The list as it is now. The same list keeps its number and its rows.
    pub fn turn(&mut self, find: &str, look: Look<T>) {
        if !self.came() || look.at != self.at || find != self.find {
            self.version += 1;
            self.rows.clear();
        }
        self.at = look.at;
        self.find = find.into();
        self.total = look.total;
        self.found = look.found;
        self.keep(look.first, look.rows);
    }

    /// Whether Home ever gave this list. One that never came is not empty.
    pub fn came(&self) -> bool {
        self.version > 0
    }

    /// Another part of the same list. `false`: the list has moved on.
    pub fn add(&mut self, look: Look<T>) -> bool {
        let same = look.at == self.at;
        if same {
            self.keep(look.first, look.rows);
        }
        same
    }

    fn keep(&mut self, first: usize, rows: Vec<T>) {
        for (n, row) in rows.into_iter().enumerate() {
            self.rows.insert(first + n, row);
        }
        // The rows farthest from the ones that were asked for go first.
        while self.rows.len() > KEPT {
            let low = self.rows.first_key_value().map_or(0, |(at, _)| *at);
            let high = self.rows.last_key_value().map_or(0, |(at, _)| *at);
            let gone = match first.saturating_sub(low) > high.saturating_sub(first) {
                true => low,
                false => high,
            };
            self.rows.remove(&gone);
        }
    }

    /// The rows from `first` on that are here, up to the first one that is not.
    pub fn part(&self, first: usize, count: usize) -> impl Iterator<Item = &T> {
        let end = self.end(first, count);
        (first..end).map_while(|at| self.rows.get(&at))
    }

    /// Whether all of these are here.
    pub fn whole(&self, first: usize, count: usize) -> bool {
        self.part(first, count).count() == self.end(first, count).saturating_sub(first)
    }

    fn end(&self, first: usize, count: usize) -> usize {
        first.saturating_add(count.min(PART)).min(self.found)
    }

    /// A confirmed change also invalidates the rows already shown by Home.
    pub fn changed_rows(&mut self) -> impl Iterator<Item = &mut T> {
        self.version += 1;
        self.rows.values_mut()
    }

    pub fn rows(&self) -> impl Iterator<Item = &T> {
        self.rows.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(at: &str, found: usize, first: usize, count: usize) -> Look<usize> {
        Look {
            at: at.into(),
            total: found,
            found,
            first,
            rows: (first..(first + count).min(found)).collect(),
        }
    }

    #[test]
    fn a_list_gets_a_new_number_only_when_it_changed() {
        let mut book = Book::default();
        book.turn("", look("a", 500, 0, 200));
        assert_eq!((book.version, book.found), (1, 500));
        book.turn("", look("a", 500, 0, 200));
        assert_eq!(book.version, 1);
        assert!(book.add(look("a", 500, 200, 200)));
        assert!(book.whole(150, 100));
        assert!(!book.add(look("b", 501, 400, 100)));
        assert!(!book.whole(400, 100));
        book.turn("", look("b", 501, 0, 200));
        assert_eq!(book.version, 2);
        assert!(!book.whole(200, 1), "old rows are gone");
        book.turn("x", look("b", 501, 0, 200));
        assert_eq!(book.version, 3, "another search is another list");
    }

    #[test]
    fn a_part_ends_where_the_list_ends_and_at_the_first_row_that_is_not_here() {
        let mut book = Book::default();
        assert!(book.whole(0, 50), "nothing is all there is");
        book.turn("", look("a", 210, 0, 200));
        let part = |book: &Book<usize>, first, count| book.part(first, count).count();
        assert_eq!(part(&book, 190, 50), 10);
        assert!(!book.whole(190, 50));
        assert!(book.add(look("a", 210, 200, 200)));
        assert_eq!(part(&book, 190, 50), 20);
        assert!(book.whole(190, 50));
        assert_eq!(part(&book, 500, 50), 0);
        assert!(book.whole(500, 50));
        assert_eq!(part(&book, 0, 9_999), PART);
    }

    #[test]
    fn a_very_long_list_keeps_the_rows_near_the_view() {
        let mut book = Book::default();
        book.turn("", look("a", 200_000, 0, 200));
        for first in (200..100_000).step_by(200) {
            book.add(look("a", 200_000, first, 200));
            assert!(book.rows().count() <= KEPT);
            assert!(book.whole(first, PART), "{first}");
        }
        assert!(!book.whole(0, 1));
        assert!(book.whole(99_800 - 2_000, PART));
        // Back up again.
        book.add(look("a", 200_000, 0, 200));
        assert!(book.whole(0, PART));
        assert!(book.rows().count() <= KEPT);
    }
}
