//! Carrier supplies bytes. Only a trusted publisher can advance a Home's cursor.
use crate::{
    app_catalog::{verify_catalog_envelope, AppCatalogPayload, CatalogAppEntry, MAX_CATALOG_BYTES},
    app_install, auth_state_files as custody,
    bundle_admission::{self as admission, BUNDLE_WALK_BUDGET},
    bundle_revocation, carrier,
    host_lock::FileLock,
    runtime::{shared_home_bundle_and_trust_dir, Runtime},
    sources::TrustedSource,
    stage_cmd,
    update::compare_release_versions,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Seek},
    path::Path,
};

const FILE: &str = "ElastOS/System/Auth/publisher-catalog-cursors.json";
#[cfg(unix)]
const SCHEMA: &str = "elastos.apps.catalog-cursors/v1";
const MAX_CURSORS: usize = 128;
const MAX_CURSOR_BYTES: usize = 256 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Store {
    schema: String,
    cursors: Vec<Cursor>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    publisher_did: String,
    last_verified_sequence: u64,
    sha256: String,
}

#[cfg(unix)]
fn read_store(path: &Path) -> Result<Store> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Store {
                schema: SCHEMA.into(),
                cursors: vec![],
            })
        }
        Err(e) => return Err(e.into()),
    };
    let metadata = file.metadata()?;
    ensure!(metadata.is_file() && metadata.nlink() == 1);
    let mut bytes = Vec::new();
    file.take(MAX_CURSOR_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_CURSOR_BYTES);
    let store: Store = serde_json::from_slice(&bytes)?;
    ensure!(store.schema == SCHEMA && store.cursors.len() <= MAX_CURSORS);
    let mut seen = std::collections::HashSet::new();
    for cursor in &store.cursors {
        crate::crypto::decode_did_key(&cursor.publisher_did)?;
        ensure!(seen.insert(&cursor.publisher_did) && cursor.last_verified_sequence > 0);
        ensure!(
            cursor.sha256.len() == 64
                && cursor
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
    }
    Ok(store)
}

#[cfg(not(unix))]
fn read_store(_: &Path) -> Result<Store> {
    anyhow::bail!("Catalog storage unsupported")
}

// Wait for the file lock off the async executor. Keep the file lock across
// enforcement, but release the process mutex before returning to async code.
async fn lock_cursor(dir: &Path, next: Cursor) -> Result<(FileLock, Store)> {
    static LOCKS: custody::HomeMutexes = std::sync::OnceLock::new();
    let dir = dir.to_owned();
    tokio::task::spawn_blocking(move || {
        let _guard = custody::home_mutex(&LOCKS, &dir)
            .lock()
            .map_err(|_| anyhow::anyhow!("Catalog cursor lock failed"))?;
        let path = dir.join(FILE);
        custody::ensure_regular_auth_parent(&dir, path.parent().unwrap())?;
        let lock =
            custody::open_regular_lock_file(&path.with_extension("json.lock"), "catalog cursors")?;
        let lock = FileLock::exclusive(lock)?;
        let mut store = read_store(&path)?;
        if let Some(old) = store
            .cursors
            .iter_mut()
            .find(|c| c.publisher_did == next.publisher_did)
        {
            ensure!(
                next.last_verified_sequence >= old.last_verified_sequence,
                "Stale catalog"
            );
            ensure!(
                next.last_verified_sequence != old.last_verified_sequence
                    || next.sha256 == old.sha256,
                "Conflicting catalog"
            );
            *old = next;
        } else {
            ensure!(
                store.cursors.len() < MAX_CURSORS,
                "Too many publisher cursors"
            );
            store.cursors.push(next);
        }
        ensure!(serde_json::to_vec_pretty(&store)?.len() <= MAX_CURSOR_BYTES);
        Ok((lock, store))
    })
    .await?
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshError {
    Download,
    Stage,
    Unavailable,
}

impl std::fmt::Display for RefreshError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Download => "catalog_download_failed",
            Self::Stage => "catalog_staging_failed",
            Self::Unavailable => "catalog_refresh_unavailable",
        })
    }
}
impl std::error::Error for RefreshError {}

// The publisher writes regular files, including GNU long names. Bound the expanded
// stream (including extension records) as well as the compressed file.
fn unpack(mut file: fs::File, root: &Path, entry: &CatalogAppEntry, pinned: bool) -> Result<()> {
    let budget = BUNDLE_WALK_BUDGET;
    let mut hash = Sha256::new();
    let size = std::io::copy(&mut file, &mut hash)?;
    ensure!(size == entry.archive_size && hex::encode(hash.finalize()) == entry.archive_sha256);
    file.rewind()?;
    let gzip = flate2::read::GzDecoder::new(file);
    let limit = budget.max_total_bytes * 2;
    let mut tar = tar::Archive::new(gzip.take(limit));
    let mut remaining = budget.max_total_bytes;
    for (i, member) in tar.entries()?.enumerate() {
        let mut member = member?;
        ensure!(i < budget.max_entries && member.header().entry_type().is_file());
        let path = member.path()?;
        ensure!(
            path.as_os_str().len() <= budget.max_path_bytes
                && path.components().count() <= budget.max_depth
                && path
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
        );
        remaining = remaining
            .checked_sub(member.size())
            .context("Oversize bundle")?;
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap())?;
        let mut output = fs::File::create_new(path)?;
        ensure!(std::io::copy(&mut member, &mut output)? == member.size());
    }
    let bundle = stage_cmd::staged_bundle(root)?;
    ensure!(bundle.cid().to_string() == entry.bundle_cid);
    let app = admission::admit_bundle_manifest(&bundle)?;
    // What an app pins may also be a helper service that needs nothing itself.
    let helper = pinned && app.kind == admission::BundleKind::Provider && app.pins.is_empty();
    ensure!(helper || app.kind == admission::BundleKind::Program);
    ensure!(
        app.manifest.name == entry.name
            && app.manifest.version == entry.version
            && app.pins.iter().map(|(_, cid)| cid).eq(&entry.requires_cids)
    );
    Ok(())
}

async fn trusted(runtime: &Runtime, did: &str) -> Result<()> {
    let key = crate::crypto::decode_did_key(did)?;
    let verifier = runtime.signature_verifier().await;
    ensure!(
        !key.is_weak() && admission::signer_fingerprint_is_approved(&verifier, did, &key),
        "Unapproved publisher"
    );
    Ok(())
}

async fn pin_already_staged(runtime: &Runtime, dir: &Path, cid_text: &str) -> Result<bool> {
    let cid = cid_text.parse()?;
    let slot = admission::bundle_slot(dir, &cid);
    let signature = admission::bundle_signature_path(dir, &cid);
    if !slot.try_exists()? || !signature.try_exists()? {
        return Ok(false);
    }
    Ok(runtime
        .check_bundle_signature(&signature, &cid)
        .await
        .is_ok())
}

async fn fetch(
    dir: &Path,
    source: &TrustedSource,
    path: &str,
    size: carrier::FileSize,
) -> Result<fs::File> {
    let mut file = tokio::fs::File::from_std(tempfile::tempfile_in(dir)?);
    carrier::fetch_file_from_trusted_source_to_bound(
        source,
        path,
        &mut file,
        size,
        &mut |_, _| Ok(()),
        None,
    )
    .await
    .context(RefreshError::Download)?;
    let mut file = file.into_std().await;
    file.rewind()?;
    Ok(file)
}

pub async fn refresh_publisher_catalog(
    runtime: &Runtime,
    data_dir: &Path,
    publisher_did: &str,
    source: &TrustedSource,
) -> Result<u64> {
    ensure!(cfg!(unix), "Catalog refresh unsupported");
    trusted(runtime, publisher_did).await?;
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let mut file = fetch(
        &dir,
        source,
        "app-catalog.json",
        carrier::FileSize::AtMost(MAX_CATALOG_BYTES),
    )
    .await?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let catalog = verify_catalog_envelope(&bytes)?;
    ensure!(
        catalog.publisher_did == publisher_did,
        "Unexpected catalog publisher"
    );
    let cursor = Cursor {
        publisher_did: publisher_did.into(),
        last_verified_sequence: catalog.sequence,
        sha256: hex::encode(Sha256::digest(&bytes)),
    };
    let (lock, store) = lock_cursor(&dir, cursor.clone()).await?;
    trusted(runtime, publisher_did).await?;
    // The gateway records the batch before sweeping the managed Home and
    // watched agents. Sweep the caller too, even if a managed stop failed.
    let managed = crate::api::gateway::record_home_revocations(&dir, &catalog.revocations).await;
    let local = runtime.stop_revoked_bundles(&dir).await;
    managed.context(RefreshError::Unavailable)?;
    local.context(RefreshError::Unavailable)?;
    custody::write_secret_json_atomic(&dir.join(FILE), &store)
        .context(RefreshError::Unavailable)?;
    drop(lock);

    let revoked = bundle_revocation::load_revocations(&dir).context(RefreshError::Unavailable)?;
    for app in app_install::list_installed_apps(&dir)
        .context(RefreshError::Unavailable)?
        .into_iter()
        .filter(|a| a.publisher_did == publisher_did)
    {
        let Some(entry) = catalog.entries.iter().find(|e| e.name == app.app_name) else {
            continue;
        };
        if !compare_release_versions(&app.active_version, &entry.version)?.is_gt()
            || app.declined_cid.as_ref() == Some(&entry.bundle_cid)
            || app
                .pending_update
                .as_ref()
                .is_some_and(|p| p.cid == entry.bundle_cid)
            || revoked.contains_key(&(app.publisher_did, entry.bundle_cid.clone()))
        {
            continue;
        }
        let mut new_pins = Vec::new();
        let offered = take_offer(
            runtime,
            &dir,
            source,
            &catalog,
            &cursor,
            entry,
            &mut new_pins,
        );
        let offered = offered.await;
        // Nobody is asked about a helper whose app did not take the offer.
        if let Err(error) = app_install::drop_unlisted_helpers(&dir, &new_pins).await {
            tracing::warn!(%error, app = %entry.name, "The helper of a refused update stays");
        }
        offered?;
    }
    Ok(catalog.sequence)
}

/// Stage a newer version with what it pins, and offer it to the owner's app.
/// `new_pins` names the helper services that were not here before. On the heap,
/// because a refresh runs deep in other work.
fn take_offer<'a>(
    runtime: &'a Runtime,
    dir: &'a Path,
    source: &'a TrustedSource,
    catalog: &'a AppCatalogPayload,
    cursor: &'a Cursor,
    entry: &'a CatalogAppEntry,
    new_pins: &'a mut Vec<String>,
) -> futures_util::future::BoxFuture<'a, Result<()>> {
    Box::pin(async move {
        let publisher_did = &catalog.publisher_did;
        let revoked =
            bundle_revocation::load_revocations(dir).context(RefreshError::Unavailable)?;
        let mut order = Vec::new();
        stage_order(dir, catalog, entry, &mut order, 1).context(RefreshError::Stage)?;
        for item in order {
            let pinned = item.bundle_cid != entry.bundle_cid;
            if pinned
                && pin_already_staged(runtime, dir, &item.bundle_cid)
                    .await
                    .context(RefreshError::Stage)?
            {
                continue;
            }
            admission::check_bundle_not_revoked(&revoked, &item.bundle_cid, publisher_did)?;
            let size = carrier::FileSize::Exact(item.archive_size);
            let file = fetch(dir, source, &item.archive_path, size).await?;
            let staged = stage(runtime, dir, publisher_did, item, pinned, file)
                .await
                .context(RefreshError::Stage)?;
            // What an app pins can also be an app, and that one stays.
            if pinned && staged.files_written && app_install::is_service(dir, &staged.cid)? {
                new_pins.push(staged.cid);
            }
        }
        // A newer refresh may have completed while this one downloaded.
        let (_lock, _) = lock_cursor(dir, cursor.clone()).await?;
        app_install::offer_staged_update(runtime, dir, &entry.bundle_cid).await?;
        Ok(())
    })
}

fn stage_order<'a>(
    dir: &Path,
    catalog: &'a AppCatalogPayload,
    entry: &'a CatalogAppEntry,
    order: &mut Vec<&'a CatalogAppEntry>,
    depth: usize,
) -> Result<()> {
    ensure!(depth <= admission::CLOSURE_MAX_DEPTH);
    if order.iter().any(|old| old.bundle_cid == entry.bundle_cid) {
        return Ok(());
    }
    ensure!(entry.archive_size <= BUNDLE_WALK_BUDGET.max_total_bytes * 2);
    ensure!(entry.archive_path == format!("app-{}.tar.gz", entry.archive_sha256));
    for cid in &entry.requires_cids {
        if let Some(pin) = catalog.entries.iter().find(|e| &e.bundle_cid == cid) {
            stage_order(dir, catalog, pin, order, depth + 1)?;
        } else {
            admission::locate_bundle_slot(dir, &cid.parse()?)?;
        }
    }
    ensure!(order.len() < admission::CLOSURE_MAX_MEMBERS);
    order.push(entry);
    Ok(())
}

async fn stage(
    runtime: &Runtime,
    dir: &Path,
    publisher: &str,
    entry: &CatalogAppEntry,
    pinned: bool,
    file: fs::File,
) -> Result<stage_cmd::Staged> {
    let scratch = tempfile::tempdir_in(dir)?;
    let root = scratch.path().join("bundle");
    let signature = scratch.path().join("signature.json");
    fs::write(&signature, &entry.bundle_signature_json)?;
    let accepted = runtime
        .check_bundle_signature(&signature, &entry.bundle_cid.parse()?)
        .await?;
    ensure!(accepted.signer_did == publisher);
    let folder = root.clone();
    let expected = entry.clone();
    tokio::task::spawn_blocking(move || unpack(file, &folder, &expected, pinned)).await??;
    let staged = stage_cmd::stage_bundle(runtime, dir, &root, &signature).await?;
    ensure!(staged.cid == entry.bundle_cid && staged.signer_did == publisher);
    Ok(staged)
}
