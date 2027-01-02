//! What an app receives is written into the app's own folder.
//!
//! With the switch on, a message is on disk before the app that takes it sees
//! it: in `.AppData/<app>/Received`, a file for each message, sealed at rest
//! like every file of that person. The app reads it with the right to its own
//! folder and no other app can. Nothing of it stays with the connection.
//!
//! An app of Home's own release has no folder of this kind. Its messages reach
//! it as before.

use elastos_common::localhost::rooted_localhost_fs_path;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::app_data::AppData;
use crate::collaboration_contact_store::CollaborationContactStore;

const SCHEMA: &str = "elastos.received/v1";
const FOLDER: &str = "Received";
/// For one app and person. An app that never tidies up still gets its
/// messages; only their files stop.
const MOST: usize = 4096;

/// Keeps a message that `app` is about to take. A message that cannot be kept
/// still reaches the app: nothing here may cost the owner a message.
pub(crate) fn keep(store: &CollaborationContactStore, app: &str, event: &Value, now: u64) {
    if event["kind"] != "received" || !super::is_on(store.data_root()) {
        return;
    }
    if let Err(error) = write(store, app, event, now) {
        tracing::warn!(%error, "a received message could not be written into the app's folder");
    }
}

/// The place of a message in its app's own folder, or nothing for an app that
/// is not installed here. It names neither the sender nor the message.
pub(crate) fn place(
    store: &CollaborationContactStore,
    app: &str,
    event: &Value,
) -> anyhow::Result<Option<String>> {
    let installed = crate::app_install::list_installed_apps(store.data_root())?;
    // A version that was replaced a moment ago may still run. Its folder is
    // the same one.
    let Some(installed) = installed
        .into_iter()
        .find(|known| known.active_cid == app || known.previous_cid.as_deref() == Some(app))
    else {
        return Ok(None);
    };
    let own = AppData::new(&installed.publisher_did, &installed.app_name);
    let mut name = Sha256::new();
    for part in ["from", "message_id"] {
        let part = event[part].as_str().unwrap_or_default();
        name.update((part.len() as u64).to_be_bytes());
        name.update(part);
    }
    let file = format!(
        "{}/.AppData/{}/{FOLDER}/{}.json",
        store.localhost_root(),
        installed.app_name,
        hex::encode(&name.finalize()[..16])
    );
    own.own_address(&file)
        .map(Some)
        .map_err(|why| anyhow::anyhow!(why))
}

fn write(
    store: &CollaborationContactStore,
    app: &str,
    event: &Value,
    now: u64,
) -> anyhow::Result<()> {
    let Some(uri) = place(store, app, event)? else {
        return Ok(());
    };
    let path = rooted_localhost_fs_path(store.data_root(), &uri)
        .ok_or_else(|| anyhow::anyhow!("the app's folder has no place on this disk"))?;
    // The same message can be handed out again, to a later launch.
    if path.try_exists()? {
        return Ok(());
    }
    if let Some(Ok(files)) = path.parent().map(std::fs::read_dir) {
        anyhow::ensure!(
            files.count() < MOST,
            "the app keeps {MOST} messages already"
        );
    }
    let message = json!({
        "schema": SCHEMA,
        "message_id": event["message_id"],
        "from": event["from"],
        "body": event["body"],
        "attachments": event["attachments"],
        "received_at": now,
    });
    crate::auth::create_principal_root_object(
        store.data_root(),
        store.principal_id(),
        store.localhost_root(),
        &uri,
        &path,
        &serde_json::to_vec_pretty(&message)?,
        &|_, _| Ok(()),
    )
}
