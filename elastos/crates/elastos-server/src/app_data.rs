//! Each publisher's app has its own folder for a person's saved data.
//!
//! In its manifest and its calls an installed app writes `.AppData/<its name>`.
//! Home leads that to the folder of this publisher and this exact name. Any
//! other place under `.AppData` belongs to somebody else and is refused.
//!
//! All calls of an app come through one hostcall, the only place that knows
//! which app asks. The rule runs there, over every text in the call, so a new
//! operation or a new field is covered without knowing this module. Library
//! resolves its addresses in a place of its own, for everybody, and refuses the
//! apps' folders there as well.
//!
//! Apps of the release are not started from a signed bundle. They keep the
//! folder and the name they have.

use elastos_common::localhost::rooted_localhost_uri;
use elastos_common::AuthorityBound;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::provider_resource::{folded, folds_to_segment};

pub(crate) const NOT_ITS_FOLDER: &str = say!("server.this_folder_belongs_to_another_app");

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AppData {
    pub(crate) publisher_did: String,
    pub(crate) name: String,
    folder: String,
}

impl AppData {
    /// The folder name is the same on a disk that ignores capital letters,
    /// where "Notes" and "notes" still get two folders.
    pub(crate) fn new(publisher_did: &str, name: &str) -> Self {
        let mut digest = Sha256::new();
        for part in ["elastos.app-data/v1", publisher_did, name] {
            digest.update((part.len() as u64).to_be_bytes());
            digest.update(part);
        }
        let key = hex::encode(digest.finalize());
        Self {
            publisher_did: publisher_did.into(),
            name: name.into(),
            folder: format!("{}.{}", name.to_ascii_lowercase(), &key[..32]),
        }
    }

    /// The name of the folder under `.AppData`.
    #[cfg(unix)]
    pub(crate) fn folder(&self) -> &str {
        &self.folder
    }

    /// The address as the app wrote it, led to its own folder. An address that
    /// is not under `.AppData` stays as it is.
    pub(crate) fn own_address(&self, address: &str) -> Result<String, &'static str> {
        let Some((root, rest)) = under_app_data(address) else {
            return Ok(address.into());
        };
        let rest = rest.ok_or(NOT_ITS_FOLDER)?;
        let mut parts = rest.splitn(2, '/');
        let folder = &self.folder;
        // Home's answers name the folder itself, and an app may use them again.
        if !matches!(parts.next(), Some(first) if first == self.name || first == folder) {
            return Err(NOT_ITS_FOLDER);
        }
        Ok(match parts.next() {
            Some(inside) => format!("{root}/.AppData/{folder}/{inside}"),
            None => format!("{root}/.AppData/{folder}"),
        })
    }

    /// What the manifest allows, led to the app's own folder. A limit that names
    /// the folder of another app allows nothing.
    pub(crate) fn own_limits(&self, limits: Vec<AuthorityBound>) -> Vec<AuthorityBound> {
        let own = limits.into_iter().filter_map(|mut limit| {
            limit.resource = self.own_address(&limit.resource).ok()?;
            Some(limit)
        });
        own.collect()
    }

    /// One request of the app, with every address in it led to its own folder.
    pub(crate) fn own_request(&self, line: &str) -> Result<String, &'static str> {
        // What cannot be read here is refused by the bridge in its own words.
        let Ok(mut envelope) = serde_json::from_str::<Value>(line.trim()) else {
            return Ok(line.into());
        };
        let request = &mut envelope["request"];
        // What an app saves is its own business, also a text that looks like an
        // address. It is put back after the walk.
        let mut saved = Vec::new();
        if request["operation"] == "write" {
            if let Some(Value::Object(body)) = request.get_mut("body") {
                for field in SAVED_BYTES {
                    if let Some(Value::String(bytes)) = body.get_mut(field) {
                        saved.push((field, std::mem::take(bytes)));
                    }
                }
            }
        }
        let looks = request["operation"].as_str().is_none_or(|operation| {
            matches!(
                operation,
                "list" | "stat" | "exists" | "roots" | "status" | "events"
            )
        });
        let before = request.clone();
        self.own_values("", request, looks)?;
        if *request == before {
            return Ok(line.into());
        }
        for (field, bytes) in saved {
            request["body"][field] = Value::String(bytes);
        }
        Ok(envelope.to_string())
    }

    /// Every text at any depth.
    fn own_values(&self, key: &str, value: &mut Value, looks: bool) -> Result<(), &'static str> {
        match value {
            Value::String(text) => {
                // The person's whole folder holds the folders of all apps. An
                // app may look at it, and put a file or folder into it. It may
                // not unpack an archive there, which can name any place inside.
                if !looks && WHOLE_THINGS.contains(&key) && is_whole_root(text) {
                    return Err(NOT_ITS_FOLDER);
                }
                *text = self.own_address(text)?;
            }
            Value::Array(items) => {
                for item in items {
                    self.own_values(key, item, looks)?;
                }
            }
            Value::Object(fields) => {
                for (key, field) in fields {
                    self.own_values(key, field, looks)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Whether the address is this app's own folder, or a place in it.
    pub(crate) fn holds(&self, address: &str) -> bool {
        let inside = under_app_data(address).and_then(|(_, inside)| inside);
        inside.is_some_and(|inside| {
            let rest = inside.strip_prefix(self.folder.as_str());
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
    }

    /// The place in the words of a card in Inbox, empty for a place that is not the
    /// app's. Home leads what an app asks for to the folder of its publisher. So a
    /// request for a folder with only its name is Home's own question, about the
    /// files that 2.0.2 kept there.
    pub(crate) fn place_of(&self, resource: &str) -> String {
        if let Some((_, Some(inside))) = under_app_data(resource) {
            if inside == format!("{}/*", self.name) {
                return crate::old_app_files::PLACE.into();
            }
        }
        self.own_place(resource).unwrap_or_default()
    }

    /// The place inside this app's own folder, in words a person can read. The
    /// app chose the rest of the path, so it stands in quotes.
    pub(crate) fn own_place(&self, address: &str) -> Option<String> {
        let rest = under_app_data(address)?.1?;
        let inside = rest.strip_prefix(self.folder.as_str())?;
        Some(match inside.strip_prefix('/') {
            None | Some("" | "*") => "its own folder".into(),
            Some(inside) => format!("{inside:?} in its own folder"),
        })
    }
}

/// The answer to a request that names the folder of another app.
pub(crate) fn refusal(line: &str, message: &str) -> String {
    let sent = serde_json::from_str::<Value>(line.trim()).unwrap_or_default();
    let error = serde_json::json!({"type": "error", "code": "not_its_folder", "message": message});
    serde_json::json!({"id": sent["id"].as_u64().unwrap_or(0), "response": error}).to_string()
}

/// The fields that name what a call acts on as a whole.
const WHOLE_THINGS: [&str; 4] = ["uri", "uris", "path", "destination_uri"];

/// The bytes of a file in a `write`, in `localhost` and in Library.
const SAVED_BYTES: [&str; 2] = ["content", "data"];

/// The parts of an address in a person's folder. Library ignores spaces around
/// an address, and a disk may ignore capital letters, empty parts and dots, so
/// those are found too.
fn person_parts(address: &str) -> Option<Vec<String>> {
    let rooted = rooted_localhost_uri(address.trim())?;
    let parts: Vec<_> = rooted
        .strip_prefix("localhost://")?
        .split('/')
        .filter(|part| !matches!(part.trim(), "" | "."))
        .map(str::to_owned)
        .collect();
    (parts.len() > 1 && matches!(parts[0].as_str(), "Users" | "UsersAI")).then_some(parts)
}

fn is_whole_root(address: &str) -> bool {
    person_parts(address).is_some_and(|parts| parts.len() == 2)
}

/// `localhost://Users/<person>` and what follows `.AppData/` in an address, or
/// `None` when the address does not lead under a person's `.AppData`.
fn under_app_data(address: &str) -> Option<(String, Option<String>)> {
    let parts = person_parts(address)?;
    let [area, person, data, inside @ ..] = parts.as_slice() else {
        return None;
    };
    if !folds_to_segment(data.trim(), ".appdata") {
        return None;
    }
    let plain = data == ".AppData" && !inside.is_empty() && !inside.iter().any(|it| it == "..");
    let inside = plain.then(|| inside.join("/"));
    Some((format!("localhost://{area}/{person}"), inside))
}

/// Whether an address is a folder that some app keeps, or a place inside it.
pub(crate) fn is_kept_by_an_app(address: &str) -> bool {
    under_app_data(address).is_some_and(|(_, inside)| inside.is_some())
}

/// Whether an address leads into the folder of an app from a signed bundle,
/// whoever asks and however it is spelled. `path` is where it leads. Only a
/// name that `AppData::new` can make counts, and an owner's own file with such
/// a name stays the owner's.
pub(crate) fn in_an_apps_folder(address: &str, path: &std::path::Path) -> bool {
    let Some(parts) = person_parts(address) else {
        return false;
    };
    let [_, _, data, folder, inside @ ..] = parts.as_slice() else {
        return false;
    };
    // The disk may take several spellings for one name.
    let folder = folded(folder.trim());
    let made_here = folder.rsplit_once('.').is_some_and(|(name, key)| {
        crate::bundle_admission::plain_app_name(name)
            && key.len() == 32
            && key.bytes().all(|b| b.is_ascii_hexdigit())
    });
    let a_file = || path.symlink_metadata().is_ok_and(|it| it.is_file());
    folds_to_segment(data.trim(), ".appdata") && made_here && !(inside.is_empty() && a_file())
}

/// An ask for another app's folder would be refused at every call. Say so before
/// the app is installed.
pub(crate) fn check_asks(
    publisher_did: &str,
    manifest: &elastos_common::CapsuleManifest,
) -> Result<(), crate::bundle_admission::BundleRefusal> {
    let app = AppData::new(publisher_did, &manifest.name);
    let mut asked = manifest.asks.iter().map(|ask| &ask.resource);
    match asked.find(|resource| app.own_address(resource).is_err()) {
        Some(other) => {
            Err(crate::bundle_admission::BundleRefusal::AsksForAnotherAppsData(other.clone()))
        }
        None => Ok(()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn each_publishers_app_has_its_own_folder() {
        let notes = AppData::new("did:key:zA", "notes");
        let same = |other: &AppData| other.folder == notes.folder;
        assert!(same(&AppData::new("did:key:zA", "notes")));
        let capital = AppData::new("did:key:zA", "Notes");
        for other in [&AppData::new("did:key:zB", "notes"), &capital] {
            assert!(!same(other));
            assert!(!notes.folder.eq_ignore_ascii_case(&other.folder));
        }
        assert_eq!(capital.folder, capital.folder.to_lowercase());
        let nowhere = std::path::Path::new("/no/such/place");
        let holds = |place: &str| in_an_apps_folder(place, nowhere);
        for folder in [&notes.folder, &capital.folder.to_uppercase()] {
            for data in [".AppData", ".appdata"] {
                let place = format!("Users/0123456789abcdef/{data}/{folder}/note.txt");
                assert!(holds(&place), "{place}");
            }
        }
        // The Kelvin sign and the long s are K and S to some disks.
        let task = AppData::new("did:key:zA", "tasks").folder;
        let odd = task
            .replacen('k', "\u{212a}", 1)
            .replacen('s', "\u{17f}", 1);
        assert!(holds(&format!("Users/self/.AppData/{odd}/a")), "{odd}");
        // So are both sharp letters "ss". Where this disk finds the folder by such
        // a name, the rule has to know it.
        let chess = AppData::new("did:key:zA", "chess").folder;
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join(&chess)).unwrap();
        for sharp in ["\u{df}", "\u{1e9e}", "\u{17f}\u{17f}", "S\u{17f}", "SS"] {
            let odd = chess.replacen("ss", sharp, 1);
            let known = holds(&format!("Users/self/.AppData/{odd}/a"));
            assert!(
                known,
                "{odd}, on this disk: {}",
                home.path().join(&odd).exists()
            );
        }
        let key = "0123456789abcdef0123456789abcdef";
        for place in [
            "ElastOS/Profile/x.json",
            "notes/note.txt",
            "notes.0123/x",
            "",
            &format!("My backup.{key}"),
            &format!("My backup.{key}/x"),
            &format!(".{key}/x"),
            &format!("notes.{key}0/x"),
        ] {
            let place = format!("localhost://Users/self/.AppData/{place}");
            assert!(!holds(&place), "{place}");
        }

        let own = notes
            .own_address("localhost://Users/self/.AppData/notes/a/b.txt")
            .unwrap();
        let folder = format!("localhost://Users/self/.AppData/{}", notes.folder);
        assert_eq!(own, format!("{folder}/a/b.txt"));
        assert_eq!(notes.own_address(&own).unwrap(), own, "Home's own answer");
        assert_eq!(
            notes.own_place(&own).unwrap(),
            "\"a/b.txt\" in its own folder"
        );
        for whole in ["notes", "notes/", "notes/*"] {
            let own = notes
                .own_address(&format!("localhost://Users/self/.AppData/{whole}"))
                .unwrap();
            assert!(own.starts_with(&folder), "{own}");
            assert_eq!(notes.own_place(&own).unwrap(), "its own folder");
        }
        for untouched in [
            "localhost://Users/self/Documents/note.md",
            "localhost://Users/self/*",
            "localhost://Local/SharedByLocalUsersAndBots/Home/note.txt",
            "elastos://notes/read",
            "",
        ] {
            assert_eq!(notes.own_address(untouched).unwrap(), untouched);
        }
    }

    #[test]
    fn no_spelling_reaches_the_folder_of_another_app() {
        let notes = AppData::new("did:key:zA", "notes");
        let other = AppData::new("did:key:zB", "notes").folder;
        for inside in [
            "",
            "/",
            "/*",
            "/ElastOS/Profile",
            "/Notes/a.txt",
            "/notes2/a.txt",
            "/notes/../tasks/a.txt",
            "/./tasks/a.txt",
            "//tasks/a.txt",
            &format!("/{other}/a.txt"),
        ] {
            for data in [
                ".AppData",
                ".appdata",
                ".APPDATA",
                "./.AppData",
                "/.AppData",
            ] {
                for person in ["self", "0123456789abcdef"] {
                    let address = format!("localhost://Users/{person}/{data}{inside}");
                    let refused = notes.own_address(&address);
                    assert_eq!(refused, Err(NOT_ITS_FOLDER), "{address}");
                }
            }
        }
        // Capital letters in `.AppData` are not a second name for its folder.
        let address = "localhost://Users/self/.appdata/notes/a.txt";
        assert_eq!(notes.own_address(address), Err(NOT_ITS_FOLDER));
    }

    #[test]
    fn every_address_in_a_request_is_led_to_its_own_folder() {
        let notes = AppData::new("did:key:zA", "notes");
        let own = "localhost://Users/self/.AppData/notes/a.txt";
        let line = serde_json::json!({"id":7,"request":{"type":"resource_invoke","uri":own,
            "resource":own,"operation":"write","body":{"path":own,"content":own}}});
        let sent: Value =
            serde_json::from_str(&notes.own_request(&line.to_string()).unwrap()).unwrap();
        let led = notes.own_address(own).unwrap();
        for place in ["/request/resource", "/request/uri", "/request/body/path"] {
            assert_eq!(sent.pointer(place).unwrap(), &led, "{place}");
        }
        assert_eq!(
            sent["request"]["body"]["content"], own,
            "the content is the app's own"
        );
        for place in ["/request/resource", "/request/uri", "/request/body/path"] {
            let mut foreign = line.clone();
            *foreign.pointer_mut(place).unwrap() = "localhost://Users/self/.AppData/tasks/a".into();
            assert_eq!(
                notes.own_request(&foreign.to_string()),
                Err(NOT_ITS_FOLDER),
                "{place}"
            );
        }
        assert_eq!(notes.own_request("not json").unwrap(), "not json");
    }

    /// The walk over one call of an app. Each text in `body` that is `ADDRESS`
    /// is tried by itself, in several spellings, and has to be refused. The
    /// fields in `saved` hold the bytes of a file and stay as they are.
    pub(crate) fn no_field_leads_to_another_app(uri: &str, op: &str, body: &Value, saved: &[&str]) {
        fn leaves(value: &Value, at: &str, found: &mut Vec<String>) {
            match value {
                Value::String(text) if text == ADDRESS => found.push(at.into()),
                Value::Array(items) => {
                    for (index, item) in items.iter().enumerate() {
                        leaves(item, &format!("{at}/{index}"), found);
                    }
                }
                Value::Object(fields) => {
                    for (key, field) in fields {
                        leaves(field, &format!("{at}/{key}"), found);
                    }
                }
                _ => {}
            }
        }
        let notes = AppData::new("did:key:zA", "notes");
        let theirs = AppData::new("did:key:zB", "notes").folder;
        let mut found = Vec::new();
        leaves(body, "", &mut found);
        for field in saved {
            assert!(found.iter().any(|at| at == field), "{op} has no {field}");
        }
        for at in &found {
            for address in [
                ADDRESS.to_owned(),
                format!("localhost://Users/self/.AppData/{theirs}/note.txt"),
                format!(" localhost://Users/0123456789abcdef//.APPDATA/./{theirs}"),
                "Users/self/.AppData/tasks/note.txt".into(),
                "localhost://Users/self/.AppData".into(),
            ] {
                let mut one = body.clone();
                for other in &found {
                    *one.pointer_mut(other).unwrap() = "x".into();
                }
                *one.pointer_mut(at).unwrap() = address.into();
                let call = serde_json::json!({"id": 1, "request": {"type": "resource_invoke",
                    "uri": uri, "operation": op, "body": one}})
                .to_string();
                let expected = match saved.contains(&at.as_str()) {
                    true => Ok(call.clone()),
                    false => Err(NOT_ITS_FOLDER),
                };
                assert_eq!(notes.own_request(&call), expected, "{op} {at}");
            }
        }
    }

    pub(crate) const ADDRESS: &str = "localhost://Users/self/.AppData/tasks/note.txt";

    /// File operations. Library's requests are walked in `library.rs`, where
    /// they are defined.
    #[test]
    fn no_file_operation_carries_the_address_of_another_app() {
        for (op, inputs) in crate::provider_resource::localhost_operation_inputs() {
            let body: serde_json::Map<_, _> = inputs
                .iter()
                .map(|it| ((*it).to_owned(), ADDRESS.into()))
                .collect();
            let saved: &[&str] = match op {
                "write" => &["/content"],
                _ => &[],
            };
            no_field_leads_to_another_app("localhost://Users/self/x", op, &body.into(), saved);
        }
        // Only the bytes themselves are left out, and only in a write.
        let deep = serde_json::json!({"inside": {"content": ADDRESS, "data": [ADDRESS]}});
        no_field_leads_to_another_app("elastos://object/write", "write", &deep, &[]);
        let later = serde_json::json!({"content": ADDRESS, "data": ADDRESS});
        no_field_leads_to_another_app("elastos://x/later", "later", &later, &[]);
    }

    #[test]
    fn an_app_may_look_at_the_whole_folder_but_not_take_it() {
        let notes = AppData::new("did:key:zA", "notes");
        for root in [
            "localhost://Users/self",
            " localhost://Users/self//./ ",
            "Users/self",
        ] {
            let call = |operation: &str, field: &str| {
                let call = serde_json::json!({"id": 1, "request": {"type": "resource_invoke",
                    "uri": "elastos://object/x", "operation": operation, "body": {field: root}}});
                notes.own_request(&call.to_string())
            };
            for operation in ["list", "stat", "roots"] {
                assert!(call(operation, "uri").is_ok(), "{operation} {root}");
            }
            for operation in [
                "copy", "move", "trash", "publish", "delete", "read", "later",
            ] {
                assert_eq!(
                    call(operation, "uri"),
                    Err(NOT_ITS_FOLDER),
                    "{operation} {root}"
                );
            }
            assert!(
                call("copy", "target_parent_uri").is_ok(),
                "copy into {root}"
            );
            let unpack = call("archive_extract_entries", "destination_uri");
            assert_eq!(unpack, Err(NOT_ITS_FOLDER), "unpack into {root}");
        }
    }
}
