//! How an app names a person after a restart, without learning who they are.
//!
//! The name of a conversation is made of a secret of this person's folder, the
//! app and the other person. So it is another one in every app and for every
//! person of this Home, it stays when the app gets a new version, and nobody
//! finds out from it whom it means. An app that has one was given it here.
//! It is no right: Home looks for the contact again each time.

use super::kept::{confirm_file, read_file, write_file};
use super::*;
use crate::collaboration_contact_store::CollaborationContactStore;
use hmac::{Hmac, Mac};
use sha2::Sha256;

/// The contact is gone, or the secret: a copy of the folder from before it was
/// made does not have it, and nobody can make the old one again.
pub(in super::super) const NOT_KNOWN: &str = "this Home does not know this conversation any more, ask the person again whom they mean (people.choose)";
const FILE: &str = "app-conversations.json";
const SCHEMA: &str = "elastos.app-conversations/v1";

#[derive(Serialize, Deserialize)]
struct Secret {
    schema: String,
    secret: String,
}

/// Read once in a run of Home. It never changes: every app would lose its
/// conversations. With `make` there is one afterwards.
fn kept_secret(person: &CollaborationContactStore, make: bool) -> anyhow::Result<Option<Vec<u8>>> {
    static KNOWN: Mutex<BTreeMap<(PathBuf, String), Vec<u8>>> = Mutex::new(BTreeMap::new());
    let whose = (
        person.data_root().to_path_buf(),
        person.principal_id().to_string(),
    );
    // Held while the file is made, so that nobody makes a second one.
    let mut known = KNOWN.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(secret) = known.get(&whose) {
        return Ok(Some(secret.clone()));
    }
    let secret = match read_file::<Secret>(person, FILE)? {
        Some(kept) if kept.schema == SCHEMA => hex::decode(kept.secret)?,
        Some(_) => anyhow::bail!("this version does not know the names of conversations"),
        None if !make => return Ok(None),
        None => {
            let mut secret = [0u8; 32];
            getrandom::getrandom(&mut secret).map_err(|error| anyhow::anyhow!("{error}"))?;
            let kept = Secret {
                schema: SCHEMA.into(),
                secret: hex::encode(secret),
            };
            write_file(person, FILE, &kept)?;
            secret.to_vec()
        }
    };
    anyhow::ensure!(secret.len() == 32, "the names of conversations are damaged");
    // An app keeps the name from here on, so it has to be there tomorrow.
    confirm_file(person, FILE)?;
    known.insert(whose, secret.clone());
    Ok(Some(secret))
}

fn secret(person: &CollaborationContactStore) -> anyhow::Result<Vec<u8>> {
    let secret = kept_secret(person, true)?;
    secret.context("the names of conversations are not there")
}

/// An error says that the names which the apps have cannot be read now.
pub(super) fn can_be_read(person: &CollaborationContactStore) -> anyhow::Result<()> {
    kept_secret(person, false).map(drop)
}

/// The app behind a launch, by what stays when it gets a new version. An app
/// that waits is looked up again and again, and what a content ID holds never
/// changes, so it is read once. An error says that nobody can tell now: under
/// another key the app would know nobody, and nobody its messages.
pub(in super::super) fn app_key(
    person: &CollaborationContactStore,
    app: &str,
) -> anyhow::Result<String> {
    static KNOWN: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
    let known = || KNOWN.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(key) = known().get(app) {
        return Ok(key.clone());
    }
    let installed = crate::app_install::list_installed_apps(person.data_root())?;
    let found = installed.into_iter().find(|installed| {
        installed.active_cid == app || installed.previous_cid.as_deref() == Some(app)
    });
    Ok(match found {
        Some(found) => {
            let key = format!("{} {}", found.publisher_did, found.app_name);
            known().insert(app.to_string(), key.clone());
            key
        }
        // One of Home's own apps, by its name.
        None => app.to_string(),
    })
}

fn name_of(secret: &[u8], app: &str, person: &str) -> String {
    let mut name = Hmac::<Sha256>::new_from_slice(secret).expect("a key of any length");
    for part in [app, person] {
        name.update(&(part.len() as u64).to_be_bytes());
        name.update(part.as_bytes());
    }
    hex::encode(&name.finalize().into_bytes()[..16])
}

/// Somebody, as one app knows them.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(in super::super) struct Somebody {
    pub(in super::super) conversation: String,
    /// What People calls them here.
    pub(in super::super) name: String,
}

/// How `app` knows this person, also one who wrote and is no contact any more.
pub(in super::super) fn somebody(
    here: &CollaborationContactStore,
    app: &str,
    person: &str,
) -> anyhow::Result<Somebody> {
    let name = here
        .read_only_snapshot()?
        .display_name_for(person, now_ts())?;
    Ok(Somebody {
        conversation: name_of(&secret(here)?, app, person),
        name: name.unwrap_or_else(|| "Somebody".into()),
    })
}

/// The contact that `app` means by the name of a conversation.
pub(in super::super) fn meant_by(
    here: &CollaborationContactStore,
    app: &str,
    conversation: &str,
) -> anyhow::Result<Option<(String, Somebody)>> {
    let secret = secret(here)?;
    let contacts = here.snapshot()?;
    let found = contacts.contacts().iter().find(|contact| {
        let name = name_of(&secret, app, contact.remote_profile_did());
        name == conversation
    });
    Ok(found.map(|contact| {
        let somebody = Somebody {
            conversation: conversation.to_string(),
            name: contact.remote_display_name().to_string(),
        };
        (contact.remote_profile_did().to_string(), somebody)
    }))
}

#[cfg(test)]
mod tests {
    use super::name_of;

    #[test]
    fn a_conversation_has_another_name_in_every_app_and_says_nobodys() {
        let secret = [7; 32];
        let ann = "did:key:z6MkAnn";
        let here = name_of(&secret, "maker chat", ann);
        assert_eq!(here, name_of(&secret, "maker chat", ann));
        assert_ne!(here, name_of(&secret, "maker mail", ann));
        assert_ne!(here, name_of(&secret, "maker chat", "did:key:z6MkBob"));
        assert_ne!(here, name_of(&[8; 32], "maker chat", ann));
        // The two parts cannot be cut in another place.
        assert_ne!(
            name_of(&secret, "maker cha", "tdid"),
            name_of(&secret, "maker chat", "did")
        );
        assert!(here.len() == 32 && !here.contains("z6Mk"));
    }
}
