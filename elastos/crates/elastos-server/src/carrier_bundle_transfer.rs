use std::collections::{BTreeMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::Read as _;
use std::path::Path;
use std::str::FromStr;
use std::sync::Mutex;

use anyhow::{bail, ensure, Context, Result};
use elastos_bundle_identity::{Budget, CheckedBundle, LabCid};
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

    pub(crate) fn record(data_dir: &Path, cid: &LabCid) -> Result<()> {
        use crate::auth_state_files::{home_mutex, HomeMutexes};
        static LOCKS: HomeMutexes = HomeMutexes::new();
        snapshot(data_dir, cid)?;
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
        let printed = cid.to_string();
        if !store.cids.contains(&printed) {
            if store.cids.len() >= MAX_PUBLISHED {
                bail!("published capsule store is full");
            }
            store.cids.push(printed);
        }
        write_store(data_dir, &store)
    }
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
    ensure!(
        bundle.entries().iter().all(|e| safe_rel_path(&e.path)),
        "published bundle path is not allowed"
    );
    Ok((bundle, signature))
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
        let store = PublishedCapsuleStore::load(&data).ok()?;
        if !store.cids.contains(&cid.to_string()) {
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
            bail!("fetched bundle CID mismatch");
        }
        Ok(temp)
    })
    .await?
}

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

// Replay only signed notices whose app is still in the bounded publication index.
pub(super) fn restore(home: &Path) -> Vec<super::CapsuleAnnouncementV1> {
    use crate::marketplace_capsule_discovery::*;
    let Ok(store) = PublishedCapsuleStore::load(home) else {
        return vec![];
    };
    let read = |id: String| {
        let path = home.join(format!("marketplace-published/{id}.notice"));
        let file = open_local(&path, LocalOpen::Pinned).ok()?;
        let bytes = read_limited(file, 65536, "announcement").ok()?;
        let n: CapsuleAnnouncementV1 = serde_json::from_slice(&bytes).ok()?;
        (n.payload.bundle_cid == id && verify_capsule_announcement(&n).is_ok()).then_some(n)
    };
    store.cids.into_iter().filter_map(read).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_only_index_readers_share_delete() {
        assert_eq!(LocalOpen::Index.share_mode(), 7);
        assert_eq!(LocalOpen::Lock.share_mode(), 3);
        assert_eq!(LocalOpen::Pinned.share_mode(), 3);
    }
}
