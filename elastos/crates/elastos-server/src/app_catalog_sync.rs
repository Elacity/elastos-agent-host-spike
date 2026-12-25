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
    collections::BTreeSet,
    fs,
    io::{Read, Seek},
    path::{Path, PathBuf},
    time::Duration,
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
fn unpack(mut file: fs::File, root: &Path, entry: &CatalogAppEntry) -> Result<()> {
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
    ensure!(
        app.kind == admission::BundleKind::Program
            && app.manifest.name == entry.name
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

/// Where Home asks for this publisher's catalog: the source that its owner
/// added, or else the address that an installed app came from.
pub fn publisher_catalog_source(dir: &Path, publisher_did: &str) -> Result<TrustedSource> {
    let named = crate::sources::load_trusted_sources(dir)?
        .sources
        .into_iter()
        .find(|source| source.publisher_dids.iter().any(|did| did == publisher_did));
    match named {
        Some(source) => Ok(source),
        None => app_install::publisher_source(dir, publisher_did)?
            .context("No trusted source for this publisher"),
    }
}

/// How long a running Home waits before it asks for withdrawals again.
pub(crate) const WITHDRAWALS_EVERY: Duration = Duration::from_secs(60 * 60);
/// How many publishers Home asks at the same time. One that is offline does not
/// keep the news of the others back.
const PUBLISHERS_AT_ONCE: usize = 8;

/// Home learns by itself what the publishers of its installed apps withdrew:
/// at once when it starts, and then after each wait. Nothing is updated here.
/// A new version stays the owner's own step.
pub(crate) async fn watch_withdrawals(data_dir: PathBuf, every: Duration) {
    loop {
        if let Err(error) = ask_for_withdrawals(&data_dir).await {
            tracing::warn!("Home could not ask what publishers withdrew: {error:#}");
        }
        tokio::time::sleep(every).await;
    }
}

async fn ask_for_withdrawals(data_dir: &Path) -> Result<()> {
    use futures_util::StreamExt;
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let apps = app_install::list_installed_apps(&dir)?;
    let publishers: BTreeSet<_> = apps.into_iter().map(|app| app.publisher_did).collect();
    if publishers.is_empty() {
        return Ok(());
    }
    let runtime = &crate::api::gateway::app_admission_runtime(&dir).await?;
    let dir = &dir;
    futures_util::stream::iter(publishers)
        .for_each_concurrent(PUBLISHERS_AT_ONCE, |did| async move {
            let learned = async {
                let source = publisher_catalog_source(dir, &did)?;
                Box::pin(learn_withdrawals(runtime, dir, &did, &source)).await
            };
            if let Err(error) = learned.await {
                tracing::info!(publisher = %did, "Withdrawals not read, Home asks again later: {error:#}");
            }
        })
        .await;
    Ok(())
}

/// Read the publisher's catalog, keep what it withdrew and stop those apps.
async fn learn_withdrawals(
    runtime: &Runtime,
    dir: &Path,
    publisher_did: &str,
    source: &TrustedSource,
) -> Result<(AppCatalogPayload, Cursor)> {
    trusted(runtime, publisher_did).await?;
    let mut file = fetch(
        dir,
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
    let (lock, store) = lock_cursor(dir, cursor.clone()).await?;
    trusted(runtime, publisher_did).await?;
    // The gateway records the batch before sweeping the managed Home and
    // watched agents. Sweep the caller too, even if a managed stop failed.
    let managed = Box::pin(crate::api::gateway::record_home_revocations(
        dir,
        &catalog.revocations,
    ))
    .await;
    let local = runtime.stop_revoked_bundles(dir).await;
    managed.context(RefreshError::Unavailable)?;
    local.context(RefreshError::Unavailable)?;
    custody::write_secret_json_atomic(&dir.join(FILE), &store)
        .context(RefreshError::Unavailable)?;
    drop(lock);
    Ok((catalog, cursor))
}

pub async fn refresh_publisher_catalog(
    runtime: &Runtime,
    data_dir: &Path,
    publisher_did: &str,
    source: &TrustedSource,
) -> Result<u64> {
    ensure!(cfg!(unix), "Catalog refresh unsupported");
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let learned = Box::pin(learn_withdrawals(runtime, &dir, publisher_did, source));
    let (catalog, cursor) = learned.await?;
    let revoked = bundle_revocation::load_revocations(&dir).context(RefreshError::Unavailable)?;
    let mut held_back = Ok(());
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
        // Nothing of such an update is fetched. The publisher's other apps go on.
        if !app_install::only_apps(&dir, &pins_elsewhere(&catalog, entry), true)? {
            held_back = Err(anyhow::anyhow!(app_install::NEEDS_HELPER));
            continue;
        }
        let mut order = Vec::new();
        stage_order(&dir, &catalog, entry, &mut order, 1).context(RefreshError::Stage)?;
        for item in order {
            if item.bundle_cid != entry.bundle_cid
                && pin_already_staged(runtime, &dir, &item.bundle_cid)
                    .await
                    .context(RefreshError::Stage)?
            {
                continue;
            }
            admission::check_bundle_not_revoked(&revoked, &item.bundle_cid, publisher_did)?;
            let file = fetch(
                &dir,
                source,
                &item.archive_path,
                carrier::FileSize::Exact(item.archive_size),
            )
            .await?;
            Box::pin(stage(runtime, &dir, publisher_did, item, file))
                .await
                .context(RefreshError::Stage)?;
        }
        // A newer refresh may have completed while this one downloaded.
        let (_lock, _) = lock_cursor(&dir, cursor.clone()).await?;
        let offered = Box::pin(app_install::offer_staged_update(
            runtime,
            &dir,
            &entry.bundle_cid,
        ))
        .await;
        // Nobody with the pass asks here. The publisher's other apps go on.
        let refusal = offered.as_ref().err().and_then(|e| e.downcast_ref());
        if matches!(
            refusal,
            Some(admission::BundleRefusal::PaidAppNotInstallable)
        ) {
            held_back = Err(anyhow::anyhow!(app_install::PAID_UPDATE));
            continue;
        }
        offered?;
    }
    held_back?;
    Ok(catalog.sequence)
}

/// What this version and the catalog's apps it needs pin outside the catalog.
fn pins_elsewhere(catalog: &AppCatalogPayload, entry: &CatalogAppEntry) -> Vec<String> {
    let mut apps = vec![entry];
    let mut elsewhere = Vec::new();
    let mut at = 0;
    while let Some(app) = apps.get(at).copied() {
        at += 1;
        for cid in &app.requires_cids {
            match catalog.entries.iter().find(|e| &e.bundle_cid == cid) {
                Some(pin) if apps.iter().any(|seen| seen.bundle_cid == pin.bundle_cid) => {}
                Some(pin) => apps.push(pin),
                None => elsewhere.push(cid.clone()),
            }
        }
    }
    elsewhere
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
    file: fs::File,
) -> Result<()> {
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
    tokio::task::spawn_blocking(move || unpack(file, &folder, &expected)).await??;
    let staged = stage_cmd::stage_bundle(runtime, dir, &root, &signature).await?;
    ensure!(staged.cid == entry.bundle_cid && staged.signer_did == publisher);
    Ok(())
}
