//! One person's folder goes from one computer to another, with breaks, changes
//! and damage on the way.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use elastos_person_parcel::{
    changed_since, digest, piece_of, place, Address, List, NotThePiece, Packer, ParcelId,
    ParcelKeys, Place, SameName, Secret, Store, PIECE_BYTES,
};

fn write(folder: &Path, path: &str, bytes: &[u8]) {
    let path = folder.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn everything(folder: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    let mut found = BTreeMap::new();
    let mut left = vec![folder.to_path_buf()];
    while let Some(next) = left.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(folder).unwrap().to_str().unwrap();
            if path.is_dir() {
                found.insert(name.to_string(), None);
                left.push(path);
            } else {
                found.insert(name.to_string(), Some(std::fs::read(&path).unwrap()));
            }
        }
    }
    found
}

fn large(length: usize) -> Vec<u8> {
    (0..length).map(|at| (at / 7 + at / 5000) as u8).collect()
}

struct Two {
    root: tempfile::TempDir,
    parcel: ParcelId,
    keys: ParcelKeys,
}

impl Two {
    fn new() -> Self {
        let parcel = ParcelId::fresh();
        let two = Self {
            root: tempfile::tempdir().unwrap(),
            keys: ParcelKeys::new(&parcel, &Secret::fresh()),
            parcel,
        };
        std::fs::create_dir(two.old()).unwrap();
        two
    }

    fn old(&self) -> PathBuf {
        self.root.path().join("old")
    }

    fn new_place(&self) -> PathBuf {
        self.root.path().join("new")
    }

    fn store(&self) -> Store {
        Store::open(&self.root.path().join("arriving")).unwrap()
    }

    fn pack(&self, round: u32, last: bool) -> List {
        let mut packer = Packer::new(self.parcel.clone(), round, last);
        packer
            .add(Place::Person, "", &self.old(), &|path| path == "stays")
            .unwrap();
        packer.finish()
    }

    /// Fetches at most `pieces` pieces, sealed and opened as on the way.
    fn fetch(&self, list: &List, mut pieces: usize) -> usize {
        let store = self.store();
        let old = self.old();
        let mut fetched = 0;
        for file in store.missing(list) {
            if file.bytes == 0 {
                store.put_empty(file).unwrap();
                continue;
            }
            for index in store.next_piece(file)..file.piece_count() {
                if pieces == 0 {
                    return fetched;
                }
                let piece = piece_of(file, index, &|_, path| Ok(old.join(path)));
                let Some(piece) = piece.unwrap() else { break };
                let address = Address {
                    of: "file",
                    digest: &file.digest,
                    index,
                };
                let sealed = self.keys.seal(address, &piece).unwrap();
                let opened = self.keys.open(address, &sealed).unwrap();
                store.put(file, index, &opened).unwrap();
                pieces -= 1;
                fetched += 1;
            }
        }
        fetched
    }

    fn place(&self, list: &List) -> anyhow::Result<()> {
        let new = self.new_place();
        place(&self.store(), list, self.root.path(), &|_, path| {
            Ok(new.join(path))
        })
    }
}

#[test]
fn everything_arrives_after_breaks_and_a_last_round_with_changes() {
    let two = Two::new();
    let old = two.old();
    write(&old, "Documents/letter.md", b"first");
    write(&old, "Documents/copy of letter.md", b"first");
    write(&old, "Pictures/empty", b"");
    write(&old, "stays", b"not this one");
    write(&old, ".AppData/disk", &large(5 * PIECE_BYTES + 11));
    std::fs::create_dir_all(old.join("Videos/later")).unwrap();
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    std::fs::File::options()
        .write(true)
        .open(old.join("Documents/letter.md"))
        .unwrap()
        .set_modified(time)
        .unwrap();

    let first = two.pack(1, false);
    // Three breaks: each start asks only for what is missing.
    assert_eq!(two.fetch(&first, 2), 2);
    assert_eq!(two.fetch(&first, 3), 3);
    let (here, all) = two.store().progress(&first);
    assert!(0 < here && here < all, "{here} of {all}");
    assert_eq!(two.fetch(&first, 100), 2);
    assert!(two.store().missing(&first).is_empty());
    let (here, all) = two.store().progress(&first);
    assert_eq!(here, all);

    // The person went on using the old Home.
    write(&old, "Documents/letter.md", b"second");
    write(&old, "Documents/new.md", b"new");
    std::fs::remove_file(old.join("Pictures/empty")).unwrap();
    let mut disk = large(5 * PIECE_BYTES + 11);
    disk[4 * PIECE_BYTES + 3] ^= 1;
    write(&old, ".AppData/disk", &disk);
    let last = two.pack(2, true);
    let store = two.store();
    for file in store.missing(&last) {
        store.take_from_earlier(file, &first).unwrap();
    }
    // Two small files and the two pieces of the disk from the change on.
    assert_eq!(two.fetch(&last, 100), 4);
    store.keep_only(&[&last]).unwrap();

    two.place(&last).unwrap();
    let mut expected = everything(&old);
    expected.remove("stays");
    assert_eq!(everything(&two.new_place()), expected);
    let letter = std::fs::metadata(two.new_place().join("Documents/copy of letter.md")).unwrap();
    let of_old = std::fs::metadata(old.join("Documents/copy of letter.md")).unwrap();
    let whole = |found: &std::fs::Metadata| {
        let time = found.modified().unwrap();
        time.duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    assert_eq!(whole(&letter), whole(&of_old));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(letter.permissions().mode() & 0o777, 0o600);
        let folder = std::fs::metadata(two.new_place().join("Documents")).unwrap();
        assert_eq!(folder.permissions().mode() & 0o777, 0o700);
    }
    // Once more changes nothing.
    two.place(&last).unwrap();
    assert_eq!(everything(&two.new_place()), expected);
}

#[test]
fn a_stop_in_the_middle_of_placing_is_gone_on_with() {
    let two = Two::new();
    write(&two.old(), "a", b"same");
    write(&two.old(), "b", b"same");
    write(&two.old(), "c", b"other");
    let list = two.pack(1, true);
    two.fetch(&list, 100);
    // What a stop leaves: one file in its place, one second copy half written.
    write(&two.new_place(), "a", b"same");
    let same = two.store().whole(&digest(b"same"));
    std::fs::write(same.with_extension("copy"), b"sa").unwrap();
    two.place(&list).unwrap();
    assert_eq!(everything(&two.new_place()), everything(&two.old()));
}

#[test]
fn equal_files_never_share_one_body_after_a_stop() {
    use std::os::unix::fs::MetadataExt as _;
    let two = Two::new();
    for name in ["a", "b", "c"] {
        write(&two.old(), name, b"same");
    }
    let list = two.pack(1, true);
    two.fetch(&list, 100);
    // The stop came after the second copy got its place and before it was let go.
    write(&two.new_place(), "a", b"same");
    let second = two.store().whole(&format!("{}.copy", digest(b"same")));
    std::fs::hard_link(two.new_place().join("a"), &second).unwrap();
    two.place(&list).unwrap();
    assert_eq!(everything(&two.new_place()), everything(&two.old()));
    for name in ["a", "b", "c"] {
        let names = std::fs::metadata(two.new_place().join(name))
            .unwrap()
            .nlink();
        assert_eq!(names, 1, "{name}");
    }
}

#[test]
fn another_file_in_the_way_is_never_written_over() {
    let two = Two::new();
    write(&two.old(), "a", b"mine");
    let list = two.pack(1, true);
    two.fetch(&list, 100);
    write(&two.new_place(), "a", b"theirs");
    let error = two.place(&list).unwrap_err();
    assert!(error.is::<SameName>(), "{error:#}");
    assert_eq!(std::fs::read(two.new_place().join("a")).unwrap(), b"theirs");
}

#[test]
fn a_piece_that_is_not_in_the_list_is_not_kept() {
    let two = Two::new();
    write(&two.old(), "disk", &large(2 * PIECE_BYTES));
    let list = two.pack(1, true);
    let store = two.store();
    let file = &list.files[0];
    let mut piece = large(PIECE_BYTES);
    piece[9] ^= 1;
    assert!(store.put(file, 0, &piece).unwrap_err().is::<NotThePiece>());
    assert!(store
        .put(file, 0, b"short")
        .unwrap_err()
        .is::<NotThePiece>());
    assert!(store
        .put(file, 1, &large(2 * PIECE_BYTES)[PIECE_BYTES..])
        .is_err());
    assert_eq!(store.next_piece(file), 0);
    // A stop left half a piece: it counts as missing.
    std::fs::write(store.whole(&format!("{}.part", file.digest)), b"half").unwrap();
    assert_eq!(store.next_piece(file), 0);
    assert_eq!(two.fetch(&list, 100), 2);
}

#[test]
fn a_stop_after_the_last_full_piece_still_finishes_the_copy() {
    for size in [PIECE_BYTES, 2 * PIECE_BYTES, 2 * PIECE_BYTES + 1] {
        let two = Two::new();
        let bytes = large(size);
        write(&two.old(), "disk", &bytes);
        let list = two.pack(1, true);
        let file = &list.files[0];
        // The last write reached disk, but the part never got its final name.
        let part = two.store().whole(&format!("{}.part", file.digest));
        std::fs::write(&part, &bytes).unwrap();
        let (here, all) = two.store().progress(&list);
        assert!(here < all);
        assert_eq!(two.fetch(&list, 1), 1);
        assert!(two.store().missing(&list).is_empty());
        assert!(!part.exists());
        two.place(&list).unwrap();
        assert_eq!(std::fs::read(two.new_place().join("disk")).unwrap(), bytes);
    }
}

#[test]
fn the_last_piece_waits_for_the_renamed_file_and_its_folder() {
    use elastos_common::durable_file::stop_after;

    let two = Two::new();
    let bytes = b"whole";
    write(&two.old(), "disk", bytes);
    let list = two.pack(1, true);
    let file = &list.files[0];
    let store = two.store();
    assert!(stop_after(0, || store.put(file, 0, bytes).unwrap_err()).is_none());
    assert!(!store.whole(&format!("{}.part", file.digest)).exists());
    assert_eq!(std::fs::read(store.whole(&file.digest)).unwrap(), bytes);
    // The next start finds the file and puts nothing, so it brings the name to
    // the disk before it says that everything is here.
    assert!(store.missing(&list).is_empty());
    assert!(stop_after(0, || store.all_here(&list).unwrap_err()).is_none());
    assert!(store.all_here(&list).unwrap());
    assert!(store.put(file, 0, bytes).unwrap());
}

#[test]
fn a_file_keeps_its_first_name_until_its_new_folder_is_on_the_disk() {
    let two = Two::new();
    for name in ["a", "b", "c"] {
        write(
            &two.old(),
            name,
            if name == "c" { b"other" } else { b"same" },
        );
    }
    let list = two.pack(1, true);
    two.fetch(&list, 100);
    let new = two.new_place();
    // Another file has the place of the last one, so the run stops there.
    write(&new, "c", b"a stop");
    assert!(two.place(&list).is_err());
    std::fs::remove_file(new.join("c")).unwrap();
    // The power cut takes the names that were not on the disk yet.
    for name in ["a", "b"] {
        std::fs::remove_file(new.join(name)).unwrap();
    }
    two.place(&list).unwrap();
    assert_eq!(everything(&new), everything(&two.old()));
    // In the end each file has one name, as a private file must.
    for file in &list.files {
        assert!(!two.store().has(file), "{}", file.path);
        assert!(!two.store().whole(&format!("{}.copy", file.digest)).exists());
    }
}

/// A folder that cannot be opened stands for a disk that does not confirm it.
#[test]
fn the_folders_above_a_new_file_are_on_the_disk_before_its_first_name_goes() {
    use std::os::unix::fs::PermissionsExt as _;
    let two = Two::new();
    write(&two.old(), "a", b"same");
    write(&two.old(), "b", b"same");
    let list = two.pack(1, true);
    two.fetch(&list, 100);
    let above = two.new_place();
    let own = above.join("Users/alma");
    let put = || {
        place(&two.store(), &list, two.root.path(), &|_, path| {
            Ok(own.join(path))
        })
    };
    for folder in [above.clone(), above.join("Users"), own.clone()] {
        std::fs::create_dir_all(&own).unwrap();
        let rights = |mode| {
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        rights(0o300);
        let stopped = put();
        rights(0o700);
        assert!(stopped.is_err(), "{}", folder.display());
        assert!(two.store().missing(&list).is_empty());
        // The power cut takes the folder whose name was not on the disk yet.
        std::fs::remove_dir_all(&own).unwrap();
    }
    put().unwrap();
    assert_eq!(everything(&own), everything(&two.old()));
}

/// The first places are good ones, and the last file or folder is not.
#[test]
fn a_place_outside_the_home_lets_go_of_nothing() {
    let two = Two::new();
    write(&two.old(), "a", b"a");
    write(&two.old(), "z", b"z");
    std::fs::create_dir(two.old().join("empty")).unwrap();
    let list = two.pack(1, true);
    two.fetch(&list, 100);
    let home = two.root.path().join("home");
    let away = two.root.path().join("away");
    std::fs::create_dir(&away).unwrap();
    write(&home, "here", b"here");
    std::os::unix::fs::symlink(&away, home.join("link")).unwrap();
    let before = everything(two.root.path());
    for out in [away.clone(), home.join("../away"), home.join("link/more")] {
        for last in ["z", "empty"] {
            let put = place(&two.store(), &list, &home, &|_, path| {
                let folder = if path == last { &out } else { &home };
                Ok(folder.join("new").join(path))
            });
            assert!(put.is_err(), "{} {last}", out.display());
            assert_eq!(everything(two.root.path()), before);
            assert!(two.store().missing(&list).is_empty());
        }
    }
    place(&two.store(), &list, &home, &|_, path| Ok(home.join(path))).unwrap();
    assert!(everything(&away).is_empty());
}

/// The stop came when each file had its place, and a second copy was left.
#[test]
fn a_second_copy_that_a_stop_left_goes_also_when_nothing_is_to_be_placed() {
    use std::os::unix::fs::MetadataExt as _;
    let two = Two::new();
    write(&two.old(), "a", b"same");
    write(&two.old(), "b", b"same");
    let list = two.pack(1, true);
    two.fetch(&list, 100);
    write(&two.new_place(), "a", b"same");
    write(&two.new_place(), "b", b"same");
    let second = two.store().whole(&format!("{}.copy", digest(b"same")));
    std::fs::hard_link(two.new_place().join("a"), &second).unwrap();
    two.place(&list).unwrap();
    assert!(!second.exists());
    let names = std::fs::metadata(two.new_place().join("a"))
        .unwrap()
        .nlink();
    assert_eq!(names, 1);
}

#[test]
fn a_part_that_the_disk_changed_is_fetched_again() {
    let two = Two::new();
    write(&two.old(), "disk", &large(2 * PIECE_BYTES));
    let list = two.pack(1, true);
    two.fetch(&list, 1);
    let store = two.store();
    let file = &list.files[0];
    std::fs::write(
        store.whole(&format!("{}.part", file.digest)),
        vec![0u8; PIECE_BYTES],
    )
    .unwrap();
    let second = &large(2 * PIECE_BYTES)[PIECE_BYTES..];
    assert!(store.put(file, 1, second).unwrap_err().is::<NotThePiece>());
    assert!(!store.has(file));
    assert_eq!(store.next_piece(file), 0);
    assert_eq!(two.fetch(&list, 100), 2);
    assert!(store.has(file));
}

#[test]
fn a_file_that_changed_since_the_list_gives_no_piece() {
    let two = Two::new();
    let old = two.old();
    write(&old, "a", b"first");
    write(&old, "gone", b"gone");
    let list = two.pack(1, false);
    write(&old, "a", b"other");
    std::fs::remove_file(old.join("gone")).unwrap();
    let at: &dyn Fn(Place, &str) -> anyhow::Result<PathBuf> = &|_, path| Ok(old.join(path));
    for file in &list.files {
        assert!(piece_of(file, 0, at).unwrap().is_none(), "{}", file.path);
        assert!(piece_of(file, 1, at).is_err());
    }
}

#[test]
fn what_changed_after_the_last_round_is_named() {
    let two = Two::new();
    let old = two.old();
    for name in ["same", "changed", "gone"] {
        write(&old, name, name.as_bytes());
    }
    let list = two.pack(2, true);
    let folders = [(Place::Person, String::new(), old.clone())];
    let stays = |_: Place, path: &str| path == "screen";
    assert!(changed_since(&list, &folders, &stays).unwrap().is_empty());
    write(&old, "changed", b"changeD");
    write(&old, "added", b"");
    write(&old, "screen", b"open windows");
    std::fs::remove_file(old.join("gone")).unwrap();
    let changed: Vec<_> = changed_since(&list, &folders, &stays)
        .unwrap()
        .into_iter()
        .map(|(_, path)| path)
        .collect();
    assert_eq!(changed, ["added", "changed", "gone"]);
}

#[test]
fn a_link_stays_and_is_named() {
    let two = Two::new();
    let old = two.old();
    write(two.root.path(), "secret", b"of somebody else");
    std::os::unix::fs::symlink(two.root.path().join("secret"), old.join("link")).unwrap();
    std::os::unix::fs::symlink(two.root.path(), old.join("folder")).unwrap();
    let list = two.pack(1, true);
    assert!(list.files.is_empty() && list.folders.is_empty());
    let named: Vec<_> = list.stays.iter().map(|stays| stays.what.as_str()).collect();
    assert_eq!(named, ["folder", "link"]);
    // Also when a file was exchanged for a link since the list was made.
    write(&old, "file", b"mine");
    let list = two.pack(1, true);
    std::fs::remove_file(old.join("file")).unwrap();
    std::os::unix::fs::symlink(two.root.path().join("secret"), old.join("file")).unwrap();
    assert!(piece_of(&list.files[0], 0, &|_, path| Ok(old.join(path))).is_err());
}
