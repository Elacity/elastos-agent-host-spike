//! Browser's tools as their packages unpacked them.
//!
//! Python's own code lies in the files beside `bin/python3.12`, so comparing
//! only that program says little. Each package carries a list of its files
//! (`_elastos_object.json`), and the signed release names the digest of that
//! list (`files_checksum`). Home reads the list, checks it against the release,
//! and then every file against the list. A file that was changed, is missing or
//! was added refuses the tool.
//!
//! Several threads read, because a Browser launch waits for it. One opening of
//! Browser reads every byte once, see [`ToolsRead`].

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::browser_config::{BrowserToolRefused, Finding};

const LIST: &str = "_elastos_object.json";
/// The release tools refuse to pack a longer one.
const MAX_LIST: u64 = 1024 * 1024;
const MOST_THREADS: usize = 8;

#[derive(serde::Deserialize)]
struct List {
    files: Vec<Listed>,
}

#[derive(serde::Deserialize)]
struct Listed {
    path: String,
    sha256: String,
    size: u64,
}

/// The files that one opening of Browser has read and found to be the signed ones.
///
/// An opening looks at Browser's tools before their repair, before each question
/// to the Engine and before the launch. The names are compared each time. A file
/// is read again only when it is not the one that was read: another file in its
/// place, another size, or another time of its last write or change. The system
/// sets the time of the last change, and a program cannot put it back.
#[derive(Clone, Default)]
pub struct ToolsRead(Arc<Mutex<HashSet<[u8; 32]>>>);

/// Two changes within one step of the file system's clock have the same time. So
/// a file that was changed just now is not remembered. The largest step in use is
/// one second.
const AT_REST_SECONDS: i64 = 2;

fn now() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |now| now.as_secs() as i64)
}

impl ToolsRead {
    fn files(&self) -> std::sync::MutexGuard<'_, HashSet<[u8; 32]>> {
        self.0.lock().unwrap_or_else(|held| held.into_inner())
    }

    pub(crate) fn clear(&self) {
        let _ = std::mem::take(&mut *self.files());
    }
}

/// One file whose bytes still have to be read and compared.
pub(super) struct ToRead {
    tool: String,
    file: String,
    path: PathBuf,
    sha256: String,
    size: u64,
}

fn open_plain(path: &Path) -> std::io::Result<fs::File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("it is not a plain file"));
    }
    Ok(file)
}

fn unread(tool: &str, file: &str, error: std::io::Error) -> BrowserToolRefused {
    if error.kind() == ErrorKind::NotFound {
        changed(tool, format!("{file} is missing"))
    } else {
        let why = format!("{file} could not be read ({error})");
        BrowserToolRefused::differs(tool, Finding::Unread, why)
    }
}

fn changed(tool: &str, why: String) -> BrowserToolRefused {
    BrowserToolRefused::differs(tool, Finding::Changed, why)
}

/// Compare the names in the tool's folder with its signed list, and return the
/// files to read. `program` has a digest of its own in the release.
pub(super) fn files_of(
    tool: &str,
    root: &Path,
    signed_list: &str,
    program: (&str, &str),
) -> Result<Vec<ToRead>, BrowserToolRefused> {
    use std::io::Read as _;
    if fs::symlink_metadata(root).is_err_and(|error| error.kind() == ErrorKind::NotFound) {
        let why = "it is missing";
        return Err(BrowserToolRefused::differs(tool, Finding::Missing, why));
    }
    let mut bytes = Vec::new();
    open_plain(&root.join(LIST))
        .and_then(|file| file.take(MAX_LIST + 1).read_to_end(&mut bytes))
        .map_err(|error| unread(tool, LIST, error))?;
    let digest = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&bytes));
    if bytes.len() as u64 > MAX_LIST || format!("sha256:{digest}") != signed_list {
        return Err(changed(tool, format!("{LIST} was changed")));
    }
    let list: List = serde_json::from_slice(&bytes)
        .map_err(|error| changed(tool, format!("{LIST} is not a list of files ({error})")))?;
    let mut listed: BTreeMap<String, Listed> = (list.files.into_iter())
        .map(|file| (file.path.clone(), file))
        .collect();
    let (program, checksum) = program;
    if listed
        .get(program)
        .is_none_or(|file| format!("sha256:{}", file.sha256) != checksum)
    {
        return Err(changed(tool, format!("{LIST} names another {program}")));
    }
    let folders: BTreeSet<PathBuf> = (listed.keys())
        .flat_map(|path| Path::new(path).ancestors().skip(1).map(PathBuf::from))
        .collect();
    let mut found = Vec::new();
    let mut open = vec![PathBuf::new()];
    while let Some(folder) = open.pop() {
        let failed = |error| unread(tool, &folder.display().to_string(), error);
        for entry in fs::read_dir(root.join(&folder)).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let kind = entry.file_type().map_err(failed)?;
            let relative = folder.join(entry.file_name());
            let shown = relative.display().to_string();
            if kind.is_dir() {
                if !folders.contains(&relative) {
                    return Err(changed(tool, format!("{shown} was added")));
                }
                open.push(relative);
                continue;
            }
            if !kind.is_file() {
                return Err(changed(tool, format!("{shown} is not a plain file")));
            }
            if shown == LIST || super::is_archive_receipt(&shown) {
                continue;
            }
            let Some(file) = relative.to_str().and_then(|path| listed.remove(path)) else {
                return Err(changed(tool, format!("{shown} was added")));
            };
            found.push(ToRead {
                tool: tool.to_owned(),
                path: entry.path(),
                file: file.path,
                sha256: file.sha256,
                size: file.size,
            });
        }
    }
    match listed.into_keys().next() {
        Some(gone) => Err(unread(tool, &gone, ErrorKind::NotFound.into())),
        None => Ok(found),
    }
}

/// How often each file was read, for the tests that count it.
#[cfg(test)]
static TIMES_READ: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());

#[cfg(test)]
pub(crate) fn times_read(path: &Path) -> usize {
    TIMES_READ.lock().unwrap().get(path).copied().unwrap_or(0)
}

impl ToRead {
    /// The signed digest, and which file has it.
    fn mark(&self, found: &fs::Metadata) -> [u8; 32] {
        let mut mark = <sha2::Sha256 as sha2::Digest>::new_with_prefix(&self.sha256);
        for part in [found.dev(), found.ino(), found.len()] {
            sha2::Digest::update(&mut mark, part.to_le_bytes());
        }
        for part in [
            found.mtime(),
            found.mtime_nsec(),
            found.ctime(),
            found.ctime_nsec(),
        ] {
            sha2::Digest::update(&mut mark, part.to_le_bytes());
        }
        sha2::Digest::finalize(mark).into()
    }

    fn compare(&self, read: &ToolsRead) -> Result<(), BrowserToolRefused> {
        let failed = |error| unread(&self.tool, &self.file, error);
        if fs::symlink_metadata(&self.path)
            .is_ok_and(|found| found.is_file() && read.files().contains(&self.mark(&found)))
        {
            return Ok(());
        }
        let before = now();
        let mut file = open_plain(&self.path).map_err(failed)?;
        let found = file.metadata().map_err(failed)?;
        #[cfg(test)]
        {
            let mut read = TIMES_READ.lock().unwrap();
            *read.entry(self.path.clone()).or_default() += 1;
        }
        let digest = crate::running_executable::sha256_of_all(&mut file)
            .map_err(|error| unread(&self.tool, &self.file, std::io::Error::other(error)))?;
        if digest != self.sha256 {
            return Err(changed(&self.tool, format!("{} was changed", self.file)));
        }
        if found.ctime().saturating_add(AT_REST_SECONDS) < before {
            read.files().insert(self.mark(&found));
        }
        Ok(())
    }
}

/// Read every file that `read` does not have yet, and compare it. The first
/// difference ends all of it.
pub(super) fn compare(mut files: Vec<ToRead>, read: &ToolsRead) -> Result<(), BrowserToolRefused> {
    // The largest first: no thread begins with one when the others are done.
    files.sort_by_key(|file| std::cmp::Reverse(file.size));
    let next = AtomicUsize::new(0);
    let refused = Mutex::new(None);
    let work = || {
        while let Some(file) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
            if let Err(error) = file.compare(read) {
                next.store(files.len(), Ordering::Relaxed);
                (refused.lock().unwrap_or_else(|held| held.into_inner())).get_or_insert(error);
            }
        }
    };
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        for _ in 1..threads.min(MOST_THREADS).min(files.len()) {
            // Without a further thread this one reads the rest.
            if std::thread::Builder::new()
                .spawn_scoped(scope, work)
                .is_err()
            {
                break;
            }
        }
        work();
    });
    let refused = refused
        .into_inner()
        .unwrap_or_else(|held| held.into_inner());
    refused.map_or(Ok(()), Err)
}
