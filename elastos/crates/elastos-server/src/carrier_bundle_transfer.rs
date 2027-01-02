use std::collections::{BTreeMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Read as _;
use std::path::Path;
use std::str::FromStr;
use std::sync::Mutex;

use anyhow::{bail, ensure, Context, Result};
use elastos_bundle_identity::{Budget, CheckedBundle, LabCid, MANIFEST_FILE};
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
use tokio::sync::oneshot;

use super::file_transfer::IDLE_TIMEOUT;
use crate::bundle_admission::{BUNDLE_WALK_BUDGET, MAX_SIGNATURE_FILE_BYTES};
use crate::stage_cmd::staged_bundle;

const STORE_SCHEMA: &str = "elastos.marketplace.published-capsules/v1";
const STORE: &str = "marketplace-published-capsules.json";
const CHUNK_SIZE: usize = 64 * 1024;
const MAX_PUBLISHED: usize = 64;
const STAGING_BUDGET: Budget = Budget {
    max_entries: 4_096,
    ..BUNDLE_WALK_BUDGET
};
// Portable paths need no JSON escapes. Allow framing, size digits and one detached signature.
const HEADER_LIMIT: usize =
    128 + (STAGING_BUDGET.max_entries + 1) * (STAGING_BUDGET.max_path_bytes + 64);

pub(super) struct PublishedCapsuleStore {
    cids: Vec<String>,
}

impl PublishedCapsuleStore {
    pub(super) fn load(data_dir: &Path) -> Result<Self> {
        let file = match open_local(&data_dir.join(STORE), LocalOpen::Index) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self { cids: Vec::new() });
            }
            Err(error) => return Err(error).context("published capsule store"),
        };
        let bytes = read_limited(file, 16_384, "published capsule store")?;
        let parsed: serde_json::Value = serde_json::from_slice(&bytes)?;
        let Some(bundles) = parsed["bundles"]
            .as_array()
            .filter(|_| parsed["schema"] == STORE_SCHEMA)
        else {
            bail!("published capsule store is not usable");
        };
        if bundles.len() > MAX_PUBLISHED {
            bail!("published capsule store is not usable");
        }
        let mut cids = Vec::new();
        for row in bundles {
            let Some(cid) = row["cid"].as_str() else {
                bail!("published capsule store is not usable");
            };
            ensure!(
                cid.parse::<LabCid>().is_ok(),
                "published capsule store contains an invalid CID"
            );
            cids.push(cid.to_string());
        }
        Ok(Self { cids })
    }

    /// What [`Self::record`] would refuse about this app, before it is stored.
    pub(crate) fn has_room_for(data_dir: &Path, bundle: &CheckedBundle) -> Result<()> {
        check_paths(bundle)?;
        let name = app_name(bundle);
        Self::load(data_dir)?.offer_in_place(data_dir, bundle.cid().to_string(), name)
    }

    /// Take a withdrawn app off the list, so that its place is free.
    pub(crate) fn remove(data_dir: &Path, cid: &LabCid) -> Result<()> {
        let cid = cid.to_string();
        // A list that Home cannot read offers nothing, and stops no withdrawal.
        if !Self::load(data_dir).is_ok_and(|store| store.cids.contains(&cid)) {
            return Ok(());
        }
        Self::edit(data_dir, |store| {
            store.cids.retain(|other| *other != cid);
            Ok(())
        })
    }

    pub(crate) fn record(data_dir: &Path, cid: &LabCid) -> Result<()> {
        snapshot(data_dir, cid)?;
        let cid = cid.to_string();
        let name = notice(data_dir, &cid).map(|offer| offer.payload.name);
        Self::edit(data_dir, |store| store.offer_in_place(data_dir, cid, name))
    }

    /// An app has one place: a version that is offered takes the place of the
    /// version before it, so Home never offers that one again by itself.
    fn offer_in_place(&mut self, data_dir: &Path, cid: String, name: Option<String>) -> Result<()> {
        if let Some(name) = name {
            self.cids.retain(|other| {
                *other == cid || notice(data_dir, other).is_none_or(|n| n.payload.name != name)
            });
        }
        if !self.cids.contains(&cid) {
            if self.cids.len() >= MAX_PUBLISHED {
                let Some(place) = spare_place(data_dir, &self.cids) else {
                    bail!("published capsule store is full");
                };
                self.cids.remove(place);
            }
            self.cids.push(cid);
        }
        Ok(())
    }

    fn edit(data_dir: &Path, change: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        use crate::auth_state_files::{home_mutex, HomeMutexes};
        static LOCKS: HomeMutexes = HomeMutexes::new();
        // Order: Home mutex, then its file lock (2 s). Only the index update is serialized.
        let _guard = home_mutex(&LOCKS, data_dir)
            .lock()
            .map_err(|_| anyhow::anyhow!("published capsule writer unavailable"))?;
        let file = open_local(
            &data_dir.join(STORE).with_extension("json.lock"),
            LocalOpen::Lock,
        )
        .context("published capsule lock is not usable")?;
        ensure!(
            file.metadata()?.is_file(),
            "published capsule lock is not usable"
        );
        let _lock =
            crate::host_lock::FileLock::exclusive_within(file, std::time::Duration::from_secs(2))
                .context("published capsule store is busy")?;
        let mut store = Self::load(data_dir)?;
        change(&mut store)?;
        write_store(data_dir, &store)
    }
}

fn app_name(bundle: &CheckedBundle) -> Option<String> {
    let manifest = bundle.entry(MANIFEST_FILE)?;
    let manifest: serde_json::Value = serde_json::from_slice(manifest).ok()?;
    Some(manifest["name"].as_str()?.to_owned())
}

/// What this Home says to others about an app that it stored.
fn notice(home: &Path, id: &str) -> Option<super::CapsuleAnnouncementV1> {
    let path = home.join(format!("marketplace-published/{id}.notice"));
    let file = open_local(&path, LocalOpen::Pinned).ok()?;
    let bytes = read_limited(file, 65536, "announcement").ok()?;
    let notice: super::CapsuleAnnouncementV1 = serde_json::from_slice(&bytes).ok()?;
    (notice.payload.bundle_cid == id).then_some(notice)
}

enum LocalOpen {
    Index,
    Lock,
    Pinned,
}

#[cfg(any(windows, test))]
impl LocalOpen {
    fn share_mode(&self) -> u32 {
        // Only index readers share DELETE so a publisher can replace the file.
        match self {
            Self::Index => 7,
            Self::Lock | Self::Pinned => 3,
        }
    }
}

fn open_local(path: &Path, kind: LocalOpen) -> std::io::Result<File> {
    let lock = matches!(kind, LocalOpen::Lock);
    let mut options = OpenOptions::new();
    options.read(true).write(lock).create(lock);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        // Open reparse points themselves. While a directory is open, deny rename/delete.
        let file = options
            .custom_flags(0x00200000 | 0x02000000)
            .share_mode(kind.share_mode())
            .open(path)?;
        if file.metadata()?.file_attributes() & 0x400 != 0 {
            return Err(std::io::Error::other("published path is a reparse point"));
        }
        Ok(file)
    }
    #[cfg(not(windows))]
    options.open(path)
}

fn read_limited(file: File, limit: u64, label: &str) -> Result<Vec<u8>> {
    ensure!(file.metadata()?.is_file(), "{label} must be a regular file");
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "{label} is too large");
    Ok(bytes)
}

fn snapshot(data_dir: &Path, cid: &LabCid) -> Result<(CheckedBundle, Vec<u8>)> {
    let root = data_dir.join("marketplace-published");
    let handle = open_local(&root, LocalOpen::Pinned).context("published folder is not usable")?;
    ensure!(
        handle.metadata()?.is_dir(),
        "published folder is not a directory"
    );
    // The identity walker accepts a path. Keep both child lookups anchored to this open folder.
    #[cfg(target_os = "linux")]
    let root = {
        use std::os::fd::AsRawFd;
        std::path::PathBuf::from(format!("/proc/self/fd/{}", handle.as_raw_fd()))
    };
    #[cfg(target_os = "macos")]
    let root = {
        use std::os::unix::fs::MetadataExt;
        let meta = handle.metadata()?;
        std::path::PathBuf::from(format!("/.vol/{}/{}", meta.dev(), meta.ino()))
    };
    let sig = open_local(&root.join(format!("{cid}.sig.json")), LocalOpen::Pinned)
        .context("published signature is not usable")?;
    let signature = read_limited(sig, MAX_SIGNATURE_FILE_BYTES, "published signature")?;
    let bundle = staged_bundle(&root.join(cid.to_string()))?;
    ensure!(
        bundle.cid() == *cid,
        "published slot does not match its CID"
    );
    check_paths(&bundle)?;
    Ok((bundle, signature))
}

fn check_paths(bundle: &CheckedBundle) -> Result<()> {
    ensure!(
        bundle.entries().iter().all(|e| safe_rel_path(&e.path)),
        "published bundle path is not allowed"
    );
    Ok(())
}

// One transfer per authenticated sender and four checked snapshots per process.
// The worker owns the permit even when its awaiting request is cancelled.
enum Transfer {
    Sending,
    Draining,
    Waiting(oneshot::Sender<ServeSlot>),
}
type Pool = Mutex<BTreeMap<String, Transfer>>;
static ACTIVE: Pool = Mutex::new(BTreeMap::new());
#[cfg(test)]
fn serving(peer: &str) -> bool {
    ACTIVE.lock().unwrap().contains_key(peer)
}

pub(super) struct ServeSlot(&'static Pool, String);

impl ServeSlot {
    async fn acquire(pool: &'static Pool, peer: &str) -> Option<Self> {
        let wait = {
            let mut active = pool.lock().ok()?;
            let full = active.len() >= 4;
            match active.get_mut(peer) {
                None if !full => {
                    active.insert(peer.to_owned(), Transfer::Sending);
                    return Some(Self(pool, peer.to_owned()));
                }
                Some(state @ Transfer::Draining) => {
                    let (tx, rx) = oneshot::channel();
                    *state = Transfer::Waiting(tx);
                    rx
                }
                _ => return None,
            }
        };
        // EOF can precede the FIN acknowledgement. One successor waits up to 500 ms,
        // outside the mutex and within the client's 30 s header deadline.
        tokio::time::timeout(std::time::Duration::from_millis(500), wait)
            .await
            .ok()?
            .ok()
    }
}
impl Drop for ServeSlot {
    fn drop(&mut self) {
        let mut active = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(Transfer::Waiting(tx)) = active.remove(&self.1) {
            active.insert(self.1.clone(), Transfer::Sending);
            // A cancelled receiver drops the handed-off slot here. Unlock first.
            drop(active);
            let _ = tx.send(Self(self.0, self.1.clone()));
        }
    }
}

pub(super) async fn serve_published_bundle<S: AsyncWrite + Unpin>(
    send: &mut S,
    data_dir: &Path,
    peer: &str,
    request: &serde_json::Value,
) -> Result<Option<ServeSlot>> {
    serve_in_pool(&ACTIVE, send, data_dir, peer, request).await
}

async fn serve_in_pool<S: AsyncWrite + Unpin>(
    pool: &'static Pool,
    send: &mut S,
    data_dir: &Path,
    peer: &str,
    request: &serde_json::Value,
) -> Result<Option<ServeSlot>> {
    let Ok(cid) = LabCid::from_str(request["cid"].as_str().unwrap_or("")) else {
        return refuse(send, "invalid_cid").await;
    };
    let Some(slot) = ServeSlot::acquire(pool, peer).await else {
        return refuse(send, "publisher_busy").await;
    };
    let data = data_dir.to_owned();
    let prepared = tokio::task::spawn_blocking(move || {
        if !available_for_download(&data, &cid.to_string()) {
            return None;
        }
        Some((slot, snapshot(&data, &cid).ok()?))
    })
    .await?;
    let Some((slot, (bundle, signature))) = prepared else {
        return refuse(send, "not_published").await;
    };
    let sig_name = format!("{cid}.sig.json");
    let mut files: Vec<_> = bundle
        .entries()
        .iter()
        .map(|e| (e.path.as_str(), e.content.as_slice()))
        .collect();
    files.push((&sig_name, &signature));
    files.sort_unstable_by_key(|(path, _)| *path);
    write_bundle(send, &cid, &files).await?;
    pool.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(slot.1.clone(), Transfer::Draining);
    Ok(Some(slot))
}

pub(super) async fn fetch_from_peer(
    conn: &iroh::endpoint::Connection,
    cid: &str,
) -> Result<tempfile::TempDir> {
    let asked = LabCid::from_str(cid).map_err(|error| anyhow::anyhow!("{error}"))?;
    let (mut send, mut recv) = tokio::time::timeout(IDLE_TIMEOUT, conn.open_bi())
        .await
        .context("published bundle stream deadline")??;
    let mut request = serde_json::to_vec(&serde_json::json!({
        "op": "capsule_bundle_fetch",
        "cid": asked.to_string(),
    }))?;
    request.push(b'\n');
    tokio::time::timeout(IDLE_TIMEOUT, send.write_all(&request))
        .await
        .context("published bundle request deadline")??;
    send.finish()?;
    receive_published_bundle(&mut recv, &asked).await
}

#[derive(Debug, serde::Deserialize)]
struct Header {
    ok: bool,
    #[serde(default)]
    error: String,
    #[serde(default)]
    cid: String,
    #[serde(default)]
    files: Vec<Part>,
}

#[derive(Debug, serde::Deserialize)]
struct Part {
    path: String,
    size: u64,
}

fn validate_manifest(header: &Header, asked: &LabCid, sig_name: &str) -> Result<()> {
    if !header.ok {
        bail!(
            "{}",
            match header.error.as_str() {
                "publisher_busy" => "publisher_busy",
                "invalid_cid" => "invalid_cid",
                "not_published" => "not_published",
                _ => "published bundle request was refused",
            }
        );
    }
    let files = &header.files;
    if header.cid != asked.to_string()
        || files.is_empty()
        || files.len() > STAGING_BUDGET.max_entries + 1
    {
        bail!("published bundle header is not usable");
    }
    let mut paths = HashSet::new();
    let mut folders = HashSet::new();
    let mut total = 0_u64;
    for Part { path, size } in files {
        ensure!(safe_rel_path(path), "published bundle path is not allowed");
        ensure!(
            paths.insert(path.as_str()),
            "published bundle paths conflict"
        );
        if path == sig_name {
            ensure!(
                *size <= MAX_SIGNATURE_FILE_BYTES,
                "published signature exceeds its cap"
            );
        } else {
            total = total.saturating_add(*size);
            ensure!(
                total <= STAGING_BUDGET.max_total_bytes,
                "published bundle exceeds the staging budget"
            );
            for (i, _) in path.match_indices('/') {
                folders.insert(&path[..i]);
            }
        }
        ensure!(
            paths.len() + folders.len() <= STAGING_BUDGET.max_entries + 1,
            "published bundle exceeds the staging budget"
        );
    }
    ensure!(
        paths.is_disjoint(&folders),
        "published bundle paths conflict"
    );
    ensure!(
        paths.contains(sig_name),
        "published bundle signature is missing"
    );
    ensure!(paths.len() > 1, "published bundle has no files");
    Ok(())
}

async fn receive_published_bundle<R: AsyncRead + Unpin>(
    recv: &mut R,
    asked: &LabCid,
) -> Result<tempfile::TempDir> {
    let mut recv = BufReader::new(recv);
    let header = read_header(&mut recv).await?;
    let sig_name = format!("{asked}.sig.json");
    validate_manifest(&header, asked, &sig_name)?;
    let temp = tempfile::tempdir()?;
    let bundle_dir = temp.path().join("bundle");
    let mut chunk = vec![0; CHUNK_SIZE];
    for Part { path, mut size } in header.files {
        let dest = if path == sig_name {
            temp.path().join(&sig_name)
        } else {
            let dest = bundle_dir.join(path);
            tokio::fs::create_dir_all(
                dest.parent()
                    .context("published bundle parent is missing")?,
            )
            .await?;
            dest
        };
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)
            .await?;
        while size > 0 {
            let n = size.min(chunk.len() as u64) as usize;
            let n = idle_io(recv.read(&mut chunk[..n])).await?;
            ensure!(n != 0, "published bundle was truncated");
            file.write_all(&chunk[..n]).await?;
            size -= n as u64;
        }
        file.flush().await?;
    }
    let mut extra = [0_u8; 1];
    if idle_io(recv.read(&mut extra)).await? != 0 {
        bail!("published bundle has extra bytes");
    }
    let asked = *asked;
    tokio::task::spawn_blocking(move || {
        let walked = staged_bundle(&bundle_dir)?;
        if walked.cid() != asked {
            bail!(FETCHED_OTHER_FILES);
        }
        Ok(temp)
    })
    .await?
}

/// The publisher's Home sent other files than the ones it was asked for.
pub(crate) const FETCHED_OTHER_FILES: &str = "fetched bundle CID mismatch";

fn safe_rel_path(path: &str) -> bool {
    path.len() <= STAGING_BUDGET.max_path_bytes
        && path.split('/').count() <= STAGING_BUDGET.max_depth
        && !path
            .chars()
            .any(|c| c.is_control() || r#"<>:"\|?*"#.contains(c))
        && path.split('/').all(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or_default()
                .trim_end()
                .to_ascii_uppercase();
            !part.is_empty()
                && part.len() <= 255
                && !part.ends_with([' ', '.'])
                && !matches!(
                    stem.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                && !stem
                    .strip_prefix("COM")
                    .or_else(|| stem.strip_prefix("LPT"))
                    .is_some_and(|digit| {
                        matches!(
                            digit,
                            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                        )
                    })
        })
}

async fn write_bundle<S: AsyncWrite + Unpin>(
    send: &mut S,
    cid: &LabCid,
    files: &[(&str, &[u8])],
) -> Result<()> {
    let listed: Vec<serde_json::Value> = files
        .iter()
        .map(|(path, bytes)| serde_json::json!({ "path": path, "size": bytes.len() }))
        .collect();
    write_json(
        send,
        &serde_json::json!({ "ok": true, "cid": cid.to_string(), "files": listed }),
    )
    .await?;
    for (_, bytes) in files {
        for chunk in bytes.chunks(CHUNK_SIZE) {
            idle_io(send.write_all(chunk)).await?;
        }
    }
    idle_io(send.flush()).await
}

async fn refuse<S: AsyncWrite + Unpin>(send: &mut S, error: &str) -> Result<Option<ServeSlot>> {
    write_json(send, &serde_json::json!({ "ok": false, "error": error })).await?;
    idle_io(send.flush()).await?;
    Ok(None)
}

async fn write_json<S: AsyncWrite + Unpin>(send: &mut S, value: &serde_json::Value) -> Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    idle_io(send.write_all(&line)).await
}

async fn read_header<R: AsyncBufRead + Unpin>(recv: &mut R) -> Result<Header> {
    let mut line = Vec::new();
    tokio::time::timeout(
        IDLE_TIMEOUT,
        recv.take(HEADER_LIMIT as u64 + 1)
            .read_until(b'\n', &mut line),
    )
    .await
    .context("published bundle header deadline")??;
    ensure!(
        line.len() <= HEADER_LIMIT,
        "published bundle header is too large"
    );
    ensure!(
        line.last() == Some(&b'\n'),
        "published bundle header was truncated"
    );
    serde_json::from_slice(&line).context("published bundle header is not usable")
}

fn write_store(data_dir: &Path, store: &PublishedCapsuleStore) -> Result<()> {
    let path = data_dir.join(STORE);
    let bundles: Vec<serde_json::Value> = store
        .cids
        .iter()
        .map(|cid| serde_json::json!({ "cid": cid }))
        .collect();
    let body = serde_json::json!({ "schema": STORE_SCHEMA, "bundles": bundles });
    let mut tmp = tempfile::NamedTempFile::new_in(data_dir)?;
    serde_json::to_writer_pretty(&mut tmp, &body)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path)?;
    #[cfg(unix)]
    crate::auth_state_files::sync_parent_directory(&path)
        .context("published index replaced but directory sync failed")?;
    Ok(())
}

async fn idle_io<T>(future: impl std::future::Future<Output = std::io::Result<T>>) -> Result<T> {
    tokio::time::timeout(IDLE_TIMEOUT, future)
        .await
        .context("published bundle idle deadline")?
        .map_err(Into::into)
}

/// An update replaces the listing, but current apps can still pin the old bytes.
/// Withdrawal removes the notice. A pin only lasts as long as its direct offer.
fn available_for_download(home: &Path, cid: &str) -> bool {
    use crate::marketplace_capsule_discovery::verify_notice;
    let current = offered(home);
    if current.iter().any(|id| id == cid) {
        return true;
    }
    let Some(part) = notice(home, cid) else {
        return false;
    };
    newest(notices(home, &current).into_iter())
        .iter()
        .any(|app| {
            app.publisher_did() == part.publisher_did()
                && app
                    .payload
                    .dependencies
                    .iter()
                    .any(|(name, pin)| pin == cid && *name == part.payload.name)
                && verify_notice(app).is_ok()
                && verify_notice(&part).is_ok()
        })
}

/// The apps this Home offers now, by content ID.
pub(crate) fn offered(home: &Path) -> Vec<String> {
    let mut cids = PublishedCapsuleStore::load(home).map_or_else(|_| vec![], |store| store.cids);
    cids.retain(|id| {
        home.join(format!("marketplace-published/{id}.notice"))
            .is_file()
    });
    cids
}

// Announce again only this Home's own signed notices whose app is still in the
// bounded publication index, dated today so they are not dropped as old. Beside
// them stands what has been announced now. A locked Home cannot sign them, so it
// has announced nothing, and they go out soon after it is open.
pub(super) fn restore(
    home: &Path,
    offered: Vec<String>,
) -> (Vec<super::CapsuleAnnouncementV1>, Vec<String>) {
    use crate::marketplace_capsule_discovery::*;
    let store = PublishedCapsuleStore::load(home);
    let Some(store) = store.ok().filter(|store| !store.cids.is_empty()) else {
        return (vec![], offered);
    };
    let Ok(key) = crate::publisher_key::publisher_signer(home) else {
        return (vec![], vec![]);
    };
    let renewed = notices(home, &store.cids).into_iter();
    let renewed = newest(renewed.filter_map(|n| renew_notice(&key, n).ok()));
    (renewed, offered)
}

/// The names of the apps this Home offers now.
pub(crate) fn offered_names(home: &Path) -> Vec<String> {
    let cids = offered(home);
    let apps = newest(notices(home, &cids).into_iter()).into_iter();
    apps.map(|n| n.payload.name).collect()
}

/// The place that a full list gives to another app. An earlier release of Home
/// kept withdrawn apps and replaced versions on the list: the place of a
/// withdrawn one goes first, then that of the oldest replaced one. Its files stay.
fn spare_place(home: &Path, cids: &[String]) -> Option<usize> {
    let withdrawn = crate::app_catalog::withdrawn_ids(home).unwrap_or_default();
    let kept = notices(home, cids);
    let id = |n: &super::CapsuleAnnouncementV1| n.payload.bundle_cid.clone();
    let mut replaced: HashSet<_> = kept.iter().map(id).collect();
    for current in newest(kept.into_iter()) {
        replaced.remove(&current.payload.bundle_cid);
    }
    let first = |spare: &HashSet<String>| cids.iter().position(|cid| spare.contains(cid));
    first(&withdrawn).or_else(|| first(&replaced))
}

/// The kept notices of these apps. One that cannot be read is left out.
fn notices(home: &Path, cids: &[String]) -> Vec<super::CapsuleAnnouncementV1> {
    cids.iter().filter_map(|id| notice(home, id)).collect()
}

/// Only the newest version of an app, or an old one could take its place.
fn newest(
    notices: impl Iterator<Item = super::CapsuleAnnouncementV1>,
) -> Vec<super::CapsuleAnnouncementV1> {
    let mut newest: Vec<super::CapsuleAnnouncementV1> = Vec::new();
    for notice in notices {
        let offer = &notice.payload;
        match newest.iter_mut().find(|n| n.payload.name == offer.name) {
            Some(old) => {
                let order =
                    crate::update::compare_release_versions(&old.payload.version, &offer.version);
                if order.is_ok_and(|order| order.is_gt()) {
                    *old = notice;
                }
            }
            None => newest.push(notice),
        }
    }
    newest
}

#[cfg(test)]
mod tests {
    use super::super::tests::write_published_fixture;
    use super::*;
    use serde_json::json;
    use std::fs;

    fn slot(home: &Path, name: &str, payload: &[u8]) -> LabCid {
        let cid = write_published_fixture(home, name, payload);
        let root = home.join("marketplace-published");
        fs::create_dir_all(&root).unwrap();
        fs::rename(home.join(format!("staging-{name}")), root.join(&cid)).unwrap();
        fs::write(root.join(format!("{cid}.sig.json")), b"sig").unwrap();
        fs::write(root.join(format!("{cid}.notice")), b"{}").unwrap();
        cid.parse().unwrap()
    }

    #[test]
    fn portable_bundle_paths() {
        for path in [
            "C:/file",
            "c:file",
            "x/a:b",
            "d\\a",
            "/file",
            "",
            "a//b",
            "a/.",
            "../b",
            "a/../b",
            "[::1]",
            "x\0y",
            "foo/.. ",
            "CON.txt",
            "a?b",
            "x/",
            "a.",
            "b ",
            "lPt9.txt",
            "coM¹",
            "NUL .json",
            "a|b",
            "aux",
            "d/PrN",
            "a<",
            "a*",
            "a\n",
            &"x".repeat(256),
        ] {
            assert!(!safe_rel_path(path), "{path:?}");
        }
        for path in [
            "ABC/Files",
            "MiXeD/camelCase",
            "my files/#😀.txt",
            "COM10",
            "auxiliary",
            &"x".repeat(255),
            &("a/".repeat(15) + "b"),
        ] {
            assert!(safe_rel_path(path), "{path:?}");
        }
        assert!(!safe_rel_path(&"x".repeat(1025)));
        let prefix = ("a".repeat(200) + "/").repeat(5);
        assert!(safe_rel_path(&(prefix.clone() + &"b".repeat(19))));
        assert!(!safe_rel_path(&(prefix + &"b".repeat(20))));
        assert!(!safe_rel_path(&("a/".repeat(16) + "b")));
    }

    #[tokio::test]
    async fn receiver_checks_manifest_before_reading_body() {
        let home = tempfile::tempdir().unwrap();
        let cid = slot(home.path(), "test", b"x");
        let sig = json!({"path":format!("{cid}.sig.json"),"size":3});
        let file = json!({"path":"x","size":1});
        for (files, expected) in [
            (
                json!([file,{"path":"C:/bad","size":0},sig]),
                "published bundle path is not allowed",
            ),
            (
                json!([file,{"path":"../bad","size":0},sig]),
                "published bundle path is not allowed",
            ),
            (json!([file, file, sig]), "published bundle paths conflict"),
            (
                json!([file,{"path":"x/y","size":0},sig]),
                "published bundle paths conflict",
            ),
            (
                json!([{"path":"x/y","size":0},file,sig]),
                "published bundle paths conflict",
            ),
            (
                json!([file,{"path":"other","size":67108864},sig]),
                "published bundle exceeds the staging budget",
            ),
            (json!([file, sig, sig]), "published bundle paths conflict"),
            (json!([file]), "published bundle signature is missing"),
            (json!([sig]), "published bundle has no files"),
            (
                json!([{"path":"x","size":67108865},sig]),
                "published bundle exceeds the staging budget",
            ),
            (
                json!([file,{"path":format!("{cid}.sig.json"),"size":4097}]),
                "published signature exceeds its cap",
            ),
            (
                json!([{"path":"x","size":u64::MAX},sig]),
                "published bundle exceeds the staging budget",
            ),
        ] {
            let line = format!(
                "{}\n",
                json!({"ok":true,"cid":cid.to_string(),"files":files})
            );
            assert_eq!(
                receive_published_bundle(&mut line.as_bytes(), &cid)
                    .await
                    .unwrap_err()
                    .to_string(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn full_staging_manifest_fits_the_header() {
        let files: Vec<_> = (0..4096)
            .map(|i| json!({"path":format!("entry-{i}"),"size":0}))
            .collect();
        let line = format!("{}\n", json!({"ok":true,"files":files}));
        assert!(line.len() > 65536);
        assert!(read_header(&mut tokio::io::BufReader::new(line.as_bytes()))
            .await
            .is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn header_deadline_does_not_restart_for_each_byte() {
        let (mut tx, rx) = tokio::io::duplex(128);
        let mut reader = tokio::io::BufReader::new(rx);
        let drip = async {
            for part in ["{", " ", "}\n"] {
                if tx.write_all(part.as_bytes()).await.is_err() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            }
        };
        let (result, _) = tokio::join!(read_header(&mut reader), drip);
        assert_eq!(
            result.unwrap_err().to_string(),
            "published bundle header deadline"
        );
    }

    #[test]
    fn concurrent_publications_preserve_each_cid() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let cids: Vec<_> = (0..8)
            .map(|i| slot(root, &format!("test{i}"), b"x"))
            .collect();
        let barrier = std::sync::Barrier::new(cids.len());
        std::thread::scope(|scope| {
            for cid in &cids {
                scope.spawn(|| {
                    barrier.wait();
                    PublishedCapsuleStore::record(root, cid).unwrap();
                });
            }
        });
        let store = PublishedCapsuleStore::load(root).unwrap();
        assert!(cids.iter().all(|cid| store.cids.contains(&cid.to_string())));
    }

    /// The lock covers the key that signs the notices. A locked Home announces
    /// nothing and does not note that it has, so its apps are back at the unlock
    /// and not a quarter of an hour later.
    #[cfg(all(unix, feature = "passphrase-unlock"))]
    #[test]
    fn a_maker_offers_apps_again_as_soon_as_home_is_open() {
        use crate::marketplace_capsule_publish as market;
        let (_temp, home) = crate::home_secrets::tests::home();
        let work = tempfile::tempdir().unwrap();
        let app = market::tests::built_from_init(work.path(), "notes").unwrap();
        crate::home_secrets::tests::unlock(&home, "test Home passphrase");
        let holder = crate::publisher_key::open_publisher_key(&home).unwrap();
        let holder = holder.did().to_owned();
        market::publish_signed_third_party_bundle(&home, holder, &app).unwrap();
        let offer = offered(&home);
        assert_eq!(offer.len(), 1);
        crate::HomeKeyVault::lock(&home);
        let (notices, announced) = restore(&home, offer.clone());
        assert!(notices.is_empty() && announced != offer);
        crate::home_secrets::tests::unlock(&home, "test Home passphrase");
        let (notices, announced) = restore(&home, offer.clone());
        assert_eq!((notices.len(), &announced), (1, &offer));
        crate::HomeKeyVault::lock(&home);
    }

    #[test]
    fn a_withdrawn_app_gives_its_place_back() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let (kept, gone) = (slot(root, "kept", b"x"), slot(root, "gone", b"x"));
        for cid in [&kept, &gone] {
            PublishedCapsuleStore::record(root, cid).unwrap();
        }
        // The same withdrawal can come again.
        for _ in 0..2 {
            PublishedCapsuleStore::remove(root, &gone).unwrap();
            let left = PublishedCapsuleStore::load(root).unwrap().cids;
            assert_eq!(left, [kept.to_string()]);
        }
        // A Home that never offered an app gets no list from it.
        let other = tempfile::tempdir().unwrap();
        PublishedCapsuleStore::remove(other.path(), &gone).unwrap();
        assert!(fs::read_dir(other.path()).unwrap().next().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn publication_refuses_links_and_oversize_files() {
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let cid = slot(root, "test", b"x");
        PublishedCapsuleStore::record(root, &cid).unwrap();
        for path in [
            root.join("marketplace-published-capsules.json"),
            root.join("marketplace-published"),
            root.join("marketplace-published").join(cid.to_string()),
            root.join("marketplace-published")
                .join(format!("{cid}.sig.json")),
        ] {
            let moved = root.join("moved");
            fs::rename(&path, &moved).unwrap();
            symlink(&moved, &path).unwrap();
            assert!(
                PublishedCapsuleStore::record(root, &cid).is_err(),
                "{path:?}"
            );
            fs::remove_file(&path).unwrap();
            fs::rename(moved, path).unwrap();
        }
        fs::write(
            root.join("marketplace-published-capsules.json"),
            vec![b' '; 16385],
        )
        .unwrap();
        assert_eq!(
            PublishedCapsuleStore::load(root).err().unwrap().to_string(),
            "published capsule store is too large"
        );
    }

    #[test]
    fn store_checks_cids_and_preserves_the_previous_file() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let cid = slot(root, "test", b"x");
        let store = root.join("marketplace-published-capsules.json");
        let old = json!({"schema":STORE_SCHEMA,"bundles":[{"cid":"bad"}]}).to_string();
        fs::write(&store, &old).unwrap();
        assert_eq!(
            PublishedCapsuleStore::record(root, &cid)
                .unwrap_err()
                .to_string(),
            "published capsule store contains an invalid CID"
        );
        assert_eq!(fs::read_to_string(&store).unwrap(), old);
        let row = json!({"cid":cid.to_string()});
        fs::write(
            &store,
            json!({"schema":STORE_SCHEMA,"bundles":vec![row;65]}).to_string(),
        )
        .unwrap();
        assert_eq!(
            PublishedCapsuleStore::load(root).err().unwrap().to_string(),
            "published capsule store is not usable"
        );
    }

    #[cfg(unix)]
    #[test]
    fn publication_uses_private_files_and_a_regular_lock() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let cid = slot(root, "test", b"x");
        let store = root.join("marketplace-published-capsules.json");
        let lock = store.with_extension("json.lock");
        let other = root.join("other");
        fs::write(&other, b"safe").unwrap();
        symlink(&other, &lock).unwrap();
        assert_eq!(
            PublishedCapsuleStore::record(root, &cid)
                .unwrap_err()
                .to_string(),
            "published capsule lock is not usable"
        );
        assert!(!store.exists());
        fs::remove_file(lock).unwrap();
        symlink(&other, store.with_extension("json.tmp")).unwrap();
        PublishedCapsuleStore::record(root, &cid).unwrap();
        assert_eq!(fs::read(other).unwrap(), b"safe");
        assert_eq!(
            fs::metadata(store).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[tokio::test]
    async fn receiver_checks_entry_count_and_directory_budget() {
        let home = tempfile::tempdir().unwrap();
        let cid = slot(home.path(), "test", b"x");
        let mut files: Vec<_> = (0..4096)
            .map(|i| json!({"path":format!("dir/{i}"),"size":0}))
            .collect();
        files.push(json!({"path":format!("{cid}.sig.json"),"size":0}));
        for message in [
            "published bundle exceeds the staging budget",
            "published bundle header is not usable",
        ] {
            let line = format!(
                "{}\n",
                json!({"ok":true,"cid":cid.to_string(),"files":files})
            );
            assert_eq!(
                receive_published_bundle(&mut line.as_bytes(), &cid)
                    .await
                    .unwrap_err()
                    .to_string(),
                message
            );
            files.push(json!({"path":"extra","size":0}));
        }
    }

    #[tokio::test]
    async fn receiver_rejects_truncation_extra_bytes_and_tampering() {
        let home = tempfile::tempdir().unwrap();
        let mut payload = vec![42; CHUNK_SIZE];
        payload.extend_from_slice(b"abc");
        let cid = slot(home.path(), "test", &payload);
        PublishedCapsuleStore::record(home.path(), &cid).unwrap();
        let mut wire = Vec::new();
        serve_published_bundle(
            &mut wire,
            home.path(),
            "receipt",
            &json!({"cid":cid.to_string()}),
        )
        .await
        .unwrap();
        let temp = receive_published_bundle(&mut wire.as_slice(), &cid)
            .await
            .unwrap();
        assert_eq!(
            fs::read(temp.path().join("bundle/index.html")).unwrap(),
            payload
        );
        let mut extra = wire.clone();
        extra.push(0);
        let mut changed = wire.clone();
        let offset = wire.windows(3).rposition(|v| v == b"abc").unwrap();
        assert_eq!(&wire[offset..offset + 3], b"abc");
        changed[offset] = b'd';
        for (mut bytes, message) in [
            (&wire[..wire.len() - 1], "published bundle was truncated"),
            (&extra[..], "published bundle has extra bytes"),
            (&changed[..], "fetched bundle CID mismatch"),
        ] {
            assert_eq!(
                receive_published_bundle(&mut bytes, &cid)
                    .await
                    .unwrap_err()
                    .to_string(),
                message
            );
        }
        let header: serde_json::Value =
            serde_json::from_slice(wire.split(|b| *b == b'\n').next().unwrap()).unwrap();
        assert_eq!(header["files"][0]["path"], format!("{cid}.sig.json"));
        assert_eq!(header["files"][1]["path"], "capsule.json");
        assert_eq!(header["files"][2]["path"], "index.html");
    }

    #[tokio::test(start_paused = true)]
    async fn publisher_refuses_a_second_transfer_until_acknowledgement() {
        static POOL: Pool = Mutex::new(BTreeMap::new());
        let home = tempfile::tempdir().unwrap();
        let cid = slot(home.path(), "test", b"abc");
        PublishedCapsuleStore::record(home.path(), &cid).unwrap();
        let request = json!({"cid":cid.to_string()});
        let mut wire = Vec::new();
        {
            let _pending = serve_in_pool(
                &POOL,
                &mut tokio::io::sink(),
                home.path(),
                "waiting",
                &request,
            )
            .await
            .unwrap();
            let start = tokio::time::Instant::now();
            serve_in_pool(&POOL, &mut wire, home.path(), "waiting", &request)
                .await
                .unwrap();
            assert_eq!(start.elapsed(), std::time::Duration::from_millis(500));
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&wire).unwrap(),
                json!({"ok":false,"error":"publisher_busy"})
            );
        }
        wire.clear();
        serve_in_pool(&POOL, &mut wire, home.path(), "waiting", &request)
            .await
            .unwrap();
        assert!(wire.ends_with(b"abc"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn paid_app_pin_survives_an_update_only_while_needed() -> Result<()> {
        use crate::marketplace_capsule_publish::tests::{built_from_init, publish, version};
        static POOL: Pool = Mutex::new(BTreeMap::new());
        let (home, work) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let home = home.path().canonicalize()?;
        let tools = built_from_init(work.path(), "notes-tools")?;
        let first = publish(&home, &tools)?;
        let pin = first.bundle_cid();
        let app = built_from_init(work.path(), "notes")?;
        let file = app.join("capsule.json");
        let mut manifest: serde_json::Value = serde_json::from_slice(&fs::read(&file)?)?;
        manifest["requires"] = json!([{"kind":"capsule","name":"notes-tools","cid":pin}]);
        manifest["access"] = json!({"chain":"base-mainnet","contract":format!("0x{}", "ab".repeat(20)),"item_id":"7"});
        fs::write(file, manifest.to_string())?;
        let offer = publish(&home, &app)?;
        let next = publish(&home, &version(&tools, "9.0.0")?)?;
        assert_eq!(offered(&home), [offer.bundle_cid(), next.bundle_cid()]);
        let request = json!({"cid": pin});
        let mut wire = Vec::new();
        let slot = serve_in_pool(&POOL, &mut wire, &home, "buyer", &request).await?;
        assert!(slot.is_some(), "the buyer needs the original dependency");
        receive_published_bundle(&mut wire.as_slice(), &pin.parse()?).await?;
        drop(slot);
        crate::app_catalog::withdraw_app(&home, offer.bundle_cid(), "Ended", false)?;
        wire.clear();
        assert!(serve_in_pool(&POOL, &mut wire, &home, "buyer", &request)
            .await?
            .is_none());
        Ok(())
    }

    #[tokio::test]
    async fn bundle_dispatch_holds_only_successful_transfers_through_finish() {
        use super::super::tests::bundle_fetch_reply;
        let home = tempfile::tempdir().unwrap();
        let cid = slot(home.path(), "app", b"body");
        let refused = |file_ack: bool| {
            assert!(file_ack, "bundle acknowledgement must have a deadline");
            assert!(!serving("ack"));
        };
        bundle_fetch_reply(home.path(), &cid.to_string(), "ack", refused).await;
        PublishedCapsuleStore::record(home.path(), &cid).unwrap();
        bundle_fetch_reply(home.path(), &cid.to_string(), "ack", |file_ack| {
            assert!(file_ack, "bundle acknowledgement must have a deadline");
            assert!(serving("ack"));
        })
        .await;
        assert!(!serving("ack"));
        bundle_fetch_reply(home.path(), "invalid", "ack", refused).await;
    }

    #[tokio::test(start_paused = true)]
    async fn next_bundle_waits_for_the_previous_ack() {
        static POOL: Pool = Mutex::new(BTreeMap::new());
        let home = tempfile::tempdir().unwrap();
        let app = slot(home.path(), "app", b"first");
        let provider = slot(home.path(), "provider", b"second");
        PublishedCapsuleStore::record(home.path(), &app).unwrap();
        PublishedCapsuleStore::record(home.path(), &provider).unwrap();
        let mut wire = Vec::new();
        let first = serve_in_pool(
            &POOL,
            &mut wire,
            home.path(),
            "sequential",
            &json!({"cid":app.to_string()}),
        )
        .await
        .unwrap()
        .unwrap();
        let _app = receive_published_bundle(&mut wire.as_slice(), &app)
            .await
            .unwrap();
        wire.clear();
        let request = json!({"cid":provider.to_string()});
        {
            let next = serve_in_pool(&POOL, &mut wire, home.path(), "sequential", &request);
            tokio::pin!(next);
            tokio::select! {
                biased;
                _ = &mut next => panic!("follow-up did not wait for the first acknowledgement"),
                _ = tokio::task::yield_now() => {}
            }
            let mut third = Vec::new();
            let start = tokio::time::Instant::now();
            serve_in_pool(&POOL, &mut third, home.path(), "sequential", &request)
                .await
                .unwrap();
            assert_eq!(start.elapsed(), std::time::Duration::ZERO);
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&third).unwrap(),
                json!({"ok":false,"error":"publisher_busy"})
            );
            drop(first);
            let second = next.await.unwrap().unwrap();
            assert!(POOL.lock().unwrap().contains_key("sequential"));
            drop(second);
        }
        let fetched = receive_published_bundle(&mut wire.as_slice(), &provider)
            .await
            .unwrap();
        assert_eq!(
            fs::read(fetched.path().join("bundle/index.html")).unwrap(),
            b"second"
        );
        assert!(POOL.lock().unwrap().is_empty());
    }

    #[test]
    fn windows_only_index_readers_share_delete() {
        assert_eq!(LocalOpen::Index.share_mode(), 7);
        assert_eq!(LocalOpen::Lock.share_mode(), 3);
        assert_eq!(LocalOpen::Pinned.share_mode(), 3);
    }

    #[test]
    fn index_reader_survives_concurrent_replacement() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let one = slot(root, "one", b"first");
        let two = slot(root, "two", b"second");
        PublishedCapsuleStore::record(root, &one).unwrap();
        let old = open_local(&root.join(STORE), LocalOpen::Index).unwrap();
        PublishedCapsuleStore::record(root, &two).unwrap();
        let bytes = read_limited(old, 16_384, "old index").unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            json!({"schema": STORE_SCHEMA, "bundles":[{"cid":one.to_string()}]})
        );
        assert_eq!(
            PublishedCapsuleStore::load(root).unwrap().cids,
            [one.to_string(), two.to_string()]
        );
    }

    #[cfg(unix)]
    #[test]
    fn publication_reports_directory_sync_failure_after_rename() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let cid = slot(root, "one", b"x");
        let store = PublishedCapsuleStore {
            cids: vec![cid.to_string()],
        };
        // Allow replacement but deny opening the directory for sync.
        fs::set_permissions(root, fs::Permissions::from_mode(0o300)).unwrap();
        let can_read = File::open(root).is_ok();
        let result = write_store(root, &store);
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
        if can_read {
            // Privileged test users can still open and sync this directory.
            result.unwrap();
        } else {
            assert_eq!(
                result.unwrap_err().to_string(),
                "published index replaced but directory sync failed"
            );
        }
        assert_eq!(PublishedCapsuleStore::load(root).unwrap().cids, store.cids);
        PublishedCapsuleStore::record(root, &cid).unwrap();
    }

    #[tokio::test]
    async fn published_bundle_round_trip_over_loopback() {
        use super::super::{
            record_published_bundle, start_carrier_node_with_network,
            tests::shutdown_test_carrier_node, CarrierClient, CarrierNetworkPolicy,
            CarrierNodeNetwork,
        };
        let home = tempfile::tempdir().unwrap();
        let payload = vec![42; 65537];
        let cid = slot(home.path(), "test", &payload).to_string();
        record_published_bundle(home.path(), &cid).unwrap();
        let provider = slot(home.path(), "provider", b"provider").to_string();
        record_published_bundle(home.path(), &provider).unwrap();
        let (sk, did) = elastos_identity::derive_did(&[71; 32]);
        let node = start_carrier_node_with_network(
            &sk,
            &did,
            home.path().into(),
            None,
            CarrierNetworkPolicy {
                network: CarrierNodeNetwork::Isolated,
                relay: None,
                certificate: None,
                lan_discovery: false,
                module: None,
                #[cfg(unix)]
                same_computer: None,
            },
            Some(([127, 0, 0, 1], 0).into()),
            &[],
        )
        .await
        .unwrap();
        let address = iroh::EndpointAddr::new(node.endpoint.id())
            .with_ip_addr(node.endpoint.bound_sockets()[0]);
        let client = CarrierClient::connect_endpoint_addr_bound(
            address,
            5,
            Some(([127, 0, 0, 1], 0).into()),
        )
        .await
        .unwrap();
        let result = client.fetch_published_bundle_to_tempdir(&cid).await;
        let second = client.fetch_published_bundle_to_tempdir(&provider).await;
        client.close().await;
        shutdown_test_carrier_node(node).await;
        let temp = result.unwrap();
        assert_eq!(
            fs::read(second.unwrap().path().join("bundle/index.html")).unwrap(),
            b"provider"
        );
        assert_eq!(
            fs::read(temp.path().join("bundle/index.html")).unwrap(),
            payload
        );
        assert_eq!(
            fs::read(temp.path().join(format!("{cid}.sig.json"))).unwrap(),
            b"sig"
        );
    }

    #[tokio::test]
    async fn four_distinct_senders_fill_the_publisher() {
        static POOL: Pool = Mutex::new(BTreeMap::new());
        let mut held = Vec::new();
        for peer in ["one", "two", "three", "four"] {
            held.push(ServeSlot::acquire(&POOL, peer).await.unwrap());
        }
        assert!(ServeSlot::acquire(&POOL, "five").await.is_none());
        assert!(ServeSlot::acquire(&POOL, "one").await.is_none());
        drop(held);
        assert!(ServeSlot::acquire(&POOL, "five").await.is_some());
    }

    #[tokio::test]
    async fn receiver_enforces_header_framing() {
        let mut line = b"{\"ok\":true}".to_vec();
        line.resize(HEADER_LIMIT - 1, b' ');
        line.push(b'\n');
        assert!(read_header(&mut line.as_slice()).await.is_ok());
        line.insert(1, b' ');
        for (mut bytes, expected) in [
            (&line[..], "published bundle header is too large"),
            (&b"{}"[..], "published bundle header was truncated"),
            (&b"{\n"[..], "published bundle header is not usable"),
        ] {
            assert_eq!(
                read_header(&mut bytes).await.unwrap_err().to_string(),
                expected
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn receiver_distinguishes_stalled_body_from_truncation() {
        let home = tempfile::tempdir().unwrap();
        let cid = slot(home.path(), "test", b"abc");
        let (mut tx, mut rx) = tokio::io::duplex(1024);
        let files = json!([{"path":"x","size":1},{"path":format!("{cid}.sig.json"),"size":1}]);
        write_json(
            &mut tx,
            &json!({"ok":true,"cid":cid.to_string(),"files":files}),
        )
        .await
        .unwrap();
        assert_eq!(
            receive_published_bundle(&mut rx, &cid)
                .await
                .unwrap_err()
                .to_string(),
            "published bundle idle deadline"
        );
    }

    #[test]
    fn publication_limits_signature_and_store_before_replacement() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let cid = slot(root, "test", b"abc");
        let sig = root
            .join("marketplace-published")
            .join(format!("{cid}.sig.json"));
        fs::write(&sig, vec![0; 4097]).unwrap();
        assert_eq!(
            PublishedCapsuleStore::record(root, &cid)
                .unwrap_err()
                .to_string(),
            "published signature is too large"
        );
        assert!(!root.join(STORE).exists());
        fs::write(&sig, vec![0; 4096]).unwrap();
        let rows: Vec<_> = (0..64)
            .map(|i| json!({"cid":write_published_fixture(root,&format!("other{i}"),b"x")}))
            .collect();
        let full = json!({"schema":STORE_SCHEMA,"bundles":rows}).to_string();
        fs::write(root.join(STORE), &full).unwrap();
        assert_eq!(
            PublishedCapsuleStore::record(root, &cid)
                .unwrap_err()
                .to_string(),
            "published capsule store is full"
        );
        assert_eq!(fs::read_to_string(root.join(STORE)).unwrap(), full);
    }

    #[cfg(unix)]
    #[test]
    fn publication_checks_handles_and_portable_names() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let cid = slot(root, "test", b"x");
        fs::create_dir(root.join(STORE)).unwrap();
        assert_eq!(
            PublishedCapsuleStore::load(root).err().unwrap().to_string(),
            "published capsule store must be a regular file"
        );
        let folder = root.join("marketplace-published");
        let slot = folder.join(cid.to_string());
        fs::write(slot.join("CoN.txt"), b"x").unwrap();
        let changed = staged_bundle(&slot).unwrap().cid();
        assert_eq!(
            PublishedCapsuleStore::record(root, &cid)
                .unwrap_err()
                .to_string(),
            "published slot does not match its CID"
        );
        fs::rename(slot, folder.join(changed.to_string())).unwrap();
        let sig = folder.join(format!("{changed}.sig.json"));
        fs::create_dir(&sig).unwrap();
        assert_eq!(
            PublishedCapsuleStore::record(root, &changed)
                .unwrap_err()
                .to_string(),
            "published signature must be a regular file"
        );
        fs::remove_dir(&sig).unwrap();
        fs::write(sig, b"sig").unwrap();
        assert_eq!(
            PublishedCapsuleStore::record(root, &changed)
                .unwrap_err()
                .to_string(),
            "published bundle path is not allowed"
        );
    }

    #[tokio::test]
    async fn receiver_checks_claims_and_known_refusals() {
        let home = tempfile::tempdir().unwrap();
        let cid = slot(home.path(), "test", b"a");
        for (header, message) in [
            (
                json!({"ok":true,"cid":"other","files":[{"path":"x","size":1}]}),
                "published bundle header is not usable",
            ),
            (
                json!({"ok":false,"error":"publisher_busy"}),
                "publisher_busy",
            ),
            (json!({"ok":false,"error":"invalid_cid"}), "invalid_cid"),
            (json!({"ok":false,"error":"not_published"}), "not_published"),
            (
                json!({"ok":false,"error":"untrusted detail"}),
                "published bundle request was refused",
            ),
        ] {
            let line = format!("{header}\n");
            assert_eq!(
                receive_published_bundle(&mut line.as_bytes(), &cid)
                    .await
                    .unwrap_err()
                    .to_string(),
                message
            );
        }
    }
}
