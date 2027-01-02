//! What is inside an archive, as folders and files.

use std::collections::{BTreeSet, HashMap};

use crate::words::one_line;

/// Home shows 16 levels. What lies deeper stands in the last of them, with the
/// rest of its place as its name.
const MOST_PARTS: usize = 16;
/// An archive with at most this many rows opens with every folder unfolded.
const ALL_OPEN: usize = 200;

/// One item, as Home lists it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    /// Its place in the archive, written for a person.
    pub shown: String,
    pub folder: bool,
    /// Its place or its kind is not safe. Home never copies it.
    pub blocked: bool,
    pub size: Option<u64>,
    /// In seconds since 1970.
    pub modified: Option<u64>,
}

#[derive(Debug, Default)]
pub struct Node {
    /// The last part of its place.
    pub name: String,
    /// Its number in Home's list. A folder that only the items in it name has
    /// none.
    pub entry: Option<u32>,
    pub folder: bool,
    pub open: bool,
    /// The files below that can be copied.
    pub files: u64,
    children: Vec<u32>,
}

/// A row that a person can see, and how deep it stands.
pub type Shown = (u32, u8);

#[derive(Debug, Default)]
pub struct Tree {
    pub entries: Vec<Entry>,
    /// The first one is the archive itself.
    pub nodes: Vec<Node>,
}

impl Tree {
    pub fn of(entries: Vec<Entry>) -> Self {
        let mut nodes = vec![Node {
            folder: true,
            open: true,
            ..Node::default()
        }];
        let mut folders: HashMap<(u32, String), u32> = HashMap::new();
        for (number, entry) in (0u32..).zip(&entries) {
            // A blocked one may name a place outside the archive, so it stands
            // by itself with all of its name.
            let most = if entry.blocked { 1 } else { MOST_PARTS };
            let mut parts = entry.shown.splitn(most, '/').peekable();
            let mut at = 0;
            while let Some(part) = parts.next() {
                let last = parts.peek().is_none();
                let folder = !last || (entry.folder && !entry.blocked);
                let known = folder.then(|| (at, part.to_string()));
                let found = known.as_ref().and_then(|key| folders.get(key)).copied();
                at = found.unwrap_or_else(|| {
                    let new = nodes.len() as u32;
                    nodes[at as usize].children.push(new);
                    nodes.push(Node {
                        name: one_line(part),
                        folder,
                        ..Node::default()
                    });
                    if let Some(key) = known {
                        folders.insert(key, new);
                    }
                    new
                });
                if last {
                    nodes[at as usize].entry.get_or_insert(number);
                }
            }
        }
        let mut tree = Self { entries, nodes };
        tree.count();
        tree.sort();
        tree.unfold_the_first();
        tree
    }

    /// A folder stands behind the one it is in, so the last ones come first.
    fn count(&mut self) {
        for at in (0..self.nodes.len()).rev() {
            let node = &self.nodes[at];
            let own = node.entry.map(|number| &self.entries[number as usize]);
            let copied = own.is_some_and(|entry| !entry.blocked && !node.folder);
            let below = node.children.iter();
            let files = below.map(|child| self.nodes[*child as usize].files);
            self.nodes[at].files = files.sum::<u64>() + u64::from(copied);
        }
    }

    /// Folders first, then names, whatever order the archive has them in.
    fn sort(&mut self) {
        for at in 0..self.nodes.len() {
            let mut children = std::mem::take(&mut self.nodes[at].children);
            children.sort_by_cached_key(|child| {
                let node = &self.nodes[*child as usize];
                (!node.folder, node.name.to_lowercase(), *child)
            });
            self.nodes[at].children = children;
        }
    }

    fn unfold_the_first(&mut self) {
        if self.nodes.len() <= ALL_OPEN {
            self.nodes
                .iter_mut()
                .for_each(|node| node.open = node.folder);
        } else if let [only] = self.nodes[0].children[..] {
            let node = &mut self.nodes[only as usize];
            node.open = node.folder;
        }
    }

    pub fn node(&self, at: u32) -> Option<&Node> {
        self.nodes.get(at as usize).filter(|_| at > 0)
    }

    pub fn entry(&self, at: u32) -> Option<&Entry> {
        let number = self.node(at)?.entry?;
        self.entries.get(number as usize)
    }

    pub fn is_blocked(&self, at: u32) -> bool {
        self.entry(at).is_some_and(|entry| entry.blocked)
    }

    /// Everything below, each folder before what is in it. `into` says which
    /// folders are looked into.
    fn below(&self, top: u32, into: impl Fn(&Node) -> bool) -> Vec<Shown> {
        let mut found = Vec::new();
        let mut waiting = vec![(top, 0)];
        while let Some((at, level)) = waiting.pop() {
            let node = &self.nodes[at as usize];
            if at != top {
                found.push((at, level - 1));
            }
            if at == top || into(node) {
                let children = node.children.iter().rev();
                waiting.extend(children.map(|child| (*child, level + 1)));
            }
        }
        found
    }

    /// The rows with the folders as they are unfolded now.
    pub fn rows(&self) -> Vec<Shown> {
        self.below(0, |node| node.open)
    }

    /// The items with these words in their place, in the order of the tree.
    pub fn found(&self, words: &str) -> Vec<Shown> {
        let words = words.to_lowercase();
        let mut rows = self.below(0, |_| true);
        rows.retain_mut(|(at, level)| {
            *level = 0;
            let entry = self.entry(*at);
            entry.is_some_and(|entry| entry.shown.to_lowercase().contains(&words))
        });
        rows
    }

    /// What stands at the top of the archive.
    pub fn tops(&self) -> &[u32] {
        self.nodes.first().map_or(&[], |node| &node.children)
    }

    /// The numbers of these items and of everything in them, without what is
    /// blocked.
    pub fn numbers(&self, nodes: impl IntoIterator<Item = u32>) -> BTreeSet<u32> {
        let mut found = BTreeSet::new();
        for top in nodes {
            let below = self.below(top, |_| true).into_iter().map(|(at, _)| at);
            let numbers = below.chain([top]).filter(|at| !self.is_blocked(*at));
            found.extend(numbers.filter_map(|at| self.node(at)?.entry));
        }
        found
    }

    /// How many files that are, or folders when there is no file in them.
    pub fn said(&self, numbers: &BTreeSet<u32>) -> String {
        let folder = |number: &&u32| self.entries[**number as usize].folder;
        let folders = numbers.iter().filter(folder).count();
        match numbers.len() - folders {
            0 => crate::words::count(folders as u64, "folder", "folders"),
            files => crate::words::count(files as u64, "file", "files"),
        }
    }
}

/// `1 2 3 7` as `1-3 7-7`.
pub fn ranges(numbers: &BTreeSet<u32>) -> Vec<(u32, u32)> {
    let mut found: Vec<(u32, u32)> = Vec::new();
    for number in numbers {
        match found.last_mut() {
            Some((_, last)) if *last + 1 == *number => *last = *number,
            _ => found.push((*number, *number)),
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(shown: &str) -> Entry {
        Entry {
            shown: shown.trim_end_matches('/').into(),
            folder: shown.ends_with('/'),
            blocked: shown.starts_with(".."),
            ..Entry::default()
        }
    }

    fn tree(shown: &[&str]) -> Tree {
        Tree::of(shown.iter().map(|shown| entry(shown)).collect())
    }

    fn names(tree: &Tree, rows: Vec<Shown>) -> Vec<String> {
        let name = |(at, level): (u32, u8)| {
            let node = tree.node(at).unwrap();
            format!("{level}{}{}", node.name, if node.folder { "/" } else { "" })
        };
        rows.into_iter().map(name).collect()
    }

    fn at(tree: &Tree, name: &str) -> u32 {
        let found = tree.nodes.iter().position(|node| node.name == name);
        found.unwrap_or_else(|| panic!("no {name}")) as u32
    }

    #[test]
    fn folders_come_first_and_then_names_whatever_order_the_archive_has() {
        let tree = tree(&[
            "b.txt",
            "Trip/two.txt",
            "a.txt",
            "../c.txt",
            "trip/x",
            "Trip/One.txt",
        ]);
        assert_eq!(
            names(&tree, tree.rows()),
            [
                "0Trip/",
                "1One.txt",
                "1two.txt",
                "0trip/",
                "1x",
                "0../c.txt",
                "0a.txt",
                "0b.txt"
            ]
        );
        // The first folder is named only by what is in it.
        let trip = at(&tree, "Trip");
        assert_eq!(tree.node(trip).unwrap().entry, None);
        assert_eq!(tree.node(trip).unwrap().files, 2);
        assert_eq!(tree.numbers([trip]), BTreeSet::from([1, 5]));
        assert_eq!(tree.nodes[0].files, 5, "the blocked one is not counted");
    }

    #[test]
    fn a_folder_with_an_entry_of_its_own_is_one_row() {
        for order in [["Trip/", "Trip/a.txt"], ["Trip/a.txt", "Trip/"]] {
            let tree = tree(&order);
            assert_eq!(names(&tree, tree.rows()), ["0Trip/", "1a.txt"]);
            let all = tree.numbers(tree.tops().iter().copied());
            assert_eq!(all, BTreeSet::from([0, 1]));
            assert_eq!(tree.said(&all), "1 file");
        }
        let empty = tree(&["Trip/"]);
        let all = empty.numbers(empty.tops().iter().copied());
        assert_eq!(empty.said(&all), "1 folder");
    }

    #[test]
    fn a_blocked_item_stands_alone_and_is_never_one_of_the_numbers() {
        let mut entries = vec![entry("Trip/a.txt"), entry("Trip/link"), entry("../../x")];
        entries[1].blocked = true;
        let tree = Tree::of(entries);
        let rows = names(&tree, tree.rows());
        assert_eq!(rows, ["0Trip/", "1a.txt", "0../../x", "0Trip/link"]);
        let every = (1..tree.nodes.len() as u32).collect::<Vec<_>>();
        assert_eq!(tree.numbers(every), BTreeSet::from([0]));
    }

    #[test]
    fn a_large_archive_opens_folded_and_a_search_finds_what_is_in_folded_folders() {
        let mut shown = vec!["All/Read me.txt".to_string()];
        shown.extend((0..5_000).map(|at| format!("All/{}/{at}.jpg", at / 100)));
        let shown = shown.iter().map(String::as_str).collect::<Vec<_>>();
        let mut tree = tree(&shown);
        let rows = names(&tree, tree.rows());
        assert_eq!(rows.len(), 52, "the one folder at the top is unfolded");
        assert_eq!(rows[..2], ["0All/", "10/"]);
        assert_eq!(rows[51], "1Read me.txt");
        let found = names(&tree, tree.found("99.JPG"));
        assert_eq!(found.len(), 50);
        assert!(found.contains(&"04999.jpg".to_string()), "{found:?}");
        assert!(tree.found("nothing").is_empty());
        let twelve = at(&tree, "12");
        tree.nodes[twelve as usize].open = true;
        assert_eq!(tree.rows().len(), 152);
        assert_eq!(tree.numbers([twelve]).len(), 100);
        assert_eq!(tree.numbers(tree.tops().iter().copied()).len(), 5_001);
    }

    #[test]
    fn a_place_with_more_levels_than_home_shows_keeps_the_rest_as_its_name() {
        let deep = vec!["f"; 2_000].join("/");
        let tree = tree(&[&deep, "f/g.txt"]);
        let rows = tree.rows();
        assert_eq!(rows.len(), 17);
        assert_eq!(rows.iter().map(|(_, level)| *level).max(), Some(15));
        assert!(tree.nodes.iter().any(|node| node.name.len() > 3_000));
        assert_eq!(tree.numbers([1]), BTreeSet::from([0, 1]));
    }

    #[test]
    fn numbers_in_a_row_are_one_range() {
        assert!(ranges(&BTreeSet::new()).is_empty());
        let numbers = BTreeSet::from([0, 1, 2, 7, 9, 10]);
        assert_eq!(ranges(&numbers), [(0, 2), (7, 7), (9, 10)]);
    }

    #[test]
    fn an_empty_archive_has_no_rows() {
        let tree = Tree::of(Vec::new());
        assert!(tree.rows().is_empty() && tree.tops().is_empty());
        assert!(tree.node(0).is_none(), "the archive itself is no row");
    }
}
