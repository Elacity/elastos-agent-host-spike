use super::*;
use crate::api::home_door::retire_all;
use crate::api::opened_archives::tests::{home, zip_of, Reader, WINDOW};

const LIST: &str = "archive_entries";
const LOOK: &str = "archive_preview_entry";
const COPY: &str = "archive_extract_entries";

fn code(answer: &Value) -> &str {
    answer["code"].as_str().unwrap_or("ok")
}

/// The whole list, asked for as the app does.
async fn list(reader: &Reader, uri: &str) -> (String, Vec<Value>, Value) {
    let first = reader
        .ask(uri, LIST, json!({"from": 0, "revision": ""}))
        .await;
    assert_eq!(first["status"], "ok", "{first}");
    let first = first["data"].clone();
    let revision = first["revision"].as_str().unwrap().to_string();
    let mut rows = first["entries"].as_array().unwrap().clone();
    while rows.len() < first["total"].as_u64().unwrap() as usize {
        let asked = json!({"from": rows.len(), "revision": revision});
        let part = reader.ask(uri, LIST, asked).await;
        assert_eq!(part["data"]["from"], rows.len(), "{part}");
        assert!(part["data"].get("folders").is_none());
        let more = part["data"]["entries"].as_array().unwrap();
        assert!(!more.is_empty());
        rows.extend(more.clone());
    }
    (revision, rows, first)
}

fn number(rows: &[Value], shown: &str) -> u32 {
    let found = rows.iter().position(|row| row["shown"] == shown);
    found.unwrap_or_else(|| panic!("no {shown}")) as u32
}

fn copy_of(revision: &str, items: Value, folder: &str) -> Value {
    json!({
        "items": items, "everything": false, "folder": folder, "inside": "",
        "same_name": "keep_both", "revision": revision,
    })
}

fn all_of(revision: &str, folder: &str) -> Value {
    let mut body = copy_of(revision, json!([]), folder);
    body["everything"] = json!(true);
    body
}

/// Asks until the copy has ended, as the app does.
async fn copied(reader: &Reader, uri: &str, body: Value) -> Value {
    copied_in(reader, WINDOW, uri, body).await
}

async fn copied_in(reader: &Reader, window: &str, uri: &str, body: Value) -> Value {
    let copy = async {
        let mut told = reader.ask_in(window, uri, COPY, body).await;
        let mut done = 0;
        while code(&told) == "working" {
            let now = told["done"].as_u64().unwrap();
            assert!(now >= done && now <= told["of"].as_u64().unwrap(), "{told}");
            done = now;
            let wait = json!({"copying": "wait"});
            told = reader.ask_in(window, uri, COPY, wait).await;
        }
        told
    };
    tokio::time::timeout(Duration::from_secs(60), copy)
        .await
        .unwrap_or_else(|_| panic!("the copy did not end"))
}

fn files(count: usize) -> Vec<(String, &'static str)> {
    (0..count)
        .map(|at| (format!("Photos/{at:04}.txt"), "photo"))
        .collect()
}

async fn write(reader: &Reader, uri: &str, files: &[(String, &str)]) {
    let files: Vec<_> = files
        .iter()
        .map(|(name, text)| (name.as_str(), *text))
        .collect();
    reader.write(uri, &zip_of(&files)).await;
}

/// As many items as Library extracts are all listed, in parts that fit the way
/// to the app. One more, and the list says that it is not whole.
#[tokio::test]
async fn thousands_of_items_are_listed_in_parts() {
    let (_temp, reader, uri) = home().await;
    reader.open(&uri);
    for (count, truncated) in [(MOST_ITEMS, false), (MOST_ITEMS + 1, true)] {
        write(&reader, &uri, &files(count)).await;
        let (_, rows, first) = list(&reader, &uri).await;
        assert_eq!(rows.len(), MOST_ITEMS);
        assert_eq!(first["truncated"], truncated);
        if truncated {
            assert_eq!(first["truncated_reason"], "entry_limit");
        } else {
            assert!(first["truncated_reason"].is_null());
        }
        assert_eq!(first["name"], "Trip.zip");
        assert!(first["entries"].as_array().unwrap().len() < MOST_ITEMS);
        assert!(first.to_string().len() < 2 * MAX_LIST_BYTES);
        assert_eq!(rows[9_999]["shown"], "Photos/9999.txt");
        assert_eq!(rows[0]["size"], 5);
    }
}

async fn repeated_path(reader: &Reader, uri: &str) -> (String, String) {
    let uri = uri.replace("Trip.zip", "Trip.tar");
    let mut tar = tar::Builder::new(Vec::new());
    for text in ["first", "second"] {
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        tar.append_data(&mut header, "same.txt", text.as_bytes())
            .unwrap();
    }
    reader.write(&uri, &tar.into_inner().unwrap()).await;
    reader.open(&uri);
    let (revision, rows, _) = list(reader, &uri).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["shown"], rows[1]["shown"]);
    (uri, revision)
}

#[tokio::test]
async fn preview_the_second_tar_entry_with_the_same_path() {
    let (_temp, reader, uri) = home().await;
    let (uri, revision) = repeated_path(&reader, &uri).await;
    let ask = json!({"number": 1, "revision": revision});
    let shown = reader.ask(&uri, LOOK, ask).await;
    assert_eq!(shown["data"]["text"], "second", "{shown}");
}

#[tokio::test]
async fn copy_only_the_second_tar_entry_with_the_same_path() {
    let (_temp, reader, uri) = home().await;
    let (uri, revision) = repeated_path(&reader, &uri).await;
    reader.confirm_in(WINDOW);
    let ask = copy_of(&revision, json!([[1, 1]]), "documents");
    let result = copied(&reader, &uri, ask).await;
    assert_eq!(result["data"]["written"], 1, "{result}");
    let folder = format!("{}/Documents", reader.root());
    assert_eq!(reader.names(&folder).await, ["same.txt"]);
    assert_eq!(reader.text(&format!("{folder}/same.txt")).await, "second");
}

#[tokio::test]
async fn an_item_is_named_by_its_number_in_the_list_that_the_person_saw() {
    let (_temp, reader, uri) = home().await;
    reader.open(&uri);
    let (revision, rows, first) = list(&reader, &uri).await;
    let folders = first["folders"].as_array().unwrap();
    assert_eq!(
        folders[0]["id"], OWN_FOLDER,
        "2.0.2 starts with this folder too"
    );
    assert!(!first.to_string().contains("localhost://"), "{first}");
    let outside = number(&rows, "../c.txt");
    assert_eq!(rows[outside as usize]["blocked"], true);
    let look = async |number: u32, revision: &str| {
        let asked = json!({"number": number, "revision": revision});
        reader.ask(&uri, LOOK, asked).await
    };
    let text = number(&rows, "b.txt");
    let shown = json!({"text": "two", "truncated": false});
    assert_eq!(look(text, &revision).await["data"], shown);
    for number in [outside, 99] {
        assert_eq!(code(&look(number, &revision).await), "refused");
    }
    assert_eq!(code(&look(text, "rev:other").await), "changed");
    // Home forgets the lists of files that were opened long ago, not the files.
    for at in 0..MOST_LISTS {
        let other = uri.replace("Trip", &format!("Other {at}"));
        reader.write(&other, &zip_of(&[("o.txt", "o")])).await;
        reader.open(&other);
        list(&reader, &other).await;
    }
    let kept = with_archives(&reader.dir, |archives| {
        let lists = archives.files.iter().filter(|file| file.list.is_some());
        (
            lists.count(),
            archives.list(&reader.context, &uri).is_some(),
        )
    });
    assert_eq!(kept, Some((MOST_LISTS, false)));
    assert_eq!(look(text, &revision).await["data"], shown);
    // Another archive under the same name is not the one that the person saw.
    reader
        .write(&uri, &zip_of(&[("a", "a"), ("b.txt", "else")]))
        .await;
    assert_eq!(code(&look(text, &revision).await), "changed");
    let part = json!({"from": 1, "revision": revision});
    reader.open(&uri);
    let (newest, ..) = list(&reader, &uri).await;
    assert_ne!(newest, revision);
    assert_eq!(code(&reader.ask(&uri, LIST, part).await), "changed");
}

/// A copy in several steps writes each file once, and what the person did not
/// choose stays in the archive.
#[tokio::test]
async fn a_copy_in_steps_writes_each_chosen_file_once() {
    let (_temp, reader, uri) = home().await;
    let documents = format!("{}/Documents", reader.root());
    let mut inside = files(130);
    inside.push(("../way out.txt".into(), "x"));
    inside.push(("readme.txt".into(), "read"));
    write(&reader, &uri, &inside).await;
    reader.open(&uri);
    let (revision, rows, _) = list(&reader, &uri).await;
    let photos = json!([[0, 129]]);
    let asked = copy_of(&revision, photos, "documents");
    let nothing = reader.ask(&uri, COPY, json!({"copying": "wait"})).await;
    assert_eq!(code(&nothing), "nothing");
    assert_eq!(
        code(&copied(&reader, &uri, asked.clone()).await),
        "not_confirmed"
    );
    reader.confirm_in(WINDOW);
    let told = copied(&reader, &uri, asked.clone()).await;
    let done = json!({
        "folder": "Documents", "written": 130, "skipped": 0, "blocked": 0,
        "first_blocked": null,
        "stopped": false, "why": null,
    });
    assert_eq!(told["data"], done, "{told}");
    assert_eq!(reader.names(&documents).await, ["Photos"]);
    assert_eq!(
        reader.names(&format!("{documents}/Photos")).await.len(),
        130
    );
    assert_eq!(code(&copied(&reader, &uri, asked).await), "not_confirmed");

    // Everything counts the blocked item once, though Library names it in
    // every step.
    reader.confirm_in(WINDOW);
    let mut all = all_of(&revision, "documents");
    all["same_name"] = json!("skip");
    let told = copied(&reader, &uri, all).await;
    let counts = ["written", "skipped", "blocked"].map(|name| told["data"][name].clone());
    assert_eq!(counts, [json!(1), json!(130), json!(1)], "{told}");
    let read = number(&rows, "readme.txt");
    assert_eq!(
        reader.text(&format!("{documents}/readme.txt")).await,
        "read"
    );

    reader.confirm_in(WINDOW);
    let one = copy_of(&revision, json!([[read, read]]), "documents");
    let told = copied(&reader, &uri, one).await;
    assert_eq!(told["data"]["written"], 1);
    assert_eq!(told["data"]["blocked"], 0, "it was not chosen: {told}");
    assert_eq!(
        reader.names(&documents).await.len(),
        3,
        "both files are kept"
    );
}

/// Each archive has a window of its own. A yes counts in the window where the
/// person gave it, once, and in no other one.
#[tokio::test]
async fn a_yes_counts_in_its_own_window() {
    let (_temp, reader, uri) = home().await;
    let other = uri.replace("Trip", "Large");
    reader.write(&other, &zip_of(&[("o.txt", "o")])).await;
    let mut copies = Vec::new();
    for (window, uri, written) in [("trip", &uri, 2), ("large", &other, 1)] {
        reader.open(uri);
        let (revision, ..) = list(&reader, uri).await;
        copies.push((window, uri, all_of(&revision, "documents"), written));
    }
    // The person says yes in both windows before either copy begins.
    reader.confirm_in("trip");
    reader.confirm_in("large");
    for (window, uri, body, written) in &copies {
        let told = copied_in(&reader, window, uri, body.clone()).await;
        assert_eq!(told["data"]["written"], *written, "{window}: {told}");
        let again = copied_in(&reader, window, uri, body.clone()).await;
        assert_eq!(code(&again), "not_confirmed", "{window}: {again}");
    }
    // Neither a yes in the other window nor one on the small screen is one here.
    let (window, uri, body, _) = &copies[0];
    reader.confirm_in("large");
    reader.confirm();
    let told = copied_in(&reader, window, uri, body.clone()).await;
    assert_eq!(code(&told), "not_confirmed", "{told}");
    let (window, uri, body, _) = &copies[1];
    let told = copied_in(&reader, window, uri, body.clone()).await;
    assert_eq!(told["data"]["written"], 1, "{told}");
}

/// What a test waits for beside a copy. A copy that ended before, or never got
/// so far, ends the wait too.
async fn until<T>(mut there: impl FnMut() -> Option<T>) -> T {
    let looks = async {
        loop {
            match there() {
                Some(it) => break it,
                None => tokio::task::yield_now().await,
            }
        }
    };
    let came = tokio::time::timeout(Duration::from_secs(60), looks).await;
    came.expect("the copy never got so far")
}

/// Each step waits for Library, so the person's stop comes between two of them.
#[tokio::test]
async fn a_copy_stops_between_two_steps_and_says_what_was_copied() {
    let (_temp, reader, uri) = home().await;
    write(&reader, &uri, &files(5 * LEAST_IN_A_STEP)).await;
    reader.open(&uri);
    let (revision, ..) = list(&reader, &uri).await;
    let library = Library {
        data_dir: &reader.dir,
        registry: &reader.registry,
        context: &reader.context,
        uri: &uri,
    };
    let asked = |folder: &str| {
        let mut body = all_of(&revision, folder);
        body["uri"] = json!(uri);
        ArchiveAsk::of(COPY, reader.context.principal_id(), &body)
            .unwrap()
            .call
    };
    let progress = Progress::default();
    let stop = async {
        until(|| (progress.done.load(Ordering::Acquire) > 0).then_some(())).await;
        progress.stop.store(true, Ordering::Release);
    };
    let call = asked("documents");
    let (told, ()) = tokio::join!(library.copy_out(&call, &progress), stop);
    let told = told.unwrap();
    assert_eq!(told["stopped"], true, "{told}");
    let written = told["written"].as_u64().unwrap() as usize;
    assert!(
        (LEAST_IN_A_STEP..5 * LEAST_IN_A_STEP).contains(&written),
        "{told}"
    );
    let photos = format!("{}/Documents/Photos", reader.root());
    assert_eq!(reader.names(&photos).await.len(), written);
}

/// The app hears how far a copy is while it goes on, and its stop reaches it.
#[tokio::test]
async fn the_app_hears_how_far_a_copy_is_and_can_stop_it() {
    let (_temp, reader, uri) = home().await;
    reader.open(&uri);
    reader.confirm_in(WINDOW);
    let mut body = all_of("rev", "documents");
    body["uri"] = json!(uri);
    let ask = ArchiveAsk::of(COPY, reader.context.principal_id(), &body).unwrap();
    let (tell, answer) = watch::channel(None);
    let going = with_archives(&reader.dir, |archives| {
        archives.copy(&reader.context, WINDOW, &ask, |_| answer)
    });
    let going = going.unwrap().ok().unwrap();
    going.progress.of.store(500, Ordering::Release);
    going.progress.done.store(120, Ordering::Release);
    let now = async |now: &str| reader.ask(&uri, COPY, json!({ "copying": now })).await;
    let told = now("wait").await;
    assert_eq!(
        (code(&told), &told["done"], &told["of"]),
        ("working", &json!(120), &json!(500))
    );
    reader.confirm_in(WINDOW);
    assert_eq!(
        code(&reader.ask(&uri, COPY, all_of("rev", "home")).await),
        "busy"
    );
    assert_eq!(code(&now("stop").await), "ok");
    assert!(going.progress.stop.load(Ordering::Acquire));
    tell.send(Some(json!({"status": "ok", "data": {"stopped": true}})))
        .unwrap();
    assert_eq!(now("wait").await["data"]["stopped"], true);
    assert_eq!(code(&now("wait").await), "nothing");
}

/// One copy of a file at a time, and its answer is there until the app has it.
#[tokio::test]
async fn one_copy_of_a_file_goes_on_at_a_time() {
    let (_temp, reader, uri) = home().await;
    let person = reader.context.principal_id().to_string();
    let ask = |mut body: Value| {
        body["uri"] = json!(uri);
        ArchiveAsk::of(COPY, &person, &body).unwrap()
    };
    let mut archives = OpenedArchives::default();
    archives.open(&reader.context, &uri);
    let start = ask(all_of("rev", "documents"));
    let wait = ask(json!({"copying": "wait"}));
    let never = |_| panic!("a copy started");
    let refusal = |told: Result<Copying, Value>| told.err().map(|why| code(&why).to_string());
    let context = &reader.context;
    assert_eq!(
        refusal(archives.copy(context, WINDOW, &start, never)).unwrap(),
        "not_confirmed"
    );
    archives.confirm(&person, WINDOW);
    let (tell, answer) = watch::channel(None);
    let going = archives
        .copy(context, WINDOW, &start, |_| answer)
        .ok()
        .unwrap();
    archives.confirm(&person, WINDOW);
    assert_eq!(
        refusal(archives.copy(context, WINDOW, &start, never)).unwrap(),
        "busy"
    );
    archives.copy_is_told(context, &uri);
    let same = archives.copy(context, WINDOW, &wait, never).ok().unwrap();
    assert!(Arc::ptr_eq(&same.progress, &going.progress));
    tell.send(Some(json!("done"))).unwrap();
    drop(tell);
    let late = archives.copy(context, WINDOW, &wait, never).ok().unwrap();
    assert_eq!(*late.answer.borrow(), Some(json!("done")));
    archives.copy_is_told(context, &uri);
    assert_eq!(
        refusal(archives.copy(context, WINDOW, &wait, never)).unwrap(),
        "nothing"
    );
    // A copy whose work was lost holds nothing up. The confirmation is there.
    let lost = archives.copy(context, WINDOW, &start, |_| watch::channel(None).1);
    assert!(lost.is_ok());
    assert_eq!(
        refusal(archives.copy(context, WINDOW, &wait, never)).unwrap(),
        "nothing"
    );
    archives.confirm(&person, WINDOW);
    assert!(archives
        .copy(context, WINDOW, &start, |_| watch::channel(None).1)
        .is_ok());
}

/// Any folder of the person, or a new one in it. Not Home's own folders, not
/// another person's, and nothing that is no folder's name.
#[tokio::test]
async fn files_go_into_any_folder_of_the_person_and_into_no_other() {
    let (_temp, reader, uri) = home().await;
    reader.open(&uri);
    let (revision, ..) = list(&reader, &uri).await;
    let root = reader.root();
    let copy = async |folder: &str, inside: &str| {
        reader.confirm_in(WINDOW);
        let mut body = all_of(&revision, folder);
        body["inside"] = json!(inside);
        copied(&reader, &uri, body).await
    };
    let before = reader.names(&root).await;
    let own = |path: &str| format!("{root}{path}");
    let folder = str::to_string;
    for (folder, inside) in [
        (folder("localhost://Users/somebody-else/Documents"), ""),
        (own("-more/Documents"), ""),
        (own("/.Trash"), ""),
        (own("/.AppData/ElastOS"), ""),
        (own("/../else"), ""),
        (folder("localhost://Local"), ""),
        (folder("elastos://object"), ""),
        (folder("trash"), ""),
        (folder("documents"), ".."),
        (folder("documents"), "a/b"),
        (folder("documents"), " a"),
        (folder("documents"), "C:"),
        (folder("localhost://WebSpaces/Operator"), "new"),
        (folder("localhost://WebSpaces/Operator"), ""),
    ] {
        let told = copy(&folder, inside).await;
        assert_eq!(code(&told), "refused", "{folder} {inside}: {told}");
        let said = told["message"].as_str().unwrap();
        assert!(!said.contains("localhost://"), "{said}");
    }
    assert_eq!(reader.names(&root).await, before);
    assert!(reader.names(&format!("{root}/Documents")).await.is_empty());

    let told = copy(&format!("{root}/Documents"), "2026").await;
    assert_eq!(told["data"]["written"], 2, "{told}");
    assert_eq!(told["data"]["folder"], "Documents/2026");
    let day = format!("{root}/Documents/2026/day one/a.txt");
    assert_eq!(reader.text(&day).await, "one");
    let told = copy(&format!("{root}/Documents/2026"), "").await;
    assert_eq!(told["data"]["folder"], "Documents/2026");
}

/// "Into a new folder" does not take a folder that is there already.
#[tokio::test]
async fn a_new_folder_does_not_write_into_one_that_is_there() {
    let (_temp, reader, uri) = home().await;
    let documents = format!("{}/Documents", reader.root());
    reader
        .write(&format!("{documents}/2026/notes.txt"), b"mine")
        .await;
    reader
        .write(&uri, &zip_of(&[("notes.txt", "theirs")]))
        .await;
    reader.open(&uri);
    let (revision, ..) = list(&reader, &uri).await;
    reader.confirm_in(WINDOW);
    let mut body = all_of(&revision, "documents");
    body["inside"] = json!("2026");
    body["same_name"] = json!("replace");
    let told = copied(&reader, &uri, body).await;
    assert_eq!(
        reader.text(&format!("{documents}/2026/notes.txt")).await,
        "mine",
        "{told}"
    );
}

/// The dialog keeps the name of the new folder. So the next copy goes into the
/// same one, and what is there is the person's to keep or to replace. When they
/// took the folder away, the next copy makes a new one.
#[tokio::test]
async fn the_next_copy_goes_into_the_new_folder_that_the_last_one_made() {
    use elastos_common::localhost::rooted_localhost_fs_path;

    let (_temp, reader, uri) = home().await;
    reader
        .write(&uri, &zip_of(&[("notes.txt", "from the archive")]))
        .await;
    reader.open(&uri);
    let (revision, ..) = list(&reader, &uri).await;
    let folder = format!("{}/Documents/Trip", reader.root());
    let notes = format!("{folder}/notes.txt");
    let disk = rooted_localhost_fs_path(&reader.dir, &folder).unwrap();
    let copy = async |same_name: &str| {
        reader.confirm_in(WINDOW);
        let mut body = all_of(&revision, "documents");
        body["inside"] = json!("Trip");
        body["same_name"] = json!(same_name);
        copied(&reader, &uri, body).await
    };
    let told = copy("skip").await;
    assert_eq!(told["data"]["written"], 1, "{told}");
    reader.write(&notes, b"mine").await;
    for (same_name, written, files, now) in [
        ("skip", 0, 1, "mine"),
        ("keep_both", 1, 2, "mine"),
        ("replace", 1, 2, "from the archive"),
    ] {
        let told = copy(same_name).await;
        assert_eq!(told["data"]["written"], written, "{told}");
        assert_eq!(std::fs::read_dir(&disk).unwrap().count(), files);
        assert_eq!(reader.text(&notes).await, now, "{same_name}");
    }

    std::fs::rename(&disk, disk.with_file_name("Elsewhere")).unwrap();
    reader.write(&notes, b"another folder").await;
    let told = copy("replace").await;
    assert_ne!(told["status"], "ok", "{told}");
    assert_eq!(reader.text(&notes).await, "another folder");
    std::fs::remove_dir_all(&disk).unwrap();
    let told = copy("replace").await;
    assert_eq!(told["data"]["written"], 1, "{told}");
}

/// One item cannot be read. The folder that this archive made is still there and
/// still its own, so the next item goes into it.
#[tokio::test]
async fn a_copy_that_fails_leaves_the_new_folder_to_the_next_one() {
    use std::io::Write as _;
    let (_temp, reader, uri) = home().await;
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, text) in [("a.txt", "one"), ("b.txt", "damaged"), ("c.txt", "three")] {
        archive.start_file(name, options).unwrap();
        archive.write_all(text.as_bytes()).unwrap();
    }
    let mut bytes = archive.finish().unwrap().into_inner();
    let at = bytes.windows(7).position(|it| it == b"damaged").unwrap();
    bytes[at] = b'D';
    reader.write(&uri, &bytes).await;
    reader.open(&uri);
    let (revision, rows, _) = list(&reader, &uri).await;
    let copy = async |name: &str| {
        reader.confirm_in(WINDOW);
        let at = number(&rows, name);
        let mut body = copy_of(&revision, json!([[at, at]]), "documents");
        body["inside"] = json!("Trip");
        copied(&reader, &uri, body).await
    };
    let told = copy("a.txt").await;
    assert_eq!(told["data"]["written"], 1, "{told}");
    let told = copy("b.txt").await;
    assert_eq!(told["status"], "error", "{told}");
    let told = copy("c.txt").await;
    assert_eq!(told["data"]["written"], 1, "{told}");
    let folder = format!("{}/Documents/Trip", reader.root());
    assert_eq!(reader.text(&format!("{folder}/c.txt")).await, "three");
}

#[tokio::test]
async fn a_later_step_only_writes_in_the_new_folder_it_made() {
    use elastos_common::localhost::rooted_localhost_fs_path;

    let (_temp, reader, uri) = home().await;
    let mut inside = files(50);
    inside.push(("notes.txt".into(), "theirs"));
    write(&reader, &uri, &inside).await;
    reader.open(&uri);
    let (revision, ..) = list(&reader, &uri).await;
    let documents = format!("{}/Documents", reader.root());
    let disk = rooted_localhost_fs_path(&reader.dir, &documents).unwrap();
    reader
        .write(&format!("{documents}/other/notes.txt"), b"mine")
        .await;
    let library = Library {
        data_dir: &reader.dir,
        registry: &reader.registry,
        context: &reader.context,
        uri: &uri,
    };
    let mut body = all_of(&revision, "documents");
    body["uri"] = json!(uri);
    body["same_name"] = json!("replace");
    for name in ["unchanged", "swapped"] {
        body["inside"] = json!(name);
        let ask = ArchiveAsk::of(COPY, reader.context.principal_id(), &body).unwrap();
        let mut progress = Progress::default();
        if name == "swapped" {
            let disk = disk.clone();
            progress.after_first = Some(Box::new(move || {
                std::fs::rename(disk.join("swapped"), disk.join("moved")).unwrap();
                std::fs::rename(disk.join("other"), disk.join("swapped")).unwrap();
            }));
        }
        let told = library.copy_out(&ask.call, &progress).await.unwrap();
        let notes = reader.text(&format!("{documents}/{name}/notes.txt")).await;
        if name == "swapped" {
            assert_eq!(notes, "mine", "{told}");
            assert_eq!(told["written"], 50);
            assert!(told["why"].is_string());
            let moved = format!("{documents}/moved/Photos");
            assert_eq!(reader.names(&moved).await.len(), 50);
        } else {
            assert_eq!(notes, "theirs", "{told}");
            assert_eq!(told["written"], 51);
        }
    }
}

/// Extracting an entry with the archive's own name into the archive's folder
/// with Replace does not overwrite the archive itself.
#[tokio::test]
async fn extract_does_not_replace_the_archive_itself() {
    use std::io::Write as _;
    let (_temp, reader, uri) = home().await;
    let inner = zip_of(&[("inner.txt", "inner")]);
    let mut outer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    outer.start_file("Trip.zip", options).unwrap();
    outer.write_all(&inner).unwrap();
    outer.start_file("unique.txt", options).unwrap();
    outer.write_all(b"keep me").unwrap();
    let outer = outer.finish().unwrap().into_inner();
    reader.write(&uri, &outer).await;
    reader.open(&uri);
    let (revision, rows, _) = list(&reader, &uri).await;
    let inner_num = number(&rows, "Trip.zip");
    reader.confirm_in(WINDOW);
    let mut body = copy_of(&revision, json!([[inner_num, inner_num]]), OWN_FOLDER);
    body["same_name"] = json!("replace");
    let told = copied(&reader, &uri, body).await;
    assert_eq!(told["data"]["written"], 0, "{told}");
    assert_eq!(told["data"]["blocked"], 1, "{told}");
    let (_, after_rows, _) = list(&reader, &uri).await;
    assert!(
        after_rows.iter().any(|row| row["shown"] == "unique.txt"),
        "original archive lost unique.txt: {after_rows:?}"
    );
}

/// The person sees a folded list, so a whole archive never writes into the
/// folders that Home keeps for itself.
#[tokio::test]
async fn a_whole_archive_leaves_homes_own_folders_alone() {
    let (_temp, reader, uri) = home().await;
    let mut inside = files(60);
    inside.push((".AppData/ElastOS/notes.json".into(), "x"));
    inside.push((".trash/old.txt".into(), "x"));
    write(&reader, &uri, &inside).await;
    reader.open(&uri);
    let (revision, ..) = list(&reader, &uri).await;
    let own = format!("{}/Documents", reader.root());
    for (folder, written, blocked) in [("home", 60, 2), (own.as_str(), 62, 0)] {
        reader.confirm_in(WINDOW);
        let told = copied(&reader, &uri, all_of(&revision, folder)).await;
        assert_eq!(told["data"]["written"], written, "{folder}: {told}");
        assert_eq!(told["data"]["blocked"], blocked, "{folder}: {told}");
    }
}

#[tokio::test]
async fn a_lock_ends_the_lists_and_the_copies() {
    let (temp, reader, uri) = home().await;
    reader.open(&uri);
    let (revision, ..) = list(&reader, &uri).await;
    reader.confirm_in(WINDOW);
    retire_all(temp.path());
    for (operation, body) in [
        (LIST, json!({"from": 0, "revision": ""})),
        (LOOK, json!({"number": 0, "revision": revision})),
        (COPY, all_of(&revision, "documents")),
        (COPY, json!({"copying": "wait"})),
    ] {
        let told = reader.ask(&uri, operation, body).await;
        assert_eq!(code(&told), "not_opened", "{operation}: {told}");
    }
    reader.open(&uri);
    let told = copied(&reader, &uri, all_of(&revision, "documents")).await;
    assert_eq!(code(&told), "not_confirmed");
}

/// Another sign-in of the same person, as on their phone.
fn phone_of(reader: &Reader) -> HomeLaunchTokenContext {
    let state = crate::auth::load_auth_state(&reader.dir).unwrap();
    let mut sign_ins = state.sessions.into_iter().map(|stored| stored.grant);
    let first = reader.context.session_id();
    let mut grant = sign_ins.find(|it| it.session_id == first).unwrap();
    (grant.session_id, grant.grant_id) = ("auth:phone".into(), "grant:phone".into());
    let phone = HomeLaunchTokenContext::for_test(
        grant.principal_id.clone(),
        grant.session_id.clone(),
        Some(grant.proof_binding_id.clone()),
        grant.grant_id.clone(),
        crate::auth::PrincipalKind::Human,
    );
    crate::auth::store_session_grant(&reader.dir, grant).unwrap();
    phone
}

fn signs_out(reader: &Reader) {
    let (session, now) = (reader.context.session_id(), crate::auth::now_ts());
    crate::auth::revoke_session_grant(&reader.dir, session, now).unwrap();
}

/// The sign-in is over while a copy goes on. No further step begins, whether
/// or not Home has tidied up yet, and what is open under another sign-in stays.
/// When the person opens the archive again, they read how far the copy came.
#[tokio::test]
async fn a_copy_ends_with_the_sign_in_and_the_person_reads_how_far_it_came() {
    let (_temp, mut reader, uri) = home().await;
    let all = 5 * LEAST_IN_A_STEP;
    write(&reader, &uri, &files(all)).await;
    reader.open(&uri);
    let (revision, _, first) = list(&reader, &uri).await;
    assert!(first["note"].is_null(), "{first}");
    let phone = phone_of(&reader);
    let other = uri.replace("Trip", "Other");
    with_archives(&reader.dir, |archives| archives.open(&phone, &other)).unwrap();
    let going = || {
        with_archives(&reader.dir, |archives| {
            archives.file(&reader.context, &uri)?.copying.clone()
        })
        .flatten()
    };
    let signs_out = async {
        let begun = |copy: &Copying| copy.progress.done.load(Ordering::Acquire) > 0;
        let mut copy = until(|| going().filter(begun)).await;
        signs_out(&reader);
        // Nobody can ask for it now, and it ends all the same.
        let told = copy.answer.wait_for(Option::is_some).await.unwrap();
        told.clone().unwrap()
    };
    reader.confirm_in(WINDOW);
    let copy = reader.ask(&uri, COPY, all_of(&revision, "documents"));
    let (_, told) = tokio::join!(copy, signs_out);
    assert_eq!(told["data"]["stopped"], true, "{told}");
    let written = told["data"]["written"].as_u64().unwrap() as usize;
    assert!((LEAST_IN_A_STEP..all).contains(&written), "{told}");
    let photos = format!("{}/Documents/Photos", reader.root());
    assert_eq!(reader.names(&photos).await.len(), written);

    crate::api::home_door::retire_ended(&reader.dir);
    let open = with_archives(&reader.dir, |archives| {
        let first = archives.is_open(&reader.context, &uri);
        (first, archives.is_open(&phone, &other))
    });
    assert_eq!(open, Some((false, true)));

    // Not even a lock takes the news away.
    retire_all(&reader.dir);
    reader.context = phone;
    reader.open(&uri);
    let (revision, _, again) = list(&reader, &uri).await;
    let note = again["note"].as_str().unwrap();
    assert!(note.contains(&format!("{written} of {all} ")), "{note}");
    reader.confirm_in(WINDOW);
    let told = copied(&reader, &uri, all_of(&revision, "home")).await;
    assert_eq!(told["data"]["written"], all, "{told}");
    let (.., after) = list(&reader, &uri).await;
    assert!(after["note"].is_null(), "{after}");
}

/// A step under way ends by itself, so no step is much of a large archive.
#[test]
fn a_step_has_few_items_and_few_bytes() {
    let paths: Vec<String> = (0..120).map(|at| format!("{at:03}")).collect();
    let names: Vec<&str> = paths.iter().map(String::as_str).collect();
    let mut list = listing(&names);
    let sizes = |list: &Listing| -> Vec<usize> {
        let steps = extractions(list, &paths, false);
        assert_eq!(steps.concat(), paths);
        steps.into_iter().map(<[String]>::len).collect()
    };
    assert_eq!(sizes(&list), [50, 50, 20]);
    for item in &mut list.items[..4] {
        item.size = Some(MOST_BYTES_IN_A_STEP / 2);
    }
    list.items[4].size = Some(2 * MOST_BYTES_IN_A_STEP);
    assert_eq!(sizes(&list), [2, 2, 1, 50, 50, 15]);
    // An archive can name one place twice and say any size, more than there is.
    let mut again = listing(&names[..1]);
    again.items[0].size = Some(u64::MAX);
    for item in &mut list.items[..2] {
        item.size = Some(u64::MAX);
    }
    list.items.append(&mut again.items);
    assert_eq!(sizes(&list), [1, 1, 2, 1, 50, 50, 15]);
}

/// Prefer few reads. When even twenty full requests cannot hold the files,
/// use exactly as many as their sizes require.
#[test]
fn many_large_files_go_in_few_steps() {
    const LARGE: u64 = 100 * 1024 * 1024;
    for count in [40, 512, MOST_ITEMS] {
        let paths: Vec<String> = (0..count).map(|at| format!("{at:05}")).collect();
        let names: Vec<&str> = paths.iter().map(String::as_str).collect();
        let mut list = listing(&names);
        for item in &mut list.items {
            item.size = Some(LARGE);
        }
        let steps = steps(&list.sizes(&paths), &paths);
        assert_eq!(steps.concat(), paths);
        assert!(steps.len() <= MOST_STEPS, "{count}: {}", steps.len());
        // Each step has its share of the bytes, and none has nearly all.
        let share = count.div_ceil(MOST_STEPS);
        assert!(steps.iter().all(|step| step.len() <= share), "{count}");
        let calls = extractions(&list, &paths, false);
        assert_eq!(calls.concat(), paths);
        assert_eq!(calls.len(), MOST_STEPS.max(count.div_ceil(10)));
        assert!(calls.iter().all(|part| part.len() <= 10));
    }
    // Large and small files mixed, and sizes that no file has.
    let paths: Vec<String> = (0..2000).map(|at| format!("{at:05}")).collect();
    let names: Vec<&str> = paths.iter().map(String::as_str).collect();
    let mut list = listing(&names);
    for (at, item) in list.items.iter_mut().enumerate() {
        item.size = Some(if at % 97 == 0 { LARGE } else { 1 });
    }
    assert!(extractions(&list, &paths, false).len() <= MOST_STEPS);
    for item in &mut list.items {
        item.size = Some(u64::MAX);
    }
    let all = steps(&list.sizes(&paths), &paths);
    assert_eq!(all.concat(), paths);
    assert!(all.len() <= MOST_STEPS, "{}", all.len());
}

/// Large files followed by small ones stay in steps of 128 MiB when more small
/// files in a step keep the copy within 20 steps.
#[test]
fn large_files_then_small_ones_keep_each_step_under_128_mib() {
    const LARGE: u64 = 16 * 1024 * 1024;
    let paths: Vec<String> = (0..1000).map(|at| format!("{at:05}")).collect();
    let names: Vec<&str> = paths.iter().map(String::as_str).collect();
    let mut list = listing(&names);
    for item in &mut list.items[..50] {
        item.size = Some(LARGE);
    }
    for item in &mut list.items[50..] {
        item.size = Some(1);
    }
    let parts = extractions(&list, &paths, false);
    assert_eq!(parts.concat(), paths);
    assert!(parts.len() <= MOST_STEPS, "{}", parts.len());
    let size_of = |path: &String| {
        list.items
            .iter()
            .find(|item| item.path == *path)
            .and_then(|item| item.size)
            .unwrap_or_default()
    };
    for part in &parts {
        let size: u64 = part.iter().map(size_of).sum();
        assert!(
            size <= MOST_BYTES_IN_A_STEP || part.len() == 1,
            "{size} bytes in {} files",
            part.len()
        );
    }
}

/// Run Library's preflight on real compressed entries without writing 20 GiB.
#[test]
fn each_of_201_large_zip_entries_fits_its_extraction_request() {
    use crate::library::check_zip_step;
    use std::io::{Cursor, Read as _};

    const SIZE: u64 = 100 * 1024 * 1024;
    let mut one = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    one.start_file("one", options).unwrap();
    std::io::copy(&mut std::io::repeat(0).take(SIZE), &mut one).unwrap();
    let base = one.finish().unwrap().into_inner();
    let mut source = zip::ZipArchive::new(Cursor::new(base)).unwrap();
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for at in 0..201 {
        let file = source.by_name("one").unwrap();
        writer
            .raw_copy_file_rename(file, format!("f{at:03}"))
            .unwrap();
    }
    let bytes = writer.finish().unwrap().into_inner();
    let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
    let mut list = listing(&[]);
    for at in 0..zip.len() {
        let file = zip.by_index(at).unwrap();
        assert_eq!(file.size(), SIZE);
        list.items.push(Item {
            path: file.name().unwrap().into_owned(),
            folder: false,
            blocked: false,
            size: Some(file.size()),
            modified: None,
        });
    }
    let (paths, _) = plan(&list, &[], true, false).unwrap();
    assert_eq!(paths.len(), 201);
    assert!(check_zip_step(&bytes, &paths[..11]).is_err());
    let parts = extractions(&list, &paths, false);
    assert_eq!(parts.concat(), paths);
    for part in &parts {
        check_zip_step(&bytes, part).unwrap();
    }
    assert_eq!(parts.len(), 21);
    assert_eq!(extractions(&list, &paths[..200], false).len(), MOST_STEPS);
    let spaces = extractions(&list, &paths, true);
    assert_eq!(spaces.concat(), paths);
    assert!(spaces.iter().all(|part| part.len() <= 2));
}

/// The same, as Library is asked: Home reads the archive no more often than
/// for the most steps that a copy has.
#[tokio::test]
async fn a_copy_of_many_large_files_reads_the_archive_few_times() {
    let (_temp, reader, uri) = home().await;
    write(&reader, &uri, &files(40)).await;
    reader.open(&uri);
    let (revision, ..) = list(&reader, &uri).await;
    let reads = || {
        let reads = crate::auth::principal_object_io::reads(&reader.dir);
        reads
            .iter()
            .filter(|path| path.ends_with("Trip.zip"))
            .count()
    };
    let before = reads();
    reader.confirm_in(WINDOW);
    let one = copy_of(&revision, json!([[0, 0]]), "documents");
    let told = copied(&reader, &uri, one).await;
    assert_eq!(told["data"]["written"], 1, "{told}");
    let for_one_step = reads() - before;
    assert!(for_one_step > 0);
    // The list says that each file is large.
    let paths: Vec<String> = files(40).into_iter().map(|(path, _)| path).collect();
    let names: Vec<&str> = paths.iter().map(String::as_str).collect();
    let mut large = listing(&names);
    large.revision.clone_from(&revision);
    for item in &mut large.items {
        item.size = Some(100 * 1024 * 1024);
    }
    with_archives(&reader.dir, |archives| {
        archives.keep_list(&reader.context, &uri, Arc::new(large));
    });
    let before = reads();
    reader.confirm_in(WINDOW);
    let told = copied(&reader, &uri, all_of(&revision, "documents")).await;
    assert_eq!(told["data"]["written"], 40, "{told}");
    let all = reads() - before;
    assert!(all <= MOST_STEPS * for_one_step, "{all} and {for_one_step}");
}

fn listing(items: &[&str]) -> Listing {
    let item = |shown: &&str| Item {
        path: shown.trim_end_matches('/').into(),
        folder: shown.ends_with('/'),
        blocked: shown.starts_with(".."),
        size: None,
        modified: None,
    };
    Listing {
        name: "a.zip".into(),
        revision: "rev".into(),
        items: items.iter().map(item).collect(),
        truncated: false,
        truncated_reason: None,
        note: None,
    }
}

#[test]
fn a_plan_names_each_file_once_and_a_folder_only_when_nothing_in_it_is_chosen() {
    let mut list = listing(&[
        "Trip/",
        "Trip/a",
        "Trip/a",
        "../x",
        "Trip-b/",
        "Empty/",
        "Trip/In/",
        "Trip/In/c",
        "z",
    ]);
    let paths = |items: &[(u32, u32)]| plan(&list, items, false, false).unwrap().0;
    assert_eq!(
        paths(&[(0, 8)]),
        ["Empty", "Trip-b", "Trip/In/c", "Trip/a", "z"]
    );
    assert_eq!(
        paths(&[(0, 0)]),
        ["Trip"],
        "with all that is in it, as before"
    );
    assert_eq!(paths(&[(1, 1), (8, 8)]), ["Trip/a", "z"]);
    let (all, blocked) = plan(&list, &[], true, false).unwrap();
    assert_eq!((all.len(), blocked.len()), (5, 1));
    let bad: [&[(u32, u32)]; 7] = [
        &[],
        &[(3, 3)],
        &[(8, 9)],
        &[(9, 9)],
        &[(2, 1)],
        &[(0, 3), (3, 4)],
        &[(0, u32::MAX)],
    ];
    for items in bad {
        let refusal = plan(&list, items, false, false).err();
        assert_eq!(
            code(&refusal.expect("nothing to copy")),
            "refused",
            "{items:?}"
        );
    }
    list.truncated = true;
    assert_eq!(plan(&list, &[], true, true).unwrap().0, [WHOLE_ARCHIVE]);
    assert!(plan(&listing(&[]), &[], true, false).is_err());
    assert!(plan(&listing(&["../x"]), &[], true, false).is_err());
}

#[test]
fn the_longest_text_fits_the_way_to_the_app() {
    for text in ["a", "\u{1}", "\n", "\"", "é", "🍋"] {
        let text = text.repeat(400 * 1024 / text.len());
        let shown = as_much_as_fits(&text);
        assert!(json!(shown).to_string().len() <= MAX_LIST_BYTES + 2);
        assert!(json!(shown).to_string().len() > MAX_LIST_BYTES - 8);
        assert!(text.starts_with(shown));
    }
    assert_eq!(as_much_as_fits("short"), "short");
}

#[test]
fn a_question_of_the_larger_screen_that_names_anything_else_is_none() {
    let of = |operation: &str, body: &Value| ArchiveAsk::of(operation, "person:a", body).is_some();
    let uri = "localhost://a/b.zip";
    let copy = {
        let mut body = all_of("rev", "documents");
        body["uri"] = json!(uri);
        body
    };
    for (operation, body) in [
        (LIST, json!({"uri": uri, "from": 0, "revision": ""})),
        (LOOK, json!({"uri": uri, "number": 1, "revision": "rev"})),
        (COPY, copy),
        (COPY, json!({"uri": uri, "copying": "stop"})),
    ] {
        assert!(of(operation, &body), "{body}");
        for other in [LIST, LOOK, COPY]
            .into_iter()
            .filter(|other| *other != operation)
        {
            assert!(!of(other, &body), "{other}: {body}");
        }
        let fields: Vec<_> = body.as_object().unwrap().keys().cloned().collect();
        for field in fields {
            let mut less = body.clone();
            less.as_object_mut().unwrap().remove(&field);
            assert!(!of(operation, &less), "without {field}: {less}");
        }
        for (field, value) in [
            ("destination_uri", json!("localhost://Users")),
            ("entry", json!("a.txt")),
            ("principal_did", json!("did:x")),
        ] {
            let mut more = body.clone();
            more[field] = value;
            assert!(!of(operation, &more), "{field}: {more}");
        }
    }
    for operation in ["part", "look", "copy_out", "copying", "archive_from"] {
        let body = json!({"uri": uri, "from": 0, "revision": ""});
        assert!(!of(operation, &body), "{operation}");
    }
}
