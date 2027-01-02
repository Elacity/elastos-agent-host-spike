//! What travels, written down file by file.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};

use crate::{digest, is_digest, ParcelId};

/// One piece of a file. Together with its seal it fits one answer of a Home.
pub const PIECE_BYTES: usize = 512 * 1024;
/// The longest list a Home makes or takes: some 400,000 small files.
pub const MAX_LIST_BYTES: u64 = 128 * 1024 * 1024;

const LIST: &str = "elastos.person-parcel.list/v1";
const HEAD: &str = "elastos.person-parcel.head/v1";
const RECEIPT: &str = "elastos.person-parcel.receipt/v1";
const MAX_PATH_BYTES: usize = 4096;
const MAX_NAME_BYTES: usize = 255;
const MAX_NOTES: usize = 1024;

/// Where a thing belongs. Each Home knows its own folder for each place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// The person's own folder with everything in it.
    Person,
    /// Titles and versions of their documents.
    Documents,
    /// The program of an app they use, as its publisher signed it.
    App,
    /// What the old Home wrote down about this person.
    Record,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    pub place: Place,
    pub path: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEntry {
    pub place: Place,
    pub path: String,
    pub bytes: u64,
    /// Seconds since 1970.
    pub modified: u64,
    pub digest: String,
    /// The digest of each piece. A file of one piece needs none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pieces: Vec<String>,
}

impl FileEntry {
    pub fn piece_count(&self) -> u64 {
        self.bytes.div_ceil(PIECE_BYTES as u64)
    }

    pub fn piece_digest(&self, index: u64) -> Option<&str> {
        if index >= self.piece_count() {
            return None;
        }
        match self.pieces.as_slice() {
            [] => Some(&self.digest),
            pieces => pieces.get(index as usize).map(String::as_str),
        }
    }

    /// How long piece `index` is.
    pub fn piece_bytes(&self, index: u64) -> usize {
        let from = index.saturating_mul(PIECE_BYTES as u64);
        self.bytes.saturating_sub(from).min(PIECE_BYTES as u64) as usize
    }
}

/// An app that the person has used, with what it was allowed. The new Home asks
/// its owner again; nothing here is a permission.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppNote {
    pub name: String,
    pub version: String,
    pub publisher: String,
    pub cid: String,
    pub allowed: Vec<String>,
}

/// Something that stays behind, in words for the person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stays {
    pub what: String,
    pub why: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct List {
    schema: String,
    pub parcel: ParcelId,
    pub round: u32,
    pub folders: Vec<Folder>,
    pub files: Vec<FileEntry>,
    pub apps: Vec<AppNote>,
    pub stays: Vec<Stays>,
}

impl List {
    pub fn new(parcel: ParcelId, round: u32) -> Self {
        Self {
            schema: LIST.into(),
            parcel,
            round,
            folders: Vec::new(),
            files: Vec::new(),
            apps: Vec::new(),
            stays: Vec::new(),
        }
    }

    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|file| file.bytes).sum()
    }

    /// The bytes that are signed, sent and read back.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        self.check()?;
        let bytes = serde_json::to_vec(self)?;
        ensure!(
            bytes.len() as u64 <= MAX_LIST_BYTES,
            "there are too many files for one move"
        );
        Ok(bytes)
    }

    /// Reads a list only when it is the one that `head` was signed for.
    pub fn read(bytes: &[u8], head: &Head) -> Result<Self> {
        ensure!(
            bytes.len() as u64 == head.list_bytes && digest(bytes) == head.list,
            "the list of the move was changed on its way"
        );
        let list: Self = serde_json::from_slice(bytes)?;
        list.check()?;
        ensure!(
            list.parcel == head.parcel
                && list.round == head.round
                && list.files.len() as u64 == head.files
                && list.bytes() == head.bytes,
            "the list does not belong to this move"
        );
        Ok(list)
    }

    /// Every name is one that a Home may write. Nothing leads out of its place,
    /// nothing is there twice, and no file is also a folder.
    fn check(&self) -> Result<()> {
        ensure!(self.schema == LIST, "this list is of an unknown kind");
        ensure!(
            self.apps.len() <= MAX_NOTES && self.stays.len() <= MAX_NOTES,
            "the notes of the move are too long"
        );
        let mut files = BTreeSet::new();
        for file in &self.files {
            check_path(&file.path)?;
            ensure!(
                files.insert((file.place, file.path.as_str())),
                "a file is in the list twice"
            );
            ensure!(is_digest(&file.digest), "a file has no digest");
            let pieces = match file.piece_count() {
                0 | 1 => 0,
                more => more,
            };
            ensure!(
                file.pieces.len() as u64 == pieces && file.pieces.iter().all(|one| is_digest(one)),
                "the pieces of a file do not fit its length"
            );
            ensure!(
                file.bytes != 0 || file.digest == digest(b""),
                "an empty file has a wrong digest"
            );
        }
        let mut folders = BTreeSet::new();
        for folder in &self.folders {
            check_path(&folder.path)?;
            ensure!(
                folders.insert((folder.place, folder.path.as_str())),
                "a folder is in the list twice"
            );
        }
        let named = files.iter().chain(&folders);
        for (place, path) in named {
            let mut above = *path;
            while let Some((folder, _)) = above.rsplit_once('/') {
                ensure!(
                    !files.contains(&(*place, folder)),
                    "a file is also a folder"
                );
                above = folder;
            }
            ensure!(
                !(files.contains(&(*place, *path)) && folders.contains(&(*place, *path))),
                "a file is also a folder"
            );
        }
        Ok(())
    }

    /// Names that some computers take for the same one, such as `Notes` and
    /// `notes`. Each answer holds the two.
    pub fn names_alike(&self) -> Vec<(String, String)> {
        let mut seen: BTreeMap<(Place, String), &str> = BTreeMap::new();
        let mut alike = Vec::new();
        let names = self.files.iter().map(|file| (file.place, &file.path));
        let folders = self
            .folders
            .iter()
            .map(|folder| (folder.place, &folder.path));
        for (place, path) in names.chain(folders) {
            // Each folder on the way counts too, once per spelling.
            for end in path
                .match_indices('/')
                .map(|(at, _)| at)
                .chain([path.len()])
            {
                let name = &path[..end];
                match seen.insert((place, name.to_lowercase()), name) {
                    Some(other) if other != name => {
                        let pair = (other.to_string(), name.to_string());
                        if !alike.contains(&pair)
                            && !alike.contains(&(pair.1.clone(), pair.0.clone()))
                        {
                            alike.push(pair);
                        }
                    }
                    _ => {}
                }
            }
        }
        alike
    }
}

fn check_path(path: &str) -> Result<()> {
    if path.is_empty() || path.len() > MAX_PATH_BYTES {
        bail!("a name in the list is empty or too long");
    }
    for name in path.split('/') {
        ensure!(
            !matches!(name, "" | "." | "..")
                && name.len() <= MAX_NAME_BYTES
                && !name.contains(['\\', '\0']),
            "a name in the list leads somewhere else"
        );
    }
    Ok(())
}

/// The short first answer of the old Home. It is signed, so it can be shown
/// later which Home gave what.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Head {
    schema: String,
    pub parcel: ParcelId,
    pub round: u32,
    /// Nothing comes after this round: the old Home is closed for the person.
    pub last: bool,
    pub from: String,
    pub person: String,
    pub root: String,
    pub list: String,
    pub list_bytes: u64,
    pub files: u64,
    pub bytes: u64,
    /// The digest and the length of the person's keys. Only the last round has them.
    pub keys: Option<(String, u64)>,
    pub made_at: u64,
}

impl Head {
    /// `keys` closes the move: a round with them is the last one.
    pub fn of(
        list: &List,
        keys: Option<&[u8]>,
        from: &str,
        person: &str,
        root: &str,
        made_at: u64,
    ) -> Result<Self> {
        let bytes = list.to_bytes()?;
        Ok(Self {
            schema: HEAD.into(),
            parcel: list.parcel.clone(),
            round: list.round,
            last: keys.is_some(),
            from: from.into(),
            person: person.into(),
            root: root.into(),
            list: digest(&bytes),
            list_bytes: bytes.len() as u64,
            files: list.files.len() as u64,
            bytes: list.bytes(),
            keys: keys.map(|keys| (digest(keys), keys.len() as u64)),
            made_at,
        })
    }

    pub fn check(&self) -> Result<()> {
        ensure!(
            self.schema == HEAD
                && self.last == self.keys.is_some()
                && is_digest(&self.list)
                && self.keys.iter().all(|(keys, _)| is_digest(keys))
                && self.list_bytes <= MAX_LIST_BYTES,
            "the old Home answered something else"
        );
        Ok(())
    }
}

/// The new Home has every file of this list, compared each with its digest, and
/// the person is there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    schema: String,
    pub parcel: ParcelId,
    pub round: u32,
    pub list: String,
    pub files: u64,
    pub bytes: u64,
    pub from: String,
    pub to: String,
    pub arrived_at: u64,
}

impl Receipt {
    pub fn for_head(head: &Head, to: &str, arrived_at: u64) -> Self {
        Self {
            schema: RECEIPT.into(),
            parcel: head.parcel.clone(),
            round: head.round,
            list: head.list.clone(),
            files: head.files,
            bytes: head.bytes,
            from: head.from.clone(),
            to: to.into(),
            arrived_at,
        }
    }

    /// Whether this is the receipt for exactly what `head` gave to `to`.
    pub fn is_for(&self, head: &Head, to: &str) -> bool {
        *self == Self::for_head(head, to, self.arrived_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, bytes: &[u8]) -> FileEntry {
        FileEntry {
            place: Place::Person,
            path: path.into(),
            bytes: bytes.len() as u64,
            modified: 1,
            digest: digest(bytes),
            pieces: Vec::new(),
        }
    }

    fn list(paths: &[&str]) -> List {
        let mut list = List::new(ParcelId::fresh(), 1);
        list.files = paths.iter().map(|path| file(path, b"x")).collect();
        list
    }

    #[test]
    fn a_name_that_leads_out_of_its_place_is_refused() {
        for path in [
            "",
            "/",
            "/etc",
            "../a",
            "a/../../b",
            "a//b",
            "a/",
            ".",
            "./a",
            "a\\..\\b",
            "a\0b",
        ] {
            assert!(list(&[path]).to_bytes().is_err(), "{path:?}");
            let mut folders = list(&[]);
            folders.folders.push(Folder {
                place: Place::Person,
                path: path.into(),
            });
            assert!(folders.to_bytes().is_err(), "folder {path:?}");
        }
        assert!(list(&["Documents/a..b.md", ".AppData/x"])
            .to_bytes()
            .is_ok());
    }

    #[test]
    fn nothing_is_there_twice_or_both_a_file_and_a_folder() {
        assert!(list(&["a", "a"]).to_bytes().is_err());
        assert!(list(&["a", "a/b"]).to_bytes().is_err());
        assert!(list(&["a/b/c", "a/b"]).to_bytes().is_err());
        assert!(list(&["a.b", "a/b", "ab"]).to_bytes().is_ok());
        let mut both = list(&["a"]);
        both.folders.push(Folder {
            place: Place::Person,
            path: "a".into(),
        });
        assert!(both.to_bytes().is_err());
        // The same name in another place is another thing.
        let mut places = list(&["a", "b"]);
        places.files[1] = FileEntry {
            place: Place::Documents,
            ..file("a", b"x")
        };
        assert!(places.to_bytes().is_ok());
    }

    #[test]
    fn a_list_is_read_only_as_its_head_was_signed() {
        let list = list(&["a", "b"]);
        let head = Head::of(&list, None, "old", "person", "root", 7).unwrap();
        let bytes = list.to_bytes().unwrap();
        assert_eq!(List::read(&bytes, &head).unwrap(), list);
        assert!(!head.last);
        let mut other = bytes.clone();
        *other.last_mut().unwrap() = b' ';
        assert!(List::read(&other, &head).is_err());
        let wrong = Head { files: 3, ..head };
        assert!(List::read(&bytes, &wrong).is_err());
    }

    #[test]
    fn pieces_have_to_fit_the_length_of_the_file() {
        let mut two = list(&["a"]);
        two.files[0].bytes = PIECE_BYTES as u64 + 1;
        assert!(two.to_bytes().is_err());
        two.files[0].pieces = vec![digest(b"1"), digest(b"2")];
        assert!(two.to_bytes().is_ok());
        assert_eq!(two.files[0].piece_bytes(0), PIECE_BYTES);
        assert_eq!(two.files[0].piece_bytes(1), 1);
        assert_eq!(two.files[0].piece_digest(1), Some(digest(b"2").as_str()));
        assert_eq!(two.files[0].piece_digest(2), None);
        two.files[0].pieces.pop();
        assert!(two.to_bytes().is_err());
    }

    #[test]
    fn names_that_some_computers_mix_up_are_told() {
        let mut names = list(&["Notes/a", "notes/b", "Straße", "c"]);
        assert_eq!(
            names.names_alike(),
            [("Notes".to_string(), "notes".to_string())]
        );
        names.files.remove(1);
        assert!(names.names_alike().is_empty());
    }

    #[test]
    fn a_receipt_belongs_to_one_round_and_one_new_home() {
        let list = list(&["a"]);
        let head = Head::of(&list, Some(b"keys"), "old", "person", "root", 7).unwrap();
        assert!(head.last && head.check().is_ok());
        let open = Head::of(&list, None, "old", "person", "root", 7).unwrap();
        assert!(!open.last && open.check().is_ok());
        // Only a round with the keys can say that it is the last one.
        assert!(Head { last: true, ..open }.check().is_err());
        let receipt = Receipt::for_head(&head, "new", 9);
        assert!(receipt.is_for(&head, "new"));
        assert!(!receipt.is_for(&head, "other"));
        let next = Head {
            round: 2,
            ..head.clone()
        };
        assert!(!receipt.is_for(&next, "new"));
        let less = Receipt {
            files: 0,
            ..receipt
        };
        assert!(!less.is_for(&head, "new"));
    }
}
