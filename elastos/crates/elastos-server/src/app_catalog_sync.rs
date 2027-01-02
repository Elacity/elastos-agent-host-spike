//! Carrier supplies bytes. Only a trusted publisher can advance a Home's cursor.
use crate::{
    app_catalog::{verify_catalog_envelope, AppCatalogPayload, CatalogAppEntry, MAX_CATALOG_BYTES},
    app_install, auth_state_files as custody,
    bundle_admission::{self as admission, BUNDLE_WALK_BUDGET},
    bundle_revocation, carrier,
    host_lock::FileLock,
    runtime::{shared_home_bundle_and_trust_dir, Runtime},
    sources::{load_trusted_sources, TrustedSource},
    stage_cmd,
    update::compare_release_versions,
};
use anyhow::{ensure, Context, Result};
use elastos_runtime::signature::SignatureVerifier;
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Seek},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{timeout_at, Instant};

const FILE: &str = "ElastOS/System/Auth/publisher-catalog-cursors.json";
#[cfg(unix)]
const SCHEMA: &str = "elastos.apps.catalog-cursors/v1";
const MAX_CURSORS: usize = 128;
const MAX_CURSOR_BYTES: usize = 256 * 1024;
pub(crate) const STALE: &str = "Stale catalog";
pub(crate) const UNAPPROVED: &str = "Unapproved publisher";
const NOBODY_TO_ASK: &str = "No trusted source for this publisher";
/// After one place has given a catalog, the others have this long for theirs.
const OTHERS_WAIT: Duration = Duration::from_secs(if cfg!(test) { 10 } else { 60 });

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
                STALE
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
        app.kind == entry.offers().bundle_kind()
            && app.manifest.name == entry.name
            && app.manifest.version == entry.version
            && app.pins.iter().map(|(_, cid)| cid).eq(&entry.requires_cids)
    );
    Ok(())
}

async fn trusted(runtime: &Runtime, did: &str) -> Result<()> {
    let trust = runtime.signature_verifier().await;
    approved(&trust, did)
}

/// Refuse the list of a publisher whom the owner does not approve now.
pub(crate) fn approved(trust: &SignatureVerifier, did: &str) -> Result<()> {
    let key = crate::crypto::decode_did_key(did)?;
    ensure!(
        !key.is_weak() && admission::signer_fingerprint_is_approved(trust, did, &key),
        UNAPPROVED
    );
    Ok(())
}

/// Whom this Home trusts, read now. Settings that cannot be read are an error:
/// they do not say that nobody is trusted.
#[cfg(unix)]
pub(crate) fn trust_now(dir: &Path) -> Result<SignatureVerifier> {
    if let Some(rows) = crate::config_file::read(dir)?.remove("trusted_publishers") {
        rows.try_into::<Vec<elastos_runtime::bootstrap::TrustedPublisher>>()?;
    }
    Ok(crate::runtime::home_verifier(dir)?)
}

#[cfg(not(unix))]
pub(crate) fn trust_now(_: &Path) -> Result<SignatureVerifier> {
    anyhow::bail!("Catalog storage unsupported")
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

/// Every place that Home has saved for a publisher's files: where their apps came
/// from, then the sources that the owner has for them.
pub fn saved_places(
    data_dir: &Path,
    publisher_did: &str,
    named: Option<&str>,
) -> Result<Vec<TrustedSource>> {
    let mut sources = load_trusted_sources(data_dir)?.sources;
    sources.retain(|source| {
        named == Some(source.name.as_str())
            || source.publisher_dids.iter().any(|did| did == publisher_did)
    });
    let app = app_install::publisher_source(data_dir, publisher_did);
    // A withdrawal from a source arrives also when the list of apps is damaged.
    let app = if sources.is_empty() {
        app?
    } else {
        app.unwrap_or_default()
    };
    Ok(app.into_iter().chain(sources).collect())
}

/// One place where a refresh reads the publisher's files.
pub(crate) enum Origin<'a> {
    /// The saved addresses of a source, over a connection made for this.
    Source(&'a TrustedSource),
    /// This device, over the connections of the running Home. An install
    /// reaches the publisher the same way.
    Home(&'a iroh::Endpoint, iroh::EndpointAddr),
}

/// Every place that Home knows for a publisher's files. With `carrier`, the
/// connections of the running Home, it finds the publisher as an install does,
/// also under another address or on another device.
pub(crate) async fn places_of<'a>(
    carrier: Option<&'a iroh::Endpoint>,
    publisher_did: &str,
    saved: &'a [TrustedSource],
) -> Vec<Origin<'a>> {
    let mut saved: Vec<_> = saved.iter().collect();
    let mut places = Vec::new();
    if let Some(endpoint) = carrier {
        let devices = carrier::publisher_devices(endpoint, publisher_did, &saved).await;
        let devices = devices.into_iter();
        places.extend(devices.map(|device| Origin::Home(endpoint, device)));
        // What is left names no device, and is read over a connection of its own.
        saved.retain(|source| carrier::decode_ticket_endpoints(&source.connect_ticket).is_empty());
    }
    places.extend(saved.into_iter().map(Origin::Source));
    places
}

/// The file from the first of these places that has it.
async fn fetch(
    dir: &Path,
    places: &[Origin<'_>],
    path: &str,
    size: carrier::FileSize,
) -> Result<fs::File> {
    let mut failed = None;
    for place in places {
        match fetch_from(dir, place, path, size).await {
            Ok(file) => return Ok(file),
            Err(error) => failed = failed.or(Some(error)),
        }
    }
    Err(failed.unwrap_or_else(|| RefreshError::Download.into()))
}

async fn fetch_from(
    dir: &Path,
    place: &Origin<'_>,
    path: &str,
    size: carrier::FileSize,
) -> Result<fs::File> {
    let mut file = tokio::fs::File::from_std(tempfile::tempfile_in(dir)?);
    match place {
        Origin::Source(source) => {
            carrier::fetch_file_from_trusted_source_to_bound(
                source,
                path,
                &mut file,
                size,
                &mut |_, _| Ok(()),
                None,
            )
            .await
        }
        // Only one of the two ways is used, so the refresh does not hold this one.
        Origin::Home(endpoint, device) => {
            let read = carrier::fetch_file_through_home(endpoint, device, path, &mut file, size);
            Box::pin(read).await
        }
    }
    .context(RefreshError::Download)?;
    let mut file = file.into_std().await;
    file.rewind()?;
    Ok(file)
}

/// Where Home asks for this publisher's catalog: the source that its owner
/// added, or else the address that an installed app or service came from.
pub fn publisher_catalog_source(dir: &Path, publisher_did: &str) -> Result<TrustedSource> {
    app_install::refresh_source(dir, publisher_did)?.context("No trusted source for this publisher")
}

/// The publisher's catalog as this place has it, and its hash.
async fn read_catalog(
    dir: &Path,
    place: &Origin<'_>,
    publisher_did: &str,
) -> Result<(AppCatalogPayload, String)> {
    let size = carrier::FileSize::AtMost(MAX_CATALOG_BYTES);
    let mut bytes = Vec::new();
    fetch_from(dir, place, "app-catalog.json", size)
        .await?
        .read_to_end(&mut bytes)?;
    let catalog = verify_catalog_envelope(&bytes)?;
    ensure!(
        catalog.publisher_did == publisher_did,
        "Unexpected catalog publisher"
    );
    Ok((catalog, hex::encode(Sha256::digest(&bytes))))
}

/// The catalogs of all these places, the newest first, each with the number of its
/// place. A publisher can have more than one computer, and each of them answers
/// with the catalog it has, so the first answer can be an older one.
async fn read_catalogs(
    dir: &Path,
    places: &[Origin<'_>],
    publisher_did: &str,
) -> Result<Vec<(usize, AppCatalogPayload, String)>> {
    let read = |(at, place)| async move { (at, read_catalog(dir, place, publisher_did).await) };
    let mut reads: FuturesUnordered<_> = places.iter().enumerate().map(read).collect();
    let (mut found, mut failed) = (Vec::new(), Vec::new());
    let mut until = None;
    loop {
        let next = match until {
            Some(until) => timeout_at(until, reads.next()).await.unwrap_or(None),
            None => reads.next().await,
        };
        match next {
            Some((at, Ok((catalog, sha256)))) => {
                until.get_or_insert_with(|| Instant::now() + OTHERS_WAIT);
                found.push((at, catalog, sha256));
            }
            Some((at, Err(error))) => {
                tracing::warn!("a place of this publisher gave no catalog: {error:#}");
                failed.push((at, error));
            }
            None => break,
        }
    }
    if found.is_empty() {
        let first = failed.into_iter().min_by_key(|(at, _)| *at);
        return Err(first.map_or(RefreshError::Download.into(), |(_, error)| error));
    }
    found.sort_by_key(|(at, catalog, _)| (std::cmp::Reverse(catalog.sequence), *at));
    Ok(found)
}

/// Where a running Home takes the command, behind its attach secret.
pub(crate) const REFRESH_PATH: &str = "/api/catalog/refresh";

/// `elastos catalog refresh` while Home runs. Home does the work, because it
/// knows where the publisher's devices are now. None when no such Home runs.
pub async fn refresh_by_running_home(data_dir: &Path, publisher_did: &str) -> Result<Option<u64>> {
    use crate::runtime_control::{self as control, AttachableRuntimeKind::Gateway};
    let Some(home) = control::read_attachable_runtime_coords(data_dir, Gateway).await else {
        return Ok(None);
    };
    let token = control::attach_shell_to_runtime(&home).await?;
    let url = crate::local_http::LoopbackHttpBaseUrl::parse(&home.api_url)?.join(REFRESH_PATH)?;
    let client = crate::tls_provider::reqwest_loopback_client_builder();
    // An update can load for a long time. This wait ends when Home ends.
    let response = client
        .build()?
        .post(url)
        .bearer_auth(token)
        .json(&serde_json::json!({"publisher_did": publisher_did}))
        .send()
        .await
        .context(say!("server.home_stopped_before_the_refresh_ended_start"))?;
    if !response.status().is_success() {
        anyhow::bail!(response.text().await?);
    }
    Ok(Some(response.json().await?))
}

/// What the command adds when no Home runs and the saved places do not answer.
pub const HOME_FINDS_PUBLISHERS: &str =
    say!("server.the_files_of_this_publisher_did_not_load_from");

/// The refresh of the command while no Home runs, from the saved places only.
pub async fn refresh_publisher_catalog<'a>(
    runtime: &Runtime,
    data_dir: &Path,
    publisher_did: &str,
    saved: impl IntoIterator<Item = &'a TrustedSource>,
) -> Result<u64> {
    let places = saved.into_iter().map(Origin::Source).collect();
    Box::pin(refresh_from(runtime, data_dir, publisher_did, places)).await
}

/// How long a running Home waits before it asks for withdrawals again: `again`
/// when somebody has to be asked again soon, twice as long each time after that, and never
/// longer than `every`, the wait after an answer of all.
#[derive(Clone, Copy)]
pub(crate) struct Waits {
    pub(crate) again: Duration,
    pub(crate) every: Duration,
}

impl Waits {
    /// The wait after this round, and the one after the next when that fails too.
    pub(crate) fn after(self, settled: bool, next: Duration) -> (Duration, Duration) {
        match settled {
            true => (self.every, self.again),
            false => (next, next.saturating_mul(2).min(self.every)),
        }
    }
}

/// The rounds of questions of a running Home, one after the other.
pub(crate) struct Rounds {
    waits: Waits,
    /// Who was owed another question after the last round.
    open: BTreeSet<String>,
    next: Duration,
}

impl Rounds {
    pub(crate) fn new(waits: Waits) -> Self {
        Self {
            waits,
            open: BTreeSet::new(),
            next: waits.again,
        }
    }

    /// The wait after a round that left these publishers open. `None` is a round
    /// that did not come so far. The wait grows for those who stay open. One of
    /// them who is gone for good takes the short wait from nobody else.
    pub(crate) fn after(&mut self, open: Option<BTreeSet<String>>) -> Duration {
        let answered = open.as_ref().is_some_and(BTreeSet::is_empty);
        if let Some(open) = open {
            if !open.is_subset(&self.open) {
                self.next = self.waits.again;
            }
            self.open = open;
        }
        let wait;
        (wait, self.next) = self.waits.after(answered, self.next);
        wait
    }
}

/// A computer often starts Home before it can reach anybody. A withdrawn app
/// would open for an hour more if Home had asked only then.
pub(crate) const WITHDRAWALS: Waits = Waits {
    again: Duration::from_secs(60),
    every: Duration::from_secs(60 * 60),
};
/// How many publishers Home asks at the same time. One that is offline does not
/// keep the news of the others back.
const PUBLISHERS_AT_ONCE: usize = 8;

/// Home learns by itself what the publishers of its apps and services withdrew:
/// at once when it starts, and then after each wait. The same answer says which
/// apps have a new version, and Inbox tells the owner (`app_update_news`).
/// Nothing is updated here: a new version stays the owner's own step.
pub(crate) async fn watch_withdrawals(
    data_dir: PathBuf,
    carrier: Option<iroh::Endpoint>,
    waits: Waits,
) {
    let mut rounds = Rounds::new(waits);
    loop {
        let open = ask_for_withdrawals(&data_dir, carrier.as_ref()).await;
        if let Err(error) = &open {
            tracing::warn!("Home could not ask what publishers withdrew: {error:#}");
        }
        tokio::time::sleep(rounds.after(open.ok())).await;
    }
}

/// Whether the same question can go well soon. One whom the owner does not
/// trust, or who left no address, has nothing to say to a next question.
pub(crate) fn soon_again(error: &anyhow::Error) -> bool {
    ![NOBODY_TO_ASK, UNAPPROVED].contains(&error.to_string().as_str())
}

/// The publishers whom Home has to ask again soon: no answer came that it could
/// take, or Home itself could not do what the answer says.
pub(crate) async fn ask_for_withdrawals(
    data_dir: &Path,
    carrier: Option<&iroh::Endpoint>,
) -> Result<BTreeSet<String>> {
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let apps = app_install::list_installed_apps(&dir)?;
    let services = crate::outside_services::kept::here(&dir)?;
    let webspaces = crate::built_webspaces::files::makers(&dir)?;
    let publishers: BTreeSet<_> = (apps.into_iter().map(|app| app.publisher_did))
        .chain(services.into_values().map(|it| it.publisher_did))
        .chain(webspaces.into_iter().map(|(maker, _)| maker))
        .collect();
    if publishers.is_empty() {
        crate::lasting::after_a_round(&dir, &[]);
        return Ok(BTreeSet::new());
    }
    let runtime = &crate::api::gateway::app_admission_runtime(&dir).await?;
    let dir = &dir;
    let round = &std::sync::Mutex::new((Vec::new(), BTreeSet::new()));
    futures_util::stream::iter(publishers)
        .for_each_concurrent(PUBLISHERS_AT_ONCE, |did| async move {
            let learned = async {
                let saved = saved_places(dir, &did, None)?;
                let mut places = places_of(carrier, &did, &saved).await;
                ensure!(!places.is_empty(), NOBODY_TO_ASK);
                Box::pin(learn_withdrawals(runtime, dir, &did, &mut places)).await
            };
            let learned = learned.await;
            // Only an answer, or none, says something about the maker. When
            // Home itself failed afterwards, the maker had answered.
            let answered = match &learned {
                Ok(_) => Some(true),
                Err(error) => match error.downcast_ref::<RefreshError>() {
                    Some(RefreshError::Unavailable) => Some(true),
                    Some(RefreshError::Download) => Some(false),
                    Some(RefreshError::Stage) | None => None,
                },
            };
            let mut round = round.lock().unwrap_or_else(|held| held.into_inner());
            let (answers, open) = &mut *round;
            if let Err(error) = learned {
                tracing::info!(publisher = %did, "Withdrawals not read, Home asks again later: {error:#}");
                if soon_again(&error) {
                    open.insert(did.clone());
                }
            }
            answers.push((did, answered));
        })
        .await;
    let (answers, open) =
        std::mem::take(&mut *round.lock().unwrap_or_else(|held| held.into_inner()));
    crate::lasting::after_a_round(dir, &answers);
    Ok(open)
}

/// Read the publisher's catalog from all these places, keep what any of them
/// withdrew and stop those apps. The place of the newest catalog comes first then.
async fn learn_withdrawals(
    runtime: &Runtime,
    dir: &Path,
    publisher_did: &str,
    places: &mut [Origin<'_>],
) -> Result<(AppCatalogPayload, Cursor)> {
    trusted(runtime, publisher_did).await?;
    let mut found = read_catalogs(dir, places, publisher_did).await?;
    // Many places have the same list, and the store takes a bounded number at once.
    let mut known = BTreeSet::new();
    let withdrawals: Vec<_> = found
        .iter()
        .flat_map(|(_, catalog, _)| &catalog.revocations)
        .filter(|notice| known.insert(&notice.payload_b64))
        .cloned()
        .collect();
    let (newest, catalog, sha256) = found.swap_remove(0);
    places.swap(0, newest);
    let cursor = Cursor {
        publisher_did: publisher_did.into(),
        last_verified_sequence: catalog.sequence,
        sha256,
    };
    let (lock, store) = lock_cursor(dir, cursor.clone()).await?;
    trusted(runtime, publisher_did).await?;
    // The gateway records the batch before sweeping the managed Home and
    // watched agents. Sweep the caller too, even if a managed stop failed.
    let managed = Box::pin(crate::api::gateway::record_home_revocations(
        dir,
        &withdrawals,
    ))
    .await;
    let local = runtime.stop_revoked_bundles(dir).await;
    managed.context(RefreshError::Unavailable)?;
    local.context(RefreshError::Unavailable)?;
    custody::write_secret_json_atomic(&dir.join(FILE), &store)
        .context(RefreshError::Unavailable)?;
    // The same list names the new versions. A fault here holds back no withdrawal.
    if let Err(error) = crate::app_update_news::learned(dir, &catalog) {
        tracing::warn!("Home could not note new versions of your apps: {error:#}");
    }
    drop(lock);
    // This device has the publisher's newest catalog. The next refresh finds it.
    if let Origin::Home(endpoint, device) = &places[0] {
        let ticket = carrier::known_peer_ticket(endpoint, device.id).await;
        if let Err(error) = app_install::remember_publisher(dir, publisher_did, ticket) {
            tracing::warn!(%error, "The publisher's address was not saved");
        }
    }
    Ok((catalog, cursor))
}

/// One refresh. Home asks all these places, and their order does not matter: the
/// newest catalog counts, and a withdrawal counts wherever it is.
pub(crate) async fn refresh_from(
    runtime: &Runtime,
    data_dir: &Path,
    publisher_did: &str,
    mut places: Vec<Origin<'_>>,
) -> Result<u64> {
    ensure!(cfg!(unix), "Catalog refresh unsupported");
    let dir = shared_home_bundle_and_trust_dir(data_dir);
    let learned = Box::pin(learn_withdrawals(runtime, &dir, publisher_did, &mut places));
    let (catalog, cursor) = learned.await?;

    let revoked = bundle_revocation::load_revocations(&dir).context(RefreshError::Unavailable)?;
    let mut held_back = Ok(());
    for app in app_install::list_installed_apps(&dir)
        .context(RefreshError::Unavailable)?
        .into_iter()
        .filter(|a| a.publisher_did == publisher_did)
    {
        let mut apps = catalog.entries.iter().filter(|e| e.is_app());
        let Some(entry) = apps.find(|e| e.name == app.app_name) else {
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
        Box::pin(load_version(
            runtime, &dir, &catalog, entry, &places, &revoked,
        ))
        .await?;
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
    refresh_services(runtime, &dir, (publisher_did, &places), &catalog, &cursor).await?;
    held_back?;
    Ok(catalog.sequence)
}

/// Newer versions of this publisher's services that are here. One that asks for
/// nothing more takes over by itself, and any other waits for the owner.
async fn refresh_services(
    runtime: &Runtime,
    dir: &Path,
    (publisher_did, places): (&str, &[Origin<'_>]),
    catalog: &AppCatalogPayload,
    cursor: &Cursor,
) -> Result<()> {
    use crate::outside_services::{self as services, kept};
    let here = kept::here(dir).context(RefreshError::Unavailable)?;
    let remembered = kept::remembered(dir).context(RefreshError::Unavailable)?;
    for (name, bundles) in here {
        // One that is changing to its new version now has the next refresh.
        if bundles.publisher_did != publisher_did || bundles.is_changing() {
            continue;
        }
        let word = services::told_name(&name).map(|(_, word)| word);
        let mut offered = catalog.entries.iter().filter(|e| e.is_service());
        let Some(entry) = offered.find(|e| Some(e.name.as_str()) == word) else {
            continue;
        };
        let declined = remembered
            .get(&name)
            .and_then(|it| it.declined_cid.as_ref());
        if bundles.all.contains(&entry.bundle_cid) || declined == Some(&entry.bundle_cid) {
            continue;
        }
        let Some(newest) = bundles.waiting.as_ref().or(bundles.active.as_ref()) else {
            continue;
        };
        let newest = services::stored(dir, newest, publisher_did).context(RefreshError::Stage)?;
        let older = |version: &str| compare_release_versions(version, &entry.version);
        if let Some(known) = newest {
            if !older(&known.version)?.is_gt() {
                continue;
            }
        }
        ensure!(
            entry.requires_cids.is_empty()
                && entry.archive_size <= BUNDLE_WALK_BUDGET.max_total_bytes * 2
                && entry.archive_path == format!("service-{}.tar.gz", entry.archive_sha256),
            RefreshError::Stage
        );
        let size = carrier::FileSize::Exact(entry.archive_size);
        let file = fetch(dir, places, &entry.archive_path, size).await?;
        // A newer refresh may have completed while this one downloaded.
        let (_lock, _) = lock_cursor(dir, cursor.clone()).await?;
        Box::pin(stage(runtime, dir, publisher_did, entry, file))
            .await
            .context(RefreshError::Stage)?;
    }
    Ok(())
}

/// Load this version and what it needs of the catalog's apps. None of it runs or
/// is installed by this.
async fn load_version(
    runtime: &Runtime,
    dir: &Path,
    catalog: &AppCatalogPayload,
    entry: &CatalogAppEntry,
    places: &[Origin<'_>],
    revoked: &bundle_revocation::RevocationSet,
) -> Result<()> {
    let publisher_did = &catalog.publisher_did;
    let mut order = Vec::new();
    stage_order(dir, catalog, entry, &mut order, 1).context(RefreshError::Stage)?;
    for item in order {
        if item.bundle_cid != entry.bundle_cid
            && pin_already_staged(runtime, dir, &item.bundle_cid)
                .await
                .context(RefreshError::Stage)?
        {
            continue;
        }
        admission::check_bundle_not_revoked(revoked, &item.bundle_cid, publisher_did)?;
        let size = carrier::FileSize::Exact(item.archive_size);
        let file = fetch(dir, places, &item.archive_path, size).await?;
        Box::pin(stage(runtime, dir, publisher_did, item, file))
            .await
            .context(RefreshError::Stage)?;
    }
    Ok(())
}

/// An owner pressed Update for exactly this version of an installed app. Home
/// reads the publisher's list again, and installs this version or nothing. One
/// that wants more rights waits for the owner's second answer.
pub(crate) async fn load_update(
    runtime: &Runtime,
    dir: &Path,
    app: &app_install::InstalledAppRecord,
    cid: &str,
    mut places: Vec<Origin<'_>>,
) -> Result<app_install::InstalledAppRecord> {
    let did = &app.publisher_did;
    let learned = Box::pin(learn_withdrawals(runtime, dir, did, &mut places));
    let (catalog, cursor) = learned.await?;
    let revoked = bundle_revocation::load_revocations(dir).context(RefreshError::Unavailable)?;
    let withdrawn = revoked.contains_key(&(did.clone(), cid.into()));
    ensure!(!withdrawn, app_install::VERSION_WITHDRAWN);
    let mut apps = catalog.entries.iter().filter(|e| e.is_app());
    let entry = apps.find(|e| e.name == app.app_name && e.bundle_cid == cid);
    let entry = entry.context(app_install::OTHER_VERSION)?;
    let elsewhere = pins_elsewhere(&catalog, entry);
    ensure!(
        app_install::only_apps(dir, &elsewhere, true)?,
        app_install::NEEDS_HELPER
    );
    Box::pin(load_version(
        runtime, dir, &catalog, entry, &places, &revoked,
    ))
    .await?;
    // A newer list may have arrived while this one's app loaded.
    let (_lock, _) = lock_cursor(dir, cursor).await?;
    Box::pin(app_install::update_installed_app(
        runtime,
        dir,
        cid,
        app.install_number,
    ))
    .await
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
