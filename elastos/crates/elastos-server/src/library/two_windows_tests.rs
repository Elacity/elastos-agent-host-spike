//! Two windows work in Library at the same time. What the second one does falls
//! exactly between a look of the first one and its next step: the store below
//! runs it there. No file of a person is lost then, and who came too late is told.

use std::collections::BTreeMap;

use super::*;
use crate::object_authority::ObjectAuthorityV1;
use crate::object_store::{LibraryObjectStore, Onto};

pub(super) const PERSON: &str = "did:key:z6MkTwoWindows";

/// Where the first window is when the second one acts.
enum At {
    /// About to save the file whose address ends like this. An empty ending is
    /// the first file that is not one of Home's own notes.
    Saving(&'static str),
    /// About to write the note of a move.
    Noting,
    /// Has just saved the file whose address ends like this.
    HasSaved(&'static str),
    /// Has just read the file whose address ends like this.
    HasRead(&'static str),
}

type OtherWindow = Box<dyn FnOnce(&str)>;

thread_local! {
    static FULL_AFTER_SAVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static OTHER_WINDOW: std::cell::RefCell<Option<(At, OtherWindow)>> =
        const { std::cell::RefCell::new(None) };
}

fn meanwhile(at: At, other: impl FnOnce(&str) + 'static) {
    OTHER_WINDOW.with(|slot| *slot.borrow_mut() = Some((at, Box::new(other))));
}

fn it_is_time(uri: &str, is_now: impl Fn(&At) -> bool) {
    let other = OTHER_WINDOW.with(|slot| {
        let mut slot = slot.borrow_mut();
        slot.take_if(|(at, _)| is_now(at))
    });
    if let Some((_, other)) = other {
        other(uri);
    }
}

/// The store of this Home, with the second window in between.
struct TwoWindows;

fn home_store(data_dir: &Path) -> &'static dyn LibraryObjectStore {
    LibraryContext::existing(data_dir, PERSON).unwrap().store
}

impl LibraryObjectStore for TwoWindows {
    fn guard_target(&self, d: &Path, a: &ObjectAuthorityV1) -> anyhow::Result<()> {
        home_store(d).guard_target(d, a)
    }

    fn guard_mutation(&self, _: &ObjectAuthorityV1) -> anyhow::Result<()> {
        Ok(())
    }

    fn read_file(
        &self,
        d: &Path,
        a: &ObjectAuthorityV1,
        uri: &str,
        p: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        let bytes = home_store(d).read_file(d, a, uri, p);
        it_is_time(
            uri,
            |at| matches!(at, At::HasRead(end) if uri.ends_with(end)),
        );
        bytes
    }

    fn read(
        &self,
        d: &Path,
        a: &ObjectAuthorityV1,
        uri: &str,
        p: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        home_store(d).read(d, a, uri, p)
    }

    fn write(
        &self,
        d: &Path,
        a: &ObjectAuthorityV1,
        uri: &str,
        p: &Path,
        bytes: &[u8],
        onto: Onto<'_>,
    ) -> anyhow::Result<()> {
        let own = uri.contains("/.AppData/");
        it_is_time(uri, |at| match at {
            At::Saving(end) => !own && uri.ends_with(end),
            At::Noting => own && uri.contains("/Library/Trash/"),
            At::HasSaved(_) | At::HasRead(_) => false,
        });
        let saved = home_store(d).write(d, a, uri, p, bytes, onto);
        it_is_time(
            uri,
            |at| matches!(at, At::HasSaved(end) if uri.ends_with(end)),
        );
        if saved.is_ok() && FULL_AFTER_SAVE.take() {
            return Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into());
        }
        saved
    }

    fn protection_key_id(&self, d: &Path, a: &ObjectAuthorityV1) -> anyhow::Result<Option<String>> {
        home_store(d).protection_key_id(d, a)
    }

    fn content_bound(
        &self,
        d: &Path,
        a: &ObjectAuthorityV1,
        uri: &str,
        p: &Path,
        key: Option<&str>,
    ) -> anyhow::Result<u64> {
        home_store(d).content_bound(d, a, uri, p, key)
    }
}

pub(super) struct Home {
    pub(super) dir: tempfile::TempDir,
    pub(super) root: String,
}

impl Home {
    pub(super) fn new(encrypted: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        crate::auth::store_test_human_principal(dir.path(), PERSON);
        let root = crate::auth::principal_localhost_root(PERSON);
        if encrypted {
            crate::auth::store_test_principal_root_protection_for(dir.path(), PERSON, &root);
        }
        Self { dir, root }
    }

    pub(super) fn uri(&self, place: &str) -> String {
        format!("{}/{place}", self.root)
    }

    pub(super) fn path(&self, place: &str) -> PathBuf {
        rooted_localhost_fs_path(self.dir.path(), &self.uri(place)).unwrap()
    }

    pub(super) fn ask(&self, mut request: Value) -> anyhow::Result<Value> {
        request["principal_id"] = json!(PERSON);
        let mut context = LibraryContext::existing(self.dir.path(), PERSON)?;
        context.store = &TwoWindows;
        let request = ObjectProviderRequest::deserialize(&request)?;
        handle_library_request_in_context(self.dir.path(), &context, request)
    }

    pub(super) fn upload(&self, place: &str, bytes: &[u8]) {
        upload(self.dir.path(), &self.uri(place), bytes);
    }

    /// What the file holds, or `None` where none is.
    pub(super) fn holds(&self, place: &str) -> Option<Vec<u8>> {
        let there = self.path(place).exists();
        there.then(|| read(self.dir.path(), &self.uri(place)))
    }

    fn names(&self, folder: &str) -> Vec<String> {
        let entries = std::fs::read_dir(self.path(folder)).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// Another window saves this at the place that the first one goes to.
    fn arrives(&self, at: At, bytes: &'static [u8]) {
        let dir = self.dir.path().to_owned();
        meanwhile(at, move |uri| upload(&dir, uri, bytes));
    }
}

/// The upload of a page, which Home does itself and not in the file helper.
fn upload(data_dir: &Path, uri: &str, bytes: &[u8]) {
    handle_library_upload_bytes(data_dir, PERSON, uri, None, None, bytes).unwrap();
}

/// Another window saves a file that is there.
fn save_again(data_dir: &Path, uri: &str, bytes: &[u8]) {
    let context = LibraryContext::existing(data_dir, PERSON).unwrap();
    let target = library_target_in_context(data_dir, &context, uri).unwrap();
    context
        .write(data_dir, uri, &target.path, bytes, false)
        .unwrap();
}

fn read(data_dir: &Path, uri: &str) -> Vec<u8> {
    let context = LibraryContext::existing(data_dir, PERSON).unwrap();
    let target = library_target_in_context(data_dir, &context, uri).unwrap();
    read_library_file_bytes_in_context(data_dir, &context, &target).unwrap()
}

fn code(error: &anyhow::Error) -> String {
    let answer = provider_error_from("library_error", error);
    answer["code"].as_str().unwrap().to_string()
}

fn came_too_late() {
    let waits = OTHER_WINDOW.with(|slot| slot.borrow_mut().take().is_some());
    assert!(!waits, "the other window did not get its turn");
}

/// A file arrives under the new name after Library found it free. It stays, the
/// old file stays, and the person is told. A second try goes to a free name.
#[test]
fn a_file_that_arrives_under_the_new_name_stays() {
    for encrypted in [false, true] {
        for op in ["rename", "move", "copy", "restore", "compress_archive"] {
            let case = format!("{op}, encrypted {encrypted}");
            let home = Home::new(encrypted);
            home.upload("Documents/old.jpg", b"old photo");
            std::fs::create_dir_all(home.path("Pictures")).unwrap();
            let mut request = json!({"op": op, "uri": home.uri("Documents/old.jpg")});
            let (folder, ours) = match op {
                "rename" => {
                    request["name"] = json!("new.jpg");
                    ("Documents", "Documents/old.jpg")
                }
                "restore" => {
                    let trash = json!({"op": "trash", "uri": request["uri"]});
                    home.ask(trash).unwrap();
                    request["uri"] = json!(home.uri(".Trash/old.jpg"));
                    ("Documents", ".Trash/old.jpg")
                }
                "compress_archive" => ("Documents", "Documents/old.jpg"),
                _ => {
                    request["target_parent_uri"] = json!(home.uri("Pictures"));
                    ("Pictures", "Documents/old.jpg")
                }
            };
            home.arrives(At::Saving(""), b"another photo");
            let refused = home.ask(request.clone()).unwrap_err();
            came_too_late();
            assert_eq!(code(&refused), "name_taken", "{case}: {refused:#}");
            assert_eq!(home.holds(ours).unwrap(), b"old photo", "{case}");
            let theirs = |home: &Home| {
                let names = home.names(folder).into_iter();
                let mut places = names.map(|name| format!("{folder}/{name}"));
                places.any(|place| home.holds(&place).unwrap() == b"another photo")
            };
            assert!(theirs(&home), "{case}: {:?}", home.names(folder));

            let before = home.names(folder).len();
            let again = home.ask(request);
            assert_eq!(again.is_ok(), op != "rename", "{case}: {again:?}");
            assert!(theirs(&home), "{case}");
            let more = usize::from(op != "rename");
            assert_eq!(home.names(folder).len(), before + more, "{case}");
        }
    }
}

/// A folder of somebody else gets the name first. The moved folder joins it
/// neither now nor when the person tries again.
#[test]
fn a_folder_that_arrives_under_the_new_name_is_not_joined() {
    for encrypted in [false, true] {
        for op in ["rename", "move", "restore"] {
            let case = format!("{op}, encrypted {encrypted}");
            let home = Home::new(encrypted);
            home.upload("Documents/tour/a.jpg", b"ours");
            let mut request = json!({"op": op, "uri": home.uri("Documents/tour")});
            let (ours, theirs) = match op {
                "rename" => {
                    request["name"] = json!("tour 2");
                    ("Documents/tour", "Documents/tour 2")
                }
                "move" => {
                    request["target_parent_uri"] = json!(home.uri("Pictures"));
                    ("Documents/tour", "Pictures/tour")
                }
                _ => {
                    let trash = json!({"op": "trash", "uri": request["uri"]});
                    home.ask(trash).unwrap();
                    request["uri"] = json!(home.uri(".Trash/tour"));
                    (".Trash/tour", "Documents/tour")
                }
            };
            let (dir, uri) = (
                home.dir.path().to_owned(),
                home.uri(&format!("{theirs}/b.jpg")),
            );
            meanwhile(At::Noting, move |_| upload(&dir, &uri, b"theirs"));
            let refused = home.ask(request.clone()).unwrap_err();
            came_too_late();
            assert_eq!(code(&refused), "name_taken", "{case}: {refused:#}");
            assert_eq!(home.names(theirs), ["b.jpg"], "{case}");
            assert_eq!(home.names(ours), ["a.jpg"], "{case}");

            let again = home.ask(request);
            assert_eq!(again.is_ok(), op != "rename", "{case}: {again:?}");
            assert_eq!(home.names(theirs), ["b.jpg"], "{case}");
            if let Ok(again) = again {
                let new = again["object"]["uri"].as_str().unwrap();
                let new = &new[home.root.len() + 1..];
                assert_eq!(home.names(new), ["a.jpg"], "{case}");
            }
        }
    }
}

/// While a folder moves file by file, a file arrives in the new one. Both stay,
/// the person reads which one it is, and the same request then ends the move.
#[test]
fn a_file_that_arrives_in_a_moving_folder_stays() {
    for op in ["rename", "copy"] {
        let home = Home::new(true);
        for name in ["a.jpg", "b.jpg", "c.jpg"] {
            home.upload(&format!("Documents/tour/{name}"), name.as_bytes());
        }
        let (request, new) = match op {
            "rename" => (json!({"name": "tour 2"}), "Documents/tour 2"),
            _ => (
                json!({"target_parent_uri": home.uri("Pictures")}),
                "Pictures/tour",
            ),
        };
        let mut request = request;
        request["op"] = json!(op);
        request["uri"] = json!(home.uri("Documents/tour"));
        home.arrives(At::Saving("/b.jpg"), b"theirs");
        let refused = home.ask(request.clone()).unwrap_err().to_string();
        came_too_late();
        let folder = new.rsplit('/').next().unwrap();
        let (done, does) = match op {
            "rename" => ("moved", "move"),
            _ => ("copied", "copy"),
        };
        assert_eq!(
            refused,
            format!(
                "A file or folder named \"b.jpg\" is already in \"{folder}\", so the rest of this \
                 folder was not {done}. Rename one of them, then {does} it again."
            )
        );
        let theirs = format!("{new}/b.jpg");
        assert_eq!(home.holds(&theirs).unwrap(), b"theirs");
        assert_eq!(home.holds("Documents/tour/b.jpg").unwrap(), b"b.jpg");
        if op == "copy" {
            continue;
        }

        home.ask(json!({"op": "rename", "uri": home.uri(&theirs), "name": "d.jpg"}))
            .unwrap();
        home.ask(request).unwrap();
        assert_eq!(home.names(new), ["a.jpg", "b.jpg", "c.jpg", "d.jpg"]);
        assert!(!home.path("Documents/tour").exists());
    }
}

/// An app or another window saves the file while it gets another name or goes to
/// Trash. What was saved last is never the one that goes.
#[test]
fn a_file_that_is_saved_again_during_a_move_keeps_what_was_saved() {
    for encrypted in [false, true] {
        for op in ["rename", "trash"] {
            let case = format!("{op}, encrypted {encrypted}");
            let (request, new) = match op {
                "rename" => (json!({"name": "b.txt"}), "Documents/b.txt"),
                _ => (json!({}), ".Trash/a.txt"),
            };
            let request = |home: &Home| {
                let mut request = request.clone();
                request["op"] = json!(op);
                request["uri"] = json!(home.uri("Documents/a.txt"));
                request
            };
            let begin = |at: At| {
                let home = Home::new(encrypted);
                home.upload("Documents/a.txt", b"first");
                let (dir, uri) = (home.dir.path().to_owned(), home.uri("Documents/a.txt"));
                meanwhile(at, move |_| save_again(&dir, &uri, b"second"));
                home
            };

            // Between its last look at the old file and the moment it takes that away.
            let home = begin(At::Saving(""));
            let refused = home.ask(request(&home)).unwrap_err();
            came_too_late();
            assert_eq!(code(&refused), "stale_revision", "{case}: {refused:#}");
            assert_eq!(home.holds("Documents/a.txt").unwrap(), b"second", "{case}");
            assert_eq!(home.holds(new), None, "{case}");
            home.ask(request(&home)).unwrap();
            assert_eq!(home.holds(new).unwrap(), b"second", "{case}");

            // Just after it was read: the later text goes along.
            let home = begin(At::HasRead("/a.txt"));
            home.ask(request(&home)).unwrap();
            came_too_late();
            assert_eq!(home.holds("Documents/a.txt"), None, "{case}");
            assert_eq!(home.holds(new).unwrap(), b"second", "{case}");
        }

        // Somebody deletes the old one: the new place holds the only one then.
        let home = Home::new(encrypted);
        home.upload("Documents/a.txt", b"first");
        let old = home.path("Documents/a.txt");
        meanwhile(At::Saving(""), move |_| std::fs::remove_file(old).unwrap());
        home.ask(json!({"op": "rename", "uri": home.uri("Documents/a.txt"), "name": "b.txt"}))
            .unwrap();
        came_too_late();
        assert_eq!(home.names("Documents"), ["b.txt"]);
        assert_eq!(home.holds("Documents/b.txt").unwrap(), b"first");
    }
}

#[test]
fn a_move_does_not_lock_the_index_twice_when_the_destination_disappears() {
    let (send, done) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let home = Home::new(true);
        let dir = home.dir.path();
        for (place, cid) in [
            ("Documents/Src/a.txt", "source"),
            ("Documents/Dst/a.txt", "old"),
        ] {
            home.upload(place, cid.as_bytes());
            let record = serde_json::from_value(json!({
                "schema": "elastos.library.publish-record/v1",
                "object_uri": home.uri(place), "cid": cid, "published_at": 1,
                "publication_id": cid, "receipt": {}, "availability": {"status": "local_pinned"}
            }))
            .unwrap();
            write_publish_record(dir, PERSON, &record).unwrap();
            assert!(cid_is_published_here(dir, cid));
        }
        let mut context = LibraryContext::existing(dir, PERSON).unwrap();
        context.store = &TwoWindows;
        let folder = |place| library_target(dir, PERSON, &home.uri(place)).unwrap();
        let from = folder("Documents/Src");
        let to = folder("Documents/Dst");
        let target = home.path("Documents/Dst/a.txt");
        meanwhile(At::HasRead("/Src/a.txt"), move |_| {
            fs::remove_file(target).unwrap()
        });
        let run = || {
            move_library_directory_in_context(
                dir,
                &context,
                &StartWalkRule::new(dir, &home.root),
                &from,
                &to,
                &mut LeftLinks::default(),
            )
        };
        let refused = run().unwrap_err();
        came_too_late();
        assert_eq!(code(&refused), "stale_revision", "{refused:#}");
        assert_eq!(home.holds("Documents/Src/a.txt").unwrap(), b"source");
        assert_eq!(home.holds("Documents/Dst/a.txt"), None);
        assert!(cid_is_published_here(dir, "source"));
        assert!(!cid_is_published_here(dir, "old"));
        run().unwrap();
        assert_eq!(home.holds("Documents/Dst/a.txt").unwrap(), b"source");
        assert!(cid_is_published_here(dir, "source"));
        assert!(!cid_is_published_here(dir, "old"));
        send.send(()).unwrap();
    });
    let result = done.recv_timeout(std::time::Duration::from_secs(45));
    assert_ne!(result, Err(std::sync::mpsc::RecvTimeoutError::Timeout));
    worker.join().unwrap();
}

/// Another window deletes the copy at the new place before the old file goes. The
/// old one is the only one then: it stays, and the same request moves it.
#[test]
fn a_file_whose_copy_is_deleted_during_a_move_stays_where_it_was() {
    for encrypted in [false, true] {
        for (op, new) in [("rename", "Documents/b.txt"), ("trash", ".Trash/a.txt")] {
            let case = format!("{op}, encrypted {encrypted}");
            let home = Home::new(encrypted);
            home.upload("Documents/a.txt", b"first");
            let copy = home.path(new);
            let end = &new[new.rfind('/').unwrap()..];
            meanwhile(At::HasSaved(end), move |_| {
                std::fs::remove_file(copy).unwrap()
            });
            let mut request = json!({"op": op, "uri": home.uri("Documents/a.txt")});
            if op == "rename" {
                request["name"] = json!("b.txt");
            }
            let refused = home.ask(request.clone()).unwrap_err();
            came_too_late();
            assert_eq!(code(&refused), "stale_revision", "{case}: {refused:#}");
            assert_eq!(home.holds("Documents/a.txt").unwrap(), b"first", "{case}");
            home.ask(request).unwrap();
            assert_eq!(home.holds(new).unwrap(), b"first", "{case}");
            assert_eq!(home.holds("Documents/a.txt"), None, "{case}");
        }
    }
}

/// Another window puts a folder where the copy was. The old file stays, and the
/// person is told that somebody was first.
#[test]
fn a_folder_in_place_of_the_copy_keeps_the_old_file() {
    for encrypted in [false, true] {
        // On retry the folder can arrive before the move checks the copy or
        // while it reads the source after finding the copy in place.
        for (finishes, during_read) in [(false, false), (true, false), (true, true)] {
            let case =
                format!("encrypted {encrypted}, finishes {finishes}, during read {during_read}");
            let home = Home::new(encrypted);
            home.upload("Documents/a.txt", b"first");
            let mut rename = json!({"op": "rename", "uri": home.uri("Documents/a.txt")});
            rename["name"] = json!("b.txt");
            if finishes {
                meanwhile(At::HasSaved("/b.txt"), |_| {
                    STOP_AFTER.with(|left| left.set(Some(0)))
                });
                home.ask(rename.clone()).unwrap_err();
                came_too_late();
                STOP_AFTER.with(|left| left.set(None));
                assert_eq!(home.holds("Documents/b.txt").unwrap(), b"first", "{case}");
            }
            let copy = home.path("Documents/b.txt");
            let replace = move |_: &str| {
                std::fs::remove_file(&copy).unwrap();
                std::fs::create_dir(copy).unwrap();
            };
            if finishes {
                meanwhile(At::HasRead("/b.txt"), move |uri| {
                    if during_read {
                        meanwhile(At::HasRead("/a.txt"), replace);
                    } else {
                        replace(uri);
                    }
                });
            } else {
                meanwhile(At::HasSaved("/b.txt"), replace);
            }
            let refused = home.ask(rename).unwrap_err();
            came_too_late();
            let told = if finishes && !during_read {
                "name_taken"
            } else {
                "stale_revision"
            };
            assert_eq!(code(&refused), told, "{case}: {refused:#}");
            assert_eq!(home.holds("Documents/a.txt").unwrap(), b"first", "{case}");
            assert!(home.path("Documents/b.txt").is_dir(), "{case}");
        }
    }
}

/// One window saves at the old place, and another deletes the copy just before
/// Library does. The person is told what happened, not of an unknown fault.
#[test]
fn a_copy_that_goes_before_library_takes_it_away_is_no_fault() {
    for encrypted in [false, true] {
        let home = Home::new(encrypted);
        home.upload("Documents/a.txt", b"first");
        let (dir, old) = (home.dir.path().to_owned(), home.uri("Documents/a.txt"));
        let copy = home.path("Documents/b.txt");
        meanwhile(At::Saving("/b.txt"), move |_| {
            save_again(&dir, &old, b"second");
            meanwhile(At::HasRead("/b.txt"), move |_| {
                std::fs::remove_file(copy).unwrap()
            });
        });
        let rename = json!({"op": "rename", "uri": home.uri("Documents/a.txt"), "name": "b.txt"});
        let refused = home.ask(rename).unwrap_err();
        came_too_late();
        assert_eq!(code(&refused), "stale_revision", "{refused:#}");
        assert_eq!(home.holds("Documents/a.txt").unwrap(), b"second");
        assert_eq!(home.holds("Documents/b.txt"), None);
    }
}

/// A restore that did not happen is forgotten. Another file that comes to the old
/// place later is not taken for its copy, also with the same content.
#[test]
fn a_file_at_the_place_of_a_refused_restore_is_not_its_copy() {
    for encrypted in [false, true] {
        let home = Home::new(encrypted);
        home.upload("Documents/a.txt", b"the same");
        let trash = json!({"op": "trash", "uri": home.uri("Documents/a.txt")});
        home.ask(trash).unwrap();
        let copy = home.path("Documents/a.txt");
        meanwhile(At::HasSaved("/a.txt"), move |_| {
            std::fs::remove_file(copy).unwrap()
        });
        let restore = json!({"op": "restore", "uri": home.uri(".Trash/a.txt")});
        let refused = home.ask(restore.clone()).unwrap_err();
        came_too_late();
        assert_eq!(code(&refused), "stale_revision", "{refused:#}");
        home.upload("Documents/a.txt", b"the same");
        home.ask(restore).unwrap();
        assert_eq!(home.names("Documents").len(), 2);
        assert!(home.names(".Trash").is_empty());
    }
}

/// So is one that first stopped and was refused when it was tried again.
#[test]
fn a_file_at_the_place_of_a_stopped_and_refused_restore_is_not_its_copy() {
    for encrypted in [false, true] {
        let home = Home::new(encrypted);
        home.upload("Documents/a.txt", b"the same");
        let trash = json!({"op": "trash", "uri": home.uri("Documents/a.txt")});
        home.ask(trash).unwrap();
        // The first restore stopped, and its copy was deleted since.
        let context = LibraryContext::existing(home.dir.path(), PERSON).unwrap();
        let in_trash = home.uri(".Trash/a.txt");
        let note = read_trash_record_in_context(home.dir.path(), &context, &in_trash);
        let mut note = note.unwrap();
        note.restored_to = Some(home.uri("Documents/a.txt"));
        write_trash_record_in_context(home.dir.path(), &context, &note).unwrap();
        let copy = home.path("Documents/a.txt");
        meanwhile(At::HasSaved("/a.txt"), move |_| {
            std::fs::remove_file(copy).unwrap()
        });
        let restore = json!({"op": "restore", "uri": in_trash});
        let refused = home.ask(restore.clone()).unwrap_err();
        came_too_late();
        assert_eq!(code(&refused), "stale_revision", "{refused:#}");
        home.upload("Documents/a.txt", b"the same");
        home.ask(restore).unwrap();
        assert_eq!(home.names("Documents").len(), 2);
        assert!(home.names(".Trash").is_empty());
    }
}

/// A restore that the disk refused put nothing there. What comes to the old place
/// later is not joined, and is not taken for the copy.
#[cfg(unix)]
#[test]
fn what_comes_to_the_place_of_a_failed_restore_stays_apart() {
    use std::os::unix::fs::PermissionsExt as _;
    for encrypted in [false, true] {
        for (item, file, later) in [
            ("a.txt", "a.txt", "a.txt"),
            ("tour", "tour/a.txt", "tour/b.txt"),
        ] {
            let case = format!("{item}, encrypted {encrypted}");
            let home = Home::new(encrypted);
            home.upload(&format!("Documents/{file}"), b"the same");
            let trash = json!({"op": "trash", "uri": home.uri(&format!("Documents/{item}"))});
            home.ask(trash).unwrap();
            let documents = home.path("Documents");
            let may_write = |mode| {
                let mode = std::fs::Permissions::from_mode(mode);
                std::fs::set_permissions(&documents, mode).unwrap();
            };
            may_write(0o500);
            let restore = json!({"op": "restore", "uri": home.uri(&format!(".Trash/{item}"))});
            let failed = home.ask(restore.clone());
            may_write(0o700);
            let failed = failed.unwrap_err();
            assert!(!somebody_was_first(&failed), "{case}: {failed:#}");
            assert!(home.names("Documents").is_empty(), "{case}");
            home.upload(&format!("Documents/{later}"), b"the same");
            home.ask(restore).unwrap();
            assert_eq!(home.names("Documents").len(), 2, "{case}");
            assert!(home.names(".Trash").is_empty(), "{case}");
        }
    }
}

/// A rename that stopped and then met another file at the new name is forgotten
/// too: a later file with the same content stays beside the old one.
#[test]
fn a_file_at_the_place_of_a_stopped_and_refused_rename_is_not_its_copy() {
    for encrypted in [false, true] {
        let home = Home::new(encrypted);
        home.upload("Documents/a.txt", b"the same");
        let context = LibraryContext::existing(home.dir.path(), PERSON).unwrap();
        let old = home.uri("Documents/a.txt");
        let from = library_target_in_context(home.dir.path(), &context, &old).unwrap();
        let note = move_note(home.dir.path(), &context, &from).unwrap();
        let mut note = note.unwrap();
        note.restored_to = Some(home.uri("Documents/b.txt"));
        write_trash_record_in_context(home.dir.path(), &context, &note).unwrap();
        let rename = json!({"op": "rename", "uri": old, "name": "b.txt"});
        for there in [b"another".as_slice(), b"the same"] {
            home.upload("Documents/b.txt", there);
            let refused = home.ask(rename.clone()).unwrap_err();
            assert_eq!(code(&refused), "name_taken", "{refused:#}");
            assert_eq!(home.holds("Documents/a.txt").unwrap(), b"the same");
            assert_eq!(home.holds("Documents/b.txt").unwrap(), there);
            std::fs::remove_file(home.path("Documents/b.txt")).unwrap();
        }
    }
}

/// Home stops after `steps` more reaches for a file of this request.
fn stops_after(home: &Home, request: &Value, steps: usize) {
    STOP_AFTER.with(|left| left.set(Some(steps)));
    let _ = home.ask(request.clone());
    STOP_AFTER.with(|left| left.set(None));
}

/// A restore, rename or move stopped with the file at both places. The copy is
/// deleted and another file with the same content comes to its place. Without any
/// try in between, that one stays apart, and the old one is not lost. The note
/// knows the copy after each stop. Where it does not, nothing is the copy.
#[test]
fn a_later_file_at_the_place_of_a_stopped_move_is_not_its_copy() {
    for (encrypted, noted) in [(false, true), (true, true), (false, false), (true, false)] {
        for op in ["restore", "rename", "move"] {
            let mut apart = 0;
            for steps in 0.. {
                assert!(steps < 1_000, "the {op} never ends");
                let case = format!("{op}, encrypted {encrypted}, noted {noted}, {steps}");
                let home = Home::new(encrypted);
                home.upload("Documents/a.txt", b"the same");
                let mut request = json!({"op": op, "uri": home.uri("Documents/a.txt")});
                let (old, new) = match op {
                    "restore" => {
                        home.ask(json!({"op": "trash", "uri": request["uri"]}))
                            .unwrap();
                        request["uri"] = json!(home.uri(".Trash/a.txt"));
                        (".Trash/a.txt", "Documents/a.txt")
                    }
                    "rename" => {
                        request["name"] = json!("b.txt");
                        ("Documents/a.txt", "Documents/b.txt")
                    }
                    _ => {
                        request["target_parent_uri"] = json!(home.uri("Pictures"));
                        ("Documents/a.txt", "Pictures/a.txt")
                    }
                };
                stops_after(&home, &request, steps);
                if home.holds(old).is_none() {
                    break;
                }
                let context = LibraryContext::existing(home.dir.path(), PERSON).unwrap();
                let from = home.uri(old);
                let note = read_trash_record_in_context(home.dir.path(), &context, &from);
                if home.holds(new).is_none() {
                    continue;
                }
                apart += 1;
                let mut note = note.unwrap();
                assert!(note.put_there.is_some(), "{case}");
                if !noted {
                    note.put_there = None;
                    write_trash_record_in_context(home.dir.path(), &context, &note).unwrap();
                }
                std::fs::remove_file(home.path(new)).unwrap();
                home.upload(new, b"the same");
                let answer = home.ask(request);
                assert_eq!(home.holds(new).unwrap(), b"the same", "{case}");
                if op == "rename" {
                    assert_eq!(code(&answer.unwrap_err()), "name_taken", "{case}");
                    assert_eq!(home.holds(old).unwrap(), b"the same", "{case}");
                } else {
                    answer.unwrap();
                    assert_eq!(home.holds(old), None, "{case}");
                    let folder = new.split('/').next().unwrap();
                    assert_eq!(home.names(folder).len(), 2, "{case}");
                }
            }
            assert!(apart > 0, "{op}: no stop left a copy");
        }
    }
}

/// The copy of a first stop was deleted, and a second try stopped just after it
/// saved a new one. That one is the copy now, and the third try ends the rename.
#[test]
fn a_rename_that_stopped_twice_still_ends() {
    for encrypted in [false, true] {
        let mut twice = 0;
        for steps in 0.. {
            assert!(steps < 1_000, "the rename never ends");
            let home = Home::new(encrypted);
            home.upload("Documents/a.txt", b"first");
            let old = home.uri("Documents/a.txt");
            let rename = json!({"op": "rename", "uri": old, "name": "b.txt"});
            stops_after(&home, &rename, steps);
            if home.holds("Documents/a.txt").is_none() {
                break;
            }
            if home.holds("Documents/b.txt").is_none() {
                continue;
            }
            twice += 1;
            std::fs::remove_file(home.path("Documents/b.txt")).unwrap();
            meanwhile(At::HasSaved("/b.txt"), |_| {
                STOP_AFTER.with(|left| left.set(Some(0)))
            });
            home.ask(rename.clone()).unwrap_err();
            came_too_late();
            STOP_AFTER.with(|left| left.set(None));
            assert_eq!(home.names("Documents"), ["a.txt", "b.txt"], "{steps}");
            home.ask(rename).unwrap();
            assert_eq!(home.names("Documents"), ["b.txt"], "{steps}");
            assert_eq!(home.holds("Documents/b.txt").unwrap(), b"first", "{steps}");
        }
        assert!(twice > 0, "no stop left the file at both places");
    }
}

/// The same for a folder that stopped halfway: a later folder with its name keeps
/// what it holds and gets nothing, also when its files have the same names, and on
/// a disk that does not know when a folder was made.
#[test]
fn a_later_folder_at_the_place_of_a_stopped_move_is_not_joined() {
    for (op, unknown) in [
        ("restore", false),
        ("rename", false),
        ("restore", true),
        ("rename", true),
    ] {
        moving::DISK_KNOWS_NO_BIRTH.set(unknown);
        for later in ["a.txt", "b.txt"] {
            let mut apart = 0;
            for steps in 0.. {
                assert!(steps < 1_000, "the {op} never ends");
                let case = format!("{op}, {later}, unknown {unknown}, {steps}");
                let home = Home::new(false);
                home.upload("Documents/tour/a.txt", b"the same");
                home.upload("Documents/tour/c.txt", b"another");
                let mut request = json!({"op": op, "uri": home.uri("Documents/tour")});
                let (old, new) = match op {
                    "restore" => {
                        home.ask(json!({"op": "trash", "uri": request["uri"]}))
                            .unwrap();
                        request["uri"] = json!(home.uri(".Trash/tour"));
                        (".Trash/tour", "Documents/tour")
                    }
                    _ => {
                        request["name"] = json!("tour 2025");
                        ("Documents/tour", "Documents/tour 2025")
                    }
                };
                stops_after(&home, &request, steps);
                if !home.path(old).exists() {
                    break;
                }
                if !home.path(new).exists() {
                    continue;
                }
                apart += 1;
                let left = home.names(old);
                std::fs::remove_dir_all(home.path(new)).unwrap();
                home.upload(&format!("{new}/{later}"), b"the same");
                let answer = home.ask(request);
                assert_eq!(home.names(new), [later], "{case}");
                if op == "rename" {
                    assert_eq!(code(&answer.unwrap_err()), "name_taken", "{case}");
                    assert_eq!(home.names(old), left, "{case}");
                } else {
                    let answer = answer.unwrap();
                    assert_eq!(answer["stopped_in"], json!([home.uri(new)]), "{case}");
                    let uri = answer["object"]["uri"].clone();
                    let place = uri.as_str().unwrap()[home.root.len() + 1..].to_string();
                    assert_ne!(place, new, "{case}");
                    assert_eq!(home.names(&place), left, "{case}");
                }
            }
            assert!(apart > 0, "{op}: no stop left a folder at the new place");
        }
    }
}

/// A try to restore, rename or move a folder stopped, once or twice, and the next
/// one goes on in another folder: the disk does not know when a folder was made, or
/// the person chose another place. In the folders that the answer names is everything.
/// Where the disk does not know a folder again, a rename or move names no other one.
#[cfg(unix)]
#[test]
fn a_move_that_goes_on_elsewhere_says_where_else_to_look() {
    for (op, unknown) in [
        ("restore", false),
        ("rename", false),
        ("move", false),
        ("restore", true),
        ("rename", true),
        ("move", true),
    ] {
        moving::DISK_KNOWS_NO_BIRTH.set(unknown);
        let mut most_places = 0;
        for second_stop in [None, Some(6), Some(12), Some(18), Some(24), Some(30)] {
            for steps in 0.. {
                assert!(steps < 1_000, "the {op} never ends");
                let case = format!("{op}, unknown {unknown}, {steps}, {second_stop:?}");
                let home = Home::new(false);
                home.upload("Documents/tour/a.txt", b"one");
                home.upload("Documents/tour/c.txt", b"another");
                std::os::unix::fs::symlink("a.txt", home.path("Documents/tour/way")).unwrap();
                // As the Runtime does it: the links come along after the files.
                let ask = |mut request: Value| {
                    request["principal_id"] = json!(PERSON);
                    let request = ObjectProviderRequest::deserialize(&request).unwrap();
                    handle_library_request(home.dir.path(), request)
                };
                let mut uri = home.uri("Documents/tour");
                if op == "restore" {
                    ask(json!({"op": "trash", "uri": uri})).unwrap();
                    uri = home.uri(".Trash/tour");
                }
                let request = |place: &str| match op {
                    "restore" => json!({"op": op, "uri": uri}),
                    "rename" => json!({"op": op, "uri": uri, "name": format!("tour {place}")}),
                    _ => json!({"op": op, "uri": uri, "target_parent_uri": home.uri(place)}),
                };
                let old = home.path(&uri[home.root.len() + 1..]);
                let stops_in = |place: &str, steps: usize| {
                    STOP_AFTER.with(|left| left.set(Some(steps)));
                    let _ = ask(request(place));
                    STOP_AFTER.with(|left| left.set(None));
                };
                stops_in("Pictures", steps);
                if !old.exists() {
                    break;
                }
                if let Some(steps) = second_stop {
                    stops_in("Music", steps);
                    if !old.exists() {
                        continue;
                    }
                }
                let answer = ask(request("Videos")).unwrap();
                assert!(!old.exists(), "{case}");
                let mut places = vec![answer["object"]["uri"].clone()];
                places.extend(answer["stopped_in"].as_array().cloned().unwrap_or_default());
                most_places = most_places.max(places.len());
                if unknown && op != "restore" {
                    assert_eq!(answer["stopped_in"], Value::Null, "{case}");
                    // Not named, and nothing of it is lost.
                    places.extend(["Pictures", "Music"].map(|place| match op {
                        "rename" => json!(home.uri(&format!("Documents/tour {place}"))),
                        _ => json!(home.uri(&format!("{place}/tour"))),
                    }));
                }
                let mut found = Vec::new();
                for place in &places {
                    let place = &place.as_str().unwrap()[home.root.len() + 1..];
                    // A stop may come before the folder was made.
                    if home.path(place).exists() {
                        found.extend(home.names(place));
                    }
                }
                // A stop after a file was saved and before the old one went leaves two.
                found.sort();
                found.dedup();
                assert_eq!(found, ["a.txt", "c.txt", "way"], "{case}: {places:?}");
            }
        }
        let goes_on_elsewhere = unknown == (op == "restore");
        assert_eq!(
            most_places,
            if goes_on_elsewhere { 3 } else { 1 },
            "{op}, unknown {unknown}"
        );
    }
}

/// A rename or move ended, but its note could not be taken away. Another file or
/// folder with the old name is moved later: nothing of that one was stopped before.
#[cfg(unix)]
#[test]
fn a_note_that_stayed_tells_nothing_of_a_later_one_with_the_name() {
    use std::os::unix::fs::PermissionsExt as _;
    for (op, unknown) in [
        ("rename", false),
        ("move", false),
        ("rename", true),
        ("move", true),
    ] {
        moving::DISK_KNOWS_NO_BIRTH.set(unknown);
        for (item, file) in [("a.txt", "a.txt"), ("tour", "tour/a.txt")] {
            let case = format!("{op}, unknown {unknown}, {item}");
            let home = Home::new(false);
            let old = home.uri(&format!("Documents/{item}"));
            let request = |place: &str| match op {
                "rename" => json!({"op": op, "uri": old, "name": format!("{place} {item}")}),
                _ => json!({"op": op, "uri": old, "target_parent_uri": home.uri(place)}),
            };
            let note =
                rooted_localhost_fs_path(home.dir.path(), &trash_record_uri(&home.root, &old));
            let note = note.unwrap();
            let notes = note.parent().unwrap().to_owned();
            let may_write = |notes: &Path, mode| {
                let mode = std::fs::Permissions::from_mode(mode);
                std::fs::set_permissions(notes, mode).unwrap();
            };
            home.upload(&format!("Documents/{file}"), b"one");
            let locked = notes.clone();
            meanwhile(At::HasSaved("a.txt"), move |_| may_write(&locked, 0o500));
            let first = home.ask(request("Pictures"));
            may_write(&notes, 0o700);
            came_too_late();
            assert_eq!(first.unwrap()["stopped_in"], Value::Null, "{case}");
            assert!(note.exists(), "{case}: the note was taken away");

            home.upload(&format!("Documents/{file}"), b"another");
            let second = home.ask(request("Music")).unwrap();
            assert_eq!(second["stopped_in"], Value::Null, "{case}");
            assert!(!note.exists(), "{case}");
        }
    }
}

/// Two other windows save: one at the old place, one at the new place. Both stay.
#[test]
fn what_was_saved_at_both_places_during_a_move_stays() {
    for encrypted in [false, true] {
        let home = Home::new(encrypted);
        home.upload("Documents/a.txt", b"first");
        let (old, new) = (home.uri("Documents/a.txt"), home.uri("Documents/b.txt"));
        let dir = home.dir.path().to_owned();
        meanwhile(At::Saving("/b.txt"), move |_| {
            save_again(&dir, &old, b"second");
            meanwhile(At::HasSaved("/b.txt"), move |_| {
                save_again(&dir, &new, b"third")
            });
        });
        let rename = json!({"op": "rename", "uri": home.uri("Documents/a.txt"), "name": "b.txt"});
        let refused = home.ask(rename).unwrap_err();
        came_too_late();
        assert_eq!(code(&refused), "stale_revision", "{refused:#}");
        assert_eq!(home.holds("Documents/a.txt").unwrap(), b"second");
        assert_eq!(home.holds("Documents/b.txt").unwrap(), b"third");
    }
}

/// Another window does the same each time, up to `left` times.
fn each_time(at: fn() -> At, left: usize, other: impl Fn(&str) + 'static) {
    if left > 0 {
        meanwhile(at(), move |uri| {
            other(uri);
            each_time(at, left - 1, other);
        });
    }
}

/// An app saves the file each time Library has read it. The person is told, and
/// everybody else who waits for Library has their turn.
#[test]
fn a_file_that_is_saved_without_end_does_not_hold_up_a_move() {
    for encrypted in [false, true] {
        let home = Home::new(encrypted);
        home.upload("Documents/a.txt", b"first");
        let (dir, uri) = (home.dir.path().to_owned(), home.uri("Documents/a.txt"));
        let saves = move |_: &str| save_again(&dir, &uri, b"again");
        each_time(|| At::HasRead("/a.txt"), 40, saves);
        let rename = json!({"op": "rename", "uri": home.uri("Documents/a.txt"), "name": "b.txt"});
        let refused = home.ask(rename.clone()).unwrap_err();
        assert_eq!(code(&refused), "stale_revision", "{refused:#}");
        assert_eq!(home.names("Documents"), ["a.txt"]);
        assert_eq!(home.holds("Documents/a.txt").unwrap(), b"again");
        let still_saves = OTHER_WINDOW.with(|slot| slot.borrow_mut().take());
        assert!(still_saves.is_some());
        home.ask(rename).unwrap();
        assert_eq!(home.holds("Documents/b.txt").unwrap(), b"again");
    }
}

/// The same for each free name that an unpacked file is about to get.
#[test]
fn names_that_are_taken_without_end_do_not_hold_up_an_archive() {
    let home = Home::new(true);
    home.upload("Documents/photo.jpg", b"packed");
    let packed = json!({"op": "compress_archive", "uri": home.uri("Documents/photo.jpg")});
    let packed = home.ask(packed).unwrap()["object"]["uri"].clone();
    std::fs::create_dir_all(home.path("Pictures")).unwrap();
    let dir = home.dir.path().to_owned();
    each_time(
        || At::Saving(""),
        40,
        move |uri| upload(&dir, uri, b"theirs"),
    );
    let unpack = json!({
        "op": "archive_extract_entries", "uri": packed, "entries": ["photo.jpg"],
        "destination_uri": home.uri("Pictures"), "conflict_policy": "keep_both",
    });
    let refused = home.ask(unpack.clone()).unwrap_err();
    assert_eq!(code(&refused), "name_taken", "{refused:#}");
    for name in home.names("Pictures") {
        let theirs = home.holds(&format!("Pictures/{name}"));
        assert_eq!(theirs.unwrap(), b"theirs", "{name}");
    }
    let still_saves = OTHER_WINDOW.with(|slot| slot.borrow_mut().take());
    assert!(still_saves.is_some());
    home.ask(unpack).unwrap();
}

/// Files from before the encryption are encrypted when they are read. That is no
/// change of somebody else.
#[test]
fn an_older_file_that_is_encrypted_on_the_way_moves_at_once() {
    let home = Home::new(true);
    std::fs::create_dir_all(home.path("Documents")).unwrap();
    std::fs::write(home.path("Documents/a.txt"), b"from before").unwrap();
    home.ask(json!({"op": "rename", "uri": home.uri("Documents/a.txt"), "name": "b.txt"}))
        .unwrap();
    assert_eq!(home.names("Documents"), ["b.txt"]);
    assert_eq!(home.holds("Documents/b.txt").unwrap(), b"from before");
}

/// Whether "PHOTO.jpg" and "photo.jpg", or two spellings of one accent, are the
/// same name is up to the disk. No file is lost on either kind.
#[test]
fn a_name_in_other_letters_replaces_nothing_on_any_disk() {
    for encrypted in [false, true] {
        for (asked, arrives) in [("photo.jpg", "PHOTO.jpg"), ("é.jpg", "e\u{301}.jpg")] {
            for op in ["rename", "move", "restore"] {
                let case = format!("{op} to {asked:?}, encrypted {encrypted}");
                let home = Home::new(encrypted);
                let old = match op {
                    "rename" => "Documents/old.jpg".to_string(),
                    _ => format!("Documents/{asked}"),
                };
                home.upload(&old, b"ours");
                let mut request = json!({"op": op, "uri": home.uri(&old)});
                let folder = match op {
                    "rename" => {
                        request["name"] = json!(asked);
                        "Documents"
                    }
                    "move" => {
                        request["target_parent_uri"] = json!(home.uri("Pictures"));
                        "Pictures"
                    }
                    _ => {
                        let trash = json!({"op": "trash", "uri": request["uri"]});
                        let trashed = home.ask(trash).unwrap();
                        request["uri"] = trashed["object"]["uri"].clone();
                        "Documents"
                    }
                };
                let theirs = home.uri(&format!("{folder}/{arrives}"));
                let dir = home.dir.path().to_owned();
                let there = theirs.clone();
                meanwhile(At::Saving(""), move |_| upload(&dir, &there, b"theirs"));
                let done = home.ask(request.clone());
                came_too_late();
                assert_eq!(read(home.dir.path(), &theirs), b"theirs", "{case}");
                let both = home.names(folder).iter().any(|name| name == asked);
                assert_eq!(done.is_ok(), both, "{case}: {done:?}");
                if done.is_err() {
                    let from = request["uri"].as_str().unwrap();
                    assert_eq!(read(home.dir.path(), from), b"ours", "{case}");
                }
            }
        }
    }
}

/// The person chose what happens to a name that is there. That also counts for a
/// file that comes while the archive is unpacked.
#[test]
fn a_file_that_arrives_while_an_archive_is_unpacked_stays() {
    for encrypted in [false, true] {
        for policy in ["keep_both", "skip"] {
            let case = format!("{policy}, encrypted {encrypted}");
            let home = Home::new(encrypted);
            home.upload("Documents/photo.jpg", b"packed");
            let packed = json!({"op": "compress_archive", "uri": home.uri("Documents/photo.jpg")});
            let packed = home.ask(packed).unwrap()["object"]["uri"].clone();
            std::fs::create_dir_all(home.path("Pictures")).unwrap();
            home.arrives(At::Saving("/photo.jpg"), b"theirs");
            let answer = home
                .ask(json!({
                    "op": "archive_extract_entries", "uri": packed, "entries": ["photo.jpg"],
                    "destination_uri": home.uri("Pictures"), "conflict_policy": policy,
                }))
                .unwrap();
            came_too_late();
            assert_eq!(
                home.holds("Pictures/photo.jpg").unwrap(),
                b"theirs",
                "{case}"
            );
            let written = answer["written"].as_array().unwrap();
            assert_eq!(written.len(), usize::from(policy == "keep_both"), "{case}");
            assert_eq!(home.names("Pictures").len(), 1 + written.len(), "{case}");

            // The whole archive goes into a new folder, and somebody saves there.
            home.arrives(At::Saving("/photo.jpg"), b"theirs");
            let whole = json!({"op": "extract_archive", "uri": packed});
            let refused = home.ask(whole).unwrap_err().to_string();
            came_too_late();
            assert!(
                refused.starts_with(
                    "Extraction stopped: A file or folder named \"photo.jpg\" is already in "
                ),
                "{refused}"
            );
            let folder = home.names("Documents").into_iter();
            let mut folder = folder.filter(|name| home.path(&format!("Documents/{name}")).is_dir());
            let folder = format!("Documents/{}/photo.jpg", folder.next().unwrap());
            assert_eq!(home.holds(&folder).unwrap(), b"theirs", "{case}");
        }
    }
}

/// A Space that takes its time between the look and the answer. As the real one
/// it knows each object by an id of its own (webspace-provider/tests/process.rs).
#[derive(Default)]
struct SlowSpace(std::sync::Mutex<SpaceFiles>);

#[derive(Default)]
struct SpaceFiles {
    made: usize,
    disk_full: bool,
    /// The id and the content of each file, by its address.
    files: BTreeMap<String, (String, Value)>,
}

impl SlowSpace {
    fn holds(&self, uri: &str) -> Option<Value> {
        let space = self.0.lock().unwrap();
        space.files.get(uri).map(|(_, content)| content.clone())
    }

    fn answer(&self, request: &Value) -> Value {
        let path = request["path"].as_str().unwrap();
        let SpaceFiles {
            made,
            disk_full,
            files,
        } = &mut *self.0.lock().unwrap();
        let there = files.get(path).map(|(id, _)| id.clone());
        let changes = matches!(request["op"].as_str(), Some("write" | "delete"));
        if changes && *disk_full {
            return json!({"status": "error", "code": "disk_full", "message": "full"});
        }
        if changes && request["create_only"] == true && there.is_some() {
            return json!({"status": "error", "code": "name_taken"});
        }
        if changes && request["if_object"].is_string() && request["if_object"] != json!(there) {
            return json!({"status": "error", "code": "stale_object"});
        }
        let data = match request["op"].as_str().unwrap() {
            "write" => {
                *made += 1;
                let file = (format!("object:{made}"), request["content"].clone());
                files.insert(path.to_string(), file);
                json!({})
            }
            "delete" => {
                assert_eq!(request["recursive"], false);
                files.remove(path);
                json!({})
            }
            _ => json!({
                "path": path, "is_file": true, "is_dir": false, "size": 5,
                "object_id": there, "readonly": false,
            }),
        };
        json!({"status": "ok", "data": data})
    }
}

#[async_trait::async_trait]
impl Provider for SlowSpace {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("not used".into()))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["webspace"]
    }

    fn name(&self) -> &'static str {
        "slow-space"
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        let answer = self.answer(request);
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        Ok(answer)
    }
}

async fn slow_space() -> (ProviderRegistry, Arc<SlowSpace>) {
    let registry = ProviderRegistry::new();
    let space = Arc::new(SlowSpace::default());
    crate::provider_claims::replace_builtin(&registry, "test", space.clone())
        .await
        .unwrap();
    (registry, space)
}

/// Two windows upload a file with one name to a Space at the same moment.
#[tokio::test]
async fn two_new_files_with_one_name_in_a_space_do_not_replace_each_other() {
    let (registry, space) = slow_space().await;
    let uri = "localhost://WebSpaces/Team/plan.txt";
    let (first, second) = tokio::join!(
        webspace_write_bytes(&registry, uri, b"first", true, None),
        webspace_write_bytes(&registry, uri, b"second", true, None),
    );
    first.unwrap();
    assert_eq!(code(&second.unwrap_err()), "name_taken");
    assert_eq!(space.holds(uri).unwrap(), json!(b"first"));
}

/// The disk fills while a Space saves an upload. Library waits for room, and the
/// same upload goes through when there is some.
#[tokio::test]
async fn an_upload_to_a_space_waits_for_room_on_the_disk() {
    let home = tempfile::tempdir().unwrap();
    let (registry, space) = slow_space().await;
    let registry = Arc::new(registry);
    let uri = "localhost://WebSpaces/Team/plan.txt";
    let upload = || {
        let registry = registry.clone();
        handle_library_upload_bytes_runtime(home.path(), registry, PERSON, uri, None, None, b"plan")
    };
    space.0.lock().unwrap().disk_full = true;
    let refused = upload_refusal(&upload().await.unwrap_err());
    assert_eq!(refused["code"], "not_enough_space", "{refused}");
    assert_eq!(refused["message"], FULL_DISK_MESSAGE);
    space.0.lock().unwrap().disk_full = false;
    upload().await.unwrap();
    assert_eq!(space.holds(uri).unwrap(), json!(b"plan"));
}

/// A question about a file of a Space is open in one window while another one
/// saves over that file, before the answer or just while it is carried out.
#[tokio::test]
async fn a_yes_to_an_older_file_of_a_space_changes_no_later_one() {
    let home = tempfile::tempdir().unwrap();
    let (registry, space) = slow_space().await;
    let uri = "localhost://WebSpaces/Team/plan.txt";
    let other = |bytes: &'static [u8]| webspace_write_bytes(&registry, uri, bytes, false, None);
    let ask = |mut request: Value, shown: &str| {
        request["principal_id"] = json!(PERSON);
        request["uri"] = json!(uri);
        request["if_revision"] = json!(shown);
        let request = serde_json::from_value(request).unwrap();
        handle_library_webspace_request(home.path(), &registry, request)
    };
    let shown = || async {
        let object = webspace_stat_object(home.path(), &registry, uri).await;
        object.unwrap().revision
    };
    let save = json!({"op": "write", "data": "b2xkZXI="});
    for request in [json!({"op": "delete_permanently"}), save] {
        other(b"first").await.unwrap();
        let old = shown().await;
        other(b"later").await.unwrap();
        let refused = ask(request.clone(), &old).await.unwrap_err();
        assert_eq!(code(&refused), "stale_revision", "{request}: {refused:#}");
        assert_eq!(space.holds(uri).unwrap(), json!(b"later"), "{request}");

        let now = shown().await;
        let (refused, saved) = tokio::join!(ask(request.clone(), &now), other(b"again"));
        saved.unwrap();
        assert_eq!(code(&refused.unwrap_err()), "stale_revision", "{request}");
        assert_eq!(space.holds(uri).unwrap(), json!(b"again"), "{request}");

        ask(request.clone(), &shown().await).await.unwrap();
        assert_ne!(space.holds(uri), Some(json!(b"again")), "{request}");
    }
}

/// A window still shows an item of Trash that is gone. Another item with the same
/// name and content is there now, and only a window that shows that one deletes it.
#[test]
fn an_old_window_deletes_no_later_item_with_the_same_content() {
    for encrypted in [false, true] {
        for item in ["photo.jpg", "tour"] {
            let case = format!("{item}, encrypted {encrypted}");
            let home = Home::new(encrypted);
            let file = match item {
                "tour" => "Documents/tour/photo.jpg",
                _ => "Documents/photo.jpg",
            };
            let place = home.uri(&format!(".Trash/{item}"));
            let to_trash = || {
                home.upload(file, b"the same photo");
                let trash = json!({"op": "trash", "uri": home.uri(&format!("Documents/{item}"))});
                let told = home.ask(trash).unwrap()["object"].clone();
                assert_eq!(told["uri"], place, "{case}");
                // The list says the same, also when it knows the file from before.
                for later in [0, 10, 10] {
                    listed_files::later_for_test(std::time::Duration::from_secs(later));
                    let list = json!({"op": "list", "uri": home.uri(".Trash")});
                    let listed = home.ask(list).unwrap()["objects"][0].clone();
                    assert_eq!(listed["revision"], told["revision"], "{case}");
                }
                told["revision"].clone()
            };
            let delete = |revision: &Value| {
                let gone = json!({"op": "delete_permanently", "uri": place});
                let mut gone = gone;
                gone["if_revision"] = revision.clone();
                home.ask(gone)
            };
            let old = to_trash();
            delete(&old).unwrap();
            let new = to_trash();
            let refused = delete(&old).unwrap_err();
            assert_eq!(code(&refused), "stale_revision", "{case}: {refused:#}");
            let inner = file.strip_prefix("Documents/").unwrap();
            let photo = home.path(&format!(".Trash/{inner}"));
            assert!(photo.exists(), "{case}");
            let restore = json!({"op": "restore", "uri": place, "if_revision": old});
            assert_eq!(
                code(&home.ask(restore).unwrap_err()),
                "stale_revision",
                "{case}"
            );
            delete(&new).unwrap();
            assert!(!photo.exists(), "{case}");
        }
    }
}

/// A disk may give the number and the time of a deleted file to the next one. The
/// later item in Trash is another one then too, and so is what a folder holds.
#[test]
fn an_old_window_deletes_no_later_item_that_the_disk_calls_the_same() {
    for encrypted in [false, true] {
        for (item, file) in [("photo.jpg", "photo.jpg"), ("tour", "tour/photo.jpg")] {
            let case = format!("{item}, encrypted {encrypted}");
            let home = Home::new(encrypted);
            let to_trash = || {
                home.upload(&format!("Documents/{file}"), b"the same photo");
                let trash = json!({"op": "trash", "uri": home.uri(&format!("Documents/{item}"))});
                home.ask(trash).unwrap();
            };
            let revision = |place: &str| {
                let object = home.ask(json!({"op": "stat", "uri": home.uri(place)}));
                object.unwrap()["object"]["revision"].clone()
            };
            let places = [format!(".Trash/{file}"), format!(".Trash/{item}")];
            to_trash();
            let old = places.each_ref().map(|place| revision(place));
            // The very same file or folder stands for one with the same number.
            let (there, aside) = (home.path(&places[1]), home.dir.path().join("aside"));
            std::fs::rename(&there, &aside).unwrap();
            to_trash();
            match there.is_dir() {
                true => std::fs::remove_dir_all(&there).unwrap(),
                false => std::fs::remove_file(&there).unwrap(),
            }
            std::fs::rename(&aside, &there).unwrap();
            for (place, old) in places.iter().zip(old) {
                let mut gone = json!({"op": "delete_permanently", "uri": home.uri(place)});
                gone["if_revision"] = old;
                let refused = home.ask(gone).unwrap_err();
                assert_eq!(code(&refused), "stale_revision", "{case}: {refused:#}");
                assert!(home.path(&places[0]).exists(), "{case}");
            }
            let mut gone = json!({"op": "delete_permanently", "uri": home.uri(&places[1])});
            gone["if_revision"] = revision(&places[1]);
            home.ask(gone).unwrap();
            assert!(home.names(".Trash").is_empty(), "{case}");
        }
    }
}

/// The same for a link, which says the same as the earlier one with its name.
#[cfg(unix)]
#[test]
fn an_old_window_deletes_no_later_link_that_says_the_same() {
    let home = Home::new(false);
    let ask = |mut request: Value| {
        request["principal_id"] = json!(PERSON);
        let request = ObjectProviderRequest::deserialize(&request).unwrap();
        handle_library_request(home.dir.path(), request)
    };
    let (way, place) = (home.path("Documents/way"), home.uri(".Trash/way"));
    std::fs::create_dir_all(way.parent().unwrap()).unwrap();
    let to_trash = || {
        // Some disks count the time of a change in steps of a few milliseconds.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::os::unix::fs::symlink("../theirs", &way).unwrap();
        let trash = json!({"op": "trash", "uri": home.uri("Documents/way")});
        let told = ask(trash).unwrap()["object"].clone();
        assert_eq!(told["uri"], place);
        let listed = ask(json!({"op": "list", "uri": home.uri(".Trash")})).unwrap();
        assert_eq!(listed["objects"][0]["revision"], told["revision"]);
        told["revision"].clone()
    };
    let act =
        |op: &str, revision: &Value| ask(json!({"op": op, "uri": place, "if_revision": revision}));
    let old = to_trash();
    act("delete_permanently", &old).unwrap();
    let new = to_trash();
    for op in ["delete_permanently", "restore"] {
        let refused = act(op, &old).unwrap_err();
        assert_eq!(code(&refused), "stale_revision", "{op}: {refused:#}");
        assert_eq!(home.names(".Trash"), ["way"], "{op}");
    }
    act("restore", &new).unwrap();
    assert!(way.is_symlink());
    assert!(home.names(".Trash").is_empty());
}

/// The very same link stands for a later one that the disk calls the same. The
/// answer to the delete and the list still say one revision.
#[cfg(unix)]
#[test]
fn an_old_window_deletes_no_later_link_that_the_disk_calls_the_same() {
    for (item, below) in [("way", ""), ("tour", "/way")] {
        let home = Home::new(false);
        let ask = |mut request: Value| {
            request["principal_id"] = json!(PERSON);
            let request = ObjectProviderRequest::deserialize(&request).unwrap();
            handle_library_request(home.dir.path(), request)
        };
        let place = format!(".Trash/{item}{below}");
        let revision = || {
            let object = ask(json!({"op": "stat", "uri": home.uri(&place)})).unwrap();
            object["object"]["revision"].clone()
        };
        let to_trash = || {
            let way = home.path(&format!("Documents/{item}{below}"));
            std::fs::create_dir_all(way.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink("../theirs", way).unwrap();
            let trash = json!({"op": "trash", "uri": home.uri(&format!("Documents/{item}"))});
            let told = ask(trash).unwrap();
            if below.is_empty() {
                assert_eq!(told["object"]["revision"], revision());
            }
        };
        to_trash();
        let old = revision();
        let there = home.path(&format!(".Trash/{item}"));
        let aside = home.dir.path().join("aside");
        std::fs::rename(&there, &aside).unwrap();
        to_trash();
        match below.is_empty() {
            true => std::fs::remove_file(&there).unwrap(),
            false => std::fs::remove_dir_all(&there).unwrap(),
        }
        std::fs::rename(&aside, &there).unwrap();
        for op in ["delete_permanently", "restore"] {
            let request = json!({"op": op, "uri": home.uri(&place), "if_revision": old});
            let refused = ask(request).unwrap_err();
            assert_eq!(
                code(&refused),
                "stale_revision",
                "{place}, {op}: {refused:#}"
            );
            assert!(home.path(&place).is_symlink(), "{place}, {op}");
        }
        let gone = json!({
            "op": "delete_permanently", "uri": home.uri(&place), "if_revision": revision(),
        });
        ask(gone).unwrap();
        assert!(!home.path(&place).is_symlink(), "{place}");
    }
}

/// Empty Trash was asked while two items lay there. What another window put there
/// before the yes was in no question, also under the name of one of the two.
#[test]
fn a_yes_to_empty_trash_covers_what_lay_there_when_it_was_asked() {
    for encrypted in [false, true] {
        for later in ["Documents/work.txt", "Documents/photo.jpg"] {
            let case = format!("{later}, encrypted {encrypted}");
            let home = Home::new(encrypted);
            let to_trash = |place: &str, bytes: &[u8]| {
                home.upload(place, bytes);
                home.ask(json!({"op": "trash", "uri": home.uri(place)}))
                    .unwrap();
            };
            let shown = || {
                let trash = json!({"op": "stat", "uri": home.uri(".Trash")});
                home.ask(trash).unwrap()["object"]["revision"].clone()
            };
            let empty =
                |shown: &Value| home.ask(json!({"op": "empty_trash", "if_revision": shown}));
            to_trash("Documents/photo.jpg", b"photo");
            to_trash("Documents/tour.txt", b"notes");
            let old = shown();
            assert_eq!(old, shown(), "{case}");
            if later.ends_with("photo.jpg") {
                let gone = home.uri(".Trash/photo.jpg");
                home.ask(json!({"op": "delete_permanently", "uri": gone}))
                    .unwrap();
            }
            to_trash(later, b"other");
            let refused = empty(&old).unwrap_err();
            assert_eq!(code(&refused), "stale_revision", "{case}: {refused:#}");
            let place = later.replace("Documents", ".Trash");
            assert_eq!(home.holds(&place).unwrap(), b"other", "{case}");
            assert_eq!(home.holds(".Trash/tour.txt").unwrap(), b"notes", "{case}");

            assert!(empty(&shown()).is_ok(), "{case}");
            assert!(home.names(".Trash").is_empty(), "{case}");
        }
    }
}

/// The disk may give a later item the number, the time and the size of the one
/// that lay in Trash when the person was asked. It is another one all the same.
#[test]
fn a_yes_to_empty_trash_takes_no_later_item_that_the_disk_calls_the_same() {
    for encrypted in [false, true] {
        let case = format!("encrypted {encrypted}");
        let home = Home::new(encrypted);
        let to_trash = || {
            home.upload("Documents/photo.jpg", b"the same photo");
            let trash = json!({"op": "trash", "uri": home.uri("Documents/photo.jpg")});
            home.ask(trash).unwrap();
        };
        let shown = || {
            let trash = json!({"op": "stat", "uri": home.uri(".Trash")});
            home.ask(trash).unwrap()["object"]["revision"].clone()
        };
        let empty = |shown: &Value| home.ask(json!({"op": "empty_trash", "if_revision": shown}));
        to_trash();
        let old = shown();
        // The very same file stands for one with the same number.
        let there = home.path(".Trash/photo.jpg");
        let aside = home.dir.path().join("aside");
        std::fs::rename(&there, &aside).unwrap();
        to_trash();
        std::fs::remove_file(&there).unwrap();
        std::fs::rename(&aside, &there).unwrap();
        let refused = empty(&old).unwrap_err();
        assert_eq!(code(&refused), "stale_revision", "{case}: {refused:#}");
        assert!(there.exists(), "{case}");
        empty(&shown()).unwrap();
        assert!(home.names(".Trash").is_empty(), "{case}");
    }
}

#[test]
fn upload_refusals_use_library_messages_for_local_faults() {
    let path = anyhow!("failed to read \"/data/Users/abc/Documents/report.pdf\"");
    let raw = anyhow::Error::from(std::io::Error::other("write failed"));
    for error in [path, raw] {
        assert_eq!(
            upload_refusal(&error),
            provider_error("library_error", LIBRARY_INTERNAL_ERROR_MESSAGE)
        );
    }
    let full = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::StorageFull));
    assert_eq!(
        upload_refusal(&full),
        provider_error("not_enough_space", FULL_DISK_MESSAGE)
    );
}

/// An item of an earlier version has a note without a number, and a note can be
/// damaged. When Home cannot read the note of a later item, it does not take that
/// for the earlier one: neither Empty Trash nor a single yes or restore gets it.
/// Empty Trash leaves it there on every yes, and one yes for this item alone works.
#[test]
fn a_yes_takes_no_later_item_whose_note_home_cannot_read() {
    const NO_NUMBER: &str = "a note without a number";
    const NO_FILE: &str = "no file to read";
    for encrypted in [false, true] {
        for (earlier, later) in [
            (NO_NUMBER, "{"),
            (NO_NUMBER, NO_FILE),
            ("{", "{ "),
            ("{", "{"),
            (NO_FILE, NO_FILE),
        ] {
            let case = format!("{earlier}, then {later}, encrypted {encrypted}");
            let home = Home::new(encrypted);
            let item = home.uri(".Trash/photo.jpg");
            let note = trash_record_uri(&home.root, &item);
            let note = rooted_localhost_fs_path(home.dir.path(), &note).unwrap();
            let to_trash = |state: &str| {
                let _ = std::fs::remove_dir(&note);
                home.upload("Documents/photo.jpg", b"the same photo");
                let trash = json!({"op": "trash", "uri": home.uri("Documents/photo.jpg")});
                home.ask(trash).unwrap();
                match state {
                    NO_NUMBER => {
                        let context = LibraryContext::existing(home.dir.path(), PERSON).unwrap();
                        let read = read_trash_record_in_context(home.dir.path(), &context, &item);
                        let mut record = read.unwrap();
                        assert!(record.folder.take().is_some());
                        write_trash_record_in_context(home.dir.path(), &context, &record).unwrap();
                    }
                    NO_FILE => {
                        std::fs::remove_file(&note).unwrap();
                        std::fs::create_dir(&note).unwrap();
                    }
                    damaged => std::fs::write(&note, damaged).unwrap(),
                }
            };
            let shown = |uri: &str| {
                let object = home.ask(json!({"op": "stat", "uri": uri})).unwrap();
                object["object"]["revision"].clone()
            };
            let trash = home.uri(".Trash");
            let requests = || {
                let (trash, item) = (shown(&trash), shown(&item));
                [
                    ("empty_trash", trash),
                    ("delete_permanently", item.clone()),
                    ("restore", item),
                ]
            };
            let ask = |(op, revision): (&str, Value)| match op {
                "empty_trash" => home.ask(json!({"op": op, "if_revision": revision})),
                _ => home.ask(json!({"op": op, "uri": item, "if_revision": revision})),
            };
            to_trash(earlier);
            let old = requests();
            // The very same file stands for one with the same number.
            let there = home.path(".Trash/photo.jpg");
            let aside = home.dir.path().join("aside");
            std::fs::rename(&there, &aside).unwrap();
            to_trash(later);
            std::fs::remove_file(&there).unwrap();
            std::fs::rename(&aside, &there).unwrap();
            for request in old {
                let op = request.0;
                let answer = ask(request);
                assert!(there.exists(), "{case}: {op}");
                assert_eq!(code(&answer.unwrap_err()), "stale_revision", "{case}: {op}");
            }
            // Nobody was told which item this is, so Empty Trash leaves it and says so.
            let listed = home.ask(json!({"op": "list", "uri": trash})).unwrap();
            assert_eq!(listed["objects"][0]["metadata"]["part"], true, "{case}");
            let [empty, single, ..] = requests();
            let emptied = ask(empty).unwrap();
            assert_eq!(
                emptied,
                json!({"deleted_count": 0, "kept": ["photo.jpg"]}),
                "{case}"
            );
            assert!(there.exists(), "{case}");
            assert_eq!(single.1, shown(&item), "{case}: the same item is the same");
            // The question for this one item gets an answer the first time.
            ask(single).unwrap();
            assert!(!note.exists(), "{case}");
            assert!(home.names(".Trash").is_empty(), "{case}");
        }
    }
}

/// A link whose note Home cannot read stays like a file does, and Library hears it
/// before it asks. A link with a note goes with the others.
#[cfg(unix)]
#[test]
fn a_link_in_trash_says_that_empty_trash_leaves_it() {
    for encrypted in [false, true] {
        let home = Home::new(encrypted);
        home.upload("Documents/a.txt", b"text");
        let item = home.uri(".Trash/way");
        let note = trash_record_uri(&home.root, &item);
        let note = rooted_localhost_fs_path(home.dir.path(), &note).unwrap();
        let trash = home.uri(".Trash");
        let listed = || {
            let listed = home.ask(json!({"op": "list", "uri": trash})).unwrap();
            let link = listed["objects"][0].clone();
            assert_eq!(
                (&link["name"], &link["kind"]),
                (&json!("way"), &json!("link"))
            );
            link
        };
        let empty = || {
            let shown = home.ask(json!({"op": "stat", "uri": trash})).unwrap();
            let revision = &shown["object"]["revision"];
            home.ask(json!({"op": "empty_trash", "if_revision": revision}))
                .unwrap()
        };
        for damaged in [true, false] {
            std::os::unix::fs::symlink("a.txt", home.path("Documents/way")).unwrap();
            home.ask(json!({"op": "trash", "uri": home.uri("Documents/way")}))
                .unwrap();
            // The helper moves no link. The Runtime does, when the helper has answered.
            std::fs::create_dir_all(home.path(".Trash")).unwrap();
            std::fs::rename(home.path("Documents/way"), home.path(".Trash/way")).unwrap();
            let before = &listed()["metadata"]["trash"]["original_uri"];
            assert_eq!(before, &json!(home.uri("Documents/way")));
            if !damaged {
                assert_eq!(listed()["metadata"].get("part"), None);
                assert_eq!(empty(), json!({"deleted_count": 1, "kept": []}));
                continue;
            }
            std::fs::write(&note, "{").unwrap();
            assert_eq!(listed()["metadata"]["part"], true, "encrypted {encrypted}");
            assert_eq!(empty(), json!({"deleted_count": 0, "kept": ["way"]}));
            let revision = &listed()["revision"];
            let single = json!({"op": "delete_permanently", "uri": item, "if_revision": revision});
            home.ask(single).unwrap();
            assert!(home.names(".Trash").is_empty());
        }
    }
}

/// There was room when an upload was looked at, and none when it was saved.
#[test]
fn an_upload_that_meets_a_full_disk_at_the_last_step_can_go_on() {
    let full = std::io::Error::from(std::io::ErrorKind::StorageFull);
    let full = anyhow::Error::from(full).context("Home could not save the file");
    assert_eq!(upload_refusal(&full)["code"], "not_enough_space");
    assert_eq!(upload_refusal(&anyhow!("other"))["code"], "library_error");
}

/// Home may stop at any moment of a rename or a move of a file. The photo is then
/// at the old place, at the new one or at both, whole each time. The same request
/// ends the move, and a later file with the old name is not taken for the old one.
#[test]
fn a_file_whose_rename_or_move_stopped_anywhere_is_there_once_again() {
    for encrypted in [false, true] {
        for op in ["rename", "move"] {
            let mut twice = 0;
            for steps in 0.. {
                assert!(steps < 1_000, "the move never ends");
                let case = format!("{op}, encrypted {encrypted}, {steps}");
                let home = Home::new(encrypted);
                home.upload("Documents/old.jpg", b"photo");
                home.upload("Pictures/old.jpg", b"another");
                let mut request = json!({"op": op, "uri": home.uri("Documents/old.jpg")});
                match op {
                    "rename" => request["name"] = json!("new.jpg"),
                    _ => request["target_parent_uri"] = json!(home.uri("Pictures")),
                }
                STOP_AFTER.with(|left| left.set(Some(steps)));
                let first = home.ask(request.clone());
                let stopped = STOP_AFTER.with(|left| left.replace(None)) == Some(0);
                assert!(stopped || first.is_ok(), "{case}: {first:?}");
                let photos = |home: &Home| {
                    let names = ["Documents", "Pictures"].into_iter().flat_map(|folder| {
                        let names = home.names(folder).into_iter();
                        names.map(move |name| format!("{folder}/{name}"))
                    });
                    let mut names: Vec<_> = names.collect();
                    names.retain(|name| home.holds(name).unwrap() == b"photo");
                    names
                };
                let found = photos(&home);
                twice += usize::from(found.len() == 2);
                assert!(matches!(found.len(), 1 | 2), "{case}: {found:?}");
                if home.path("Documents/old.jpg").exists() {
                    home.ask(request.clone())
                        .unwrap_or_else(|error| panic!("{case}: {error:#}"));
                }
                let found = photos(&home);
                assert_eq!(found.len(), 1, "{case}: {found:?}");
                assert_ne!(found[0], "Documents/old.jpg", "{case}");
                assert_eq!(
                    home.holds("Pictures/old.jpg").unwrap(),
                    b"another",
                    "{case}"
                );

                home.upload("Documents/old.jpg", b"photo");
                assert_eq!(home.ask(request).is_ok(), op == "move", "{case}");
                assert_eq!(photos(&home).len(), 2, "{case}");
                if !stopped {
                    break;
                }
            }
            assert!(twice > 0, "{op}: no stop left the photo at both places");
        }
    }
}

#[test]
fn read_and_save_answers_describe_the_bytes_this_window_saw() {
    for encrypted in [false, true] {
        for op in ["read", "write"] {
            let home = Home::new(encrypted);
            let path = "Documents/note.txt";
            let uri = home.uri(path);
            let first = base64::engine::general_purpose::STANDARD.encode(b"first");
            let (at, request) = if op == "read" {
                home.upload(path, b"first");
                (At::HasRead("/note.txt"), json!({"op":op, "uri":uri}))
            } else {
                (
                    At::HasSaved("/note.txt"),
                    json!({"op":op, "uri":uri, "data":first, "create_only":true}),
                )
            };
            let dir = home.dir.path().to_owned();
            meanwhile(at, move |name| save_again(&dir, name, b"second"));
            let reply = home.ask(request).unwrap();
            came_too_late();
            if op == "read" {
                assert_eq!(reply["data"], first);
            }
            let object = &reply["object"];
            let head = FileHead::of(b"first");
            assert_eq!(object["revision"], head.revision());
            assert_eq!(object["size"], head.size);
            assert_eq!(object["content_cid"], head.content_cid().unwrap());
            let seen = &object["revision"];
            for next in [
                json!({"op":"write","uri":uri,"if_revision":seen,"data":first}),
                json!({"op":"rename","uri":uri,"if_revision":seen,"name":"later.txt"}),
            ] {
                assert_eq!(code(&home.ask(next).unwrap_err()), "stale_revision");
            }
            assert_eq!(home.holds(path).unwrap(), b"second");
        }
    }
}

#[test]
fn full_disk_reports_only_the_replacement_after_rolling_back_new_files() {
    use std::io::Write as _;
    let home = Home::new(false);
    home.upload("Pictures/a.txt", b"old");
    let entries = ["a.txt", "b.txt", "c.txt"];
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for name in entries {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(name.as_bytes()).unwrap();
    }
    home.upload("Documents/Pack.zip", &zip.finish().unwrap().into_inner());
    meanwhile(At::HasSaved("c.txt"), |_| FULL_AFTER_SAVE.set(true));
    let error = home
        .ask(json!({
            "op":"archive_extract_entries", "uri":home.uri("Documents/Pack.zip"),
            "entries":entries, "destination_uri":home.uri("Pictures"), "conflict_policy":"replace"
        }))
        .unwrap_err();
    came_too_late();
    assert_eq!(home.names("Pictures"), ["a.txt"]);
    assert_eq!(home.holds("Pictures/a.txt").unwrap(), b"a.txt");
    let reply = provider_error_from("library", &error);
    let message = reply["message"].as_str().unwrap();
    assert!(message.contains(FULL_DISK_MESSAGE), "{message}");
    assert!(
        message.ends_with("Files extracted before this: 1, in Pictures."),
        "{message}"
    );
    let events = home
        .ask(json!({"op":"events", "uri":home.uri("Pictures")}))
        .unwrap();
    let last = events["events"].as_array().unwrap().last().unwrap();
    assert_eq!(last["op"], "archive_extract_entries");
    assert_eq!(last["details"]["receipt"]["status"], "stopped");
    assert_eq!(last["details"]["receipt"]["progress"]["written_entries"], 1);
}

#[test]
fn full_disk_rolls_back_only_this_copy_or_extraction() {
    use std::io::Write as _;
    for op in ["copy", "extract_archive", "archive_extract_entries"] {
        for newer in [false, true] {
            let home = Home::new(false);
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            for name in ["a.txt", "b.txt"] {
                home.upload(&format!("Documents/Album/{name}"), name.as_bytes());
                zip.start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(name.as_bytes()).unwrap();
            }
            home.upload("Documents/Pack.zip", &zip.finish().unwrap().into_inner());
            std::fs::create_dir_all(home.path("Pictures")).unwrap();
            let pack = home.uri("Documents/Pack.zip");
            let (folder, request) = match op {
                "copy" => (
                    "Pictures/Album",
                    json!({"op":op, "uri":home.uri("Documents/Album"), "target_parent_uri":home.uri("Pictures")}),
                ),
                "extract_archive" => {
                    // Two entries for one name still make just one new file.
                    let mut tar = tar::Builder::new(Vec::new());
                    for (name, text) in [("a.txt", "old"), ("a.txt", "a.txt"), ("b.txt", "b.txt")] {
                        let mut header = tar::Header::new_gnu();
                        header.set_size(text.len() as u64);
                        header.set_mode(0o600);
                        header.set_cksum();
                        tar.append_data(&mut header, name, text.as_bytes()).unwrap();
                    }
                    home.upload("Documents/Pack.tar", &tar.into_inner().unwrap());
                    (
                        "Documents/Pack",
                        json!({"op":op, "uri":home.uri("Documents/Pack.tar")}),
                    )
                }
                _ => (
                    "Pictures",
                    json!({"op":op, "uri":pack, "entries":["a.txt","b.txt"], "destination_uri":home.uri("Pictures"), "conflict_policy":"skip"}),
                ),
            };
            let dir = home.dir.path().to_owned();
            meanwhile(At::HasSaved(".txt"), move |first| {
                if newer {
                    save_again(&dir, first, b"newer save");
                }
                meanwhile(At::HasSaved(".txt"), |_| FULL_AFTER_SAVE.set(true));
            });
            let error = home.ask(request.clone()).unwrap_err();
            came_too_late();
            assert!(is_full_disk(&error), "{op}: {error:#}");
            if newer {
                let left = home.names(folder);
                assert_eq!(left.len(), 1);
                assert_eq!(
                    home.holds(&format!("{folder}/{}", left[0])).unwrap(),
                    b"newer save"
                );
            } else {
                if folder == "Pictures" {
                    assert!(home.names(folder).is_empty());
                } else {
                    assert!(!home.path(folder).exists());
                }
                home.ask(request).unwrap();
                assert_eq!(home.names(folder), ["a.txt", "b.txt"]);
                assert_eq!(home.holds(&format!("{folder}/a.txt")).unwrap(), b"a.txt");
            }
        }
    }
}

/// One window opens a plain file from before the passphrase while another
/// program saves it again. Both windows then read what was saved last.
#[test]
fn opening_a_file_from_before_the_passphrase_keeps_what_was_saved_meanwhile() {
    let home = Home::new(true);
    let report = home.path("Documents/report.md");
    std::fs::create_dir_all(report.parent().unwrap()).unwrap();
    std::fs::write(&report, b"draft one").unwrap();
    crate::auth::before_the_next_object_commit(|path| std::fs::write(path, b"draft two").unwrap());
    assert_eq!(home.holds("Documents/report.md").unwrap(), b"draft two");
    let on_disk = std::fs::read(&report).unwrap();
    assert_ne!(on_disk, b"draft two", "it is sealed now");
    assert_eq!(home.holds("Documents/report.md").unwrap(), b"draft two");
    assert_eq!(std::fs::read(&report).unwrap(), on_disk);
}

/// Library looked at the file and is about to save. Then an app saves it, or a
/// program on this computer writes it, also in the last moment before the new
/// file has its name. That stays, and who came too late is told.
#[test]
fn a_save_replaces_only_the_file_that_the_person_saw() {
    for encrypted in [false, true] {
        for last_moment in [false, true] {
            let case = format!("encrypted {encrypted}, last moment {last_moment}");
            let home = Home::new(encrypted);
            home.upload("Documents/list.txt", b"list one");
            let uri = home.uri("Documents/list.txt");
            let revision = || {
                let seen = home.ask(json!({"op": "stat", "uri": uri})).unwrap();
                seen["object"]["revision"].clone()
            };
            let save = |revision: Value, text: &[u8]| {
                let data = base64::engine::general_purpose::STANDARD.encode(text);
                home.ask(json!({"op": "write", "uri": uri, "data": data, "if_revision": revision}))
            };
            let (dir, place) = (home.dir.path().to_owned(), uri.clone());
            let app_saves = move || save_again(&dir, &place, b"list two");
            if last_moment {
                // Home holds its lock here, so this is a program beside Home. It
                // puts the file there that it has made before.
                let theirs = home.path("Documents/theirs");
                app_saves();
                std::fs::rename(home.path("Documents/list.txt"), &theirs).unwrap();
                home.upload("Documents/list.txt", b"list one");
                crate::auth::before_the_next_object_commit(move |path| {
                    std::fs::rename(&theirs, path).unwrap()
                });
            } else {
                meanwhile(At::Saving("/list.txt"), move |_| app_saves());
            }
            let refused = save(revision(), b"list 1.1").unwrap_err();
            came_too_late();
            assert_eq!(code(&refused), "stale_revision", "{case}: {refused:#}");
            assert_eq!(
                home.holds("Documents/list.txt").unwrap(),
                b"list two",
                "{case}"
            );
            save(revision(), b"list 2.1").unwrap();
            assert_eq!(
                home.holds("Documents/list.txt").unwrap(),
                b"list 2.1",
                "{case}"
            );
            assert_eq!(home.names("Documents"), ["list.txt"], "{case}");
        }
    }
}

/// The same for an app, whose save goes through Home and not through Library.
#[test]
fn a_save_of_an_app_replaces_only_the_revision_that_it_names() {
    use crate::auth::PrincipalRootObjectPrecondition as Before;
    let home = Home::new(true);
    for name in ["list one", "list two"] {
        home.upload("Documents/list.txt", name.as_bytes());
        std::fs::rename(home.path("Documents/list.txt"), home.path(name)).unwrap();
    }
    let (uri, path) = (
        home.uri("Documents/list.txt"),
        home.path("Documents/list.txt"),
    );
    std::fs::rename(home.path("list one"), &path).unwrap();
    let save = |text: &[u8]| {
        let revision = crate::auth::principal_root_object_revision(PERSON, &uri, text);
        let (dir, root, before) = (home.dir.path(), &home.root, Before::Revision(&revision));
        crate::auth::write_principal_root_object_if_revision(
            dir,
            PERSON,
            root,
            &uri,
            &path,
            b"list 1.1",
            before,
        )
    };
    let theirs = home.path("list two");
    crate::auth::before_the_next_object_commit(move |path| std::fs::rename(&theirs, path).unwrap());
    let refused = save(b"list one").unwrap_err();
    assert!(
        refused.is::<crate::auth::PrincipalRootObjectWriteConflict>(),
        "{refused:#}"
    );
    assert_eq!(home.holds("Documents/list.txt").unwrap(), b"list two");
    save(b"list two").unwrap();
    assert_eq!(home.holds("Documents/list.txt").unwrap(), b"list 1.1");
}
