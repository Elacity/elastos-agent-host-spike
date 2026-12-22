//! Each publisher's app has its own folder for a person's saved data.
//!
//! In its manifest and its calls an installed app writes `.AppData/<its name>`.
//! Home leads that to the folder of this publisher and this exact name. Any
//! other place under `.AppData` belongs to somebody else and is refused. All
//! calls of an app come through one hostcall, and that is where this runs.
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
        if parts.next() != Some(self.name.as_str()) {
            return Err(NOT_ITS_FOLDER);
        }
        let folder = &self.folder;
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
        let mut changed = false;
        for place in ["/request/resource", "/request/uri", "/request/body/path"] {
            if let Some(Value::String(address)) = envelope.pointer_mut(place) {
                let own = self.own_address(address)?;
                changed |= own != *address;
                *address = own;
            }
        }
        Ok(match changed {
            true => envelope.to_string(),
            false => line.into(),
        })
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

/// `localhost://Users/<person>` and what follows `.AppData/` in an address, or
/// `None` when the address does not lead under a person's `.AppData`. A disk
/// may ignore capital letters, empty parts and dots, so those are found too.
fn under_app_data(address: &str) -> Option<(String, Option<String>)> {
    let rooted = rooted_localhost_uri(address)?;
    let parts: Vec<_> = rooted
        .strip_prefix("localhost://")?
        .split('/')
        .filter(|part| !matches!(part.trim(), "" | "."))
        .collect();
    let [area, person, data, inside @ ..] = parts.as_slice() else {
        return None;
    };
    if !matches!(*area, "Users" | "UsersAI") || !folds_to_segment(data.trim(), ".appdata") {
        return None;
    }
    let inside = (*data == ".AppData" && !inside.is_empty() && !inside.contains(&".."))
        .then(|| inside.join("/"));
    Some((format!("localhost://{area}/{person}"), inside))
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

        let own = notes
            .own_address("localhost://Users/self/.AppData/notes/a/b.txt")
            .unwrap();
        let folder = format!("localhost://Users/self/.AppData/{}", notes.folder);
        assert_eq!(own, format!("{folder}/a/b.txt"));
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
            &format!("/{}/a.txt", notes.folder),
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
}
