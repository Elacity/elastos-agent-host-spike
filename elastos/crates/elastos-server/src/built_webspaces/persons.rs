//! What Home knows about the person who asks: their public identity, and their
//! own copy of everything they put into a WebSpace.
//!
//! The copies are ordinary files in the person's Documents, under
//! `WebSpaces/<name>/`. They stay when the guest's space is destroyed, when the
//! owner ends the WebSpace, and when WebSpaces that people build are switched
//! off.

use std::path::PathBuf;

use anyhow::{bail, ensure, Context, Result};
use base64::Engine as _;
use serde_json::{json, Value};

/// What a member took out of a WebSpace goes here, and does not come back.
const TAKEN_OUT: &str = "_taken out";
const MOST_COPIES: usize = 1000;
const MOST_COPY_BYTES: usize = 128 * 1024 * 1024;

pub struct OwnCopy {
    /// Place and name, such as `shelf/Poems/a.txt`.
    pub path: String,
    pub at_ms: u64,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
pub struct Copies {
    pub found: Vec<OwnCopy>,
    /// Why there are more, when there are.
    pub left_out: Option<String>,
}

/// These wait for the disk. Home calls them off its async threads.
pub trait Persons: Send + Sync {
    fn identity(&self, person: &str) -> Result<Option<String>>;
    /// The name that this person gave themselves. The other members see it when
    /// no key of an operator names them.
    fn name(&self, _person: &str) -> Option<String> {
        None
    }
    /// Save a copy. A file that is there already with other bytes stays, and
    /// that is an error.
    fn keep(&self, person: &str, space: &str, path: &str, bytes: &[u8]) -> Result<()>;
    /// Save a copy over the one that is there, which goes to what was taken out.
    /// When this fails, the old one is still in its place.
    fn replace(&self, person: &str, space: &str, path: &str, bytes: &[u8]) -> Result<()>;
    /// Move a copy to what was taken out, beside the ones that are there. No
    /// copy is no error.
    fn set_aside(&self, person: &str, space: &str, path: &str) -> Result<()>;
    /// Every copy that was not set aside.
    fn copies(&self, person: &str, space: &str) -> Result<Copies>;
}

/// The people of this Home, with their Profile and their Library.
pub(super) struct HomePersons(pub PathBuf);

impl HomePersons {
    fn root(&self, person: &str) -> Result<String> {
        crate::auth::principal_stored_localhost_root(Some(&self.0), person)
            .map_err(|_| anyhow::anyhow!("this person has no folder here"))
    }

    fn folder(&self, person: &str, space: &str) -> Result<String> {
        Ok(format!(
            "{}/Documents/WebSpaces/{space}",
            self.root(person)?
        ))
    }

    fn library(&self, person: &str, mut request: Value) -> Result<Value> {
        request["principal_id"] = person.into();
        let mut answer = crate::library::handle_object_provider_raw_request(&self.0, &request);
        ensure!(
            answer["status"] == "ok",
            "{}",
            answer["message"]
                .as_str()
                .unwrap_or("Library did not answer")
        );
        Ok(answer["data"].take())
    }

    fn list(&self, person: &str, uri: &str) -> Result<Vec<Value>> {
        let mut found = self.library(person, json!({"op": "list", "uri": uri}))?;
        match found["objects"].take() {
            Value::Array(objects) => Ok(objects),
            _ => bail!("Library gave no list"),
        }
    }

    fn bytes(&self, person: &str, uri: &str) -> Result<Vec<u8>> {
        let read = self.library(person, json!({"op": "read", "uri": uri}))?;
        let data = read["data"].as_str().context("Library gave no file")?;
        Ok(base64::engine::general_purpose::STANDARD.decode(data)?)
    }

    /// Where a copy goes when it is taken out.
    fn aside(&self, person: &str, space: &str, path: &str) -> Result<String> {
        let above = path.rsplit_once('/').map_or("", |(above, _)| above);
        Ok(format!(
            "{}/{TAKEN_OUT}/{above}",
            self.folder(person, space)?
        ))
    }

    /// The address of a copy if it is there, or of the folder of all when `path`
    /// is empty. It is looked for from above, so a folder that nobody made is no
    /// error and one that cannot be read is.
    fn found(&self, person: &str, space: &str, path: &str) -> Result<Option<String>> {
        let mut at = format!("{}/Documents", self.root(person)?);
        let below = path.split('/').filter(|name| !name.is_empty());
        for name in ["WebSpaces", space].into_iter().chain(below) {
            let children = self.list(person, &at)?;
            if !children.iter().any(|child| child["name"] == *name) {
                return Ok(None);
            }
            at = format!("{at}/{name}");
        }
        Ok(Some(at))
    }
}

impl Persons for HomePersons {
    fn identity(&self, person: &str) -> Result<Option<String>> {
        crate::principal_did::of_person(&self.0, person)
    }

    fn name(&self, person: &str) -> Option<String> {
        let root = self.root(person).ok()?;
        let profile =
            crate::collaboration_profile_authority::load_profile_authority(&self.0, person, &root);
        Some(profile.ok()??.document().display_name.clone())
    }

    fn keep(&self, person: &str, space: &str, path: &str, bytes: &[u8]) -> Result<()> {
        let uri = format!("{}/{path}", self.folder(person, space)?);
        // Without a revision Library makes a new file, or finds the same one.
        crate::library::handle_library_upload_bytes(&self.0, person, &uri, None, None, bytes)
            .map(|_| ())
    }

    fn replace(&self, person: &str, space: &str, path: &str, bytes: &[u8]) -> Result<()> {
        let Some(uri) = self.found(person, space, path)? else {
            return self.keep(person, space, path, bytes);
        };
        let there = self.library(person, json!({"op": "stat", "uri": uri}))?;
        let revision = there["object"]["revision"]
            .as_str()
            .context("Library gave no revision")?;
        let aside = self.aside(person, space, path)?;
        let request = json!({
            "op": "copy", "uri": uri, "target_parent_uri": aside, "if_revision": revision,
        });
        self.library(person, request)?;
        let revision = Some(revision);
        crate::library::handle_library_upload_bytes(&self.0, person, &uri, None, revision, bytes)
            .map(|_| ())
    }

    fn set_aside(&self, person: &str, space: &str, path: &str) -> Result<()> {
        let Some(uri) = self.found(person, space, path)? else {
            return Ok(());
        };
        let aside = self.aside(person, space, path)?;
        // As every move of a file in Library, never beside a publish of it.
        let _one = crate::library::PUBLICATIONS.blocking_lock();
        let request = json!({"op": "move", "uri": uri, "target_parent_uri": aside});
        self.library(person, request).map(|_| ())
    }

    fn copies(&self, person: &str, space: &str) -> Result<Copies> {
        let mut copies = Copies::default();
        let Some(folder) = self.found(person, space, "")? else {
            return Ok(copies);
        };
        let mut held = 0;
        let mut open = vec![folder.clone()];
        while let Some(at) = open.pop() {
            for child in self.list(person, &at)? {
                let name = child["name"].as_str().unwrap_or_default();
                if name.is_empty() || (at == folder && name == TAKEN_OUT) {
                    continue;
                }
                let uri = format!("{at}/{name}");
                if child["kind"] == "directory" {
                    open.push(uri);
                    continue;
                }
                let bytes = self.bytes(person, &uri)?;
                held += bytes.len();
                if copies.found.len() == MOST_COPIES || held > MOST_COPY_BYTES {
                    let most = MOST_COPY_BYTES / (1024 * 1024);
                    let why = format!(
                        say!("server.up_to_most_copies_things_and_most_mb_come"),
                        MOST_COPIES = MOST_COPIES,
                        most = most
                    );
                    copies.left_out = Some(why);
                    return Ok(copies);
                }
                copies.found.push(OwnCopy {
                    path: uri[folder.len() + 1..].to_string(),
                    at_ms: child["created_at"].as_u64().unwrap_or(0) * 1000,
                    bytes,
                });
            }
        }
        Ok(copies)
    }
}
