use super::*;
use crate::api::gateway::gateway_tests::resident_launch::signed_in_owner;
use crate::api::home_door::{ask_about_archive, host, retire_all, with_archives, HostedHome};
use base64::Engine as _;
use std::io::Write as _;

/// The run that asks, where a test has only one.
pub(in crate::api) const WINDOW: &str = "app-1";

/// A signed-in person, their Library, and this process's Home.
pub(in crate::api) struct Reader {
    pub(in crate::api) dir: std::path::PathBuf,
    pub(in crate::api) context: HomeLaunchTokenContext,
    pub(in crate::api) registry: Arc<ProviderRegistry>,
    _home: HostedHome,
}

impl Reader {
    pub(in crate::api) fn new(
        dir: &Path,
        registry: Arc<ProviderRegistry>,
        context: HomeLaunchTokenContext,
    ) -> Self {
        Self {
            dir: dir.to_owned(),
            context,
            _home: host(dir, registry.clone()),
            registry,
        }
    }

    pub(in crate::api) fn open(&self, uri: &str) {
        with_archives(&self.dir, |archives| archives.open(&self.context, uri)).unwrap();
    }

    pub(in crate::api) fn confirm(&self) {
        self.confirm_in(WINDOW);
    }

    pub(in crate::api) fn confirm_in(&self, window: &str) {
        let person = self.context.principal_id();
        with_archives(&self.dir, |archives| archives.confirm(person, window)).unwrap();
    }

    /// The app's own call: its operation and its body.
    pub(in crate::api) async fn ask(&self, uri: &str, operation: &str, body: Value) -> Value {
        self.ask_in(WINDOW, uri, operation, body).await
    }

    /// The same from this window of the app.
    pub(in crate::api) async fn ask_in(
        &self,
        window: &str,
        uri: &str,
        operation: &str,
        mut body: Value,
    ) -> Value {
        body["uri"] = json!(uri);
        let person = self.context.principal_id();
        self.ask_as(window, person, operation, body).await
    }

    async fn ask_as(&self, window: &str, person: &str, operation: &str, body: Value) -> Value {
        let ask = ArchiveAsk::of(operation, person, &body).expect("a complete question");
        ask_about_archive(&self.dir, window, ask, || false).await
    }

    async fn library(&self, op: &str, mut request: Value) -> Value {
        request["op"] = json!(op);
        request["principal_id"] = json!(self.context.principal_id());
        let registry = self.registry.clone();
        let told =
            crate::library::handle_object_provider_runtime_request(&self.dir, registry, &request)
                .await;
        assert_eq!(told["status"], "ok", "{op}: {told}");
        told["data"].clone()
    }

    pub(in crate::api) async fn write(&self, uri: &str, bytes: &[u8]) {
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        self.library("write", json!({"uri": uri, "data": data}))
            .await;
    }

    pub(in crate::api) async fn text(&self, uri: &str) -> String {
        let read = self.library("read", json!({ "uri": uri })).await;
        let data = read["data"].as_str().unwrap();
        let bytes = base64::engine::general_purpose::STANDARD.decode(data);
        String::from_utf8(bytes.unwrap()).unwrap()
    }

    pub(in crate::api) async fn names(&self, uri: &str) -> Vec<String> {
        let list = self.library("list", json!({ "uri": uri })).await;
        let objects = list["objects"].as_array().unwrap().iter();
        objects
            .map(|object| object["name"].as_str().unwrap().to_string())
            .collect()
    }

    pub(in crate::api) fn root(&self) -> String {
        crate::auth::principal_localhost_root(self.context.principal_id())
    }
}

pub(in crate::api) fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, text) in files {
        writer.start_file(*name, options).unwrap();
        writer.write_all(text.as_bytes()).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

/// One of the files in the archive that [`home`] keeps. It says "one".
pub(in crate::api) const EXTRACTED: &str = "day one/a.txt";

/// A Home whose owner has `Downloads/Trip.zip`, which nobody opened yet.
pub(in crate::api) async fn home() -> (tempfile::TempDir, Reader, String) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let registry = Arc::new(ProviderRegistry::new());
    crate::library::register_test_object(&registry, dir).await;
    crate::api::gateway::gateway_tests::seed_test_archive(dir);
    let reader = Reader::new(dir, registry, signed_in_owner(dir));
    let root = reader.root();
    for name in ["Downloads", "Documents"] {
        reader
            .library("mkdir", json!({"parent_uri": root, "name": name}))
            .await;
    }
    let uri = format!("{root}/Downloads/Trip.zip");
    let files = [
        ("day one/a.txt", "one"),
        ("b.txt", "two"),
        ("../c.txt", "x"),
    ];
    reader.write(&uri, &zip_of(&files)).await;
    (temp, reader, uri)
}

fn code(answer: &Value) -> &str {
    answer["code"].as_str().unwrap_or("ok")
}

/// The first part of the list, which is what the app asks for first.
pub(in crate::api) fn first() -> Value {
    json!({"from": 0, "revision": ""})
}

impl Reader {
    /// The list of this archive as the app has it, with its revision.
    pub(in crate::api) async fn list(&self, uri: &str) -> Value {
        let told = self.ask(uri, "archive_entries", first()).await;
        assert_eq!(told["status"], "ok", "{told}");
        told["data"].clone()
    }

    /// A copy of these items, asked for until it has ended, as the app does.
    pub(in crate::api) async fn copy(&self, uri: &str, body: Value) -> Value {
        let mut told = self.ask(uri, "archive_extract_entries", body).await;
        while code(&told) == "working" {
            let wait = json!({"copying": "wait"});
            told = self.ask(uri, "archive_extract_entries", wait).await;
        }
        told
    }
}

const MOST_SHOWN: usize = 64 * 1024;

/// The number of this item in the list.
pub(in crate::api) fn number(list: &Value, shown: &str) -> usize {
    let rows = list["entries"].as_array().unwrap();
    let found = rows.iter().position(|row| row["shown"] == shown);
    found.unwrap_or_else(|| panic!("{shown} is not in {rows:?}"))
}

/// The beginning of this file, asked for as the app does.
pub(in crate::api) fn look_at(list: &Value, shown: &str) -> Value {
    json!({"number": number(list, shown), "revision": list["revision"]})
}

/// Only this item, into this folder, by this rule for a file with its name.
pub(in crate::api) fn one(list: &Value, shown: &str, folder: &str, rule: &str) -> Value {
    let mut body = everything(list, folder);
    let at = number(list, shown);
    body["everything"] = json!(false);
    body["items"] = json!([[at, at]]);
    body["same_name"] = json!(rule);
    body
}

fn everything(list: &Value, folder: &str) -> Value {
    json!({
        "items": [], "everything": true, "folder": folder, "inside": "",
        "same_name": "keep_both", "revision": list["revision"],
    })
}

/// Only the person who opened a file gets an answer about it, and only about
/// that file. The app cannot name another person: a name in its request does
/// not count, and the bridge gives the one it runs for.
#[tokio::test]
async fn opening_a_file_is_the_permission_for_that_file_only() {
    let (_temp, reader, uri) = home().await;
    let other = uri.replace("Trip", "Other");
    reader.write(&other, &zip_of(&[("o.txt", "o")])).await;
    let list = async |uri: &str| reader.ask(uri, "archive_entries", first()).await;
    assert_eq!(code(&list(&uri).await), "not_opened");
    reader.open(&uri);
    let told = list(&uri).await;
    assert_eq!(told["status"], "ok", "{told}");
    assert_eq!(code(&list(&other).await), "not_opened");
    for (operation, body) in [
        (
            "archive_entries",
            json!({ "uri": uri, "from": 0, "revision": "" }),
        ),
        (
            "archive_preview_entry",
            json!({ "uri": uri, "number": 0, "revision": told["data"]["revision"] }),
        ),
    ] {
        let other = "person:local:other";
        let told = reader.ask_as(WINDOW, other, operation, body).await;
        assert_eq!(code(&told), "not_opened", "{operation}");
    }
    let mut named = first();
    named["uri"] = json!(uri);
    named["principal_id"] = json!(reader.context.principal_id());
    let ask = ArchiveAsk::of("archive_entries", "person:local:other", &named).unwrap();
    assert_eq!(ask.person, "person:local:other");
}

#[tokio::test]
async fn the_permission_ends_with_the_sign_in_and_with_a_home_lock() {
    let (temp, reader, uri) = home().await;
    let list = async || reader.ask(&uri, "archive_entries", first()).await;
    reader.open(&uri);
    reader.confirm();
    let known = list().await["data"].clone();
    assert!(known["revision"].is_string(), "{known}");
    retire_all(temp.path());
    assert_eq!(code(&list().await), "not_opened");
    reader.open(&uri);
    let told = reader.copy(&uri, everything(&known, "documents")).await;
    assert_eq!(code(&told), "not_confirmed", "a lock ends it too: {told}");
    assert_eq!(list().await["status"], "ok");
    let session = reader.context.session_id().to_string();
    crate::auth::revoke_session_grant(temp.path(), &session, crate::auth::now_ts()).unwrap();
    assert_eq!(code(&list().await), "not_opened");
}

/// The list says what is inside, which items are blocked, and the folders of
/// this person. It names no address of a folder.
#[tokio::test]
async fn the_list_has_every_item_and_the_persons_folders() {
    let (_temp, reader, uri) = home().await;
    reader.open(&uri);
    let list = reader.list(&uri).await;
    let rows = list["entries"].as_array().unwrap();
    let row = |shown: &str| &rows[number(&list, shown)];
    assert_eq!(rows.len(), 3);
    assert_eq!(list["total"], 3);
    assert_eq!(row("day one/a.txt")["size"], 3);
    assert_eq!(row("b.txt")["blocked"], false);
    let outside = rows.iter().filter(|row| row["blocked"] == true).count();
    assert_eq!(outside, 1, "{rows:?}");
    assert_eq!(list["truncated"], false);
    assert!(list["revision"].as_str().is_some_and(|rev| !rev.is_empty()));
    let folders = list["folders"].as_array().unwrap();
    let ids: Vec<_> = folders.iter().map(|folder| &folder["id"]).collect();
    assert_eq!(ids[0], OWN_FOLDER, "2.0.2 starts with this folder too");
    assert!(ids.contains(&&json!("documents")), "{ids:?}");
    assert!(ids.contains(&&json!("home")), "{ids:?}");
    for other in ["trash", "webspaces"] {
        assert!(!ids.contains(&&json!(other)), "{other} is offered");
    }
    assert!(!list.to_string().contains("localhost://"), "{list}");
}

#[tokio::test]
async fn the_beginning_of_a_file_is_shown_and_what_is_no_text_says_so() {
    let (_temp, reader, uri) = home().await;
    // Library gives the first 64 KiB of a file.
    let long = "é".repeat(MOST_SHOWN);
    let files = [
        ("long.txt", long.as_str()),
        ("picture.png", "PNG"),
        ("a.md", "# A"),
    ];
    reader.write(&uri, &zip_of(&files)).await;
    reader.open(&uri);
    let list = reader.list(&uri).await;
    let look = async |entry: &str| {
        let asked = look_at(&list, entry);
        let told = reader.ask(&uri, "archive_preview_entry", asked).await;
        assert_eq!(told["status"], "ok", "{entry}: {told}");
        told["data"].clone()
    };
    assert_eq!(
        look("a.md").await,
        json!({"text": "# A", "truncated": false})
    );
    assert_eq!(look("picture.png").await["text"], Value::Null);
    let shown = look("long.txt").await;
    assert_eq!(shown["truncated"], true);
    assert_eq!(shown["text"].as_str().unwrap().len(), MOST_SHOWN);
    let missing = json!({"number": 3, "revision": list["revision"]});
    let told = reader.ask(&uri, "archive_preview_entry", missing).await;
    assert_eq!(code(&told), "refused");
}

/// Files leave the archive once for each confirmation of this person, into a
/// folder of the list. Anything else writes nothing.
#[tokio::test]
async fn nothing_is_copied_out_without_the_persons_confirmation() {
    let (_temp, reader, uri) = home().await;
    let documents = format!("{}/Documents", reader.root());
    reader.open(&uri);
    let list = reader.list(&uri).await;
    let everything = |folder: &str| everything(&list, folder);
    let extract = async |body: Value| reader.copy(&uri, body).await;
    assert_eq!(
        code(&extract(everything("documents")).await),
        "not_confirmed"
    );
    with_archives(&reader.dir, |archives| {
        archives.confirm("person:local:other", WINDOW)
    });
    assert_eq!(
        code(&extract(everything("documents")).await),
        "not_confirmed"
    );
    reader.confirm();
    with_archives(&reader.dir, |archives| {
        archives.take_back(reader.context.principal_id(), WINDOW)
    });
    assert_eq!(
        code(&extract(everything("documents")).await),
        "not_confirmed"
    );
    for folder in ["trash", "webspaces", "localhost://Users", "..", ""] {
        reader.confirm();
        assert_eq!(
            code(&extract(everything(folder)).await),
            "refused",
            "{folder}"
        );
    }
    assert!(reader.names(&documents).await.is_empty());

    reader.confirm();
    let told = extract(everything("documents")).await;
    // The entry that points out of the archive is counted and named, and not copied.
    let done = [("written", 2), ("skipped", 0), ("blocked", 1)];
    for (count, expected) in done {
        assert_eq!(told["data"][count], expected, "{count}: {told}");
    }
    assert_eq!(told["data"]["folder"], "Documents");
    let first = &told["data"]["first_blocked"];
    assert_eq!(first["path"], "../c.txt", "{told}");
    assert!(first["reason"].as_str().is_some_and(|why| !why.is_empty()));
    let mut names = reader.names(&documents).await;
    names.sort();
    assert_eq!(names, ["b.txt", "day one"]);
    let copied = format!("{documents}/day one/a.txt");
    assert_eq!(reader.text(&copied).await, "one");
    assert_eq!(
        code(&extract(everything("documents")).await),
        "not_confirmed"
    );
    assert_eq!(reader.names(&documents).await.len(), 2, "copied once");

    // A file with the same name is the person's to keep, replace or leave.
    reader.write(&format!("{documents}/b.txt"), b"mine").await;
    for (rule, counts, mine) in [
        ("skip", (0, 1), "mine"),
        ("keep_both", (1, 0), "mine"),
        ("replace", (1, 0), "two"),
    ] {
        reader.confirm();
        let body = one(&list, "b.txt", "documents", rule);
        let told = extract(body).await;
        assert_eq!(told["data"]["written"], counts.0, "{rule}: {told}");
        assert_eq!(told["data"]["skipped"], counts.1, "{rule}: {told}");
        let text = reader.text(&format!("{documents}/b.txt")).await;
        assert_eq!(text, mine, "{rule}");
    }
}

/// Library keeps no name that begins or ends with a space. An item by such a
/// name is neither the folder before it nor another file, so it is blocked, also
/// in a folder that the person chose. Extract Here copies it to a new folder.
#[tokio::test]
async fn an_item_is_copied_by_the_name_that_the_list_gives_it() {
    let (_temp, reader, uri) = home().await;
    let documents = format!("{}/Documents", reader.root());
    let theirs = format!("{documents}/c.txt");
    reader.write(&theirs, b"mine").await;
    let mkdir = json!({"parent_uri": documents, "name": "a"});
    reader.library("mkdir", mkdir).await;
    let below = format!("{documents}/a/c.txt");
    reader.write(&below, b"mine").await;
    let files = [
        ("a/b.txt", "not asked for"),
        ("a/c.txt ", "one"),
        ("a/ ", "x"),
        ("a /c.txt", "x"),
        ("c.txt ", "x"),
    ];
    reader.write(&uri, &zip_of(&files)).await;
    reader.open(&uri);
    let list = reader.list(&uri).await;
    let extract = async |first: usize, last: usize| {
        reader.confirm();
        let mut body = everything(&list, "documents");
        body["everything"] = json!(false);
        body["items"] = json!([[first, last]]);
        body["same_name"] = json!("replace");
        let told = reader.copy(&uri, body).await;
        told["data"]["written"].clone()
    };
    for (at, (name, _)) in files.iter().enumerate().skip(1) {
        let row = &list["entries"][at];
        assert_eq!(row["shown"], *name);
        assert_eq!(extract(at, at).await, Value::Null, "{row}");
        assert_eq!(row["blocked"], true, "{row}");
    }
    assert_eq!(reader.names(&format!("{documents}/a")).await, ["c.txt"]);
    // The folder "a": the app names all that the list has in it.
    assert_eq!(extract(0, 2).await, 1);
    assert_eq!(reader.text(&below).await, "mine");
    assert_eq!(reader.text(&theirs).await, "mine");

    let other = uri.replace("Trip", "Other");
    reader.write(&other, &zip_of(&files[..2])).await;
    reader
        .library("extract_archive", json!({ "uri": other }))
        .await;
    let copied = other.replace(".zip", "/a/c.txt");
    assert_eq!(reader.text(&copied).await, "one");
}

/// The person confirmed what they saw. A file that changed since then is not
/// the one they saw.
#[tokio::test]
async fn an_archive_that_changed_is_not_copied_out() {
    let (_temp, reader, uri) = home().await;
    reader.open(&uri);
    let list = reader.list(&uri).await;
    reader.write(&uri, &zip_of(&[("b.txt", "changed")])).await;
    reader.confirm();
    let told = reader.copy(&uri, everything(&list, "documents")).await;
    assert_eq!(code(&told), "changed", "{told}");
    let documents = format!("{}/Documents", reader.root());
    assert!(reader.names(&documents).await.is_empty());
}

#[tokio::test]
async fn a_kind_home_cannot_open_and_a_file_that_is_gone_say_so() {
    let (_temp, reader, uri) = home().await;
    let other = uri.replace(".zip", ".7z");
    reader.write(&other, b"7z").await;
    let text = uri.replace(".zip", ".txt");
    reader.write(&text, b"no archive").await;
    let gone = uri.replace("Trip", "Gone");
    for (uri, expected) in [
        (&other, "unsupported"),
        (&text, "missing"),
        (&gone, "missing"),
    ] {
        reader.open(uri);
        let told = reader.ask(uri, "archive_entries", first()).await;
        assert_eq!(code(&told), expected, "{uri}: {told}");
        let message = told["message"].as_str().unwrap();
        assert!(!message.contains("localhost://"), "{message}");
    }
    let context = &reader.context;
    let theirs = async |uri| is_theirs(&reader.dir, &reader.registry, context, uri).await;
    assert!(theirs(&uri).await.is_ok());
    assert!(theirs(&other).await.is_ok(), "the app says why");
    assert_eq!(code(&theirs(&gone).await.unwrap_err()), "missing");
    assert_eq!(code(&theirs(&text).await.unwrap_err()), "missing");
}

/// The app asks again while Home still works, and gets the same work. That a
/// second copy never starts from one confirmation is tried with the copies, in
/// `large_tests.rs`.
#[test]
fn the_same_question_again_waits_for_the_same_work() {
    let context = HomeLaunchTokenContext::for_test(
        "person:local:a",
        "session",
        None,
        "grant",
        crate::auth::PrincipalKind::Human,
    );
    let uri = "localhost://Users/a/b.zip";
    let ask = |operation: &str, mut body: Value| {
        body["uri"] = json!(uri);
        ArchiveAsk::of(operation, "person:local:a", &body).unwrap()
    };
    let mut archives = OpenedArchives::default();
    archives.open(&context, uri);
    let list = ask("archive_entries", first());
    let (tell, answer) = watch::channel(None);
    let now = |turn: Result<Turn, Value>| match turn {
        Ok(Turn::Now(answer)) => answer,
        other => panic!("not its own answer: {other:?}"),
    };
    let taken = now(archives.work(&context, &list, || answer));
    let again = || panic!("the same work started twice");
    let second = now(archives.work(&context, &list, again));
    assert!(second.borrow().is_none());
    // Any other question about this file waits until this one has ended.
    let look = |number: u32| {
        ask(
            "archive_preview_entry",
            json!({"number": number, "revision": "r"}),
        )
    };
    let part = ask("archive_entries", json!({"from": 500, "revision": "r"}));
    for ask in [&look(1), &part] {
        let turn = archives.work(&context, ask, again);
        assert!(matches!(turn, Ok(Turn::After(_))), "{turn:?}");
    }
    tell.send(Some(json!("done"))).unwrap();
    assert_eq!(*taken.borrow(), Some(json!("done")));
    // An answer that nobody took is still there. Once taken, it is over.
    let late = now(archives.work(&context, &list, again));
    assert_eq!(*late.borrow(), Some(json!("done")));
    archives.taken(&context, &list);
    // Work that was lost holds nothing up.
    let lost = now(archives.work(&context, &list, || watch::channel(None).1));
    assert!(lost.has_changed().is_err());
    now(archives.work(&context, &look(1), || watch::channel(None).1));
}

#[test]
fn a_question_that_names_anything_else_is_none() {
    let full = json!({
        "op": "archive_extract_entries", "principal_id": "person:x", "uri": "localhost://a/b.zip",
        "items": [[0, 0]], "everything": false, "folder": "documents", "inside": "",
        "same_name": "skip", "revision": "r"
    });
    let of = |operation: &str, body: &Value| ArchiveAsk::of(operation, "person:a", body);
    assert!(of("archive_extract_entries", &full).is_some());
    for (field, value) in [
        ("destination_uri", json!("localhost://Users")),
        ("cancel", json!(true)),
        ("items", json!("a")),
        ("entries", json!(["a"])),
        ("revision", json!(null)),
        ("uri", json!(null)),
        ("folder", json!(null)),
    ] {
        let mut body = full.clone();
        body[field] = value;
        assert!(of("archive_extract_entries", &body).is_none(), "{field}");
    }
    assert!(of("archive_entries", &full).is_none());
    // What an app says is inside an archive is no name that Home takes.
    for (operation, body) in [
        ("archive_entries", json!({"uri": "localhost://a/b.zip"})),
        (
            "archive_preview_entry",
            json!({"uri": "localhost://a/b.zip", "entry": "a"}),
        ),
    ] {
        assert!(of(operation, &body).is_none(), "{operation}");
    }
    assert!(of("extract_archive", &json!({"uri": "localhost://a/b.zip"})).is_none());
}

#[test]
fn only_the_address_of_a_file_of_this_home_is_opened() {
    for good in [
        "localhost://Users/me/Downloads/Workshop 1 📦.zip",
        "localhost://WebSpaces/Operator/Projects/a+b (1).tar.gz",
    ] {
        assert!(may_be_opened(good), "{good}");
    }
    let long = format!("localhost://Users/{}", "x".repeat(MAX_URI_BYTES));
    for bad in [
        "",
        "localhost://",
        "Users/me/a.zip",
        "https://example.org/a.zip",
        "elastos://object/a.zip",
        "localhost://Users/me/../you/a.zip",
        "localhost://Users//a.zip",
        "localhost://Users/me/a\n.zip",
        &long,
    ] {
        assert!(!may_be_opened(bad), "{bad}");
    }
}

#[tokio::test]
async fn method_examples_archive_copy() {
    use crate::api::method_examples::{check, check_output};
    check("archive-manager", "entry.extract", |v| {
        ArchiveAsk::of("archive_extract_entries", "person", &v).is_some()
    });
    let (_temp, reader, uri) = home().await;
    reader.open(&uri);
    let list = reader.list(&uri).await;
    reader.confirm();
    let answer = reader.copy(&uri, everything(&list, "documents")).await;
    assert_eq!(answer["status"], "ok", "{answer}");
    check_output(
        "archive-manager/entry.extract",
        std::slice::from_ref(&answer["data"]),
    );
}
