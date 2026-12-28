use std::cell::{Cell, RefCell};
use std::time::Duration;

use super::*;
use crate::object_authority::ObjectAuthorityV1;
#[cfg(all(unix, feature = "passphrase-unlock"))]
use crate::object_store::take_protected_read_bytes;
use crate::object_store::{LibraryObjectStore, NoteOfNew};

thread_local! {
    /// How much later it is for this test, so that no test waits for a disk.
    pub(super) static LATER: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    static READ: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static WRITTEN: Cell<usize> = const { Cell::new(0) };
}

const ROOT: &str = "localhost://Users/many";
/// Enough small files for a folder that is worth keeping, in a test build.
const FILES: usize = 70;

/// Plain files on the disk, with each file body and each written record counted.
struct Counting;

impl LibraryObjectStore for Counting {
    fn guard_target(&self, _: &Path, _: &ObjectAuthorityV1) -> anyhow::Result<()> {
        Ok(())
    }

    fn guard_mutation(&self, authority: &ObjectAuthorityV1) -> anyhow::Result<()> {
        authority.content_access(None).map(|_| ())
    }

    fn read_file(
        &self,
        data_dir: &Path,
        authority: &ObjectAuthorityV1,
        uri: &str,
        path: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        let name = uri.rsplit('/').next().unwrap().to_owned();
        READ.with_borrow_mut(|read| read.push(name));
        self.read(data_dir, authority, uri, path)
    }

    fn read(
        &self,
        _: &Path,
        authority: &ObjectAuthorityV1,
        _: &str,
        path: &Path,
    ) -> anyhow::Result<Vec<u8>> {
        authority.content_access(None)?;
        Ok(std::fs::read(path)?)
    }

    fn write(
        &self,
        _: &Path,
        _: &ObjectAuthorityV1,
        uri: &str,
        path: &Path,
        bytes: &[u8],
        _: Option<NoteOfNew<'_>>,
    ) -> anyhow::Result<()> {
        if uri.contains("/Listed/") {
            WRITTEN.set(WRITTEN.get() + 1);
        }
        Ok(std::fs::write(path, bytes)?)
    }

    fn protection_key_id(&self, _: &Path, _: &ObjectAuthorityV1) -> anyhow::Result<Option<String>> {
        Ok(None)
    }

    fn content_bound(
        &self,
        _: &Path,
        _: &ObjectAuthorityV1,
        _: &str,
        _: &Path,
        _: Option<&str>,
    ) -> anyhow::Result<u64> {
        unreachable!("a listing asks for no bound")
    }
}

fn person(mode: &str) -> LibraryContext<'static> {
    let request = json!({
        "principal_id": "person:local:many",
        "_runtime_object_authority": {
            "schema": "elastos.object-authority/v1", "version": 1,
            "principal_id": "person:local:many", "root": ROOT, "access": { "mode": mode }
        }
    });
    LibraryContext {
        authority: ObjectAuthorityV1::from_request(&request).unwrap(),
        store: &Counting,
    }
}

fn name(number: usize) -> String {
    format!("{number:03}.jpg")
}

fn fill(data_dir: &Path, folder: &str) -> PathBuf {
    let folder = rooted_localhost_fs_path(data_dir, folder).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    for number in 0..FILES {
        std::fs::write(folder.join(name(number)), format!("photo {number:03}")).unwrap();
    }
    LATER.set(Duration::from_secs(60));
    folder
}

fn list(data_dir: &Path, context: &LibraryContext<'_>, folder: &str) -> Vec<Value> {
    let request = json!({"op": "list", "principal_id": context.principal_id(), "uri": folder});
    let request = serde_json::from_value(request).unwrap();
    let mut answer = handle_library_request_in_context(data_dir, context, request).unwrap();
    serde_json::from_value(answer["objects"].take()).unwrap()
}

/// The files that were read since the last question, by name.
fn read() -> Vec<String> {
    let mut read = READ.take();
    read.sort();
    read
}

fn start_home_again(data_dir: &Path) {
    kept_folders().retain(|kept| kept.reader.data_dir != data_dir);
}

/// The next listing of a large folder reads what changed in it, and nothing else.
#[test]
fn a_large_folder_is_read_once_and_after_that_only_what_changed() {
    let home = tempfile::tempdir().unwrap();
    let context = person("stored_unprotected");
    let uri = format!("{ROOT}/Pictures");
    let folder = fill(home.path(), &uri);

    let first = list(home.path(), &context, &uri);
    assert_eq!(read().len(), FILES);
    assert_eq!(first.len(), FILES);
    let second = list(home.path(), &context, &uri);
    assert_eq!(read(), Vec::<String>::new());
    assert_eq!(second, first, "a known file is described as before");
    for (number, shown) in second.iter().enumerate() {
        let one =
            json!({"op": "stat", "principal_id": context.principal_id(), "uri": shown["uri"]});
        let one = serde_json::from_value(one).unwrap();
        let one = handle_library_request_in_context(home.path(), &context, one).unwrap();
        assert_eq!(&one["object"], shown, "and as one that is asked for alone");
        assert_eq!(read(), [name(number)], "which looks into the file");
    }

    // Other bytes of the same length, with the shown time put back.
    let changed = folder.join(name(7));
    let shown_time = std::fs::metadata(&changed).unwrap().modified().unwrap();
    std::fs::write(&changed, "Photo 007").unwrap();
    let file = std::fs::File::options().write(true).open(&changed).unwrap();
    file.set_modified(shown_time).unwrap();
    // Another file takes the name of one, and one is new, and one is gone.
    std::fs::write(folder.join("other"), "photo 008").unwrap();
    std::fs::rename(folder.join("other"), folder.join(name(8))).unwrap();
    std::fs::write(folder.join("new.jpg"), "new").unwrap();
    std::fs::remove_file(folder.join(name(9))).unwrap();
    let third = list(home.path(), &context, &uri);
    assert_eq!(read(), [name(7), name(8), "new.jpg".to_owned()]);
    assert_eq!(third.len(), FILES);
    assert_ne!(third[7]["revision"], first[7]["revision"]);
    assert_eq!(third[8]["revision"], first[8]["revision"]);
    assert!(third.iter().all(|shown| shown["name"] != name(9).as_str()));
}

/// Library asks for its places before the person opens them. Home reads nothing
/// for that in a large folder, and gives the list when it has it.
#[test]
fn a_folder_that_takes_long_is_left_until_it_is_opened() {
    let home = tempfile::tempdir().unwrap();
    let context = person("stored_unprotected");
    let uri = format!("{ROOT}/Pictures");
    let folder = fill(home.path(), &uri);
    let ahead = || {
        let request =
            json!({"op": "list", "principal_id": "person:local:many", "uri": uri, "ahead": true});
        let request = serde_json::from_value(request).unwrap();
        handle_library_request_in_context(home.path(), &context, request).unwrap()
    };
    assert_eq!(ahead(), json!({"uri": uri, "objects": [], "later": true}));
    assert_eq!(read().len(), 0);
    let opened = list(home.path(), &context, &uri);
    assert_eq!(read().len(), FILES);
    assert_eq!(ahead(), json!({"uri": uri, "objects": opened}));
    // A few new files take no time.
    std::fs::write(folder.join("new.jpg"), "new").unwrap();
    assert_eq!(ahead()["objects"].as_array().unwrap().len(), FILES + 1);
    assert_eq!(read(), ["new.jpg"]);
    // A small folder takes no time, also ahead.
    std::fs::create_dir_all(folder.join("Few")).unwrap();
    std::fs::write(folder.join("Few/one.jpg"), "one").unwrap();
    let request = json!({"op": "list", "principal_id": "person:local:many", "uri": format!("{uri}/Few"), "ahead": true});
    let few = serde_json::from_value(request).unwrap();
    let few = handle_library_request_in_context(home.path(), &context, few).unwrap();
    assert_eq!(few["objects"][0]["name"], "one.jpg");
}

/// The page of a large folder gets what its rows need, and the same of each file.
#[test]
fn rows_carry_less_and_say_the_same() {
    let home = tempfile::tempdir().unwrap();
    let context = person("stored_unprotected");
    let uri = format!("{ROOT}/Pictures");
    let folder = fill(home.path(), &uri);
    std::fs::write(folder.join("more.zip"), "zip").unwrap();
    std::fs::create_dir(folder.join("Trip")).unwrap();
    let whole = list(home.path(), &context, &uri);
    let request =
        json!({"op": "list", "principal_id": "person:local:many", "uri": uri, "rows": true});
    let request = serde_json::from_value(request).unwrap();
    let mut rows = handle_library_request_in_context(home.path(), &context, request).unwrap();
    let rows: Vec<Value> = serde_json::from_value(rows["objects"].take()).unwrap();
    let bytes = |objects: &[Value]| json!(objects).to_string().len();
    assert!(
        bytes(&rows) * 10 < bytes(&whole) * 6,
        "{} {}",
        bytes(&rows),
        bytes(&whole)
    );
    assert_eq!(rows.len(), whole.len());
    for (mut row, mut whole) in rows.into_iter().zip(whole) {
        let (row_more, more) = (row["metadata"].take(), whole["metadata"].take());
        assert_eq!(row, whole);
        for said in ["placement", "effective_access"] {
            assert_eq!(row_more["visibility"][said], more["visibility"][said]);
        }
        assert_eq!(row_more["archive_support"], more["archive_support"]);
    }
}

/// Home starts again: the folder is known from the record. One small change
/// does not write that record.
#[test]
fn a_new_start_of_home_reads_no_file_again_and_one_change_writes_no_record() {
    let home = tempfile::tempdir().unwrap();
    let context = person("stored_unprotected");
    let uri = format!("{ROOT}/Pictures");
    let folder = fill(home.path(), &uri);
    let first = list(home.path(), &context, &uri);
    assert_eq!((read().len(), WRITTEN.take()), (FILES, 1));

    start_home_again(home.path());
    assert_eq!(list(home.path(), &context, &uri), first);
    assert_eq!((read().len(), WRITTEN.take()), (0, 0));

    std::fs::write(folder.join(name(3)), "another photo").unwrap();
    let changed = list(home.path(), &context, &uri);
    assert_eq!((read().len(), WRITTEN.take()), (1, 0));
    assert_eq!(list(home.path(), &context, &uri), changed);
    assert_eq!((read().len(), WRITTEN.take()), (0, 0));
    // The record does not know that change, so the file is read after a start.
    start_home_again(home.path());
    assert_eq!(list(home.path(), &context, &uri), changed);
    assert_eq!((read(), WRITTEN.take()), (vec![name(3)], 0));

    // A record that is damaged, or is of another folder, says nothing.
    let of_folder =
        |uri: &str| rooted_localhost_fs_path(home.path(), &record_uri(ROOT, uri)).unwrap();
    let other = format!("{ROOT}/Documents");
    fill(home.path(), &other);
    std::fs::copy(of_folder(&uri), of_folder(&other)).unwrap();
    list(home.path(), &context, &other);
    assert_eq!(read().len(), FILES);
    std::fs::write(of_folder(&uri), "not a record").unwrap();
    start_home_again(home.path());
    assert_eq!(list(home.path(), &context, &uri), changed);
    assert_eq!(read().len(), FILES);
}

/// A file that changed a moment ago could change again within the same step of
/// the disk's clock, so what was read from it is not kept.
#[test]
fn a_file_that_changed_just_now_is_read_again() {
    let home = tempfile::tempdir().unwrap();
    let context = person("stored_unprotected");
    let uri = format!("{ROOT}/Pictures");
    fill(home.path(), &uri);
    LATER.set(Duration::ZERO);
    for _ in 0..2 {
        list(home.path(), &context, &uri);
        assert_eq!(read().len(), FILES);
    }
    assert_eq!(WRITTEN.take(), 0);
}

/// A locked Home shows no revision, and nothing of the files stays in memory.
#[test]
fn a_locked_home_is_told_nothing_and_keeps_nothing() {
    let home = tempfile::tempdir().unwrap();
    let uri = format!("{ROOT}/Pictures");
    fill(home.path(), &uri);
    let open = person("stored_unprotected");
    let first = list(home.path(), &open, &uri);
    let in_memory = || {
        kept_folders()
            .iter()
            .any(|kept| kept.reader.data_dir == home.path())
    };
    assert!(in_memory());
    let locked = LibraryContext {
        store: LibraryContext::from_envelope(&json!({
            "principal_id": "person:local:many",
            "_runtime_object_authority": {
                "schema": "elastos.object-authority/v1", "version": 1,
                "principal_id": "person:local:many", "root": ROOT, "access": { "mode": "metadata" }
            }
        }))
        .unwrap()
        .store,
        ..person("metadata")
    };
    for shown in list(home.path(), &locked, &uri) {
        assert_eq!(shown["blocked_reason"], "home_locked");
        assert!(shown["revision"]
            .as_str()
            .unwrap()
            .starts_with("rev:blocked:"));
        assert!(shown["content_cid"].is_null());
    }
    assert!(!in_memory());
    read();
    assert_eq!(list(home.path(), &open, &uri), first);
    assert_eq!(read().len(), 0, "the record is there for the open Home");
}

/// The same with a person's encrypted files, as an installed Home has them:
/// the record says nothing to somebody who only sees the disk.
#[cfg(all(unix, feature = "passphrase-unlock"))]
#[test]
fn the_record_of_encrypted_files_is_encrypted_too() {
    let home = tempfile::tempdir().unwrap();
    elastos_identity::load_or_create_did(home.path()).unwrap();
    crate::HomeKeyVault::unlock_for_test(home.path()).unwrap();
    let person = crate::auth::store_test_principal_root_protection(home.path(), "person:local:bob");
    let uri = format!("{}/Pictures", person.localhost_root);
    fill(home.path(), &uri);
    let request = json!({"op": "list", "principal_id": person.principal_id, "uri": uri});
    let list = || {
        let answer = test_object_request(home.path(), &request);
        assert_eq!(answer["status"], "ok", "{answer}");
        let bytes = take_protected_read_bytes();
        (answer["data"]["objects"].clone(), bytes)
    };
    let (first, _) = list(); // it encrypts the files, which are new for the next one
    let (second, read) = list();
    assert!(read > 0);
    assert_eq!(second.as_array().unwrap().len(), FILES);
    let same = |shown: &Value| (shown["name"].clone(), shown["revision"].clone());
    let all = |shown: &Value| {
        shown
            .as_array()
            .unwrap()
            .iter()
            .map(same)
            .collect::<Vec<_>>()
    };
    assert_eq!(all(&first), all(&second));
    assert_eq!(list(), (second.clone(), 0));
    let record = record_uri(&person.localhost_root, &uri);
    let record = rooted_localhost_fs_path(home.path(), &record).unwrap();
    let on_disk = std::fs::read_to_string(&record).unwrap();
    assert!(on_disk.contains("ciphertext") && !on_disk.contains(&name(1)));
    start_home_again(home.path());
    let (after_a_start, read) = list();
    assert_eq!(after_a_start, second);
    let record_bytes = std::fs::metadata(&record).unwrap().len();
    assert_eq!(read, record_bytes, "only the record was read");
}

/// Records of folders that are gone make room for new ones, the oldest first.
#[test]
fn old_records_go_when_newer_ones_need_the_room() {
    let home = tempfile::tempdir().unwrap();
    let records = library_target_from_root(home.path(), ROOT, &records_uri(ROOT)).unwrap();
    std::fs::create_dir_all(&records.path).unwrap();
    let now = SystemTime::now();
    for age in 0..4 {
        let file = std::fs::File::create(records.path.join(format!("{age}.json"))).unwrap();
        file.set_len(MOST_RECORD_BYTES / 2).unwrap();
        file.set_modified(now - Duration::from_secs(100 * age))
            .unwrap();
    }
    remove_old_records(home.path(), &records).unwrap();
    let mut left: Vec<_> = folder_entries(home.path(), &records).unwrap();
    left.sort_by(|a, b| a.0.cmp(&b.0));
    let left: Vec<_> = left.into_iter().map(|(name, _)| name).collect();
    assert_eq!(left, ["0.json", "1.json"]);
}

/// However many files an answer names, Home reads the list of its apps once.
#[test]
fn one_answer_reads_the_list_of_apps_once() {
    let home = tempfile::tempdir().unwrap();
    let context = person("stored_unprotected");
    let uri = format!("{ROOT}/Documents");
    let folder = fill(home.path(), &uri);
    for number in 0..FILES {
        std::fs::write(folder.join(format!("{number:03}.md")), "text").unwrap();
    }
    APP_LISTS_READ.set(0);
    let objects = list(home.path(), &context, &uri);
    assert_eq!(objects.len(), 2 * FILES);
    assert_eq!(APP_LISTS_READ.replace(0), 1);
    let mut answer = json!({"status": "ok", "data": {"objects": objects}});
    fill_fenced_library_fields(home.path(), &mut answer);
    assert_eq!(APP_LISTS_READ.replace(0), 1);
}
