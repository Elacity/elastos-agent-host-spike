//! Content lists: one JSON entry per line, and recovery of a torn list.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use elastos_runtime::provider::ProviderError;
use serde::Serialize;

/// One lock for every ledger append in this process, and one write per line,
/// so concurrent appends never interleave inside a JSON line.
static JSONL_APPEND: std::sync::Mutex<()> = std::sync::Mutex::new(());

// The list can change its file identity during recovery. Lock a stable
// sibling before opening the list, so a waiting append uses the new file.
fn lock_list(path: &Path) -> std::io::Result<std::fs::File> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.with_added_extension("lock"))?;
    lock.lock()?;
    Ok(lock)
}

pub(super) fn append_jsonl<T: Serialize>(path: &Path, entry: &T) -> Result<(), ProviderError> {
    let mut line = serde_json::to_vec(entry)
        .map_err(|err| ProviderError::Provider(format!("content receipt write failed: {err}")))?;
    line.push(b'\n');
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _append = JSONL_APPEND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _lock = lock_list(path)?;
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)?;
    let len = file.metadata()?.len();
    if len > 0 {
        file.seek(SeekFrom::Start(len - 1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            file.write_all(b"\n")?;
        }
    }
    append_whole_line(&file, |mut file| file.write_all(&line))?;
    Ok(())
}

/// A line that did not go in whole is taken out again, so the next one starts
/// on a line of its own.
pub(super) fn append_whole_line(
    file: &std::fs::File,
    write: impl FnOnce(&std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let before = file.metadata()?.len();
    write(file).inspect_err(|_| {
        if let Err(error) = file.set_len(before) {
            tracing::warn!(%error, "Home could not take back a half written content entry");
        }
    })
}

/// Home's start puts the lists right that a full disk or a power cut left with
/// a half written entry. Home never confirmed that entry. Each whole entry stays,
/// also one that was written directly behind another.
pub fn mend_content_lists(data_dir: &Path) {
    let folder = data_dir.join("ElastOS/SystemServices/Content");
    // With each list the fields that only a whole entry has, and no part of one.
    for (name, fields) in [
        ("availability-receipts.jsonl", ["payload", "signature"]),
        (
            concat!("repair-", "tasks.", "jsonl"),
            ["cid", "next_check_after"],
        ),
        ("storage-accounting.jsonl", ["cid", "recorded_at"]),
        ("operator-alert-receipts.jsonl", ["alert", "delivery"]),
    ] {
        match mend_jsonl(&folder.join(name), fields) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!(%error, "Home could not check its content list {name}");
            }
            _ => {}
        }
    }
}

fn mend_jsonl(path: &Path, fields: [&str; 2]) -> std::io::Result<()> {
    let _append = JSONL_APPEND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let _lock = lock_list(path)?;
    let bytes = std::fs::read(path)?;
    type Entry = BTreeMap<String, serde::de::IgnoredAny>;
    let mut out = Vec::with_capacity(bytes.len());
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        let body = line.strip_suffix(b"\n").unwrap_or(line);
        if body.trim_ascii().is_empty() {
            out.extend_from_slice(body);
            out.push(b'\n');
            continue;
        }
        let mut at = 0;
        while at < body.len() {
            while at < body.len() && body[at].is_ascii_whitespace() {
                at += 1;
            }
            if at >= body.len() {
                break;
            }
            let mut stream = serde_json::Deserializer::from_slice(&body[at..]).into_iter::<Entry>();
            match stream.next() {
                Some(Ok(entry)) if fields.iter().all(|name| entry.contains_key(*name)) => {
                    let end = at + stream.byte_offset();
                    out.extend_from_slice(&body[at..end]);
                    out.push(b'\n');
                    at = end;
                }
                _ => {
                    at += 1;
                    while at < body.len() && body[at] != b'{' {
                        at += 1;
                    }
                }
            }
        }
    }
    if out != bytes {
        elastos_common::durable_file::replace(path, &out, None)?;
    }
    Ok(())
}
