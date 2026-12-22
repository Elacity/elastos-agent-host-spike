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

use crate::provider_resource::folds_to_segment;

pub(crate) const NOT_ITS_FOLDER: &str = "This folder belongs to another app";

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
        let looks = request["operation"].as_str().is_none_or(|operation| {
            matches!(
                operation,
                "list" | "stat" | "exists" | "roots" | "status" | "events"
            )
        });
        let before = request.clone();
        self.own_values("", request, looks)?;
        Ok(match *request != before {
            true => envelope.to_string(),
            false => line.into(),
        })
    }

    /// Every text at any depth. Only what an app saves is its own business.
    fn own_values(&self, key: &str, value: &mut Value, looks: bool) -> Result<(), &'static str> {
        match value {
            Value::String(_) if SAVED_BYTES.contains(&key) => {}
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

/// The fields that hold the bytes of a file, in `localhost` and in Library.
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

/// Whether an address leads into the folder of an app from a signed bundle,
/// whoever asks and however it is spelled.
pub(crate) fn in_an_apps_folder(address: &str) -> bool {
    let Some(parts) = person_parts(address) else {
        return false;
    };
    let [_, _, data, folder, ..] = parts.as_slice() else {
        return false;
    };
    folds_to_segment(data.trim(), ".appdata")
        && folder.trim().rsplit_once('.').is_some_and(|(name, key)| {
            !name.is_empty() && key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

#[cfg(test)]
mod tests {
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
        for folder in [&notes.folder, &capital.folder.to_uppercase()] {
            for data in [".AppData", ".appdata"] {
                let place = format!("Users/0123456789abcdef/{data}/{folder}/note.txt");
                assert!(in_an_apps_folder(&place), "{place}");
            }
        }
        for place in [
            "ElastOS/Profile/x.json",
            "notes/note.txt",
            "notes.0123/x",
            "",
        ] {
            let place = format!("localhost://Users/self/.AppData/{place}");
            assert!(!in_an_apps_folder(&place), "{place}");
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
            "resource":own,"operation":"read","body":{"path":own,"content":own}}});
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

    /// Every field of every Library request, read from its definition, and
    /// every input of a file operation. A new field is walked here by itself.
    /// If it holds file bytes under a new name, this test fails until somebody
    /// has decided that.
    #[test]
    fn no_field_of_a_call_carries_the_address_of_another_app() {
        let notes = AppData::new("did:key:zA", "notes");
        let theirs = AppData::new("did:key:zB", "notes").folder;
        let source = include_str!("library.rs").replace("\r\n", "\n");
        let start = source.find("enum ObjectProviderRequest {").unwrap();
        let request = &source[start..start + source[start..].find("\n}\n").unwrap()];
        let mut fields: Vec<String> = request
            .lines()
            .filter_map(|line| line.trim().strip_suffix(',')?.split_once(": "))
            .filter(|(name, _)| !name.contains(' ') && !name.starts_with("//"))
            .map(|(name, _)| name.to_owned())
            .collect();
        for known in [
            "uri",
            "uris",
            "parent_uri",
            "target_parent_uri",
            "target_uri",
            "destination_uri",
        ] {
            assert!(fields.iter().any(|field| field == known), "{known}");
        }
        fields.extend(crate::provider_resource::localhost_operation_inputs().map(str::to_owned));
        fields.push("a_field_that_comes_later".into());
        fields.sort();
        fields.dedup();
        for field in fields {
            for address in [
                format!("localhost://Users/self/.AppData/{theirs}/note.txt"),
                format!(" localhost://Users/0123456789abcdef//.APPDATA/./{theirs}"),
                "Users/self/.AppData/tasks/note.txt".into(),
                "localhost://Users/self/.AppData".into(),
            ] {
                for value in [
                    serde_json::json!(address),
                    serde_json::json!([address]),
                    serde_json::json!({"inside": {field.clone(): [address]}}),
                ] {
                    let call = serde_json::json!({"id": 1, "request": {"type": "resource_invoke",
                        "uri": "elastos://object/read", "operation": "read",
                        "body": {field.clone(): value}}});
                    let answer = notes.own_request(&call.to_string());
                    match SAVED_BYTES.contains(&field.as_str()) {
                        true => assert_eq!(answer.unwrap(), call.to_string(), "{call}"),
                        false => assert_eq!(answer, Err(NOT_ITS_FOLDER), "{call}"),
                    }
                }
            }
        }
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
