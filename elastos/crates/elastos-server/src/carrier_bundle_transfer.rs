use std::path::Path;
use std::str::FromStr;

use anyhow::{bail, Context, Result};
use elastos_bundle_identity::{checked_bundle_within, Budget, LabCid};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::bundle_admission::{BUNDLE_WALK_BUDGET, MAX_SIGNATURE_FILE_BYTES};

const STORE_SCHEMA: &str = "elastos.marketplace.published-capsules/v1";
const MAX_PUBLISHED: usize = 64;
const STAGING_BUDGET: Budget = Budget {
    max_entries: 4_096,
    ..BUNDLE_WALK_BUDGET
};

pub(super) struct PublishedCapsuleStore {
    cids: Vec<String>,
}

impl PublishedCapsuleStore {
    pub(super) fn load(data_dir: &Path) -> Result<Self> {
        let bytes = match std::fs::read(data_dir.join("marketplace-published-capsules.json")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self { cids: Vec::new() });
            }
            Err(error) => return Err(error).context("published capsule store"),
        };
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
            cids.push(cid.to_string());
        }
        Ok(Self { cids })
    }

    pub(crate) fn record(data_dir: &Path, cid: &LabCid) -> Result<()> {
        walk_slot(data_dir, cid)?;
        let sig = data_dir
            .join("marketplace-published")
            .join(format!("{cid}.sig.json"));
        read_signature(&sig)?;
        let mut store = Self::load(data_dir)?;
        let printed = cid.to_string();
        if !store.cids.iter().any(|held| held == &printed) {
            if store.cids.len() >= MAX_PUBLISHED {
                bail!("published capsule store is full");
            }
            store.cids.push(printed);
        }
        write_store(data_dir, &store)
    }
}

pub(super) async fn serve_published_bundle<S: AsyncWrite + Unpin>(
    send: &mut S,
    data_dir: &Path,
    request: &serde_json::Value,
) -> Result<()> {
    let asked = request
        .get("cid")
        .and_then(|value| value.as_str())
        .unwrap_or("");
    let Ok(cid) = LabCid::from_str(asked) else {
        return refuse(send, "invalid_cid").await;
    };
    let listed = PublishedCapsuleStore::load(data_dir)
        .ok()
        .is_some_and(|store| store.cids.iter().any(|held| held == &cid.to_string()));
    if !listed {
        return refuse(send, "not_published").await;
    }
    match collect_published(data_dir, &cid) {
        Ok(files) => write_bundle(send, &cid, &files).await,
        Err(_) => refuse(send, "not_published").await,
    }
}

pub(super) async fn fetch_from_peer(
    conn: &iroh::endpoint::Connection,
    cid: &str,
) -> Result<tempfile::TempDir> {
    let asked = LabCid::from_str(cid).map_err(|error| anyhow::anyhow!("{error}"))?;
    let (mut send, mut recv) =
        tokio::time::timeout(super::file_transfer::IDLE_TIMEOUT, conn.open_bi())
            .await
            .context("published bundle stream deadline")??;
    let mut request = serde_json::to_vec(&serde_json::json!({
        "op": "capsule_bundle_fetch",
        "cid": asked.to_string(),
    }))?;
    request.push(b'\n');
    tokio::time::timeout(super::file_transfer::IDLE_TIMEOUT, send.write_all(&request))
        .await
        .context("published bundle request deadline")??;
    send.finish()?;
    receive_published_bundle(&mut recv, &asked).await
}

async fn receive_published_bundle<R: AsyncRead + Unpin>(
    recv: &mut R,
    asked: &LabCid,
) -> Result<tempfile::TempDir> {
    let header = read_header(recv).await?;
    if header["ok"] != true {
        bail!("{}", header["error"].as_str().unwrap_or("not_published"));
    }
    let files = header["files"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("published bundle header is not usable"))?;
    if header["cid"] != asked.to_string()
        || files.is_empty()
        || files.len() > STAGING_BUDGET.max_entries + 1
    {
        bail!("published bundle header is not usable");
    }
    let temp = tempfile::tempdir()?;
    let bundle_dir = temp.path().join("bundle");
    std::fs::create_dir_all(&bundle_dir)?;
    let sig_name = format!("{asked}.sig.json");
    let mut total = 0_u64;
    let mut saw_sig = false;
    for file in files {
        let path = file["path"].as_str().unwrap_or("");
        let size = file["size"].as_u64().unwrap_or(u64::MAX);
        if !safe_rel_path(path) {
            bail!("published bundle path is not allowed");
        }
        total = total.saturating_add(size);
        if total > STAGING_BUDGET.max_total_bytes + MAX_SIGNATURE_FILE_BYTES {
            bail!("published bundle exceeds the staging budget");
        }
        let dest = if path == sig_name {
            if size > MAX_SIGNATURE_FILE_BYTES {
                bail!("published signature exceeds its cap");
            }
            saw_sig = true;
            temp.path().join(&sig_name)
        } else {
            let dest = bundle_dir.join(path);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            dest
        };
        let mut bytes = vec![0_u8; size as usize];
        if idle_io(recv.read_exact(&mut bytes)).await.is_err() {
            bail!("published bundle was truncated");
        }
        std::fs::write(&dest, bytes)?;
    }
    if !saw_sig {
        bail!("published bundle signature is missing");
    }
    let mut extra = [0_u8; 1];
    if idle_io(recv.read(&mut extra)).await? != 0 {
        bail!("published bundle has extra bytes");
    }
    let walked = checked_bundle_within(&bundle_dir, STAGING_BUDGET)
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    if walked.cid() != *asked {
        bail!("fetched bundle CID mismatch");
    }
    Ok(temp)
}

fn walk_slot(data_dir: &Path, cid: &LabCid) -> Result<elastos_bundle_identity::CheckedBundle> {
    let slot = data_dir.join("marketplace-published").join(cid.to_string());
    if std::fs::symlink_metadata(&slot)?.file_type().is_symlink() {
        bail!("published path is a symlink");
    }
    let bundle =
        checked_bundle_within(&slot, STAGING_BUDGET).map_err(|error| anyhow::anyhow!("{error}"))?;
    if bundle.cid() != *cid {
        bail!("published slot does not match its CID");
    }
    Ok(bundle)
}

fn collect_published(data_dir: &Path, cid: &LabCid) -> Result<Vec<(String, Vec<u8>)>> {
    let bundle = walk_slot(data_dir, cid)?;
    let mut files: Vec<(String, Vec<u8>)> = bundle
        .entries()
        .iter()
        .map(|entry| (entry.path.clone(), entry.content.clone()))
        .collect();
    let sig = data_dir
        .join("marketplace-published")
        .join(format!("{cid}.sig.json"));
    files.push((format!("{cid}.sig.json"), read_signature(&sig)?));
    Ok(files)
}

fn read_signature(path: &Path) -> Result<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_SIGNATURE_FILE_BYTES {
        bail!("published signature is not usable");
    }
    Ok(std::fs::read(path)?)
}

fn safe_rel_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

async fn write_bundle<S: AsyncWrite + Unpin>(
    send: &mut S,
    cid: &LabCid,
    files: &[(String, Vec<u8>)],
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
        idle_io(send.write_all(bytes)).await?;
    }
    idle_io(send.flush()).await
}

async fn refuse<S: AsyncWrite + Unpin>(send: &mut S, error: &str) -> Result<()> {
    write_json(send, &serde_json::json!({ "ok": false, "error": error })).await?;
    idle_io(send.flush()).await
}

async fn write_json<S: AsyncWrite + Unpin>(send: &mut S, value: &serde_json::Value) -> Result<()> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    idle_io(send.write_all(&line)).await
}

async fn read_header<R: AsyncRead + Unpin>(recv: &mut R) -> Result<serde_json::Value> {
    let mut line = Vec::new();
    loop {
        let mut byte = [0_u8; 1];
        idle_io(recv.read_exact(&mut byte)).await?;
        if byte[0] == b'\n' {
            break;
        }
        line.push(byte[0]);
        if line.len() > 64 * 1024 {
            bail!("published bundle header is too large");
        }
    }
    Ok(serde_json::from_slice(&line)?)
}

fn write_store(data_dir: &Path, store: &PublishedCapsuleStore) -> Result<()> {
    let path = data_dir.join("marketplace-published-capsules.json");
    let bundles: Vec<serde_json::Value> = store
        .cids
        .iter()
        .map(|cid| serde_json::json!({ "cid": cid }))
        .collect();
    let body = serde_json::json!({ "schema": STORE_SCHEMA, "bundles": bundles });
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&body)?)?;
    set_private(&tmp)?;
    std::fs::rename(&tmp, &path)?;
    set_private(&path)
}

fn set_private(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

async fn idle_io<T>(future: impl std::future::Future<Output = std::io::Result<T>>) -> Result<T> {
    tokio::time::timeout(super::file_transfer::IDLE_TIMEOUT, future)
        .await
        .context("published bundle idle deadline")?
        .map_err(Into::into)
}
