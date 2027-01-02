//! The file of the wallet sign-ins: how it is read and written, and the names in it
//! that an older Home reads too.

use super::*;

pub(super) fn path(data: &Path) -> anyhow::Result<PathBuf> {
    Ok(auth_state_path(data)?.with_file_name(FILE))
}
fn read_bytes(data: &Path, path: &Path) -> anyhow::Result<Option<Vec<u8>>> {
    if let Some(parent) = path.parent() {
        ensure_regular_auth_parent(data, parent)?;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = match options.open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    require(file.metadata()?.is_file() && file.metadata()?.len() <= MAX_BYTES)?;
    let mut bytes = vec![];
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    require(bytes.len() as u64 <= MAX_BYTES)?;
    Ok(Some(bytes))
}
pub(super) fn read(data: &Path) -> anyhow::Result<Store> {
    // Without a sign-in folder nobody has signed in, and a look makes none.
    if matches!(super::reads::has_no_folder(data), Ok(true)) {
        return Ok(Store::default());
    }
    cleanup_stale_projection(data);
    let Some(bytes) = read_bytes(data, &path(data)?)? else {
        return Ok(Store::default());
    };
    // Translate the single journal at the storage boundary. Serde aliases
    // keep the reader strict, including duplicate fields.
    let mut store: Store = serde_json::from_slice(&bytes)?;
    require(store.schema == LEGACY_SCHEMA)?;
    store.schema = SCHEMA.into();
    for pending in &mut store.pending {
        if pending.action != "signin" {
            if let Terminal::Committed { result, .. } = &mut pending.terminal {
                rename_field(result, "method_id", "proof_binding_id")?;
            }
        }
    }
    Ok(store)
}
// Retired projections grant no authority. Cleanup must leave wallet reads available.
fn cleanup_stale_projection(data: &Path) {
    static LOG_FAILURE: std::sync::Once = std::sync::Once::new();
    if let Err(error) = remove_stale_projection(data) {
        if error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() == ErrorKind::NotFound)
        {
            return;
        }
        LOG_FAILURE.call_once(|| {
            tracing::warn!(%error, "Retired wallet projection retained; wallet sign-in remains available");
        });
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static PROJECTION_UNLINK_TEST_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

// Remove only the retired regular file. Directory-relative unlink and inode
// checks keep cleanup bound to the inspected file; links remain untouched.
pub(super) fn remove_stale_projection(data: &Path) -> anyhow::Result<()> {
    let file = path(data)?.with_file_name("wallet-signin-bindings.json");
    let root = std::fs::symlink_metadata(data)?;
    require(root.is_dir() && !root.file_type().is_symlink())?;
    let parent = file.parent().ok_or(Refused)?;
    ensure_regular_auth_parent(data, parent)?;
    let metadata = match std::fs::symlink_metadata(&file) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Ok(());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let directory = options.open(parent)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    let held = match options.open(&file) {
        Ok(held) => held,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    require(
        regular_file_identity_from_metadata(&metadata, "retired wallet state")?
            == regular_file_identity_from_metadata(&held.metadata()?, "retired wallet state")?,
    )?;
    #[cfg(test)]
    if let Some(hook) = PROJECTION_UNLINK_TEST_HOOK.with(|hook| hook.borrow_mut().take()) {
        hook();
    }
    unlink_migration_cleanup_file(&directory, file.file_name().ok_or(Refused)?, &held)?;
    directory.sync_all()?;
    Ok(())
}
pub(super) fn write(data: &Path, store: &Store) -> anyhow::Result<()> {
    let path = path(data)?;
    let mut legacy = serde_json::to_value(store)?;
    legacy_store(&mut legacy)?;
    let legacy = serde_json::to_vec(&legacy)?;
    require(legacy.len() as u64 <= MAX_BYTES)?;
    write_secret_bytes_atomic(&path, &legacy)?;
    Ok(())
}
// Connector capsule IDs are wire identities. Short names cross the journal
// boundary so the previous reader can use the same stored authority during Undo.
pub(super) fn stored_connector<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = String::deserialize(d)?;
    Ok(match value.as_str() {
        "metamask" | "wallet-metamask" => "wallet-metamask".into(),
        "unisat" | "wallet-unisat" => "wallet-unisat".into(),
        "walletconnect" | "wallet-walletconnect" => "wallet-walletconnect".into(),
        _ => return Err(serde::de::Error::custom("unknown wallet sign-in connector")),
    })
}
fn rename_field(value: &mut Value, old: &str, new: &str) -> anyhow::Result<()> {
    if let Some(fields) = value.as_object_mut() {
        if let Some(v) = fields.remove(old) {
            require(!fields.contains_key(new))?;
            fields.insert(new.into(), v);
        }
    }
    Ok(())
}
fn legacy_method(value: &mut Value) -> anyhow::Result<()> {
    rename_field(value, "proof_binding_id", "method_id")?;
    rename_field(value, "principal_id", "account_id")?;
    value["connector"] = match value["connector"].as_str() {
        Some("wallet-metamask") => Value::from("metamask"),
        Some("wallet-unisat") => Value::from("unisat"),
        Some("wallet-walletconnect") => Value::from("walletconnect"),
        _ => return Err(Refused.into()),
    };
    Ok(())
}
fn legacy_store(value: &mut Value) -> anyhow::Result<()> {
    value["schema"] = LEGACY_SCHEMA.into();
    for method in value["methods"].as_array_mut().ok_or(Refused)? {
        legacy_method(method)?;
    }
    for pending in value["pending"].as_array_mut().ok_or(Refused)? {
        legacy_method(&mut pending["method"])?;
        if pending["action"] != "signin" {
            if let Some(result) = pending.pointer_mut("/terminal/Committed/result") {
                rename_field(result, "proof_binding_id", "method_id")?;
            }
        }
    }
    Ok(())
}
