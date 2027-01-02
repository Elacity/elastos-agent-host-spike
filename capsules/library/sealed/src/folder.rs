//! One folder as it is shown: what is in it, in which order, and which row is
//! which object.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap};

use crate::names::{folded, same_name};
use crate::object::Object;

/// More is not shown at once. Each row costs this app about 400 bytes, and the
/// app has 128 MiB for all its windows.
pub const MOST_SHOWN: usize = 100_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortBy {
    #[default]
    Name,
    Modified,
    Size,
    Type,
}

impl SortBy {
    pub const ALL: [(Self, &'static str, &'static str); 4] = [
        (Self::Name, "name", "Name"),
        (Self::Modified, "modified", "Modified"),
        (Self::Size, "size", "Size"),
        (Self::Type, "type", "Type"),
    ];

    pub fn key(self) -> &'static str {
        Self::ALL[self as usize].1
    }

    pub fn named(key: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(_, name, _)| *name == key)
            .map(|(sort, ..)| *sort)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub sort: SortBy,
    pub down: bool,
    /// Also what starts with a dot.
    pub hidden: bool,
    pub search: String,
}

#[derive(Debug, Default)]
pub struct Folder {
    objects: Vec<Object>,
    /// The name of each object without case and accents.
    plain: Vec<Box<str>>,
    /// The name of each object's row. It stays the same when the folder is read
    /// again, so a choice and the place in the list survive that.
    rows: Vec<u64>,
    by_row: HashMap<u64, u32>,
    /// The rows of now, by their place in `objects`.
    shown: Vec<u32>,
    /// The other way round: where each object is shown, or [`NOWHERE`].
    places: Vec<u32>,
    /// So many at the end of `objects` lie in another folder. They show while
    /// the words that they were found for stand in the search field.
    guests: usize,
    /// Which objects of this folder have those words in their text.
    texts: BTreeSet<u32>,
    /// Another number for every other list of rows.
    pub version: u64,
}

const NOWHERE: u32 = u32::MAX;

/// The first choice for the name of a row.
pub fn fingerprint(id: &str) -> u64 {
    // FNV-1a. `Folder::find` tells two addresses with one number apart.
    id.bytes().fold(0xcbf2_9ce4_8422_2325, |sum, byte| {
        (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

impl Folder {
    /// Everything that was known goes. The version moves on, so rows that are
    /// still under way to Home are not taken for the new ones.
    pub fn clear(&mut self) {
        let version = self.version + 1;
        *self = Self {
            version,
            ..Self::default()
        };
    }

    pub fn known(&self) -> usize {
        self.objects.len() - self.guests
    }

    /// What the search found: in this folder by its text, and in others.
    pub fn found(&mut self, objects: &[Object]) {
        self.send_guests_home();
        let here = self.objects.len();
        self.add(objects.to_vec());
        self.guests = self.objects.len() - here;
        let known = objects.iter().filter_map(|object| self.find(&object.id).1);
        self.texts = known.filter(|at| *at < here).map(|at| at as u32).collect();
    }

    fn send_guests_home(&mut self) {
        let here = self.objects.len() - std::mem::take(&mut self.guests);
        for row in self.rows.drain(here..) {
            self.by_row.remove(&row);
        }
        self.objects.truncate(here);
        self.plain.truncate(here);
        self.places.truncate(here);
        self.shown.retain(|at| (*at as usize) < here);
        self.texts.clear();
    }

    /// Whether this one lies in another folder.
    pub fn is_guest(&self, id: &str) -> bool {
        let here = self.known();
        self.find(id).1.is_some_and(|at| at >= here)
    }

    /// One more part of the folder. What is there already is not added again.
    pub fn add(&mut self, objects: Vec<Object>) {
        self.send_guests_home();
        for object in objects {
            if self.objects.len() == MOST_SHOWN {
                return;
            }
            let (row, at) = self.find(&object.id);
            if at.is_some() {
                continue;
            }
            self.by_row.insert(row, self.objects.len() as u32);
            self.rows.push(row);
            self.plain.push(folded(&object.name).into());
            self.objects.push(object);
            self.places.push(NOWHERE);
        }
    }

    /// Other words about objects that are here already. Says whether one of
    /// them is different now.
    pub fn renew(&mut self, objects: Vec<Object>) -> bool {
        let mut other = false;
        for object in objects {
            if let (_, Some(at)) = self.find(&object.id) {
                other |= self.objects[at] != object;
                self.objects[at] = object;
            }
        }
        other
    }

    /// The row of this address, and its object when it is known.
    fn find(&self, id: &str) -> (u64, Option<usize>) {
        let mut row = fingerprint(id);
        while let Some(at) = self.by_row.get(&row) {
            if &*self.objects[*at as usize].id == id {
                return (row, Some(*at as usize));
            }
            row = row.wrapping_add(1);
        }
        (row, None)
    }

    fn visible<'a>(
        &'a self,
        search: &'a str,
        hidden: bool,
        found: bool,
    ) -> impl Fn(&usize) -> bool + 'a {
        let search = search.trim();
        let words = folded(search);
        let address = words.contains("://") || words.contains('/');
        // A part of a content ID. A shorter one would find every file.
        let number = words.len() >= 6 && words.bytes().all(|it| it.is_ascii_alphanumeric());
        move |&at| {
            let object = &self.objects[at];
            // What Home found for other words shows only when its name fits.
            if at >= self.known() {
                return !words.is_empty() && (found || self.plain[at].contains(&*words));
            }
            if !hidden && object.name.starts_with('.') {
                return false;
            }
            if found && self.texts.contains(&(at as u32)) {
                return true;
            }
            let ids = || {
                let more = object.more();
                let ids = [more.content_id.as_deref(), more.link.as_deref()];
                ids.into_iter().flatten()
            };
            if number && ids().any(|id| id.contains(search)) {
                return true;
            }
            words.is_empty()
                || self.plain[at].contains(&*words)
                || folded(object.type_name()).contains(&*words)
                || folded(object.kind_word()).contains(&*words)
                || address && folded(&object.id).contains(&*words)
                || address
                    && object
                        .more()
                        .link
                        .as_deref()
                        .is_some_and(|link| link.contains(search))
        }
    }

    /// Whether the search alone keeps this item out of the list.
    pub fn search_hides(&self, id: &str, search: &str, found: bool) -> bool {
        self.find(id)
            .1
            .is_some_and(|at| !self.visible(search, true, found)(&at))
    }

    /// Put the rows in order. Folders stand first in every order.
    pub fn arrange(&mut self, view: &View, found: bool) {
        let mut shown: Vec<u32> = (0..self.objects.len())
            .filter(self.visible(&view.search, view.hidden, found))
            .map(|at| at as u32)
            .collect();
        // Read the displayed type once per row, not at every comparison.
        let kinds: Vec<_> = match view.sort {
            SortBy::Type => self
                .objects
                .iter()
                .map(|object| folded(object.kind_word()))
                .collect(),
            _ => Vec::new(),
        };
        shown.sort_by(|left, right| self.order(view, *left as usize, *right as usize, &kinds));
        self.places.fill(NOWHERE);
        for (place, at) in shown.iter().enumerate() {
            self.places[*at as usize] = place as u32;
        }
        self.shown = shown;
        self.version += 1;
    }

    fn order(&self, view: &View, left: usize, right: usize, kinds: &[String]) -> Ordering {
        let (one, other) = (&self.objects[left], &self.objects[right]);
        let names = || {
            let plain = self.plain[left].cmp(&self.plain[right]);
            plain.then_with(|| one.name.cmp(&other.name))
        };
        let by = match view.sort {
            SortBy::Name => names(),
            SortBy::Modified => one.modified_ms.cmp(&other.modified_ms).then_with(names),
            SortBy::Size => one.size.cmp(&other.size).then_with(names),
            SortBy::Type => kinds[left].cmp(&kinds[right]).then_with(names),
        };
        let by = if view.down { by.reverse() } else { by };
        other.is_folder().cmp(&one.is_folder()).then(by)
    }

    pub fn len(&self) -> usize {
        self.shown.len()
    }

    /// The same rows say something else now, so Home asks for them again.
    pub fn say_anew(&mut self) {
        self.version += 1;
    }

    /// The rows from `first` on, at most `count`: name of the row and object.
    pub fn part(&self, first: usize, count: usize) -> impl Iterator<Item = (u64, &Object)> {
        let shown = self.shown.iter().skip(first).take(count);
        shown.map(|at| (self.rows[*at as usize], &self.objects[*at as usize]))
    }

    /// What is shown under this row. A row that is not shown is nothing that a
    /// person could have meant.
    pub fn object(&self, row: u64) -> Option<&Object> {
        let at = *self.by_row.get(&row)? as usize;
        (self.places[at] != NOWHERE).then(|| &self.objects[at])
    }

    /// The shown objects under these rows, in the order of the list.
    pub fn objects<'a>(&'a self, rows: &'a BTreeSet<u64>) -> impl Iterator<Item = &'a Object> {
        self.part(0, usize::MAX)
            .filter(|(row, _)| rows.contains(row))
            .map(|(_, object)| object)
    }

    pub fn rows(&self) -> impl Iterator<Item = u64> + '_ {
        self.shown.iter().map(|at| self.rows[*at as usize])
    }

    pub fn has(&self, id: &str) -> bool {
        self.find(id).1.is_some()
    }

    /// What is known of this address, shown or not, here or found elsewhere.
    pub fn known_as(&self, id: &str) -> Option<&Object> {
        self.find(id).1.map(|at| &self.objects[at])
    }

    pub fn row_of(&self, id: &str) -> Option<(usize, u64)> {
        let (row, at) = self.find(id);
        let place = self.places[at?];
        (place != NOWHERE).then_some((place as usize, row))
    }

    /// Every name that is taken, as [`same_name`] writes it.
    pub fn taken(&self) -> impl Iterator<Item = String> + '_ {
        self.all().iter().map(|object| same_name(&object.name))
    }

    pub fn all(&self) -> &[Object] {
        &self.objects[..self.known()]
    }

    /// Whether both hold the same things, as far as a person sees them.
    pub fn same(&self, other: &[Object]) -> bool {
        self.all() == other
    }
}

/// The name of a row on the screen.
pub fn row_key(row: u64) -> String {
    format!("{row:x}")
}

pub fn row_named(key: &str) -> Option<u64> {
    u64::from_str_radix(key, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn folder(objects: &[(&str, &str, u64, u64)]) -> Folder {
        let mut folder = Folder::default();
        let read = |(name, kind, size, at): &(&str, &str, u64, u64)| {
            let id = format!("localhost://Users/me/{name}");
            let media = if name.ends_with(".png") {
                "image/png"
            } else {
                "text/plain"
            };
            Object::read(
                &json!({"id": id, "kind": kind, "size": size, "modified_at": at, "media_type": media}),
            )
        };
        folder.add(objects.iter().filter_map(read).collect());
        folder
    }

    fn names(folder: &Folder) -> Vec<&str> {
        folder
            .part(0, 100)
            .map(|(_, object)| &*object.name)
            .collect()
    }

    fn some() -> Folder {
        folder(&[
            ("zebra.txt", "file", 5, 300),
            ("Letters", "folder", 0, 100),
            ("Écran.png", "file", 9, 200),
            ("album", "folder", 0, 400),
            (".secret", "file", 1, 1),
            ("eagle.txt", "file", 7, 100),
            ("a link", "link", 0, 0),
        ])
    }

    #[test]
    fn folders_stand_first_in_every_order() {
        let mut folder = some();
        let mut order = |sort, down| {
            folder.arrange(
                &View {
                    sort,
                    down,
                    ..View::default()
                },
                false,
            );
            names(&folder).join(" ")
        };
        assert_eq!(
            order(SortBy::Name, false),
            "album Letters a link eagle.txt Écran.png zebra.txt"
        );
        assert_eq!(
            order(SortBy::Name, true),
            "Letters album zebra.txt Écran.png eagle.txt a link"
        );
        assert_eq!(
            order(SortBy::Modified, true),
            "album Letters zebra.txt Écran.png eagle.txt a link"
        );
        assert_eq!(
            order(SortBy::Size, true),
            "Letters album Écran.png eagle.txt zebra.txt a link"
        );
        assert_eq!(
            order(SortBy::Type, false),
            "album Letters a link Écran.png eagle.txt zebra.txt"
        );
    }

    #[test]
    fn a_search_finds_names_and_types_and_an_address_only_when_it_is_asked_for() {
        let mut folder = some();
        let mut find = |search: &str, hidden| {
            folder.arrange(
                &View {
                    search: search.into(),
                    hidden,
                    ..View::default()
                },
                false,
            );
            names(&folder).join(" ")
        };
        assert_eq!(find("ecran", false), "Écran.png");
        assert_eq!(find("IMAGE", false), "Écran.png");
        assert_eq!(find("folder", false), "album Letters");
        assert_eq!(find("me", false), "");
        assert_eq!(find("Users/me/eagle", false), "eagle.txt");
        assert_eq!(find("secret", false), "");
        assert_eq!(find("secret", true), ".secret");
        assert_eq!(find("", true).split(' ').count(), 8);
    }

    #[test]
    fn a_row_keeps_its_name_and_only_a_shown_row_is_an_object() {
        let mut folder = some();
        folder.arrange(&View::default(), false);
        let (_, row) = folder.row_of("localhost://Users/me/eagle.txt").unwrap();
        assert_eq!(row_named(&row_key(row)), Some(row));
        let before = folder.version;
        folder.clear();
        assert!(folder.version > before && folder.object(row).is_none());
        let again = some();
        folder.add(again.objects.clone());
        folder.add(again.objects);
        assert_eq!(folder.known(), 7);
        folder.arrange(&View::default(), false);
        assert_eq!(&*folder.object(row).unwrap().name, "eagle.txt");
        folder.arrange(
            &View {
                search: "zebra".into(),
                ..View::default()
            },
            false,
        );
        assert!(folder.object(row).is_none());
        assert_eq!(row_named("not a row"), None);
    }

    #[test]
    fn twenty_thousand_files_are_in_order_and_found() {
        let many: Vec<_> = (0..20_000u64)
            .filter_map(|number| {
                let id = format!(
                    "localhost://Users/me/Pictures/photo {:05}.png",
                    number * 7919 % 20_000
                );
                Object::read(&json!({"id": id, "media_type": "image/png", "size": number}))
            })
            .collect();
        let mut folder = Folder::default();
        for part in many.chunks(500) {
            folder.add(part.to_vec());
        }
        folder.arrange(&View::default(), false);
        assert_eq!(folder.len(), 20_000);
        let at = |place| {
            folder
                .part(place, 1)
                .next()
                .map(|(_, object)| object.name.to_string())
        };
        assert_eq!(at(0).as_deref(), Some("photo 00000.png"));
        assert_eq!(at(19_999).as_deref(), Some("photo 19999.png"));
        assert_eq!(folder.part(19_990, 200).count(), 10);
        folder.arrange(
            &View {
                search: "0123".into(),
                ..View::default()
            },
            false,
        );
        assert_eq!(folder.len(), 12);
    }
}
