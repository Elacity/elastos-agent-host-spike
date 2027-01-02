use super::*;
use crate::library::test_object_request;
use base64::Engine as _;
use std::path::PathBuf;

const PERSON: &str = "person:local:ada";

/// A person with some files.
struct Owner {
    home: tempfile::TempDir,
    root: String,
}

impl Owner {
    /// As after the first passphrase or Recovery Kit.
    fn with_a_key() -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = crate::auth::store_test_principal_root_protection(home.path(), PERSON);
        let root = root.localhost_root;
        Self { home, root }
    }

    fn without_a_key() -> Self {
        let home = tempfile::tempdir().unwrap();
        let root = crate::auth::store_test_human_principal(home.path(), PERSON).localhost_root;
        Self { home, root }
    }

    fn ask(&self, mut request: Value) -> Value {
        request["principal_id"] = json!(PERSON);
        for field in ["uri", "parent_uri", "target_parent_uri"] {
            if let Some(place) = request.get(field).and_then(Value::as_str) {
                request[field] = json!(format!("{}/{place}", self.root));
            }
        }
        test_object_request(self.home.path(), &request)
    }

    fn done(&self, request: Value) -> Value {
        let answer = self.ask(request.clone());
        assert_eq!(answer["status"], "ok", "{request} {answer}");
        answer["data"].clone()
    }

    fn write(&self, place: &str, text: impl AsRef<[u8]>) {
        let data = base64::engine::general_purpose::STANDARD.encode(text);
        self.done(json!({"op": "write", "uri": place, "data": data}));
    }

    fn path(&self, place: &str) -> PathBuf {
        rooted_localhost_fs_path(self.home.path(), &format!("{}/{place}", self.root)).unwrap()
    }

    /// The time of a file, as if nobody had changed it for years.
    fn set_old(&self, place: &str, seconds: u64) {
        let file = std::fs::File::options().write(true).open(self.path(place));
        let long_ago = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000 + seconds);
        file.unwrap().set_modified(long_ago).unwrap();
    }

    /// A file as another part of Home would leave it.
    fn seed(&self, place: &str, text: &str) {
        let path = self.path(place);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn search(&self, words: &str) -> Value {
        self.done(json!({"op": "search", "query": words, "look": true}))
    }

    /// The names that were found, in order.
    fn found(&self, words: &str) -> Vec<String> {
        names(&self.search(words))
    }

    fn list(&self) -> PathBuf {
        self.path(".AppData/LocalHost/.Runtime/Library/search-list.bin")
    }
}

fn names(answer: &Value) -> Vec<String> {
    let hits = answer["hits"].as_array().unwrap().iter();
    hits.map(|hit| hit["name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn search_finds_names_and_words_in_every_folder() {
    let owner = Owner::with_a_key();
    owner.write(
        "Documents/Rent contract 2027.pdf",
        "%PDF not text \0 deposit",
    );
    owner.done(json!({"op": "mkdir", "parent_uri": "Documents", "name": "Rent receipts"}));
    owner.write("Documents/Rent receipts/March.txt", "Paid 640 on the first");
    owner.write("Documents/Rent receipts/April.txt", "Paid 640 on the third");
    owner.write(
        "Downloads/letter.md",
        "Dear Jonas, the rent goes up in June.",
    );
    owner.write("Pictures/current.jpg", "no text");

    let answer = owner.search("rent");
    // The name that begins with it, then the name that has it, then the text.
    assert_eq!(
        names(&answer)[2..],
        ["current.jpg", "letter.md"],
        "{answer}"
    );
    let mut first = names(&answer)[..2].to_vec();
    first.sort();
    assert_eq!(first, ["Rent contract 2027.pdf", "Rent receipts"]);
    assert_eq!(
        (&answer["found"], &answer["waiting"]),
        (&json!(4), &json!(0))
    );
    let hit = |name: &str| {
        let hits = answer["hits"].as_array().unwrap();
        hits.iter().find(|hit| hit["name"] == name).unwrap().clone()
    };
    let contract = hit("Rent contract 2027.pdf");
    assert_eq!(
        contract["uri"],
        format!("{}/Documents/Rent contract 2027.pdf", owner.root)
    );
    assert_eq!(contract["folder"], "Documents");
    assert_eq!(contract["folder_uri"], format!("{}/Documents", owner.root));
    assert_eq!(contract["mime"], "application/pdf");
    assert_eq!(contract["found_in"], "name");
    assert_eq!(contract["size"], "%PDF not text \0 deposit".len());
    let receipts = hit("Rent receipts");
    assert_eq!(
        (&receipts["kind"], &receipts["items"]),
        (&json!("directory"), &json!(2))
    );
    let letter = hit("letter.md");
    assert_eq!(
        (&letter["found_in"], &letter["opens_in"]),
        (&json!("text"), &json!("documents"))
    );

    // Beginnings of words, several words in any order, name and text together.
    assert_eq!(owner.found("jon"), ["letter.md"]);
    assert_eq!(owner.found("june rent"), ["letter.md"]);
    assert_eq!(owner.found("april 640"), ["April.txt"]);
    assert_eq!(owner.found("contract rent"), ["Rent contract 2027.pdf"]);
    // Only the beginning of a word in a text, and no contents of other files.
    assert!(owner.found("une").is_empty());
    assert!(owner.found("deposit").is_empty());
    assert!(owner.found("").is_empty());
    assert!(owner.found("rent zebra").is_empty());
    let one = owner.done(json!({"op": "search", "query": "rent", "limit": 1}));
    assert_eq!((names(&one).len(), &one["found"]), (1, &json!(4)));
}

#[test]
fn search_follows_every_change() {
    let owner = Owner::with_a_key();
    owner.write("Documents/plan.txt", "first apples");
    assert_eq!(owner.found("apples"), ["plan.txt"]);

    // Written again in the same second, with the same length.
    let before = std::fs::metadata(owner.path("Documents/plan.txt")).unwrap();
    owner.write("Documents/plan.txt", "first grapes");
    let file = std::fs::File::options()
        .write(true)
        .open(owner.path("Documents/plan.txt"))
        .unwrap();
    file.set_modified(before.modified().unwrap()).unwrap();
    drop(file);
    let after = std::fs::metadata(owner.path("Documents/plan.txt")).unwrap();
    assert_eq!(before.len(), after.len());
    assert_eq!(owner.found("grapes"), ["plan.txt"]);
    assert!(owner.found("apples").is_empty());

    owner.done(json!({"op": "rename", "uri": "Documents/plan.txt", "name": "Garden.txt"}));
    assert_eq!(owner.found("garden"), ["Garden.txt"]);
    assert!(owner.found("plan").is_empty());
    owner.done(json!({"op": "mkdir", "parent_uri": "Documents", "name": "Summer"}));
    owner.done(json!({
        "op": "move", "uri": "Documents/Garden.txt", "target_parent_uri": "Documents/Summer"
    }));
    let moved = owner.search("grapes");
    assert_eq!(moved["hits"][0]["folder"], "Summer");

    // What lies in Trash is not found, and what comes back is.
    let gone = owner.done(json!({"op": "trash", "uri": "Documents/Summer"}));
    assert!(owner.found("grapes").is_empty());
    assert!(owner.found("summer").is_empty());
    let trash = gone["object"]["uri"].as_str().unwrap();
    let trash = trash.strip_prefix(&format!("{}/", owner.root)).unwrap();
    owner.done(json!({"op": "restore", "uri": trash}));
    assert_eq!(owner.found("grapes"), ["Garden.txt"]);

    // Without a look the answer comes from the list as it is.
    owner.write("Documents/late.txt", "late");
    let old = owner.done(json!({"op": "search", "query": "late"}));
    assert_eq!((names(&old).len(), &old["known"]), (0, &json!(true)));
    assert_eq!(owner.found("late"), ["late.txt"]);
    // A look that finds nothing new writes nothing.
    owner.set_old("Documents/late.txt", 0);
    owner.set_old("Documents/Summer/Garden.txt", 0);
    owner.search("late");
    let list = std::fs::metadata(owner.list()).unwrap().modified().unwrap();
    owner.search("late");
    let same = std::fs::metadata(owner.list()).unwrap().modified().unwrap();
    assert_eq!(list, same);
}

#[test]
fn the_list_of_search_is_locked_like_the_files() {
    let owner = Owner::with_a_key();
    owner.write("Documents/Hospital.txt", "appointment");
    assert_eq!(owner.found("appointment"), ["Hospital.txt"]);
    let bytes = std::fs::read(owner.list()).unwrap();
    let envelope: Value = serde_json::from_slice(&bytes).unwrap();
    let file = std::fs::read(owner.path("Documents/Hospital.txt")).unwrap();
    let file: Value = serde_json::from_slice(&file).unwrap();
    assert_eq!(envelope["data_key_id"], file["data_key_id"]);
    assert_eq!(envelope["cipher"], file["cipher"]);
    let raw = String::from_utf8_lossy(&bytes).to_lowercase();
    assert!(!raw.contains("hospital") && !raw.contains("appointment"));

    // Looking at a file without a lock leaves it as it is, and tells no words.
    owner.seed("Documents/plain.txt", "unlocked words");
    assert_eq!(owner.found("plain"), ["plain.txt"]);
    assert!(owner.found("unlocked").is_empty());
    let plain = std::fs::read(owner.path("Documents/plain.txt")).unwrap();
    assert_eq!(plain, b"unlocked words");

    // A damaged list is made again from the files.
    std::fs::write(owner.list(), &bytes[..bytes.len() / 2]).unwrap();
    assert_eq!(owner.found("appointment"), ["Hospital.txt"]);
}

#[test]
fn files_without_a_key_leave_no_list_on_the_disk() {
    let owner = Owner::without_a_key();
    owner.write("Documents/Hospital.txt", "appointment");
    let answer = owner.done(json!({"op": "search", "query": "appointment"}));
    assert_eq!(names(&answer), ["Hospital.txt"], "{answer}");
    assert_eq!(answer["known"], true);
    assert!(!owner.list().exists());
}

#[cfg(feature = "passphrase-unlock")]
#[test]
fn a_locked_home_finds_nothing() {
    let home = tempfile::tempdir().unwrap();
    elastos_identity::load_or_create_did(home.path()).unwrap();
    crate::HomeKeyVault::unlock_for_test(home.path()).unwrap();
    let root = crate::auth::store_test_principal_root_protection(home.path(), PERSON);
    let root = root.localhost_root;
    let owner = Owner { home, root };
    owner.write("Documents/Hospital.txt", "appointment");
    assert_eq!(owner.found("hospital"), ["Hospital.txt"]);
    crate::HomeKeyVault::lock(owner.home.path());
    // With a list and without one, with a look and without.
    for has_list in [true, false] {
        for look in [true, false] {
            let answer = owner.ask(json!({"op": "search", "query": "hospital", "look": look}));
            assert_eq!(answer["code"], "home_locked", "{answer}");
            assert!(!answer.to_string().contains("Hospital"), "{answer}");
        }
        if has_list {
            std::fs::remove_file(owner.list()).unwrap();
        }
    }
    assert!(!owner.list().exists());
    // Code in Home's own process has no way around it either.
    let error = crate::library::handle_library_request(
        owner.home.path(),
        serde_json::from_value(
            json!({"op": "search", "principal_id": PERSON, "query": "hospital", "look": true}),
        )
        .unwrap(),
    );
    assert!(error.is_err());
    assert!(!owner.list().exists());
}

#[test]
fn chats_and_the_data_of_apps_are_never_in_the_list() {
    let owner = Owner::with_a_key();
    owner.write("Documents/open.txt", "zebra");
    owner.seed(".AppData/ElastOS/Chat/direct-messages.json", "zebra chat");
    owner.seed(".AppData/LocalHost/notes.txt", "zebra app");
    owner.seed(".appdata/zebra.txt", "zebra");
    owner.seed(".Trash/zebra.txt", "zebra");
    owner.seed("Documents/.zebra/zebra.txt", "zebra");
    // Another person's folder beside this one, and a link to it.
    let other = owner.home.path().join("Users/someone-else");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("zebra.txt"), "zebra").unwrap();
    std::os::unix::fs::symlink(&other, owner.path("Documents/zebra-link")).unwrap();
    std::os::unix::fs::symlink(other.join("zebra.txt"), owner.path("Documents/zebra.txt")).unwrap();

    let answer = owner.search("zebra");
    assert_eq!(names(&answer), ["open.txt"], "{answer}");
    // Documents and the one file, nothing else at all.
    assert_eq!(answer["things"], 2);
}

#[test]
fn what_browser_keeps_beside_the_persons_folders_is_not_shown() {
    let owner = Owner::with_a_key();
    owner.write("Documents/zebra.txt", "zebra");
    // A folder of the person's own with this name, deeper, stays theirs.
    owner.write("Documents/BrowserProfiles/zebra two.txt", "zebra");
    let picked = |place: &str| {
        let page = crate::library::file_picker_entries(owner.home.path(), PERSON, place, 0);
        let rows = page.map(|page| page["entries"].as_array().unwrap().clone());
        rows.map(|rows| {
            let names = rows.iter().map(|row| row["name"].as_str().unwrap());
            names.map(str::to_string).collect::<Vec<_>>()
        })
    };
    let can_pick =
        |place: &str| crate::library::file_picker_target(owner.home.path(), PERSON, place).is_ok();
    // The person's own file, or folder, with this name is theirs. Nothing of it is hidden.
    owner.seed("BrowserProfiles", "zebra");
    assert_eq!(picked("").unwrap(), ["Documents", "BrowserProfiles"]);
    assert!(can_pick("BrowserProfiles"));
    assert_eq!(owner.found("browserprofiles").len(), 2);
    std::fs::remove_file(owner.path("BrowserProfiles")).unwrap();
    owner.seed("BrowserProfiles/zebra three.txt", "zebra");
    assert_eq!(picked("").unwrap(), ["BrowserProfiles", "Documents"]);
    assert!(can_pick("BrowserProfiles/zebra three.txt"));
    assert_eq!(owner.found("zebra").len(), 3);
    std::fs::remove_dir_all(owner.path("BrowserProfiles")).unwrap();

    owner.seed("BrowserProfiles/default/profile.ext4", "zebra");
    owner.seed(
        "BrowserProfiles/default/profile.ext4.lifetime.lock",
        "zebra",
    );
    owner.seed("BrowserProfiles/default/choice.json", "zebra");
    assert_eq!(picked("").unwrap(), ["Documents"]);
    assert_eq!(
        picked("Documents").unwrap(),
        ["BrowserProfiles", "zebra.txt"]
    );
    for place in ["", "/default", "/default/profile.ext4"] {
        assert!(!can_pick(&format!("BrowserProfiles{place}")), "{place}");
    }
    assert!(picked("BrowserProfiles").is_err());
    assert!(can_pick("Documents/BrowserProfiles/zebra two.txt"));

    let listed = |uri: Value| {
        let answer = owner.done(json!({"op": "list", "uri": uri}));
        let objects = answer["objects"].as_array().unwrap().iter();
        objects
            .map(|object| object["name"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(listed(json!("")), ["Documents"]);
    assert_eq!(listed(json!("Documents")), ["BrowserProfiles", "zebra.txt"]);
    let mut found = owner.found("zebra");
    found.sort();
    assert_eq!(found, ["zebra two.txt", "zebra.txt"]);
    assert_eq!(owner.found("profile"), ["BrowserProfiles"]);

    // What the person has in there beside it shows, and Browser's own part still does not.
    owner.write("BrowserProfiles/zebra plan.txt", "zebra");
    assert_eq!(listed(json!("")), ["BrowserProfiles", "Documents"]);
    assert_eq!(listed(json!("BrowserProfiles")), ["zebra plan.txt"]);
    assert_eq!(picked("").unwrap(), ["BrowserProfiles", "Documents"]);
    assert_eq!(picked("BrowserProfiles").unwrap(), ["zebra plan.txt"]);
    assert!(can_pick("BrowserProfiles/zebra plan.txt"));
    for place in ["/default", "/default/profile.ext4"] {
        assert!(!can_pick(&format!("BrowserProfiles{place}")), "{place}");
    }
    let mut found = owner.found("zebra");
    found.sort();
    assert_eq!(found, ["zebra plan.txt", "zebra two.txt", "zebra.txt"]);

    // With the whole folder the sign-ins would go too. What the person put there can go.
    for request in [
        json!({"op": "trash", "uri": "BrowserProfiles"}),
        json!({"op": "rename", "uri": "BrowserProfiles", "name": "Old"}),
        json!({"op": "move", "uri": "BrowserProfiles", "target_parent_uri": "Documents"}),
        json!({"op": "copy", "uri": "BrowserProfiles", "target_parent_uri": "Documents"}),
        json!({"op": "trash", "uri": "BrowserProfiles/default"}),
        json!({"op": "compress_archive", "uri": "BrowserProfiles/default/choice.json"}),
        json!({"op": "download", "uri": "BrowserProfiles/default/profile.ext4"}),
        json!({"op": "trash", "uri": "BrowserProfiles/default/choice.json"}),
        json!({"op": "read", "uri": "BrowserProfiles/default/choice.json"}),
        json!({"op": "read", "uri": "BrowserProfiles//default/choice.json"}),
        json!({"op": "download", "uri": "BrowserProfiles/default//profile.ext4"}),
        json!({"op": "write", "uri": "BrowserProfiles/default/choice.json", "data": "bWluZQ=="}),
    ] {
        let answer = owner.ask(request.clone());
        assert_eq!(answer["status"], "error", "{request} {answer}");
        let said = answer.to_string();
        assert!(
            said.contains("Browser keeps your sign-ins"),
            "{request} {said}"
        );
    }
    let disk = owner.path("BrowserProfiles/default/profile.ext4");
    assert!(disk.is_file());
    // An archive of the folder has what the person put there, and none of Browser's.
    let packed = owner.done(json!({"op": "compress_archive", "uri": "BrowserProfiles"}));
    let archive = packed["object"]["name"].as_str().unwrap();
    let inside = owner.done(json!({"op": "archive_entries", "uri": archive}));
    let inside = inside.to_string();
    assert!(inside.contains("zebra plan.txt"), "{inside}");
    for hidden in ["default/", "profile.ext4", "choice.json"] {
        assert!(!inside.contains(hidden), "{hidden}: {inside}");
    }
    owner.done(json!({"op": "trash", "uri": archive}));
    // A Mac's disk takes every spelling for the same folder.
    if owner.path("browserprofiles/DEFAULT/profile.ext4").is_file() {
        for uri in [
            "browserprofiles",
            "browserprofiles/default",
            "BrowserProfiles/DEFAULT/profile.ext4",
        ] {
            let answer = owner.ask(json!({"op": "trash", "uri": uri}));
            assert_eq!(answer["status"], "error", "{uri} {answer}");
        }
        assert!(!can_pick("browserprofiles/DEFAULT/profile.ext4"));
        assert!(disk.is_file());
    }
    owner.done(json!({"op": "trash", "uri": "BrowserProfiles/zebra plan.txt"}));
    assert_eq!(listed(json!("")), ["Documents"]);
}

#[test]
fn the_link_to_browsers_folder_is_not_shown_and_a_link_of_the_persons_own_is() {
    let owner = Owner::with_a_key();
    owner.write("Documents/open.txt", "zebra");
    let listed = || {
        let answer = owner.done(json!({"op": "list", "uri": ""}));
        let objects = answer["objects"].as_array().unwrap().iter();
        let names = objects.map(|object| object["name"].as_str().unwrap().to_string());
        names.collect::<Vec<_>>()
    };
    // As Home makes it on Linux, before Browser has opened a website: it leads nowhere yet.
    let link = owner.path("BrowserProfiles");
    let place = link.strip_prefix(owner.home.path()).unwrap();
    let to = Path::new("../../browser-profiles").join(place);
    std::os::unix::fs::symlink(to, &link).unwrap();
    assert_eq!(listed(), ["Documents"]);
    let answer = owner.ask(json!({"op": "trash", "uri": "BrowserProfiles"}));
    assert_eq!(answer["status"], "error", "{answer}");
    assert!(link.is_symlink());
    for own in [
        "Documents",
        "Documents/browser-profiles/photos",
        "../../browser-profiles/Users/else/BrowserProfiles",
    ] {
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(own, &link).unwrap();
        assert_eq!(listed().len(), 2, "{own}");
    }
}

#[test]
fn what_a_person_put_among_browsers_own_files_shows_and_browsers_files_do_not() {
    let owner = Owner::with_a_key();
    let kept = crate::library::browsers_files::KEPT;
    assert_eq!(kept.len(), 4);
    for name in kept {
        owner.seed(&format!("BrowserProfiles/default/{name}"), "zebra");
    }
    owner.write("BrowserProfiles/default/plan.txt", "zebra");
    let listed = |uri: &str| {
        let answer = owner.done(json!({"op": "list", "uri": uri}));
        let objects = answer["objects"].as_array().unwrap().iter();
        let names = objects.map(|object| object["name"].as_str().unwrap().to_string());
        names.collect::<Vec<_>>()
    };
    assert_eq!(listed(""), ["BrowserProfiles"]);
    assert_eq!(listed("BrowserProfiles"), ["default"]);
    let place = "BrowserProfiles/default";
    assert_eq!(listed(place), ["plan.txt"]);
    assert_eq!(owner.found("zebra"), ["plan.txt"]);
    // By their names too, only the folder and the person's own.
    assert_eq!(owner.found("profile"), ["BrowserProfiles"]);
    assert_eq!(owner.found("choice"), Vec::<String>::new());
    let both = ["plan.txt", "choice.json"].map(|name| format!("{}/{place}/{name}", owner.root));
    let answer = owner.ask(json!({"op": "compress_archive", "uris": both}));
    assert_eq!(answer["status"], "error", "{answer}");
    let page = crate::library::file_picker_entries(owner.home.path(), PERSON, place, 0).unwrap();
    let rows = page["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{page}");
    assert_eq!(rows[0]["name"], "plan.txt");
    let can_pick = |name: &str| {
        let place = format!("{place}/{name}");
        crate::library::file_picker_target(owner.home.path(), PERSON, &place).is_ok()
    };
    assert!(can_pick("plan.txt") && !kept.iter().any(|name| can_pick(name)));
    let packed = owner.done(json!({"op": "compress_archive", "uri": place}));
    let archive = format!(
        "BrowserProfiles/{}",
        packed["object"]["name"].as_str().unwrap()
    );
    let inside = owner.done(json!({"op": "archive_entries", "uri": archive}));
    let inside = inside.to_string();
    assert!(inside.contains("plan.txt"), "{inside}");
    assert!(!kept.iter().any(|name| inside.contains(name)), "{inside}");
    // The folder stays, with Browser's files in it. The person's own file goes where they want.
    for uri in [place, "BrowserProfiles"] {
        let answer = owner.ask(json!({"op": "trash", "uri": uri}));
        assert_eq!(answer["status"], "error", "{uri} {answer}");
    }
    owner.done(json!({"op": "trash", "uri": archive}));
    owner.done(json!({"op": "trash", "uri": format!("{place}/plan.txt")}));
    assert_eq!(listed(""), Vec::<String>::new());
    assert!(owner.path(&format!("{place}/profile.ext4")).is_file());
}

#[test]
fn a_persons_folder_or_file_with_the_name_of_browsers_part_is_theirs() {
    let owner = Owner::with_a_key();
    owner.write("BrowserProfiles/default/plan.txt", "zebra");
    let listed = |uri: &str| {
        let answer = owner.done(json!({"op": "list", "uri": uri}));
        let objects = answer["objects"].as_array().unwrap().iter();
        let names = objects.map(|object| object["name"].as_str().unwrap().to_string());
        names.collect::<Vec<_>>()
    };
    assert_eq!(listed(""), ["BrowserProfiles"]);
    assert_eq!(listed("BrowserProfiles"), ["default"]);
    assert_eq!(owner.found("zebra"), ["plan.txt"]);
    // Also a folder of theirs with the name of one of Browser's files, when it is there already.
    let more = "BrowserProfiles/default/choice.json/more.txt";
    let made = owner.ask(json!({"op": "write", "uri": more, "data": "bWluZQ=="}));
    assert_eq!(made["status"], "error", "it would keep Browser out: {made}");
    std::fs::create_dir(owner.path("BrowserProfiles/default/choice.json")).unwrap();
    owner.write(more, "zebra");
    assert_eq!(
        listed("BrowserProfiles/default"),
        ["choice.json", "plan.txt"]
    );
    // Alone in there it is theirs as well, and all of it shows.
    owner.done(json!({"op": "trash", "uri": "BrowserProfiles/default/plan.txt"}));
    assert_eq!(listed(""), ["BrowserProfiles"]);
    assert_eq!(listed("BrowserProfiles"), ["default"]);
    let around = owner.path("BrowserProfiles");
    assert!(!crate::library::browsers_files::holds_only_browsers(
        &around
    ));
    owner.done(json!({"op": "trash", "uri": more}));
    owner.done(json!({"op": "trash", "uri": "BrowserProfiles/default/choice.json"}));
    owner.done(json!({"op": "rename", "uri": "BrowserProfiles/default", "name": "Notes"}));
    owner.write("BrowserProfiles/default", "zebra");
    assert_eq!(listed("BrowserProfiles"), ["Notes", "default"]);
}

#[test]
fn metadata_alone_opens_no_list() {
    let owner = Owner::with_a_key();
    owner.write("Documents/Hospital.txt", "appointment");
    owner.search("hospital");
    let request = json!({
        "op": "search", "principal_id": PERSON, "query": "hospital", "look": true,
        "_runtime_object_authority": {
            "schema": "elastos.object-authority/v1", "version": 1, "principal_id": PERSON,
            "root": owner.root, "access": { "mode": "metadata" }
        }
    });
    let answer = crate::library::handle_admitted_object_request(owner.home.path(), request);
    assert_eq!(answer["status"], "error", "{answer}");
    assert!(!answer.to_string().contains("Hospital"));
}

#[test]
fn a_look_stops_after_its_time_and_the_next_goes_on() {
    let owner = Owner::with_a_key();
    for (seconds, name) in [(1, "one"), (2, "two"), (3, "three")] {
        let place = format!("Documents/{name}.txt");
        owner.write(&place, format!("sheep {name}"));
        owner.set_old(&place, seconds);
    }
    let request = json!({
        "op": "search", "principal_id": PERSON, "query": "", "look": true
    });
    let line = crate::library::object_line(owner.home.path(), &request.to_string()).unwrap();
    let mut raw: Value = serde_json::from_str(&line.wire).unwrap();
    let key = raw["_runtime_object_dek"].take();
    raw.as_object_mut().unwrap().remove("_runtime_object_dek");
    let key = key.as_str().unwrap().to_string();
    let mut context = LibraryContext::from_envelope(&raw).unwrap();
    let key = crate::auth::RootDataKey::decode(key.as_bytes()).unwrap();
    context.authority.bind(Some(key)).unwrap();

    let mut bytes = Vec::new();
    let mut texts = Vec::new();
    for _ in 0..3 {
        // No time at all still reads one text, the newest first.
        let next = look(owner.home.path(), &context, &bytes, Duration::ZERO);
        bytes = next.unwrap().unwrap();
        let list = List::open(&bytes).unwrap();
        // Every name is there after the first look.
        assert_eq!(find(&list, "three").len(), 1);
        let hits = find(&list, "sheep");
        texts.push(
            hits.iter()
                .map(|hit| list.things[hit.at].name.to_string())
                .collect::<Vec<_>>(),
        );
    }
    let step = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        texts,
        [
            step(&["three.txt"]),
            step(&["three.txt", "two.txt"]),
            step(&["three.txt", "two.txt", "one.txt"]),
        ]
    );
    assert!(look(owner.home.path(), &context, &bytes, Duration::ZERO)
        .unwrap()
        .is_none());
}

fn thing(name: &str) -> Thing<'static> {
    Thing {
        folder: 0,
        is_folder: false,
        text: Text::Read,
        again: false,
        name: Cow::Owned(name.to_string()),
        size: 7,
        modified: 1_700_000_000,
        words: &[],
    }
}

fn read(texts: &[(usize, &str)]) -> HashMap<usize, BTreeSet<String>> {
    let each = |text: &str| {
        let mut found = BTreeSet::new();
        words(&plain(text), |word| {
            found.insert(word.to_string());
        });
        found
    };
    texts.iter().map(|(at, text)| (*at, each(text))).collect()
}

#[test]
fn a_list_keeps_its_words_when_others_come_and_go() {
    let things = [thing("a"), thing("b"), thing("c")];
    let texts = read(&[(0, "Ärger im Büro"), (1, "burger und büroklammer"), (2, "")]);
    let bytes = sealed(&things, &Words::default(), &texts).unwrap();
    let first = List::open(&bytes).unwrap();
    let hits = |list: &List<'_>, words: &str| -> Vec<String> {
        let mut names: Vec<_> = find(list, words)
            .iter()
            .map(|hit| list.things[hit.at].name.to_string())
            .collect();
        names.sort();
        names
    };
    assert_eq!(hits(&first, "buro"), ["a", "b"]);
    assert_eq!(hits(&first, "BÜRO im"), ["a"]);
    // `b` goes, `d` comes with words before, between and after the others.
    let next = [first.things[0].clone(), first.things[2].clone(), thing("d")];
    let bytes = sealed(&next, &first.words, &read(&[(2, "aal büro zebra")])).unwrap();
    let second = List::open(&bytes).unwrap();
    assert_eq!(hits(&second, "buro"), ["a", "d"]);
    assert_eq!(hits(&second, "arger"), ["a"]);
    assert_eq!(hits(&second, "zeb"), ["d"]);
    assert!(hits(&second, "burger").is_empty());
    assert_eq!(second.words.ends.len(), 5, "the words of `b` are gone");
    // Cut anywhere, it is no list.
    for end in [0, 10, bytes.len() / 2, bytes.len() - 1] {
        assert!(List::open(&bytes[..end]).is_none(), "{end}");
    }
}

#[test]
fn names_match_in_every_spelling() {
    for (written, typed) in [
        ("Müller", "muller"),
        ("Mu\u{308}ller", "Müller"),
        ("STRASSE", "straße"),
        ("Žižkov", "zizkov"),
        ("Tiếng Việt", "tieng viet"),
        ("\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}", "한글"),
        ("か\u{3099}っこう", "がっこう"),
        ("ΟΔΟΣ", "οδος"),
    ] {
        assert_eq!(plain(written), plain(typed), "{written} {typed}");
    }
    assert_eq!(plain("x\u{1161}\u{11a8}"), "x\u{1161}\u{11a8}");
}

#[test]
fn a_script_without_spaces_is_found_by_any_part() {
    let things = [thing("合同.txt"), thing("note"), thing("other")];
    let texts = read(&[(1, "我的租房合同2027在这里"), (2, "同意合作")]);
    let bytes = sealed(&things, &Words::default(), &texts).unwrap();
    let list = List::open(&bytes).unwrap();
    let names = |words: &str| -> Vec<String> {
        let hits = find(&list, words);
        hits.iter()
            .map(|hit| list.things[hit.at].name.to_string())
            .collect()
    };
    assert_eq!(names("合同"), ["合同.txt", "note"]);
    assert_eq!(names("租房合同"), ["note"]);
    assert_eq!(names("2027"), ["note"]);
    assert_eq!(names("租"), ["note"]);
    assert_eq!(names("里"), ["note"]);
}

#[test]
fn only_text_counts_as_text() {
    assert!(is_text("a.TXT") && is_text("b.c.md"));
    assert!(!is_text("txt") && !is_text("a.pdf") && !is_text("a.txt.zip"));
    let wide: Vec<u8> = "\u{feff}Miete"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(
        text_of("a.txt", &wide)
            .unwrap()
            .trim_start_matches('\u{feff}'),
        "Miete"
    );
    assert!(text_of("a.txt", b"PK\0\0").is_none());
    let page = text_of("a.html", b"<p class=\"rent\">Miete</p>").unwrap();
    assert_eq!(page.trim(), "Miete");
}

#[test]
fn twenty_thousand_files_fit_into_one_list() {
    let things: Vec<_> = (0..20_000)
        .map(|number| thing(&format!("Letter to somebody number {number}.txt")))
        .collect();
    // About 300 different words in each, of 60,000 in all.
    let texts = (0..things.len())
        .map(|at| {
            let word = |step: usize| format!("wort{}", (at * 131 + step * step * 7) % 60_000);
            (at, (0..300).map(word).collect())
        })
        .collect();
    let bytes = sealed(&things, &Words::default(), &texts).unwrap();
    assert!(bytes.len() < MOST_BYTES, "{}", bytes.len());
    let list = List::open(&bytes).unwrap();
    assert_eq!(find(&list, "number 19999")[0].at, 19_999);
    assert!(!find(&list, "wort131").is_empty());
}

#[test]
fn the_part_of_a_message_shows_the_words() {
    let asked = Asked::new("Miete Juni");
    assert!(asked.is_in("Die Miete steigt im Juni."));
    assert!(!asked.is_in("Die Miete steigt."));
    let long = format!(
        "{} Die Miete steigt im Juni. {}",
        "vorher ".repeat(40),
        "nachher ".repeat(40)
    );
    let part = asked.part_of(&long);
    assert!(part.starts_with("… ") && part.ends_with('…'), "{part}");
    assert!(part.contains("Die Miete steigt im Juni."), "{part}");
    assert_eq!(asked.part_of("Miete\n im  Juni"), "Miete im Juni");
    assert!(Asked::new("  ").is_empty() && !Asked::new(" ").is_in("text"));
}
