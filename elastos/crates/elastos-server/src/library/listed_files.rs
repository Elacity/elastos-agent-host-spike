//! What a listing knows of the files in a folder without reading them again.
//!
//! A listing shows the size, the revision and the content id of every file, and
//! only all bytes of a file tell them. So a folder with thousands of photos was
//! decrypted from front to back each time it was shown, also after one small
//! change in it. A file that is still the same one on the disk, with the same
//! length and the same times, is described from the reading before.
//!
//! Only a listing uses this. Opening, changing, sharing and every other request
//! read the file itself, so a file that no longer opens is refused there, and a
//! change is checked against the bytes that are there now.
//!
//! What was read is kept in memory. For a large folder it is also kept with the
//! person's other encrypted records, so that it is still known after a new start
//! of Home. The record is
//! written when reading all that again would take longer than writing it: one
//! small change in a large folder does not write it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

use elastos_common::held_path::{FileMark, HeldEntry};

use super::*;
use crate::object_authority::AuthorityAccess;

/// A folder with less than this is read once after each start of Home. That
/// takes a moment, so it has no record.
const WORTH_KEEPING: u64 = if cfg!(test) {
    1024 * 1024
} else {
    16 * 1024 * 1024
};
/// Opening a file takes about as long as reading this much.
const OPENING_A_FILE: u64 = 16 * 1024;
/// About what a record needs for one file.
const RECORD_BYTES_PER_FILE: u64 = 200;
/// The files of all folders that are kept in memory. The last one always is.
const MOST_FILES_IN_MEMORY: usize = 100_000;
/// The records of all of a person's folders together. The oldest go first.
const MOST_RECORD_BYTES: u64 = 64 * 1024 * 1024;
/// Disks count time in steps, some of two seconds. A file that changed just now
/// can change again within the same step and look the same, so it is read again.
const STEPS_OF_A_DISK: std::time::Duration = std::time::Duration::from_secs(3);
const RECORD_SCHEMA: &str = "elastos.library.listed-files/v1";

/// What only the bytes of a file tell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct FileHead {
    pub(super) size: u64,
    sha256: String,
}

impl FileHead {
    pub(super) fn of(bytes: &[u8]) -> Self {
        Self {
            size: bytes.len() as u64,
            sha256: hex::encode(crate::crypto::sha256_of_file_bytes(bytes)),
        }
    }

    pub(super) fn revision(&self) -> String {
        format!("rev:{}", self.sha256)
    }

    pub(super) fn content_cid(&self) -> anyhow::Result<String> {
        raw_content_cid(&hex::decode(&self.sha256)?)
    }
}

/// One file as it was when it was read.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct KeptFile {
    mark: FileMark,
    created_at: u64,
    #[serde(flatten)]
    head: FileHead,
}

#[derive(Serialize, Deserialize)]
struct FolderRecord {
    schema: String,
    folder: String,
    files: BTreeMap<String, KeptFile>,
}

/// Whose folder this is, and with which key it was read.
#[derive(Clone, PartialEq, Eq)]
struct Reader {
    data_dir: PathBuf,
    principal_id: String,
    data_key_id: Option<String>,
}

impl Reader {
    fn of(data_dir: &Path, context: &LibraryContext<'_>) -> Self {
        Self {
            data_dir: data_dir.to_owned(),
            principal_id: context.principal_id().to_owned(),
            data_key_id: context.authority.data_key_id().map(str::to_owned),
        }
    }
}

struct KeptFolder {
    reader: Reader,
    folder: String,
    files: HashMap<String, KeptFile>,
    /// How much would be read again without a new record.
    unwritten: u64,
}

/// The folders listed last, the newest at the end.
static KEPT: LazyLock<Mutex<Vec<KeptFolder>>> = LazyLock::new(Default::default);

fn kept_folders() -> MutexGuard<'static, Vec<KeptFolder>> {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What is known of the files in one folder while it is listed.
pub(super) struct ListedFiles {
    before: KeptFolder,
    /// Only what this listing saw goes on to the next one.
    seen: HashMap<String, KeptFile>,
    large: bool,
}

impl ListedFiles {
    /// `None` where every file is read: for a request that was not given the
    /// content of this person's files.
    pub(super) fn open(
        data_dir: &Path,
        context: &LibraryContext<'_>,
        folder: &LibraryTarget,
        entries: &[(String, HeldEntry)],
    ) -> Option<Self> {
        let reader = Reader::of(data_dir, context);
        if context.authority.access_kind() == AuthorityAccess::Metadata
            || context.guard_mutation().is_err()
        {
            // Home is locked. It shows no revision, and keeps none in memory.
            kept_folders().retain(|kept| {
                kept.reader.data_dir != reader.data_dir
                    || kept.reader.principal_id != reader.principal_id
            });
            return None;
        }
        let files = entries.iter().map(|(_, entry)| entry);
        let files = files.filter(|entry| entry.kind == NameKind::File);
        let bytes: u64 = files.map(|entry| entry.size + OPENING_A_FILE).sum();
        let large = bytes >= WORTH_KEEPING;
        let in_memory = {
            let mut kept = kept_folders();
            let place = kept
                .iter()
                .position(|kept| kept.reader == reader && kept.folder == folder.uri);
            place.map(|place| kept.remove(place))
        };
        let before = in_memory.unwrap_or_else(|| KeptFolder {
            files: (large.then(|| read_record(data_dir, context, &folder.uri)))
                .flatten()
                .unwrap_or_default(),
            reader,
            folder: folder.uri.clone(),
            unwritten: 0,
        });
        Some(Self {
            before,
            seen: HashMap::with_capacity(entries.len()),
            large,
        })
    }

    /// Whether the folder takes a while to read, so that it has a record.
    pub(super) fn is_large(&self) -> bool {
        self.large
    }

    /// Whether much of the folder has to be read for its listing.
    pub(super) fn takes_long(&self, entries: &[(String, HeldEntry)]) -> bool {
        let unknown = entries.iter().filter(|(name, entry)| {
            let kept = self.before.files.get(name);
            entry.kind == NameKind::File && kept.map(|kept| kept.mark) != entry.mark
        });
        unknown
            .map(|(_, entry)| entry.size + OPENING_A_FILE)
            .sum::<u64>()
            >= WORTH_KEEPING
    }

    pub(super) fn leave_for_later(self) {
        kept_folders().push(self.before);
    }

    /// When the file was made and what it holds, if it was read before.
    pub(super) fn known(&mut self, name: &str, entry: &HeldEntry) -> Option<(u64, FileHead)> {
        let kept = self.before.files.remove(name)?;
        if entry.kind != NameKind::File || entry.mark != Some(kept.mark) {
            return None;
        }
        let known = (kept.created_at, kept.head.clone());
        self.seen.insert(name.to_owned(), kept);
        Some(known)
    }

    /// Keeps what was read from a file that did not change meanwhile.
    pub(super) fn keep(
        &mut self,
        data_dir: &Path,
        target: &LibraryTarget,
        name: &str,
        entry: &HeldEntry,
        created_at: u64,
        head: &FileHead,
    ) {
        let settled = |mark: &FileMark| mark.changed_before(now() - STEPS_OF_A_DISK);
        let Some(mark) = entry.mark.filter(settled) else {
            return;
        };
        let after = held(data_dir, &target.path).and_then(|held| Ok(held.mark()?));
        if !matches!(after, Ok(Some(after)) if after == mark) {
            return;
        }
        self.before.unwritten += entry.size + OPENING_A_FILE;
        let head = head.clone();
        let kept = KeptFile {
            mark,
            created_at,
            head,
        };
        self.seen.insert(name.to_owned(), kept);
    }

    /// Only a part of the folder was asked for. What is known of its other files
    /// stays, so the next part does not read them again.
    pub(super) fn keep_the_rest(&mut self, entries: &[(String, HeldEntry)]) {
        for (name, _) in entries {
            if let Some(kept) = self.before.files.remove(name) {
                self.seen.entry(name.clone()).or_insert(kept);
            }
        }
    }

    /// The listing is done. A record that cannot be written is only missed
    /// after the next start, so this never fails a listing.
    pub(super) fn close(self, data_dir: &Path, context: &LibraryContext<'_>) {
        let mut folder = KeptFolder {
            files: self.seen,
            ..self.before
        };
        let record = RECORD_BYTES_PER_FILE * folder.files.len() as u64;
        if self.large && folder.unwritten >= WORTH_KEEPING.max(8 * record) {
            folder.unwritten = 0;
            if let Err(error) = write_record(data_dir, context, &folder) {
                tracing::debug!(%error, "Library could not keep what it read from a folder");
            }
        }
        if folder.files.is_empty() {
            return;
        }
        let mut kept = kept_folders();
        kept.push(folder);
        let mut files = 0;
        let newest = kept.iter().rev().take_while(|kept| {
            let last = files == 0;
            files += kept.files.len();
            last || files <= MOST_FILES_IN_MEMORY
        });
        let old = kept.len() - newest.count();
        kept.drain(..old);
    }
}

fn records_uri(localhost_root: &str) -> String {
    format!("{localhost_root}/{LIBRARY_RUNTIME_DIR}/Listed")
}

fn record_uri(localhost_root: &str, folder: &str) -> String {
    let digest = hex::encode(Sha256::digest(folder.as_bytes()));
    format!("{}/{digest}.json", records_uri(localhost_root))
}

/// Nothing, too, when there is no record or it does not open: the files are
/// read then.
fn read_record(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    folder: &str,
) -> Option<HashMap<String, KeptFile>> {
    let uri = record_uri(context.root(), folder);
    let record: FolderRecord =
        read_runtime_json_with_root_in_context(data_dir, context, &uri).ok()?;
    (record.schema == RECORD_SCHEMA && record.folder == folder)
        .then(|| record.files.into_iter().collect())
}

fn write_record(
    data_dir: &Path,
    context: &LibraryContext<'_>,
    folder: &KeptFolder,
) -> anyhow::Result<()> {
    let root = context.root().to_owned();
    let uri = record_uri(&root, &folder.folder);
    let path = rooted_localhost_fs_path(data_dir, &uri).context("invalid listing record path")?;
    make_parent_folders(data_dir, &path)?;
    let files = folder.files.iter();
    let record = FolderRecord {
        schema: RECORD_SCHEMA.to_owned(),
        folder: folder.folder.clone(),
        files: files
            .map(|(name, kept)| (name.clone(), kept.clone()))
            .collect(),
    };
    context.write(data_dir, &uri, &path, &serde_json::to_vec(&record)?, false)?;
    remove_old_records(
        data_dir,
        &library_target_from_root(data_dir, &root, &records_uri(&root))?,
    )
}

/// A folder that was moved or deleted leaves its record behind. It goes when
/// newer ones need the room.
fn remove_old_records(data_dir: &Path, records: &LibraryTarget) -> anyhow::Result<()> {
    let mut found = held_entries(data_dir, records)?;
    found.sort_by_key(|(_, entry)| std::cmp::Reverse(entry.modified));
    let mut bytes = 0;
    for (name, entry) in found {
        bytes += entry.size;
        if bytes > MOST_RECORD_BYTES {
            remove_if_there(data_dir, &records.path.join(name))?;
        }
    }
    Ok(())
}

#[cfg(not(test))]
fn now() -> SystemTime {
    SystemTime::now()
}

#[cfg(test)]
fn now() -> SystemTime {
    SystemTime::now() + tests::LATER.get()
}

/// Lets a test say how much later it is, so that it waits for no disk.
#[cfg(all(test, unix))]
pub(super) fn later_for_test(later: std::time::Duration) {
    tests::LATER.set(later);
}

#[cfg(test)]
#[path = "listed_files_tests.rs"]
mod tests;
