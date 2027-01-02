//! ElastOS ipfs-provider Capsule
//!
//! Manages a Kubo daemon subprocess for IPFS operations.
//! Kubo is persistent across CLI invocations (shared via coord file).
//! Wire protocol: line-delimited JSON over stdin/stdout.

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use elastos_common::durable_file::sync_parent;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

// Only Runtime's typed local Registry methods dispatch the private operations.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod directory_hash;
mod idle;
mod kubo_add;
mod kubo_runtime;
mod public_store;
mod sharing;
mod spare_content;
mod startup_lock;

#[cfg(test)]
use idle::stop_idle_kubo;
use idle::{spawn_idle_watcher, write_idle_record, IdleRecord};
use kubo_runtime::{KuboRuntime, StartingChild};
use public_store::{PublicInit, PublicStore, StoreMode, PUBLIC_SHUTDOWN_BOUND, PUBLIC_TERM_WAIT};
use startup_lock::{open_startup_lock, try_flock_exclusive};

const HEALTH_POLL_INTERVAL: Duration = Duration::from_secs(2);
const KUBO_STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const KUBO_STOP_TIMEOUT: Duration = Duration::from_secs(5);
// Each of the two API calls before a migration's stop wait; with
// KUBO_STOP_TIMEOUT a migration fits Init's 10 s budget.
const KUBO_API_CHECK_TIMEOUT: Duration = Duration::from_secs(1);
// For the process that holds the repo: it is this repo's Kubo, and on a loaded
// machine it may be slow. One such check fits Init's 10 s budget too.
const KUBO_SLOW_CHECK_TIMEOUT: Duration = Duration::from_secs(5);
const KUBO_STOP_POLL_INTERVAL: Duration = Duration::from_millis(100);
// Tests shorten the idle stop so it can be observed.
#[cfg(not(test))]
const IDLE_TIMEOUT_SECS: u64 = 600; // 10 minutes
#[cfg(test)]
const IDLE_TIMEOUT_SECS: u64 = 2;
#[cfg(not(test))]
const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(60);
#[cfg(test)]
const IDLE_CHECK_INTERVAL: Duration = Duration::from_millis(200);
const LOCKFILE_POLL_INTERVAL: Duration = Duration::from_millis(500);
const LOCKFILE_POLL_TIMEOUT: Duration = Duration::from_secs(30);
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);
const LARGE_HTTP_TIMEOUT: Duration = Duration::from_secs(300);
const CAT_TO_PATH_CHUNK: usize = 64 * 1024;
const ADD_PATH_CHUNK: usize = 1024 * 1024;
const BOUNDED_READ_TIMEOUT: Duration = Duration::from_secs(5);
const BOUNDED_READ_KUBO_TIMEOUT: &str = "100ms";
const MAX_BOUNDED_READ_BYTES: u64 = 64 * 1024;
// A whole-bounded read only reads this node's repo; 60 s covers a local read
// of the whole-content ceiling and keeps the one-at-a-time provider free.
const LOCAL_WHOLE_READ_TIMEOUT: Duration = Duration::from_secs(60);
const LOCAL_WHOLE_READ_KUBO_TIMEOUT: &str = "60s";
const MAX_CAPACITY_REQUIRED_BYTES: u64 = 64 * 1024 * 1024 * 1024;
const CAR_EXPORT_TIMEOUT: Duration = Duration::from_secs(20);

// The upload reads one opened file. A short read or changed file cannot
// silently replace missing payload bytes with the multipart footer.
struct AddPathReader {
    file: fs::File,
    length: u64,
    remaining: u64,
    modified: SystemTime,
}

impl AddPathReader {
    fn new(file: fs::File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Upload source must be a regular file",
            ));
        }
        Ok(Self {
            file,
            length: metadata.len(),
            remaining: metadata.len(),
            modified: metadata.modified()?,
        })
    }

    fn unchanged(&self) -> io::Result<()> {
        let metadata = self.file.metadata()?;
        if metadata.len() != self.length || metadata.modified()? != self.modified {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Upload source changed during read",
            ));
        }
        Ok(())
    }
}

impl Read for AddPathReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            self.unchanged()?;
            return Ok(0);
        }
        let limit = buffer
            .len()
            .min(ADD_PATH_CHUNK)
            .min(self.remaining.min(usize::MAX as u64) as usize);
        let count = self.file.read(&mut buffer[..limit])?;
        if count == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Upload source ended before its recorded length",
            ));
        }
        self.remaining -= count as u64;
        if self.remaining == 0 {
            self.unchanged()?;
        }
        Ok(count)
    }
}

/// Opens a local object root below this provider's own data root. Every
/// component below the data root is entered without following a link, so no
/// link can lead the import outside it.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_local_object_root(data_root: &Path, root: &Path) -> io::Result<fs::File> {
    let outside = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Local object is outside the data root",
        )
    };
    let relative = root.strip_prefix(data_root).map_err(|_| outside())?;
    let mut dir = directory_hash::enter(data_root)?;
    if !dir.metadata()?.is_dir() {
        return Err(outside());
    }
    for part in relative.components() {
        let std::path::Component::Normal(name) = part else {
            return Err(outside());
        };
        dir = directory_hash::enter_at(&dir, name.to_str().ok_or_else(outside)?)?;
    }
    Ok(dir)
}

/// Opens one declared file below an object root fd, following no link: it must
/// be a regular file of the recorded size owned by this user.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_local_object_file(root: &fs::File, path: &str, size: u64) -> io::Result<fs::File> {
    use std::os::unix::fs::MetadataExt;

    let (parents, name) = path.rsplit_once('/').unwrap_or(("", path));
    let mut dir = root.try_clone()?;
    for part in parents.split('/').filter(|part| !part.is_empty()) {
        dir = directory_hash::enter_at(&dir, part)?;
    }
    let file = directory_hash::open_at(&dir, name, false)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != unsafe { libc::geteuid() } || metadata.len() != size
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Local object file is not the recorded regular file",
        ));
    }
    Ok(file)
}

/// Multipart body of one local object directory for Kubo `add`. Files open one
/// at a time when their part starts and stream through `AddPathReader`, so the
/// provider holds one bounded chunk whatever the object's size.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct LocalObjectBody<'a> {
    root: fs::File,
    files: std::slice::Iter<'a, StagedFile>,
    boundary: String,
    pending: io::Cursor<Vec<u8>>,
    current: Option<AddPathReader>,
    finished: bool,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Read for LocalObjectBody<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            let count = self.pending.read(buffer)?;
            if count != 0 {
                return Ok(count);
            }
            if let Some(reader) = self.current.as_mut() {
                let count = reader.read(buffer)?;
                if count != 0 {
                    return Ok(count);
                }
                self.current = None;
                self.pending = io::Cursor::new(b"\r\n".to_vec());
                continue;
            }
            if let Some(file) = self.files.next() {
                let source = open_local_object_file(&self.root, &file.path, file.size)?;
                self.current = Some(AddPathReader::new(source)?);
                self.pending = io::Cursor::new(directory_part_header(&self.boundary, &file.path));
            } else if !self.finished {
                self.finished = true;
                self.pending = io::Cursor::new(format!("--{}--\r\n", self.boundary).into_bytes());
            } else {
                return Ok(0);
            }
        }
    }
}

fn directory_part_header(boundary: &str, path: &str) -> Vec<u8> {
    format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{path}\"\r\nContent-Type: {}\r\n\r\n",
        guess_mime(path)
    )
    .into_bytes()
}

fn deserialize_metadata_max<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<u64>, D::Error> {
    u64::deserialize(deserializer).map(Some)
}

const PROVIDER_VERSION: &str = env!("CARGO_PKG_VERSION");

// ── Protocol types ──────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    RuntimePrepareBackend {},
    RuntimeSpareContent {
        clear: bool,
    },
    RuntimeCheckCapacity {
        required_bytes: u64,
    },
    RuntimeHashStagedDirectory {
        directory: StagedDirectory,
    },
    RuntimeAddLocalObject {
        object: LocalObject,
        #[serde(default)]
        include_file_cids: bool,
    },
    Init {
        #[serde(default)]
        config: serde_json::Value,
    },
    RuntimeRemoveStoredCopy {
        root: String,
        cid: String,
        id: String,
        shared: bool,
    },
    AddBytes {
        #[serde(default)]
        wrap: bool,
        data: String, // base64
        #[serde(default = "default_filename")]
        filename: String,
        #[serde(default = "default_true")]
        pin: bool,
        #[serde(default)]
        cid_version: Option<u8>,
        #[serde(default)]
        raw_leaves: Option<bool>,
        #[serde(default, rename = "_runtime_invocation")]
        _runtime_invocation: Option<serde_json::Value>,
    },
    AddPath {
        path: String, // absolute filesystem path
        #[serde(default = "default_true")]
        pin: bool,
        #[serde(default)]
        cid_version: Option<u8>,
        #[serde(default)]
        raw_leaves: Option<bool>,
        #[serde(default, rename = "_runtime_invocation")]
        _runtime_invocation: Option<serde_json::Value>,
    },
    AddDirectory {
        files: Vec<DirFile>,
        #[serde(default = "default_true")]
        pin: bool,
        #[serde(default)]
        include_file_cids: bool,
        #[serde(default, rename = "_runtime_invocation")]
        _runtime_invocation: Option<serde_json::Value>,
    },
    Cat {
        cid: String,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        bounded_read: bool,
        #[serde(default, deserialize_with = "deserialize_metadata_max")]
        max_bytes: Option<u64>,
        /// A whole read's own limit, at most the shared whole-content ceiling.
        #[serde(default)]
        whole_max_bytes: Option<u64>,
        #[serde(default, rename = "_runtime_invocation")]
        _runtime_invocation: Option<serde_json::Value>,
    },
    CatToPath {
        cid: String,
        #[serde(default)]
        path: Option<String>,
        dest: String,
    },
    GetBytes {
        cid: String,
        #[serde(default)]
        path: Option<String>,
    },
    Ls {
        cid: String,
    },
    DownloadDirectory {
        cid: String,
        dest: String,
    },
    Pin {
        cid: String,
        #[serde(default, rename = "_runtime_invocation")]
        _runtime_invocation: Option<serde_json::Value>,
    },
    Unpin {
        cid: String,
        #[serde(default, rename = "_runtime_invocation")]
        _runtime_invocation: Option<serde_json::Value>,
    },
    PinStatus {
        cid: String,
        #[serde(default)]
        include_indirect: bool,
        #[serde(default, rename = "_runtime_invocation")]
        _runtime_invocation: Option<serde_json::Value>,
    },
    EnsureStarted {
        #[serde(default, rename = "_runtime_invocation")]
        _runtime_invocation: Option<serde_json::Value>,
    },
    Health,
    Status,
    Shutdown,
    /// Private store: one DAG as a CAR, read from this repo only.
    RuntimeExportCar {
        cid: String,
        max_bytes: u64,
    },
    /// Public store: imports a Runtime-validated CAR whose header names `root`.
    RuntimePublicImportCar {
        root: String,
        car_base64: String,
    },
    RuntimePublicPin {
        cid: String,
    },
    RuntimePublicProvide {
        cid: String,
        timeout_secs: u64,
    },
    RuntimePublicPeers {},
}

#[derive(Debug, Deserialize)]
struct DirFile {
    path: String,
    data: String, // base64
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StagedFile {
    path: String,
    size: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StagedDirectory {
    root: PathBuf,
    files: Vec<StagedFile>,
    total_bytes: u64,
}

fn valid_root(root: &Path) -> bool {
    root.to_str().is_some_and(|root| {
        root.starts_with('/')
            && root.len() <= 4096
            && !root.contains('\0')
            && root[1..].split('/').count() <= 64
            && !root[1..].split('/').any(|p| matches!(p, "" | "." | ".."))
    })
}

impl StagedDirectory {
    fn valid_shape(&self) -> bool {
        if !valid_root(&self.root)
            || self.files.is_empty()
            || self.files.len() > 33
            || self.total_bytes == 0
            || self.total_bytes > 16 * 1024 * 1024 * 1024
        {
            return false;
        }
        let mut paths = std::collections::BTreeSet::new();
        let mut total = 0u64;
        for file in &self.files {
            if file.path.is_empty()
                || file.path.len() > 256
                || file.path.split('/').count() > 8
                || file.path.split('/').any(|p| {
                    matches!(p, "" | "." | "..")
                        || !p
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                })
                || !paths.insert(file.path.as_str())
            {
                return false;
            }
            let Some(sum) = total.checked_add(file.size) else {
                return false;
            };
            total = sum;
        }
        total == self.total_bytes
            && ["capsule.json", "_elastos_object.json"]
                .iter()
                .all(|required| {
                    self.files
                        .iter()
                        .any(|f| f.path == *required && (1..=65536).contains(&f.size))
                })
            && !self.files.iter().any(|f| {
                f.path
                    .match_indices('/')
                    .any(|(i, _)| paths.contains(&f.path[..i]))
            })
    }
}

const MAX_LOCAL_OBJECT_FILES: usize = 4096;

/// Runtime's descriptor of one complete local Content object directory: the
/// manifest's files plus `_elastos_object.json`, with their recorded sizes.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalObject {
    root: PathBuf,
    files: Vec<StagedFile>,
}

impl LocalObject {
    fn valid_shape(&self) -> bool {
        let mut paths = std::collections::BTreeSet::new();
        // Paths become multipart filenames; quotes and controls cannot pass.
        valid_root(&self.root)
            && (1..=MAX_LOCAL_OBJECT_FILES).contains(&self.files.len())
            && self.files.iter().all(|file| {
                file.path.len() <= 4096
                    && !file.path.split('/').any(|p| matches!(p, "" | "." | ".."))
                    && !file
                        .path
                        .chars()
                        .any(|c| c.is_control() || c == '"' || c == '\\')
                    && paths.insert(file.path.as_str())
            })
            && paths.contains("_elastos_object.json")
            && !self.files.iter().any(|f| {
                f.path
                    .match_indices('/')
                    .any(|(i, _)| paths.contains(&f.path[..i]))
            })
    }
}

fn private_preparation_error() -> Response {
    Response::error(
        "preparation_unavailable",
        "Local content preparation unavailable",
    )
}

fn parse_request(line: &str) -> Result<Request, Response> {
    serde_json::from_str(line).map_err(|error| {
        // Private parse failures can contain descriptor values in serde's error.
        // Keep those values out of the provider-facing response.
        let private = serde_json::from_str::<serde_json::Value>(line)
            .ok()
            .and_then(|v| {
                v.get("op").and_then(|op| op.as_str()).map(|op| {
                    matches!(
                        op,
                        "runtime_prepare_backend"
                            | "runtime_hash_staged_directory"
                            | "runtime_check_capacity"
                            | "runtime_add_local_object"
                            | "runtime_export_car"
                            | "runtime_remove_stored_copy"
                            | "runtime_spare_content"
                            | "runtime_public_import_car"
                            | "runtime_public_pin"
                            | "runtime_public_provide"
                            | "runtime_public_peers"
                    )
                })
            })
            .unwrap_or(false);
        if private {
            private_preparation_error()
        } else {
            Response::error("parse_error", &error.to_string())
        }
    })
}

fn default_filename() -> String {
    "file".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Response {
    Ok {
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<serde_json::Value>,
    },
    Error {
        code: String,
        message: String,
    },
}

impl Response {
    fn ok(data: serde_json::Value) -> Self {
        Response::Ok { data: Some(data) }
    }

    fn ok_empty() -> Self {
        Response::Ok { data: None }
    }

    fn error(code: &str, message: &str) -> Self {
        Response::Error {
            code: code.to_string(),
            message: message.to_string(),
        }
    }
}

// ── State machine ───────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum KuboState {
    Cold,
    Ready,
    Error,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum HostRole {
    #[default]
    User,
    Gateway,
}

impl HostRole {
    fn from_init(config: &serde_json::Value) -> Result<Self, ()> {
        // The role belongs to Runtime's private Init envelope, not arbitrary
        // top-level provider options or the process environment.
        if config.get("runtime_host_role").is_some() {
            return Err(());
        }
        match config
            .get("extra")
            .and_then(|extra| extra.get("runtime_host_role"))
        {
            None => Ok(Self::User),
            Some(serde_json::Value::String(role)) if role == "user" => Ok(Self::User),
            Some(serde_json::Value::String(role)) if role == "gateway" => Ok(Self::Gateway),
            Some(_) => Err(()),
        }
    }

    /// After how many idle seconds Kubo is stopped; a gateway keeps it.
    fn idle_limit(self) -> Option<u64> {
        (self == Self::User).then_some(IDLE_TIMEOUT_SECS)
    }

    fn idle_stop_due(self, last_used: u64, now: u64) -> bool {
        self.idle_limit()
            .is_some_and(|limit| now.saturating_sub(last_used) > limit)
    }
}

// ── Coord file ──────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CoordFile {
    pub(crate) kubo_pid: u32,
    /// Older records and some confined helpers have only the repo lock as proof.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kubo_birth: Option<String>,
    api_port: u16,
    gateway_port: u16,
    started_at: u64,
    last_used: u64,
    /// Set only for a daemon started with `--offline`. A coord file without it
    /// names a daemon from a release that ran Kubo online; it is never borrowed
    /// and is stopped under the startup lock so the repo restarts offline.
    #[serde(default)]
    offline: bool,
    /// Set only for a daemon started on a config with `sync_block_files`. One
    /// without it answers an add before the blocks are on the disk, so it is
    /// not borrowed either and is stopped and started again in the same way.
    #[serde(default)]
    synced: bool,
}

fn kubo_birth(pid: u32) -> Option<String> {
    #[cfg(unix)]
    {
        elastos_common::process_identity::process_identity(pid)
            .ok()
            .flatten()
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        None
    }
}

impl CoordFile {
    /// The kernel identifies this process by its birth or, for a record
    /// without one, by the lock it still holds on this repo.
    fn names_process(&self, repo: &Path) -> bool {
        self.live() && (self.kubo_birth.is_some() || holds_repo_lock(self.kubo_pid, repo))
    }

    /// A recorded birth that no longer matches rules out even a live PID.
    fn live(&self) -> bool {
        is_pid_alive(self.kubo_pid)
            && self
                .kubo_birth
                .as_ref()
                .is_none_or(|birth| kubo_birth(self.kubo_pid).as_ref() == Some(birth))
    }

    /// The lock identifies even a slow daemon. Without it the API has to
    /// identify this repo, within the caller's time for the read.
    fn can_borrow(&self, repo: &Path, limit: Duration) -> bool {
        self.is_current()
            && self.live()
            && !limit.is_zero()
            && (holds_repo_lock(self.kubo_pid, repo)
                || matches!(
                    api_identity(self.api_port, repo, limit.min(KUBO_API_CHECK_TIMEOUT)),
                    ApiIdentity::ThisRepo
                ))
    }

    /// Whether the daemon was started as this release starts one.
    fn is_current(&self) -> bool {
        self.offline && self.synced
    }
}

// ── Provider ────────────────────────────────────────────────────────

struct IpfsProvider {
    host_role: HostRole,
    initialized: bool,
    runtime: KuboRuntime,
    kubo_binary: Option<PathBuf>,
    data_dir: PathBuf,
    repo_dir: PathBuf,
    /// Set by a public Init: this instance is then the public store.
    public: Option<PublicStore>,
}

impl IpfsProvider {
    fn new() -> Self {
        let data_dir = data_dir();
        let repo_dir = data_dir.join("ipfs-repo");
        Self {
            host_role: HostRole::User,
            initialized: false,
            runtime: KuboRuntime::cold(),
            kubo_binary: None,
            data_dir,
            repo_dir,
            public: None,
        }
    }

    /// Whether `main` starts the idle watcher: only for a ready private store
    /// of a user Home. The public store never idles out.
    fn wants_idle_watcher(&self) -> bool {
        self.runtime.is_ready() && self.host_role == HostRole::User && self.public.is_none()
    }

    fn api_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.runtime.api_port())
    }

    fn kubo_cat_bytes(
        &mut self,
        arg: &str,
        timeout: Duration,
        limit: u64,
    ) -> Result<Vec<u8>, KuboCatError> {
        let url = kubo_rpc_url(self.runtime.api_port(), "cat", &[("arg", arg)]);
        let context = format!("kubo cat -> {url}");
        let resp =
            Self::kubo_cat_response(ureq::post(&url).timeout(timeout).call(), &context, arg)?;
        let bytes = read_whole_content(self.cat_body(resp), sharing::INTERRUPTED, limit)
            .map_err(KuboCatError::Failed)?;
        update_coord_last_used(&self.data_dir);
        Ok(bytes)
    }

    fn kubo_cat_response(
        result: Result<ureq::Response, ureq::Error>,
        context: &str,
        arg: &str,
    ) -> Result<ureq::Response, KuboCatError> {
        match result {
            Ok(resp) if resp.status() == 200 => Ok(resp),
            Ok(resp) => Err(KuboCatError::Failed(format!(
                "{context} -> HTTP {} for {arg}",
                resp.status()
            ))),
            Err(ureq::Error::Status(code, resp)) => Err(KuboCatError::of_status(
                format!("{context}: status code {code}"),
                resp,
                arg,
            )),
            Err(cause) => Err(KuboCatError::Failed(sharing::cut_off(cause))),
        }
    }

    fn kubo_cat_to_path(
        &mut self,
        arg: &str,
        dest: &Path,
        timeout: Duration,
    ) -> Result<u64, String> {
        let url = kubo_rpc_url(
            self.runtime.api_port(),
            "cat",
            &[("arg", arg), ("offline", "true")],
        );
        match ureq::post(&url).timeout(timeout).call() {
            Ok(resp) if resp.status() == 200 => {
                let written = copy_reader_to_path(self.cat_body(resp), dest)?;
                update_coord_last_used(&self.data_dir);
                Ok(written)
            }
            Ok(resp) => Err(format!("kubo cat -> HTTP {} for {}", resp.status(), arg)),
            Err(ureq::Error::Transport(cause)) => Err(sharing::cut_off(cause)),
            Err(e) => Err(format!("kubo cat -> {} for {}", e, arg)),
        }
    }

    /// One whole read of `arg` from this node's repo, refused once it passes
    /// `limit` bytes. Kubo runs offline, so a miss fails at once and Content
    /// goes to Carrier; no pin or gateway retry could find more.
    fn fetch_bytes(&mut self, arg: &str, limit: u64) -> Result<Vec<u8>, KuboCatError> {
        self.ensure_kubo().map_err(KuboCatError::Failed)?;
        self.kubo_cat_bytes(arg, LARGE_HTTP_TIMEOUT, limit)
    }

    /// One whole read of `arg` from this node's repo only, refused once it
    /// passes `limit` bytes. No network search, pin or gateway fallback. Kubo
    /// path cat of a missing DAG can keep an offline call open, so a short
    /// probe (as in `cat_bounded`) fails a miss before the full read.
    fn local_whole_bytes(&mut self, arg: &str, limit: u64) -> Result<Vec<u8>, KuboCatError> {
        self.ensure_kubo()
            .map_err(|e| format!("local content backend is not ready: {e}"))
            .map_err(KuboCatError::Failed)?;
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .try_proxy_from_env(false)
            .build();
        let probe = kubo_rpc_url(
            self.runtime.api_port(),
            "cat",
            &[
                ("arg", arg),
                ("offline", "true"),
                ("timeout", BOUNDED_READ_KUBO_TIMEOUT),
                ("length", "1"),
            ],
        );
        let probe_call = agent.post(&probe).timeout(BOUNDED_READ_TIMEOUT).call();
        Self::kubo_cat_response(probe_call, "kubo local cat", arg)?;
        let url = kubo_rpc_url(
            self.runtime.api_port(),
            "cat",
            &[
                ("arg", arg),
                ("offline", "true"),
                ("timeout", LOCAL_WHOLE_READ_KUBO_TIMEOUT),
            ],
        );
        let read_call = agent.post(&url).timeout(LOCAL_WHOLE_READ_TIMEOUT).call();
        let resp = Self::kubo_cat_response(read_call, "kubo local cat", arg)?;
        let bytes = read_whole_content(self.cat_body(resp), sharing::INTERRUPTED, limit)
            .map_err(KuboCatError::Failed)?;
        update_coord_last_used(&self.data_dir);
        Ok(bytes)
    }

    fn fetch_to_path(&mut self, arg: &str, dest: &Path) -> Result<u64, String> {
        // Dest copies borrow a local repo hit, then Content fails over to
        // Carrier.
        if self.ensure_kubo().is_ok() {
            self.kubo_cat_to_path(arg, dest, LARGE_HTTP_TIMEOUT)
        } else {
            Err("local dest cat backend is not ready".into())
        }
    }

    fn handle(&mut self, req: Request) -> Response {
        // A bounded read takes its guard after validating the range.
        let _use = if self.initialized
            && self.public.is_none()
            && !matches!(
                req,
                Request::Shutdown
                    | Request::Init { .. }
                    | Request::Cat {
                        bounded_read: true,
                        ..
                    }
            )
            && self.data_dir.join("ipfs-coord").is_dir()
        {
            match sharing::using(&self.data_dir, Instant::now() + KUBO_STOP_TIMEOUT) {
                Ok(guard) => Some(guard),
                Err(_) => {
                    return match req {
                        Request::RuntimePrepareBackend { .. }
                        | Request::RuntimeCheckCapacity { .. }
                        | Request::RuntimeHashStagedDirectory { .. }
                        | Request::RuntimeAddLocalObject { .. }
                        | Request::RuntimeSpareContent { .. }
                        | Request::RuntimeRemoveStoredCopy { .. }
                        | Request::RuntimeExportCar { .. } => private_preparation_error(),
                        _ if public_store::public_only_op(&req) => private_preparation_error(),
                        _ => Response::error("kubo_unavailable", "Kubo is stopping"),
                    };
                }
            }
        } else {
            None
        };
        // A bounded read checks a borrowed engine within its own deadline.
        // Other file operations check it in ensure_kubo. Always reap our own.
        if self.runtime.child_pid().is_some()
            || matches!(
                req,
                Request::Init { .. }
                    | Request::Health
                    | Request::RuntimeCheckCapacity { .. }
                    | Request::RuntimeHashStagedDirectory { .. }
            )
        {
            self.settle_ended_engine();
        }
        if self.public.is_some() {
            return self.handle_public(req);
        }
        if public_store::public_only_op(&req) {
            return Response::error(
                "private_store_op_refused",
                "This operation belongs to the public IPFS store",
            );
        }
        match req {
            Request::RuntimePrepareBackend {} => {
                if !cfg!(any(target_os = "linux", target_os = "macos")) {
                    return private_preparation_error();
                }
                match self.ensure_kubo() {
                    Ok(()) => {
                        #[cfg(any(target_os = "linux", target_os = "macos"))]
                        {
                            if let Err(error) =
                                directory_hash::seal_backend_repository(&self.repo_dir)
                            {
                                eprintln!("ipfs-provider: private repository seal failed: {error}");
                                self.retire_to_error(Instant::now() + KUBO_STOP_TIMEOUT, None);
                                return private_preparation_error();
                            }
                            match directory_hash::verify_backend(self) {
                                Ok(()) => Response::ok_empty(),
                                Err(error) => {
                                    eprintln!(
                                        "ipfs-provider: private readiness probe failed: {error}"
                                    );
                                    self.retire_to_error(Instant::now() + KUBO_STOP_TIMEOUT, None);
                                    private_preparation_error()
                                }
                            }
                        }
                        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                        {
                            private_preparation_error()
                        }
                    }
                    Err(error) => {
                        eprintln!("ipfs-provider: private readiness failed: {error}");
                        private_preparation_error()
                    }
                }
            }
            Request::RuntimeCheckCapacity { required_bytes } => {
                if !(1..=MAX_CAPACITY_REQUIRED_BYTES).contains(&required_bytes) {
                    return private_preparation_error();
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                {
                    match directory_hash::check_capacity(self, required_bytes) {
                        Ok(observation) => {
                            // A model download reaches Kubo only through these checks.
                            update_coord_last_used(&self.data_dir);
                            Response::ok(serde_json::json!(observation))
                        }
                        Err(error) => {
                            eprintln!(
                                "ipfs-provider: private capacity observation failed: {error}"
                            );
                            private_preparation_error()
                        }
                    }
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                {
                    private_preparation_error()
                }
            }
            Request::RuntimeHashStagedDirectory { directory } => {
                if !directory.valid_shape() {
                    return private_preparation_error();
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                {
                    match directory_hash::hash_directory(self, &directory) {
                        Ok(cid) => {
                            update_coord_last_used(&self.data_dir);
                            Response::ok(serde_json::json!({"cid":cid}))
                        }
                        Err(error) => {
                            eprintln!("ipfs-provider: private directory hash failed: {error}");
                            private_preparation_error()
                        }
                    }
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                {
                    private_preparation_error()
                }
            }
            Request::RuntimeAddLocalObject {
                object,
                include_file_cids,
            } => {
                if !object.valid_shape() {
                    return private_preparation_error();
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                {
                    if let Err(error) = self.ensure_kubo() {
                        eprintln!("ipfs-provider: local object backend unavailable: {error}");
                        return private_preparation_error();
                    }
                    match self.kubo_add_local_object(&object, include_file_cids) {
                        Ok(data) => Response::ok(data),
                        Err(error) => {
                            eprintln!("ipfs-provider: local object import failed: {error}");
                            private_preparation_error()
                        }
                    }
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                {
                    private_preparation_error()
                }
            }
            Request::Init { config } => self.init(config),
            Request::RuntimeSpareContent { clear } => self
                .spare_content(clear)
                .map(|bytes| Response::ok(serde_json::json!(bytes)))
                .unwrap_or_else(private_preparation_error),
            Request::RuntimeRemoveStoredCopy {
                root,
                cid,
                id,
                shared,
            } => match self.remove_stored_copy(&root, &cid, &id, shared) {
                Some(deleted) => Response::ok(serde_json::json!(deleted)),
                None => Response::error(
                    "copy_unconfirmed",
                    "Home could not confirm deletion of the stored copy.",
                ),
            },
            Request::AddBytes {
                wrap,
                data,
                filename,
                pin,
                cid_version,
                raw_leaves,
                ..
            } => self.add_bytes(&data, &filename, pin, wrap, cid_version, raw_leaves),
            Request::AddPath {
                path,
                pin,
                cid_version,
                raw_leaves,
                ..
            } => self.add_path(&path, pin, cid_version, raw_leaves),
            Request::AddDirectory {
                files,
                pin,
                include_file_cids,
                ..
            } => self.add_directory(files, pin, include_file_cids),
            Request::Cat {
                cid,
                path,
                bounded_read,
                max_bytes,
                whole_max_bytes,
                _runtime_invocation,
            } => {
                if bounded_read && whole_max_bytes.is_none() {
                    self.cat_bounded(
                        &cid,
                        path.as_deref(),
                        _runtime_invocation.as_ref(),
                        max_bytes,
                    )
                } else if bounded_read || max_bytes.is_some() {
                    Response::error("bounded_read_failed", "Bounded content read failed")
                } else {
                    self.cat(&cid, path.as_deref(), whole_max_bytes)
                }
            }
            Request::CatToPath { cid, path, dest } => {
                self.cat_to_path(&cid, path.as_deref(), &dest)
            }
            Request::GetBytes { cid, path } => self.cat(&cid, path.as_deref(), None),
            Request::Ls { cid } => self.ls(&cid),
            Request::DownloadDirectory { cid, dest } => self.download_directory(&cid, &dest),
            Request::Pin { cid, .. } => self.pin(&cid),
            Request::Unpin { cid, .. } => self.unpin(&cid),
            Request::PinStatus {
                cid,
                include_indirect,
                ..
            } => self.check_pin(&cid, include_indirect),
            Request::EnsureStarted { .. } => self.ensure_started(),
            Request::Health => self.health(),
            Request::Status => self.status(),
            Request::Shutdown => self.shutdown(),
            Request::RuntimeExportCar { cid, max_bytes } => self.export_car(&cid, max_bytes),
            Request::RuntimePublicImportCar { .. }
            | Request::RuntimePublicPin { .. }
            | Request::RuntimePublicProvide { .. }
            | Request::RuntimePublicPeers {} => public_store::public_op_refused(),
        }
    }

    // ── Init ────────────────────────────────────────────────────────

    fn init(&mut self, config: serde_json::Value) -> Response {
        let Ok(host_role) = HostRole::from_init(&config) else {
            return Response::error("invalid_config", "Invalid Runtime IPFS host role");
        };
        let Ok(store_mode) = StoreMode::from_init(&config) else {
            return Response::error("invalid_config", "Invalid Runtime IPFS store mode");
        };
        let public = match store_mode {
            StoreMode::Public => match PublicInit::from_init(&config) {
                Ok(settings) => Some(settings),
                Err(error) => return Response::error("invalid_config", &error),
            },
            StoreMode::Private if PublicInit::requested(&config) => {
                return Response::error(
                    "invalid_config",
                    "Public IPFS settings need the public store mode",
                );
            }
            StoreMode::Private => None,
        };
        let extra = config.get("extra").unwrap_or(&config);
        let selected_root = if let Some(base_path) = config
            .get("base_path")
            .and_then(serde_json::Value::as_str)
            .or_else(|| extra.get("data_dir").and_then(serde_json::Value::as_str))
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            let path = PathBuf::from(base_path);
            if !path.is_absolute() {
                return Response::error(
                    "invalid_config",
                    "ipfs-provider data_dir must be absolute",
                );
            }
            path
        } else {
            self.data_dir.clone()
        };
        if self.initialized && (self.host_role != host_role || self.data_dir != selected_root) {
            return Response::error(
                "invalid_config",
                "Runtime IPFS role and data root are fixed at Init",
            );
        }
        if self.initialized && self.public.as_ref().map(|store| &store.settings) != public.as_ref()
        {
            return Response::error(
                "invalid_config",
                "Runtime IPFS store mode and public settings are fixed at Init",
            );
        }
        if let Some(settings) = public {
            return self.init_public(host_role, selected_root, settings);
        }
        if self.initialized {
            return Response::ok(
                serde_json::json!({"provider":"ipfs-provider", "state":self.runtime.wire_state(),
                "runtime_host_role":self.host_role}),
            );
        }
        self.host_role = host_role;
        self.data_dir = selected_root;
        self.repo_dir = self.data_dir.join("ipfs-repo");

        // Kubo runs offline as a local content store: it keeps no swarm, so
        // there is no connection to peer.
        if extra.get("peering").is_some() {
            eprintln!("ipfs-provider: ignoring peering; provider is local-IPFS only");
        }
        if extra.get("gateways").is_some() {
            eprintln!("ipfs-provider: ignoring gateway override; provider is local-IPFS only");
        }

        // Find Kubo binary
        match find_kubo_binary(&self.data_dir) {
            Some(path) => {
                eprintln!("ipfs-provider: found kubo at {}", path.display());
                self.kubo_binary = Some(path);
            }
            None => {
                eprintln!("ipfs-provider: kubo not found. Run: elastos setup --with kubo");
            }
        }

        // Borrow a running current Kubo. One that an earlier release started
        // online, or without synced block files, is asked to stop through its
        // API now; the next operation starts the repo as this release does.
        // A record that no longer names this repo's Kubo goes, and the program
        // that has its PID now is left alone.
        let activity = sharing::using(&self.data_dir, Instant::now()).ok();
        if let Some(coord) = activity
            .as_ref()
            .and_then(|_| read_coord_file(&self.data_dir))
        {
            if coord.is_current() && kubo_runs(&coord, &self.repo_dir) {
                eprintln!(
                    "ipfs-provider: reusing existing Kubo (pid={}, api={})",
                    coord.kubo_pid, coord.api_port
                );
                self.runtime = KuboRuntime::borrowed(&coord);
                update_coord_last_used(&self.data_dir);
            } else if let Err(error) =
                settle_coord_with_lock(&coord, &self.data_dir, &self.repo_dir)
            {
                eprintln!("ipfs-provider: {error}");
            }
        }

        self.initialized = true;
        eprintln!(
            "ipfs-provider: Runtime host role {:?}; idle stop {}",
            self.host_role,
            if self.host_role == HostRole::Gateway {
                "disabled"
            } else {
                "600s"
            }
        );
        write_idle_record(&self.data_dir, &IdleRecord::new(self.host_role));
        Response::ok(serde_json::json!({
            "provider": "ipfs-provider",
            "state": self.runtime.wire_state(),
            "runtime_host_role": self.host_role,
        }))
    }

    /// A public Init: the instance owns only the public paths, so the private
    /// coord, migration and idle stop never apply to it.
    fn init_public(
        &mut self,
        host_role: HostRole,
        selected_root: PathBuf,
        settings: PublicInit,
    ) -> Response {
        if !self.initialized {
            self.host_role = host_role;
            self.data_dir = selected_root;
            self.repo_dir = public_store::public_repo_dir(&self.data_dir);
            tracing::info!(
                swarm_port = settings.swarm_port,
                peers = settings.peers.len(),
                bootstrap = settings.bootstrap.len(),
                "public IPFS store selected"
            );
            self.public = Some(PublicStore::new(settings));
            self.kubo_binary = find_kubo_binary(&self.data_dir);
            if self.kubo_binary.is_none() {
                tracing::warn!("kubo not found. Run: elastos setup --with kubo");
            }
            self.initialized = true;
        }
        Response::ok(serde_json::json!({
            "provider": "ipfs-provider",
            "state": self.runtime.wire_state(),
            "runtime_host_role": self.host_role,
            "runtime_store_mode": "public",
        }))
    }

    // ── Ensure Kubo is running ──────────────────────────────────────

    /// Reap our own child even if another provider has replaced its record.
    /// Operations that use a borrowed engine directly need proof of ownership
    /// or a reply from this repo before taking its addresses.
    fn settle_ended_engine(&mut self) {
        if self.public.is_some() {
            self.public_running();
            return;
        }
        if let Some(child) = self.runtime.child_mut() {
            if matches!(child.try_wait(), Ok(Some(_))) {
                let pid = child.id();
                kubo_runtime::remove_owned_coord(&coord_file_path(&self.data_dir), false, pid);
                self.runtime = match self.runtime.last_error() {
                    Some(error) => KuboRuntime::cold_with_error(error),
                    None => KuboRuntime::cold(),
                };
            }
        } else if self.runtime.is_ready() {
            match read_coord_file(&self.data_dir) {
                Some(coord) if coord.can_borrow(&self.repo_dir, KUBO_API_CHECK_TIMEOUT) => {
                    self.runtime.follow(&coord);
                }
                _ => self.runtime = KuboRuntime::cold(),
            }
        }
    }

    /// Every Kubo use goes through here, never past it on `state == Ready`:
    /// the idle watcher stops Kubo from another thread and only removes the
    /// coord file, so `Ready` can outlive the daemon. The liveness check
    /// below is what notices that and starts Kubo again.
    fn ensure_kubo(&mut self) -> Result<(), String> {
        if self.runtime.child_pid().is_some() {
            self.settle_ended_engine();
        }
        if self.runtime.is_ready() {
            // Verify still alive and offline
            if let Some(coord) = read_coord_file(&self.data_dir) {
                if coord.is_current() && kubo_runs(&coord, &self.repo_dir) {
                    self.runtime.follow(&coord);
                    update_coord_last_used(&self.data_dir);
                    return Ok(());
                }
            }
            self.reap_previous_kubo()?;
            self.runtime = KuboRuntime::cold();
        }

        if self.runtime.is_unreaped()
            && !self.retire_to_error(Instant::now() + KUBO_STOP_TIMEOUT, None)
        {
            return Err("The previous Kubo is not reaped yet".to_string());
        }

        if !matches!(
            self.runtime,
            KuboRuntime::Cold {
                wire_state: KuboState::Cold,
                ..
            }
        ) {
            self.runtime = KuboRuntime::cold();
        }

        // Ensure Kubo binary exists
        if self.kubo_binary.is_none() {
            return Err("kubo not found. Run: elastos setup --with kubo".to_string());
        }

        // Use lockfile protocol to safely start Kubo
        self.start_kubo_with_lock()
    }

    fn start_kubo_with_lock(&mut self) -> Result<(), String> {
        let lockfile = open_startup_lock(&self.data_dir)?;

        // Another process that holds the lock starts Kubo, or it only looks
        // after the record and leaves the start to this one.
        let start = Instant::now();
        while !try_flock_exclusive(&lockfile) {
            if start.elapsed() > LOCKFILE_POLL_TIMEOUT {
                return Err("Kubo startup timed out waiting for another process".to_string());
            }
            std::thread::sleep(LOCKFILE_POLL_INTERVAL);
            if let Some(coord) = read_coord_file(&self.data_dir) {
                if coord.is_current() && kubo_runs(&coord, &self.repo_dir) {
                    self.runtime = KuboRuntime::borrowed(&coord);
                    return Ok(());
                }
            }
        }

        // We got the lock — check coord file again (another process may have finished)
        if let Some(coord) = read_coord_file(&self.data_dir) {
            if coord.is_current() && kubo_runs(&coord, &self.repo_dir) {
                self.runtime = KuboRuntime::borrowed(&coord);
                mark_coord_used(&self.data_dir, coord);
                // Lock is released on drop
                return Ok(());
            }
            if coord.is_current() {
                // Another provider's Kubo may only be slow. It holds the
                // repo then, and its coord stays for the next try.
                self.reap_previous_kubo()?;
                if is_pid_alive(coord.kubo_pid) && !repo_lock_is_free(&self.repo_dir) {
                    return Err(format!(
                        "Kubo pid {} gave no clear identity answer and the repo is locked",
                        coord.kubo_pid
                    ));
                }
                sharing::remove_matching(&self.data_dir, &coord);
            } else {
                retire_earlier_coord(&coord, &self.data_dir, &self.repo_dir)?;
            }
        }

        // Start Kubo (lock is released on drop)
        self.start_kubo(None)
    }

    fn start_kubo(&mut self, read_by: Option<Instant>) -> Result<(), String> {
        self.reap_previous_kubo()?;
        let binary = self.kubo_binary.as_ref().ok_or("Kubo binary not found")?;

        // Handover uses a complete repo. It has no budget for initialization.
        if let Some(deadline) = read_by {
            if Instant::now() + kubo_runtime::MIN_REAP_WAIT >= deadline {
                return Err("bounded read deadline passed".into());
            }
        } else if let Err(error) = set_up_repo(binary, &self.repo_dir) {
            self.runtime = KuboRuntime::error_without_detail();
            return Err(error);
        }

        // Bind free ports
        let api_port = bind_free_port().map_err(|e| format!("Failed to bind API port: {}", e))?;
        let gw_port =
            bind_free_port().map_err(|e| format!("Failed to bind gateway port: {}", e))?;

        // Kubo v0.40.x has no --gateway flag, so the loopback gateway lives in
        // the repo config, rewritten with the local-store settings each start.
        if let Err(error) = write_local_store_config(&self.repo_dir, gw_port) {
            self.runtime = KuboRuntime::error_without_detail();
            return Err(error);
        }

        // Start Kubo daemon under the RAII startup guard so timeouts/early exits kill & reap it.
        let mut command = Command::new(binary);
        command
            .args(kubo_daemon_args(api_port))
            .env("IPFS_PATH", &self.repo_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let child = spawn_kubo(command).map_err(|e| {
            self.runtime = KuboRuntime::error_without_detail();
            format!("Failed to spawn kubo: {}", e)
        })?;

        let mut starting = StartingChild::new_private(child, &self.data_dir, api_port, gw_port);
        let reap_by = || read_by.unwrap_or_else(|| Instant::now() + KUBO_STOP_TIMEOUT);
        starting.set_reap_deadline(reap_by());
        let pid = starting.pid();
        eprintln!(
            "ipfs-provider: spawned kubo pid={} api_port={}",
            pid, api_port
        );
        let (stderr, stderr_ended) = public_store::drain_stderr(starting.take_stderr());

        // Health poll until ready
        let health_url = kubo_rpc_url(api_port, "id", &[]);
        let start = Instant::now();
        let until = read_by
            .map(|end| end - kubo_runtime::MIN_REAP_WAIT)
            .unwrap_or(start + KUBO_STARTUP_TIMEOUT);
        let left = || until.saturating_duration_since(Instant::now());
        loop {
            if left().is_zero() {
                let err = match read_by {
                    Some(_) => "bounded read deadline passed".to_string(),
                    None => format!(
                        "Kubo health timeout after {}s",
                        KUBO_STARTUP_TIMEOUT.as_secs()
                    ),
                };
                if starting.kill_and_reap(reap_by()) {
                    self.runtime = KuboRuntime::error(err.clone());
                } else {
                    self.runtime = starting.into_unreaped(None, err.clone());
                }
                return Err(err);
            }

            // Check if process died
            if let Ok(Some(status)) = starting.try_wait_exited() {
                let _ = stderr_ended.recv_timeout(left().min(Duration::from_millis(500)));
                let said = stderr.lock().map(|said| said.clone()).unwrap_or_default();
                let stderr_tail = match String::from_utf8_lossy(&said).trim() {
                    "" => String::new(),
                    said => format!(" stderr: {said}"),
                };
                let err = format!(
                    "Kubo exited during startup with status: {}{}",
                    status, stderr_tail
                );
                if starting.kill_and_reap(reap_by()) {
                    self.runtime = KuboRuntime::error(err.clone());
                } else {
                    self.runtime = starting.into_unreaped(None, err.clone());
                }
                return Err(err);
            }

            let limit = left().min(Duration::from_secs(5));
            let healthy = if limit.is_zero() {
                false
            } else if read_by.is_some() {
                matches!(
                    api_identity(api_port, &self.repo_dir, limit),
                    ApiIdentity::ThisRepo
                )
            } else {
                ureq::post(&health_url)
                    .timeout(limit)
                    .call()
                    .is_ok_and(|resp| resp.status() == 200)
            };
            if healthy {
                eprintln!(
                    "ipfs-provider: kubo ready (took {:.1}s)",
                    start.elapsed().as_secs_f64()
                );
                break;
            }
            let interval = match read_by {
                Some(_) => KUBO_STOP_POLL_INTERVAL,
                None => HEALTH_POLL_INTERVAL,
            };
            std::thread::sleep(left().min(interval));
        }

        // Write coord file (atomic) and commit child ownership into Ready.
        let coord = CoordFile {
            kubo_pid: pid,
            kubo_birth: kubo_birth(pid),
            api_port,
            gateway_port: gw_port,
            started_at: now_unix_secs(),
            last_used: now_unix_secs(),
            offline: true,
            synced: true,
        };
        // Without a record nobody finds this engine again, and it holds the
        // store. The old handover stays for the next one who asks.
        if !write_coord_file(&self.data_dir, &coord) {
            let err = "Kubo was stopped: its record could not be written".to_string();
            self.runtime = if starting.kill_and_reap(reap_by()) {
                KuboRuntime::error(err.clone())
            } else {
                starting.into_unreaped(None, err.clone())
            };
            return Err(err);
        }
        sharing::started(&self.data_dir);
        self.runtime = starting.commit_ready(None);

        Ok(())
    }

    fn reap_previous_kubo(&mut self) -> Result<(), String> {
        let Some(child) = self.runtime.child_mut() else {
            return Ok(());
        };
        let mut deadline = Instant::now() + KUBO_STOP_TIMEOUT;
        let mut forced = false;
        loop {
            if child
                .try_wait()
                .map_err(|error| format!("Previous Kubo exit check failed: {error}"))?
                .is_some()
            {
                self.runtime.take_child();
                return Ok(());
            }
            if Instant::now() >= deadline {
                if forced {
                    return Err("Previous Kubo did not exit; replacement refused".into());
                }
                // Keep ownership until the stopped daemon releases its repo lock.
                // A concurrent exit can make kill fail; the next poll still reaps it.
                if child.kill().is_err() {
                    ask_kubo_to_stop(child.id());
                }
                forced = true;
                deadline = Instant::now() + KUBO_STOP_TIMEOUT;
            }
            std::thread::sleep(LOCKFILE_POLL_INTERVAL);
        }
    }

    // ── Write ops ───────────────────────────────────────────────────

    fn add_bytes(
        &mut self,
        data_b64: &str,
        filename: &str,
        pin: bool,
        wrap: bool,
        cid_version: Option<u8>,
        raw_leaves: Option<bool>,
    ) -> Response {
        if let Err(e) = self.ensure_kubo() {
            return Response::error("kubo_unavailable", &e);
        }

        let bytes = match BASE64.decode(data_b64) {
            Ok(b) => b,
            Err(e) => return Response::error("invalid_base64", &e.to_string()),
        };

        match self.kubo_add_bytes(&bytes, filename, pin, wrap, cid_version, raw_leaves) {
            Ok(data) => Response::ok(data),
            Err(e) => Response::error("add_failed", &e),
        }
    }

    fn add_path(
        &mut self,
        path: &str,
        pin: bool,
        cid_version: Option<u8>,
        raw_leaves: Option<bool>,
    ) -> Response {
        if let Err(e) = self.ensure_kubo() {
            return Response::error("kubo_unavailable", &e);
        }

        let file_path = Path::new(path);
        if !file_path.is_absolute() {
            return Response::error("invalid_path", "Path must be absolute");
        }
        if let Err(e) = validate_source_path(&self.data_dir, file_path) {
            return Response::error("path_not_allowed", &e);
        }
        if !file_path.exists() {
            return Response::error("not_found", &format!("File not found: {}", path));
        }

        match self.kubo_add_path(file_path, pin, cid_version, raw_leaves) {
            Ok(cid) => Response::ok(serde_json::json!({ "cid": cid })),
            Err(e) => Response::error("add_failed", &e),
        }
    }

    fn add_directory(
        &mut self,
        files: Vec<DirFile>,
        pin: bool,
        include_file_cids: bool,
    ) -> Response {
        if let Err(e) = self.ensure_kubo() {
            return Response::error("kubo_unavailable", &e);
        }

        match self.kubo_add_directory(files, pin, include_file_cids) {
            Ok(data) => Response::ok(data),
            Err(e) => Response::error("add_failed", &e),
        }
    }

    // ── Read ops ────────────────────────────────────────────────────

    fn cat_bounded(
        &mut self,
        cid: &str,
        path: Option<&str>,
        invocation: Option<&serde_json::Value>,
        max_bytes: Option<u64>,
    ) -> Response {
        let result = (|| -> Result<serde_json::Value, String> {
            let invocation = invocation.ok_or("bounded read requires Runtime invocation")?;
            if invocation["schema"] != "elastos.provider.invocation/v1"
                || invocation["target"] != "ipfs"
                || invocation["op"] != "cat"
                || invocation["transport"] != "runtime-local-provider-plane"
                || !matches!(invocation["transfer"].as_str(), Some("bytes" | "stream"))
            {
                return Err("invalid bounded read invocation".into());
            }
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Range {
                start: u64,
                end: u64,
            }
            let range: Option<Range> = if let Some(max) = max_bytes {
                if !(1..=MAX_BOUNDED_READ_BYTES).contains(&max)
                    || path != Some("_elastos_object.json")
                    || invocation.get("range").is_some_and(|v| !v.is_null())
                    || invocation
                        .pointer("/progress/expected_bytes")
                        .is_some_and(|v| !v.is_null())
                {
                    return Err("invalid complete metadata request".into());
                }
                None
            } else {
                Some(
                    serde_json::from_value(invocation["range"].clone())
                        .map_err(|_| "bounded read requires a closed range")?,
                )
            };
            let length = if let Some(range) = &range {
                range
                    .end
                    .checked_sub(range.start)
                    .and_then(|n| n.checked_add(1))
                    .filter(|n| *n <= MAX_BOUNDED_READ_BYTES)
                    .ok_or("bounded read range exceeds limit")?
            } else {
                max_bytes.ok_or("missing metadata bound")?
            };
            if let Some(expected) = invocation
                .pointer("/progress/expected_bytes")
                .filter(|v| !v.is_null())
            {
                if expected.as_u64() != Some(length) {
                    return Err("bounded read expected length mismatch".into());
                }
            }
            let path = path.unwrap_or("");
            if cid.is_empty()
                || cid.len() > 128
                || !cid.bytes().all(|b| b.is_ascii_alphanumeric())
                || path.len() > 1024
                || (!path.is_empty()
                    && path.split('/').any(|part| {
                        part.is_empty()
                            || part == "."
                            || part == ".."
                            || !part
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                    }))
            {
                return Err("invalid bounded content identity".into());
            }
            // A cold or idle store still needs explicit preparation.
            if !self.runtime.is_ready() || self.runtime.api_port() == 0 {
                return Err("bounded read backend is not ready".into());
            }
            // The process that holds the repo is its Kubo. It need not say so
            // first: a slow one would spend the time of the read on that.
            let deadline = Instant::now() + BOUNDED_READ_TIMEOUT;
            let _use = sharing::using(&self.data_dir, deadline).map_err(|e| e.to_string())?;
            if let Err(error) = self.bounded_backend(deadline) {
                self.runtime.leave_ready();
                return Err(error);
            }
            let arg = if path.is_empty() {
                cid.to_string()
            } else {
                format!("{cid}/{path}")
            };
            update_coord_last_used(&self.data_dir);
            let agent = ureq::AgentBuilder::new()
                .redirects(0)
                .try_proxy_from_env(false)
                .build();
            // A bounded read is the local-repo probe before Carrier
            // availability. Searching DHT here would spend the whole
            // deadline on a miss and then still fail over. Kubo path cat
            // of a missing DAG also keeps the HTTP call open with
            // offline=true; a short API timeout fails that miss. A local
            // 64 KiB hit still returns the bounded range after Ready.
            let (offset_value, length_value) = match &range {
                Some(range) => (Some(range.start.to_string()), length.to_string()),
                None => (None, (length + 1).to_string()),
            };
            let mut query = vec![
                ("arg", arg.as_str()),
                ("offline", "true"),
                ("timeout", BOUNDED_READ_KUBO_TIMEOUT),
            ];
            if let Some(offset_value) = &offset_value {
                query.push(("offset", offset_value));
            }
            query.push(("length", &length_value));
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or("bounded read deadline passed")?;
            let request = agent
                .post(&kubo_rpc_url(self.runtime.api_port(), "cat", &query))
                .set("Accept-Encoding", "identity")
                .timeout(remaining);
            let response = request.call().map_err(|e| match e {
                ureq::Error::Transport(cause) => sharing::cut_off(cause),
                _ => e.to_string(),
            })?;
            let declared_length = response
                .header("Content-Length")
                .map(|value| {
                    value
                        .parse::<u64>()
                        .map_err(|_| "invalid bounded response length")
                })
                .transpose()?;
            if response.status() != 200
                || response
                    .header("Content-Encoding")
                    .is_some_and(|v| v != "identity")
                || declared_length.is_some_and(|n| {
                    if range.is_some() {
                        n != length
                    } else {
                        n > length
                    }
                })
            {
                return Err("invalid bounded read response".into());
            }
            let mut bytes = Vec::with_capacity(length as usize + 1);
            self.cat_body(response)
                .take(length + 1)
                .read_to_end(&mut bytes)
                .map_err(sharing::cut_off)?;
            if (range.is_some() && bytes.len() as u64 != length)
                || declared_length.is_some_and(|n| bytes.len() as u64 != n)
                || (range.is_none() && (bytes.is_empty() || bytes.len() as u64 > length))
            {
                return Err("bounded read response length mismatch".into());
            }
            update_coord_last_used(&self.data_dir);
            if range.is_none() {
                return Ok(serde_json::json!({"data":BASE64.encode(&bytes),
                    "_runtime_complete_metadata":{"schema":"elastos.provider.complete-metadata/v1",
                        "cid":cid,"path":path,"max_bytes":length,"actual_bytes":bytes.len(),"completed":true}}));
            }
            let range = range.ok_or("missing applied range")?;
            Ok(serde_json::json!({
                "data": BASE64.encode(&bytes),
                "_runtime_applied_range": {
                    "schema": "elastos.provider.applied-range/v1",
                    "cid": cid, "path": path, "start": range.start, "end": range.end
                }
            }))
        })();
        match result {
            Ok(data) => Response::ok(data),
            Err(error) if error == sharing::INTERRUPTED => {
                Response::error("bounded_read_failed", sharing::INTERRUPTED)
            }
            Err(error) => {
                eprintln!("ipfs-provider: bounded read failed: {error}");
                Response::error("bounded_read_failed", "Bounded content read failed")
            }
        }
    }

    /// One whole file, refused once it passes `whole_max_bytes` (when given)
    /// or the shared whole-content ceiling. A read with `whole_max_bytes`
    /// comes from this node's repo only.
    fn cat(&mut self, cid: &str, path: Option<&str>, whole_max_bytes: Option<u64>) -> Response {
        let limit = match whole_max_bytes {
            None => WHOLE_CONTENT_CEILING,
            Some(limit) if (1..=WHOLE_CONTENT_CEILING).contains(&limit) => limit,
            Some(_) => {
                return Response::error(
                    "invalid_request",
                    "whole_max_bytes must be between 1 and the whole-content ceiling",
                )
            }
        };
        let arg = match path {
            Some(p) if !p.is_empty() => format!("{}/{}", cid, p.trim_start_matches('/')),
            _ => cid.to_string(),
        };

        let result = if whole_max_bytes.is_some() {
            self.local_whole_bytes(&arg, limit)
        } else {
            self.fetch_bytes(&arg, limit)
        };
        match result {
            Ok(bytes) => Response::ok(serde_json::json!({
                "data": BASE64.encode(&bytes)
            })),
            // A folder held here that has no such file: a final answer, not
            // a failed read.
            Err(KuboCatError::NoSuchPath(e)) => Response::error("not_found", &e),
            Err(KuboCatError::Failed(e)) => Response::error("cat_failed", &e),
        }
    }

    fn cat_to_path(&mut self, cid: &str, path: Option<&str>, dest: &str) -> Response {
        // Path safety validation
        let dest_path = Path::new(dest);
        if let Err(e) = validate_dest_path(&self.data_dir, dest_path) {
            return Response::error("invalid_dest", &e);
        }

        let arg = match path {
            Some(p) if !p.is_empty() => format!("{}/{}", cid, p.trim_start_matches('/')),
            _ => cid.to_string(),
        };

        match self.fetch_to_path(&arg, dest_path) {
            Ok(_) => Response::ok_empty(),
            Err(e) => Response::error("cat_failed", &e),
        }
    }

    fn ls(&mut self, cid: &str) -> Response {
        match self.kubo_ls(cid) {
            Ok(json) => {
                let mut entries = Vec::new();
                collect_ls_entries(&json, "", &mut entries);
                update_coord_last_used(&self.data_dir);
                Response::ok(serde_json::json!({ "entries": entries }))
            }
            Err(e) => Response::error("ls_failed", &e),
        }
    }

    /// Kubo's listing of `cid` from this node's repo (Kubo runs offline).
    fn kubo_ls(&mut self, cid: &str) -> Result<serde_json::Value, String> {
        self.ensure_kubo()?;
        let url = kubo_rpc_url(self.runtime.api_port(), "ls", &[("arg", cid)]);
        let resp = ureq::post(&url)
            .timeout(HTTP_TIMEOUT)
            .call()
            .map_err(|e| format!("kubo ls -> {e} for {cid}"))?;
        let body = resp
            .into_string()
            .map_err(|e| format!("kubo ls -> {e} for {cid}"))?;
        serde_json::from_str(&body).map_err(|e| format!("kubo ls -> {e} for {cid}"))
    }

    fn download_directory(&mut self, cid: &str, dest: &str) -> Response {
        let dest_path = Path::new(dest);
        if let Err(e) = validate_dest_path(&self.data_dir, dest_path) {
            return Response::error("invalid_dest", &e);
        }

        let _ = fs::create_dir_all(dest_path);

        // List files first
        let files = match self.list_dir_files(cid) {
            Ok(f) => f,
            Err(e) => return Response::error("ls_failed", &e),
        };

        let mut downloaded = Vec::new();
        let mut errors = Vec::new();

        for file_path in &files {
            // Path safety: reject traversal and absolute paths
            if file_path.contains("..") || file_path.starts_with('/') {
                eprintln!("ipfs-provider: skipping suspicious path: {}", file_path);
                continue;
            }

            let file_dest = dest_path.join(file_path);

            // Validate resolved path stays within dest
            if let Ok(canonical_dest) = fs::canonicalize(dest_path) {
                if let Some(parent) = file_dest.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let canonical_file = file_dest
                    .canonicalize()
                    .unwrap_or_else(|_| dest_path.join(file_path));
                if !canonical_file.starts_with(&canonical_dest) {
                    eprintln!("ipfs-provider: path escapes destination: {}", file_path);
                    continue;
                }
            }

            let arg = format!("{}/{}", cid, file_path);

            let bytes = match self.fetch_bytes(&arg, WHOLE_CONTENT_CEILING) {
                Ok(bytes) => bytes,
                Err(e) => {
                    errors.push(format!("{}: {}", file_path, e));
                    continue;
                }
            };

            if let Some(parent) = file_dest.parent() {
                let _ = fs::create_dir_all(parent);
            }
            match fs::write(&file_dest, &bytes) {
                Ok(()) => downloaded.push(file_path.clone()),
                Err(e) => errors.push(format!("{}: {}", file_path, e)),
            }
        }

        if !errors.is_empty() && downloaded.is_empty() {
            return Response::error(
                "download_failed",
                &format!("All downloads failed: {}", errors.join("; ")),
            );
        }

        update_coord_last_used(&self.data_dir);
        Response::ok(serde_json::json!({
            "files": downloaded,
            "errors": errors,
        }))
    }

    // A private wrapper owns exactly one file. Collect its graph before unpinning.
    // At 8 MiB the default importer has at most 32 chunks beneath the file.
    // The three RPCs share 20 s less startup time inside the bridge's 30 s.
    // Kubo checks other pins too. The 34-block limit bounds only our graph.
    // Without root and CID, Home stopped before it learnt them: the pin has the
    // publication's name. No such pin means that nothing was stored.
    fn remove_stored_copy(
        &mut self,
        root: &str,
        cid: &str,
        id: &str,
        shared: bool,
    ) -> Option<bool> {
        use serde_json::Value;
        let by_name = root.is_empty() && cid.is_empty();
        if (!by_name
            && (!public_store::valid_cid_arg(root)
                || !public_store::valid_cid_arg(cid)
                || root == cid))
            || id.len() != 32
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        let deadline = Instant::now() + Duration::from_secs(20);
        self.ensure_kubo().ok()?;
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .try_proxy_from_env(false)
            .build();
        let rpc = |op: &str, args: &[(&str, &str)]| {
            let response = match agent
                .post(&kubo_rpc_url(self.runtime.api_port(), op, args))
                .timeout(deadline.checked_duration_since(Instant::now())?)
                .call()
            {
                Ok(response) if response.status() == 200 => response,
                Err(ureq::Error::Status(500, response)) if op == "pin/rm" => response,
                _ => return None,
            };
            let status = response.status();
            let body = read_whole_content(response.into_reader(), op, 16384).ok()?;
            Some((status, String::from_utf8(body).ok()?))
        };
        let mut found = (root.to_owned(), cid.to_owned());
        if by_name {
            let (_, pins) = rpc(
                "pin/ls",
                &[("type", "recursive"), ("name", id), ("offline", "true")],
            )?;
            let pins: Value = serde_json::from_str(&pins).ok()?;
            // Kubo leaves `Keys` out when it has none, and also answers with
            // names that only contain this one.
            let named = pins.as_object()?.get("Keys").and_then(Value::as_object);
            let root = named
                .into_iter()
                .flatten()
                .find(|(_, pin)| pin["Name"] == id)
                .map(|(root, _)| root.clone());
            match root {
                Some(root) if public_store::valid_cid_arg(&root) => found.0 = root,
                Some(_) => return None,
                None => return Some(false),
            }
        }
        let root = found.0.as_str();
        let (_, graph) = rpc(
            "refs",
            &[
                ("arg", root),
                ("recursive", "true"),
                ("unique", "true"),
                ("format", "<src>:<linkname>:<dst>"),
                ("offline", "true"),
            ],
        )?;
        if by_name {
            let edge = format!("{root}:{id}:");
            found.1 = graph.lines().find_map(|line| {
                let row: Value = serde_json::from_str(line).ok()?;
                Some(row["Ref"].as_str()?.strip_prefix(&edge)?.to_owned())
            })?;
        }
        let cid = found.1.as_str();
        let mut blocks = std::collections::BTreeSet::from([root.to_owned()]);
        for line in graph.lines() {
            let row: Value = serde_json::from_str(line).ok()?;
            let mut edge = row["Ref"].as_str()?.splitn(3, ':');
            let (parent, name, child) = (edge.next()?, edge.next()?, edge.next()?);
            if row["Err"] != ""
                || !public_store::valid_cid_arg(child)
                || !((parent == root && name == id && child == cid)
                    || (parent == cid && child != cid && name.is_empty()))
                || !blocks.insert(child.to_owned())
                || blocks.len() > 34
            {
                return None;
            }
        }
        if !blocks.contains(cid) {
            return None;
        }
        let (status, body) = rpc("pin/rm", &[("arg", root)])?;
        let unpin: Value = serde_json::from_str(&body).ok()?;
        // A retry can find the verified directory after its pin was removed.
        // Only Kubo's explicit absence answer permits the same guarded block/rm.
        let already_unpinned =
            status == 500 && unpin["Message"] == "not pinned or pinned indirectly";
        if !already_unpinned && (status != 200 || unpin["Pins"] != serde_json::json!([root])) {
            return None;
        }
        if shared {
            blocks.retain(|key| key == root);
        }
        // Kubo filters directly and indirectly pinned blocks under its GC lock.
        let args: Vec<_> = blocks.iter().map(|key| ("arg", key.as_str())).collect();
        let (_, removed) = rpc("block/rm", &args)?;
        let mut deleted = !shared;
        for line in removed.lines() {
            let row: Value = serde_json::from_str(line).ok()?;
            let hash = row["Hash"].as_str()?;
            if !blocks.remove(hash) {
                return None;
            }
            // Kubo omits Error on success.
            if let Some(error) = row.get("Error") {
                let error = error.as_str()?;
                if !(error.starts_with("pinned via ") || error.starts_with("pinned: ")) {
                    return None;
                }
                if hash == cid {
                    deleted = false;
                }
            }
        }
        blocks.is_empty().then_some(deleted)
    }

    // ── Pin/Unpin ───────────────────────────────────────────────────

    fn pin(&mut self, cid: &str) -> Response {
        if let Err(e) = self.ensure_kubo() {
            return Response::error("kubo_unavailable", &e);
        }
        let url = kubo_rpc_url(self.runtime.api_port(), "pin/add", &[("arg", cid)]);
        match ureq::post(&url).timeout(LARGE_HTTP_TIMEOUT).call() {
            Ok(resp) if resp.status() == 200 => Response::ok_empty(),
            Ok(resp) => Response::error("pin_failed", &format!("HTTP {}", resp.status())),
            Err(e) => Response::error("pin_failed", &e.to_string()),
        }
    }

    fn unpin(&mut self, cid: &str) -> Response {
        if let Err(e) = self.ensure_kubo() {
            return Response::error("kubo_unavailable", &e);
        }
        let url = kubo_rpc_url(self.runtime.api_port(), "pin/rm", &[("arg", cid)]);
        match ureq::post(&url).timeout(HTTP_TIMEOUT).call() {
            Ok(resp) if resp.status() == 200 => Response::ok_empty(),
            Ok(resp) => Response::error("unpin_failed", &format!("HTTP {}", resp.status())),
            Err(e) => Response::error("unpin_failed", &e.to_string()),
        }
    }

    /// Whether this node pins `cid` recursively. Kubo answers from the local
    /// pin set offline, so the question never fetches the CID.
    fn pin_status(&mut self, cid: &str) -> Response {
        self.check_pin(cid, false)
    }

    fn check_pin(&mut self, cid: &str, include_indirect: bool) -> Response {
        // The public store answers from its running daemon and never starts it.
        let ready = if self.public.is_some() {
            if self.public_running() && self.runtime.is_ready() {
                Ok(())
            } else {
                Err("The public IPFS store is not started".to_string())
            }
        } else {
            self.ensure_kubo()
        };
        if let Err(e) = ready {
            return Response::error("kubo_unavailable", &e);
        }
        let url = kubo_rpc_url(
            self.runtime.api_port(),
            "pin/ls",
            &[
                ("arg", cid),
                ("type", if include_indirect { "all" } else { "recursive" }),
                ("offline", "true"),
            ],
        );
        match ureq::post(&url).timeout(HTTP_TIMEOUT).call() {
            Ok(resp) if resp.status() == 200 => {
                // Local reads can use a directory's pin. Ownership checks still
                // require the requested file's own recursive pin.
                let pinned = resp
                    .into_json::<serde_json::Value>()
                    .ok()
                    .is_some_and(|body| {
                        // Kubo prints CIDv1 base32 in lowercase. CIDv0 is case-sensitive.
                        let canonical = cid
                            .starts_with(['b', 'B'])
                            .then(|| cid.to_ascii_lowercase());
                        let key = canonical.as_deref().unwrap_or(cid);
                        let kind = body["Keys"][key]["Type"].as_str().unwrap_or_default();
                        kind == "recursive"
                            || (include_indirect
                                && kind
                                    .strip_prefix("indirect through ")
                                    .is_some_and(public_store::valid_cid_arg))
                    });
                if pinned {
                    Response::ok(serde_json::json!({ "pinned": true }))
                } else {
                    Response::error("pin_status_failed", "Kubo returned no matching pin")
                }
            }
            Ok(resp) => Response::error("pin_status_failed", &format!("HTTP {}", resp.status())),
            Err(ureq::Error::Status(_, resp)) => {
                let body = resp.into_string().unwrap_or_default();
                if body.contains("is not pinned") || body.contains("not found locally") {
                    Response::ok(serde_json::json!({ "pinned": false }))
                } else {
                    Response::error("pin_status_failed", "Kubo could not read the pin set")
                }
            }
            Err(e) => Response::error("pin_status_failed", &e.to_string()),
        }
    }

    // ── Health/Status ───────────────────────────────────────────────

    pub(crate) fn retire_to_error(&mut self, bound: Instant, detail: Option<&str>) -> bool {
        let is_public = self.public.is_some();
        let coord_path = if is_public {
            public_store::public_coord_path(&self.data_dir)
        } else {
            coord_file_path(&self.data_dir)
        };
        self.runtime
            .stop_and_transition_to_error(&coord_path, is_public, bound, detail)
    }

    fn health(&mut self) -> Response {
        if !self.runtime.is_ready() {
            return Response::ok(serde_json::json!({
                "healthy": false,
                "state": self.runtime.wire_state(),
            }));
        }

        let api_port = self.runtime.api_port();
        let url = kubo_rpc_url(api_port, "id", &[]);
        match ureq::post(&url).timeout(Duration::from_secs(5)).call() {
            Ok(resp) if resp.status() == 200 => Response::ok(serde_json::json!({
                "healthy": true,
                "state": self.runtime.wire_state(),
                "api_port": api_port,
                "gateway_port": self.runtime.gateway_port(),
            })),
            _ => {
                self.retire_to_error(Instant::now() + KUBO_STOP_TIMEOUT, None);
                Response::ok(serde_json::json!({
                    "healthy": false,
                    "state": self.runtime.wire_state(),
                    "reason": "health_check_failed",
                }))
            }
        }
    }

    /// Peer id + addresses of the running daemon, which a node card names.
    /// Returns None rather than starting kubo: status is a supported cold call.
    fn kubo_identity(&self) -> Option<(String, Vec<String>)> {
        if !self.runtime.is_ready() || self.runtime.api_port() == 0 {
            return None;
        }

        let url = format!("{}/api/v0/id", self.api_url());
        let resp = ureq::post(&url)
            .timeout(Duration::from_secs(5))
            .call()
            .ok()?;
        if resp.status() != 200 {
            return None;
        }
        let json: serde_json::Value = resp.into_json().ok()?;
        let id = json.get("ID")?.as_str()?.to_string();
        let addrs = json
            .get("Addresses")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Some((id, addrs))
    }

    /// Force the daemon up (or adopt a running one) and report its identity.
    ///
    /// The provider host calls this at startup so the node's identity is known
    /// before a node card names it. Unlike `status`, which must stay
    /// cold-safe, this deliberately starts kubo.
    fn ensure_started(&mut self) -> Response {
        if let Err(e) = self.ensure_kubo() {
            return Response::error("kubo_unavailable", &e);
        }

        match self.kubo_identity() {
            Some((peer_id, swarm_addrs)) => Response::ok(serde_json::json!({
                "state": self.runtime.wire_state(),
                "peer_id": peer_id,
                "swarm_addrs": swarm_addrs,
            })),
            // Reporting success with null identity would let the caller write a
            // readiness receipt no other node can peer with; tear down any
            // owned daemon so it cannot leak after /api/v0/id fails.
            None => {
                let err = "kubo is running but /api/v0/id returned no peer identity";
                let _ = self.retire_to_error(Instant::now() + KUBO_STOP_TIMEOUT, Some(err));
                Response::error("kubo_unavailable", err)
            }
        }
    }

    fn status(&mut self) -> Response {
        let coord = self
            .initialized
            .then(|| read_coord_file(&self.data_dir))
            .flatten()
            .filter(|coord| coord.is_current() && coord.live());
        let borrowed = self.runtime.is_ready() && self.runtime.child_pid().is_none();
        if borrowed {
            if let Some(coord) = &coord {
                self.runtime.follow(coord);
            } else {
                self.runtime = KuboRuntime::cold();
            }
        }
        // The same reply proves which repo the borrowed API serves and
        // supplies the peer details. An unanswered API gives no addresses.
        let identity = self
            .kubo_identity()
            .filter(|(peer, _)| !borrowed || repo_peer(&self.repo_dir).as_ref() == Some(peer));
        if identity.is_none() && self.runtime.is_ready() {
            if borrowed {
                self.runtime = KuboRuntime::cold();
            } else {
                self.settle_ended_engine();
            }
        }
        let pid = coord
            .filter(|coord| {
                (!borrowed || identity.is_some()) && coord.names_process(&self.repo_dir)
            })
            .map(|coord| coord.kubo_pid);
        Response::ok(serde_json::json!({
            "version": PROVIDER_VERSION,
            "state": self.runtime.wire_state(),
            "api_endpoint": if self.runtime.api_port() > 0 { Some(self.api_url()) } else { None },
            "gateway_endpoint": if self.runtime.gateway_port() > 0 {
                Some(format!("http://127.0.0.1:{}", self.runtime.gateway_port()))
            } else {
                None::<String>
            },
            "kubo_pid": pid,
            "last_error": self.runtime.last_error(),
            "peer_id": identity.as_ref().map(|(id, _)| id.clone()),
            "swarm_addrs": identity.as_ref().map(|(_, addrs)| addrs.clone()),
        }))
    }

    fn shutdown(&mut self) -> Response {
        self.shutdown_by(Instant::now() + PUBLIC_SHUTDOWN_BOUND)
    }

    /// One DAG of this private repo as a CAR, read offline, refused once it
    /// passes `max_bytes`. Runtime validates it before the public import.
    fn export_car(&mut self, cid: &str, max_bytes: u64) -> Response {
        let failed = |message: &str| Response::error("export_failed", message);
        if !public_store::valid_cid_arg(cid)
            || !(1..=public_store::MAX_PUBLIC_CAR_BYTES).contains(&max_bytes)
        {
            return failed("Invalid CAR export request");
        }
        if let Err(error) = self.ensure_kubo() {
            return failed(&format!("local content backend is not ready: {error}"));
        }
        let url = kubo_rpc_url(
            self.runtime.api_port(),
            "dag/export",
            &[("arg", cid), ("offline", "true")],
        );
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .try_proxy_from_env(false)
            .build();
        match agent.post(&url).timeout(CAR_EXPORT_TIMEOUT).call() {
            Ok(resp) if resp.status() == 200 => {
                let mut car = Vec::new();
                if let Err(error) = resp.into_reader().take(max_bytes + 1).read_to_end(&mut car) {
                    return failed(&format!("kubo dag/export -> {error}"));
                }
                if car.len() as u64 > max_bytes {
                    return failed(&format!("CAR export exceeds {max_bytes} bytes"));
                }
                update_coord_last_used(&self.data_dir);
                Response::ok(serde_json::json!({ "car_base64": BASE64.encode(car) }))
            }
            Ok(resp) => failed(&format!("kubo dag/export -> HTTP {}", resp.status())),
            Err(error) => failed(&format!("kubo dag/export -> {error}")),
        }
    }

    // ── Internal: Kubo API helpers ──────────────────────────────────

    fn kubo_add_directory(
        &self,
        files: Vec<DirFile>,
        pin: bool,
        include_file_cids: bool,
    ) -> Result<serde_json::Value, String> {
        let boundary = format!("----elastos{}", now_unix_secs());
        let mut body = Vec::new();

        for file in &files {
            let bytes = BASE64
                .decode(&file.data)
                .map_err(|e| format!("Invalid base64 for {}: {}", file.path, e))?;
            body.extend_from_slice(&directory_part_header(&boundary, &file.path));
            body.extend_from_slice(&bytes);
            write!(body, "\r\n").unwrap();
        }
        write!(body, "--{}--\r\n", boundary).unwrap();

        let resp = ureq::post(&self.add_directory_url(pin))
            .set(
                "Content-Type",
                &format!("multipart/form-data; boundary={}", boundary),
            )
            .timeout(LARGE_HTTP_TIMEOUT)
            .send_bytes(&body)
            .map_err(|e| format!("IPFS add directory failed: {}", e))?;
        directory_add_result(
            resp,
            include_file_cids,
            files.iter().map(|file| file.path.as_str()),
        )
    }

    /// Adds one complete local object directory to Kubo unpinned, with the same
    /// parts and add options as `add_directory`, so its CID equals the original
    /// import; Runtime pins it only after comparing that CID. Files stream from
    /// disk through fds opened below the data root without following links.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn kubo_add_local_object(
        &self,
        object: &LocalObject,
        include_file_cids: bool,
    ) -> Result<serde_json::Value, String> {
        let root = open_local_object_root(&self.data_dir, &object.root)
            .map_err(|e| format!("Local object root refused: {}", e))?;
        let boundary = format!("----elastos{}", now_unix_secs());
        let mut length = format!("--{boundary}--\r\n").len() as u64;
        for file in &object.files {
            open_local_object_file(&root, &file.path, file.size)
                .map_err(|e| format!("Local object file refused: {}", e))?;
            length = length
                .checked_add(directory_part_header(&boundary, &file.path).len() as u64 + 2)
                .and_then(|n| n.checked_add(file.size))
                .ok_or("Local object length exceeds its bound")?;
        }
        let body = LocalObjectBody {
            root,
            files: object.files.iter(),
            boundary: boundary.clone(),
            pending: io::Cursor::new(Vec::new()),
            current: None,
            finished: false,
        };
        let resp = ureq::post(&self.add_directory_url(false))
            .set(
                "Content-Type",
                &format!("multipart/form-data; boundary={}", boundary),
            )
            .set("Content-Length", &length.to_string())
            .timeout(LARGE_HTTP_TIMEOUT)
            .send(body)
            .map_err(|e| format!("IPFS add local object failed: {}", e))?;
        directory_add_result(
            resp,
            include_file_cids,
            object.files.iter().map(|file| file.path.as_str()),
        )
    }

    fn add_directory_url(&self, pin: bool) -> String {
        let pin = pin.to_string();
        kubo_rpc_url(
            self.runtime.api_port(),
            "add",
            &[
                ("wrap-with-directory", "true"),
                ("pin", &pin),
                ("cid-version", "1"),
                ("hash", "sha2-256"),
                ("raw-leaves", "true"),
                ("chunker", "size-262144"),
                ("trickle", "false"),
                ("max-file-links", "174"),
                ("max-directory-links", "0"),
                ("max-hamt-fanout", "256"),
                ("inline", "false"),
                ("inline-limit", "32"),
                ("nocopy", "false"),
                ("fscache", "false"),
                ("preserve-mode", "false"),
                ("preserve-mtime", "false"),
                ("empty-dirs", "false"),
                ("progress", "false"),
                ("fast-provide-root", "false"),
                ("fast-provide-wait", "false"),
            ],
        )
    }

    fn list_dir_files(&mut self, cid: &str) -> Result<Vec<String>, String> {
        let json = self.kubo_ls(cid)?;
        let mut files = Vec::new();
        collect_ls_files_recursive(self, &json, "", &mut files);
        if files.is_empty() {
            return Err(format!("kubo ls -> no files under {cid}"));
        }
        Ok(files)
    }
}

// ── Helpers ─────────────────────────────────────────────────────────

struct DataDirChoice<'a> {
    explicit: Option<&'a str>,
    parent_content_repo: Option<&'a Path>,
    xdg_data_home: Option<&'a str>,
    home: Option<&'a Path>,
}

fn select_data_dir(choice: DataDirChoice<'_>) -> PathBuf {
    if let Some(dir) = choice.explicit.map(str::trim).filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(parent) = choice.parent_content_repo {
        if parent.is_absolute() && parent.join("ipfs-repo").join("config").is_file() {
            return parent.to_path_buf();
        }
    }
    if let Some(dir) = choice
        .xdg_data_home
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
    {
        return PathBuf::from(dir).join("elastos");
    }
    if let Some(home) = choice.home {
        #[cfg(target_os = "macos")]
        {
            return home.join("Library/Application Support/elastos");
        }
        #[cfg(not(target_os = "macos"))]
        {
            return home.join(".local/share/elastos");
        }
    }
    PathBuf::from("/tmp/elastos")
}

fn data_dir() -> PathBuf {
    let explicit = std::env::var("ELASTOS_DATA_DIR").ok();
    let parent = std::env::var("ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR").ok();
    let parent_path = parent.as_deref().map(Path::new);
    let xdg = std::env::var("XDG_DATA_HOME").ok();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    select_data_dir(DataDirChoice {
        explicit: explicit.as_deref(),
        parent_content_repo: parent_path,
        xdg_data_home: xdg.as_deref(),
        home: home.as_deref(),
    })
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn bind_free_port() -> Result<u16, String> {
    #[cfg(not(test))]
    let wanted = 0;
    #[cfg(test)]
    let wanted = tests::unshared_port();
    let listener = std::net::TcpListener::bind(("127.0.0.1", wanted))
        .map_err(|e| format!("bind failed: {}", e))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("local_addr failed: {}", e))?
        .port();
    drop(listener);
    Ok(port)
}

fn guess_mime(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html",
        Some("css") => "text/css",
        Some("js") => "application/javascript",
        Some("json") => "application/json",
        Some("wasm") => "application/wasm",
        Some("md") => "text/markdown",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

mod add_response;
use add_response::*;

// ── Coord file operations ───────────────────────────────────────────

pub(crate) fn coord_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join("ipfs-coord/coords.json")
}

fn legacy_coord_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join("ipfs-coords.json")
}

fn read_coord_file(data_dir: &Path) -> Option<CoordFile> {
    #[cfg(test)]
    tests::UNSELECTED_ROOT.with_borrow(|root| assert_ne!(root.as_deref(), Some(data_dir)));
    read_coord_at(&coord_file_path(data_dir))
        .or_else(|| read_coord_at(&legacy_coord_file_path(data_dir)))
}

fn read_coord_at(path: &Path) -> Option<CoordFile> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write_coord_file(data_dir: &Path, coord: &CoordFile) -> bool {
    let path = coord_file_path(data_dir);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    replace_json(&path, coord)
}

/// Atomic write: tmp + rename, both inside ipfs-coord/. Says whether it is kept.
fn replace_json(path: &Path, value: &impl Serialize) -> bool {
    let json = serde_json::to_string_pretty(value).unwrap_or_default();
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, &json).is_ok() && fs::rename(&tmp, path).is_ok()
}

fn mark_coord_used(data_dir: &Path, mut coord: CoordFile) {
    coord.last_used = now_unix_secs();
    write_coord_file(data_dir, &coord);
}

fn update_coord_last_used(data_dir: &Path) {
    // A delayed refresh must not write an old record over a new start.
    let Ok(lock) = open_startup_lock(data_dir) else {
        return;
    };
    if try_flock_exclusive(&lock) {
        if let Some(coord) = read_coord_file(data_dir) {
            mark_coord_used(data_dir, coord);
        }
    }
}

// ── Process helpers ─────────────────────────────────────────────────

/// Signals the one process with this number. For the system call 0 and the
/// negative numbers mean many processes, so no signal goes to them.
#[cfg(unix)]
fn signal_pid(pid: u32, signal: i32) -> bool {
    elastos_common::process_identity::valid_pid(pid).is_ok()
        // SAFETY: a signal to one process by its number.
        && unsafe { libc::kill(pid as i32, signal) == 0 }
}

/// The engines this process started on Linux, each with the thread that holds
/// it. Letting a thread end stops its engine.
#[cfg(target_os = "linux")]
static HELD_KUBO: Mutex<Vec<(u32, std::sync::mpsc::Sender<()>)>> = Mutex::new(Vec::new());

/// Starts the Kubo daemon so that this provider can stop it again.
#[cfg(not(target_os = "linux"))]
fn spawn_kubo(mut command: Command) -> io::Result<Child> {
    command.spawn()
}

/// Starts the Kubo daemon so that this provider can stop it again. The Linux
/// confinement plan lets it signal nothing, since a filter cannot tell its own
/// engine from Home. So the engine asks the kernel for SIGTERM when the thread
/// that started it ends, and that thread lives until the engine is let go.
#[cfg(target_os = "linux")]
fn spawn_kubo(mut command: Command) -> io::Result<Child> {
    use std::os::unix::process::CommandExt;
    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let (hold, held) = std::sync::mpsc::channel::<()>();
    let (started, child) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("kubo-holder".into())
        .spawn(move || {
            let result = command.spawn();
            let running = result.is_ok();
            if started.send(result).is_ok() && running {
                let _ = held.recv();
            }
        })?;
    let child = child
        .recv()
        .map_err(|_| io::Error::other("the engine holder ended"))??;
    let mut engines = HELD_KUBO.lock().unwrap();
    engines.retain(|(earlier, _)| is_pid_alive(*earlier));
    engines.push((child.id(), hold));
    Ok(child)
}

/// Asks a running Kubo to stop: by signal, or by letting it go where the
/// confinement plan lets this provider signal nothing. False says that neither
/// reached it: an earlier provider started it, and the plan refuses the signal.
fn ask_kubo_to_stop(pid: u32) -> bool {
    #[cfg(unix)]
    {
        if signal_pid(pid, libc::SIGTERM) {
            return true;
        }
        #[cfg(target_os = "linux")]
        {
            let mut engines = HELD_KUBO.lock().unwrap();
            let before = engines.len();
            engines.retain(|(held, _)| *held != pid);
            engines.len() < before
        }
        #[cfg(not(target_os = "linux"))]
        false
    }
    #[cfg(not(unix))]
    {
        Command::new("taskkill")
            .args(["/PID", &pid.to_string()])
            .output()
            .is_ok_and(|output| output.status.success())
    }
}

fn stop_through_api(api_port: u16) {
    let _ = ureq::post(&kubo_rpc_url(api_port, "shutdown", &[]))
        .timeout(KUBO_API_CHECK_TIMEOUT)
        .call();
}

/// Whether the Kubo that `coord` names still runs. An earlier provider may
/// have started it: Home before its restart, a release before this one, or a
/// command beside Home. Its number may belong to any program by now. So its API
/// must say that it serves this repo. The process that holds the repo gets more
/// time for that.
fn kubo_runs(coord: &CoordFile, repo_dir: &Path) -> bool {
    let limit = if holds_repo_lock(coord.kubo_pid, repo_dir) {
        KUBO_SLOW_CHECK_TIMEOUT
    } else {
        KUBO_API_CHECK_TIMEOUT
    };
    coord.live()
        && matches!(
            api_identity(coord.api_port, repo_dir, limit),
            ApiIdentity::ThisRepo
        )
}

/// Whether a program with this number runs, also one that this provider may not signal.
fn is_pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        elastos_common::process_identity::valid_pid(pid).is_ok()
            && !elastos_common::process_identity::has_ended(pid)
    }
    #[cfg(not(unix))]
    {
        // On non-Unix, check if the process is in the process list
        Command::new("tasklist")
            .args(["/FI", &format!("PID eq {}", pid)])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
            .unwrap_or(false)
    }
}

// ── Offline Kubo ────────────────────────────────────────────────────

/// `--offline` runs Kubo with no swarm, bitswap, DHT or provide, so this repo
/// is a local content store and a missing CID fails at once. Content moves
/// between Homes only over Carrier.
fn kubo_daemon_args(api_port: u16) -> [String; 5] {
    [
        "daemon".into(),
        "--offline".into(),
        "--api".into(),
        format!("/ip4/127.0.0.1/tcp/{api_port}"),
        "--enable-gc".into(),
    ]
}

/// Sets the repo config so Kubo neither announces nor routes even if someone
/// starts it without `--offline`: no swarm listener, bootstrap, routing,
/// provide, LAN discovery, AutoConf fetch or telemetry; the gateway stays on
/// loopback. Kubo refuses AutoConf `auto` placeholders once AutoConf is off,
/// so DNS keeps only explicitly configured resolvers.
fn apply_local_store_config(
    config: &mut serde_json::Value,
    gateway_port: u16,
) -> Result<(), String> {
    use serde_json::json;
    let settings: [(&[&str], serde_json::Value); 10] = [
        (
            &["Addresses", "Gateway"],
            json!(format!("/ip4/127.0.0.1/tcp/{gateway_port}")),
        ),
        (&["Addresses", "Swarm"], json!([])),
        (&["Bootstrap"], json!([])),
        (&["Routing", "Type"], json!("none")),
        (&["Routing", "DelegatedRouters"], json!([])),
        (&["Ipns", "DelegatedPublishers"], json!([])),
        (&["Provide", "Enabled"], json!(false)),
        (&["Discovery", "MDNS", "Enabled"], json!(false)),
        (&["AutoConf", "Enabled"], json!(false)),
        (
            &["Plugins", "Plugins", "telemetry", "Config", "Mode"],
            json!("off"),
        ),
    ];
    for (path, value) in settings {
        *kubo_config_entry(config, path)? = value;
    }
    let resolvers = kubo_config_entry(config, &["DNS", "Resolvers"])?;
    match resolvers.as_object_mut() {
        Some(resolvers) => resolvers.retain(|_, resolver| resolver.as_str() != Some("auto")),
        None => *resolvers = json!({}),
    }
    if let Some(spec) = config.pointer_mut("/Datastore/Spec") {
        sync_block_files(spec);
    }
    Ok(())
}

/// Kubo answers an add only once its block files are on the disk, so what Home
/// then records as shared is there after a power cut. Kubo's own default is
/// `"sync": false`. The value is not part of the layout it saves beside the
/// repo (`datastore_spec`), so a repo that is there opens as before.
fn sync_block_files(spec: &mut serde_json::Value) {
    match spec {
        serde_json::Value::Object(part) => {
            if part.get("type").and_then(|kind| kind.as_str()) == Some("flatfs") {
                part.insert("sync".into(), serde_json::Value::Bool(true));
            }
            part.values_mut().for_each(sync_block_files);
        }
        serde_json::Value::Array(parts) => parts.iter_mut().for_each(sync_block_files),
        _ => {}
    }
}

/// The config value at `path`, creating missing or null objects on the way
/// (`kubo init` writes `"Plugins": {"Plugins": null}`).
fn kubo_config_entry<'a>(
    config: &'a mut serde_json::Value,
    path: &[&str],
) -> Result<&'a mut serde_json::Value, String> {
    let mut node = config;
    for key in path {
        if node.is_null() {
            *node = serde_json::Value::Object(Default::default());
        }
        node = node
            .as_object_mut()
            .ok_or_else(|| format!("Kubo config above {} is not an object", path.join(".")))?
            .entry(*key)
            .or_insert(serde_json::Value::Null);
    }
    Ok(node)
}

/// The files Kubo needs before it opens a repo. `kubo init` writes them once
/// and does not bring them to the disk.
const KUBO_SETUP_FILES: [&str; 4] = ["datastore_spec", "blocks/SHARDING", "version", "config"];

/// Which of `KUBO_SETUP_FILES` a set-up that stopped left missing or empty.
/// `blocks` itself is Kubo's to make, so its file counts only inside it.
fn missing_setup_files(repo_dir: &Path) -> Vec<&'static str> {
    KUBO_SETUP_FILES
        .into_iter()
        .filter(|name| {
            let path = repo_dir.join(name);
            match fs::read(&path) {
                // A cut can leave a file of the right length with zeros in it.
                Ok(bytes) => bytes.iter().all(|b| *b == 0 || b.is_ascii_whitespace()),
                Err(error) => {
                    error.kind() == io::ErrorKind::NotFound
                        && (!name.contains('/') || path.parent().is_some_and(Path::is_dir))
                }
            }
        })
        .collect()
}

/// `kubo init` in a folder beside the repo, brought to the disk before it gets
/// the repo's name: a stop leaves a whole repo or none. A repo that an earlier
/// set-up left unfinished gets only the files it lacks; its identity and
/// everything it holds stay. An empty folder, as the confinement plan makes it,
/// gets them in the same way, the config last.
fn set_up_repo(binary: &Path, repo_dir: &Path) -> Result<(), String> {
    let missing = missing_setup_files(repo_dir);
    if missing.is_empty() {
        return Ok(());
    }
    eprintln!(
        "ipfs-provider: initializing IPFS repo at {}",
        repo_dir.display()
    );
    // The confinement plan makes the repo's folder and lets nothing be written
    // beside it. So in a folder that is there the set-up stays inside.
    let repo_exists = repo_dir.exists();
    let fresh = if repo_exists {
        repo_dir.join("setup")
    } else {
        repo_dir.with_extension("setup")
    };
    let failed = |e: io::Error| format!("Failed to set up the IPFS repo: {e}");
    match fs::remove_dir_all(&fresh) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(failed(error)),
        _ => {}
    }
    fs::create_dir(&fresh).map_err(failed)?;
    let output = Command::new(binary)
        .args(["init"])
        .env("IPFS_PATH", &fresh)
        .output()
        .map_err(|e| format!("Failed to run kubo init: {}", e))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("kubo init failed: {}", stderr));
    }
    sync_tree(&fresh).map_err(failed)?;
    if repo_exists {
        for name in missing {
            if fresh.join(name).is_file() {
                fs::rename(fresh.join(name), repo_dir.join(name)).map_err(failed)?;
                sync_parent(&repo_dir.join(name)).map_err(failed)?;
            }
        }
        fs::remove_dir_all(&fresh).map_err(failed)
    } else {
        fs::rename(&fresh, repo_dir).map_err(failed)?;
        sync_parent(repo_dir).map_err(failed)
    }
}

/// Brings every file and folder below `dir`, and `dir` itself, to the disk.
fn sync_tree(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_tree(&entry.path())?;
        } else if kind.is_file() {
            fs::File::open(entry.path())?.sync_all()?;
        }
    }
    sync_parent(&dir.join("config"))
}

/// Rewrites `repo/config` with `apply_local_store_config`, keeping it
/// owner-only (it holds the node key). Runs with no daemon on the repo.
fn write_local_store_config(repo_dir: &Path, gateway_port: u16) -> Result<(), String> {
    rewrite_kubo_config(repo_dir, |config| {
        apply_local_store_config(config, gateway_port)
    })
}

/// Rewrites `repo/config` through `apply`, keeping it owner-only (it holds
/// the node key). Runs with no daemon on the repo.
fn rewrite_kubo_config(
    repo_dir: &Path,
    apply: impl FnOnce(&mut serde_json::Value) -> Result<(), String>,
) -> Result<(), String> {
    let path = repo_dir.join("config");
    let bytes = fs::read(&path).map_err(|e| format!("Failed to read Kubo config: {e}"))?;
    let mut config: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid Kubo config: {e}"))?;
    apply(&mut config)?;
    let body =
        serde_json::to_vec_pretty(&config).map_err(|e| format!("Kubo config encode: {e}"))?;
    let tmp = repo_dir.join("config.elastos-tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&tmp)
        .map_err(|e| format!("Failed to write Kubo config: {e}"))?;
    file.write_all(&body)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&tmp, &path))
        .map_err(|e| format!("Failed to write Kubo config: {e}"))
}

/// Init's part of the start: retires an earlier daemon and drops a record that
/// names no Kubo of this repo, unless another process holds the startup lock,
/// which then does so on its own start. `seen` gave no answer as this repo's
/// Kubo a moment ago. It is not asked again: Init has 10 s. While the repo is
/// locked it may only be slow, and its record stays for the next operation.
fn settle_coord_with_lock(
    seen: &CoordFile,
    data_dir: &Path,
    repo_dir: &Path,
) -> Result<(), String> {
    let lockfile = open_startup_lock(data_dir)?;
    if !try_flock_exclusive(&lockfile) || read_coord_file(data_dir).as_ref() != Some(seen) {
        return Ok(());
    }
    if !seen.is_current() {
        return retire_earlier_coord(seen, data_dir, repo_dir);
    }
    if !is_pid_alive(seen.kubo_pid) || repo_lock_is_free(repo_dir) {
        sharing::remove_matching(data_dir, seen);
    }
    Ok(())
}

/// Retires a coord file that is not current, under the startup lock. A daemon
/// whose API answers with this repo's peer identity is asked to stop through
/// that API. Kubo then gives up its API and the repo, but with `--enable-gc`
/// its process goes on; only then it gets the signal of the idle stop. The
/// coord goes without touching the process only when the API answers with
/// another identity, or when no daemon holds this repo's lock. Otherwise (no
/// stop within `KUBO_STOP_TIMEOUT`, no clear identity answer while the repo is
/// locked) the coord stays and the offline start is refused, so a second daemon
/// never opens the repo.
fn retire_earlier_coord(coord: &CoordFile, data_dir: &Path, repo_dir: &Path) -> Result<(), String> {
    let pid = coord.kubo_pid;
    if is_pid_alive(pid) {
        match api_identity(coord.api_port, repo_dir, KUBO_API_CHECK_TIMEOUT) {
            ApiIdentity::ThisRepo => {
                eprintln!("ipfs-provider: stopping an earlier Kubo pid={pid} through its API; it restarts offline");
                stop_through_api(coord.api_port);
                let deadline = Instant::now() + KUBO_STOP_TIMEOUT;
                loop {
                    let api_closed = kubo_api_closed(coord);
                    if api_closed && !is_pid_alive(pid) {
                        break;
                    }
                    // A daemon that no signal reaches has closed its API and let
                    // the repo go: the start does not wait for its process.
                    if api_closed && repo_lock_is_free(repo_dir) && !ask_kubo_to_stop(pid) {
                        break;
                    }
                    if Instant::now() >= deadline {
                        return Err(migration_refused(format!(
                            "earlier Kubo pid {pid} did not stop through its API"
                        )));
                    }
                    std::thread::sleep(KUBO_STOP_POLL_INTERVAL);
                }
            }
            ApiIdentity::OtherPeer => {
                eprintln!("ipfs-provider: pid {pid} is another repo's Kubo; left running");
            }
            ApiIdentity::NoAnswer if repo_lock_is_free(repo_dir) => {
                eprintln!("ipfs-provider: no daemon holds this repo; pid {pid} left running");
            }
            ApiIdentity::NoAnswer => {
                return Err(migration_refused(format!(
                    "earlier Kubo pid {pid} gave no clear identity answer and the repo is locked"
                )));
            }
        }
    }
    sharing::remove_matching(data_dir, coord);
    Ok(())
}

/// Logs a migration that cannot finish now; its coord stays for the next try.
fn migration_refused(reason: String) -> String {
    let error = format!("{reason}; offline start refused");
    eprintln!("ipfs-provider: {error}");
    error
}

enum ApiIdentity {
    /// The API answered `/id` with this repo's peer identity.
    ThisRepo,
    /// The API answered `/id` with another peer identity.
    OtherPeer,
    /// No identity to compare: the repo has none, or the call failed (refused,
    /// timed out, an HTTP error, an unreadable answer).
    NoAnswer,
}

fn repo_peer(repo_dir: &Path) -> Option<String> {
    fs::read(repo_dir.join("config"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|config| config["Identity"]["PeerID"].as_str().map(str::to_owned))
}

/// What the Kubo API on `api_port` says within `limit` about `repo_dir`'s peer
/// identity.
fn api_identity(api_port: u16, repo_dir: &Path, limit: Duration) -> ApiIdentity {
    let Some(repo_peer) = repo_peer(repo_dir) else {
        return ApiIdentity::NoAnswer;
    };
    match ureq::post(&kubo_rpc_url(api_port, "id", &[]))
        .timeout(limit)
        .call()
        .ok()
        .filter(|response| response.status() == 200)
        .and_then(|response| response.into_json::<serde_json::Value>().ok())
        .and_then(|id| id["ID"].as_str().map(str::to_owned))
    {
        Some(api_peer) if api_peer == repo_peer => ApiIdentity::ThisRepo,
        Some(_) => ApiIdentity::OtherPeer,
        None => ApiIdentity::NoAnswer,
    }
}

/// Whether no daemon owns `repo_dir`: Kubo holds an fcntl write lock on
/// `repo.lock` while it runs and removes the file on a clean stop. The probe
/// lock is released at once.
fn repo_lock_is_free(repo_dir: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let file = match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(repo_dir.join("repo.lock"))
        {
            Ok(file) => file,
            Err(error) => return error.kind() == io::ErrorKind::NotFound,
        };
        let mut lock: libc::flock = unsafe { std::mem::zeroed() };
        lock.l_type = libc::F_WRLCK as _;
        lock.l_whence = libc::SEEK_SET as _;
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &lock) } != 0 {
            return false;
        }
        lock.l_type = libc::F_UNLCK as _;
        unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &lock) };
        true
    }
    #[cfg(not(unix))]
    {
        let _ = repo_dir;
        false
    }
}

/// Whether process `pid` is the daemon that owns `repo_dir` (see
/// `repo_lock_is_free`). The system names the holder of the lock, so a daemon
/// that is slow to answer is known at once.
fn holds_repo_lock(pid: u32, repo_dir: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let Ok(file) = fs::File::open(repo_dir.join("repo.lock")) else {
            return false;
        };
        let mut lock: libc::flock = unsafe { std::mem::zeroed() };
        lock.l_type = libc::F_WRLCK as _;
        lock.l_whence = libc::SEEK_SET as _;
        let free: libc::c_short = libc::F_UNLCK as _;
        let asked = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut lock) };
        asked == 0 && lock.l_type != free && i64::from(lock.l_pid) == i64::from(pid)
    }
    #[cfg(not(unix))]
    {
        let _ = (pid, repo_dir);
        false
    }
}

/// Whether the API of a daemon that was asked to shut down refuses connections.
fn kubo_api_closed(coord: &CoordFile) -> bool {
    let api = std::net::SocketAddr::from(([127, 0, 0, 1], coord.api_port));
    std::net::TcpStream::connect_timeout(&api, KUBO_STOP_POLL_INTERVAL).is_err()
}

/// The largest file any whole read may return (one shared constant with
/// Runtime's Carrier transfers).
const WHOLE_CONTENT_CEILING: u64 = elastos_common::MAX_WHOLE_CONTENT_BYTES as u64;

// Starts every refusal of content past a whole read's limit.
use elastos_common::WHOLE_CONTENT_TOO_LARGE;

/// Read one whole file into memory, refusing it once it passes `limit`, before
/// more than `limit` bytes are buffered.
/// Kubo's own words for a failed RPC call are at most this long.
const KUBO_ERROR_BODY_MAX_BYTES: u64 = 4 * 1024;

/// Why a Kubo `cat` read nothing.
#[derive(Debug)]
enum KuboCatError {
    /// The folder is held here and has no file at the path: Kubo's
    /// "no link named".
    NoSuchPath(String),
    /// Anything else: Kubo, the transport or the read failed.
    Failed(String),
}

impl KuboCatError {
    /// A Kubo RPC error status, with the reason from its JSON `Message`.
    fn of_status(context: String, response: ureq::Response, arg: &str) -> Self {
        let reason = read_whole_content(
            response.into_reader(),
            "kubo error body",
            KUBO_ERROR_BODY_MAX_BYTES,
        )
        .ok()
        .and_then(|body| serde_json::from_slice::<serde_json::Value>(&body).ok())
        .and_then(|body| body.get("Message")?.as_str().map(str::to_string));
        match reason {
            Some(reason) if reason.starts_with("no link named ") => {
                Self::NoSuchPath(format!("{context}: {reason} for {arg}"))
            }
            Some(reason) => Self::Failed(format!("{context}: {reason} for {arg}")),
            None => Self::Failed(format!("{context} for {arg}")),
        }
    }
}

impl std::fmt::Display for KuboCatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSuchPath(message) | Self::Failed(message) => f.write_str(message),
        }
    }
}

fn read_whole_content(reader: impl Read, failure: &str, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            eprintln!("ipfs-provider: a read was cut off: {error}");
            failure.to_owned()
        })?;
    if bytes.len() as u64 > limit {
        return Err(format!("{WHOLE_CONTENT_TOO_LARGE} of {limit} bytes"));
    }
    Ok(bytes)
}

/// Kubo RPC URL for `command` (for example `pin/add`), each `(name, value)`
/// appended as one form-encoded query pair, so a CID or path in a value can
/// never add, end or change another parameter.
fn kubo_rpc_url(api_port: u16, command: &str, query: &[(&str, &str)]) -> String {
    let mut url = local_backend_url(api_port);
    url.path_segments_mut()
        .expect("http URL has a path")
        .clear()
        .extend(["api", "v0"])
        .extend(command.split('/'));
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    url.into()
}

fn local_backend_url(port: u16) -> url::Url {
    let mut url = url::Url::parse("http://127.0.0.1/").expect("static local URL");
    url.set_port(Some(port)).expect("http URL takes a port");
    url
}

// ── Path safety ─────────────────────────────────────────────────────

fn copy_reader_to_path(mut reader: impl Read, dest: &Path) -> Result<u64, String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create dest parent -> {e}"))?;
    }
    // The lock on this file lasts until it has its final name or is gone.
    let (tmp, mut file) = startup_lock::open_partial(dest)?;
    let copied = (|| {
        let mut buf = vec![0u8; CAT_TO_PATH_CHUNK];
        let mut written = 0u64;
        loop {
            let n = reader.read(&mut buf).map_err(sharing::cut_off)?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])
                .map_err(|e| format!("write dest -> {e}"))?;
            written += n as u64;
        }
        file.sync_all().map_err(|e| format!("sync dest -> {e}"))?;
        Ok(written)
    })();
    // Whatever else has the name by now is not what was copied, and not ours.
    if !startup_lock::still_named(&file, &tmp) {
        return copied.and(Err("commit dest -> another file has its place".into()));
    }
    match copied {
        Ok(written) => {
            fs::rename(&tmp, dest).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("commit dest -> {e}")
            })?;
            Ok(written)
        }
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            Err(err)
        }
    }
}

fn validate_dest_path(data_dir: &Path, dest: &Path) -> Result<(), String> {
    if !dest.is_absolute() {
        return Err("Destination path must be absolute".to_string());
    }
    // Check the spelling that the write receives. `components()` drops inner
    // `.` components, so inspect the original path text instead.
    if dest
        .to_str()
        .ok_or("Destination path is not UTF-8")?
        .split(std::path::MAIN_SEPARATOR)
        .any(|part| matches!(part, "." | ".."))
    {
        return Err("Destination path cannot contain . or ..".to_string());
    }

    // Resolve the nearest existing ancestor, then append only missing names.
    // A dangling symlink is an existing entry that cannot be canonicalized.
    let mut ancestor = dest;
    let mut missing = Vec::new();
    let resolved = loop {
        match ancestor.canonicalize() {
            Ok(mut path) => {
                for name in missing.iter().rev() {
                    path.push(name);
                }
                break path;
            }
            Err(error) if ancestor.symlink_metadata().is_ok() => {
                return Err(format!("Failed to canonicalize path: {error}"));
            }
            Err(_) => {
                missing.push(
                    ancestor
                        .file_name()
                        .ok_or("Destination has no existing ancestor")?,
                );
                ancestor = ancestor
                    .parent()
                    .ok_or("Destination has no existing ancestor")?;
            }
        }
    };

    // Allowed prefixes. The destination path above is canonicalized, so the
    // roots must be canonicalized too (macOS: /tmp and $TMPDIR are symlinks
    // into /private).
    let data_dir = data_dir
        .canonicalize()
        .unwrap_or_else(|_| data_dir.to_path_buf());
    let tmp_dir = std::env::temp_dir();
    let tmp_dir = tmp_dir.canonicalize().unwrap_or(tmp_dir);

    if !resolved.starts_with(&data_dir) && !resolved.starts_with(&tmp_dir) {
        return Err(format!(
            "Destination must be under {} or {}",
            data_dir.display(),
            tmp_dir.display()
        ));
    }

    Ok(())
}

/// Validate source paths for add_path — restrict to allowed roots.
/// Prevents arbitrary file exfiltration via the IPFS publish path.
fn validate_source_path(data_dir: &Path, src: &Path) -> Result<(), String> {
    if !src.is_absolute() {
        return Err("Source path must be absolute".to_string());
    }

    // Canonicalize to resolve symlinks and ..
    let resolved = if src.exists() {
        src.canonicalize()
            .map_err(|e| format!("Failed to canonicalize source path: {}", e))?
    } else if let Some(parent) = src.parent() {
        if parent.exists() {
            let p = parent
                .canonicalize()
                .map_err(|e| format!("Failed to canonicalize parent: {}", e))?;
            p.join(src.file_name().unwrap_or_default())
        } else {
            src.to_path_buf()
        }
    } else {
        src.to_path_buf()
    };

    // The source path above is canonicalized, so the allowed roots must be
    // canonicalized too (macOS: /tmp and $TMPDIR are symlinks into /private).
    let data_dir = data_dir
        .canonicalize()
        .unwrap_or_else(|_| data_dir.to_path_buf());
    let tmp_dir = std::env::temp_dir();
    let tmp_dir = tmp_dir.canonicalize().unwrap_or(tmp_dir);

    if !resolved.starts_with(&data_dir) && !resolved.starts_with(&tmp_dir) {
        return Err(format!(
            "Source path must be under {} or {} (got: {})",
            data_dir.display(),
            tmp_dir.display(),
            resolved.display()
        ));
    }

    Ok(())
}

// ── Kubo binary discovery ───────────────────────────────────────────

/// The kubo in this provider's own directory. Runtime starts the provider from
/// a private directory and places the kubo it checked there, so that copy is
/// used before anything an environment variable or `PATH` could name.
fn kubo_beside(exe: Option<PathBuf>) -> Option<PathBuf> {
    exe.map(|exe| exe.with_file_name("kubo"))
        .filter(|kubo| kubo.is_file())
}

fn find_kubo_binary(data_dir: &Path) -> Option<PathBuf> {
    if let Some(checked) = kubo_beside(std::env::current_exe().ok()) {
        return Some(checked);
    }

    // 1. Explicit override
    if let Ok(path) = std::env::var("ELASTOS_IPFS_KUBO_PATH") {
        let p = PathBuf::from(&path);
        if p.is_file() {
            return Some(p);
        }
    }

    // 2. Standard install location
    let installed = data_dir.join("bin/kubo");
    if installed.is_file() {
        return Some(installed);
    }

    // 3. Managed runtimes keep provider/external binaries in the parent runtime bin dir.
    if let Some(dir) = std::env::var_os("ELASTOS_CAPSULE_BIN_DIR") {
        let installed = PathBuf::from(dir).join("kubo");
        if installed.is_file() {
            return Some(installed);
        }
    }

    None
}

// ── ls helpers ──────────────────────────────────────────────────────

fn collect_ls_entries(json: &serde_json::Value, prefix: &str, out: &mut Vec<serde_json::Value>) {
    if let Some(objects) = json["Objects"].as_array() {
        for obj in objects {
            if let Some(links) = obj["Links"].as_array() {
                for link in links {
                    let name = link["Name"].as_str().unwrap_or("");
                    let hash = link["Hash"].as_str().unwrap_or("");
                    let size = link["Size"].as_u64().unwrap_or(0);
                    let link_type = link["Type"].as_u64().unwrap_or(0);
                    if name.is_empty() {
                        continue;
                    }
                    let path = if prefix.is_empty() {
                        name.to_string()
                    } else {
                        format!("{}/{}", prefix, name)
                    };
                    let type_str = match link_type {
                        1 => "directory",
                        2 => "file",
                        _ => "unknown",
                    };
                    out.push(serde_json::json!({
                        "name": path,
                        "hash": hash,
                        "size": size,
                        "type": type_str,
                    }));
                }
            }
        }
    }
}

fn collect_ls_files_recursive(
    provider: &mut IpfsProvider,
    json: &serde_json::Value,
    prefix: &str,
    out: &mut Vec<String>,
) {
    if let Some(objects) = json["Objects"].as_array() {
        for obj in objects {
            if let Some(links) = obj["Links"].as_array() {
                for link in links {
                    let name = link["Name"].as_str().unwrap_or("");
                    let hash = link["Hash"].as_str().unwrap_or("");
                    if name.is_empty() {
                        continue;
                    }
                    let path = if prefix.is_empty() {
                        name.to_string()
                    } else {
                        format!("{}/{}", prefix, name)
                    };
                    let link_type = link["Type"].as_u64().unwrap_or(0);
                    match link_type {
                        1 if !hash.is_empty() => {
                            // Directory — recurse
                            if provider.ensure_kubo().is_err() {
                                continue;
                            }
                            let url =
                                kubo_rpc_url(provider.runtime.api_port(), "ls", &[("arg", hash)]);
                            if let Ok(resp) = ureq::post(&url).timeout(HTTP_TIMEOUT).call() {
                                if resp.status() == 200 {
                                    if let Ok(body) = resp.into_string() {
                                        if let Ok(sub_json) =
                                            serde_json::from_str::<serde_json::Value>(&body)
                                        {
                                            collect_ls_files_recursive(
                                                provider, &sub_json, &path, out,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        2 => out.push(path),
                        _ => {}
                    }
                }
            }
        }
    }
}

// ── Main loop ───────────────────────────────────────────────────────

fn main() {
    eprintln!("ipfs-provider: starting v{}", PROVIDER_VERSION);

    let mut provider = IpfsProvider::new();
    serve(&mut provider, io::stdin().lock(), &mut io::stdout());
    eprintln!("ipfs-provider: exiting");
}

/// The wire loop: one JSON request per line, one JSON response per line.
/// At a protocol `shutdown` or stdin EOF the provider shuts down; the public
/// store then stops and reaps its Kubo before the process exits.
fn serve(provider: &mut IpfsProvider, input: impl BufRead, stdout: &mut impl Write) {
    let activity = Arc::new(Mutex::new(()));
    let mut idle_watcher_started = false;
    let mut shutdown_requested = false;

    for line in input.lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                eprintln!("ipfs-provider: stdin error: {}", e);
                break;
            }
        };
        if line.is_empty() {
            continue;
        }

        let request: Request = match parse_request(&line) {
            Ok(req) => req,
            Err(response) => {
                if let Err(error) = write_response(stdout, &response) {
                    tracing::warn!(%error, "response pipe closed; shutting down");
                    break;
                }
                continue;
            }
        };

        if matches!(request, Request::Shutdown) {
            shutdown_requested = true;
            break;
        }
        let _activity = activity.lock().unwrap();
        let response = provider.handle(request);
        if !idle_watcher_started && provider.wants_idle_watcher() {
            // Init has selected the data root before this daemon becomes ready.
            spawn_idle_watcher(
                provider.data_dir.clone(),
                Arc::clone(&activity),
                provider.host_role,
            );
            idle_watcher_started = true;
        }

        let written = write_response(stdout, &response);
        if let Err(error) = &written {
            tracing::warn!(%error, "response pipe closed; shutting down");
        }
        if written.is_err() {
            break;
        }
    }

    provider.wire_shutdown(&activity, shutdown_requested, stdout);
}

/// Writes one response as one JSON line and flushes it.
fn write_response(stdout: &mut impl Write, response: &Response) -> io::Result<()> {
    let json = serde_json::to_string(response).map_err(io::Error::other)?;
    writeln!(stdout, "{json}")?;
    stdout.flush()
}

#[cfg(test)]
#[path = "../../../elastos/crates/elastos-server/src/api/method_examples.rs"]
mod method_examples;

#[cfg(test)]
mod tests {
    use super::*;

    fn remove_coord_file(data_dir: &Path) {
        if let Some(coord) = read_coord_file(data_dir) {
            sharing::remove_matching(data_dir, &coord);
        }
    }

    /// Above every system's limit, so that no program ever has it.
    const NO_PID: u32 = i32::MAX as u32;

    /// A port to be used a little later. A system hands out higher numbers for
    /// port 0 and for outgoing connections, and the first port of a block stays
    /// bound while this process lives, so nobody gets it in between. It is not
    /// tried with a socket: a program that another test starts at that moment
    /// would keep a copy of it, and the port would be in use.
    pub(super) fn unshared_port() -> u16 {
        use std::net::{TcpListener, TcpStream};
        use std::sync::atomic::{AtomicU16, Ordering};
        const BLOCK: u16 = 300;
        static OWN: std::sync::LazyLock<TcpListener> = std::sync::LazyLock::new(|| {
            (12_000..30_000)
                .step_by(usize::from(BLOCK))
                .find_map(|first: u16| {
                    let own = TcpListener::bind(("0.0.0.0", first)).ok()?;
                    (first + 1..first + BLOCK)
                        .all(|port| TcpStream::connect(("127.0.0.1", port)).is_err())
                        .then_some(own)
                })
                .expect("a free block of ports")
        });
        static NEXT: AtomicU16 = AtomicU16::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        assert!(next < BLOCK - 1, "the block of ports is used up");
        OWN.local_addr().unwrap().port() + 1 + next
    }

    /// Listens on the port that a start has tried and let go. A program that
    /// another test starts at that moment has a copy of the start's socket until
    /// it runs its own code, so the port can stay in use for that long.
    fn listen_on_let_go(port: u16) -> std::net::TcpListener {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            match std::net::TcpListener::bind(("127.0.0.1", port)) {
                Ok(listener) => return listener,
                Err(error)
                    if error.kind() == io::ErrorKind::AddrInUse && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("port {port}: {error}"),
            }
        }
    }

    const ADD_PATH_RESPONSE: &[u8] =
        b"{\"Name\":\"release.tar.gz\",\"Hash\":\"QmStreamedFixture\",\"Size\":\"17\"}\n";

    fn add_http_fixture(
        status: u16,
        response: &'static [u8],
    ) -> (u16, std::thread::JoinHandle<(String, Vec<u8>)>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let mut socket = accept_bounded_fixture(&listener);
            let headers = read_bounded_fixture_headers(&mut socket);
            let length: usize = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|value| value.trim().parse().unwrap())
                })
                .unwrap();
            assert!(length < 4 * ADD_PATH_CHUNK);
            let mut body = vec![0; length];
            socket.read_exact(&mut body).unwrap();
            write!(
                socket,
                "HTTP/1.1 {} fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                status,
                response.len()
            )
            .unwrap();
            socket.write_all(response).unwrap();
            (headers, body)
        });
        (port, server)
    }

    #[test]
    fn add_path_streams_exact_multipart_and_keeps_single_file_pin_options() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("release.tar.gz");
        let payload: Vec<u8> = (0..2 * ADD_PATH_CHUNK + 17)
            .map(|n| (n % 251) as u8)
            .collect();
        fs::write(&path, &payload).unwrap();
        for pin in [true, false] {
            let (port, server) = add_http_fixture(200, ADD_PATH_RESPONSE);
            let provider = bounded_cat_fixture_provider(root.path(), port);
            assert_eq!(
                provider.kubo_add_path(&path, pin, None, None).unwrap(),
                "QmStreamedFixture"
            );
            let (headers, body) = server.join().unwrap();
            assert!(headers.starts_with(&format!("POST /api/v0/add?pin={} HTTP/1.1\r\n", pin)));
            assert!(!headers.to_ascii_lowercase().contains("transfer-encoding:"));
            let content_type = headers
                .lines()
                .find(|line| line.to_ascii_lowercase().starts_with("content-type:"))
                .unwrap();
            let boundary = content_type.split("boundary=").nth(1).unwrap();
            assert!(content_type.contains("multipart/form-data; boundary=----elastos"));
            let prefix = format!("--{}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"release.tar.gz\"\r\nContent-Type: application/octet-stream\r\n\r\n", boundary).into_bytes();
            let footer = format!("\r\n--{}--\r\n", boundary).into_bytes();
            assert!(body.starts_with(&prefix) && body.ends_with(&footer));
            assert_eq!(body.len(), prefix.len() + payload.len() + footer.len());
            assert_eq!(
                &body[prefix.len()..body.len() - footer.len()],
                payload.as_slice()
            );
        }
    }

    #[test]
    fn add_path_asks_kubo_for_the_requested_cid_layout() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("file.bin");
        fs::write(&path, b"hello content").unwrap();
        let (port, server) = add_http_fixture(200, ADD_PATH_RESPONSE);
        let provider = bounded_cat_fixture_provider(root.path(), port);
        provider
            .kubo_add_path(&path, false, Some(1), Some(false))
            .unwrap();
        let (headers, _) = server.join().unwrap();
        assert!(headers.contains("cid-version=1"), "{headers}");
        assert!(headers.contains("raw-leaves=false"), "{headers}");
    }

    #[test]
    fn add_path_stream_reader_bounds_reads_and_refuses_short_or_changed_file() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("payload");
        let payload = vec![b'x'; 2 * ADD_PATH_CHUNK + 17];
        fs::write(&path, &payload).unwrap();
        let mut reader = AddPathReader::new(fs::File::open(&path).unwrap()).unwrap();
        let mut buffer = vec![0; 3 * ADD_PATH_CHUNK];
        assert_eq!(reader.read(&mut []).unwrap(), 0);
        let mut total = 0;
        loop {
            let count = reader.read(&mut buffer).unwrap();
            if count == 0 {
                break;
            }
            assert!(count <= ADD_PATH_CHUNK);
            assert_eq!(&buffer[..count], &payload[total..total + count]);
            total += count;
        }
        assert_eq!(total, payload.len());
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(payload.len() as u64 + 1)
            .unwrap();
        assert_eq!(
            reader.read(&mut buffer).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        fs::write(&path, &payload).unwrap();
        let mut reader = AddPathReader::new(fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(reader.read(&mut buffer).unwrap(), ADD_PATH_CHUNK);
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(1)
            .unwrap();
        assert_eq!(
            reader.read(&mut buffer).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn add_path_stream_request_failure_and_nonregular_source_are_errors() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("release.tar.gz");
        fs::write(&path, b"fixture payload").unwrap();
        let (port, server) = add_http_fixture(500, ADD_PATH_RESPONSE);
        let provider = bounded_cat_fixture_provider(root.path(), port);
        let error = provider.kubo_add_path(&path, true, None, None).unwrap_err();
        assert!(error.contains("IPFS add failed") && error.contains("500"));
        let (_, body) = server.join().unwrap();
        assert!(body
            .windows(b"fixture payload".len())
            .any(|part| part == b"fixture payload"));
        assert!(provider
            .kubo_add_path(root.path(), true, None, None)
            .unwrap_err()
            .contains("regular file"));
    }

    const DIRECTORY_ROOT_RESPONSE: &[u8] =
        b"{\"Name\":\"assets/data.bin\",\"Hash\":\"bafkfile\"}\n{\"Name\":\"\",\"Hash\":\"bafyroot\"}\n";

    #[test]
    fn directory_add_returns_only_requested_files_and_refuses_missing_or_duplicate_rows() {
        let file = r#"{"Name":"assets/data.bin","Hash":"bafkfile"}"#;
        let directory = r#"{"Name":"assets","Hash":"bafydirectory"}"#;
        let root = r#"{"Name":"","Hash":"bafyroot"}"#;
        let parse = |body: &str| directory_add_file_cids(body, ["assets/data.bin"].into_iter());
        assert_eq!(
            parse(&[file, directory, root].join("\n")).unwrap(),
            serde_json::json!({ "cid": "bafyroot", "file_cids": { "assets/data.bin": "bafkfile" } })
        );
        assert!(parse(&[directory, root].join("\n")).is_err());
        assert!(parse(&[file, file, root].join("\n")).is_err());
        assert!(parse(&[file, root, root].join("\n")).is_err());
        assert!(parse(&[file, directory].join("\n")).is_err());
    }

    fn multipart_boundary(headers: &str) -> String {
        headers
            .lines()
            .find_map(|line| line.split("boundary=").nth(1))
            .unwrap()
            .trim()
            .to_owned()
    }

    fn without_boundary(body: &[u8], boundary: &str) -> Vec<u8> {
        let mut kept = Vec::with_capacity(body.len());
        let mut rest = body;
        while let Some((&byte, tail)) = rest.split_first() {
            if rest.starts_with(boundary.as_bytes()) {
                rest = &rest[boundary.len()..];
            } else {
                kept.push(byte);
                rest = tail;
            }
        }
        kept
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn local_object_add_streams_the_parts_and_options_of_directory_add() {
        let root = tempfile::tempdir().unwrap();
        let object = root.path().join("object");
        fs::create_dir_all(object.join("assets")).unwrap();
        let files: [(&str, Vec<u8>); 3] = [
            ("index.html", b"<p>held</p>".to_vec()),
            (
                "assets/data.bin",
                (0..2 * ADD_PATH_CHUNK + 17)
                    .map(|n| (n % 251) as u8)
                    .collect(),
            ),
            ("_elastos_object.json", b"{\"files\":[]}".to_vec()),
        ];
        for (path, bytes) in &files {
            fs::write(object.join(path), bytes).unwrap();
        }
        let (port, server) = add_http_fixture(200, DIRECTORY_ROOT_RESPONSE);
        let provider = bounded_cat_fixture_provider(root.path(), port);
        let encoded = files
            .iter()
            .map(|(path, bytes)| DirFile {
                path: path.to_string(),
                data: BASE64.encode(bytes),
            })
            .collect();
        assert_eq!(
            provider.kubo_add_directory(encoded, false, false).unwrap(),
            serde_json::json!({ "cid": "bafyroot" })
        );
        let (json_headers, json_body) = server.join().unwrap();

        let (port, server) = add_http_fixture(200, DIRECTORY_ROOT_RESPONSE);
        let provider = bounded_cat_fixture_provider(root.path(), port);
        let local = LocalObject {
            root: object,
            files: files
                .iter()
                .map(|(path, bytes)| StagedFile {
                    path: path.to_string(),
                    size: bytes.len() as u64,
                })
                .collect(),
        };
        assert!(local.valid_shape());
        assert_eq!(
            provider.kubo_add_local_object(&local, false).unwrap(),
            serde_json::json!({"cid": "bafyroot"})
        );
        let (headers, body) = server.join().unwrap();
        // The same add options and parts, apart from the random boundary, give
        // Kubo the same directory, so the CID equals the original JSON import.
        // Runtime pins only after comparing it.
        assert_eq!(headers.lines().next(), json_headers.lines().next());
        assert!(headers.lines().next().unwrap().contains("&pin=false&"));
        assert!(!headers.to_ascii_lowercase().contains("transfer-encoding:"));
        assert_eq!(
            without_boundary(&body, &multipart_boundary(&headers)),
            without_boundary(&json_body, &multipart_boundary(&json_headers))
        );
        let reply = concat!(
            "{\"Name\":\"assets/data.bin\",\"Hash\":\"bafydata\"}\n",
            "{\"Name\":\"index.html\",\"Hash\":\"bafyindex\"}\n",
            "{\"Name\":\"_elastos_object.json\",\"Hash\":\"bafymanifest\"}\n",
            "{\"Name\":\"\",\"Hash\":\"bafyroot\"}\n",
        );
        let (port, server) = add_http_fixture(200, reply.as_bytes());
        let provider = bounded_cat_fixture_provider(root.path(), port);
        assert_eq!(
            provider.kubo_add_local_object(&local, true).unwrap(),
            serde_json::json!({
                "cid": "bafyroot",
                "file_cids": {
                    "assets/data.bin": "bafydata",
                    "index.html": "bafyindex",
                    "_elastos_object.json": "bafymanifest",
                },
            })
        );
        let (headers, body) = server.join().unwrap();
        assert_eq!(headers.lines().next(), json_headers.lines().next());
        assert_eq!(
            without_boundary(&body, &multipart_boundary(&headers)),
            without_boundary(&json_body, &multipart_boundary(&json_headers))
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn local_object_add_refuses_unsafe_descriptors_links_and_changed_files() {
        let root = tempfile::tempdir().unwrap();
        let object = root.path().join("object");
        fs::create_dir(&object).unwrap();
        fs::write(object.join("a.txt"), b"abc").unwrap();
        fs::write(object.join("_elastos_object.json"), b"{}").unwrap();
        let mut provider = bounded_cat_fixture_provider(root.path(), 0);
        let refused = serde_json::to_value(private_preparation_error()).unwrap();
        let manifest = serde_json::json!({"path":"_elastos_object.json","size":2});
        let request = |root: serde_json::Value, files: serde_json::Value| serde_json::json!({"op":"runtime_add_local_object","object":{"root":root,"files":files}});
        let mut requests: Vec<_> = [
            serde_json::json!([]),
            serde_json::json!([{"path":"a.txt","size":3}]),
            serde_json::json!([{"path":"../a.txt","size":3}, manifest]),
            serde_json::json!([{"path":"a\"b","size":3}, manifest]),
            serde_json::json!([{"path":"a\r\nb","size":3}, manifest]),
            serde_json::json!([{"path":"a.txt","size":3}, {"path":"a.txt/b","size":1}, manifest]),
            serde_json::json!([manifest, manifest]),
        ]
        .into_iter()
        .map(|files| request(serde_json::json!(object), files))
        .collect();
        requests.push(request(
            serde_json::json!("object"),
            serde_json::json!([manifest]),
        ));
        let mut extra = request(serde_json::json!(object), serde_json::json!([manifest]));
        extra["pin"] = serde_json::json!(false);
        requests.push(extra);
        for request in requests {
            let response = match parse_request(&request.to_string()) {
                Ok(parsed) => provider.handle(parsed),
                Err(response) => response,
            };
            assert_eq!(
                serde_json::to_value(response).unwrap(),
                refused,
                "{request}"
            );
        }
        // Roots and files the import cannot trust are refused before anything
        // reaches Kubo: this fixture has no backend, so a sent request would
        // fail differently.
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("secret"), b"abc").unwrap();
        fs::write(outside.path().join("_elastos_object.json"), b"{}").unwrap();
        fs::create_dir(outside.path().join("dir")).unwrap();
        fs::write(outside.path().join("dir/a.txt"), b"abc").unwrap();
        std::os::unix::fs::symlink(outside.path().join("secret"), object.join("linked.txt"))
            .unwrap();
        std::os::unix::fs::symlink(outside.path().join("dir"), object.join("linked")).unwrap();
        let linked_root = root.path().join("linked-root");
        std::os::unix::fs::symlink(outside.path(), &linked_root).unwrap();
        for (object_root, path, size, refusal) in [
            (&object, "a.txt", 4, "Local object file refused"),
            (&object, "linked.txt", 3, "Local object file refused"),
            (&object, "linked/a.txt", 3, "Local object file refused"),
            (
                &outside.path().to_path_buf(),
                "secret",
                3,
                "Local object root refused",
            ),
            (&linked_root, "secret", 3, "Local object root refused"),
        ] {
            let candidate = LocalObject {
                root: object_root.clone(),
                files: vec![
                    StagedFile {
                        path: path.into(),
                        size,
                    },
                    StagedFile {
                        path: "_elastos_object.json".into(),
                        size: 2,
                    },
                ],
            };
            assert!(candidate.valid_shape());
            let error = provider
                .kubo_add_local_object(&candidate, false)
                .unwrap_err();
            assert!(error.starts_with(refusal), "{path}: {error}");
        }
    }

    fn private_hash_fixture_request() -> serde_json::Value {
        serde_json::json!({"op":"runtime_hash_staged_directory","directory":{
            "root":"/private/fixture",
            "files":[{"path":"capsule.json","size":2},{"path":"_elastos_object.json","size":2},{"path":"weights.gguf","size":4}],
            "total_bytes":8,
        }})
    }

    #[test]
    fn private_ipfs_capacity_request_is_strict_and_cold_is_unavailable() {
        for wire in [
            serde_json::json!({"op":"runtime_check_capacity"}),
            serde_json::json!({"op":"runtime_check_capacity","required_bytes":null}),
            serde_json::json!({"op":"runtime_check_capacity","required_bytes":-1}),
            serde_json::json!({"op":"runtime_check_capacity","required_bytes":"private-value"}),
            serde_json::json!({"op":"runtime_check_capacity","required_bytes":1,"path":"private-value"}),
        ] {
            let error = parse_request(&wire.to_string()).unwrap_err();
            assert_eq!(
                serde_json::to_value(error).unwrap(),
                serde_json::to_value(private_preparation_error()).unwrap()
            );
        }
        let root = tempfile::tempdir().unwrap();
        let mut provider = bounded_cat_fixture_provider(root.path(), 0);
        provider.runtime = KuboRuntime::cold();
        for required_bytes in [0, 1, MAX_CAPACITY_REQUIRED_BYTES + 1, u64::MAX] {
            let wire =
                serde_json::json!({"op":"runtime_check_capacity","required_bytes":required_bytes});
            assert!(wire.to_string().len() < 128);
            let response = provider.handle(parse_request(&wire.to_string()).unwrap());
            assert_eq!(
                serde_json::to_value(response).unwrap(),
                serde_json::to_value(private_preparation_error()).unwrap()
            );
        }
        assert_eq!(provider.runtime.wire_state(), KuboState::Cold);
        assert!(provider.runtime.child_pid().is_none());
        assert!(!provider.repo_dir.exists());
    }

    #[test]
    fn private_ipfs_descriptor_is_strict_and_failure_is_sanitized() {
        for (pointer, value) in [
            ("/directory/root", serde_json::json!(42)),
            (
                "/directory/files/0/size",
                serde_json::json!("private-value"),
            ),
            ("/directory/total_bytes", serde_json::json!(-1)),
        ] {
            let mut wire = private_hash_fixture_request();
            *wire.pointer_mut(pointer).unwrap() = value;
            let err = parse_request(&wire.to_string()).unwrap_err();
            assert_eq!(
                serde_json::to_value(err).unwrap(),
                serde_json::to_value(private_preparation_error()).unwrap()
            );
        }
        for pointer in ["", "/directory", "/directory/files/0"] {
            let mut wire = private_hash_fixture_request();
            wire.pointer_mut(pointer)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("expected_cid".into(), serde_json::json!("private-value"));
            assert!(parse_request(&wire.to_string()).is_err());
        }
        assert!(
            parse_request(r#"{"op":"runtime_prepare_backend","path":"private-value"}"#).is_err()
        );
        let root = tempfile::tempdir().unwrap();
        let mut provider = IpfsProvider {
            host_role: crate::HostRole::User,
            initialized: true,
            runtime: KuboRuntime::cold(),
            kubo_binary: None,
            data_dir: root.path().join("absent"),
            repo_dir: root.path().join("absent-repo"),
            public: None,
        };
        for (pointer, value) in [
            ("/directory/root", serde_json::json!("relative")),
            ("/directory/files/0/path", serde_json::json!("../secret")),
            ("/directory/files", serde_json::json!([])),
            ("/directory/files/0/size", serde_json::json!(u64::MAX)),
            ("/directory/total_bytes", serde_json::json!(9)),
        ] {
            let mut wire = private_hash_fixture_request();
            *wire.pointer_mut(pointer).unwrap() = value;
            let response = provider.handle(parse_request(&wire.to_string()).unwrap());
            assert_eq!(
                serde_json::to_value(response).unwrap(),
                serde_json::to_value(private_preparation_error()).unwrap()
            );
        }
        let response =
            provider.handle(parse_request(r#"{"op":"runtime_prepare_backend"}"#).unwrap());
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            serde_json::to_value(private_preparation_error()).unwrap()
        );
        assert!(!provider.data_dir.exists());
        assert!(!provider.repo_dir.exists());
        assert_eq!(provider.runtime.wire_state(), KuboState::Cold);
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn private_ipfs_cold_readiness_precedes_bounded_read_without_prefetch() {
        let root = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut provider = serving_fixture_provider(root.path(), port);
        provider.runtime = KuboRuntime::cold();
        // Existing live coordination makes this binary unnecessary to execute.
        provider.kubo_binary = Some(root.path().join("must-not-execute"));
        assert!(matches!(
            provider.handle(serde_json::from_value(bounded_cat_fixture_request()).unwrap()),
            Response::Error { .. }
        ));
        assert!(matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        let backend = std::thread::spawn(move || {
            let mut version_socket = accept_bounded_fixture(&listener);
            let version_headers = read_bounded_fixture_headers(&mut version_socket);
            version_socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\n{\"Version\":\"0.40.1\"}").unwrap();
            drop(version_socket);
            let mut socket = accept_bounded_fixture(&listener);
            let headers = read_bounded_fixture_headers(&mut socket);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n89ab")
                .unwrap();
            (version_headers, headers)
        });
        let ready = provider.handle(parse_request(r#"{"op":"runtime_prepare_backend"}"#).unwrap());
        let result =
            provider.handle(serde_json::from_value(bounded_cat_fixture_request()).unwrap());
        let (version_headers, headers) = backend.join().unwrap();
        assert_eq!(
            serde_json::to_value(ready).unwrap(),
            serde_json::json!({"status":"ok"})
        );
        assert_eq!(provider.runtime.wire_state(), KuboState::Ready);
        assert!(version_headers.starts_with("POST /api/v0/version"));
        assert!(headers.starts_with("POST /api/v0/cat?"));
        assert!(headers.contains("offline=true"));
        assert!(headers.contains("timeout=100ms"));
        assert!(headers.contains("offset=8") && headers.contains("length=4"));
        let Response::Ok { data: Some(data) } = result else {
            panic!("bounded read failed");
        };
        assert_eq!(
            BASE64.decode(data["data"].as_str().unwrap()).unwrap(),
            b"89ab"
        );
        assert!(fixture_repo_is_untouched(root.path()));
        assert!(provider.runtime.child_pid().is_none());
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn private_ipfs_readiness_rejects_live_pid_with_dead_api() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = bounded_cat_fixture_provider(root.path(), unshared_port());
        provider.runtime = KuboRuntime::cold();
        provider.kubo_binary = Some(root.path().join("must-not-execute"));
        let response =
            provider.handle(parse_request(r#"{"op":"runtime_prepare_backend"}"#).unwrap());
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            serde_json::to_value(private_preparation_error()).unwrap()
        );
        assert_eq!(provider.runtime.wire_state(), KuboState::Error);
        assert!(provider.runtime.child_pid().is_none());
        assert!(!provider.repo_dir.exists());
    }

    #[test]
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn private_ipfs_unsupported_platform_fails_without_startup() {
        let mut provider = IpfsProvider::new();
        for request in [
            private_hash_fixture_request(),
            serde_json::json!({"op":"runtime_prepare_backend"}),
            serde_json::json!({"op":"runtime_check_capacity","required_bytes":1}),
        ] {
            let response = provider.handle(parse_request(&request.to_string()).unwrap());
            assert_eq!(
                serde_json::to_value(response).unwrap(),
                serde_json::to_value(private_preparation_error()).unwrap()
            );
        }
        assert_eq!(provider.runtime.wire_state(), KuboState::Cold);
        assert!(provider.runtime.child_pid().is_none());
    }

    fn bounded_cat_fixture_request() -> serde_json::Value {
        serde_json::json!({
            "op": "cat", "bounded_read": true,
            "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
            "path": "weights.gguf",
            "_runtime_invocation": {
                "schema": "elastos.provider.invocation/v1", "source": "content-provider",
                "target": "ipfs", "op": "cat", "transport": "runtime-local-provider-plane",
                "transfer": "bytes", "range": { "start": 8, "end": 11 },
                "progress": { "request_id": "range-fixture", "expected_bytes": 4 }
            }
        })
    }

    fn bounded_cat_fixture_provider(root: &Path, port: u16) -> IpfsProvider {
        write_coord_file(
            root,
            &CoordFile {
                kubo_pid: std::process::id(),
                kubo_birth: None,
                api_port: port,
                gateway_port: port,
                started_at: 1,
                last_used: 1,
                offline: true,
                synced: true,
            },
        );
        IpfsProvider {
            host_role: HostRole::User,
            initialized: true,
            runtime: KuboRuntime::ready(None, port, port, None),
            kubo_binary: None,
            data_dir: root.to_path_buf(),
            repo_dir: root.join("unused-repo"),
            public: None,
        }
    }

    const FIXTURE_IDENTITY: &[u8] = br#"{"Identity":{"PeerID":"fixture"}}"#;

    /// `bounded_cat_fixture_provider` with a repo that the Kubo double on
    /// `port` serves (see `accept_kubo_request`).
    fn serving_fixture_provider(root: &Path, port: u16) -> IpfsProvider {
        let provider = bounded_cat_fixture_provider(root, port);
        fs::create_dir_all(&provider.repo_dir).unwrap();
        fs::write(provider.repo_dir.join("config"), FIXTURE_IDENTITY).unwrap();
        provider
    }

    /// Whether the repo of `serving_fixture_provider` is as it was made: no
    /// start wrote its config and nothing else is there.
    fn fixture_repo_is_untouched(root: &Path) -> bool {
        let repo = root.join("unused-repo");
        fs::read(repo.join("config")).unwrap() == FIXTURE_IDENTITY
            && fs::read_dir(&repo).unwrap().count() == 1
    }

    #[test]
    fn bounded_read_after_idle_stop_refuses_within_deadline_without_startup() {
        for missing_coord in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let mut provider =
                bounded_cat_fixture_provider(root.path(), listener.local_addr().unwrap().port());
            provider.kubo_binary = Some(root.path().join("must-not-execute"));
            if missing_coord {
                remove_coord_file(root.path());
            } else {
                let mut coord = read_coord_file(root.path()).unwrap();
                coord.kubo_pid = NO_PID;
                assert!(!is_pid_alive(coord.kubo_pid));
                write_coord_file(root.path(), &coord);
            }
            let started = Instant::now();
            let response =
                provider.handle(serde_json::from_value(bounded_cat_fixture_request()).unwrap());
            assert!(started.elapsed() < BOUNDED_READ_TIMEOUT);
            assert!(
                matches!(response, Response::Error { code, .. } if code == "bounded_read_failed")
            );
            assert_eq!(provider.runtime.wire_state(), KuboState::Cold);
            assert!(provider.runtime.child_pid().is_none());
            assert!(!provider.repo_dir.exists());
            assert!(matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        }
    }

    #[test]
    fn unbounded_read_refreshes_ready_backend_ports_from_coord() {
        let root = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut provider =
            serving_fixture_provider(root.path(), listener.local_addr().unwrap().port());
        provider.runtime.set_ports_for_test(0, 0);
        let backend = std::thread::spawn(move || {
            let mut socket = accept_bounded_fixture(&listener);
            let headers = read_bounded_fixture_headers(&mut socket);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n89ab")
                .unwrap();
            headers
        });
        assert_eq!(
            provider
                .fetch_bytes("release-cid", WHOLE_CONTENT_CEILING)
                .unwrap(),
            b"89ab"
        );
        assert!(backend
            .join()
            .unwrap()
            .starts_with("POST /api/v0/cat?arg=release-cid"));
        assert_eq!(provider.runtime.wire_state(), KuboState::Ready);
        assert!(provider.runtime.child_pid().is_none());
    }

    /// A Kubo double whose `served_by` request gets `answer`; every other
    /// request fails, so the read reaches that route. The thread returns the
    /// request lines and the body bytes `answer` managed to send.
    fn kubo_answering<F>(
        served_by: &'static str,
        answer: F,
    ) -> (u16, std::thread::JoinHandle<(Vec<String>, u64)>)
    where
        F: FnOnce(&mut std::net::TcpStream) -> u64 + Send + 'static,
    {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let serving = std::thread::spawn(move || {
            let mut requests = Vec::new();
            loop {
                let mut socket = accept_bounded_fixture(&listener);
                let headers = read_bounded_fixture_headers(&mut socket);
                requests.push(headers.lines().next().unwrap_or_default().to_string());
                if !headers.starts_with(served_by) {
                    socket
                        .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .unwrap();
                    continue;
                }
                socket
                    .set_write_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                let sent = answer(&mut socket);
                return (requests, sent);
            }
        });
        (port, serving)
    }

    /// Writes `total` bytes of `byte` in 1 MiB pieces until the reader stops.
    fn write_body(socket: &mut std::net::TcpStream, total: u64, byte: impl Fn(u64) -> u8) -> u64 {
        let mut sent = 0u64;
        while sent < total {
            let piece: Vec<u8> = (sent..total.min(sent + 1024 * 1024)).map(&byte).collect();
            if socket.write_all(&piece).is_err() {
                break;
            }
            sent += piece.len() as u64;
        }
        sent
    }

    #[test]
    fn whole_read_past_its_limit_is_refused_while_reading() {
        let limit = elastos_common::MAX_WHOLE_CONTENT_BYTES as u64;
        // The local Kubo read; a read carrying its own limit is in
        // `whole_bounded_cat_hit_past_its_limit_is_refused_while_reading`.
        let served_by = "POST /api/v0/cat";
        let root = tempfile::tempdir().unwrap();
        // One answer of three times the limit, with no declared length.
        let (port, backend) = kubo_answering(served_by, move |socket| {
            if socket
                .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                .is_err()
            {
                return 0;
            }
            write_body(socket, 3 * limit, |_| b'a')
        });
        let mut provider = serving_fixture_provider(root.path(), port);
        let request = serde_json::json!({"op": "cat", "cid": "large-cid"});
        let response = provider.handle(serde_json::from_value(request).unwrap());
        let (requests, sent) = backend.join().unwrap();
        match &response {
            Response::Error { code, message } => {
                assert_eq!(code, "cat_failed");
                assert_eq!(
                    message,
                    &format!("{WHOLE_CONTENT_TOO_LARGE} of {limit} bytes")
                );
            }
            Response::Ok { .. } => panic!("content past the limit was returned"),
        }
        assert!(
            sent < 2 * limit,
            "the provider read on past the limit ({sent} bytes sent)"
        );
        assert_eq!(
            requests,
            [format!("{served_by}?arg=large-cid HTTP/1.1")],
            "a refused read is not repeated"
        );
    }

    #[test]
    fn whole_read_of_the_largest_release_artifact_succeeds() {
        // elastos-x86_64-linux in the 0.8.0-alpha.24 signed set.
        const SIZE: u64 = 115_118_616;
        let byte = |offset: u64| (offset.wrapping_mul(2_654_435_761) >> 13) as u8;
        let (port, backend) = kubo_answering("POST /api/v0/cat", move |socket| {
            let header =
                format!("HTTP/1.1 200 OK\r\nContent-Length: {SIZE}\r\nConnection: close\r\n\r\n");
            if socket.write_all(header.as_bytes()).is_err() {
                return 0;
            }
            write_body(socket, SIZE, byte)
        });
        let root = tempfile::tempdir().unwrap();
        let mut provider = serving_fixture_provider(root.path(), port);
        let response = provider.cat("release-cid", None, None);
        let (_, sent) = backend.join().unwrap();
        assert_eq!(sent, SIZE);
        let Response::Ok { data: Some(data) } = response else {
            panic!("release-sized read failed: {response:?}");
        };
        let bytes = BASE64.decode(data["data"].as_str().unwrap()).unwrap();
        assert_eq!(bytes.len() as u64, SIZE);
        assert!(bytes
            .iter()
            .enumerate()
            .all(|(offset, value)| *value == byte(offset as u64)));
    }

    #[test]
    #[cfg(unix)]
    fn immediate_recovery_read_reaps_delayed_previous_daemon_before_replacement() {
        let root = tempfile::tempdir().unwrap();
        let mut previous = Command::new("sh")
            .args(["-c", "trap 'sleep 1; exit 0' TERM; printf ready; read line"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = [0; 5];
        previous
            .stdout
            .as_mut()
            .unwrap()
            .read_exact(&mut ready)
            .unwrap();
        assert_eq!(&ready, b"ready");
        let previous_pid = previous.id();
        let mut provider = bounded_cat_fixture_provider(root.path(), 0);
        provider.runtime.set_child_for_test(previous);
        remove_coord_file(root.path());

        // The replacement fixture exposes only the startup health and cat calls.
        provider.kubo_binary = Some(kubo_fixture(root.path()));
        let started_path = provider.repo_dir.with_extension("started");
        let backend = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(12);
            let port = loop {
                if let Ok(address) = fs::read_to_string(&started_path) {
                    if let Some(port) = address
                        .rsplit('/')
                        .next()
                        .and_then(|value| value.parse::<u16>().ok())
                    {
                        break port;
                    }
                }
                assert!(Instant::now() < deadline, "replacement was not started");
                std::thread::sleep(Duration::from_millis(10));
            };
            let listener = listen_on_let_go(port);
            listener.set_nonblocking(true).unwrap();
            let mut health = accept_in_time(|| listener.accept());
            let health_headers = read_bounded_fixture_headers(&mut health);
            health
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .unwrap();
            drop(health);
            let mut cat = accept_bounded_fixture(&listener);
            let cat_headers = read_bounded_fixture_headers(&mut cat);
            cat.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n89ab")
                .unwrap();
            (health_headers, cat_headers)
        });

        assert_eq!(unsafe { libc::kill(previous_pid as i32, libc::SIGTERM) }, 0);
        let started = Instant::now();
        let result = provider.fetch_bytes("release-cid", WHOLE_CONTENT_CEILING);
        let elapsed = started.elapsed();
        let previous_reaped = was_waited_for(previous_pid);
        if let Some(mut replacement) = provider.runtime.take_child() {
            let _ = replacement.kill();
            replacement.wait().unwrap();
        }
        // Settle the previous fixture even when a regression loses its Child handle.
        unsafe { libc::waitpid(previous_pid as i32, std::ptr::null_mut(), 0) };
        let (health_headers, cat_headers) = backend.join().unwrap();
        assert_eq!(result.unwrap(), b"89ab");
        assert!(elapsed >= Duration::from_secs(1));
        assert!(
            previous_reaped,
            "previous Child was replaced before it was reaped"
        );
        assert!(health_headers.starts_with("POST /api/v0/id"));
        assert!(cat_headers.starts_with("POST /api/v0/cat?arg=release-cid"));
    }

    #[test]
    #[cfg(unix)]
    fn previous_daemon_is_force_stopped_and_reaped_within_stop_bound() {
        let root = tempfile::tempdir().unwrap();
        let previous = Command::new("sleep").arg("60").spawn().unwrap();
        let previous_pid = previous.id();
        let mut provider = bounded_cat_fixture_provider(root.path(), 0);
        provider.runtime.set_child_for_test(previous);
        let started = Instant::now();
        let result = provider.reap_previous_kubo();
        let elapsed = started.elapsed();
        // Before the cleanup below, which waits for a child that is still here.
        let waited = was_waited_for(previous_pid);
        if let Some(mut remaining) = provider.runtime.take_child() {
            let _ = remaining.kill();
            let _ = remaining.wait();
        }
        result.unwrap();
        assert!(elapsed >= KUBO_STOP_TIMEOUT);
        assert!(elapsed < KUBO_STOP_TIMEOUT * 2 + LOCKFILE_POLL_INTERVAL);
        assert!(waited, "the previous Kubo was let go without a wait");
    }

    /// Whether this process, its parent, has waited for `pid`. `is_pid_alive` does
    /// not tell: a finished child that nobody waited for counts as ended there.
    #[cfg(unix)]
    fn was_waited_for(pid: u32) -> bool {
        // SAFETY: a look at one own child; no status is written.
        unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), libc::WNOHANG) == -1 }
    }

    /// After an idle stop the first request can be a bounded read. It refuses,
    /// and the engine that this provider started is still waited for: at once
    /// when it has finished, else before the next one starts.
    #[test]
    #[cfg(unix)]
    fn bounded_read_after_an_idle_stop_leaves_no_engine_unwaited() {
        for finished in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let mut provider = cold_fixture_provider(root.path());
            provider.kubo_binary = Some(if finished {
                kubo_fixture(root.path())
            } else {
                kubo_fixture_ignoring_term(root.path())
            });
            let health = answer_fixture_health(provider.repo_dir.clone());
            provider.ensure_kubo().unwrap();
            health.join().unwrap();
            let earlier = provider.runtime.child_pid().unwrap();
            let coord = read_coord_file(root.path()).unwrap();
            stop_idle_kubo(&coord, root.path(), &mut IdleRecord::new(HostRole::User));
            assert!(read_coord_file(root.path()).is_none());
            let deadline = Instant::now() + KUBO_STOP_TIMEOUT;
            while finished && is_pid_alive(earlier) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }

            let started = Instant::now();
            let read =
                provider.handle(serde_json::from_value(bounded_cat_fixture_request()).unwrap());
            let elapsed = started.elapsed();
            let owned = provider.runtime.child_pid();
            let waited_at_once = was_waited_for(earlier);

            fs::remove_file(provider.repo_dir.with_extension("started")).unwrap();
            let health = answer_fixture_health(provider.repo_dir.clone());
            let restarted = provider.ensure_kubo();
            let waited = was_waited_for(earlier);
            let now = provider.runtime.child_pid();
            stop_fixture_daemon(&mut provider);
            if !waited {
                signal_pid(earlier, libc::SIGKILL);
                unsafe { libc::waitpid(earlier as i32, std::ptr::null_mut(), 0) };
            }
            restarted.unwrap();
            health.join().unwrap();
            assert!(matches!(read, Response::Error { code, .. } if code == "bounded_read_failed"));
            assert!(elapsed < Duration::from_secs(1), "{elapsed:?}");
            assert_eq!(waited_at_once, finished);
            assert_eq!(owned, (!finished).then_some(earlier));
            assert!(waited, "finished {finished}: nobody waited for the engine");
            assert!(now.is_some_and(|pid| pid != earlier));
        }
    }

    /// Ends the engine `pid` as a crash does and does not wait for it.
    #[cfg(unix)]
    fn end_without_a_wait(pid: u32) {
        assert!(signal_pid(pid, libc::SIGKILL));
        let deadline = Instant::now() + KUBO_STOP_TIMEOUT;
        while is_pid_alive(pid) {
            assert!(Instant::now() < deadline, "the stand-in did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    fn assert_cold(status: &Response, engine: Option<u32>, case: &str) {
        let Response::Ok { data: Some(status) } = status else {
            panic!("{case}: no status");
        };
        assert_eq!(status["state"], "cold", "{case}: {status}");
        assert!(status["api_endpoint"].is_null(), "{case}: {status}");
        assert!(status["gateway_endpoint"].is_null(), "{case}: {status}");
        assert_eq!(status["kubo_pid"], serde_json::json!(engine), "{case}");
    }

    /// The engine still runs when a bounded read refuses, so the provider keeps
    /// it. It ends later. The next request, whichever it is, waits for it and
    /// does not answer for it.
    #[test]
    #[cfg(unix)]
    fn status_after_the_engine_has_ended_is_cold_and_waits_for_it() {
        for refused_read_first in [true, false] {
            let case = format!("refused read first: {refused_read_first}");
            let root = tempfile::tempdir().unwrap();
            let mut provider = bounded_cat_fixture_provider(root.path(), 1);
            let own = Command::new("sleep").arg("60").spawn().unwrap();
            let own_pid = own.id();
            provider.runtime.set_child_for_test(own);
            if refused_read_first {
                remove_coord_file(root.path());
                let read =
                    provider.handle(serde_json::from_value(bounded_cat_fixture_request()).unwrap());
                assert_eq!(error_code(&read), "bounded_read_failed", "{case}");
                assert_eq!(provider.runtime.child_pid(), Some(own_pid), "{case}");
            } else {
                // A crash: the record still names the engine.
                let mut coord = read_coord_file(root.path()).unwrap();
                coord.kubo_pid = own_pid;
                write_coord_file(root.path(), &coord);
            }
            end_without_a_wait(own_pid);
            assert_cold(&provider.handle(Request::Status), None, &case);
            assert!(was_waited_for(own_pid), "{case}: nobody waited for it");
        }
    }

    /// As above, and another provider has started the next engine by then: its
    /// fresh record does not hide the ended child from a bounded read.
    #[test]
    #[cfg(unix)]
    fn a_newer_engine_of_another_provider_does_not_hide_the_ended_one() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = bounded_cat_fixture_provider(root.path(), 1);
        let coord = read_coord_file(root.path()).unwrap();
        let own = Command::new("sleep").arg("60").spawn().unwrap();
        let own_pid = own.id();
        provider.runtime.set_child_for_test(own);
        remove_coord_file(root.path());
        let read = || serde_json::from_value(bounded_cat_fixture_request()).unwrap();
        let refused = provider.handle(read());
        assert_eq!(error_code(&refused), "bounded_read_failed");
        assert_eq!(provider.runtime.child_pid(), Some(own_pid));

        end_without_a_wait(own_pid);
        fs::create_dir_all(&provider.repo_dir).unwrap();
        let mut newer = hold_repo_lock_in_another_process(&provider.repo_dir.join("repo.lock"));
        let newer_pid = newer.id();
        write_coord_file(
            root.path(),
            &CoordFile {
                kubo_pid: newer_pid,
                ..coord
            },
        );
        provider.handle(read());
        let waited = was_waited_for(own_pid);
        let status = provider.handle(Request::Status);
        let newer_runs = newer.try_wait().unwrap().is_none();
        newer.kill().unwrap();
        newer.wait().unwrap();
        // Only now: a failure above would leave the newer engine running.
        assert!(waited, "the newer engine hid the ended one");
        assert_cold(&status, Some(newer_pid), "newer engine");
        assert!(newer_runs, "another provider's engine was stopped");
    }

    /// A borrowed engine is nobody's child here. Its record tells that it ended.
    #[test]
    #[cfg(unix)]
    fn status_after_a_borrowed_engine_has_ended_is_cold() {
        for record_kept in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let mut provider = bounded_cat_fixture_provider(root.path(), 1);
            let mut coord = read_coord_file(root.path()).unwrap();
            if record_kept {
                coord.kubo_pid = NO_PID;
                write_coord_file(root.path(), &coord);
            } else {
                remove_coord_file(root.path());
            }
            let case = format!("record kept: {record_kept}");
            assert_cold(&provider.handle(Request::Status), None, &case);
        }
    }

    #[test]
    #[cfg(unix)]
    fn status_of_a_live_number_without_this_repos_api_is_cold() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = serving_fixture_provider(root.path(), unshared_port());
        assert_cold(&provider.handle(Request::Status), None, "no answer");
        let (port, stop, api) = slow_kubo(|_| Duration::ZERO);
        let mut provider = serving_fixture_provider(root.path(), port);
        fs::write(
            provider.repo_dir.join("config"),
            br#"{"Identity":{"PeerID":"other"}}"#,
        )
        .unwrap();
        let status = provider.handle(Request::Status);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        api.join().unwrap();
        assert_cold(&status, None, "another repo");
    }

    #[test]
    #[cfg(unix)]
    fn an_answer_for_the_repo_does_not_identify_a_process_number() {
        let root = tempfile::tempdir().unwrap();
        let (port, stop, api) = slow_kubo(|_| Duration::ZERO);
        let mut provider = serving_fixture_provider(root.path(), port);
        let status = provider.handle(Request::Status);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        api.join().unwrap();
        let Response::Ok { data: Some(status) } = status else {
            panic!("no status");
        };
        assert_eq!(status["state"], "ready");
        assert_eq!(status["peer_id"], "fixture");
        assert_eq!(status.get("kubo_pid"), Some(&serde_json::Value::Null));
    }

    /// Another provider replaced the borrowed engine: the remembered addresses
    /// are those of the ended one. An engine that is never borrowed gives none.
    #[test]
    #[cfg(unix)]
    fn status_after_a_borrowed_engine_was_replaced_names_the_newer_one() {
        for offline in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let mut provider = serving_fixture_provider(root.path(), 1);
            let mut newer = hold_repo_lock_in_another_process(&provider.repo_dir.join("repo.lock"));
            let (port, stop, api) = slow_kubo(|_| Duration::ZERO);
            let mut coord = read_coord_file(root.path()).unwrap();
            coord.kubo_pid = newer.id();
            (coord.api_port, coord.gateway_port, coord.offline) = (port, 3, offline);
            write_coord_file(root.path(), &coord);
            let status = provider.handle(Request::Status);
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            api.join().unwrap();
            newer.kill().unwrap();
            newer.wait().unwrap();
            if !offline {
                assert_cold(&status, None, "online engine");
                continue;
            }
            let Response::Ok { data: Some(status) } = status else {
                panic!("no status");
            };
            assert_eq!(status["state"], "ready", "{status}");
            assert_eq!(
                status["api_endpoint"],
                format!("http://127.0.0.1:{port}"),
                "{status}"
            );
            assert_eq!(status["gateway_endpoint"], "http://127.0.0.1:3", "{status}");
            assert_eq!(status["kubo_pid"], coord.kubo_pid, "{status}");
            assert_eq!(status["peer_id"], "fixture", "{status}");
        }
    }

    /// The engine runs when `status` begins and ends while it is asked who it is.
    #[test]
    #[cfg(unix)]
    fn status_while_the_engine_ends_is_cold_and_waits_for_it() {
        let root = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut provider = bounded_cat_fixture_provider(root.path(), port);
        let own = Command::new("sleep").arg("60").spawn().unwrap();
        let own_pid = own.id();
        provider.runtime.set_child_for_test(own);
        let mut coord = read_coord_file(root.path()).unwrap();
        coord.kubo_pid = own_pid;
        write_coord_file(root.path(), &coord);
        let engine = std::thread::spawn(move || {
            let asked = listener.accept().unwrap();
            end_without_a_wait(own_pid);
            drop(asked);
        });
        let status = provider.handle(Request::Status);
        engine.join().unwrap();
        assert_cold(&status, None, "ended during the request");
        assert!(was_waited_for(own_pid), "nobody waited for it");
    }

    #[test]
    #[cfg(unix)]
    fn status_keeps_the_stop_error_after_reaping_the_child() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        let pid = child.id();
        write_old_coord(root.path(), pid, unshared_port());
        provider
            .runtime
            .restore_unreaped_child(child, Some("stop timed out"), None);
        end_without_a_wait(pid);
        let status = provider.handle(Request::Status);
        assert_cold(&status, None, "late exit");
        assert!(was_waited_for(pid));
        assert!(read_coord_file(root.path()).is_none());
        assert_eq!(provider.runtime.last_error(), Some("stop timed out"));
        let Response::Ok { data: Some(status) } = status else {
            panic!("no status");
        };
        assert_eq!(status["last_error"], "stop timed out");
    }

    thread_local! {
        pub(super) static UNSELECTED_ROOT: std::cell::RefCell<Option<PathBuf>> =
            const { std::cell::RefCell::new(None) };
    }

    #[test]
    fn first_init_reads_only_the_selected_store() {
        for public in [false, true] {
            let default = tempfile::tempdir().unwrap();
            let selected = tempfile::tempdir().unwrap();
            let mut provider = IpfsProvider::new();
            provider.data_dir = default.path().into();
            let config = if public {
                public_config(selected.path(), unshared_port())
            } else {
                serde_json::json!({"base_path": selected.path()})
            };
            UNSELECTED_ROOT.set(Some(provider.data_dir.clone()));
            let result = provider.handle(Request::Init { config });
            UNSELECTED_ROOT.set(None);
            assert!(matches!(result, Response::Ok { .. }), "{result:?}");
            assert_eq!(provider.data_dir, selected.path());
            assert_eq!(provider.public.is_some(), public);
        }
    }

    /// The public store tells a second Init its state too.
    #[test]
    #[cfg(unix)]
    fn init_after_the_public_engine_has_ended_says_cold() {
        let root = tempfile::tempdir().unwrap();
        let config = public_config(root.path(), unshared_port());
        let mut provider = IpfsProvider::new();
        provider.init(config.clone());
        let own = Command::new("sleep").arg("60").spawn().unwrap();
        let own_pid = own.id();
        provider.runtime = KuboRuntime::ready(Some(own), 1, 0, None);
        end_without_a_wait(own_pid);
        let Response::Ok { data: Some(again) } = provider.handle(Request::Init { config }) else {
            panic!("the same Init again was refused");
        };
        assert_eq!(again["state"], "cold", "{again}");
        assert!(was_waited_for(own_pid));
    }

    /// A Kubo stand-in: `init` writes a config with an identity and the other
    /// files of a set-up, `daemon` records its arguments, PID and API address,
    /// then sleeps; others succeed.
    #[cfg(unix)]
    fn kubo_fixture(root: &Path) -> PathBuf {
        kubo_fixture_with(root, "")
    }

    /// `kubo_fixture` whose daemon ignores SIGTERM: only SIGKILL stops it.
    #[cfg(unix)]
    fn kubo_fixture_ignoring_term(root: &Path) -> PathBuf {
        // Before the daemon says that it has started: a stop can follow at once.
        kubo_fixture_script(root, "trap '' TERM; ", "")
    }

    #[cfg(unix)]
    fn kubo_fixture_with(root: &Path, daemon_prefix: &str) -> PathBuf {
        kubo_fixture_script(root, "", daemon_prefix)
    }

    /// Written by a child. A file this process holds open for writing is also
    /// open in every program another test starts at that moment, and until that
    /// program runs its own code Linux refuses to start this one (Text file busy).
    #[cfg(unix)]
    fn kubo_fixture_script(root: &Path, daemon_first: &str, daemon_prefix: &str) -> PathBuf {
        // At `<data>/bin/kubo`, where Init finds the managed Kubo.
        fs::create_dir_all(root.join("bin")).unwrap();
        let kubo = root.join("bin/kubo");
        let mut writer = Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\" && chmod 700 \"$1\"", "sh"])
            .arg(&kubo)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = writer.stdin.take().unwrap();
        input
            .write_all(format!("#!/bin/sh\ncase \"$1\" in\n\
             init) mkdir -p \"$IPFS_PATH\" && printf '%s' '{{\"Identity\":{{\"PeerID\":\"fixture-peer\"}},\"Bootstrap\":[\"auto\"],\"DNS\":{{\"Resolvers\":{{\".\":\"auto\",\"eth.\":\"https://dns.example/dns-query\"}}}}}}' > \"$IPFS_PATH/config\" && printf '{{}}' > \"$IPFS_PATH/datastore_spec\" && mkdir -p \"$IPFS_PATH/blocks\" && printf 'fixture shards' > \"$IPFS_PATH/blocks/SHARDING\" && printf 18 > \"$IPFS_PATH/version\";;\n\
             daemon) {daemon_first}printf '%s' \"$*\" > \"$IPFS_PATH.args\"; printf '%s' \"$$\" > \"$IPFS_PATH.pid\"; api=; prev=; for arg in \"$@\"; do [ \"$prev\" = --api ] && api=$arg; prev=$arg; done; printf '%s' \"$api\" > \"$IPFS_PATH.started\"; {daemon_prefix}exec sleep 60;;\n\
             *) exit 0;;\nesac\n").as_bytes())
            .unwrap();
        drop(input);
        assert!(writer.wait().unwrap().success());
        kubo
    }

    fn fixture_listener(repo_dir: &Path) -> std::net::TcpListener {
        let started_path = repo_dir.with_extension("started");
        let deadline = Instant::now() + Duration::from_secs(12);
        let port = loop {
            if let Some(port) = fs::read_to_string(&started_path)
                .ok()
                .and_then(|address| address.rsplit('/').next()?.parse::<u16>().ok())
            {
                break port;
            }
            assert!(Instant::now() < deadline, "offline daemon was not started");
            std::thread::sleep(Duration::from_millis(10));
        };
        let listener = listen_on_let_go(port);
        listener.set_nonblocking(true).unwrap();
        listener
    }

    /// Answers the health call of the daemon `kubo_fixture` starts for
    /// `repo_dir`; returns its API port.
    fn answer_fixture_health(repo_dir: PathBuf) -> std::thread::JoinHandle<u16> {
        std::thread::spawn(move || {
            let listener = fixture_listener(&repo_dir);
            let port = listener.local_addr().unwrap().port();
            let mut health = accept_in_time(|| listener.accept());
            assert!(read_bounded_fixture_headers(&mut health).starts_with("POST /api/v0/id"));
            health
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .unwrap();
            port
        })
    }

    fn cold_fixture_provider(root: &Path) -> IpfsProvider {
        let mut provider = bounded_cat_fixture_provider(root, 0);
        remove_coord_file(root);
        provider.runtime = KuboRuntime::cold();
        provider.repo_dir = root.join("ipfs-repo");
        provider
    }

    /// Stops the daemon a fixture provider started.
    fn stop_fixture_daemon(provider: &mut IpfsProvider) {
        if let Some(mut child) = provider.runtime.take_child() {
            let _ = child.kill();
            child.wait().unwrap();
        }
    }

    /// An online daemon an earlier release started: the Kubo stand-in runs
    /// `daemon --api` on its own repo, its API answers `/id` with `peer`, and
    /// the coord file has no `offline`. The API thread owns the stand-in and
    /// reaps it once stopped, so its PID is then gone. With
    /// `honours_shutdown`, `/api/v0/shutdown` closes the API and the process
    /// goes on until it is signalled, as Kubo's does with `--enable-gc`;
    /// without, the call is answered and ignored.
    fn online_daemon_coord(
        root: &Path,
        kubo: &Path,
        peer: &'static str,
        honours_shutdown: bool,
    ) -> OnlineDaemon {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let api_port = listener.local_addr().unwrap().port();
        let mut daemon = Command::new(kubo)
            .args(["daemon", "--api", &format!("/ip4/127.0.0.1/tcp/{api_port}")])
            .env("IPFS_PATH", root.join("old-daemon"))
            .spawn()
            .unwrap();
        let pid = daemon.id();
        write_old_coord(root, pid, api_port);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let api = std::thread::spawn(move || {
            while !stopping.load(std::sync::atomic::Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        // The migration's stop probe connects and closes
                        // without a request; it gets no answer.
                        let Some(headers) = read_fixture_request(&mut socket) else {
                            continue;
                        };
                        let shutdown = headers.starts_with("POST /api/v0/shutdown");
                        let body = if shutdown {
                            String::new()
                        } else {
                            format!("{{\"ID\":\"{peer}\"}}")
                        };
                        let _ = socket.write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        );
                        if shutdown && honours_shutdown {
                            break;
                        }
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            drop(listener);
            while daemon.try_wait().unwrap().is_none() {
                if stopping.load(std::sync::atomic::Ordering::SeqCst) {
                    let _ = daemon.kill();
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        OnlineDaemon { pid, stop, api }
    }

    /// A request's headers, or `None` for a connection closed before them.
    fn read_fixture_request(socket: &mut std::net::TcpStream) -> Option<String> {
        socket.set_nonblocking(false).ok()?;
        socket.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\r\n\r\n") && bytes.len() < 4096 {
            let mut byte = [0];
            socket.read_exact(&mut byte).ok()?;
            bytes.push(byte[0]);
        }
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    struct OnlineDaemon {
        pid: u32,
        stop: Arc<std::sync::atomic::AtomicBool>,
        api: std::thread::JoinHandle<()>,
    }

    impl OnlineDaemon {
        fn running(&self) -> bool {
            is_pid_alive(self.pid)
        }

        /// Stops the stand-in if it still runs and closes its API.
        fn finish(self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            self.api.join().unwrap();
        }
    }

    fn write_old_coord(root: &Path, pid: u32, api_port: u16) {
        fs::write(
            coord_file_path(root),
            serde_json::to_vec(&serde_json::json!({
                "kubo_pid": pid, "api_port": api_port, "gateway_port": api_port,
                "started_at": 1, "last_used": now_unix_secs(),
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn mark_coord_current(root: &Path) {
        let mut coord = read_coord_file(root).unwrap();
        (coord.offline, coord.synced) = (true, true);
        write_coord_file(root, &coord);
    }

    #[test]
    fn kubo_daemon_runs_offline() {
        assert_eq!(
            kubo_daemon_args(5001),
            [
                "daemon",
                "--offline",
                "--api",
                "/ip4/127.0.0.1/tcp/5001",
                "--enable-gc"
            ]
        );
    }

    #[test]
    fn local_store_config_neither_announces_nor_routes() {
        // As `kubo init` 0.40.1 writes it, with its AutoConf placeholders.
        let mut config = serde_json::json!({
            "Identity": {"PeerID": "12D3KooWfixture", "PrivKey": "secret"},
            "Addresses": {"API": "/ip4/127.0.0.1/tcp/5001", "Gateway": "/ip4/127.0.0.1/tcp/8080",
                "Swarm": ["/ip4/0.0.0.0/tcp/4001", "/ip6/::/udp/4001/quic-v1"]},
            "Bootstrap": ["auto"],
            "DNS": {"Resolvers": {".": "auto", "eth.": "https://dns.example/dns-query"}},
            "Ipns": {"DelegatedPublishers": ["auto"], "ResolveCacheSize": 128},
            "Routing": {"DelegatedRouters": ["auto"]},
            "Provide": {"DHT": {}},
            "Discovery": {"MDNS": {"Enabled": true}},
            "AutoConf": {},
            "Plugins": {"Plugins": null},
            "Datastore": {"StorageMax": "10GB"},
        });
        apply_local_store_config(&mut config, 4242).unwrap();
        let expected = serde_json::json!({
            "Identity": {"PeerID": "12D3KooWfixture", "PrivKey": "secret"},
            "Addresses": {"API": "/ip4/127.0.0.1/tcp/5001", "Gateway": "/ip4/127.0.0.1/tcp/4242",
                "Swarm": []},
            "Bootstrap": [],
            "DNS": {"Resolvers": {"eth.": "https://dns.example/dns-query"}},
            "Ipns": {"DelegatedPublishers": [], "ResolveCacheSize": 128},
            "Routing": {"DelegatedRouters": [], "Type": "none"},
            "Provide": {"DHT": {}, "Enabled": false},
            "Discovery": {"MDNS": {"Enabled": false}},
            "AutoConf": {"Enabled": false},
            "Plugins": {"Plugins": {"telemetry": {"Config": {"Mode": "off"}}}},
            "Datastore": {"StorageMax": "10GB"},
        });
        assert_eq!(config, expected);
        // A repeated start changes only the gateway port.
        apply_local_store_config(&mut config, 4243).unwrap();
        assert_eq!(config["Addresses"]["Gateway"], "/ip4/127.0.0.1/tcp/4243");
        assert!(apply_local_store_config(&mut serde_json::json!({"Routing": 1}), 1).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn started_daemon_is_offline_on_a_local_store_config() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        provider.kubo_binary = Some(kubo_fixture(root.path()));
        let health = answer_fixture_health(provider.repo_dir.clone());
        let result = provider.ensure_kubo();
        let args = fs::read_to_string(provider.repo_dir.with_extension("args"));
        stop_fixture_daemon(&mut provider);
        result.unwrap();
        let port = health.join().unwrap();
        assert_eq!(
            args.unwrap(),
            format!("daemon --offline --api /ip4/127.0.0.1/tcp/{port} --enable-gc")
        );
        let coord = read_coord_file(root.path()).unwrap();
        assert!(coord.offline);
        assert_eq!(coord.api_port, port);
        let config_path = provider.repo_dir.join("config");
        let config: serde_json::Value =
            serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
        assert_eq!(config["Identity"]["PeerID"], "fixture-peer");
        assert_eq!(config["Routing"]["Type"], "none");
        assert_eq!(config["Provide"]["Enabled"], false);
        assert_eq!(config["Bootstrap"], serde_json::json!([]));
        assert_eq!(
            config["Addresses"]["Gateway"],
            format!("/ip4/127.0.0.1/tcp/{}", coord.gateway_port)
        );
        assert_eq!(
            fs::metadata(&config_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    /// The daemon of `kubo_fixture`, refusing an unfinished repo as Kubo does.
    #[cfg(unix)]
    const NEEDS_A_WHOLE_REPO: &str = "for file in config datastore_spec version blocks/SHARDING; do [ -s \"$IPFS_PATH/$file\" ] || exit 1; done; ";

    /// The first set-up stopped and left its files without their contents. The
    /// next share starts the store on the same repo.
    #[test]
    #[cfg(unix)]
    fn a_repo_that_an_unfinished_set_up_left_gets_the_files_it_lacks() {
        let cases: [(&str, &[u8]); 5] = [
            ("version", b""),
            ("datastore_spec", b""),
            ("blocks/SHARDING", b""),
            ("version", b"\0\0\0"),
            ("config", b""),
        ];
        for (name, left) in cases {
            let root = tempfile::tempdir().unwrap();
            let mut provider = cold_fixture_provider(root.path());
            provider.kubo_binary = Some(kubo_fixture_with(root.path(), NEEDS_A_WHOLE_REPO));
            let repo = provider.repo_dir.clone();
            fs::create_dir_all(repo.join("blocks")).unwrap();
            let files: [(&str, &[u8]); 6] = [
                ("config", br#"{"Identity":{"PeerID":"mine"}}"#),
                ("datastore_spec", br#"{"type":"mine"}"#),
                ("version", b"17"),
                ("blocks/SHARDING", b"my shards"),
                ("blocks/held.data", b"held block"),
                (name, left),
            ];
            for (file, bytes) in files {
                fs::write(repo.join(file), bytes).unwrap();
            }
            let health = answer_fixture_health(repo.clone());
            let result = provider.ensure_kubo();
            stop_fixture_daemon(&mut provider);
            result.unwrap_or_else(|e| panic!("{name}: {e}"));
            health.join().unwrap();
            // Only the empty file is new. The rest is the person's repo.
            let read = |file: &str| fs::read_to_string(repo.join(file)).unwrap();
            for (file, kept, new) in [
                ("datastore_spec", r#"{"type":"mine"}"#, "{}"),
                ("version", "17", "18"),
                ("blocks/SHARDING", "my shards", "fixture shards"),
                ("blocks/held.data", "held block", ""),
            ] {
                assert_eq!(read(file), if file == name { new } else { kept }, "{name}");
            }
            let peer = if name == "config" {
                "fixture-peer"
            } else {
                "mine"
            };
            assert!(read("config").contains(peer), "{name}: {}", read("config"));
            assert!(!repo.with_extension("setup").exists(), "{name}");
            assert!(!repo.join("setup").exists(), "{name}");
        }
    }

    /// Kubo's set-up stops halfway. The repo has no name until it is whole, so
    /// the next start sets it up again.
    #[test]
    #[cfg(unix)]
    fn a_set_up_that_stops_leaves_no_repo_and_the_next_one_is_whole() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        let stopping = root.path().join("stopping-kubo");
        fs::write(
            &stopping,
            "#!/bin/sh\nmkdir -p \"$IPFS_PATH\"; : > \"$IPFS_PATH/config\"; : > \"$IPFS_PATH/version\"; kill -9 $$\n",
        )
        .unwrap();
        fs::set_permissions(&stopping, fs::Permissions::from_mode(0o700)).unwrap();
        provider.kubo_binary = Some(stopping);
        assert!(provider.ensure_kubo().is_err());
        assert!(!provider.repo_dir.exists(), "half a repo got its name");

        provider.kubo_binary = Some(kubo_fixture_with(root.path(), NEEDS_A_WHOLE_REPO));
        let health = answer_fixture_health(provider.repo_dir.clone());
        let result = provider.ensure_kubo();
        stop_fixture_daemon(&mut provider);
        result.unwrap();
        health.join().unwrap();
        assert!(missing_setup_files(&provider.repo_dir).is_empty());
        assert!(!provider.repo_dir.with_extension("setup").exists());
    }

    /// The confinement plan makes the repo's folder and allows no other name
    /// beside it. A set-up there stays inside, also after one that stopped.
    #[test]
    #[cfg(unix)]
    fn a_set_up_in_a_folder_that_is_there_writes_nothing_beside_it() {
        let root = tempfile::tempdir().unwrap();
        let kubo = kubo_fixture(root.path());
        let home = root.path().join("home");
        let repo = home.join("ipfs-repo");
        fs::create_dir_all(repo.join("setup")).unwrap();
        fs::write(repo.join("setup/version"), b"").unwrap();
        let restore = seal_home(&home);
        let made = set_up_repo(&kubo, &repo);
        drop(restore);
        made.unwrap();
        assert!(missing_setup_files(&repo).is_empty());
        assert!(!repo.join("setup").exists());
        assert_eq!(legacy_home_names(&home), ["ipfs-repo"]);
    }

    /// The shipped Kubo on a repo whose set-up files lost their contents: it
    /// starts again and still has what it held, with synced block files.
    #[cfg(feature = "kubo-integration")]
    #[test]
    fn real_kubo_opens_a_repo_whose_set_up_files_were_empty() {
        let binary = PathBuf::from(std::env::var("ELASTOS_TEST_KUBO").expect("ELASTOS_TEST_KUBO"));
        let folder = tempfile::tempdir().unwrap();
        // Without links, as Home names its folder; on macOS the temporary folder has one.
        let root = folder.path().canonicalize().unwrap();
        let mut provider = cold_fixture_provider(&root);
        provider.kubo_binary = Some(binary);
        // As the confinement plan makes it before the first start.
        fs::create_dir(&provider.repo_dir).unwrap();
        let checks = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            provider.ensure_kubo().unwrap();
            let added = provider.kubo_add_bytes(b"held", "held.txt", true, false, None, None);
            let cid = added.unwrap()["cid"].as_str().unwrap().to_owned();
            for name in KUBO_SETUP_FILES {
                stop_fixture_daemon(&mut provider);
                remove_coord_file(&root);
                provider.runtime = KuboRuntime::cold();
                fs::write(provider.repo_dir.join(name), b"").unwrap();
                provider
                    .ensure_kubo()
                    .unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(provider.local_whole_bytes(&cid, 4).unwrap(), b"held");
                let config: serde_json::Value =
                    serde_json::from_slice(&fs::read(provider.repo_dir.join("config")).unwrap())
                        .unwrap();
                let blocks = &config["Datastore"]["Spec"]["mounts"][0];
                assert_eq!(blocks["type"], "flatfs", "{config}");
                assert_eq!(blocks["sync"], true, "{name}");
                directory_hash::check_capacity(&provider, 1).unwrap();
            }
        }));
        stop_fixture_daemon(&mut provider);
        checks.unwrap();
    }

    /// What `kubo init` 0.40.1 writes, also with its older profile that wraps
    /// each part: block files go to the disk before Kubo answers, and nothing
    /// else about the store changes.
    #[test]
    fn local_store_config_brings_block_files_to_the_disk() {
        let blocks = serde_json::json!({"type": "flatfs", "path": "blocks", "sync": false,
            "shardFunc": "/repo/flatfs/shard/v1/next-to-last/2"});
        let mut synced = blocks.clone();
        synced["sync"] = serde_json::json!(true);
        let spec = |blocks: serde_json::Value| {
            serde_json::json!({"type": "mount", "mounts": [
                blocks,
                {"mountpoint": "/", "type": "levelds", "path": "datastore", "compression": "none"},
            ]})
        };
        let wrap = |blocks| serde_json::json!({"mountpoint": "/blocks", "type": "measure", "child": blocks});
        for (before, after) in [
            (spec(blocks.clone()), spec(synced.clone())),
            (spec(wrap(blocks)), spec(wrap(synced))),
        ] {
            let mut config =
                serde_json::json!({"Datastore": {"StorageMax": "10GB", "Spec": before}});
            apply_local_store_config(&mut config, 4242).unwrap();
            assert_eq!(
                config["Datastore"],
                serde_json::json!({"StorageMax": "10GB", "Spec": after})
            );
        }
    }

    /// Kubo writes to its stderr for as long as it runs. A full pipe would stop
    /// it, and every later call with it.
    #[test]
    #[cfg(unix)]
    fn a_ready_daemon_can_go_on_writing_its_messages() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        provider.kubo_binary = Some(kubo_fixture_with(
            root.path(),
            "head -c 1000000 /dev/zero | tr '\\0' 'x' >&2; : > \"$IPFS_PATH.said\"; ",
        ));
        let health = answer_fixture_health(provider.repo_dir.clone());
        let result = provider.ensure_kubo();
        let said = provider.repo_dir.with_extension("said");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !said.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        stop_fixture_daemon(&mut provider);
        result.unwrap();
        health.join().unwrap();
        assert!(said.exists(), "the daemon stopped at a full pipe");
    }

    /// An update leaves the daemon of an earlier release running: an online
    /// one, or an offline one that answers an add before its block files are on
    /// the disk. Every path that borrows a running daemon must stop it and start
    /// the same repo offline, with synced block files, instead.
    #[test]
    #[cfg(unix)]
    fn an_earlier_daemon_is_stopped_and_the_repo_restarted_offline_and_synced() {
        for (path, offline) in ["init", "ready reuse", "lock acquisition"]
            .into_iter()
            .flat_map(|path| [(path, false), (path, true)])
        {
            let root = tempfile::tempdir().unwrap();
            let mut provider = cold_fixture_provider(root.path());
            provider.kubo_binary = Some(kubo_fixture(root.path()));
            fs::create_dir_all(provider.repo_dir.join("blocks")).unwrap();
            fs::write(provider.repo_dir.join("blocks/held.data"), b"held block").unwrap();
            fs::write(
                provider.repo_dir.join("config"),
                br#"{"Identity":{"PeerID":"kept"},"Datastore":{"Spec":{"type":"flatfs","sync":false}}}"#,
            )
            .unwrap();
            let kubo = provider.kubo_binary.clone().unwrap();
            let online = online_daemon_coord(root.path(), &kubo, "kept", true);
            let mut coord = read_coord_file(root.path()).unwrap();
            coord.offline = offline;
            write_coord_file(root.path(), &coord);
            match path {
                "init" => {
                    provider.initialized = false;
                    let config = serde_json::json!({"base_path": root.path()});
                    assert!(matches!(provider.init(config), Response::Ok { .. }));
                    // Init stops it at once; the next operation starts offline.
                    assert_eq!(provider.runtime.wire_state(), KuboState::Cold, "{path}");
                    assert!(read_coord_file(root.path()).is_none(), "{path}");
                    assert!(!online.running(), "{path}: still running");
                    // Init may find this machine's own Kubo; keep the stand-in.
                    provider.kubo_binary = Some(kubo_fixture(root.path()));
                    // The start asks for the lock once. A program that another
                    // test started during Init can still hold a copy of it.
                    wait_for_startup_unlock(&root.path().join("ipfs-startup.lock")).unwrap();
                }
                "ready reuse" => {
                    provider.runtime.set_ports_for_test(1, 0);
                }
                _ => {}
            }
            let health = answer_fixture_health(provider.repo_dir.clone());
            let result = provider.ensure_kubo();
            stop_fixture_daemon(&mut provider);
            let online_exited = !online.running();
            let online_pid = online.pid;
            online.finish();
            result.unwrap_or_else(|e| panic!("{path}: {e}"));
            let port = health.join().unwrap();
            assert!(
                online_exited,
                "{path}: online daemon {online_pid} kept running"
            );
            let coord = read_coord_file(root.path()).unwrap();
            assert!(
                coord.is_current() && coord.api_port == port,
                "{path}: {coord:?}"
            );
            assert_eq!(provider.runtime.api_port(), port, "{path}");
            assert!(fs::read_to_string(provider.repo_dir.with_extension("args"))
                .unwrap()
                .contains("--offline"));
            // The repo survives: blocks untouched, identity kept.
            assert_eq!(
                fs::read(provider.repo_dir.join("blocks/held.data")).unwrap(),
                b"held block"
            );
            let config: serde_json::Value =
                serde_json::from_slice(&fs::read(provider.repo_dir.join("config")).unwrap())
                    .unwrap();
            assert_eq!(config["Identity"]["PeerID"], "kept", "{path}");
            assert_eq!(config["Datastore"]["Spec"]["sync"], true, "{path}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn init_leaves_a_dead_record_to_the_startup_lock_holder() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        provider.initialized = false;
        write_old_coord(root.path(), NO_PID, 1);
        let mut seen = read_coord_file(root.path()).unwrap();
        seen.last_used = 1;
        assert!(write_coord_file(root.path(), &seen));
        let lock_path = root.path().join("ipfs-startup.lock");
        fs::write(&lock_path, b"kept").unwrap();
        let held = open_startup_lock(root.path()).unwrap();
        assert!(try_flock_exclusive(&held));
        let config = serde_json::json!({"base_path": root.path()});
        assert!(matches!(provider.init(config), Response::Ok { .. }));
        update_coord_last_used(root.path());
        kubo_runtime::remove_owned_coord(&coord_file_path(root.path()), false, NO_PID);
        assert_eq!(read_coord_file(root.path()).as_ref(), Some(&seen));
        let handover = root.path().join("ipfs-coord/handover.json");
        sharing::ended(root.path(), NO_PID);
        assert_eq!(
            read_coord_at(&coord_file_path(root.path())).as_ref(),
            Some(&seen)
        );
        assert!(!handover.exists());
        assert_eq!(fs::read(lock_path).unwrap(), b"kept");
        drop(held);
        settle_coord_with_lock(&seen, root.path(), &provider.repo_dir).unwrap();
        assert!(read_coord_file(root.path()).is_none());

        seen.kubo_pid = std::process::id();
        (seen.offline, seen.synced) = (true, true);
        assert!(write_coord_file(root.path(), &seen));
        sharing::ended(root.path(), seen.kubo_pid);
        assert_eq!(read_coord_at(&coord_file_path(root.path())), Some(seen));
        assert!(!handover.exists());
    }

    #[test]
    #[cfg(unix)]
    fn stale_observation_cannot_remove_a_replacement_or_a_different_legacy_record() {
        let root = tempfile::tempdir().unwrap();
        let provider = cold_fixture_provider(root.path());
        write_old_coord(root.path(), NO_PID, 1);
        mark_coord_current(root.path());
        let seen = read_coord_file(root.path()).unwrap();
        let settle = || settle_coord_with_lock(&seen, root.path(), &provider.repo_dir).unwrap();
        let mut next = seen.clone();
        next.started_at += 1;
        assert!(write_coord_file(root.path(), &next));
        settle();
        assert_eq!(read_coord_file(root.path()), Some(next.clone()));
        next.kubo_pid = std::process::id();
        let old = legacy_coord_file_path(root.path());
        fs::write(&old, serde_json::to_vec(&next).unwrap()).unwrap();
        assert!(write_coord_file(root.path(), &seen));
        settle();
        assert!(!coord_file_path(root.path()).exists());
        assert_eq!(read_coord_file(root.path()), Some(next));
    }

    /// The process that holds the startup lock leaves without a daemon, as Init
    /// does once it has looked after the record. The waiting one starts it.
    #[test]
    #[cfg(unix)]
    fn a_lock_waiter_starts_the_store_when_the_lock_comes_free() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        provider.kubo_binary = Some(kubo_fixture(root.path()));
        let held = open_startup_lock(root.path()).unwrap();
        assert!(try_flock_exclusive(&held));
        let holder = std::thread::spawn(move || {
            std::thread::sleep(LOCKFILE_POLL_INTERVAL * 3);
            drop(held);
        });
        let health = answer_fixture_health(provider.repo_dir.clone());
        let result = provider.ensure_kubo();
        stop_fixture_daemon(&mut provider);
        holder.join().unwrap();
        result.unwrap();
        assert_eq!(health.join().unwrap(), provider.runtime.api_port());
    }

    /// While another process holds the startup lock, a waiting provider never
    /// borrows the online daemon; it takes the offline one that process starts.
    #[test]
    #[cfg(unix)]
    fn lock_waiter_borrows_only_an_offline_daemon() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        fs::create_dir_all(&provider.repo_dir).unwrap();
        fs::write(provider.repo_dir.join("config"), FIXTURE_IDENTITY).unwrap();
        let kubo = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        kubo.set_nonblocking(true).unwrap();
        let port = kubo.local_addr().unwrap().port();
        provider.kubo_binary = Some(root.path().join("must-not-execute"));
        let held = open_startup_lock(root.path()).unwrap();
        assert!(try_flock_exclusive(&held));
        let mut online = Command::new("sleep").arg("60").spawn().unwrap();
        write_old_coord(root.path(), online.id(), 1);
        let data_dir = root.path().to_path_buf();
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let served = Arc::clone(&done);
        let starter = std::thread::spawn(move || {
            std::thread::sleep(LOCKFILE_POLL_INTERVAL * 3);
            write_coord_file(
                &data_dir,
                &CoordFile {
                    kubo_pid: std::process::id(),
                    kubo_birth: None,
                    api_port: port,
                    gateway_port: 3,
                    started_at: 1,
                    last_used: 1,
                    offline: true,
                    synced: true,
                },
            );
            drop(held);
            // Its identity is all that the waiter asks for.
            let deadline = Instant::now() + LOCKFILE_POLL_TIMEOUT;
            while !served.load(std::sync::atomic::Ordering::SeqCst) && Instant::now() < deadline {
                let request = accept_kubo_request(&kubo);
                assert!(request.is_err(), "the waiter sent another request");
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let result = provider.ensure_kubo();
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        starter.join().unwrap();
        let _ = online.kill();
        online.wait().unwrap();
        result.unwrap();
        assert_eq!(
            (provider.runtime.api_port(), provider.runtime.gateway_port()),
            (port, 3)
        );
    }

    /// A coord whose PID now names some other process is dropped without
    /// signalling it, when the API answers with another identity ("other
    /// repo") or when nothing answers and no daemon holds this repo's lock
    /// (no lock file, or one left unlocked by a stopped daemon). An offline
    /// one is not taken for this repo's Kubo, by Init or by the next operation.
    #[test]
    #[cfg(unix)]
    fn unrelated_process_in_an_old_coord_is_never_signalled() {
        let cases = ["not kubo", "stale lock file", "other repo"];
        for (case, offline) in cases
            .into_iter()
            .flat_map(|case| [(case, false), (case, true)])
        {
            let root = tempfile::tempdir().unwrap();
            let mut provider = cold_fixture_provider(root.path());
            let kubo = kubo_fixture(root.path());
            provider.kubo_binary = Some(kubo.clone());
            fs::create_dir_all(&provider.repo_dir).unwrap();
            fs::write(
                provider.repo_dir.join("config"),
                br#"{"Identity":{"PeerID":"mine"}}"#,
            )
            .unwrap();
            if case == "stale lock file" {
                fs::write(provider.repo_dir.join("repo.lock"), b"").unwrap();
            }
            let (sleeper, online) = if case == "other repo" {
                let online = online_daemon_coord(root.path(), &kubo, "someone-else", true);
                (None, Some(online))
            } else {
                let sleeper = Command::new("sleep").arg("60").spawn().unwrap();
                write_old_coord(root.path(), sleeper.id(), bind_free_port().unwrap());
                (Some(sleeper), None)
            };
            let other_pid = read_coord_file(root.path()).unwrap().kubo_pid;
            if offline {
                mark_coord_current(root.path());
                provider.initialized = false;
                let init = provider.init(serde_json::json!({"base_path": root.path()}));
                assert!(matches!(init, Response::Ok { .. }), "{case}");
                assert_eq!(
                    provider.runtime.wire_state(),
                    KuboState::Cold,
                    "{case}: taken by Init"
                );
                // Init may find this machine's own Kubo; keep the stand-in.
                provider.kubo_binary = Some(kubo);
                // As when the process got the number while Home ran.
                provider.runtime = KuboRuntime::ready(None, 1, 0, None);
            }
            let health = answer_fixture_health(provider.repo_dir.clone());
            let result = provider.ensure_kubo();
            stop_fixture_daemon(&mut provider);
            let other_running = is_pid_alive(other_pid);
            if let Some(mut sleeper) = sleeper {
                let _ = sleeper.kill();
                sleeper.wait().unwrap();
            }
            if let Some(online) = online {
                online.finish();
            }
            result.unwrap_or_else(|e| panic!("{case}: {e}"));
            health.join().unwrap();
            assert_ne!(read_coord_file(root.path()).unwrap().kubo_pid, other_pid);
            assert!(other_running, "{case}: an unrelated process was signalled");
            assert!(read_coord_file(root.path()).unwrap().offline, "{case}");
        }
    }

    /// After a restart the PID in the record belongs to another program, and
    /// nothing or another repo's Kubo answers at its port. The store starts and
    /// the other program goes on; after Init alone the record is gone too, so
    /// an idle Home never reaches that program either.
    #[test]
    #[cfg(unix)]
    fn a_record_that_names_another_program_is_dropped_and_the_store_starts() {
        for case in ["nothing answers", "stale lock file", "other repo"] {
            for init in [true, false] {
                let root = tempfile::tempdir().unwrap();
                let mut provider = cold_fixture_provider(root.path());
                let kubo = kubo_fixture(root.path());
                fs::create_dir_all(&provider.repo_dir).unwrap();
                fs::write(
                    provider.repo_dir.join("config"),
                    br#"{"Identity":{"PeerID":"mine"}}"#,
                )
                .unwrap();
                if case == "stale lock file" {
                    fs::write(provider.repo_dir.join("repo.lock"), b"").unwrap();
                }
                let (sleeper, other) = if case == "other repo" {
                    let other = online_daemon_coord(root.path(), &kubo, "someone-else", true);
                    (None, Some(other))
                } else {
                    let sleeper = Command::new("sleep").arg("60").spawn().unwrap();
                    write_old_coord(root.path(), sleeper.id(), bind_free_port().unwrap());
                    (Some(sleeper), None)
                };
                let mut coord = read_coord_file(root.path()).unwrap();
                (coord.offline, coord.synced) = (true, true);
                write_coord_file(root.path(), &coord);
                let after_init = init.then(|| {
                    provider.initialized = false;
                    let config = serde_json::json!({"base_path": root.path()});
                    assert!(matches!(provider.init(config), Response::Ok { .. }));
                    (
                        provider.runtime.wire_state(),
                        read_coord_file(root.path()).is_none(),
                    )
                });
                // Init may find this machine's own Kubo; keep the stand-in.
                provider.kubo_binary = Some(kubo);
                let health = answer_fixture_health(provider.repo_dir.clone());
                let result = provider.ensure_kubo();
                stop_fixture_daemon(&mut provider);
                let other_running = is_pid_alive(coord.kubo_pid);
                if let Some(mut sleeper) = sleeper {
                    let _ = sleeper.kill();
                    sleeper.wait().unwrap();
                }
                if let Some(other) = other {
                    other.finish();
                }
                result.unwrap_or_else(|e| panic!("{case}, init {init}: {e}"));
                if after_init.is_some() {
                    assert_eq!(after_init, Some((KuboState::Cold, true)), "{case}");
                }
                let port = health.join().unwrap();
                assert!(other_running, "{case}: another program was signalled");
                let now = read_coord_file(root.path()).unwrap();
                assert!(now.offline && now.api_port == port, "{case}: {now:?}");
                assert_eq!(provider.runtime.api_port(), port, "{case}");
            }
        }
    }

    #[cfg(unix)]
    fn wait_for_startup_unlock(path: &Path) -> io::Result<fs::File> {
        use std::os::unix::fs::MetadataExt;

        // A child forked during Init can briefly retain its startup lock.
        // Probe the same file throughout so a replacement cannot hide a leak.
        let probe = fs::OpenOptions::new().write(true).open(path)?;
        let deadline = Instant::now() + LOCKFILE_POLL_TIMEOUT;
        while Instant::now() < deadline {
            match probe.try_lock() {
                Ok(()) => {
                    // A fork without exec can keep a copy even after drop.
                    // Unlock the shared file description before returning.
                    probe.unlock()?;
                    if fs::metadata(path)?.ino() != probe.metadata()?.ino() {
                        return Err(io::Error::other("startup lock was replaced"));
                    }
                    if Instant::now() > deadline {
                        break;
                    }
                    return Ok(probe);
                }
                Err(fs::TryLockError::WouldBlock) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    std::thread::sleep(LOCKFILE_POLL_INTERVAL.min(remaining));
                }
                Err(fs::TryLockError::Error(error)) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("startup lock was not released within {LOCKFILE_POLL_TIMEOUT:?}"),
        ))
    }

    /// In its box on Linux this provider can signal no program, and an earlier
    /// Kubo's process goes on after it has closed its API and let the repo go.
    /// The first operation after an update starts the store all the same.
    #[test]
    #[cfg(unix)]
    fn an_earlier_daemon_out_of_a_signals_reach_does_not_stop_the_start() {
        // Another user's process stands in for one that no signal reaches.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        let kubo = kubo_fixture(root.path());
        provider.kubo_binary = Some(kubo.clone());
        fs::create_dir_all(&provider.repo_dir).unwrap();
        fs::write(provider.repo_dir.join("config"), FIXTURE_IDENTITY).unwrap();
        let earlier = online_daemon_coord(root.path(), &kubo, "fixture", true);
        let mut coord = read_coord_file(root.path()).unwrap();
        coord.kubo_pid = 1;
        write_coord_file(root.path(), &coord);
        assert!(is_pid_alive(1) && !ask_kubo_to_stop(1));
        let health = answer_fixture_health(provider.repo_dir.clone());
        let result = provider.ensure_kubo();
        stop_fixture_daemon(&mut provider);
        earlier.finish();
        result.unwrap();
        assert_eq!(health.join().unwrap(), provider.runtime.api_port());
        assert!(read_coord_file(root.path()).unwrap().is_current());
    }

    /// A command beside Home can have started the Kubo and never ask how it
    /// ended. Its number stays taken, and no store waits for it.
    #[test]
    #[cfg(unix)]
    fn an_ended_daemon_that_nobody_asked_about_does_not_stop_the_start() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        let kubo = kubo_fixture(root.path());
        provider.kubo_binary = Some(kubo.clone());
        fs::create_dir_all(&provider.repo_dir).unwrap();
        fs::write(provider.repo_dir.join("config"), FIXTURE_IDENTITY).unwrap();
        let earlier = online_daemon_coord(root.path(), &kubo, "fixture", true);
        let mut coord = read_coord_file(root.path()).unwrap();
        let mut unasked = ended_and_unasked();
        coord.kubo_pid = unasked.id();
        write_coord_file(root.path(), &coord);
        let health = answer_fixture_health(provider.repo_dir.clone());
        let result = provider.ensure_kubo();
        stop_fixture_daemon(&mut provider);
        earlier.finish();
        unasked.wait().unwrap();
        result.unwrap();
        let started = read_coord_file(root.path()).unwrap();
        assert_eq!(health.join().unwrap(), started.api_port);
        assert!(started.is_current());
    }

    /// A program that has ended, and its parent, this one, has not asked yet.
    #[cfg(unix)]
    fn ended_and_unasked() -> Child {
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        child.kill().unwrap();
        let ended = |pid| {
            matches!(
                elastos_common::process_identity::observe_exit(pid),
                Ok(Some(_))
            )
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ended(child.id()) {
            assert!(Instant::now() < deadline, "the program did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
        child
    }

    /// A daemon that answers `/id` with this repo's identity but ignores
    /// `/shutdown` is never signalled: it keeps running and keeps its coord,
    /// Init still finishes inside the bridge's 10 s limit, and the offline
    /// start is refused, so no second daemon opens the repo.
    #[test]
    #[cfg(unix)]
    fn online_daemon_ignoring_shutdown_keeps_its_coord_and_nothing_starts() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        let kubo = kubo_fixture(root.path());
        fs::create_dir_all(&provider.repo_dir).unwrap();
        fs::write(
            provider.repo_dir.join("config"),
            br#"{"Identity":{"PeerID":"mine"}}"#,
        )
        .unwrap();
        let online = online_daemon_coord(root.path(), &kubo, "mine", false);
        provider.initialized = false;
        let started = Instant::now();
        let init = provider.init(serde_json::json!({"base_path": root.path()}));
        let init_elapsed = started.elapsed();
        // Init may find this machine's own Kubo; keep the stand-in.
        provider.kubo_binary = Some(kubo);
        // Keep the probe open through the one-shot start, as a forked child could.
        let result = wait_for_startup_unlock(&root.path().join("ipfs-startup.lock"))
            .map(|_probe| provider.ensure_kubo());
        let online_pid = online.pid;
        let still_running = online.running();
        let coord = read_coord_file(root.path());
        online.finish();
        assert!(matches!(init, Response::Ok { .. }));
        assert!(init_elapsed < Duration::from_secs(8), "{init_elapsed:?}");
        let error = result.expect("startup lock probe failed").unwrap_err();
        assert!(error.contains("did not stop"), "{error}");
        assert!(still_running, "the online daemon was signalled");
        assert!(coord.is_some_and(|coord| !coord.offline && coord.kubo_pid == online_pid));
        assert!(
            !provider.repo_dir.with_extension("started").exists(),
            "a second daemon started"
        );
    }

    /// An identity check without a clear answer (nothing listening, a slow
    /// `/id`, an HTTP error, an unreadable body) while another process holds
    /// this repo's lock is not a different identity: the coord stays, the
    /// process is left running and no second daemon starts on the repo. So it
    /// is for an online and an offline daemon, in Init and in an operation.
    #[test]
    #[cfg(unix)]
    fn unclear_identity_answer_on_a_locked_repo_keeps_the_coord_and_starts_nothing() {
        let cases = ["refused", "slow", "http error", "invalid json"];
        for (case, offline) in cases
            .into_iter()
            .flat_map(|case| [(case, false), (case, true)])
        {
            let root = tempfile::tempdir().unwrap();
            let mut provider = cold_fixture_provider(root.path());
            provider.kubo_binary = Some(kubo_fixture(root.path()));
            fs::create_dir_all(&provider.repo_dir).unwrap();
            fs::write(
                provider.repo_dir.join("config"),
                br#"{"Identity":{"PeerID":"mine"}}"#,
            )
            .unwrap();
            let mut locker =
                hold_repo_lock_in_another_process(&provider.repo_dir.join("repo.lock"));
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (api_port, api) = if case == "refused" {
                (bind_free_port().unwrap(), None)
            } else {
                let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                listener.set_nonblocking(true).unwrap();
                let api_port = listener.local_addr().unwrap().port();
                let stopping = Arc::clone(&stop);
                let api = std::thread::spawn(move || {
                    let mut held = Vec::new();
                    while !stopping.load(std::sync::atomic::Ordering::SeqCst) {
                        let Ok((mut socket, _)) = listener.accept() else {
                            std::thread::sleep(Duration::from_millis(5));
                            continue;
                        };
                        let reply: &[u8] = match case {
                            "http error" => b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            "invalid json" => b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\nnot json",
                            _ => b"",
                        };
                        if read_fixture_request(&mut socket).is_some() {
                            let _ = socket.write_all(reply);
                        }
                        held.push(socket);
                    }
                });
                (api_port, Some(api))
            };
            let mut process = Command::new("sleep").arg("60").spawn().unwrap();
            write_old_coord(root.path(), process.id(), api_port);
            if offline {
                mark_coord_current(root.path());
            }
            drop(open_startup_lock(root.path()).unwrap());
            provider.initialized = false;
            let init = provider.init(serde_json::json!({"base_path": root.path()}));
            // Init may find this machine's own Kubo; keep the stand-in.
            provider.kubo_binary = Some(kubo_fixture(root.path()));
            if case != "slow" {
                provider.runtime = KuboRuntime::ready(None, api_port, 0, None);
            }
            // Keep the probe open through the one-shot start, as a forked child could.
            let probe = wait_for_startup_unlock(&root.path().join("ipfs-startup.lock"));
            let started = Instant::now();
            let result = provider.ensure_kubo();
            let elapsed = started.elapsed();
            let still_running = process.try_wait().unwrap().is_none();
            let coord = read_coord_file(root.path());
            let _ = process.kill();
            process.wait().unwrap();
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            if let Some(api) = api {
                api.join().unwrap();
            }
            locker.kill().unwrap();
            locker.wait().unwrap();
            assert!(matches!(init, Response::Ok { .. }), "{case}");
            probe.expect("startup lock probe failed");
            let error = result.unwrap_err();
            assert!(error.contains("repo is locked"), "{case}: {error}");
            assert!(still_running, "{case}: the process was signalled");
            assert!(
                coord.is_some_and(|coord| coord.offline == offline),
                "{case}"
            );
            assert!(
                !provider.repo_dir.with_extension("started").exists(),
                "{case}: a second daemon started"
            );
            assert!(elapsed < Duration::from_secs(3), "{case}: {elapsed:?}");
        }
    }

    /// This provider's own Kubo that gives no answer any more is replaced. Its
    /// hold on the repo does not keep the storage closed.
    #[test]
    #[cfg(unix)]
    fn own_daemon_without_an_answer_is_replaced() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        provider.kubo_binary = Some(kubo_fixture(root.path()));
        fs::create_dir_all(&provider.repo_dir).unwrap();
        fs::write(provider.repo_dir.join("config"), FIXTURE_IDENTITY).unwrap();
        let mut locker = hold_repo_lock_in_another_process(&provider.repo_dir.join("repo.lock"));
        let own = Command::new("sleep").arg("60").spawn().unwrap();
        let own_pid = own.id();
        write_old_coord(root.path(), own_pid, bind_free_port().unwrap());
        mark_coord_current(root.path());
        provider.runtime = KuboRuntime::ready(Some(own), 1, 0, None);
        let health = answer_fixture_health(provider.repo_dir.clone());
        let result = provider.ensure_kubo();
        stop_fixture_daemon(&mut provider);
        locker.kill().unwrap();
        locker.wait().unwrap();
        result.unwrap();
        health.join().unwrap();
        assert_ne!(read_coord_file(root.path()).unwrap().kubo_pid, own_pid);
    }

    /// A Kubo that takes more than half of a bounded read's time for each
    /// answer. The coord names the process that holds the repo, so it is this
    /// repo's Kubo: Init takes it, a bounded read and a save work with it, and
    /// no second one starts.
    #[test]
    #[cfg(unix)]
    fn slow_daemon_that_holds_the_repo_reads_and_saves() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        fs::create_dir_all(&provider.repo_dir).unwrap();
        fs::write(provider.repo_dir.join("config"), FIXTURE_IDENTITY).unwrap();
        let mut locker = hold_repo_lock_in_another_process(&provider.repo_dir.join("repo.lock"));
        let (port, stop, api) = slow_kubo(|_| Duration::from_millis(2600));
        write_old_coord(root.path(), locker.id(), port);
        mark_coord_current(root.path());

        provider.initialized = false;
        provider.init(serde_json::json!({"base_path": root.path()}));
        let after_init = provider.runtime.wire_state();
        // Init may find this machine's own Kubo; nothing may start here.
        provider.kubo_binary = Some(root.path().join("must-not-execute"));
        // Each step is tried, also when the one before it failed.
        provider.runtime = KuboRuntime::ready(None, port, 0, None);
        let request = || serde_json::from_value(bounded_cat_fixture_request()).unwrap();
        let started = Instant::now();
        let read = provider.handle(request());
        let elapsed = started.elapsed();
        // As after a check that had no answer in time.
        provider.runtime = KuboRuntime::cold();
        let saved = provider.add_bytes("ODlhYg==", "kept", true, false, None, None);

        // The number of a process that does not hold the repo proves nothing.
        write_old_coord(root.path(), std::process::id(), port);
        mark_coord_current(root.path());
        provider.runtime = KuboRuntime::ready(None, port, 0, None);
        let other_read = provider.handle(request());
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        locker.kill().unwrap();
        locker.wait().unwrap();
        let requests = api.join().unwrap();

        let ok = |response: &Response| matches!(response, Response::Ok { .. });
        assert_eq!(
            (after_init, ok(&read), ok(&saved), ok(&other_read)),
            (KuboState::Ready, true, true, false),
            "{read:?} {saved:?} {other_read:?}"
        );
        assert!(elapsed < BOUNDED_READ_TIMEOUT, "{elapsed:?}");
        let cats = requests.iter().filter(|line| line.contains("/cat?"));
        assert_eq!(cats.count(), 1, "{requests:?}");
        assert!(provider.runtime.child_pid().is_none());
    }

    #[test]
    #[cfg(unix)]
    fn idle_stop_leaves_a_reused_number_alone() {
        let root = tempfile::tempdir().unwrap();
        let mut other = Command::new("sleep").arg("60").spawn().unwrap();
        let provider = cold_fixture_provider(root.path());
        fs::create_dir_all(&provider.repo_dir).unwrap();
        write_old_coord(root.path(), other.id(), unshared_port());
        mark_coord_current(root.path());
        let mut coord = read_coord_file(root.path()).unwrap();
        for birth in [None, Some("a previous process".to_string())] {
            coord.kubo_birth = birth;
            write_coord_file(root.path(), &coord);
            stop_idle_kubo(&coord, root.path(), &mut IdleRecord::new(HostRole::User));
            std::thread::sleep(KUBO_STOP_POLL_INTERVAL);
            assert!(read_coord_file(root.path()).is_none());
        }
        let running = other.try_wait().unwrap().is_none();
        let _ = other.kill();
        other.wait().unwrap();
        assert!(running, "a stale record stopped another process");
    }

    #[test]
    #[cfg(unix)]
    fn idle_stop_respects_use_since_the_watcher_looked() {
        let root = tempfile::tempdir().unwrap();
        let provider = cold_fixture_provider(root.path());
        fs::create_dir_all(&provider.repo_dir).unwrap();
        let mut kubo = hold_repo_lock_in_another_process(&provider.repo_dir.join("repo.lock"));
        write_old_coord(root.path(), kubo.id(), unshared_port());
        let mut seen = read_coord_file(root.path()).unwrap();
        seen.last_used = 1;
        write_coord_file(root.path(), &seen);
        update_coord_last_used(root.path());
        stop_idle_kubo(&seen, root.path(), &mut IdleRecord::new(HostRole::User));
        let running = kubo.try_wait().unwrap().is_none();
        let _ = kubo.kill();
        kubo.wait().unwrap();
        assert!(running && read_coord_file(root.path()).is_some());
    }

    /// An idle Kubo that a signal does not stop is asked through its API,
    /// also when it answers slowly. While it holds the repo its coord stays, so
    /// a save still works with it. One that lets the repo go a little later
    /// loses its coord in the same stop.
    #[test]
    #[cfg(unix)]
    fn idle_daemon_keeps_its_coord_until_it_lets_the_repo_go() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        provider.kubo_binary = Some(root.path().join("must-not-execute"));
        fs::create_dir_all(&provider.repo_dir).unwrap();
        fs::write(provider.repo_dir.join("config"), FIXTURE_IDENTITY).unwrap();
        // SIGTERM does not end this holder, as where the confinement plan
        // refuses the signal.
        let mut locker = hold_repo_lock_deaf_to_sigterm(&provider.repo_dir.join("repo.lock"));
        let locker_pid = locker.id();
        let stops = Arc::new(AtomicBool::new(false));
        let stops_now = Arc::clone(&stops);
        let (asked, was_asked) = std::sync::mpsc::channel();
        let (port, stop, api) = slow_kubo(move |request| {
            if request.starts_with("POST /api/v0/shutdown") {
                let _ = asked.send(());
                if stops_now.load(Ordering::SeqCst) {
                    std::thread::sleep(KUBO_API_CHECK_TIMEOUT + Duration::from_millis(500));
                    signal_pid(locker_pid, libc::SIGKILL);
                }
            }
            KUBO_API_CHECK_TIMEOUT + Duration::from_millis(200)
        });
        write_old_coord(root.path(), locker_pid, port);
        mark_coord_current(root.path());
        let mut coord = read_coord_file(root.path()).unwrap();
        coord.last_used = 1;
        write_coord_file(root.path(), &coord);

        let activity = Arc::new(Mutex::new(()));
        spawn_idle_watcher(
            root.path().to_path_buf(),
            Arc::clone(&activity),
            HostRole::User,
        );
        let asked_first = was_asked.recv_timeout(Duration::from_secs(10)).is_ok();
        // The watcher holds this for the whole stop.
        let active = activity.lock().unwrap();
        let kept = read_coord_file(root.path()).map(|coord| coord.kubo_pid);
        let saved = provider.add_bytes("ODlhYg==", "kept", true, false, None, None);
        stops.store(true, Ordering::SeqCst);
        while was_asked.try_recv().is_ok() {}
        drop(active);
        let idle_again = Duration::from_secs(IDLE_TIMEOUT_SECS + 10);
        let asked_again = was_asked.recv_timeout(idle_again).is_ok();
        let active = activity.lock().unwrap();
        let left = read_coord_file(root.path());
        let let_go = repo_lock_is_free(&provider.repo_dir);
        drop(active);
        stop.store(true, Ordering::SeqCst);
        let requests = api.join().unwrap();
        let _ = locker.kill();
        locker.wait().unwrap();

        assert_eq!(kept, Some(locker_pid), "{requests:?}");
        assert!(matches!(saved, Response::Ok { .. }), "{saved:?}");
        assert!(asked_first && asked_again, "not asked: {requests:?}");
        assert!(left.is_none() && let_go, "{left:?} {requests:?}");
        assert!(provider.runtime.child_pid().is_none());
    }

    #[test]
    fn idle_record_that_cannot_be_kept_is_missing_and_never_old() {
        let root = tempfile::tempdir().unwrap();
        let mut record = IdleRecord::new(HostRole::User);
        write_idle_record(root.path(), &record);
        let folder = root.path().join("ipfs-coord");
        assert!(folder.join("idle.json").exists());
        // Nothing can be written where the new record is prepared.
        fs::create_dir(folder.join("idle.tmp")).unwrap();
        record.idle_stop_attempts += 1;
        write_idle_record(root.path(), &record);
        assert!(!folder.join("idle.json").exists());
    }

    /// Kubo is asked to stop only when no older count can stand for this one.
    #[test]
    #[cfg(unix)]
    fn idle_stop_waits_while_an_old_record_can_be_neither_replaced_nor_removed() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("ipfs-repo");
        fs::create_dir_all(&repo).unwrap();
        // A folder with something in it stands where the record belongs.
        let stuck = root.path().join("ipfs-coord/idle.json");
        fs::create_dir_all(stuck.join("inside")).unwrap();
        let mut kubo = hold_repo_lock_in_another_process(&repo.join("repo.lock"));
        write_old_coord(root.path(), kubo.id(), unshared_port());
        let coord = read_coord_file(root.path()).unwrap();
        let mut record = IdleRecord::new(HostRole::User);
        stop_idle_kubo(&coord, root.path(), &mut record);
        let left = (
            holds_repo_lock(kubo.id(), &repo),
            read_coord_file(root.path()).is_some(),
        );
        fs::remove_dir_all(&stuck).unwrap();
        stop_idle_kubo(&coord, root.path(), &mut record);
        let after = read_coord_file(root.path()).is_none();
        let _ = kubo.kill();
        kubo.wait().unwrap();
        assert_eq!((left, after), ((true, true), true));
        assert_eq!(idle_record(root.path())["idle_stop_attempts"], 2);
    }

    fn idle_record(root: &Path) -> serde_json::Value {
        let bytes = fs::read(root.join("ipfs-coord/idle.json")).unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// Home passes this provider's words on to nobody, so the record beside the
    /// coord says which role it has and how often its own watcher began to stop
    /// an idle Kubo. The count is there when the coord goes. A coord of an older
    /// release counts too, also when its Kubo had ended by itself.
    #[test]
    #[cfg(unix)]
    fn idle_record_counts_each_attempt_of_the_own_watcher() {
        let expected = |role: &str, limit: Option<u64>, attempts: u64| {
            serde_json::json!({"provider_pid": std::process::id(), "runtime_host_role": role,
                "idle_stop_after_seconds": limit, "idle_stop_attempts": attempts})
        };
        let root = tempfile::tempdir().unwrap();
        let init = |role: &str| {
            let mut provider = IpfsProvider::new();
            let config = serde_json::json!({"base_path": root.path(),
                "extra": {"runtime_host_role": role}});
            assert!(matches!(provider.init(config), Response::Ok { .. }));
        };
        init("gateway");
        assert_eq!(idle_record(root.path()), expected("gateway", None, 0));
        init("user");
        let limit = Some(IDLE_TIMEOUT_SECS);
        assert_eq!(idle_record(root.path()), expected("user", limit, 0));

        let repo = root.path().join("ipfs-repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("config"), FIXTURE_IDENTITY).unwrap();
        let activity = Arc::new(Mutex::new(()));
        let mut active = activity.lock().unwrap();
        spawn_idle_watcher(
            root.path().to_path_buf(),
            Arc::clone(&activity),
            HostRole::User,
        );
        // What the record says as soon as the coord is gone.
        let record_at_removal = || {
            let deadline = Instant::now() + Duration::from_secs(20);
            while read_coord_file(root.path()).is_some() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            (
                read_coord_file(root.path()).is_none(),
                idle_record(root.path()),
            )
        };
        for attempts in [1, 2] {
            let mut kubo = hold_repo_lock_in_another_process(&repo.join("repo.lock"));
            write_old_coord(root.path(), kubo.id(), unshared_port());
            mark_coord_current(root.path());
            let mut coord = read_coord_file(root.path()).unwrap();
            coord.last_used = 1;
            write_coord_file(root.path(), &coord);
            drop(active);
            let seen = record_at_removal();
            let _ = kubo.kill();
            kubo.wait().unwrap();
            active = activity.lock().unwrap();
            assert_eq!(seen, (true, expected("user", limit, attempts)));
        }
        let gone = serde_json::json!({"kubo_pid": NO_PID, "api_port": 1, "gateway_port": 1,
            "started_at": 1, "last_used": 1});
        let old = legacy_coord_file_path(root.path());
        fs::write(&old, gone.to_string()).unwrap();
        drop(active);
        assert_eq!(record_at_removal(), (true, expected("user", limit, 3)));
        assert!(!old.exists());
    }

    /// A Kubo that does not end in time keeps its coord, and the watcher tries
    /// again: two attempts, each counted before Kubo is asked. The repo's holder
    /// here hears no signal and follows only the second request to its API.
    #[test]
    #[cfg(unix)]
    fn idle_record_counts_a_failed_attempt_and_the_next_one_as_two() {
        use std::io::{Read, Write};
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("ipfs-repo");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(root.path().join("ipfs-coord")).unwrap();
        let api = std::net::TcpListener::bind(("127.0.0.1", unshared_port())).unwrap();
        api.set_nonblocking(true).unwrap();
        let mut kubo = hold_repo_lock_deaf_to_sigterm(&repo.join("repo.lock"));
        write_old_coord(root.path(), kubo.id(), api.local_addr().unwrap().port());
        mark_coord_current(root.path());
        let mut coord = read_coord_file(root.path()).unwrap();
        coord.last_used = 1;
        write_coord_file(root.path(), &coord);
        spawn_idle_watcher(
            root.path().to_path_buf(),
            Arc::new(Mutex::new(())),
            HostRole::User,
        );

        // What the record says when the request to shut down arrives, and
        // whether the coord is there at that moment.
        let attempts = || {
            fs::read(root.path().join("ipfs-coord/idle.json")).map_or(0, |bytes| {
                let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                record["idle_stop_attempts"].as_u64().unwrap_or(0)
            })
        };
        let at_request = || {
            let deadline = Instant::now() + Duration::from_secs(20);
            while Instant::now() < deadline {
                if let Ok((mut request, _)) = api.accept() {
                    let seen = (attempts(), read_coord_file(root.path()).is_some());
                    request.set_nonblocking(false).unwrap();
                    let _ = request.read(&mut [0; 1024]);
                    let _ = request.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
                    return Some(seen);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            None
        };
        let requests = [at_request(), at_request()];
        // The holder follows the second request.
        kubo.kill().unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while read_coord_file(root.path()).is_some() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        let end = (attempts(), read_coord_file(root.path()).is_some());
        kubo.wait().unwrap();
        let expected = ([Some((1, true)), Some((2, true))], (2, false));
        assert_eq!((requests, end), expected);
    }

    /// Home asks for a ready engine before the graph helper works with it. That
    /// helper cannot say by itself that it uses the engine, so this counts.
    #[test]
    fn asking_for_a_ready_engine_counts_as_use() {
        let root = tempfile::tempdir().unwrap();
        let (port, stop, api) = slow_kubo(|_| Duration::ZERO);
        let mut provider = serving_fixture_provider(root.path(), port);
        let idle = |root: &Path| {
            let last_used = read_coord_file(root).unwrap().last_used;
            HostRole::User.idle_stop_due(last_used, now_unix_secs())
        };
        let idle_before = idle(root.path());
        let answer = provider.ensure_started();
        let idle_after = idle(root.path());
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let requests = api.join().unwrap();
        assert!(matches!(answer, Response::Ok { .. }), "{answer:?}");
        assert!(idle_before && !idle_after, "{requests:?}");
        assert!(fixture_repo_is_untouched(root.path()));
    }

    /// Where the system does not name the holder of the repo, the question
    /// which repo a Kubo serves counts in the time of a bounded read. A read
    /// that takes longer does so at every try, a late machine does not.
    #[test]
    fn bounded_read_deadline_includes_the_identity_check() {
        const DELAY: Duration = Duration::from_millis(600);
        let read_within_deadline = || {
            let root = tempfile::tempdir().unwrap();
            let (port, stop, api) = slow_kubo(|request| {
                if request.starts_with("POST /api/v0/id") {
                    DELAY
                } else {
                    BOUNDED_READ_TIMEOUT + DELAY
                }
            });
            let mut provider = serving_fixture_provider(root.path(), port);
            let request = serde_json::from_value(bounded_cat_fixture_request()).unwrap();
            let started = Instant::now();
            let result = provider.handle(request);
            let elapsed = started.elapsed();
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            let requests = api.join().unwrap();
            assert!(matches!(result, Response::Error { .. }), "{result:?}");
            eprintln!("bounded read ended after {elapsed:?}: {requests:?}");
            requests.iter().any(|line| line.contains("/cat?"))
                && elapsed < BOUNDED_READ_TIMEOUT + DELAY / 2
        };
        // Linux rounds the end of a socket's wait up to its next slot, half a
        // second here. A pause moves the next try to another place in the slot.
        assert!((0..8).any(|n| {
            std::thread::sleep(Duration::from_millis(70 * n));
            read_within_deadline()
        }));
    }

    /// A Kubo double that answers each request after `delay`, until the caller
    /// sets the returned stop flag. The thread returns each request's first line.
    fn slow_kubo(
        delay: impl Fn(&str) -> Duration + Send + 'static,
    ) -> (
        u16,
        Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<Vec<String>>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let api = std::thread::spawn(move || {
            let mut requests = Vec::new();
            while !stopping.load(std::sync::atomic::Ordering::SeqCst) {
                let Ok((mut socket, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let Some(headers) = read_fixture_request(&mut socket) else {
                    continue;
                };
                std::thread::sleep(delay(&headers));
                let body = if headers.starts_with("POST /api/v0/id") {
                    r#"{"ID":"fixture"}"#
                } else if headers.starts_with("POST /api/v0/add") {
                    // The short upload is here by now.
                    let _ = socket.read(&mut [0; 4096]);
                    r#"{"Name":"kept","Hash":"kept-cid"}"#
                } else {
                    "89ab"
                };
                let _ = socket.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
                requests.push(headers.lines().next().unwrap_or_default().to_string());
            }
            requests
        });
        (port, stop, api)
    }

    /// Holds an fcntl write lock on `path` from a spawned child process (via
    /// `posix_spawn`/`exec` so no parent `O_CLOEXEC` sockets or flocks are
    /// inherited), as a running Kubo holds `repo.lock`; returns once it is held.
    /// Callers kill the child and wait for it when done.
    pub(super) fn hold_repo_lock_in_another_process(path: &Path) -> std::process::Child {
        spawn_repo_lock_holder(path, "SIG_DFL")
    }

    fn hold_repo_lock_deaf_to_sigterm(path: &Path) -> std::process::Child {
        spawn_repo_lock_holder(path, "SIG_IGN")
    }

    fn spawn_repo_lock_holder(path: &Path, on_sigterm: &str) -> std::process::Child {
        use std::io::Read;
        use std::process::Stdio;
        let mut child = Command::new("python3")
            .arg("-c")
            .arg(
                "import fcntl, os, signal, sys\n\
                 signal.signal(signal.SIGTERM, getattr(signal, sys.argv[2]))\n\
                 fd = os.open(sys.argv[1], os.O_RDWR | os.O_CREAT, 0o600)\n\
                 fcntl.lockf(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)\n\
                 sys.stdout.write('1\\n')\n\
                 sys.stdout.flush()\n\
                 signal.pause()\n",
            )
            .arg(path)
            .arg(on_sigterm)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn python3 repo.lock holder");
        let mut stdout = child.stdout.take().unwrap();
        let mut ready = [0u8; 2];
        stdout
            .read_exact(&mut ready)
            .expect("repo.lock holder did not report lock acquisition");
        assert_eq!(&ready, b"1\n");
        assert!(!repo_lock_is_free(path.parent().unwrap()));
        child
    }

    /// Kubo runs offline, so a CID this repo lacks fails on its one local
    /// read: no pin/add or gateway retry follows, and Content reaches Carrier
    /// at once.
    #[test]
    fn missing_cid_fails_on_one_local_read() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let backend = std::thread::spawn(move || {
            let mut requests = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(8);
            while !stopping.load(std::sync::atomic::Ordering::SeqCst) {
                assert!(Instant::now() < deadline, "fixture backend did not finish");
                match accept_kubo_request(&listener) {
                    Ok((mut socket, _)) => {
                        let headers = read_bounded_fixture_headers(&mut socket);
                        requests.push(headers.lines().next().unwrap_or_default().to_string());
                        let body = br#"{"Message":"block was not found locally (offline)","Code":0,"Type":"error"}"#;
                        let _ = socket.write_all(
                            format!(
                                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            )
                            .as_bytes(),
                        );
                        let _ = socket.write_all(body);
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            requests
        });
        let root = tempfile::tempdir().unwrap();
        let mut provider = serving_fixture_provider(root.path(), port);
        let started = Instant::now();
        let read = provider.cat("bafkreimissing", None, None);
        let listed = provider.ls("bafkreimissing");
        let elapsed = started.elapsed();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let requests = backend.join().unwrap();
        assert!(matches!(read, Response::Error { ref code, .. } if code == "cat_failed"));
        assert!(matches!(listed, Response::Error { ref code, .. } if code == "ls_failed"));
        assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert!(requests[0].starts_with("POST /api/v0/cat?arg=bafkreimissing"));
        assert!(requests[1].starts_with("POST /api/v0/ls?arg=bafkreimissing"));
    }

    /// The shipped Kubo, run as the provider runs it. Needs
    /// `ELASTOS_TEST_KUBO=<kubo 0.40.1 binary>`: an online daemon (as an
    /// earlier release left it) is replaced by an offline one on the same repo,
    /// which has no swarm and fails a missing CID at once. So is an offline
    /// daemon that does not sync its block files.
    #[test]
    #[ignore = "needs ELASTOS_TEST_KUBO"]
    #[cfg(unix)]
    fn real_kubo_online_daemon_is_restarted_offline_and_misses_fast() {
        for flags in [&[][..], &["--enable-gc"], &["--enable-gc", "--offline"]] {
            real_kubo_replaces_an_earlier_daemon(flags);
        }
    }

    #[cfg(unix)]
    fn real_kubo_replaces_an_earlier_daemon(flags: &[&str]) {
        let offline = flags.contains(&"--offline");
        let kubo = PathBuf::from(std::env::var("ELASTOS_TEST_KUBO").expect("ELASTOS_TEST_KUBO"));
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        provider.kubo_binary = Some(kubo.clone());
        let run = |args: &[&str]| {
            let out = Command::new(&kubo)
                .args(args)
                .env("IPFS_PATH", &provider.repo_dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        // The test profile keeps the old online daemon off the public network.
        run(&["init", "--profile=test"]);
        let held = run(&["add", "-Q", "--cid-version=1", "--pin=true", "Cargo.toml"]);
        let held = held.trim().to_string();
        let old_port = bind_free_port().unwrap();
        let mut online = Command::new(&kubo)
            .args(["daemon", "--api", &format!("/ip4/127.0.0.1/tcp/{old_port}")])
            .args(flags)
            .env("IPFS_PATH", &provider.repo_dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Reaped as soon as it exits, as init reaps a daemon whose parent is gone.
        let online_pid = online.id();
        let (exited, reaped) = std::sync::mpsc::channel();
        let reaper = std::thread::spawn(move || {
            online.wait().unwrap();
            let _ = exited.send(());
        });
        let id = kubo_rpc_url(old_port, "id", &[]);
        let deadline = Instant::now() + Duration::from_secs(30);
        while ureq::post(&id).call().is_err() {
            assert!(Instant::now() < deadline, "online daemon did not start");
            std::thread::sleep(Duration::from_millis(100));
        }
        let swarm = ureq::post(&kubo_rpc_url(old_port, "swarm/peers", &[])).call();
        assert_eq!(swarm.is_ok(), !offline);
        // The ownership probe sees the running daemon's repo lock.
        assert!(!repo_lock_is_free(&provider.repo_dir));
        fs::write(
            coord_file_path(root.path()),
            serde_json::to_vec(&serde_json::json!({
                "kubo_pid": online_pid, "api_port": old_port, "gateway_port": 0,
                "started_at": 1, "last_used": now_unix_secs(), "offline": offline,
            }))
            .unwrap(),
        )
        .unwrap();

        let migrated = provider.ensure_kubo();
        let online_exited = reaped.recv_timeout(Duration::from_secs(1)).is_ok();
        if !online_exited {
            unsafe { libc::kill(online_pid as i32, libc::SIGKILL) };
        }
        reaper.join().unwrap();
        let checks = (|| -> Result<(), String> {
            migrated?;
            if !online_exited {
                return Err("online daemon kept running".into());
            }
            let coord = read_coord_file(root.path()).ok_or("no coord")?;
            if !coord.is_current() || coord.api_port == old_port {
                return Err(format!("not restarted offline: {coord:?}"));
            }
            let config = fs::read(provider.repo_dir.join("config")).map_err(|e| e.to_string())?;
            let config: serde_json::Value =
                serde_json::from_slice(&config).map_err(|e| e.to_string())?;
            if config["Datastore"]["Spec"]["mounts"][0]["sync"] != true {
                return Err(format!("block files not synced: {}", config["Datastore"]));
            }
            match ureq::post(&kubo_rpc_url(coord.api_port, "swarm/peers", &[])).call() {
                Err(ureq::Error::Status(_, resp)) => {
                    let body = resp.into_string().unwrap_or_default();
                    if !body.contains("online mode") {
                        return Err(format!("swarm/peers: {body}"));
                    }
                }
                other => return Err(format!("swarm/peers answered offline daemon: {other:?}")),
            }
            let Response::Ok { data: Some(data) } = provider.cat(&held, None, None) else {
                return Err("held CID not readable after migration".into());
            };
            if BASE64
                .decode(data["data"].as_str().unwrap_or_default())
                .ok()
                != fs::read("Cargo.toml").ok()
            {
                return Err("held CID bytes changed".into());
            }
            let missing = "bafkreigh2akiscaildcqabsyg3dfr6chu3fgpregiymsck7e7aqa4s52zy";
            let started = Instant::now();
            let read = provider.cat(missing, None, None);
            let pinned = provider.pin(missing);
            let listed = provider.ls(missing);
            let elapsed = started.elapsed();
            if [read, pinned, listed]
                .iter()
                .any(|response| matches!(response, Response::Ok { .. }))
                || elapsed > Duration::from_secs(2)
            {
                return Err(format!("missing CID did not fail fast: {elapsed:?}"));
            }
            if !holds_repo_lock(coord.kubo_pid, &provider.repo_dir) {
                return Err("the system does not name the daemon as the repo's holder".into());
            }
            // The reads above refreshed last_used. The watcher acts on the latest observation.
            let latest = read_coord_file(root.path()).ok_or("lost coord after reads")?;
            assert_eq!(latest.kubo_pid, coord.kubo_pid);
            assert_eq!(latest.kubo_birth, coord.kubo_birth);
            let mut record = IdleRecord::new(HostRole::User);
            stop_idle_kubo(&latest, root.path(), &mut record);
            if record.idle_stop_attempts != 1 || idle_record(root.path())["idle_stop_attempts"] != 1
            {
                return Err(format!("the attempt was not counted: {record:?}"));
            }
            if read_coord_file(root.path()).is_some() || !repo_lock_is_free(&provider.repo_dir) {
                return Err("the idle daemon kept its coord or the repo".into());
            }
            Ok(())
        })();
        stop_fixture_daemon(&mut provider);
        checks.unwrap();
    }

    /// `/listing` first asks for metadata.json, including when its folder is
    /// absent locally. A missing DAG path must yield to Carrier promptly;
    /// a held legacy folder must still report its absent metadata as not_found.
    #[test]
    #[ignore = "needs ELASTOS_TEST_KUBO"]
    #[cfg(unix)]
    fn real_kubo_missing_folder_path_yields_promptly_and_preserves_legacy_files() {
        let kubo = PathBuf::from(std::env::var("ELASTOS_TEST_KUBO").expect("ELASTOS_TEST_KUBO"));
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        provider.kubo_binary = Some(kubo.clone());
        let run = |args: &[&str]| {
            let output = Command::new(&kubo)
                .args(args)
                .env("IPFS_PATH", &provider.repo_dir)
                .output()
                .unwrap();
            assert!(output.status.success(), "{args:?}: {output:?}");
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        run(&["init", "--profile=test"]);
        let held = root.path().join("legacy");
        let absent = root.path().join("absent");
        fs::create_dir(&held).unwrap();
        fs::create_dir(&absent).unwrap();
        let listing = br#"{"schema":"elastos.protected-content.portable-listing/v1"}"#;
        fs::write(held.join("listing.json"), listing).unwrap();
        fs::write(
            absent.join("listing.json"),
            b"a different unimported listing",
        )
        .unwrap();
        let held_cid = run(&["add", "-Qr", "--cid-version=1", held.to_str().unwrap()]);
        let absent_cid = run(&[
            "add",
            "-Qr",
            "--only-hash",
            "--cid-version=1",
            absent.to_str().unwrap(),
        ]);
        let ready = provider.ensure_kubo();
        if ready.is_err() {
            stop_fixture_daemon(&mut provider);
        }
        ready.unwrap();

        // Own and reap only this temporary fixture daemon. A broken cat must
        // never leave a 300-second request or a detached blocking test behind.
        let mut child = provider.runtime.take_child().unwrap();
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let watchdog = std::thread::spawn(move || {
            let expired = matches!(
                stopped.recv_timeout(Duration::from_secs(5)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            );
            let _ = child.kill();
            child.wait().unwrap();
            expired
        });
        let missing_metadata = provider.cat(&held_cid, Some("metadata.json"), None);
        let held_listing = provider.cat(&held_cid, Some("listing.json"), None);
        let started = Instant::now();
        let absent_metadata = provider.cat(&absent_cid, Some("metadata.json"), None);
        let elapsed = started.elapsed();
        let _ = stop.send(());
        let watchdog_expired = watchdog.join().unwrap();

        assert!(
            matches!(missing_metadata, Response::Error { ref code, .. } if code == "not_found")
        );
        let Response::Ok { data: Some(data) } = held_listing else {
            panic!("held legacy listing was not readable: {held_listing:?}");
        };
        assert_eq!(
            BASE64
                .decode(data["data"].as_str().unwrap())
                .unwrap()
                .as_slice(),
            listing
        );
        assert!(
            matches!(absent_metadata, Response::Error { ref code, .. } if code == "cat_failed")
        );
        assert!(
            !watchdog_expired && elapsed < Duration::from_secs(2),
            "missing folder path prevented Carrier fallback: elapsed={elapsed:?}, watchdog_expired={watchdog_expired}"
        );
    }

    fn complete_metadata_request(max: u64) -> serde_json::Value {
        let mut request = bounded_cat_fixture_request();
        request["path"] = serde_json::json!("_elastos_object.json");
        request["max_bytes"] = serde_json::json!(max);
        let envelope = request["_runtime_invocation"].as_object_mut().unwrap();
        envelope.remove("range");
        envelope.remove("progress");
        request
    }

    #[test]
    fn complete_metadata_http_preserves_whitespace_and_enforces_eof_and_cap() {
        let whitespace = b" \n{ \"files\": [] }\t\n".to_vec();
        let cap = vec![b' '; MAX_BOUNDED_READ_BYTES as usize];
        let oversized = vec![b' '; MAX_BOUNDED_READ_BYTES as usize + 1];
        let mut cases = Vec::new();
        cases.push((b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n2\r\n{}\r\n0\r\n\r\n".to_vec(), Some(b"{}".to_vec())));
        for bytes in [whitespace, cap] {
            let mut response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                bytes.len()
            )
            .into_bytes();
            response.extend_from_slice(&bytes);
            cases.push((response, Some(bytes)));
        }
        // A chunked body has no advertised size; cap+1 must still fail.
        let mut chunked = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n",
            oversized.len()
        )
        .into_bytes();
        chunked.extend_from_slice(&oversized);
        chunked.extend_from_slice(b"\r\n0\r\n\r\n");
        cases.push((chunked, None));
        for response in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: invalid\r\nConnection: close\r\n\r\n{}"[..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n{}"[..],
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n2\r\n{}\r\n"[..],
            &b"HTTP/1.1 500 Error\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"[..],
            &b"HTTP/1.1 302 Found\r\nLocation: /other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"[..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"[..],
        ] { cases.push((response.to_vec(), None)); }
        for (response, expected) in cases {
            let root = tempfile::tempdir().unwrap();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let mut provider =
                serving_fixture_provider(root.path(), listener.local_addr().unwrap().port());
            let backend = std::thread::spawn(move || {
                let mut socket = accept_bounded_fixture(&listener);
                let headers = read_bounded_fixture_headers(&mut socket);
                socket.write_all(&response).unwrap();
                headers
            });
            let request = complete_metadata_request(MAX_BOUNDED_READ_BYTES);
            let result = provider.handle(serde_json::from_value(request.clone()).unwrap());
            let headers = backend.join().unwrap();
            assert!(headers.contains("_elastos_object.json"));
            assert!(!headers.contains("offset="));
            assert!(headers.contains(&format!("length={}", MAX_BOUNDED_READ_BYTES + 1)));
            if let Some(bytes) = expected {
                let Response::Ok { data: Some(data) } = result else {
                    panic!("metadata read failed: {result:?}")
                };
                assert_eq!(
                    BASE64.decode(data["data"].as_str().unwrap()).unwrap(),
                    bytes
                );
                assert_eq!(
                    data["_runtime_complete_metadata"],
                    serde_json::json!({
                        "schema":"elastos.provider.complete-metadata/v1", "cid":request["cid"],
                        "path":"_elastos_object.json", "max_bytes":MAX_BOUNDED_READ_BYTES,
                        "actual_bytes":bytes.len(), "completed":true
                    })
                );
                assert!(data.get("_runtime_applied_range").is_none());
            } else {
                assert!(matches!(result, Response::Error { .. }));
            }
            assert!(fixture_repo_is_untouched(root.path()));
        }
    }

    #[test]
    fn complete_metadata_rejects_ambiguous_inputs_before_backend_effect() {
        let root = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut provider =
            bounded_cat_fixture_provider(root.path(), listener.local_addr().unwrap().port());
        for value in [
            serde_json::Value::Null,
            serde_json::json!("64"),
            serde_json::json!(-1),
        ] {
            let mut request = complete_metadata_request(64);
            request["max_bytes"] = value;
            assert!(serde_json::from_value::<Request>(request).is_err());
        }
        for (field, value) in [
            ("max_bytes", serde_json::json!(0)),
            ("max_bytes", serde_json::json!(65537)),
            ("path", serde_json::json!("weights.gguf")),
            ("cid", serde_json::json!("cid?arg=other")),
            ("bounded_read", serde_json::json!(false)),
        ] {
            let mut request = complete_metadata_request(64);
            request[field] = value;
            assert!(matches!(
                provider.handle(serde_json::from_value(request).unwrap()),
                Response::Error { .. }
            ));
        }
        for (field, value) in [
            ("range", serde_json::json!({"start":0,"end":3})),
            (
                "progress",
                serde_json::json!({"request_id":"metadata","expected_bytes":4}),
            ),
            ("transfer", serde_json::json!("json")),
            ("transport", serde_json::json!("carrier")),
        ] {
            let mut request = complete_metadata_request(64);
            request["_runtime_invocation"][field] = value;
            assert!(matches!(
                provider.handle(serde_json::from_value(request).unwrap()),
                Response::Error { .. }
            ));
        }
        assert!(matches!(listener.accept(), Err(err) if err.kind() == io::ErrorKind::WouldBlock));
        assert_eq!(read_coord_file(root.path()).unwrap().last_used, 1);
        assert!(!root.path().join("unused-repo").exists());
    }

    #[test]
    fn complete_metadata_timeout_closes_http_without_returning_partial_bytes() {
        let root = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut provider =
            serving_fixture_provider(root.path(), listener.local_addr().unwrap().port());
        let backend = std::thread::spawn(move || {
            let mut socket = accept_bounded_fixture(&listener);
            read_bounded_fixture_headers(&mut socket);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n{")
                .unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(8)))
                .unwrap();
            let mut byte = [0];
            match socket.read(&mut byte) {
                Ok(0) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                    ) => {}
                other => panic!("metadata timeout left HTTP active: {other:?}"),
            }
        });
        let started = Instant::now();
        let result =
            provider.handle(serde_json::from_value(complete_metadata_request(64)).unwrap());
        assert!(matches!(result, Response::Error { .. }));
        assert!(started.elapsed() >= BOUNDED_READ_TIMEOUT - Duration::from_millis(100));
        backend.join().unwrap();
    }

    /// The next request to a Kubo double, within a deadline. The double says by
    /// itself which repo it serves.
    fn accept_bounded_fixture(listener: &std::net::TcpListener) -> std::net::TcpStream {
        accept_in_time(|| accept_kubo_request(listener))
    }

    /// `listener.accept()` for a Kubo double with the repo of
    /// `serving_fixture_provider`. It answers "which repo do you serve" by
    /// itself, so a test sees every other request.
    fn accept_kubo_request(
        listener: &std::net::TcpListener,
    ) -> io::Result<(std::net::TcpStream, std::net::SocketAddr)> {
        const QUESTION: &[u8] = b"POST /api/v0/id";
        loop {
            let (mut socket, peer) = listener.accept()?;
            socket.set_nonblocking(false)?;
            socket.set_read_timeout(Some(Duration::from_secs(1)))?;
            let mut start = [0; QUESTION.len()];
            for _ in 0..1000 {
                match socket.peek(&mut start) {
                    Ok(read) if (1..QUESTION.len()).contains(&read) => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    _ => break,
                }
            }
            if start != QUESTION {
                return Ok((socket, peer));
            }
            read_bounded_fixture_headers(&mut socket);
            socket.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\nConnection: close\r\n\r\n{\"ID\":\"fixture\"}",
            )?;
        }
    }

    fn accept_in_time(
        accept: impl Fn() -> io::Result<(std::net::TcpStream, std::net::SocketAddr)>,
    ) -> std::net::TcpStream {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            match accept() {
                Ok((socket, _)) => return socket,
                Err(err)
                    if err.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(err) => panic!("fixture accept failed or expired: {err}"),
            }
        }
    }

    fn read_bounded_fixture_headers(socket: &mut std::net::TcpStream) -> String {
        socket.set_nonblocking(false).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\r\n\r\n") {
            assert!(bytes.len() < 4096 && Instant::now() < deadline);
            let mut byte = [0];
            socket.read_exact(&mut byte).unwrap();
            bytes.push(byte[0]);
        }
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn bounded_read_body_deadline_closes_socket_and_next_read_succeeds() {
        let root = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let backend = std::thread::spawn(move || {
            let mut stalled = accept_bounded_fixture(&listener);
            let first = read_bounded_fixture_headers(&mut stalled);
            stalled
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n8")
                .unwrap();
            // Observe the actual HTTP connection ending, not a dropped caller future.
            stalled
                .set_read_timeout(Some(Duration::from_secs(8)))
                .unwrap();
            let mut byte = [0];
            match stalled.read(&mut byte) {
                Ok(0) => {}
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
                    ) => {}
                other => panic!("stalled native read did not close its socket: {other:?}"),
            }
            let mut next = accept_bounded_fixture(&listener);
            let second = read_bounded_fixture_headers(&mut next);
            next.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ncdef",
            )
            .unwrap();
            (first, second)
        });
        let mut provider = serving_fixture_provider(root.path(), port);
        let started = Instant::now();
        let failed =
            provider.handle(serde_json::from_value(bounded_cat_fixture_request()).unwrap());
        let elapsed = started.elapsed();
        let mut next_request = bounded_cat_fixture_request();
        next_request["_runtime_invocation"]["range"] =
            serde_json::json!({ "start": 12, "end": 15 });
        next_request["_runtime_invocation"]["progress"]["request_id"] =
            serde_json::json!("next-consumer");
        let next = provider.handle(serde_json::from_value(next_request).unwrap());
        let (first, second) = backend.join().unwrap();
        assert!(matches!(failed, Response::Error { .. }));
        assert!(
            elapsed >= BOUNDED_READ_TIMEOUT - Duration::from_millis(100)
                && elapsed < Duration::from_secs(8)
        );
        for (headers, offset) in [(first, "offset=8"), (second, "offset=12")] {
            assert!(headers.starts_with("POST /api/v0/cat?"));
            assert!(headers.contains("offline=true"));
            assert!(headers.contains("timeout=100ms"));
            assert!(headers.contains(offset) && headers.contains("length=4"));
        }
        let Response::Ok { data: Some(data) } = next else {
            panic!("next read failed: {next:?}")
        };
        assert_eq!(
            BASE64.decode(data["data"].as_str().unwrap()).unwrap(),
            b"cdef"
        );
        assert_eq!(provider.runtime.wire_state(), KuboState::Ready);
        assert!(fixture_repo_is_untouched(root.path()));
    }

    #[test]
    fn bounded_read_rejects_redirect_short_and_chunked_oversized_responses() {
        for response in [
            &b"HTTP/1.1 302 Found\r\nLocation: /unexpected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"[..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n89a"[..],
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\n89abc\r\n0\r\n\r\n"[..],
        ] {
            let root = tempfile::tempdir().unwrap();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let backend = std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut requests = Vec::new();
                while Instant::now() < deadline {
                    let mut socket = match accept_kubo_request(&listener) {
                        Ok((socket, _)) => socket,
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            if done_rx.try_recv().is_ok() { break; }
                            std::thread::sleep(Duration::from_millis(1));
                            continue;
                        }
                        Err(err) => panic!("fixture accept failed: {err}"),
                    };
                    requests.push(read_bounded_fixture_headers(&mut socket));
                    socket.write_all(response).unwrap();
                }
                requests
            });
            let mut provider = serving_fixture_provider(root.path(), port);
            let result = provider.handle(serde_json::from_value(bounded_cat_fixture_request()).unwrap());
            done_tx.send(()).unwrap();
            let requests = backend.join().unwrap();
            assert_eq!(requests.len(), 1, "bounded failure must not follow, retry or prefetch");
            assert!(requests[0].starts_with("POST /api/v0/cat?"));
            assert!(requests[0].contains("offline=true"));
            assert!(requests[0].contains("timeout=100ms"));
            assert!(matches!(result, Response::Error { .. }));
        }
    }

    #[test]
    fn bounded_read_rejects_invalid_input_without_backend_or_startup() {
        let root = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut provider =
            bounded_cat_fixture_provider(root.path(), listener.local_addr().unwrap().port());
        for (pointer, value) in [
            ("/cid", serde_json::json!("cid&length=999")),
            ("/path", serde_json::json!("../weights.gguf")),
            ("/path", serde_json::json!("weights.gguf?offset=0")),
            ("/path", serde_json::json!("/weights.gguf")),
            ("/_runtime_invocation/range/end", serde_json::Value::Null),
            ("/_runtime_invocation/range/end", serde_json::json!(7)),
            (
                "/_runtime_invocation/range/end",
                serde_json::json!(u64::MAX),
            ),
            (
                "/_runtime_invocation/progress/expected_bytes",
                serde_json::json!(5),
            ),
        ] {
            let mut request = bounded_cat_fixture_request();
            *request.pointer_mut(pointer).unwrap() = value;
            assert!(matches!(
                provider.handle(serde_json::from_value(request).unwrap()),
                Response::Error { .. }
            ));
        }
        let mut request = bounded_cat_fixture_request();
        request["bounded_read"] = serde_json::json!("true");
        assert!(serde_json::from_value::<Request>(request).is_err());
        provider.runtime = KuboRuntime::cold();
        assert!(matches!(
            provider.handle(serde_json::from_value(bounded_cat_fixture_request()).unwrap()),
            Response::Error { .. }
        ));
        assert!(matches!(listener.accept(), Err(err) if err.kind() == io::ErrorKind::WouldBlock));
        assert_eq!(read_coord_file(root.path()).unwrap().last_used, 1);
        assert!(!root.path().join("unused-repo").exists());
    }

    #[test]
    fn test_cat_native_range_dispatch_is_bounded_without_prefetch() {
        use std::net::TcpListener;
        use std::sync::mpsc;

        let mut observations = Vec::new();
        for ignore_range in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let (done_tx, done_rx) = mpsc::channel();
            let backend = std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut requests = Vec::new();
                while Instant::now() < deadline {
                    let (mut socket, _) = match accept_kubo_request(&listener) {
                        Ok(connection) => connection,
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            if done_rx.try_recv().is_ok() {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(1));
                            continue;
                        }
                        Err(err) => panic!("fixture accept failed: {err}"),
                    };
                    socket.set_nonblocking(false).unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .unwrap();
                    socket
                        .set_write_timeout(Some(Duration::from_secs(1)))
                        .unwrap();
                    let mut headers = Vec::new();
                    while !headers.ends_with(b"\r\n\r\n") {
                        assert!(headers.len() < 4096 && Instant::now() < deadline);
                        let mut byte = [0];
                        socket.read_exact(&mut byte).unwrap();
                        headers.push(byte[0]);
                    }
                    let headers = String::from_utf8(headers).unwrap();
                    let request = headers.lines().next().unwrap().to_string();
                    let target = request.split_whitespace().nth(1).unwrap();
                    let query: Vec<_> = target.split_once('?').unwrap().1.split('&').collect();
                    let ranged = query.contains(&"offset=8") && query.contains(&"length=4");
                    let body: &[u8] = if ranged && !ignore_range {
                        b"89ab"
                    } else {
                        b"0123456789abcdef"
                    };
                    let mut reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes();
                    reply.extend_from_slice(body);
                    socket.write_all(&reply).unwrap();
                    requests.push((request, ranged));
                }
                requests
            });
            let mut provider = serving_fixture_provider(root.path(), port);
            let request = serde_json::from_value(bounded_cat_fixture_request()).unwrap();
            let response = provider.handle(request);
            done_tx.send(()).unwrap();
            let requests = backend.join().unwrap();
            assert!(fixture_repo_is_untouched(root.path()));
            let coord = read_coord_file(root.path()).unwrap();
            assert!(
                coord.last_used > 1,
                "bounded read must refresh backend activity"
            );
            assert_eq!(coord.kubo_pid, std::process::id());
            assert_eq!(coord.api_port, port);
            observations.push((ignore_range, requests, response));
        }

        for (ignore_range, requests, response) in observations {
            assert_eq!(
                requests.len(),
                1,
                "bounded Cat must not pin, prefetch or retry"
            );
            assert!(requests[0].0.starts_with("POST /api/v0/cat?"));
            assert!(requests[0].0.contains("offline=true"));
            assert!(requests[0].0.contains("timeout=100ms"));
            assert!(requests[0].1, "bounded Cat must send offset=8 and length=4");
            if ignore_range {
                assert!(
                    matches!(response, Response::Error { .. }),
                    "oversized response accepted"
                );
            } else {
                let Response::Ok { data: Some(data) } = response else {
                    panic!("exact range failed: {response:?}");
                };
                assert_eq!(
                    BASE64.decode(data["data"].as_str().unwrap()).unwrap(),
                    b"89ab"
                );
            }
        }
    }

    #[test]
    fn test_bind_free_port() {
        match bind_free_port() {
            Ok(port) => assert!(port > 0),
            Err(e) => eprintln!("Skipping (restricted env): {}", e),
        }
    }

    #[test]
    fn test_coord_file_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().to_path_buf();

        let coord = CoordFile {
            kubo_pid: 12345,
            kubo_birth: None,
            api_port: 5001,
            gateway_port: 8080,
            started_at: 1000,
            last_used: 2000,
            offline: true,
            synced: true,
        };

        write_coord_file(&data_dir, &coord);
        update_coord_last_used(&data_dir);
        let read = read_coord_file(&data_dir).expect("Should read coord file");
        assert_eq!(read.kubo_pid, 12345);
        assert_eq!(read.api_port, 5001);
        assert_eq!(read.gateway_port, 8080);
        assert!(read.offline, "a last-used refresh keeps the offline mark");

        // A coord file an earlier release wrote names an online daemon.
        fs::write(
            coord_file_path(&data_dir),
            br#"{"kubo_pid":1,"api_port":5001,"gateway_port":8080,"started_at":1,"last_used":2}"#,
        )
        .unwrap();
        assert!(!read_coord_file(&data_dir).unwrap().offline);

        remove_coord_file(&data_dir);
        assert!(read_coord_file(&data_dir).is_none());
    }

    #[test]
    fn test_stale_pid_reaping() {
        assert!(!is_pid_alive(NO_PID));
        // A stop signal takes the same way. These mean this group, every
        // process of this person, and this group by its number.
        #[cfg(unix)]
        for many in [0, u32::MAX, unsafe { -libc::getpgrp() } as u32] {
            assert!(!is_pid_alive(many), "{many} names no single process");
        }
    }

    #[test]
    fn test_kubo_state_serialization() {
        assert_eq!(serde_json::to_string(&KuboState::Cold).unwrap(), "\"cold\"");
        assert_eq!(
            serde_json::to_string(&KuboState::Ready).unwrap(),
            "\"ready\""
        );
        assert_eq!(
            serde_json::to_string(&KuboState::Error).unwrap(),
            "\"error\""
        );
    }

    #[test]
    fn test_request_deserialization() {
        let json = r#"{"op":"add_bytes","data":"aGVsbG8=","filename":"test.txt","pin":true}"#;
        let req: Request = serde_json::from_str(json).expect("Should parse add_bytes");
        match req {
            Request::AddBytes {
                data,
                filename,
                pin,
                ..
            } => {
                assert_eq!(data, "aGVsbG8=");
                assert_eq!(filename, "test.txt");
                assert!(pin);
            }
            _ => panic!("Expected AddBytes"),
        }
    }

    #[test]
    fn add_path_accepts_staged_import_envelope_and_legacy_request() {
        let path = "/tmp/Files: shared 🌎";
        let mut request = serde_json::json!({"op":"add_path", "path":path});
        let legacy = parse_request(&request.to_string()).unwrap();
        assert!(
            matches!(legacy, Request::AddPath { path: actual, pin: true, .. } if actual == path)
        );

        request["pin"] = false.into();
        request["_runtime_invocation"] = serde_json::json!({
            "schema":"elastos.provider.invocation/v1", "source":"content-provider",
            "target":"ipfs", "op":"add_path", "transfer":"json",
            "transport":"runtime-local-provider-plane", "carrier":null,
            "capability":"provider:content-provider->ipfs:add_path",
            "range":null, "progress":null, "abi":{
                "schema":"elastos.provider.transfer-abi/v1", "transfer":"json",
                "transport":"runtime-local-provider-plane", "range_supported":false,
                "progress_supported":false, "progress_mode":"none", "transport_native_stream":false,
                "backpressure":"not_applicable", "cancel_supported":false
            }
        });
        let staged = parse_request(&request.to_string()).unwrap();
        assert!(
            matches!(staged, Request::AddPath { path: actual, pin: false, .. } if actual == path)
        );

        request["extra"] = true.into();
        let error = parse_request(&request.to_string()).unwrap_err();
        assert!(matches!(error, Response::Error { code, message }
            if code == "parse_error" && message.contains("unknown field `extra`")));
    }

    #[test]
    fn staged_import_sends_file_unpinned_through_provider() {
        let root = tempfile::tempdir().unwrap();
        // Content and the IPFS store can use different Home data roots.
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path();
        assert!(!path.starts_with(root.path()));
        let payload = b"shared file bytes";
        fs::write(path, payload).unwrap();
        let request = serde_json::json!({
            "op":"add_path", "path":path, "pin":false,
            "_runtime_invocation":{"schema":"elastos.provider.invocation/v1", "op":"add_path"}
        });
        let staged = parse_request(&request.to_string()).unwrap();
        let (port, server) = add_http_fixture(200, ADD_PATH_RESPONSE);
        let mut provider = serving_fixture_provider(root.path(), port);
        let response = provider.handle(staged);
        let (headers, body) = server.join().unwrap();
        assert!(headers.starts_with("POST /api/v0/add?pin=false HTTP/1.1\r\n"));
        assert!(body.windows(payload.len()).any(|part| part == payload));
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            serde_json::json!({"status":"ok", "data":{"cid":"QmStreamedFixture"}})
        );
    }

    #[test]
    fn test_request_accepts_runtime_invocation_metadata() {
        let runtime = r#"{
            "schema":"elastos.provider.invocation/v1",
            "source":"content-provider",
            "target":"ipfs",
            "op":"add_bytes",
            "transport":"runtime-local-provider-plane",
            "transfer":"bytes"
        }"#;
        let json = format!(
            r#"{{"op":"add_bytes","data":"aGVsbG8=","filename":"test.txt","pin":true,"_runtime_invocation":{runtime}}}"#
        );
        let req: Request = serde_json::from_str(&json).expect("Should parse runtime envelope");
        assert!(matches!(req, Request::AddBytes { .. }));

        let json = r#"{"op":"cat","cid":"QmTest","_runtime_invocation":{"schema":"elastos.provider.invocation/v1"}}"#;
        let req: Request = serde_json::from_str(json).expect("Should parse runtime cat envelope");
        assert!(matches!(req, Request::Cat { .. }));
    }

    #[test]
    fn test_request_still_rejects_unknown_fields() {
        let json =
            r#"{"op":"add_bytes","data":"aGVsbG8=","filename":"test.txt","pin":true,"admin":true}"#;
        let err = serde_json::from_str::<Request>(json).expect_err("Should reject unknown fields");
        assert!(err.to_string().contains("unknown field `admin`"));
    }

    #[test]
    fn test_cat_request_deserialization() {
        let json = r#"{"op":"cat","cid":"QmTest","path":"file.txt"}"#;
        let req: Request = serde_json::from_str(json).expect("Should parse cat");
        match req {
            Request::Cat { cid, path, .. } => {
                assert_eq!(cid, "QmTest");
                assert_eq!(path.as_deref(), Some("file.txt"));
            }
            _ => panic!("Expected Cat"),
        }
    }

    #[test]
    fn test_init_request_deserialization() {
        let json = r#"{"op":"init","config":{}}"#;
        let req: Request = serde_json::from_str(json).expect("Should parse init");
        assert!(matches!(req, Request::Init { .. }));
    }

    #[test]
    fn test_init_config_base_path_overrides_data_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let bin_dir = tmp.path().join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::write(bin_dir.join("kubo"), b"test").unwrap();
        let mut provider = IpfsProvider::new();
        let response = provider.init(serde_json::json!({
            "base_path": tmp.path().to_string_lossy()
        }));

        assert!(matches!(response, Response::Ok { .. }));
        assert_eq!(provider.data_dir, tmp.path());
        assert_eq!(provider.repo_dir, tmp.path().join("ipfs-repo"));
        assert_eq!(provider.kubo_binary, Some(tmp.path().join("bin/kubo")));
    }

    #[test]
    fn runtime_role_init_preserves_native_environment_roots() {
        // Child test processes isolate native environment selection from other
        // tests. Init must preserve that selected root for both Runtime roles.
        if let Some(expected) = std::env::var_os("ISSUE89_INIT_EXPECTED_ROOT") {
            let expected = PathBuf::from(expected);
            for role in ["user", "gateway"] {
                let mut provider = IpfsProvider::new();
                assert_eq!(provider.data_dir, expected);
                let request: Request = serde_json::from_value(serde_json::json!({
                    "op":"init", "config":{"base_path":"", "allowed_paths":[],
                    "read_only":false, "encryption_key":"",
                    "extra":{"runtime_host_role":role}}
                }))
                .unwrap();
                assert!(matches!(provider.handle(request), Response::Ok { .. }));
                assert_eq!(provider.data_dir, expected);
                assert_eq!(provider.repo_dir, expected.join("ipfs-repo"));
                assert_eq!(provider.kubo_binary, Some(expected.join("bin/kubo")));
                assert_eq!(
                    provider.host_role,
                    if role == "user" {
                        HostRole::User
                    } else {
                        HostRole::Gateway
                    }
                );
                assert!(provider.initialized);
            }
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("parent");
        let explicit = root.path().join("explicit");
        let xdg = root.path().join("child-xdg");
        let home = root.path().join("child-home");
        for selected in [&parent, &explicit, &xdg.join("elastos")] {
            fs::create_dir_all(selected.join("bin")).unwrap();
            fs::create_dir_all(selected.join("ipfs-repo")).unwrap();
            fs::write(
                selected.join("bin/kubo"),
                b"fixture; Init does not execute Kubo",
            )
            .unwrap();
            fs::write(selected.join("ipfs-repo/config"), b"{}\n").unwrap();
        }
        for (case, expected, managed_parent) in [
            ("managed-parent", parent.clone(), parent.clone()),
            ("explicit", explicit.clone(), parent.clone()),
            (
                "xdg",
                xdg.join("elastos"),
                root.path().join("absent-parent"),
            ),
        ] {
            let mut child = Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "tests::runtime_role_init_preserves_native_environment_roots",
                    "--nocapture",
                ])
                .env_clear()
                .env("HOME", &home)
                .env("XDG_DATA_HOME", &xdg)
                .env("ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR", &managed_parent)
                .env("ISSUE89_INIT_EXPECTED_ROOT", &expected);
            if case == "explicit" {
                child.env("ELASTOS_DATA_DIR", &explicit);
            }
            let result = child.output().unwrap();
            assert!(
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("1 passed; 0 failed"),
                "{case}: {}\n{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }

    #[test]
    fn runtime_host_role_defaults_to_user_and_only_gateway_keeps_kubo() {
        for config in [
            serde_json::json!({}),
            serde_json::json!({"extra":null}),
            serde_json::json!({"extra":{"runtime_host_role":"user", "keep_alive":true}}),
        ] {
            assert_eq!(HostRole::from_init(&config), Ok(HostRole::User));
        }
        assert_eq!(
            HostRole::from_init(&serde_json::json!({"extra":{"runtime_host_role":"gateway"}})),
            Ok(HostRole::Gateway)
        );
        let limit = IDLE_TIMEOUT_SECS;
        assert!(!HostRole::User.idle_stop_due(100, 100 + limit));
        assert!(HostRole::User.idle_stop_due(100, 101 + limit));
        assert!(!HostRole::User.idle_stop_due(100 + limit, 100));
        assert!(!HostRole::Gateway.idle_stop_due(0, u64::MAX));
        for role in [
            serde_json::Value::Null,
            serde_json::json!(true),
            serde_json::json!(600),
            serde_json::json!("Gateway"),
            serde_json::json!("publisher"),
            serde_json::json!("gateway "),
        ] {
            assert!(
                HostRole::from_init(&serde_json::json!({"extra":{"runtime_host_role":role}}))
                    .is_err()
            );
        }
        assert!(HostRole::from_init(&serde_json::json!({"runtime_host_role":"gateway"})).is_err());
    }

    #[test]
    fn runtime_init_refuses_role_or_root_changes_without_mutation() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        for role in ["user", "gateway"] {
            let mut provider = IpfsProvider::new();
            let config =
                serde_json::json!({"base_path":root.path(), "extra":{"runtime_host_role":role}});
            assert!(matches!(provider.init(config.clone()), Response::Ok { .. }));
            assert!(matches!(provider.init(config.clone()), Response::Ok { .. }));
            let bound_role = provider.host_role;
            for change in [
                serde_json::json!({"base_path":other.path(), "extra":{"runtime_host_role":role}}),
                serde_json::json!({"base_path":root.path(), "extra":{"runtime_host_role":if role=="user" {"gateway"} else {"user"}}}),
            ] {
                assert!(matches!(provider.init(change), Response::Error { .. }));
                assert_eq!(provider.host_role, bound_role);
                assert_eq!(provider.data_dir, root.path());
                assert_eq!(provider.repo_dir, root.path().join("ipfs-repo"));
                assert_eq!(provider.runtime.wire_state(), KuboState::Cold);
            }
        }
        let mut provider = IpfsProvider::new();
        let previous = provider.data_dir.clone();
        assert!(matches!(
            provider.init(serde_json::json!({"base_path":root.path(),
            "extra":{"runtime_host_role":true}})),
            Response::Error { .. }
        ));
        assert_eq!(provider.data_dir, previous);
        assert!(!provider.initialized);
        assert_eq!(provider.host_role, HostRole::User);
    }

    #[test]
    fn test_ensure_started_request_deserialization() {
        let json = r#"{"op":"ensure_started"}"#;
        let req: Request = serde_json::from_str(json).expect("Should parse ensure_started");
        assert!(matches!(req, Request::EnsureStarted { .. }));

        let with_metadata = r#"{"op":"ensure_started","_runtime_invocation":{"caller":"host"}}"#;
        let req: Request =
            serde_json::from_str(with_metadata).expect("Should parse runtime envelope");
        assert!(matches!(req, Request::EnsureStarted { .. }));
    }

    #[test]
    fn test_ensure_started_rejects_unknown_fields() {
        let json = r#"{"op":"ensure_started","admin":true}"#;
        let err = serde_json::from_str::<Request>(json).expect_err("Should reject unknown fields");
        assert!(err.to_string().contains("unknown field `admin`"));
    }

    #[test]
    fn test_init_ignores_peering_for_the_offline_store() {
        let tmp = tempfile::tempdir().unwrap();
        let mut provider = IpfsProvider::new();
        let response = provider.init(serde_json::json!({
            "base_path": tmp.path().to_string_lossy(),
            "extra": {"peering": [{"id": "12D3KooWAlpha", "addrs": []}]}
        }));
        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        assert!(provider.initialized);
    }

    #[test]
    fn kubo_beside_the_provider_is_the_one_runtime_checked() {
        let dir = tempfile::tempdir().unwrap();
        let provider = dir.path().join("provider");
        assert_eq!(kubo_beside(Some(provider.clone())), None);
        let kubo = dir.path().join("kubo");
        fs::write(&kubo, b"checked").unwrap();
        assert_eq!(kubo_beside(Some(provider)), Some(kubo));
        // The override comes after it, and PATH is not searched.
        let source = include_str!("main.rs");
        let body = &source[source.find("\nfn find_kubo_binary(").unwrap()..];
        let body = &body[..body.find("\n}\n").unwrap()];
        let at = |needle: &str| body.find(needle).unwrap();
        assert!(at("kubo_beside(") < at("ELASTOS_IPFS_KUBO_PATH"));
        assert!(!body.contains("which") && !body.contains("\"PATH\""));
    }

    #[test]
    fn test_find_kubo_binary_uses_managed_runtime_bin_dir() {
        let data_dir = tempfile::tempdir().unwrap();
        let shared_bin = tempfile::tempdir().unwrap();
        fs::write(shared_bin.path().join("kubo"), b"test").unwrap();
        std::env::set_var("ELASTOS_CAPSULE_BIN_DIR", shared_bin.path());

        let kubo = find_kubo_binary(data_dir.path());

        std::env::remove_var("ELASTOS_CAPSULE_BIN_DIR");
        assert_eq!(kubo, Some(shared_bin.path().join("kubo")));
    }

    #[test]
    fn test_response_serialization() {
        let ok = Response::ok(serde_json::json!({"cid": "QmTest"}));
        let json = serde_json::to_string(&ok).unwrap();
        assert!(json.contains("\"status\":\"ok\""));
        assert!(json.contains("\"cid\":\"QmTest\""));

        let err = Response::error("test_code", "test message");
        let json = serde_json::to_string(&err).unwrap();
        assert!(json.contains("\"status\":\"error\""));
        assert!(json.contains("\"code\":\"test_code\""));
    }

    #[test]
    fn test_parse_add_response_single() {
        let body = r#"{"Name":"file.txt","Hash":"QmTest123","Size":"42"}"#;
        let cid = parse_add_response(body).unwrap();
        assert_eq!(cid, "QmTest123");
    }

    #[test]
    fn test_parse_add_response_ndjson_directory() {
        let body = r#"{"Name":"file.txt","Hash":"QmFile","Size":"42"}
{"Name":"","Hash":"QmRoot","Size":"100"}"#;
        let cid = parse_add_response(body).unwrap();
        assert_eq!(cid, "QmRoot");
    }

    #[test]
    fn test_validate_dest_path_rejects_relative() {
        let data_dir = data_dir();
        let result = validate_dest_path(&data_dir, Path::new("relative/path"));
        assert!(result.is_err());
    }

    #[test]
    fn test_validate_dest_path_refuses_dot_components_on_written_path() {
        let data_dir = tempfile::tempdir().unwrap();
        // The allowed temp root is canonicalized inside validate_dest_path, so
        // build the destination from the canonical form too.
        let tmp = std::env::temp_dir().canonicalize().unwrap();
        let escape_root = tmp
            .parent()
            .unwrap()
            .join(format!("ipfs-dest-outside-{}", std::process::id()));
        assert!(!escape_root.exists());
        let dest = tmp
            .join("missing")
            .join("..")
            .join("..")
            .join(escape_root.file_name().unwrap())
            .join("file");
        // Destinations outside the allowed roots are refused.
        assert!(!dest.parent().unwrap().exists());
        assert!(validate_dest_path(data_dir.path(), &dest).is_err());
        // Destination components require a canonical spelling inside the root.
        let inside = data_dir.path().join("new").join("..").join("file");
        assert!(validate_dest_path(data_dir.path(), &inside).is_err());
        assert!(validate_dest_path(data_dir.path(), &data_dir.path().join("./file")).is_err());
        assert!(validate_dest_path(data_dir.path(), &data_dir.path().join("file")).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn test_validate_dest_path_refuses_linked_destinations() {
        use std::os::unix::fs::symlink;

        let data_dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = data_dir.path().join("link");
        symlink(outside.path(), &link).unwrap();
        assert!(validate_dest_path(data_dir.path(), &link.join("..").join("file")).is_err());

        let dangling = data_dir.path().join("dangling");
        symlink(outside.path().join("missing"), &dangling).unwrap();
        assert!(validate_dest_path(data_dir.path(), &dangling).is_err());
        assert!(validate_dest_path(data_dir.path(), &dangling.join("file")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn provider_request_refuses_unsafe_destinations_before_kubo_access() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        symlink(outside.path(), root.path().join("link")).unwrap();
        symlink(outside.path().join("missing"), root.path().join("dangling")).unwrap();
        let mut provider = bounded_cat_fixture_provider(root.path(), 0);
        let paths = [
            root.path().join("link/../file"),
            root.path().join("dangling"),
            root.path().join("dangling/file"),
            root.path().join("./file"),
        ];
        for dest in paths {
            for op in ["cat_to_path", "download_directory"] {
                let request = serde_json::json!({
                    "op": op, "cid": "fixture-cid", "dest": dest,
                });
                let response = provider.handle(serde_json::from_value(request).unwrap());
                assert!(
                    matches!(response, Response::Error { code, .. } if code == "invalid_dest"),
                    "{op} {}",
                    dest.display()
                );
            }
        }
        assert!(provider.runtime.child_pid().is_none());
    }

    #[test]
    fn dest_cat_to_path_uses_offline_local_cat_without_prefetch() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("weights.gguf");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let backend = std::thread::spawn(move || {
            let mut socket = accept_bounded_fixture(&listener);
            let headers = read_bounded_fixture_headers(&mut socket);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\nGGUF")
                .unwrap();
            drop(socket);
            assert!(
                matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock),
                "dest cat must not pin, prefetch or retry"
            );
            headers
        });
        let mut provider = serving_fixture_provider(root.path(), port);
        let response = provider.handle(
            parse_request(
                &serde_json::json!({
                    "op": "cat_to_path",
                    "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                    "path": "weights.gguf",
                    "dest": dest.to_string_lossy(),
                })
                .to_string(),
            )
            .unwrap(),
        );
        let headers = backend.join().unwrap();
        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        assert!(headers.starts_with("POST /api/v0/cat?"));
        assert!(headers.contains("offline=true"));
        assert!(!headers.contains("/api/v0/pin/add"));
        assert_eq!(std::fs::read(&dest).unwrap(), b"GGUF");
    }

    /// Port, stop flag and serving thread of `kubo_serving_all`.
    type ServingKubo = (
        u16,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<(Vec<String>, u64)>,
    );

    /// A Kubo double that serves every request with `answer` until the
    /// caller sets the returned stop flag. The thread returns each request's
    /// first line and the body bytes the answers managed to send.
    fn kubo_serving_all<F>(answer: F) -> ServingKubo
    where
        F: Fn(&str, &mut std::net::TcpStream) -> u64 + Send + 'static,
    {
        use std::sync::atomic::Ordering;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = stop.clone();
        let serving = std::thread::spawn(move || {
            let mut requests = Vec::new();
            let mut sent = 0;
            while !stopped.load(Ordering::SeqCst) {
                match accept_kubo_request(&listener) {
                    Ok((mut socket, _)) => {
                        let headers = read_bounded_fixture_headers(&mut socket);
                        requests.push(headers.lines().next().unwrap_or_default().to_string());
                        socket
                            .set_write_timeout(Some(Duration::from_secs(10)))
                            .unwrap();
                        sent += answer(&headers, &mut socket);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(e) => panic!("fixture accept failed: {e}"),
                }
            }
            (requests, sent)
        });
        (port, stop, serving)
    }

    fn whole_bounded_cat(provider: &mut IpfsProvider, whole_max_bytes: u64) -> Response {
        provider.handle(
            serde_json::from_value(serde_json::json!({
                "op": "cat",
                "cid": "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku",
                "path": "index.html",
                "whole_max_bytes": whole_max_bytes,
            }))
            .unwrap(),
        )
    }

    #[test]
    fn whole_bounded_cat_miss_reads_only_the_local_repo() {
        let root = tempfile::tempdir().unwrap();
        let (port, stop, backend) = kubo_serving_all(|_, socket| {
            let body =
                br#"{"Message":"block was not found locally (offline)","Code":0,"Type":"error"}"#;
            let head = format!(
                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(head.as_bytes());
            let _ = socket.write_all(body);
            0
        });
        let mut provider = serving_fixture_provider(root.path(), port);
        let started = Instant::now();
        let response = whole_bounded_cat(&mut provider, 1024 * 1024);
        let elapsed = started.elapsed();
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let (requests, _) = backend.join().unwrap();
        assert!(
            matches!(&response, Response::Error { code, .. } if code == "cat_failed"),
            "{response:?}"
        );
        assert!(!requests.is_empty());
        for request in &requests {
            assert!(
                request.starts_with("POST /api/v0/cat?") && request.contains("offline=true"),
                "a whole-bounded read only reads the local repo: {requests:?}"
            );
        }
        assert!(elapsed < BOUNDED_READ_TIMEOUT, "{elapsed:?}");
    }

    /// Answers the local-repo probe with one byte, as Kubo does for a hit.
    fn answer_local_probe(headers: &str, socket: &mut std::net::TcpStream) -> bool {
        if !headers.contains("length=1") {
            return false;
        }
        let _ =
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n<");
        true
    }

    #[test]
    fn whole_bounded_cat_hit_returns_the_local_bytes() {
        let root = tempfile::tempdir().unwrap();
        let (port, stop, backend) = kubo_serving_all(|headers, socket| {
            if !answer_local_probe(headers, socket) {
                let _ = socket.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 15\r\nConnection: close\r\n\r\n<html>hi</html>",
                );
            }
            0
        });
        let mut provider = serving_fixture_provider(root.path(), port);
        let response = whole_bounded_cat(&mut provider, 1024);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let (requests, _) = backend.join().unwrap();
        let Response::Ok { data: Some(data) } = &response else {
            panic!("local hit failed: {response:?}")
        };
        assert_eq!(data["data"], BASE64.encode(b"<html>hi</html>"));
        assert_eq!(requests.len(), 2, "{requests:?}");
        let (probe, read) = (&requests[0], &requests[1]);
        assert!(probe.starts_with("POST /api/v0/cat?") && read.starts_with("POST /api/v0/cat?"));
        assert!(
            probe.contains("offline=true&timeout=100ms&length=1"),
            "{probe}"
        );
        assert!(read.contains("offline=true&timeout=60s") && !read.contains("length="));
    }

    #[test]
    fn whole_bounded_cat_hit_past_its_limit_is_refused_while_reading() {
        let root = tempfile::tempdir().unwrap();
        let limit = 100 * 1024 * 1024;
        // One answer of three times the limit, with no declared length.
        let (port, stop, backend) = kubo_serving_all(move |headers, socket| {
            if answer_local_probe(headers, socket)
                || socket
                    .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                    .is_err()
            {
                return 0;
            }
            write_body(socket, 3 * limit, |_| b'a')
        });
        let mut provider = serving_fixture_provider(root.path(), port);
        let response = whole_bounded_cat(&mut provider, limit);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let (requests, sent) = backend.join().unwrap();
        match &response {
            Response::Error { code, message } => {
                assert_eq!(code, "cat_failed");
                assert_eq!(
                    message,
                    &format!("{WHOLE_CONTENT_TOO_LARGE} of {limit} bytes")
                );
            }
            Response::Ok { .. } => panic!("content past the limit was returned"),
        }
        assert!(
            sent < 2 * limit,
            "the provider read on past the limit ({sent} bytes sent)"
        );
        assert_eq!(
            requests.len(),
            2,
            "a refused read is not repeated: {requests:?}"
        );
        assert!(requests.iter().all(|r| r.contains("offline=true")));
    }

    #[test]
    fn stored_copy_checks_ownership_and_bounds_before_unpinning() {
        let id = "a".repeat(32);
        let edge = format!(r#"{{"Ref":"root:{id}:file","Err":""}}"#);
        let extra = (0..33)
            .map(|i| format!(r#"{{"Ref":"file::chunk{i}","Err":""}}"#))
            .collect::<Vec<_>>()
            .join("\n");
        let chunks = format!(
            r#"{edge}
{{"Ref":"file::chunk0","Err":""}}
{{"Ref":"file::chunk1","Err":""}}"#
        );
        let cases = [
            edge.replace(&id, &"b".repeat(32)),
            edge.replace("file", "other"),
            format!("{edge}\n{extra}"),
            format!("{edge:16385}"),
            edge.replace(&id, &id.to_uppercase()),
            format!("{edge}\ninvalid"),
        ];
        let invalid = cases.iter().map(|graph| (graph, false, false));
        for (graph, shared, pinned) in invalid.chain([
            (&edge, false, false),
            (&chunks, false, false),
            (&chunks, true, false),
            (&chunks, false, true),
        ]) {
            let graph = graph.to_owned();
            let multi = graph == chunks;
            let valid = graph == edge || multi;
            let keys = match (shared, multi) {
                (true, _) => "root",
                (_, true) => "chunk0&arg=chunk1&arg=file&arg=root",
                _ => "file&arg=root",
            };
            let server = canned_kubo_with(accept_kubo_request, move |line| {
                let body = if line.contains("/refs?") {
                    graph.as_str()
                } else if line.contains("/pin/rm?arg=root") {
                    r#"{"Pins":["root"]}"#
                } else if shared {
                    r#"{"Hash":"root"}"#
                } else if pinned {
                    r#"{"Hash":"root"}
{"Hash":"file","Error":"pinned via other"}
{"Hash":"chunk0","Error":"pinned via other"}
{"Hash":"chunk1","Error":"pinned via other"}"#
                } else if multi {
                    r#"{"Hash":"root"}
{"Hash":"file"}
{"Hash":"chunk0"}
{"Hash":"chunk1"}"#
                } else {
                    "{\"Hash\":\"root\"}\n{\"Hash\":\"file\"}"
                };
                now_answer("200 OK", body)
            });
            let dir = tempfile::tempdir().unwrap();
            let mut store = serving_fixture_provider(dir.path(), server.port);
            let answer = store.handle(request(
                serde_json::json!({"op":"runtime_remove_stored_copy",
                "root":"root","cid":"file","id":id,"shared":shared}),
            ));
            let calls = server.finish();
            if valid {
                let result = serde_json::to_value(answer).unwrap();
                assert_eq!(result["data"], !shared && !pinned);
                let expected = format!("POST /api/v0/block/rm?arg={keys} ");
                assert!(calls[2].0.starts_with(&expected));
            } else {
                assert_eq!(error_code(&answer), "copy_unconfirmed");
                assert_eq!(calls.len(), 1);
            }
        }
    }

    #[test]
    fn stored_copy_rejects_invalid_arguments_without_contacting_storage() {
        let id = "a".repeat(32);
        let dir = tempfile::tempdir().unwrap();
        let server = canned_kubo(|_| now_answer("200 OK", "{}"));
        let mut store = bounded_cat_fixture_provider(dir.path(), server.port);
        for (root, cid, token) in [
            ("root?", "file", id.as_str()),
            ("root", "file#", &id),
            ("root", "root", &id),
            ("root", "file", &id[..31]),
            ("root", "file", &"b".repeat(33)),
            ("root", "file", &"g".repeat(32)),
        ] {
            let result = store.handle(request(
                serde_json::json!({"op":"runtime_remove_stored_copy",
                "root":root, "cid":cid, "id":token, "shared":false}),
            ));
            assert_eq!(error_code(&result), "copy_unconfirmed");
        }
        assert!(server.finish().is_empty());
    }

    /// Home stopped before the store answered, so it knows only the name it
    /// gave the copy. A pin whose name merely contains that one is not it.
    #[test]
    fn stored_copy_without_a_known_place_is_found_by_its_pin_name() {
        let id = "a".repeat(32);
        let named = format!(
            r#"{{"Keys":{{"other":{{"Type":"recursive","Name":"x{id}"}},"root":{{"Type":"recursive","Name":"{id}"}}}}}}"#
        );
        let another = format!(r#"{{"Keys":{{"other":{{"Type":"recursive","Name":"x{id}"}}}}}}"#);
        for (pins, calls, deleted) in [
            (named, 4, true),
            (another, 1, false),
            ("{}".into(), 1, false),
        ] {
            let edge = format!(r#"{{"Ref":"root:{id}:file","Err":""}}"#);
            let server = canned_kubo_with(accept_kubo_request, move |line| {
                if line.contains("/pin/ls?") {
                    now_answer("200 OK", &pins)
                } else if line.contains("/refs?arg=root&") {
                    now_answer("200 OK", &edge)
                } else if line.contains("/pin/rm?arg=root") {
                    now_answer("200 OK", r#"{"Pins":["root"]}"#)
                } else {
                    now_answer("200 OK", "{\"Hash\":\"root\"}\n{\"Hash\":\"file\"}")
                }
            });
            let dir = tempfile::tempdir().unwrap();
            let mut store = serving_fixture_provider(dir.path(), server.port);
            let result = store.handle(request(
                serde_json::json!({"op":"runtime_remove_stored_copy",
                "root":"", "cid":"", "id":id, "shared":false}),
            ));
            let asked = server.finish();
            assert_eq!(serde_json::to_value(result).unwrap()["data"], deleted);
            assert_eq!(asked.len(), calls);
            assert!(asked[0].0.contains(&format!("type=recursive&name={id}")));
        }
    }

    #[test]
    fn stored_copy_retry_requires_confirmed_unpin_and_a_complete_removal_reply() {
        let unpinned = r#"{"Pins":["root"]}"#;
        let absent = r#"{"Message":"not pinned or pinned indirectly"}"#;
        let removed = "{\"Hash\":\"root\"}\n{\"Hash\":\"file\"}";
        for (status, pins, blocks, calls, ok) in [
            ("200 OK", r#"{"Pins":["other"]}"#, removed, 2, false),
            ("500 Error", r#"{"Message":"timeout"}"#, removed, 2, false),
            ("500 Error", unpinned, removed, 2, false),
            ("200 OK", absent, removed, 2, false),
            ("503 Error", absent, removed, 2, false),
            ("500 Error", absent, removed, 3, true),
            ("200 OK", unpinned, r#"{"Hash":"root"}"#, 3, false),
            (
                "200 OK",
                unpinned,
                r#"{"Hash":"root"}
{"Hash":"file","Error":"disk full"}"#,
                3,
                false,
            ),
        ] {
            let id = "A".repeat(32);
            let edge = format!(r#"{{"Ref":"root:{id}:file","Err":""}}"#);
            let server = canned_kubo_with(accept_kubo_request, move |line| {
                if line.contains("/refs?") {
                    now_answer("200 OK", &edge)
                } else if line.contains("/pin/rm?") {
                    now_answer(status, pins)
                } else {
                    now_answer("200 OK", blocks)
                }
            });
            let dir = tempfile::tempdir().unwrap();
            let mut store = serving_fixture_provider(dir.path(), server.port);
            let result = store.handle(request(
                serde_json::json!({"op":"runtime_remove_stored_copy",
                "root":"root", "cid":"file", "id":id, "shared":false}),
            ));
            assert_eq!(server.finish().len(), calls);
            if ok {
                assert_eq!(serde_json::to_value(result).unwrap()["data"], true);
            } else {
                assert_eq!(error_code(&result), "copy_unconfirmed");
            }
        }
    }

    #[test]
    fn pin_status_accepts_indirect_only_for_local_reads() {
        use serde_json::{json, to_value};
        let lower = "bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";
        let upper = lower.to_ascii_uppercase();
        let mixed = upper.replacen('B', "b", 1);
        for (cid, key, kind, ok) in [
            (upper.as_str(), lower, "recursive", true),
            (&mixed, lower, "indirect through root", true),
            ("QmCase", "qmcase", "recursive", false),
            ("file", "file", "indirect through root", true),
            ("file", "other", "indirect through root", false),
            ("file", "file", "indirect through ", false),
            ("file", "file", "indirect through root?x#y", false),
            ("file", "file", "Indirect through root", false),
            ("file", "file", "direct", false),
            ("file", "file", "recursive", true),
        ] {
            let body = json!({"Keys":{(key):{"Type":kind}}}).to_string();
            let server =
                canned_kubo_with(accept_kubo_request, move |_| now_answer("200 OK", &body));
            let dir = tempfile::tempdir().unwrap();
            let mut store = serving_fixture_provider(dir.path(), server.port);
            let ask = json!({"op":"pin_status", "cid":cid, "include_indirect":true});
            let result = to_value(store.handle(request(ask))).unwrap();
            let call = &server.finish()[0].0;
            assert!(call.contains("type=all") && call.contains("offline=true"));
            if ok {
                assert_eq!(result["data"]["pinned"], true);
            } else {
                assert_eq!(result["code"], "pin_status_failed");
            }
        }
    }

    #[cfg(feature = "kubo-integration")]
    #[test]
    fn stored_copy_real_repository_preserves_other_pins_then_frees_the_bytes() {
        use serde_json::{json, to_value, Value};
        let binary = std::env::var_os("ELASTOS_TEST_KUBO").expect("ELASTOS_TEST_KUBO");
        let dir = tempfile::tempdir().unwrap();
        let mut store = cold_fixture_provider(dir.path());
        store.kubo_binary = Some(binary.into());
        let test = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // As many distinct dag-pb leaves as a 4 GiB model at 256 KiB per chunk.
            // Small chunks exercise the pin walk without storing a model in CI.
            // They go in before the store runs, which syncs each block file.
            let binary = store.kubo_binary.clone().unwrap();
            set_up_repo(&binary, &store.repo_dir).unwrap();
            let leaves = (0..16_384_u64).flat_map(|i| i.to_le_bytes().repeat(8));
            fs::write(dir.path().join("model"), leaves.collect::<Vec<u8>>()).unwrap();
            let added = Command::new(&binary)
                .args(["add", "-Q", "--pin=true", "--cid-version=0"])
                .args(["--raw-leaves=false", "--chunker=size-64"])
                .arg(dir.path().join("model"))
                .env("IPFS_PATH", &store.repo_dir)
                .output()
                .unwrap();
            assert!(added.status.success(), "{added:?}");
            let model_cid = String::from_utf8(added.stdout).unwrap().trim().to_owned();
            store.ensure_kubo().unwrap();
            let url = kubo_rpc_url(store.runtime.api_port(), "refs/local", &[]);
            // Compare raw block keys with the initial isolated repository.
            let limit = 2 * 1024 * 1024;
            let oversized = io::repeat(0).take(limit + 1);
            assert_eq!(
                read_whole_content(oversized, "refs/local", limit).unwrap_err(),
                format!("{WHOLE_CONTENT_TOO_LARGE} of {limit} bytes")
            );
            let local = || {
                let reply = ureq::post(&url)
                    .timeout(Duration::from_secs(5))
                    .call()
                    .unwrap();
                let body = read_whole_content(reply.into_reader(), "refs/local", limit).unwrap();
                let rows = serde_json::Deserializer::from_slice(&body).into_iter::<Value>();
                rows.map(|row| {
                    let row = row.unwrap();
                    assert_eq!(row["Err"], "");
                    row["Ref"].as_str().unwrap().to_owned()
                })
                .collect::<std::collections::BTreeSet<_>>()
            };
            let initial = local();
            assert!(initial.len() > 16_384);
            let payload_blocks = || {
                fs::read_dir(dir.path().join("ipfs-repo/blocks"))
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .filter(|path| path.is_dir())
                    .flat_map(|path| fs::read_dir(path).unwrap())
                    .map(|entry| fs::read(entry.unwrap().path()).unwrap())
                    .filter(|bytes| bytes.windows(64).any(|w| w == [5; 64]))
                    .count()
            };
            let payload = vec![5; 300_000];
            let bytes = BASE64.encode(&payload);
            let mut add = |id: &str| {
                let wire = json!({"op":"add_bytes","data":bytes,"filename":id,"wrap":true});
                let result = to_value(store.handle(request(wire))).unwrap();
                assert_eq!(result["status"], "ok", "{result}");
                result["data"].clone()
            };
            let (a, b, c) = ("a".repeat(32), "b".repeat(32), "c".repeat(32));
            let (first, second, third) = (add(&a), add(&b), add(&c));
            let cid = first["cid"].as_str().unwrap();
            assert_eq!(second["cid"], cid);
            assert_ne!(first["stored_root"], second["stored_root"]);
            assert_eq!(local().difference(&initial).count(), 6);
            assert_eq!(payload_blocks(), 2);
            let ask = json!({"op":"pin_status","cid":cid,"include_indirect":true});
            for (id, item, shared, remaining) in [
                (&a, &first, true, 5),
                (&b, &second, false, 4),
                (&c, &third, false, 0),
            ] {
                let deleted = remaining == 0;
                let start = Instant::now();
                let status = to_value(store.handle(request(ask.clone()))).unwrap();
                let lookup = start.elapsed();
                assert_eq!(status["data"]["pinned"], true);
                let remove = request(serde_json::json!({"op":"runtime_remove_stored_copy",
                    "root":item["stored_root"], "cid":cid,"id":id,"shared":shared}));
                let start = Instant::now();
                let result = serde_json::to_value(store.handle(remove)).unwrap();
                let release = start.elapsed();
                eprintln!(
                    "{} blocks, pin/ls {lookup:?}, release {release:?}",
                    initial.len()
                );
                assert!(lookup < Duration::from_secs(5) && release < Duration::from_secs(5));
                assert_eq!(result["data"], deleted, "{result}");
                assert_eq!(store.local_whole_bytes(cid, 300_000).is_ok(), !deleted);
                assert_eq!(local().difference(&initial).count(), remaining);
                assert_eq!(payload_blocks(), if deleted { 0 } else { 2 });
            }
            assert_eq!(local(), initial);
            // Another person receives the published file in Chat. Its own pin
            // keeps the exact bytes even after the last directory goes away.
            let root = first["stored_root"].as_str().unwrap();
            assert_eq!(
                store
                    .kubo_add_bytes(&payload, &a, true, true, None, None)
                    .unwrap()["stored_root"],
                root
            );
            assert_eq!(
                to_value(store.pin_status(cid)).unwrap()["data"]["pinned"],
                false
            );
            assert_eq!(error_code(&store.pin(cid)), "ok");
            assert_eq!(store.remove_stored_copy(root, cid, &a, false), Some(false));
            assert_eq!(store.local_whole_bytes(cid, 300_000).unwrap(), payload);
            assert_eq!(
                to_value(store.pin_status(cid)).unwrap()["data"]["pinned"],
                true
            );
            assert_eq!(error_code(&store.unpin(cid)), "ok");
            // Interrupt after pin/rm and retry with the same verified graph.
            let again = store
                .kubo_add_bytes(&payload, &a, true, true, None, None)
                .unwrap();
            assert_eq!(again["stored_root"], root);
            assert_eq!(error_code(&store.unpin(root)), "ok");
            assert_eq!(store.remove_stored_copy(root, cid, &a, false), Some(true));
            assert_eq!(local(), initial);
            // Home stopped before it learnt where the copy is.
            for (id, other) in [(&a, &b), (&b, &a)] {
                store
                    .kubo_add_bytes(&payload, id, true, true, None, None)
                    .unwrap();
                assert_eq!(store.remove_stored_copy("", "", other, false), Some(false));
                assert_ne!(local(), initial);
                assert_eq!(store.remove_stored_copy("", "", id, false), Some(true));
                assert_eq!(local(), initial);
            }
            assert_eq!(
                to_value(store.pin_status(&model_cid)).unwrap()["data"]["pinned"],
                true
            );
        }));
        stop_fixture_daemon(&mut store);
        test.unwrap();
    }

    #[test]
    fn pin_status_reads_the_local_pin_set_offline() {
        let root = tempfile::tempdir().unwrap();
        for (status, body, pinned) in [
            (
                "200 OK",
                r#"{"Keys":{"bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku":{"Type":"recursive","Name":""}}}"#,
                Some(true),
            ),
            ("200 OK", r#"{"Keys":{}}"#, None),
            (
                "500 Internal Server Error",
                r#"{"Message":"path 'bafy' is not pinned","Code":0,"Type":"error"}"#,
                Some(false),
            ),
            (
                "500 Internal Server Error",
                r#"{"Message":"context deadline exceeded","Code":0,"Type":"error"}"#,
                None,
            ),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let backend = std::thread::spawn(move || {
                let mut socket = accept_bounded_fixture(&listener);
                let headers = read_bounded_fixture_headers(&mut socket);
                socket.write_all(reply.as_bytes()).unwrap();
                headers
            });
            let mut provider = serving_fixture_provider(root.path(), port);
            let response = provider.handle(
                parse_request(
                    r#"{"op":"pin_status","cid":"bafkreihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku"}"#,
                )
                .unwrap(),
            );
            let headers = backend.join().unwrap();
            assert!(headers.starts_with("POST /api/v0/pin/ls?"), "{headers}");
            assert!(headers.contains("offline=true") && headers.contains("type=recursive"));
            match pinned {
                Some(pinned) => assert_eq!(
                    serde_json::to_value(&response).unwrap()["data"]["pinned"],
                    pinned,
                    "{response:?}"
                ),
                None => assert!(matches!(response, Response::Error { .. }), "{response:?}"),
            }
        }
    }

    #[test]
    fn copy_reader_to_path_writes_chunked_bytes() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("out.bin");
        let data: Vec<u8> = (0..200_000).map(|i| (i % 251) as u8).collect();
        let written = copy_reader_to_path(std::io::Cursor::new(data.clone()), &dest).unwrap();
        assert_eq!(written, data.len() as u64);
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        assert!(!dest.with_extension("bin.elastos-part").exists());
    }

    #[test]
    fn a_copy_leaves_a_partial_file_of_somebody_else_alone() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("out");
        let other = root.path().join("out.part");
        fs::write(&other, b"keep").unwrap();
        assert_eq!(copy_reader_to_path(&b"new"[..], &dest), Ok(3));
        assert_eq!(fs::read(other).unwrap(), b"keep");
        assert_eq!(fs::read(dest).unwrap(), b"new");
    }

    #[test]
    #[cfg(unix)]
    fn a_copy_begins_anew_what_a_stopped_helper_left_and_never_what_still_runs() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("out");
        let names = || {
            let found = fs::read_dir(root.path()).unwrap();
            let mut all: Vec<_> = found.map(|one| one.unwrap().file_name()).collect();
            all.sort();
            all
        };
        // The computer went off in the middle: the file is there, and nobody holds it.
        let (part, stopped) = startup_lock::open_partial(&dest).unwrap();
        fs::write(&part, b"half of something longer").unwrap();
        drop(stopped);
        assert_eq!(copy_reader_to_path(&b"whole"[..], &dest), Ok(5));
        assert_eq!(fs::read(&dest).unwrap(), b"whole");
        assert_eq!(names(), ["out"]);

        // Another helper copies to the same place just now.
        let (part, running) = startup_lock::open_partial(&dest).unwrap();
        fs::write(&part, b"theirs").unwrap();
        assert!(copy_reader_to_path(&b"second"[..], &dest).is_err());
        assert_eq!(fs::read(&part).unwrap(), b"theirs");
        assert_eq!(fs::read(&dest).unwrap(), b"whole");
        // It gets its final name while somebody else has just opened it: that is no partial file any more.
        assert!(startup_lock::still_named(&running, &part));
        fs::rename(&part, &dest).unwrap();
        assert!(!startup_lock::still_named(&running, &part));
    }

    #[test]
    #[cfg(unix)]
    fn a_copy_that_begins_anew_empties_the_file_it_holds_and_no_other() {
        let root = tempfile::tempdir().unwrap();
        let (part, held) = startup_lock::open_partial(&root.path().join("out")).unwrap();
        fs::write(&part, b"half").unwrap();
        // Something else has the name before the copy begins.
        let moved = root.path().join("moved");
        fs::rename(&part, &moved).unwrap();
        fs::write(&part, b"somebody else's").unwrap();
        startup_lock::begin_anew(&held).unwrap();
        assert_eq!(fs::read(&moved).unwrap(), b"");
        assert_eq!(fs::read(&part).unwrap(), b"somebody else's");
    }

    /// Another file gets the name of the partial one in the middle of a copy. It
    /// keeps its bytes, and nobody takes it for the copy.
    #[test]
    #[cfg(unix)]
    fn a_file_that_takes_the_place_of_a_copy_is_neither_handed_out_nor_deleted() {
        struct Swaps<'a>(&'a Path, &'a Path, &'a [u8], bool);
        impl Read for Swaps<'_> {
            fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
                if self.0.exists() {
                    fs::rename(self.0, self.1)?;
                }
                match self.3 && self.2.is_empty() {
                    true => Err(std::io::Error::other("the way ended")),
                    false => self.2.read(into),
                }
            }
        }
        let root = tempfile::tempdir().unwrap();
        let (dest, other) = (root.path().join("out"), root.path().join("other"));
        let (part, held) = startup_lock::open_partial(&dest).unwrap();
        drop(held);
        for breaks in [false, true] {
            fs::write(&other, b"theirs").unwrap();
            let copy = Swaps(&other, &part, b"whole", breaks);
            let failed = copy_reader_to_path(copy, &dest).unwrap_err();
            assert_eq!(failed.contains("another file has its place"), !breaks);
            assert!(!dest.exists());
            assert_eq!(fs::read(&part).unwrap(), b"theirs");
        }
    }

    #[test]
    fn managed_home_content_attaches_to_existing_parent_repo() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("gateway");
        let child = root.path().join("child-xdg");
        std::fs::create_dir_all(parent.join("ipfs-repo")).unwrap();
        std::fs::write(parent.join("ipfs-repo").join("config"), b"{}\n").unwrap();
        let selected = select_data_dir(DataDirChoice {
            explicit: None,
            parent_content_repo: Some(&parent),
            xdg_data_home: Some(child.to_str().unwrap()),
            home: Some(root.path()),
        });
        assert_eq!(selected, parent);
    }

    #[test]
    fn explicit_data_dir_overrides_parent_content_repo() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("gateway");
        let explicit = root.path().join("explicit");
        std::fs::create_dir_all(parent.join("ipfs-repo")).unwrap();
        std::fs::write(parent.join("ipfs-repo").join("config"), b"{}\n").unwrap();
        let selected = select_data_dir(DataDirChoice {
            explicit: Some(explicit.to_str().unwrap()),
            parent_content_repo: Some(&parent),
            xdg_data_home: Some(root.path().join("xdg").to_str().unwrap()),
            home: Some(root.path()),
        });
        assert_eq!(selected, explicit);
    }

    #[test]
    fn absent_parent_repo_keeps_the_child_data_dir() {
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("gateway");
        let child = root.path().join("child-xdg");
        std::fs::create_dir_all(&parent).unwrap();
        let selected = select_data_dir(DataDirChoice {
            explicit: None,
            parent_content_repo: Some(&parent),
            xdg_data_home: Some(child.to_str().unwrap()),
            home: Some(root.path()),
        });
        assert_eq!(selected, child.join("elastos"));
    }

    #[test]
    fn test_validate_source_path_rejects_relative() {
        let data_dir = data_dir();
        let result = validate_source_path(&data_dir, Path::new("relative/file"));
        assert!(result.is_err());
    }

    #[test]
    fn test_validate_source_path_rejects_outside_roots() {
        let data_dir = data_dir();
        let result = validate_source_path(&data_dir, Path::new("/etc/passwd"));
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("must be under"));
    }

    #[test]
    fn test_validate_source_path_allows_tmp() {
        let data_dir = data_dir();
        let tmp = std::env::temp_dir().join("elastos-test-file");
        let result = validate_source_path(&data_dir, &tmp);
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn test_validate_source_path_allows_data_dir() {
        let data_dir = data_dir();
        let path = data_dir.join("some-file.bin");
        let result = validate_source_path(&data_dir, &path);
        assert!(result.is_ok());
    }

    #[test]
    fn test_guess_mime() {
        assert_eq!(guess_mime("test.html"), "text/html");
        assert_eq!(guess_mime("test.json"), "application/json");
        assert_eq!(guess_mime("test.wasm"), "application/wasm");
        assert_eq!(guess_mime("test.bin"), "application/octet-stream");
    }

    #[test]
    fn method_examples_ipfs() {
        for op in [
            "add_bytes",
            "add_path",
            "add_directory",
            "cat",
            "cat_to_path",
            "get_bytes",
            "ls",
            "download_directory",
            "pin",
            "unpin",
            "ensure_started",
        ] {
            method_examples::check("ipfs-provider", op, |mut input| {
                input["op"] = op.into();
                serde_json::from_value::<Request>(input).is_ok()
            });
        }
        let dir = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(dir.path());
        for (op, request) in [("status", Request::Status), ("health", Request::Health)] {
            let Response::Ok { data: Some(data) } = provider.handle(request) else {
                panic!("{op} failed")
            };
            assert_eq!(data["state"], "cold");
            method_examples::check_output(&format!("ipfs-provider/{op}"), &[data]);
        }
        let reply = serde_json::to_value(Response::ok_empty()).unwrap();
        assert_eq!(reply, serde_json::json!({"status":"ok"}));
        for op in ["cat_to_path", "pin", "unpin"] {
            method_examples::check_output(
                &format!("ipfs-provider/{op}"),
                std::slice::from_ref(&reply["data"]),
            );
        }
    }

    #[test]
    fn test_status_cold() {
        let mut provider = IpfsProvider::new();
        let resp = provider.handle(Request::Status);
        match resp {
            Response::Ok { data: Some(d) } => {
                assert_eq!(d["state"], "cold");
            }
            other => panic!("Expected Ok, got {:?}", other),
        }
    }

    #[test]
    fn test_health_cold() {
        let mut provider = IpfsProvider::new();
        let resp = provider.handle(Request::Health);
        match resp {
            Response::Ok { data: Some(d) } => {
                assert_eq!(d["healthy"], false);
                assert_eq!(d["state"], "cold");
            }
            other => panic!("Expected Ok, got {:?}", other),
        }
    }

    #[test]
    fn test_shutdown_no_kubo() {
        let mut provider = IpfsProvider::new();
        let resp = provider.handle(Request::Shutdown);
        match resp {
            Response::Ok { data: Some(d) } => {
                assert!(d["message"].as_str().unwrap().contains("shutting down"));
            }
            other => panic!("Expected Ok, got {:?}", other),
        }
    }

    #[test]
    fn status_waits_for_a_sibling_to_finish_stopping() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        let stop = sharing::stopping(root.path(), Instant::now()).unwrap();
        let start = Instant::now();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(stop);
        });
        let response = provider.handle(Request::Status);
        let elapsed = start.elapsed();
        release.join().unwrap();
        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        assert!(elapsed >= Duration::from_millis(100), "{elapsed:?}");
    }

    #[test]
    fn a_stop_timeout_keeps_the_private_preparation_error() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        let _stop = sharing::stopping(root.path(), Instant::now()).unwrap();
        let start = Instant::now();
        let response = provider.handle(Request::RuntimePrepareBackend {});
        assert_eq!(error_code(&response), "preparation_unavailable");
        assert!(
            (KUBO_STOP_TIMEOUT..KUBO_STOP_TIMEOUT + Duration::from_secs(1))
                .contains(&start.elapsed())
        );
    }

    #[cfg(unix)]
    fn shared_fixture(root: &Path) -> (IpfsProvider, IpfsProvider) {
        shared_fixture_with(root, kubo_fixture(root))
    }

    #[cfg(unix)]
    fn shared_fixture_with(root: &Path, binary: PathBuf) -> (IpfsProvider, IpfsProvider) {
        let mut owner = cold_fixture_provider(root);
        let mut borrower = cold_fixture_provider(root);
        owner.kubo_binary = Some(binary.clone());
        borrower.kubo_binary = Some(binary);
        let repo = owner.repo_dir.clone();
        let api = std::thread::spawn(move || {
            let listener = fixture_listener(&repo);
            // The owner's health check and the borrower's repo check.
            for _ in 0..2 {
                answer_shared_identity(&listener);
            }
        });
        owner.ensure_kubo().unwrap();
        borrower.ensure_kubo().unwrap();
        api.join().unwrap();
        assert!(owner.runtime.child_pid().is_some());
        assert!(borrower.runtime.child_pid().is_none());
        assert_eq!(owner.runtime.api_port(), borrower.runtime.api_port());
        (owner, borrower)
    }

    #[cfg(unix)]
    fn answer_shared_identity(listener: &std::net::TcpListener) {
        let mut socket = accept_in_time(|| listener.accept());
        assert!(read_bounded_fixture_headers(&mut socket).starts_with("POST /api/v0/id"));
        let body = r#"{"ID":"fixture-peer"}"#;
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn shutdown_ends_the_engine_it_started_and_leaves_a_borrowed_one() {
        let root = tempfile::tempdir().unwrap();
        let (mut owner, mut borrower) = shared_fixture(root.path());
        let own = owner.runtime.child_pid().unwrap();
        let mut before = read_coord_file(root.path()).unwrap();
        assert_eq!(before.kubo_pid, own);
        before.last_used = 1;
        write_coord_file(root.path(), &before);
        let response = borrower.handle(Request::Shutdown);
        let running = matches!(owner.runtime.child_mut().unwrap().try_wait(), Ok(None));
        let after = read_coord_file(root.path());
        let ended = owner.handle(Request::Shutdown);
        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        assert!(running, "the borrower ended another provider's engine");
        assert_eq!(after, Some(before));
        assert!(matches!(ended, Response::Ok { .. }), "{ended:?}");
        assert!(was_waited_for(own), "the engine still runs");
        assert!(read_coord_file(root.path()).is_none());
    }

    #[test]
    #[cfg(unix)]
    fn a_shared_read_keeps_the_engine_until_the_last_byte() {
        let root = tempfile::tempdir().unwrap();
        let (mut owner, mut borrower) =
            shared_fixture_with(root.path(), kubo_fixture_ignoring_term(root.path()));
        let listener = listen_on_let_go(owner.runtime.api_port());
        listener.set_nonblocking(true).unwrap();
        let reading = std::thread::spawn(move || {
            borrower.handle(serde_json::from_value(bounded_cat_fixture_request()).unwrap())
        });
        answer_shared_identity(&listener);
        let mut socket = accept_in_time(|| listener.accept());
        assert!(read_bounded_fixture_headers(&mut socket).starts_with("POST /api/v0/cat?"));
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n89")
            .unwrap();
        let mut idle = IdleRecord::new(HostRole::User);
        let mut coord = read_coord_file(root.path()).unwrap();
        stop_idle_kubo(&coord, root.path(), &mut idle);
        // Leave less than PUBLIC_TERM_WAIT for a daemon that ignores SIGTERM.
        let finish = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            socket.write_all(b"ab").unwrap();
        });
        let start = Instant::now();
        let ended = owner.handle(Request::Shutdown);
        let elapsed = start.elapsed();
        finish.join().unwrap();
        let read = reading.join().unwrap();
        if matches!(ended, Response::Error { .. }) {
            stop_fixture_daemon(&mut owner);
        }
        assert_eq!(
            idle.idle_stop_attempts, 0,
            "the engine could stop during the read"
        );
        assert!(matches!(read, Response::Ok { .. }), "{read:?}");
        assert!(matches!(ended, Response::Ok { .. }), "{ended:?}");
        assert!(
            elapsed >= PUBLIC_SHUTDOWN_BOUND - kubo_runtime::MIN_REAP_WAIT,
            "{elapsed:?}"
        );
        assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
        assert!(was_waited_for(coord.kubo_pid));
        let handover = fs::read(root.path().join("ipfs-coord/handover.json")).unwrap();
        let retired: CoordFile = serde_json::from_slice(&handover).unwrap();
        assert!(retired.last_used >= coord.last_used);
        coord.last_used = retired.last_used;
        assert_eq!(retired, coord);
        assert!(read_coord_file(root.path()).is_none());
    }

    /// Check before cleanup, including when the provider lost its Child handle.
    #[cfg(unix)]
    fn assert_fixture_reaped(pid: u32) {
        let waited = was_waited_for(pid);
        if !waited {
            if let Ok(exit) = elastos_common::process_identity::observe_exit(pid) {
                if exit.is_none() {
                    signal_pid(pid, libc::SIGKILL);
                }
                // SAFETY: only the fixture child just observed above.
                unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), 0) };
            }
        }
        assert!(waited, "the provider did not reap its fixture child");
    }

    #[test]
    #[cfg(unix)]
    fn finish_shutdown_reaps_even_when_the_activity_lock_cannot_open() {
        let root = tempfile::tempdir().unwrap();
        let mut owner = cold_fixture_provider(root.path());
        fs::create_dir(root.path().join("ipfs-coord/activity.lock")).unwrap();
        let child = Command::new("sleep").arg("60").spawn().unwrap();
        owner.runtime.restore_unreaped_child(child, None, None);
        assert_shutdown_finishes(owner);
    }

    #[test]
    #[cfg(unix)]
    fn finish_shutdown_releases_a_child_already_reaped_elsewhere() {
        use rustix::process::{waitpid, Pid, WaitOptions};

        for public in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let child = ended_and_unasked();
            // Reap outside Child so its wait has no cached status and returns ECHILD.
            assert!(waitpid(Some(Pid::from_child(&child)), WaitOptions::empty())
                .unwrap()
                .is_some());
            let mut owner = if public {
                let owner = public_fixture_provider(root.path());
                let path = public_coord_path(root.path());
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                let coord =
                    serde_json::json!({"mode":"public","pid":child.id(),"identity":"fixture"});
                fs::write(path, coord.to_string()).unwrap();
                owner
            } else {
                let owner = cold_fixture_provider(root.path());
                write_old_coord(root.path(), child.id(), 1);
                mark_coord_current(root.path());
                owner
            };
            owner.runtime.restore_unreaped_child(child, None, None);
            assert_shutdown_finishes(owner);
            assert!(!root.path().join("ipfs-coord/handover.json").exists());
            assert!(!public_coord_path(root.path()).exists());
        }
    }

    #[cfg(unix)]
    fn assert_shutdown_finishes(mut owner: IpfsProvider) {
        let pid = owner.runtime.child_pid().unwrap();
        let (send, done) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            owner.finish_shutdown(Instant::now() + PUBLIC_SHUTDOWN_BOUND);
            let _ = send.send(owner.runtime.wire_state());
        });
        let state = done.recv_timeout(Duration::from_secs(5));
        assert_fixture_reaped(pid);
        assert_eq!(state.unwrap(), KuboState::Cold);
        worker.join().unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn wire_shutdown_waits_only_once_for_an_active_reader() {
        for (input, closed) in [
            (r#"{"op":"shutdown"}"#, false),
            (r#"{"op":"shutdown"}"#, true),
            ("", false),
            ("bad input", true),
        ] {
            let root = tempfile::tempdir().unwrap();
            let (mut owner, _borrower) = shared_fixture(root.path());
            owner.host_role = HostRole::Gateway;
            let pid = owner.runtime.child_pid().unwrap();
            let read = sharing::using(root.path(), Instant::now()).unwrap();
            let mut output = Vec::new();
            let start = Instant::now();
            let reader = std::thread::spawn(move || {
                std::thread::sleep(PUBLIC_SHUTDOWN_BOUND);
                let alive = matches!(
                    elastos_common::process_identity::observe_exit(pid),
                    Ok(None)
                );
                drop(read);
                alive
            });
            if closed {
                serve(
                    &mut owner,
                    input.as_bytes(),
                    &mut ClosedOutput { fail_write: true },
                );
            } else {
                serve(&mut owner, input.as_bytes(), &mut output);
            }
            let elapsed = start.elapsed();
            let alive = reader.join().unwrap();
            assert_fixture_reaped(pid);
            assert!(alive, "the reader lost the engine");
            assert!(elapsed >= PUBLIC_SHUTDOWN_BOUND - kubo_runtime::MIN_REAP_WAIT);
            assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
            assert!(root.path().join("ipfs-coord/handover.json").is_file());
            if !closed && !input.is_empty() {
                let reply: serde_json::Value = serde_json::from_slice(&output).unwrap();
                assert_eq!(reply["code"], "stop_pending");
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn wire_shutdown_finishes_while_a_long_shared_copy_still_holds_the_guard() {
        let root = tempfile::tempdir().unwrap();
        let (mut owner, mut borrower) =
            shared_fixture_with(root.path(), kubo_fixture_ignoring_term(root.path()));
        let pid = owner.runtime.child_pid().unwrap();
        let listener = listen_on_let_go(owner.runtime.api_port());
        listener.set_nonblocking(true).unwrap();
        let dest = root.path().join("file");
        fs::write(&dest, b"original").unwrap();
        let request = serde_json::json!({"op":"cat_to_path","cid":"fixture","dest":dest});
        let reader =
            std::thread::spawn(move || borrower.handle(serde_json::from_value(request).unwrap()));
        answer_shared_identity(&listener);
        let mut socket = accept_in_time(|| listener.accept());
        assert!(read_bounded_fixture_headers(&mut socket).starts_with("POST /api/v0/cat?"));
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n89")
            .unwrap();

        // Keep the body open through the caller's entire budget. Even on
        // regression, closing the socket releases the reader before joining.
        let (send, done) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut output = Vec::new();
            serve(&mut owner, &br#"{"op":"shutdown"}"#[..], &mut output);
            let _ = send.send(output);
        });
        let reply = done.recv_timeout(Duration::from_secs(5));
        let still_reading = !reader.is_finished();
        drop(socket);
        let result = reader.join().unwrap();
        worker.join().unwrap();
        assert_fixture_reaped(pid);
        assert!(still_reading);
        let reply: serde_json::Value = serde_json::from_slice(&reply.unwrap()).unwrap();
        assert_eq!(reply["code"], "stop_pending");
        assert!(root.path().join("ipfs-coord/handover.json").is_file());
        assert_eq!(fs::read(dest).unwrap(), b"original");
        assert!(!root.path().join("file.elastos-part").exists());
        let Response::Error { code, message } = result else {
            panic!("the copy returned a prefix as a complete file");
        };
        assert_eq!(code, "cat_failed");
        assert_eq!(
            message,
            "Home stopped reading the shared file before it finished. Try again."
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_borrower_cannot_take_over_another_engines_record() {
        let root = tempfile::tempdir().unwrap();
        let (mut owner, mut borrower) = shared_fixture(root.path());
        let mut other = read_coord_file(root.path()).unwrap();
        other.started_at += 1;
        write_coord_file(root.path(), &other);
        let ended = owner.handle(Request::Shutdown);
        assert!(matches!(ended, Response::Ok { .. }), "{ended:?}");
        let started = owner.repo_dir.with_extension("started");
        fs::remove_file(&started).unwrap();
        let read = borrower.handle(serde_json::from_value(bounded_cat_fixture_request()).unwrap());
        assert_eq!(error_code(&read), "bounded_read_failed");
        assert!(!started.exists());
        assert_eq!(borrower.runtime.wire_state(), KuboState::Cold);
    }

    /// Home can end between the two steps. Then either the old handover or the
    /// new record has to name the store, or its engine is never found again.
    #[test]
    #[cfg(unix)]
    fn the_handover_stays_until_the_new_engine_has_its_record() {
        let root = tempfile::tempdir().unwrap();
        let (mut owner, mut borrower) = shared_fixture(root.path());
        let repo = owner.repo_dir.clone();
        fs::remove_file(repo.with_extension("started")).unwrap();
        fs::remove_file(repo.with_extension("pid")).unwrap();
        assert!(matches!(
            owner.handle(Request::Shutdown),
            Response::Ok { .. }
        ));
        let handover = root.path().join("ipfs-coord/handover.json");
        assert!(handover.exists());
        // The disk takes no new record.
        let record = coord_file_path(root.path());
        fs::create_dir(&record).unwrap();
        let started = repo.with_extension("started");
        let answers = || {
            let repo = repo.clone();
            std::thread::spawn(move || answer_shared_identity(&fixture_listener(&repo)))
        };
        let api = answers();
        let refused = borrower.bounded_backend(Instant::now() + BOUNDED_READ_TIMEOUT);
        let pid = fs::read_to_string(repo.with_extension("pid")).unwrap();
        assert_fixture_reaped(pid.parse().unwrap());
        api.join().unwrap();
        assert!(refused.unwrap_err().contains("record"));
        // Its engine is collected, and nothing holds the store.
        assert!(!borrower.runtime.is_ready() && !borrower.runtime.is_unreaped());
        assert_eq!(borrower.runtime.child_pid(), None);
        assert!(repo_lock_is_free(&repo));
        assert!(handover.exists(), "nothing names the store any more");
        // With room again the same helper goes on.
        fs::remove_dir(&record).unwrap();
        fs::remove_file(&started).unwrap();
        let api = answers();
        borrower.ensure_kubo().unwrap();
        api.join().unwrap();
        assert!(record.is_file() && !handover.exists());
        // One that a crash left beside the record goes with it, as when the
        // engine is stopped for being idle.
        fs::copy(&record, &handover).unwrap();
        stop_fixture_daemon(&mut borrower);
        remove_coord_file(root.path());
        assert!(!handover.exists());
    }

    #[test]
    #[cfg(unix)]
    fn a_borrower_reads_the_same_range_after_the_owner_ends() {
        let root = tempfile::tempdir().unwrap();
        let (mut owner, mut borrower) = shared_fixture(root.path());
        let first = owner.runtime.child_pid().unwrap();
        let repo = owner.repo_dir.clone();
        fs::remove_file(repo.with_extension("started")).unwrap();
        let ended = owner.handle(Request::Shutdown);
        assert!(matches!(ended, Response::Ok { .. }), "{ended:?}");
        assert!(was_waited_for(first));
        let api = std::thread::spawn(move || {
            let listener = fixture_listener(&repo);
            answer_shared_identity(&listener);
            let mut socket = accept_in_time(|| listener.accept());
            let request = read_bounded_fixture_headers(&mut socket);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n89ab")
                .unwrap();
            request
        });
        let start = Instant::now();
        let read = borrower.handle(serde_json::from_value(bounded_cat_fixture_request()).unwrap());
        let elapsed = start.elapsed();
        let child = borrower.runtime.child_pid();
        let coord = read_coord_file(root.path());
        let stopped = borrower.handle(Request::Shutdown);
        assert!(elapsed < BOUNDED_READ_TIMEOUT, "{elapsed:?}");
        let Response::Ok { data: Some(data) } = read else {
            panic!("the borrower lost its ready store: {read:?}");
        };
        assert_eq!(
            BASE64.decode(data["data"].as_str().unwrap()).unwrap(),
            b"89ab"
        );
        let request = api.join().unwrap();
        assert!(request.starts_with("POST /api/v0/cat?"));
        assert!(request.contains("offset=8") && request.contains("length=4"));
        assert!(request.contains("offline=true"));
        assert_eq!(child, Some(coord.unwrap().kubo_pid));
        assert!(matches!(stopped, Response::Ok { .. }));
        assert!(was_waited_for(child.unwrap()));
    }

    /// A Kubo double that reads requests as Kubo does: RPC query pairs are
    /// form-decoded and `offset`/`length` are honoured. `files` maps literal
    /// `cid/path` to bytes.
    fn literal_path_kubo(
        files: std::collections::HashMap<String, Vec<u8>>,
    ) -> (
        u16,
        Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<()>,
    ) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let serving = std::thread::spawn(move || {
            while !stopping.load(std::sync::atomic::Ordering::SeqCst) {
                let mut socket = match accept_kubo_request(&listener) {
                    Ok((socket, _)) => socket,
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(err) => panic!("fixture accept failed: {err}"),
                };
                let headers = read_bounded_fixture_headers(&mut socket);
                let target = headers.split(' ').nth(1).unwrap_or_default();
                let url = url::Url::parse(&format!("http://kubo{target}")).unwrap();
                let body = if url.path() == "/api/v0/cat" {
                    let pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
                    let value = |name: &str| {
                        pairs
                            .iter()
                            .find(|(key, _)| key == name)
                            .map(|(_, value)| value.clone())
                    };
                    value("arg").and_then(|arg| files.get(&arg)).map(|bytes| {
                        let offset = value("offset").map_or(0, |v| v.parse().unwrap_or(0));
                        let length = value("length").map_or(usize::MAX, |v| v.parse().unwrap_or(0));
                        bytes
                            .iter()
                            .skip(offset)
                            .take(length)
                            .copied()
                            .collect::<Vec<u8>>()
                    })
                } else {
                    None
                };
                let reply = match body {
                    Some(bytes) => {
                        let mut reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            bytes.len()
                        )
                        .into_bytes();
                        reply.extend_from_slice(&bytes);
                        reply
                    }
                    None => b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
                };
                let _ = socket.write_all(&reply);
            }
        });
        (port, stop, serving)
    }

    #[test]
    fn literal_file_paths_reach_kubo_unchanged_on_every_read_route() {
        const CID: &str = "bafyliteralpaths";
        let paths = elastos_common::test_fixtures::literal_content_paths();
        let expected = |path: &str| format!("content of {path:?}").into_bytes();
        let files: std::collections::HashMap<String, Vec<u8>> = paths
            .iter()
            .map(|path| (format!("{CID}/{path}"), expected(path)))
            .collect();
        let mut failures = Vec::new();
        for route in ["kubo cat", "kubo cat to path"] {
            let (port, stop, serving) = literal_path_kubo(files.clone());
            let root = tempfile::tempdir().unwrap();
            let root_path = fs::canonicalize(root.path()).unwrap();
            let mut provider = serving_fixture_provider(&root_path, port);
            for (index, path) in paths.iter().enumerate() {
                let got = if route == "kubo cat to path" {
                    let dest = root_path.join(format!("out-{index}"));
                    match provider.cat_to_path(CID, Some(path), dest.to_str().unwrap()) {
                        Response::Ok { .. } => fs::read(&dest).ok(),
                        Response::Error { .. } => None,
                    }
                } else {
                    match provider.cat(CID, Some(path), None) {
                        Response::Ok { data: Some(data) } => data["data"]
                            .as_str()
                            .and_then(|encoded| BASE64.decode(encoded).ok()),
                        _ => None,
                    }
                };
                if got.as_deref() != Some(expected(path).as_slice()) {
                    failures.push(format!(
                        "{route}: {path:?} -> {:?}",
                        got.map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                    ));
                }
            }
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            serving.join().unwrap();
        }
        assert!(
            failures.is_empty(),
            "{} of {} literal path reads changed:\n{}",
            failures.len(),
            paths.len() * 2,
            failures.join("\n")
        );
    }

    /// DEMO-ISSUES B: a folder that has no such file is answered by Kubo with
    /// HTTP 500 and its reason in the body (verified against kubo 0.42:
    /// `{"Message":"no link named \"metadata.json\" under <cid>",...}`).
    /// The market reader can tell "this folder has no metadata.json, try
    /// listing.json" from a transient failure only by that reason, so a cat
    /// of a missing folder file must carry it.
    #[test]
    fn a_missing_folder_file_keeps_kubos_no_link_named_reason() {
        const CID: &str = "bafybeidwstlmu5srvscx7b7qt7fhcwtekadfyri5b7xgri27cs2usfiwm4";
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let serving = std::thread::spawn(move || {
            let (mut socket, _) = accept_kubo_request(&listener).unwrap();
            let _ = read_bounded_fixture_headers(&mut socket);
            let body = format!(
                r#"{{"Message":"no link named \"metadata.json\" under {CID}","Code":0,"Type":"error"}}"#
            );
            let reply = format!(
                "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes());
        });
        let root = tempfile::tempdir().unwrap();
        let root_path = fs::canonicalize(root.path()).unwrap();
        let mut provider = serving_fixture_provider(&root_path, port);
        let answer = provider.cat(CID, Some("metadata.json"), None);
        serving.join().unwrap();
        match answer {
            Response::Error { code, message } => {
                assert!(
                    message.contains("no link named"),
                    "the folder's missing-file reason was dropped: {message}"
                );
                assert_eq!(
                    code, "not_found",
                    "a missing folder file is a typed not-found"
                );
            }
            other => panic!("expected an error, got {other:?}"),
        }
    }

    /// A capped local read of a missing folder file must keep the same typed
    /// not-found as an unbounded cat, so a market reader can try listing.json.
    #[test]
    fn a_capped_missing_folder_file_keeps_kubos_no_link_named_reason() {
        const CID: &str = "bafybeidwstlmu5srvscx7b7qt7fhcwtekadfyri5b7xgri27cs2usfiwm4";
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let serving = std::thread::spawn(move || {
            let (mut socket, _) = accept_kubo_request(&listener).unwrap();
            let _ = read_bounded_fixture_headers(&mut socket);
            let body = format!(
                r#"{{"Message":"no link named \"metadata.json\" under {CID}","Code":0,"Type":"error"}}"#
            );
            let reply = format!(
                "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes());
        });
        let root = tempfile::tempdir().unwrap();
        let root_path = fs::canonicalize(root.path()).unwrap();
        let mut provider = serving_fixture_provider(&root_path, port);
        let answer = provider.cat(CID, Some("metadata.json"), Some(4096));
        serving.join().unwrap();
        match answer {
            Response::Error { code, message } => {
                assert!(
                    message.contains("no link named"),
                    "the folder's missing-file reason was dropped: {message}"
                );
                assert_eq!(
                    code, "not_found",
                    "a capped missing folder file is a typed not-found"
                );
            }
            other => panic!("expected an error, got {other:?}"),
        }
    }

    /// Any other Kubo failure stays a failed read, so it is never mistaken
    /// for a folder that lacks the file.
    #[test]
    fn guard_a_kubo_failure_other_than_no_link_named_stays_cat_failed() {
        const CID: &str = "bafybeidwstlmu5srvscx7b7qt7fhcwtekadfyri5b7xgri27cs2usfiwm4";
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let serving = std::thread::spawn(move || {
            let (mut socket, _) = accept_kubo_request(&listener).unwrap();
            let _ = read_bounded_fixture_headers(&mut socket);
            let body = format!(
                r#"{{"Message":"block was not found locally (offline): ipld: could not find {CID}","Code":0,"Type":"error"}}"#
            );
            let reply = format!(
                "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes());
        });
        let root = tempfile::tempdir().unwrap();
        let root_path = fs::canonicalize(root.path()).unwrap();
        let mut provider = serving_fixture_provider(&root_path, port);
        let answer = provider.cat(CID, Some("metadata.json"), None);
        serving.join().unwrap();
        match answer {
            Response::Error { code, .. } => assert_eq!(code, "cat_failed"),
            other => panic!("expected an error, got {other:?}"),
        }
    }

    // ── Public store ────────────────────────────────────────────────

    use public_store::{
        apply_public_store_config, car_header_roots, public_coord_path, public_daemon_args,
        PublicCoord, MAX_PUBLIC_CAR_BYTES, PUBLIC_COORD_FILE, PUBLIC_LOCK_FILE, PUBLIC_MARKER,
        PUBLIC_REPO_DIR, PUBLIC_SHUTDOWN_BOUND, PUBLIC_START_DEADLINE, PUBLIC_TERM_WAIT,
        STORE_MODE_MARKER,
    };

    const PUBLIC_TEST_BOOTSTRAP: &str =
        "/dnsaddr/bootstrap.libp2p.io/p2p/QmNnooDu7bfjPFoTZYxMNLWUQJyrVwtbZg5gBMjTezGAJN";
    const PUBLIC_TEST_PEER: &str =
        "/ip4/198.51.100.7/tcp/4001/p2p/12D3KooWKnDdG3iXw9eTFijk3EWSunZcFi54Zka4wmtqtt6rPxc8";

    // CIDs and CARv1 headers as Kubo 0.40.1 writes them (`kubo add`, then
    // `kubo dag export`, of the bytes `elastos public car fixture`).
    const CAR_V1_ROOT: &str = "bafkreiapyat3eabmkxkzoe6xn46wg5iupsz2xgumhbpbrzoroxyclri4ai";
    const CAR_V1_ROOT_HEX: &str =
        "015512200fc027b2002c55d59713d76f3d6375147cb3ab9a8c385e18e5d175f025c51c02";
    const CAR_V1_HEADER_HEX: &str = "3aa265726f6f747381d82a58250001551220\
        0fc027b2002c55d59713d76f3d6375147cb3ab9a8c385e18e5d175f025c51c026776657273696f6e01";
    const CAR_V0_ROOT: &str = "QmaSMKUBGHvkcGDrA38ivLTpphqD2ufTwag38ABiNdKJWr";
    const CAR_V0_ROOT_HEX: &str =
        "1220b3c21090165020010eca7a50f6fa2f43812d335314eea1349c28c91aafeeb197";

    fn hex(text: &str) -> Vec<u8> {
        let text: String = text.split_whitespace().collect();
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    /// A CARv1 in Kubo's header encoding for `roots`, followed by `blocks`.
    fn car_with_roots(roots: &[Vec<u8>], blocks: &[u8]) -> Vec<u8> {
        let mut header = vec![0xa2, 0x65];
        header.extend_from_slice(b"roots");
        header.push(0x80 | roots.len() as u8);
        for cid in roots {
            header.extend_from_slice(&[0xd8, 0x2a, 0x58, cid.len() as u8 + 1, 0x00]);
            header.extend_from_slice(cid);
        }
        header.push(0x67);
        header.extend_from_slice(b"version");
        header.push(0x01);
        let mut car = vec![header.len() as u8];
        car.extend_from_slice(&header);
        car.extend_from_slice(blocks);
        car
    }

    fn public_config_with(
        root: &Path,
        swarm_port: u16,
        bootstrap: &[&str],
        peers: &[&str],
    ) -> serde_json::Value {
        serde_json::json!({"base_path": root, "extra": {
            "runtime_store_mode": "public", "public_swarm_port": swarm_port,
            "public_peers": peers, "public_bootstrap": bootstrap}})
    }

    fn public_config(root: &Path, swarm_port: u16) -> serde_json::Value {
        public_config_with(root, swarm_port, &[PUBLIC_TEST_BOOTSTRAP], &[])
    }

    fn request(json: serde_json::Value) -> Request {
        parse_request(&json.to_string()).unwrap()
    }

    fn error_code(response: &Response) -> &str {
        match response {
            Response::Error { code, .. } => code,
            Response::Ok { .. } => "ok",
        }
    }

    fn error_message(response: &Response) -> &str {
        match response {
            Response::Error { message, .. } => message,
            Response::Ok { .. } => "",
        }
    }

    /// A public provider on `root` whose Kubo is the `kubo_fixture` stand-in.
    #[cfg(unix)]
    fn public_fixture_provider(root: &Path) -> IpfsProvider {
        let mut provider = IpfsProvider::new();
        let response = provider.init(public_config(root, unshared_port()));
        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        provider.kubo_binary = Some(kubo_fixture(root));
        provider
    }

    /// A public provider that owns a running stand-in child and is Ready on
    /// the Kubo double at `port`.
    #[cfg(unix)]
    fn public_ready_provider(root: &Path, port: u16) -> IpfsProvider {
        let mut provider = IpfsProvider::new();
        let response = provider.init(public_config(root, unshared_port()));
        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        provider.runtime = KuboRuntime::ready(
            Some(Command::new("sleep").arg("60").spawn().unwrap()),
            port,
            0,
            None,
        );
        provider
    }

    fn fixture_pid(repo_dir: &Path) -> u32 {
        fs::read_to_string(repo_dir.with_extension("pid"))
            .unwrap()
            .parse()
            .unwrap()
    }

    /// The API of the daemon `kubo_fixture` starts for `repo_dir`: every call
    /// answers with the fixture peer identity. With `hang`, every call after
    /// the first is held open unanswered. Collects the request lines.
    struct FixtureApi {
        stop: Arc<std::sync::atomic::AtomicBool>,
        serving: std::thread::JoinHandle<Vec<String>>,
    }

    impl FixtureApi {
        fn finish(self) -> Vec<String> {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            self.serving.join().unwrap()
        }
    }

    fn serve_fixture_api(repo_dir: PathBuf, hang: bool) -> FixtureApi {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let serving = std::thread::spawn(move || {
            let started_path = repo_dir.with_extension("started");
            let port = loop {
                if let Some(port) = fs::read_to_string(&started_path)
                    .ok()
                    .and_then(|address| address.rsplit('/').next()?.parse::<u16>().ok())
                {
                    break port;
                }
                if stopping.load(std::sync::atomic::Ordering::SeqCst) {
                    return Vec::new();
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            let listener = listen_on_let_go(port);
            listener.set_nonblocking(true).unwrap();
            let (mut requests, mut held) = (Vec::new(), Vec::new());
            while !stopping.load(std::sync::atomic::Ordering::SeqCst) {
                let Ok((mut socket, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(5));
                    continue;
                };
                let Some(headers) = read_fixture_request(&mut socket) else {
                    continue;
                };
                requests.push(headers.lines().next().unwrap_or_default().to_string());
                if hang && requests.len() > 1 {
                    held.push(socket);
                    continue;
                }
                let swarm_port = fs::read(repo_dir.join("config"))
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .and_then(|cfg| {
                        cfg.pointer("/Addresses/Swarm/0")
                            .and_then(serde_json::Value::as_str)
                            .and_then(public_store::parse_multiaddr_swarm_port)
                    })
                    .unwrap_or(4001);
                let body = serde_json::json!({
                    "ID": "fixture-peer",
                    "Addresses": [
                        format!("/ip4/127.0.0.1/tcp/{swarm_port}"),
                        format!("/ip4/127.0.0.1/udp/{swarm_port}/quic-v1"),
                        format!("/ip6/::1/tcp/{swarm_port}"),
                        format!("/ip6/::1/udp/{swarm_port}/quic-v1"),
                    ]
                })
                .to_string();
                let _ = socket.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                );
            }
            requests
        });
        FixtureApi { stop, serving }
    }

    /// A Kubo RPC double. `answer` gets each request line and returns the
    /// delay and the whole HTTP answer, or `None` to hold the call open.
    /// Collects each request line with its body.
    struct CannedKubo {
        port: u16,
        stop: Arc<std::sync::atomic::AtomicBool>,
        serving: std::thread::JoinHandle<Vec<(String, Vec<u8>)>>,
    }

    impl CannedKubo {
        fn finish(self) -> Vec<(String, Vec<u8>)> {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            self.serving.join().unwrap()
        }
    }

    #[cfg(feature = "kubo-integration")]
    #[test]
    fn spare_content_checks_and_clears_a_real_repository_without_pins() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = cold_fixture_provider(dir.path());
        store.kubo_binary = Some(std::env::var_os("ELASTOS_TEST_KUBO").unwrap().into());
        let test = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            store.ensure_kubo().unwrap();
            let port = store.runtime.api_port();
            let rpc = |command, query: &[(&str, &str)]| {
                ureq::post(&kubo_rpc_url(port, command, query))
                    .timeout(HTTP_TIMEOUT)
                    .call()
                    .unwrap()
                    .into_json::<serde_json::Value>()
                    .unwrap()
            };
            assert_eq!(rpc("version", &[])["Version"], "0.40.1");
            let pins = || rpc("pin/ls", &[("type", "all"), ("offline", "true")]);
            // Kubo init pins the empty directory.
            for cid in pins()["Keys"].as_object().unwrap().keys() {
                assert!(matches!(store.unpin(cid), Response::Ok { .. }));
            }
            let payload = vec![7; 65536];
            let added = store
                .kubo_add_bytes(&payload, "spare", false, false, Some(1), Some(true))
                .unwrap();
            let cid = added["cid"].as_str().unwrap();
            assert_eq!(pins(), serde_json::json!({}));
            // What Kubo cannot delete is no success, though it has deleted the rest. It says so
            // after its answer, in a trailer, which ends the reading with an error.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let shards = fs::read_dir(store.repo_dir.join("blocks")).unwrap();
                let shards = shards.map(|shard| shard.unwrap().path());
                let mut blocks = shards
                    .filter(|shard| shard.is_dir())
                    .flat_map(|shard| fs::read_dir(shard).unwrap())
                    .map(|block| block.unwrap().path());
                let block = blocks.find(|block| block.metadata().unwrap().len() >= 65536);
                let block = block.unwrap();
                let shard = block.parent().unwrap();
                let mode =
                    |mode| fs::set_permissions(shard, fs::Permissions::from_mode(mode)).unwrap();
                mode(0o500);
                let refused = store.spare_content(true);
                mode(0o700);
                assert_eq!(refused, None);
                assert_eq!(store.local_whole_bytes(cid, 65536).unwrap(), payload);
            }
            let before = store.spare_content(false).unwrap();
            assert!(before > 0);
            assert_eq!(store.local_whole_bytes(cid, 65536).unwrap(), payload);
            let freed = store.spare_content(true).unwrap();
            assert!(freed > 0);
            assert!(store.local_whole_bytes(cid, 65536).is_err());
            assert_eq!(store.spare_content(false), Some(before - freed));
        }));
        stop_fixture_daemon(&mut store);
        test.unwrap();
    }

    #[test]
    fn spare_content_accepts_null_keys_but_refuses_malformed_pins() {
        let json = "200 OK\r\nContent-Type: application/json";
        for (status, body, expected) in [
            ("200 OK", r#"{"Keys":null}"#, Some(0)),
            ("200 OK", r#"{"Keys":[]}"#, None),
            ("200 OK", "{}", None),
            (json, "{}", Some(0)),
            (json, "{}\n{}", None),
            (json, "{}\n{\"Keys\":null}", None),
            (json, "{\"Keys\":null}\n{}", None),
            (json, r#"{"Error":"failed"}"#, None),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let server = canned_kubo_with(accept_kubo_request, move |line| {
                assert!(line.contains("/pin/ls?type=all&offline=true"));
                now_answer(status, body)
            });
            let mut store = serving_fixture_provider(dir.path(), server.port);
            fs::create_dir_all(dir.path().join("unused-repo/blocks")).unwrap();
            let result = store.spare_content(true);
            assert_eq!(server.finish().len(), 1);
            assert_eq!(result, expected, "{status} {body}");
        }
    }

    #[test]
    fn only_kubo_clears_unkept_copies_after_a_separate_request() {
        let dir = tempfile::tempdir().unwrap();
        let spare = "CIQAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQCAIBAEAQCA.data";
        let kept = "CIQAOBYHA4DQOBYHA4DQOBYHA4DQOBYHA4DQOBYHA4DQOBYHA4DQOBY.data";
        let blocks = dir.path().join("unused-repo/blocks/XX");
        let gone = blocks.join(spare);
        let server = canned_kubo_with(accept_kubo_request, move |line| {
            if line.contains("/pin/ls?type=all&offline=true") {
                let cid =
                    public_store::cid_string(&[vec![1, 0x55, 0x12, 32], vec![7; 32]].concat())
                        .unwrap();
                let pins = serde_json::json!({"Keys": { (cid): { "Type": "indirect" } }});
                return now_answer("200 OK", &pins.to_string());
            }
            assert!(line.contains("/repo/gc?quiet=true"));
            fs::remove_file(&gone).unwrap();
            now_answer("200 OK", "")
        });
        let mut store = serving_fixture_provider(dir.path(), server.port);
        fs::create_dir_all(&blocks).unwrap();
        for name in [kept, spare] {
            fs::write(blocks.join(name), vec![7; 65536]).unwrap();
        }
        let mut ask = |clear: bool| {
            let query = serde_json::json!({"op":"runtime_spare_content","clear":clear});
            let reply = serde_json::to_value(store.handle(request(query))).unwrap();
            reply["data"].as_u64().unwrap()
        };
        let bytes = ask(false);
        assert!(bytes > 0);
        assert!(blocks.join(spare).exists());
        assert_eq!(ask(true), bytes);
        assert_eq!(ask(false), 0);
        assert!(blocks.join(kept).exists());
        assert_eq!(
            server
                .finish()
                .iter()
                .filter(|(line, _)| line.contains("/repo/gc"))
                .count(),
            1
        );
    }

    fn canned_kubo<F>(answer: F) -> CannedKubo
    where
        F: Fn(&str) -> Option<(Duration, Vec<u8>)> + Send + Sync + 'static,
    {
        canned_kubo_with(std::net::TcpListener::accept, answer)
    }

    fn canned_kubo_with<F>(
        accept: fn(
            &std::net::TcpListener,
        ) -> io::Result<(std::net::TcpStream, std::net::SocketAddr)>,
        answer: F,
    ) -> CannedKubo
    where
        F: Fn(&str) -> Option<(Duration, Vec<u8>)> + Send + Sync + 'static,
    {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        let answer = Arc::new(answer);
        let serving = std::thread::spawn(move || {
            let records = Arc::new(Mutex::new(Vec::new()));
            let mut calls = Vec::new();
            while !stopping.load(std::sync::atomic::Ordering::SeqCst) {
                let Ok((mut socket, _)) = accept(&listener) else {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                };
                let (answer, records, stopping) = (
                    Arc::clone(&answer),
                    Arc::clone(&records),
                    Arc::clone(&stopping),
                );
                calls.push(std::thread::spawn(move || {
                    let Some(headers) = read_fixture_request(&mut socket) else {
                        return;
                    };
                    let length: usize = headers
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|value| value.trim().parse().unwrap())
                        })
                        .unwrap_or(0);
                    let mut body = vec![0; length];
                    socket
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    socket.read_exact(&mut body).unwrap();
                    let line = headers.lines().next().unwrap_or_default().to_string();
                    records.lock().unwrap().push((line.clone(), body));
                    let reply = answer(&line);
                    let until = Instant::now() + reply.as_ref().map_or(Duration::MAX / 4, |r| r.0);
                    while Instant::now() < until
                        && !stopping.load(std::sync::atomic::Ordering::SeqCst)
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    if let Some((_, bytes)) = reply {
                        let _ = socket.write_all(&bytes);
                    }
                }));
            }
            for call in calls {
                call.join().unwrap();
            }
            let records = records.lock().unwrap().clone();
            records
        });
        CannedKubo {
            port,
            stop,
            serving,
        }
    }

    fn http_answer(status: &str, body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    fn now_answer(status: &str, body: &str) -> Option<(Duration, Vec<u8>)> {
        Some((Duration::ZERO, http_answer(status, body)))
    }

    #[test]
    fn car_header_roots_read_kubo_headers_and_refuse_others() {
        let v1 = hex(CAR_V1_ROOT_HEX);
        let v0 = hex(CAR_V0_ROOT_HEX);
        // The test encoder writes exactly Kubo's header bytes.
        assert_eq!(
            car_with_roots(std::slice::from_ref(&v1), b""),
            hex(CAR_V1_HEADER_HEX)
        );
        assert_eq!(
            car_header_roots(&car_with_roots(std::slice::from_ref(&v1), b"blocks")).unwrap(),
            [CAR_V1_ROOT]
        );
        assert_eq!(
            car_header_roots(&car_with_roots(std::slice::from_ref(&v0), b"")).unwrap(),
            [CAR_V0_ROOT]
        );
        assert_eq!(
            car_header_roots(&car_with_roots(&[v0.clone(), v1.clone()], b"")).unwrap(),
            [CAR_V0_ROOT, CAR_V1_ROOT]
        );
        let good = car_with_roots(std::slice::from_ref(&v1), b"");
        let mut version_two = good.clone();
        *version_two.last_mut().unwrap() = 0x02;
        let mut not_a_cid = good.clone();
        not_a_cid[10] = 0x2b; // tag 43
        let mut no_prefix = good.clone();
        no_prefix[13] = 0x01;
        for (case, car) in [
            ("empty", Vec::new()),
            ("truncated", good[..good.len() - 1].to_vec()),
            ("version 2", version_two),
            ("tag 43", not_a_cid),
            ("no multibase prefix", no_prefix),
            ("no roots", car_with_roots(&[], b"")),
            ("short cid", car_with_roots(&[v1[..10].to_vec()], b"")),
        ] {
            assert!(car_header_roots(&car).is_err(), "{case}");
        }
    }

    #[test]
    fn public_daemon_runs_online_on_a_loopback_api() {
        assert_eq!(
            public_daemon_args(5001),
            ["daemon", "--api", "/ip4/127.0.0.1/tcp/5001"]
        );
    }

    #[test]
    fn public_init_settings_are_validated_and_fixed_at_init() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let mut invalid = vec![
            serde_json::json!({"base_path": path, "runtime_store_mode": "public"}),
            serde_json::json!({"base_path": path, "extra": {"runtime_store_mode": "Public"}}),
            serde_json::json!({"base_path": path, "extra": {"runtime_store_mode": true}}),
            // Public settings without the public mode.
            serde_json::json!({"base_path": path, "extra": {"public_swarm_port": 4001}}),
            serde_json::json!({"base_path": path, "public_bootstrap": [PUBLIC_TEST_BOOTSTRAP]}),
            // Public mode without a port, with no lists, or with a bad address.
            serde_json::json!({"base_path": path, "extra": {"runtime_store_mode": "public",
                "public_bootstrap": [PUBLIC_TEST_BOOTSTRAP]}}),
            public_config_with(path, 4001, &[], &[]),
            public_config_with(path, 4001, &["/ip4/1.2.3.4/tcp/4001"], &[]),
            public_config_with(path, 4001, &["/p2p/not base58!"], &[]),
        ];
        let mut port_zero = public_config(path, 4001);
        port_zero["extra"]["public_swarm_port"] = serde_json::json!(0);
        invalid.push(port_zero);
        for config in invalid {
            let mut provider = IpfsProvider::new();
            let response = provider.init(config.clone());
            assert_eq!(error_code(&response), "invalid_config", "{config}");
            assert!(
                !provider.initialized && provider.public.is_none(),
                "{config}"
            );
        }

        let mut provider = IpfsProvider::new();
        let config = public_config_with(path, 4001, &[], &[PUBLIC_TEST_PEER]);
        let Response::Ok { data: Some(data) } = provider.init(config.clone()) else {
            panic!("public Init failed");
        };
        assert_eq!(data["runtime_store_mode"], "public");
        assert_eq!(provider.repo_dir, path.join(PUBLIC_REPO_DIR));
        assert!(matches!(provider.init(config), Response::Ok { .. }));
        for change in [
            public_config(path, 4002),
            serde_json::json!({"base_path": path}),
        ] {
            assert_eq!(error_code(&provider.init(change)), "invalid_config");
            assert_eq!(provider.public.as_ref().unwrap().settings.swarm_port, 4001);
        }
        // A private Init stays private.
        let mut private = IpfsProvider::new();
        assert!(matches!(
            private.init(serde_json::json!({"base_path": path})),
            Response::Ok { .. }
        ));
        assert_eq!(
            error_code(&private.init(public_config(path, 4001))),
            "invalid_config"
        );
        assert!(private.public.is_none());
    }

    #[test]
    fn public_ops_parse_failures_are_sanitized() {
        for op in [
            "runtime_export_car",
            "runtime_public_import_car",
            "runtime_public_pin",
            "runtime_public_provide",
            "runtime_public_peers",
        ] {
            let line = serde_json::json!({"op": op, "secret": "descriptor-value"}).to_string();
            let response = parse_request(&line).unwrap_err();
            assert_eq!(
                serde_json::to_value(&response).unwrap(),
                serde_json::to_value(private_preparation_error()).unwrap(),
                "{op}"
            );
        }
    }

    #[test]
    #[cfg(unix)]
    fn public_mode_uses_its_own_files() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_fixture_provider(root.path());
        let repo = root.path().join(PUBLIC_REPO_DIR);
        let api = serve_fixture_api(repo.clone(), false);
        let response = provider.handle(request(serde_json::json!({"op": "ensure_started"})));
        let api_port = provider.runtime.api_port();
        let args = fs::read_to_string(repo.with_extension("args"));
        let coord = fs::read(root.path().join(PUBLIC_COORD_FILE));
        let shutdown = provider.handle(Request::Shutdown);
        api.finish();
        let Response::Ok { data: Some(data) } = response else {
            panic!("public start failed: {response:?}");
        };
        assert_eq!(data["peer_id"], "fixture-peer");
        assert_eq!(
            args.unwrap(),
            format!("daemon --api /ip4/127.0.0.1/tcp/{api_port}")
        );
        let coord: PublicCoord = serde_json::from_slice(&coord.unwrap()).unwrap();
        assert_eq!(coord.mode, "public");
        assert_eq!(
            fs::read_to_string(repo.join(STORE_MODE_MARKER)).unwrap(),
            "public"
        );
        assert_eq!(
            fs::read_to_string(root.path().join(PUBLIC_LOCK_FILE)).unwrap(),
            "public"
        );
        assert!(repo.join("config").is_file());
        for private in [
            "ipfs-repo",
            "ipfs-coords.json",
            "ipfs-coord",
            "ipfs-startup.lock",
        ] {
            assert!(!root.path().join(private).exists(), "{private}");
        }
        assert!(matches!(shutdown, Response::Ok { .. }));
    }

    #[test]
    fn public_config_sets_the_public_keys_and_drops_auto() {
        // As `kubo init` 0.40.1 writes it, with its AutoConf placeholders.
        let mut config = serde_json::json!({
            "Identity": {"PeerID": "12D3KooWfixture", "PrivKey": "secret"},
            "Addresses": {"API": "/ip4/127.0.0.1/tcp/5001", "Gateway": "/ip4/127.0.0.1/tcp/8080",
                "Swarm": ["/ip4/0.0.0.0/tcp/4001", "/ip4/0.0.0.0/udp/4001/webrtc-direct"]},
            "Bootstrap": ["auto"],
            "DNS": {"Resolvers": {".": "auto", "eth.": "https://dns.example/dns-query"}},
            "Ipns": {"DelegatedPublishers": ["auto"], "ResolveCacheSize": 128},
            "Routing": {"DelegatedRouters": ["auto"]},
            "Provide": {"DHT": {}},
            "Gateway": {"NoFetch": false, "NoDNSLink": false, "PublicGateways": null},
            "Peering": {"Peers": null},
            "Swarm": {
                "DisableNatPortMap": false,
                "RelayService": {"Enabled": true},
                "Transports": {"Network": {"WebRTCDirect": true, "WebTransport": true}},
                "ConnMgr": {},
                "ResourceMgr": {},
            },
            "Discovery": {"MDNS": {"Enabled": true}},
            "AutoConf": {},
            "AutoNAT": {"ServiceMode": "enabled"},
            "AutoTLS": {"Enabled": true},
            "Plugins": {"Plugins": null},
        });
        let settings = PublicInit {
            swarm_port: 4123,
            peers: vec![
                PUBLIC_TEST_PEER.into(),
                "/ip6/2001:db8::7/udp/4001/quic-v1/p2p/12D3KooWKnDdG3iXw9eTFijk3EWSunZcFi54Zka4wmtqtt6rPxc8".into(),
                "/p2p/QmaCpDMGvV2BGHeYERUEnRQAwe3N8SzbUtfsmvsqQLuvuJ".into(),
            ],
            bootstrap: vec![PUBLIC_TEST_BOOTSTRAP.into()],
        };
        apply_public_store_config(&mut config, &settings, settings.swarm_port, 5123).unwrap();
        let expected = serde_json::json!({
            "Identity": {"PeerID": "12D3KooWfixture", "PrivKey": "secret"},
            "Addresses": {"API": "/ip4/127.0.0.1/tcp/5123", "Gateway": [],
                "Swarm": ["/ip4/0.0.0.0/tcp/4123", "/ip6/::/tcp/4123",
                    "/ip4/0.0.0.0/udp/4123/quic-v1", "/ip6/::/udp/4123/quic-v1"]},
            "Bootstrap": [PUBLIC_TEST_BOOTSTRAP],
            "DNS": {"Resolvers": {"eth.": "https://dns.example/dns-query"}},
            "Ipns": {"DelegatedPublishers": [], "ResolveCacheSize": 128},
            "Routing": {"DelegatedRouters": [], "Type": "dhtclient"},
            "Provide": {"DHT": {"SweepEnabled": false}, "Enabled": true, "Strategy": "roots"},
            "Gateway": {"NoFetch": true, "NoDNSLink": true, "PublicGateways": {}},
            "Peering": {"Peers": [
                {"ID": "12D3KooWKnDdG3iXw9eTFijk3EWSunZcFi54Zka4wmtqtt6rPxc8",
                 "Addrs": ["/ip4/198.51.100.7/tcp/4001", "/ip6/2001:db8::7/udp/4001/quic-v1"]},
                {"ID": "QmaCpDMGvV2BGHeYERUEnRQAwe3N8SzbUtfsmvsqQLuvuJ", "Addrs": []},
            ]},
            "Swarm": {
                "DisableNatPortMap": true,
                "RelayService": {"Enabled": false},
                "Transports": {"Network": {"WebRTCDirect": false, "WebTransport": false}},
                "ConnMgr": {"Type": "basic", "LowWater": 10, "HighWater": 25, "GracePeriod": "30s"},
                "ResourceMgr": {"MaxMemory": "256MB", "MaxFileDescriptors": 1024},
            },
            "Discovery": {"MDNS": {"Enabled": false}},
            "AutoConf": {"Enabled": false},
            "AutoNAT": {"ServiceMode": "disabled"},
            "AutoTLS": {"Enabled": false},
            "Plugins": {"Plugins": {"telemetry": {"Config": {"Mode": "off"}}}},
        });
        assert_eq!(config, expected);
    }

    fn seed_unsafe_public_kubo_config(config_path: &Path) {
        let mut stale: serde_json::Value =
            serde_json::from_slice(&fs::read(config_path).unwrap()).unwrap();
        stale["Swarm"]["DisableNatPortMap"] = serde_json::json!(false);
        stale["Swarm"]["RelayService"] = serde_json::json!({"Enabled": true});
        stale["Swarm"]["Transports"]["Network"] =
            serde_json::json!({"WebRTCDirect": true, "WebTransport": true});
        stale["Swarm"]["ConnMgr"]["LowWater"] = serde_json::json!(200);
        stale["Swarm"]["ConnMgr"]["HighWater"] = serde_json::json!(400);
        stale["Swarm"]["ResourceMgr"] = serde_json::json!({});
        stale["AutoNAT"] = serde_json::json!({"ServiceMode": "enabled"});
        stale["AutoTLS"] = serde_json::json!({"Enabled": true});
        stale["Discovery"]["MDNS"]["Enabled"] = serde_json::json!(true);
        fs::write(config_path, serde_json::to_vec_pretty(&stale).unwrap()).unwrap();
    }

    fn check_public_hardening_config(config: &serde_json::Value) -> Result<(), String> {
        if config["Swarm"]["DisableNatPortMap"] != serde_json::json!(true)
            || config["Swarm"]["RelayService"]["Enabled"] != serde_json::json!(false)
            || config["Swarm"]["Transports"]["Network"]["WebRTCDirect"] != serde_json::json!(false)
            || config["Swarm"]["Transports"]["Network"]["WebTransport"] != serde_json::json!(false)
            || config["Swarm"]["ConnMgr"]["LowWater"] != serde_json::json!(10)
            || config["Swarm"]["ConnMgr"]["HighWater"] != serde_json::json!(25)
            || config["Swarm"]["ConnMgr"]["GracePeriod"] != serde_json::json!("30s")
            || config["Swarm"]["ResourceMgr"]["MaxMemory"] != serde_json::json!("256MB")
            || config["Swarm"]["ResourceMgr"]["MaxFileDescriptors"] != serde_json::json!(1024)
            || config["AutoNAT"]["ServiceMode"] != serde_json::json!("disabled")
            || config["AutoTLS"]["Enabled"] != serde_json::json!(false)
            || config["Discovery"]["MDNS"]["Enabled"] != serde_json::json!(false)
        {
            return Err(format!(
                "unexpected public swarm/autonat/autotls config: {config}"
            ));
        }
        Ok(())
    }

    #[test]
    #[cfg(unix)]
    fn public_config_has_no_gateway_and_does_not_fetch() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_fixture_provider(root.path());
        let swarm_port = provider.public.as_ref().unwrap().settings.swarm_port;
        let repo = root.path().join(PUBLIC_REPO_DIR);
        let api = serve_fixture_api(repo.clone(), false);
        let started = provider.public_start(Instant::now() + Duration::from_secs(15));
        let api_port = provider.runtime.api_port();
        provider.handle(Request::Shutdown);
        api.finish();
        started.unwrap();
        let config: serde_json::Value =
            serde_json::from_slice(&fs::read(repo.join("config")).unwrap()).unwrap();
        check_public_hardening_config(&config).unwrap();
        assert_eq!(config["Identity"]["PeerID"], "fixture-peer");
        assert_eq!(config["Addresses"]["Gateway"], serde_json::json!([]));
        assert_eq!(config["Gateway"]["NoFetch"], true);
        assert_eq!(config["Gateway"]["NoDNSLink"], true);
        assert_eq!(config["Routing"]["Type"], "dhtclient");
        assert_eq!(config["Provide"]["DHT"]["SweepEnabled"], false);
        assert_eq!(config["Provide"]["Strategy"], "roots");
        assert_eq!(
            config["Bootstrap"],
            serde_json::json!([PUBLIC_TEST_BOOTSTRAP])
        );
        assert_eq!(
            config["Addresses"]["API"],
            format!("/ip4/127.0.0.1/tcp/{api_port}")
        );
        assert_eq!(
            config["Addresses"]["Swarm"][0],
            format!("/ip4/0.0.0.0/tcp/{swarm_port}")
        );
        assert_eq!(config["DNS"]["Resolvers"].get("."), None);
        assert_eq!(
            fs::metadata(repo.join("config"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&repo).unwrap().permissions().mode() & 0o777,
            0o700
        );

        // Existing repo restart must also overwrite stale unsafe settings before spawn.
        let _ = fs::remove_file(repo.with_extension("started"));
        seed_unsafe_public_kubo_config(&repo.join("config"));
        let mut provider2 = public_fixture_provider(root.path());
        let api2 = serve_fixture_api(repo.clone(), false);
        let restarted = provider2.public_start(Instant::now() + Duration::from_secs(15));
        provider2.handle(Request::Shutdown);
        api2.finish();
        restarted.unwrap();
        let config2: serde_json::Value =
            serde_json::from_slice(&fs::read(repo.join("config")).unwrap()).unwrap();
        check_public_hardening_config(&config2).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn public_mode_refuses_every_other_op() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_fixture_provider(root.path());
        provider.kubo_binary = Some(root.path().join("must-not-execute"));
        let cid = CAR_V1_ROOT;
        for op in [
            serde_json::json!({"op": "add_bytes", "data": "aGk="}),
            serde_json::json!({"op": "add_path", "path": "/tmp/file"}),
            serde_json::json!({"op": "add_directory", "files": []}),
            serde_json::json!({"op": "cat", "cid": cid}),
            serde_json::json!({"op": "cat_to_path", "cid": cid, "dest": "/tmp/out"}),
            serde_json::json!({"op": "get_bytes", "cid": cid}),
            serde_json::json!({"op": "ls", "cid": cid}),
            serde_json::json!({"op": "download_directory", "cid": cid, "dest": "/tmp/out"}),
            serde_json::json!({"op": "pin", "cid": cid}),
            serde_json::json!({"op": "unpin", "cid": cid}),
            serde_json::json!({"op": "runtime_export_car", "cid": cid, "max_bytes": 1}),
            serde_json::json!({"op": "runtime_add_local_object", "object": {"root": "/data/object",
                "files": [{"path": "_elastos_object.json", "size": 1}]}}),
            serde_json::json!({"op": "runtime_prepare_backend"}),
            serde_json::json!({"op": "runtime_check_capacity", "required_bytes": 1}),
            private_hash_fixture_request(),
        ] {
            let response = provider.handle(request(op.clone()));
            assert_eq!(error_code(&response), "public_store_op_refused", "{op}");
        }
        assert_eq!(provider.runtime.wire_state(), KuboState::Cold);
        assert!(provider.runtime.child_pid().is_none());
        assert!(!root.path().join(PUBLIC_REPO_DIR).exists());
        assert!(!root.path().join(PUBLIC_COORD_FILE).exists());
    }

    #[test]
    fn private_mode_refuses_public_ops() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        provider.kubo_binary = Some(root.path().join("must-not-execute"));
        for op in [
            serde_json::json!({"op": "runtime_public_import_car", "root": CAR_V1_ROOT,
                "car_base64": BASE64.encode(car_with_roots(&[hex(CAR_V1_ROOT_HEX)], b""))}),
            serde_json::json!({"op": "runtime_public_pin", "cid": CAR_V1_ROOT}),
            serde_json::json!({"op": "runtime_public_provide", "cid": CAR_V1_ROOT,
                "timeout_secs": 1}),
            serde_json::json!({"op": "runtime_public_peers"}),
        ] {
            let response = provider.handle(request(op.clone()));
            assert_eq!(error_code(&response), "private_store_op_refused", "{op}");
        }
        assert_eq!(provider.runtime.wire_state(), KuboState::Cold);
        assert!(provider.runtime.child_pid().is_none());
        assert!(!provider.repo_dir.exists());
    }

    /// Runs the wire loop on its own thread over a pipe; returns the writer
    /// and the thread, which returns the provider and its output at EOF.
    #[allow(clippy::type_complexity)]
    fn serve_over_pipe(
        mut provider: IpfsProvider,
    ) -> (
        io::PipeWriter,
        std::thread::JoinHandle<(IpfsProvider, Vec<u8>)>,
    ) {
        let (reader, writer) = io::pipe().unwrap();
        let serving = std::thread::spawn(move || {
            let mut output = Vec::new();
            serve(&mut provider, io::BufReader::new(reader), &mut output);
            (provider, output)
        });
        (writer, serving)
    }

    #[test]
    #[cfg(unix)]
    fn public_mode_never_idles_out() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join(PUBLIC_REPO_DIR);
        kubo_fixture(root.path());
        let api = serve_fixture_api(repo.clone(), false);
        let (mut input, serving) = serve_over_pipe(IpfsProvider::new());
        let init = serde_json::json!({"op": "init", "config": public_config(root.path(), unshared_port())});
        writeln!(input, "{init}\n{{\"op\":\"ensure_started\"}}").unwrap();
        let deadline = Instant::now() + Duration::from_secs(15);
        while !public_coord_path(root.path()).exists() || !repo.with_extension("started").exists() {
            assert!(Instant::now() < deadline, "public Kubo did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        let coord = fs::read(public_coord_path(root.path())).unwrap();
        // Past the idle stop (and its check interval) of a user Home.
        std::thread::sleep(Duration::from_secs(IDLE_TIMEOUT_SECS + 1) + IDLE_CHECK_INTERVAL * 2);
        let pid = fixture_pid(&repo);
        let running = is_pid_alive(pid);
        let coord_after = fs::read(public_coord_path(root.path())).ok();
        drop(input);
        let (provider, output) = serving.join().unwrap();
        api.finish();
        let output = String::from_utf8(output).unwrap();
        assert!(
            output
                .lines()
                .all(|line| line.contains("\"status\":\"ok\"")),
            "{output}"
        );
        assert!(running, "the public Kubo was idle-stopped");
        assert_eq!(coord_after, Some(coord));
        assert!(!provider.wants_idle_watcher());
        // The private store of a user Home keeps its idle stop.
        let private = bounded_cat_fixture_provider(root.path(), 1);
        assert!(private.wants_idle_watcher());
        assert!(private.host_role.idle_stop_due(0, IDLE_TIMEOUT_SECS + 1));
    }

    #[test]
    #[cfg(unix)]
    fn public_stdin_eof_kills_child() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join(PUBLIC_REPO_DIR);
        kubo_fixture(root.path());
        let api = serve_fixture_api(repo.clone(), false);
        let init = serde_json::json!({"op": "init", "config": public_config(root.path(), unshared_port())});
        let input = format!("{init}\n{{\"op\":\"ensure_started\"}}\n");
        let mut provider = IpfsProvider::new();
        let mut output = Vec::new();
        let started = Instant::now();
        serve(&mut provider, io::Cursor::new(input), &mut output);
        let elapsed = started.elapsed();
        api.finish();
        let output = String::from_utf8(output).unwrap();
        assert_eq!(output.lines().count(), 2, "{output}");
        assert!(
            output
                .lines()
                .all(|line| line.contains("\"status\":\"ok\"")),
            "{output}"
        );
        let pid = fixture_pid(&repo);
        assert!(was_waited_for(pid), "the public Kubo outlived stdin EOF");
        assert!(provider.runtime.child_pid().is_none());
        assert!(!public_coord_path(root.path()).exists());
        assert!(elapsed < Duration::from_secs(15), "{elapsed:?}");
    }

    #[test]
    #[cfg(unix)]
    fn private_migration_ignores_public_coord() {
        let root = tempfile::tempdir().unwrap();
        let mut public = public_fixture_provider(root.path());
        let repo = root.path().join(PUBLIC_REPO_DIR);
        let api = serve_fixture_api(repo.clone(), false);
        public
            .public_start(Instant::now() + Duration::from_secs(15))
            .unwrap();
        let coord = fs::read(public_coord_path(root.path())).unwrap();

        let mut private = cold_fixture_provider(root.path());
        private.initialized = false;
        let init = private.init(serde_json::json!({"base_path": root.path()}));
        private.kubo_binary = Some(kubo_fixture(root.path()));
        let health = answer_fixture_health(private.repo_dir.clone());
        let started = private.ensure_kubo();
        stop_fixture_daemon(&mut private);
        health.join().unwrap();
        let public_running = public.public_running();
        let coord_after = fs::read(public_coord_path(root.path())).unwrap();
        public.handle(Request::Shutdown);
        api.finish();
        assert!(matches!(init, Response::Ok { .. }));
        started.unwrap();
        assert!(public_running, "a private start stopped the public Kubo");
        assert_eq!(coord_after, coord);
        assert!(read_coord_file(root.path()).unwrap().offline);
    }

    #[test]
    #[cfg(unix)]
    fn public_mode_refuses_private_coord() {
        let root = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let private_port = listener.local_addr().unwrap().port();
        let mut private_daemon = Command::new("sleep").arg("60").spawn().unwrap();
        write_coord_file(
            root.path(),
            &CoordFile {
                kubo_pid: private_daemon.id(),
                kubo_birth: None,
                api_port: private_port,
                gateway_port: private_port,
                started_at: 1,
                last_used: 1,
                offline: true,
                synced: true,
            },
        );
        let private_coord = fs::read(coord_file_path(root.path())).unwrap();
        let mut provider = public_fixture_provider(root.path());
        let repo = root.path().join(PUBLIC_REPO_DIR);
        let api = serve_fixture_api(repo.clone(), false);
        let response = provider.handle(request(serde_json::json!({"op": "ensure_started"})));
        let api_port = provider.runtime.api_port();
        provider.handle(Request::Shutdown);
        api.finish();
        let private_running = private_daemon.try_wait().unwrap().is_none();
        let _ = private_daemon.kill();
        private_daemon.wait().unwrap();
        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        assert_ne!(api_port, private_port);
        assert!(repo.with_extension("args").exists());
        assert!(private_running);
        assert_eq!(
            fs::read(coord_file_path(root.path())).unwrap(),
            private_coord
        );
        assert!(matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
    }

    /// Starts a public provider on `root`, which must refuse with
    /// `not_ready` naming `expected`, and checks nothing started.
    #[cfg(unix)]
    fn assert_public_migration_refused(root: &Path, expected: &str) {
        let mut provider = public_fixture_provider(root);
        let response = provider.handle(request(serde_json::json!({"op": "ensure_started"})));
        let repo = root.join(PUBLIC_REPO_DIR);
        let spawned = repo.with_extension("args").exists();
        stop_fixture_daemon(&mut provider);
        assert_eq!(error_code(&response), "not_ready", "{response:?}");
        assert!(
            error_message(&response).contains(expected),
            "{}",
            error_message(&response)
        );
        assert!(!spawned, "a Kubo started");
        assert!(provider.runtime.child_pid().is_none());
        assert_eq!(provider.runtime.wire_state(), KuboState::Cold);
    }

    #[test]
    #[cfg(unix)]
    fn public_repo_without_marker_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join(PUBLIC_REPO_DIR);
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join("config"), br#"{"Identity":{"PeerID":"other"}}"#).unwrap();
        assert_public_migration_refused(root.path(), "no store-mode marker");
        assert_eq!(
            fs::read(repo.join("config")).unwrap(),
            br#"{"Identity":{"PeerID":"other"}}"#
        );
        assert!(!repo.join(STORE_MODE_MARKER).exists());
    }

    #[test]
    #[cfg(unix)]
    fn public_repo_marked_private_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join(PUBLIC_REPO_DIR);
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join(STORE_MODE_MARKER), "private").unwrap();
        assert_public_migration_refused(root.path(), "marked for another store");
        assert_eq!(
            fs::read_to_string(repo.join(STORE_MODE_MARKER)).unwrap(),
            "private"
        );
        assert!(!repo.join("config").exists());
    }

    #[test]
    #[cfg(unix)]
    fn public_coord_without_mode_is_not_adopted() {
        let root = tempfile::tempdir().unwrap();
        let mut other = Command::new("sleep").arg("60").spawn().unwrap();
        let identity = public_store_process_identity(other.id());
        let coord =
            serde_json::to_vec(&serde_json::json!({"pid": other.id(), "identity": identity}))
                .unwrap();
        let coord_path = root.path().join(PUBLIC_COORD_FILE);
        fs::create_dir_all(coord_path.parent().unwrap()).unwrap();
        fs::write(&coord_path, &coord).unwrap();
        assert_public_migration_refused(root.path(), "not a public store coord");
        let running = other.try_wait().unwrap().is_none();
        let _ = other.kill();
        other.wait().unwrap();
        assert!(running, "the coord's process was signalled");
        assert_eq!(
            fs::read(root.path().join(PUBLIC_COORD_FILE)).unwrap(),
            coord
        );
    }

    #[cfg(unix)]
    fn public_store_process_identity(pid: u32) -> String {
        elastos_common::process_identity::process_identity(pid)
            .unwrap()
            .unwrap()
    }

    #[test]
    #[cfg(unix)]
    fn public_coord_for_other_repo_is_not_adopted() {
        let root = tempfile::tempdir().unwrap();
        // Another repo's daemon: a live process whose API answers with
        // another peer identity.
        let other_api =
            canned_kubo(|_| now_answer("200 OK", r#"{"ID":"12D3KooWsomeoneElse","Addresses":[]}"#));
        let mut other = Command::new("sleep").arg("60").spawn().unwrap();
        let coord = serde_json::to_vec(&serde_json::json!({
            "mode": "public", "pid": other.id(),
            "identity": public_store_process_identity(other.id()),
        }))
        .unwrap();
        let coord_path = root.path().join(PUBLIC_COORD_FILE);
        fs::create_dir_all(coord_path.parent().unwrap()).unwrap();
        fs::write(&coord_path, &coord).unwrap();
        assert_public_migration_refused(root.path(), "still runs");
        let running = other.try_wait().unwrap().is_none();
        let _ = other.kill();
        other.wait().unwrap();
        let requests = other_api.finish();
        assert!(running, "the coord's process was signalled");
        assert!(requests.is_empty(), "{requests:?}");
        assert_eq!(
            fs::read(root.path().join(PUBLIC_COORD_FILE)).unwrap(),
            coord
        );
    }

    #[test]
    #[cfg(unix)]
    fn public_stale_coord_is_replaced_by_the_new_child() {
        let mut gone = Command::new("true").spawn().unwrap();
        let identity = public_store_process_identity(gone.id());
        gone.wait().unwrap();
        stale_public_coord_is_replaced(gone.id(), identity);
        // Nobody has asked about this one, so its number is still taken.
        let mut unasked = ended_and_unasked();
        let identity = public_store_process_identity(unasked.id());
        stale_public_coord_is_replaced(unasked.id(), identity);
        unasked.wait().unwrap();
    }

    #[cfg(unix)]
    fn stale_public_coord_is_replaced(gone_pid: u32, identity: String) {
        let root = tempfile::tempdir().unwrap();
        let stale = root.path().join(PUBLIC_COORD_FILE);
        fs::create_dir_all(stale.parent().unwrap()).unwrap();
        fs::write(
            &stale,
            serde_json::to_vec(&serde_json::json!({
                "mode": "public", "pid": gone_pid, "identity": identity,
                "swarm_port": 4001, "preferred_swarm_port": 4001, "preferred_port_busy": false
            }))
            .unwrap(),
        )
        .unwrap();
        let mut provider = public_fixture_provider(root.path());
        let api = serve_fixture_api(root.path().join(PUBLIC_REPO_DIR), false);
        let started = provider.public_start(Instant::now() + Duration::from_secs(15));
        let coord: PublicCoord =
            serde_json::from_slice(&fs::read(root.path().join(PUBLIC_COORD_FILE)).unwrap())
                .unwrap();
        let child_pid = provider.runtime.child_pid();
        provider.handle(Request::Shutdown);
        api.finish();
        started.unwrap();
        assert_eq!(Some(coord.pid), child_pid);
    }

    /// Kubo stand-in that only writes inside `IPFS_PATH`. A legacy start must
    /// succeed while the Home directory itself is not writable.
    #[cfg(unix)]
    const LEGACY_KUBO_STUB: &str = r#"
#include <arpa/inet.h>
#include <errno.h>
#include <netinet/in.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>
static int write_all(int fd, const char *buf, size_t len) {
    size_t sent = 0;
    while (sent < len) {
        ssize_t n = write(fd, buf + sent, len - sent);
        if (n < 0) {
            if (errno == EINTR) continue;
            return -1;
        }
        sent += (size_t)n;
    }
    return 0;
}
static int port_of(int argc, char **argv) {
    for (int i = 1; i + 1 < argc; i++) {
        if (strcmp(argv[i], "--api") != 0) continue;
        const char *slash = strrchr(argv[i + 1], '/');
        if (!slash) return -1;
        return atoi(slash + 1);
    }
    return -1;
}
static int swarm_port(void) {
    char path[4096];
    static char config[262144];
    snprintf(path, sizeof(path), "%s/config", getenv("IPFS_PATH"));
    FILE *file = fopen(path, "r");
    if (!file) return 0;
    config[fread(config, 1, sizeof(config) - 1, file)] = 0;
    fclose(file);
    const char *first = strstr(config, "\"Swarm\"");
    first = first ? strstr(first, "/tcp/") : 0;
    return first ? atoi(first + 5) : 0;
}
static int serve(int port) {
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    if (fd < 0) return 1;
    int yes = 1;
    setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &yes, sizeof(yes));
    struct sockaddr_in addr;
    memset(&addr, 0, sizeof(addr));
    addr.sin_family = AF_INET;
    addr.sin_port = htons((unsigned short)port);
    addr.sin_addr.s_addr = htonl(0x7f000001);
#ifdef __APPLE__
    addr.sin_len = sizeof(addr);
#endif
    if (bind(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) return 1;
    if (listen(fd, 8) != 0) return 1;
    for (;;) {
        int client = accept(fd, 0, 0);
        if (client < 0) {
            if (errno == EINTR) continue;
            return 1;
        }
        char request[1024];
        (void)read(client, request, sizeof(request));
        char body[512];
        int swarm = swarm_port();
        snprintf(body, sizeof(body),
            "{\"ID\":\"stub-peer\",\"Addresses\":[\"/ip4/127.0.0.1/tcp/%d\",\"/ip4/127.0.0.1/udp/%d/quic-v1\","
            "\"/ip6/::1/tcp/%d\",\"/ip6/::1/udp/%d/quic-v1\"]}", swarm, swarm, swarm, swarm);
        char head[160];
        int n = snprintf(head, sizeof(head),
            "HTTP/1.1 200 OK\r\nContent-Length: %d\r\nConnection: close\r\n\r\n",
            (int)strlen(body));
        if (n > 0) (void)write_all(client, head, (size_t)n);
        (void)write_all(client, body, strlen(body));
        close(client);
    }
}
int main(int argc, char **argv) {
    if (argc > 1 && strcmp(argv[1], "init") == 0) {
        const char *root = getenv("IPFS_PATH");
        if (!root) return 1;
        char path[4096];
        if (snprintf(path, sizeof(path), "%s/config", root) >= (int)sizeof(path)) return 1;
        FILE *file = fopen(path, "w");
        if (!file) return 1;
        if (fputs("{}", file) < 0) return 1;
        if (fclose(file) != 0) return 1;
        return 0;
    }
    int port = port_of(argc, argv);
    if (port <= 0) return 1;
    return serve(port);
}
"#;

    #[cfg(unix)]
    struct RestoreMode {
        path: PathBuf,
        mode: u32,
    }

    #[cfg(unix)]
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(self.mode));
        }
    }

    #[cfg(unix)]
    fn compile_legacy_kubo(home: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(home.join("bin")).unwrap();
        let source = home.join("kubo-stub.c");
        fs::write(&source, LEGACY_KUBO_STUB).unwrap();
        let binary = home.join("bin/kubo");
        let compiled = Command::new("cc")
            .arg(&source)
            .arg("-o")
            .arg(&binary)
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "legacy kubo stub failed to compile: {}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        // A failed start ends it and removes its folder, so macOS checks it first.
        #[cfg(target_os = "macos")]
        elastos_common::first_check::let_macos_check([binary]);
    }

    #[cfg(unix)]
    fn legacy_home_names(home: &Path) -> Vec<String> {
        let mut names = fs::read_dir(home)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    /// A marked legacy repo, an empty startup lock, and the in-repo Kubo stub.
    #[cfg(unix)]
    fn prepare_legacy_public_home(home: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let repo = home.join("ipfs-public-repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join(STORE_MODE_MARKER), PUBLIC_MARKER).unwrap();
        let lock = home.join("ipfs-public-startup.lock");
        fs::write(&lock, b"").unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o600)).unwrap();
        compile_legacy_kubo(home);
    }

    #[cfg(unix)]
    fn legacy_provider(home: &Path) -> IpfsProvider {
        let mut provider = IpfsProvider::new();
        let response = provider.init(public_config(home, unshared_port()));
        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        provider.kubo_binary = Some(home.join("bin/kubo"));
        provider
    }

    #[cfg(unix)]
    fn seal_home(home: &Path) -> RestoreMode {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mode = home.metadata().unwrap().mode() & 0o777;
        fs::set_permissions(home, fs::Permissions::from_mode(0o555)).unwrap();
        RestoreMode {
            path: home.to_path_buf(),
            mode,
        }
    }

    /// A program that another thread is just starting holds a copy of the open
    /// lock file until it runs. A lock that was let go is free all the same.
    #[test]
    #[cfg(unix)]
    fn a_start_lock_that_was_let_go_is_free_beside_a_starting_program() {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        let root = tempfile::tempdir().unwrap();
        let public = public_store::open_public_lock(root.path()).unwrap();
        let private = open_startup_lock(root.path()).unwrap();
        assert!(try_flock_exclusive(&private));
        let (mut copied, tell) = io::pipe().unwrap();
        let (wait, mut go_on) = io::pipe().unwrap();
        let (tell_fd, wait_fd) = (tell.as_raw_fd(), wait.as_raw_fd());
        let mut starting = Command::new("true");
        // SAFETY: only read and write on open pipes between fork and exec.
        unsafe {
            starting.pre_exec(move || {
                let mut byte = 0_u8;
                libc::write(tell_fd, (&raw const byte).cast(), 1);
                libc::read(wait_fd, (&raw mut byte).cast(), 1);
                Ok(())
            });
        }
        let start = std::thread::spawn(move || starting.status());
        copied.read_exact(&mut [0]).unwrap();
        let held = public_store::open_public_lock(root.path()).is_err()
            && !try_flock_exclusive(&open_startup_lock(root.path()).unwrap());
        drop((public, private));
        let public = public_store::open_public_lock(root.path()).map(drop);
        let private = try_flock_exclusive(&open_startup_lock(root.path()).unwrap());
        // The program goes on before anything here can fail.
        go_on.write_all(&[0]).unwrap();
        assert!(start.join().unwrap().unwrap().success());
        assert!(held, "a lock in use refuses a second start");
        assert_eq!(public, Ok(()));
        assert!(private);
    }

    /// The fence's empty coord is not a Kubo. Start rewrites that inode, and
    /// a later start does it again, without a write on the Home directory.
    #[test]
    #[cfg(unix)]
    fn legacy_empty_coord_starts_and_restarts_without_a_home_write() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        prepare_legacy_public_home(home);
        let coord = home.join("ipfs-public-coords.json");
        fs::write(&coord, b"").unwrap();
        fs::set_permissions(&coord, fs::Permissions::from_mode(0o600)).unwrap();
        let ino = coord.metadata().unwrap().ino();
        let names = legacy_home_names(home);
        let _restore = seal_home(home);
        let mut provider = legacy_provider(home);
        let started = provider.public_start(Instant::now() + Duration::from_secs(15));
        let text = fs::read_to_string(&coord).unwrap();
        let started_ino = coord.metadata().unwrap().ino();
        provider.handle(Request::Shutdown);
        let cleared = fs::read(&coord).unwrap();
        started.unwrap();
        assert_eq!(started_ino, ino);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["mode"], "public");
        assert!(value["pid"].as_u64().unwrap() > 0, "{text}");
        assert_eq!(cleared, b"");
        assert_eq!(coord.metadata().unwrap().ino(), ino);
        assert_eq!(legacy_home_names(home), names);
        assert!(!home.join("ipfs-public-coords.tmp").exists());
        assert_eq!(
            fs::read_to_string(home.join("ipfs-public-startup.lock")).unwrap(),
            "public"
        );
        let again = provider.public_start(Instant::now() + Duration::from_secs(15));
        let rewritten = fs::read_to_string(&coord).unwrap();
        provider.handle(Request::Shutdown);
        again.unwrap();
        assert_eq!(coord.metadata().unwrap().ino(), ino);
        assert!(rewritten.contains("\"mode\": \"public\""), "{rewritten}");
        assert_eq!(legacy_home_names(home), names);
        assert!(!home.join("ipfs-repo").exists());
        assert!(!home.join("ipfs-startup.lock").exists());
    }

    /// A dead legacy coord is emptied on its own inode. Unlink needs a write
    /// on the Home directory, which this start does not have.
    #[test]
    #[cfg(unix)]
    fn legacy_stale_coord_is_cleared_without_unlinking() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        prepare_legacy_public_home(home);
        let mut gone = Command::new("true").spawn().unwrap();
        let gone_pid = gone.id();
        let identity = elastos_common::process_identity::process_identity(gone_pid)
            .unwrap()
            .unwrap();
        gone.wait().unwrap();
        let coord = home.join("ipfs-public-coords.json");
        fs::write(
            &coord,
            serde_json::to_vec(&serde_json::json!({
                "mode": "public",
                "pid": gone_pid,
                "identity": identity,
            }))
            .unwrap(),
        )
        .unwrap();
        fs::set_permissions(&coord, fs::Permissions::from_mode(0o600)).unwrap();
        let ino = coord.metadata().unwrap().ino();
        let names = legacy_home_names(home);
        let _restore = seal_home(home);
        let mut provider = legacy_provider(home);
        let started = provider.public_start(Instant::now() + Duration::from_secs(15));
        let value: serde_json::Value = serde_json::from_slice(&fs::read(&coord).unwrap()).unwrap();
        provider.handle(Request::Shutdown);
        started.unwrap();
        assert_eq!(coord.metadata().unwrap().ino(), ino);
        assert_eq!(value["mode"], "public");
        assert_ne!(value["pid"].as_u64(), Some(u64::from(gone_pid)));
        assert_eq!(legacy_home_names(home), names);
        assert!(!home.join("ipfs-public-coords.tmp").exists());
    }

    /// A non-empty coord that is not JSON still refuses. Only a zero-length
    /// file is the fence's empty inode.
    #[test]
    #[cfg(unix)]
    fn legacy_unreadable_coord_still_refuses_start() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let repo = home.join("ipfs-public-repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join(STORE_MODE_MARKER), PUBLIC_MARKER).unwrap();
        let coord = home.join("ipfs-public-coords.json");
        for bytes in [b"not-json".as_slice(), b"   "] {
            fs::write(&coord, bytes).unwrap();
            assert_public_migration_refused(home, "unreadable");
            assert_eq!(fs::read(&coord).unwrap(), bytes);
        }
    }

    /// An empty coord on the current layout is not the fence's inode.
    /// Temp-and-rename never leaves one, so start still refuses.
    #[test]
    #[cfg(unix)]
    fn empty_current_coord_still_refuses_start() {
        let root = tempfile::tempdir().unwrap();
        let coord = root.path().join(PUBLIC_COORD_FILE);
        fs::create_dir_all(coord.parent().unwrap()).unwrap();
        fs::write(&coord, b"").unwrap();
        assert_public_migration_refused(root.path(), "unreadable");
        assert_eq!(fs::read(&coord).unwrap(), b"");
    }

    #[test]
    #[cfg(unix)]
    fn public_lock_stamped_otherwise_is_refused() {
        // Any non-empty lock without exactly the `public` marker.
        for marker in ["private", "public\n", " ", "publicx"] {
            let root = tempfile::tempdir().unwrap();
            let lock_path = root.path().join(PUBLIC_LOCK_FILE);
            fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
            fs::write(&lock_path, marker).unwrap();
            assert_public_migration_refused(root.path(), "lock belongs to another store");
            assert_eq!(
                fs::read_to_string(root.path().join(PUBLIC_LOCK_FILE)).unwrap(),
                marker
            );
            assert!(!root.path().join(PUBLIC_REPO_DIR).exists(), "{marker:?}");
        }
    }

    /// A zero-length lock is an interrupted creation of the public lock: it
    /// is stamped `public` and the start goes on.
    #[test]
    #[cfg(unix)]
    fn public_empty_startup_lock_is_stamped() {
        let root = tempfile::tempdir().unwrap();
        let lock_path = root.path().join(PUBLIC_LOCK_FILE);
        fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        fs::write(&lock_path, b"").unwrap();
        let mut provider = public_fixture_provider(root.path());
        let api = serve_fixture_api(root.path().join(PUBLIC_REPO_DIR), false);
        let started = provider.public_start(Instant::now() + Duration::from_secs(15));
        let marker = fs::read_to_string(root.path().join(PUBLIC_LOCK_FILE)).unwrap();
        provider.handle(Request::Shutdown);
        api.finish();
        started.unwrap();
        assert_eq!(marker, "public");
    }

    /// A response pipe that the reader closed: every write fails, or only
    /// the flush does.
    struct ClosedOutput {
        fail_write: bool,
    }

    impl Write for ClosedOutput {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            if self.fail_write {
                Err(io::Error::from(io::ErrorKind::BrokenPipe))
            } else {
                Ok(buffer.len())
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        }
    }

    /// The Runtime can close the response pipe while a public request runs.
    /// The wire loop then still leaves through the shared shutdown, so the
    /// owned Kubo is stopped and reaped and its coord removed.
    #[test]
    #[cfg(unix)]
    fn public_child_cleanup_survives_a_closed_response_pipe() {
        for (case, input, fail_write) in [
            ("response write", "{\"op\":\"status\"}\n", true),
            ("response flush", "{\"op\":\"status\"}\n", false),
            ("parse error write", "not json\n", true),
            ("parse error flush", "not json\n", false),
        ] {
            let root = tempfile::tempdir().unwrap();
            let mut provider = public_fixture_provider(root.path());
            let api = serve_fixture_api(root.path().join(PUBLIC_REPO_DIR), false);
            provider
                .public_start(Instant::now() + Duration::from_secs(15))
                .unwrap();
            let pid = provider.runtime.child_pid().unwrap();
            let mut output = ClosedOutput { fail_write };
            let served = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                serve(&mut provider, io::Cursor::new(input), &mut output)
            }));
            let running = !was_waited_for(pid);
            let coord = public_coord_path(root.path()).exists();
            stop_fixture_daemon(&mut provider);
            api.finish();
            assert!(served.is_ok(), "{case}: the wire loop panicked");
            assert!(!running, "{case}: the public Kubo outlived the closed pipe");
            assert!(!coord, "{case}: the public coord was kept");
        }
    }

    #[test]
    #[cfg(unix)]
    fn public_start_refuses_when_repo_lock_held() {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join(PUBLIC_REPO_DIR);
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join(STORE_MODE_MARKER), "public").unwrap();
        fs::write(repo.join("config"), br#"{"Identity":{"PeerID":"held"}}"#).unwrap();
        let mut holder = hold_repo_lock_in_another_process(&repo.join("repo.lock"));
        assert_public_migration_refused(root.path(), "locked by another process");
        let holder_running = holder.try_wait().unwrap().is_none();
        let _ = holder.kill();
        let _ = holder.wait();
        assert!(holder_running, "the lock holder was signalled");
    }

    #[test]
    #[cfg(unix)]
    fn public_swarm_port_in_use_is_not_ready() {
        // When the preferred port is occupied, public start deterministically selects
        // a stable fallback port in 4100..=4899 (#702) and starts cleanly; if start
        // fails, `status` surfaces `last_error`.
        let root = tempfile::tempdir().unwrap();
        let held = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let port = held.local_addr().unwrap().port();
        let mut provider = IpfsProvider::new();
        assert!(matches!(
            provider.init(public_config(root.path(), port)),
            Response::Ok { .. }
        ));
        provider.kubo_binary = Some(kubo_fixture(root.path()));
        let api = serve_fixture_api(root.path().join(PUBLIC_REPO_DIR), false);
        let response = provider.handle(request(serde_json::json!({"op": "ensure_started"})));
        let status = provider.handle(request(serde_json::json!({"op": "status"})));
        stop_fixture_daemon(&mut provider);
        api.finish();
        drop(held);
        let Response::Ok { data: Some(data) } = response else {
            panic!("expected fallback start success, got: {response:?}");
        };
        let fallback_port = data["swarm_port"].as_u64().unwrap() as u16;
        assert_ne!(fallback_port, port);
        assert!((public_store::PUBLIC_FALLBACK_PORT_START
            ..public_store::PUBLIC_FALLBACK_PORT_START + public_store::PUBLIC_FALLBACK_PORT_COUNT)
            .contains(&fallback_port));
        assert_eq!(data["preferred_swarm_port"], port);
        assert_eq!(data["preferred_port_busy"], true);
        let Response::Ok { data: Some(st) } = status else {
            panic!("expected status ok, got: {status:?}");
        };
        assert_eq!(st["swarm_port"], fallback_port);
        assert_eq!(st["preferred_port_busy"], true);
    }

    #[test]
    #[cfg(unix)]
    fn public_daemon_exit_during_start_reports_its_stderr() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_fixture_provider(root.path());
        provider.kubo_binary = Some(kubo_fixture_with(
            root.path(),
            "echo 'listen udp4 0.0.0.0:4123: bind: address already in use' >&2; exit 1; ",
        ));
        let started = Instant::now();
        let response = provider.handle(request(serde_json::json!({"op": "ensure_started"})));
        let elapsed = started.elapsed();
        assert_eq!(error_code(&response), "not_ready");
        assert!(
            error_message(&response).contains("0.0.0.0:4123: bind: address already in use"),
            "{response:?}"
        );
        assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
        assert!(provider.runtime.child_pid().is_none());
        assert!(!public_coord_path(root.path()).exists());
    }

    #[test]
    #[cfg(unix)]
    fn public_coord_written_at_spawn_before_health() {
        assert_eq!(PUBLIC_START_DEADLINE, Duration::from_secs(50));
        let root = tempfile::tempdir().unwrap();
        // The stand-in never answers health: no API listens.
        let mut provider = public_fixture_provider(root.path());
        let coord_path = root.path().join(PUBLIC_COORD_FILE);
        let observer = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(coord) = fs::read(&coord_path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<PublicCoord>(&bytes).ok())
                {
                    let live = elastos_common::process_identity::process_identity(coord.pid)
                        .ok()
                        .flatten();
                    return Some((coord, live));
                }
                if Instant::now() > deadline {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let started = Instant::now();
        let result = provider.public_start(started + Duration::from_secs(4));
        let elapsed = started.elapsed();
        let (coord, live) = observer.join().unwrap().expect("no coord during startup");
        let error = result.unwrap_err();
        assert!(error.contains("not ready within"), "{error}");
        assert_eq!(coord.mode, "public");
        assert_eq!(live.as_deref(), Some(coord.identity.as_str()));
        assert_eq!(coord.pid, fixture_pid(&root.path().join(PUBLIC_REPO_DIR)));
        assert!(elapsed >= Duration::from_secs(2), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
        assert!(provider.runtime.child_pid().is_none());
        assert!(was_waited_for(coord.pid), "the child was not reaped");
        assert!(!root.path().join(PUBLIC_COORD_FILE).exists());
    }

    #[test]
    #[cfg(unix)]
    fn public_shutdown_stops_kubo() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_fixture_provider(root.path());
        let api = serve_fixture_api(root.path().join(PUBLIC_REPO_DIR), false);
        provider
            .public_start(Instant::now() + Duration::from_secs(15))
            .unwrap();
        let pid = provider.runtime.child_pid().unwrap();
        assert!(public_coord_path(root.path()).exists());
        let started = Instant::now();
        let response = provider.handle(Request::Shutdown);
        let elapsed = started.elapsed();
        let requests = api.finish();
        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        assert!(
            elapsed < PUBLIC_TERM_WAIT,
            "SIGTERM was not sent: {elapsed:?}"
        );
        assert!(provider.runtime.child_pid().is_none());
        assert!(was_waited_for(pid));
        assert!(!public_coord_path(root.path()).exists());
        assert!(
            requests
                .iter()
                .all(|line| line.starts_with("POST /api/v0/id")),
            "{requests:?}"
        );
        assert_eq!(provider.runtime.wire_state(), KuboState::Cold);
    }

    #[test]
    #[cfg(unix)]
    fn public_shutdown_kills_and_reaps_child_within_bridge_timeout() {
        assert!(PUBLIC_SHUTDOWN_BOUND < Duration::from_millis(4500));
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_fixture_provider(root.path());
        provider.kubo_binary = Some(kubo_fixture_ignoring_term(root.path()));
        let api = serve_fixture_api(root.path().join(PUBLIC_REPO_DIR), true);
        provider
            .public_start(Instant::now() + Duration::from_secs(15))
            .unwrap();
        let pid = provider.runtime.child_pid().unwrap();
        let started = Instant::now();
        let response = provider.handle(Request::Shutdown);
        let elapsed = started.elapsed();
        let requests = api.finish();
        assert!(matches!(response, Response::Ok { .. }), "{response:?}");
        assert!(elapsed >= PUBLIC_TERM_WAIT, "{elapsed:?}");
        assert!(elapsed < Duration::from_millis(4500), "{elapsed:?}");
        assert!(was_waited_for(pid));
        assert!(!public_coord_path(root.path()).exists());
        assert_eq!(requests.len(), 1, "{requests:?}");
    }

    #[test]
    #[cfg(unix)]
    fn public_op_uses_one_whole_deadline() {
        let kubo = canned_kubo(|line| {
            if line.starts_with("POST /api/v0/pin/add") {
                Some((
                    Duration::from_secs(15),
                    http_answer("200 OK", &format!(r#"{{"Pins":["{CAR_V1_ROOT}"]}}"#)),
                ))
            } else {
                None
            }
        });
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_ready_provider(root.path(), kubo.port);
        let started = Instant::now();
        let response = provider.handle(request(
            serde_json::json!({"op": "runtime_public_pin", "cid": CAR_V1_ROOT}),
        ));
        let elapsed = started.elapsed();
        stop_fixture_daemon(&mut provider);
        let requests = kubo.finish();
        assert_eq!(error_code(&response), "pin_failed", "{response:?}");
        assert!(elapsed >= Duration::from_secs(19), "{elapsed:?}");
        // One whole 20 s deadline, with room for a loaded CI runner (20.509 s seen on
        // 4 Dec). Two deadlines would take about 35 s (15 s pin/add plus 20 s pin/ls).
        assert!(elapsed < Duration::from_secs(25), "{elapsed:?}");
        assert_eq!(requests.len(), 2, "{requests:?}");
        assert!(requests[1].0.starts_with("POST /api/v0/pin/ls"));
    }

    #[test]
    #[cfg(unix)]
    fn import_refuses_wrong_header_root_before_any_rpc() {
        let kubo = canned_kubo(|_| now_answer("200 OK", ""));
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_ready_provider(root.path(), kubo.port);
        let v0 = hex(CAR_V0_ROOT_HEX);
        let v1 = hex(CAR_V1_ROOT_HEX);
        let oversized = vec![0u8; MAX_PUBLIC_CAR_BYTES as usize + 1];
        let mut responses = Vec::new();
        for (root_cid, car) in [
            (
                CAR_V0_ROOT,
                car_with_roots(std::slice::from_ref(&v1), b"block"),
            ),
            (
                CAR_V0_ROOT,
                car_with_roots(&[v0.clone(), v1.clone()], b"block"),
            ),
            (CAR_V0_ROOT, b"not a car".to_vec()),
            (CAR_V0_ROOT, oversized),
            (
                "../escape",
                car_with_roots(std::slice::from_ref(&v0), b"block"),
            ),
        ] {
            responses.push(provider.handle(request(serde_json::json!({
                "op": "runtime_public_import_car", "root": root_cid,
                "car_base64": BASE64.encode(car),
            }))));
        }
        stop_fixture_daemon(&mut provider);
        let requests = kubo.finish();
        for response in &responses {
            assert_eq!(error_code(response), "invalid_car", "{response:?}");
        }
        assert!(requests.is_empty(), "{requests:?}");
    }

    #[test]
    #[cfg(unix)]
    fn import_empty_success_stream_is_ok() {
        let kubo = canned_kubo(|_| now_answer("200 OK", ""));
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_ready_provider(root.path(), kubo.port);
        let car = car_with_roots(&[hex(CAR_V1_ROOT_HEX)], b"block bytes");
        let response = provider.handle(request(serde_json::json!({
            "op": "runtime_public_import_car", "root": CAR_V1_ROOT,
            "car_base64": BASE64.encode(&car),
        })));
        stop_fixture_daemon(&mut provider);
        let requests = kubo.finish();
        let Response::Ok { data: Some(data) } = response else {
            panic!("import failed: {response:?}");
        };
        assert_eq!(data, serde_json::json!({"imported": true}));
        assert_eq!(requests.len(), 1);
        let (line, body) = &requests[0];
        assert!(line.starts_with("POST /api/v0/dag/import?"), "{line}");
        for pair in [
            "pin-roots=false",
            "fast-provide-root=false",
            "allow-big-block=false",
            "stats=false",
        ] {
            assert!(line.contains(pair), "{line}");
        }
        assert!(body
            .windows(car.len())
            .any(|window| window == car.as_slice()));
    }

    #[test]
    #[cfg(unix)]
    fn import_error_event_is_an_error() {
        for body in [
            r#"{"Message":"block is over 2MiB","Code":0,"Type":"error"}"#.to_string(),
            format!(
                r#"{{"Root":{{"Cid":{{"/":"{CAR_V1_ROOT}"}},"PinErrorMsg":"blocks missing"}}}}"#
            ),
            "not json".to_string(),
        ] {
            let answer = body.clone();
            let kubo = canned_kubo(move |_| now_answer("200 OK", &format!("{answer}\n")));
            let root = tempfile::tempdir().unwrap();
            let mut provider = public_ready_provider(root.path(), kubo.port);
            let response = provider.handle(request(serde_json::json!({
                "op": "runtime_public_import_car", "root": CAR_V1_ROOT,
                "car_base64": BASE64.encode(car_with_roots(&[hex(CAR_V1_ROOT_HEX)], b"")),
            })));
            stop_fixture_daemon(&mut provider);
            kubo.finish();
            assert_eq!(
                error_code(&response),
                "import_failed",
                "{body}: {response:?}"
            );
        }
    }

    #[test]
    #[cfg(unix)]
    fn pin_checks_recursive_listing() {
        let other = CAR_V0_ROOT;
        for (keys, pinned) in [
            (
                format!(r#"{{"{CAR_V1_ROOT}":{{"Type":"recursive"}}}}"#),
                true,
            ),
            (
                format!(r#"{{"{CAR_V1_ROOT}":{{"Type":"indirect"}}}}"#),
                false,
            ),
            (format!(r#"{{"{other}":{{"Type":"recursive"}}}}"#), false),
            (
                format!(
                    r#"{{"{CAR_V1_ROOT}":{{"Type":"recursive"}},"{other}":{{"Type":"recursive"}}}}"#
                ),
                false,
            ),
            ("{}".to_string(), false),
        ] {
            let listing = format!(r#"{{"Keys":{keys}}}"#);
            let kubo = canned_kubo(move |line| {
                if line.starts_with("POST /api/v0/pin/add") {
                    now_answer("200 OK", &format!(r#"{{"Pins":["{CAR_V1_ROOT}"]}}"#))
                } else {
                    now_answer("200 OK", &listing)
                }
            });
            let root = tempfile::tempdir().unwrap();
            let mut provider = public_ready_provider(root.path(), kubo.port);
            let response = provider.handle(request(
                serde_json::json!({"op": "runtime_public_pin", "cid": CAR_V1_ROOT}),
            ));
            stop_fixture_daemon(&mut provider);
            let requests = kubo.finish();
            if pinned {
                let Response::Ok { data: Some(data) } = response else {
                    panic!("{keys}: {response:?}");
                };
                assert_eq!(
                    data,
                    serde_json::json!({"cid": CAR_V1_ROOT, "pinned": true})
                );
            } else {
                assert_eq!(error_code(&response), "pin_failed", "{keys}");
            }
            assert!(requests[0].0.starts_with(&format!(
                "POST /api/v0/pin/add?arg={CAR_V1_ROOT}&recursive=true&offline=true"
            )));
            assert!(requests[1].0.starts_with(&format!(
                "POST /api/v0/pin/ls?arg={CAR_V1_ROOT}&type=recursive&offline=true"
            )));
        }
    }

    #[test]
    #[cfg(unix)]
    fn provide_error_event_is_an_error() {
        let events = r#"{"Extra":"","ID":"","Responses":null,"Type":3}"#;
        for (status, body, provided) in [
            ("200 OK", format!("{events}\n{events}\n"), true),
            ("200 OK", String::new(), true),
            (
                "200 OK",
                format!("{events}\n{{\"Message\":\"failed to provide\",\"Code\":0,\"Type\":\"error\"}}\n"),
                false,
            ),
            (
                "500 Internal Server Error",
                r#"{"Message":"cannot provide, no connected peers","Code":0,"Type":"error"}"#
                    .to_string(),
                false,
            ),
        ] {
            let answer = body.clone();
            let kubo = canned_kubo(move |_| now_answer(status, &answer));
            let root = tempfile::tempdir().unwrap();
            let mut provider = public_ready_provider(root.path(), kubo.port);
            let response = provider.handle(request(serde_json::json!({
                "op": "runtime_public_provide", "cid": CAR_V1_ROOT, "timeout_secs": 10,
            })));
            stop_fixture_daemon(&mut provider);
            let requests = kubo.finish();
            assert!(requests[0]
                .0
                .starts_with(&format!("POST /api/v0/routing/provide?arg={CAR_V1_ROOT} ")));
            if provided {
                let Response::Ok { data: Some(data) } = response else {
                    panic!("{body}: {response:?}");
                };
                assert_eq!(data, serde_json::json!({"cid": CAR_V1_ROOT, "provided": true}));
            } else {
                assert_eq!(error_code(&response), "announce_failed", "{body}");
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn provide_timeout_is_an_error() {
        let kubo = canned_kubo(|_| None);
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_ready_provider(root.path(), kubo.port);
        let started = Instant::now();
        let response = provider.handle(request(serde_json::json!({
            "op": "runtime_public_provide", "cid": CAR_V1_ROOT, "timeout_secs": 1,
        })));
        let elapsed = started.elapsed();
        let refused = provider.handle(request(serde_json::json!({
            "op": "runtime_public_provide", "cid": CAR_V1_ROOT, "timeout_secs": 121,
        })));
        stop_fixture_daemon(&mut provider);
        kubo.finish();
        assert_eq!(error_code(&response), "announce_failed", "{response:?}");
        assert!(elapsed < Duration::from_millis(1500), "{elapsed:?}");
        assert_eq!(error_code(&refused), "announce_failed");
    }

    #[test]
    #[cfg(unix)]
    fn public_ops_need_a_started_store() {
        let kubo = canned_kubo(|_| now_answer("200 OK", "{}"));
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_ready_provider(root.path(), kubo.port);
        stop_fixture_daemon(&mut provider);
        for op in [
            serde_json::json!({"op": "runtime_public_pin", "cid": CAR_V1_ROOT}),
            serde_json::json!({"op": "runtime_public_provide", "cid": CAR_V1_ROOT, "timeout_secs": 1}),
            serde_json::json!({"op": "runtime_public_peers"}),
        ] {
            assert_eq!(
                error_code(&provider.handle(request(op.clone()))),
                "not_ready",
                "{op}"
            );
        }
        assert!(kubo.finish().is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn public_peers_counts_swarm_peers() {
        let kubo =
            canned_kubo(|_| now_answer("200 OK", r#"{"Peers":[{"Peer":"a"},{"Peer":"b"}]}"#));
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_ready_provider(root.path(), kubo.port);
        let response = provider.handle(request(serde_json::json!({"op": "runtime_public_peers"})));
        stop_fixture_daemon(&mut provider);
        let requests = kubo.finish();
        let Response::Ok { data: Some(data) } = response else {
            panic!("{response:?}");
        };
        assert_eq!(data, serde_json::json!({"peers": 2}));
        assert!(requests[0].0.starts_with("POST /api/v0/swarm/peers"));
    }

    #[test]
    fn export_car_refuses_oversize() {
        let car = vec![7u8; 100];
        let answer = car.clone();
        let kubo = canned_kubo_with(accept_kubo_request, move |_| {
            let mut reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                answer.len()
            )
            .into_bytes();
            reply.extend_from_slice(&answer);
            Some((Duration::ZERO, reply))
        });
        let root = tempfile::tempdir().unwrap();
        let mut provider = serving_fixture_provider(root.path(), kubo.port);
        let export = |provider: &mut IpfsProvider, max_bytes: u64| {
            provider.handle(request(serde_json::json!({
                "op": "runtime_export_car", "cid": CAR_V1_ROOT, "max_bytes": max_bytes,
            })))
        };
        let over = export(&mut provider, 99);
        let exact = export(&mut provider, 100);
        let zero = export(&mut provider, 0);
        let above_bound = export(&mut provider, MAX_PUBLIC_CAR_BYTES + 1);
        let requests = kubo.finish();
        assert_eq!(error_code(&over), "export_failed");
        assert!(
            error_message(&over).contains("exceeds 99 bytes"),
            "{over:?}"
        );
        let Response::Ok { data: Some(data) } = exact else {
            panic!("{exact:?}");
        };
        assert_eq!(
            BASE64.decode(data["car_base64"].as_str().unwrap()).unwrap(),
            car
        );
        assert_eq!(error_code(&zero), "export_failed");
        assert_eq!(error_code(&above_bound), "export_failed");
        assert_eq!(requests.len(), 2, "{requests:?}");
        for (line, _) in &requests {
            assert!(
                line.starts_with(&format!(
                    "POST /api/v0/dag/export?arg={CAR_V1_ROOT}&offline=true "
                )),
                "{line}"
            );
        }
    }

    /// Kubo 0.40.1's own default bootstrap list: its built-in AutoConf
    /// fallback, which `kubo init` writes as `auto`.
    const KUBO_DEFAULT_BOOTSTRAP: [&str; 7] = [
        "/dnsaddr/bootstrap.libp2p.io/p2p/QmNnooDu7bfjPFoTZYxMNLWUQJyrVwtbZg5gBMjTezGAJN",
        "/dnsaddr/bootstrap.libp2p.io/p2p/QmQCU2EcMqAqQPR2i9bChDtGNJchTbq5TbXJJ16u19uLTa",
        "/dnsaddr/bootstrap.libp2p.io/p2p/QmbLHAnMoJPWSCR5Zhtx6BHJX9KiKNN6tpvbUcqanj75Nb",
        "/dnsaddr/bootstrap.libp2p.io/p2p/QmcZf59bWwK5XFi76CZX8cbJ4BhTzzA3gU1ZjYZcYW3dwt",
        "/dnsaddr/va1.bootstrap.libp2p.io/p2p/12D3KooWKnDdG3iXw9eTFijk3EWSunZcFi54Zka4wmtqtt6rPxc8",
        "/ip4/104.131.131.82/tcp/4001/p2p/QmaCpDMGvV2BGHeYERUEnRQAwe3N8SzbUtfsmvsqQLuvuJ",
        "/ip4/104.131.131.82/udp/4001/quic-v1/p2p/QmaCpDMGvV2BGHeYERUEnRQAwe3N8SzbUtfsmvsqQLuvuJ",
    ];

    /// Keeps a real online Kubo off the public network: it dials no address
    /// outside 127.0.0.0/8 and resolves no DNS name.
    fn confine_kubo_to_loopback(config: &mut serde_json::Value) {
        config["Swarm"]["AddrFilters"] = serde_json::json!([
            "/ip4/0.0.0.0/ipcidr/2",
            "/ip4/64.0.0.0/ipcidr/3",
            "/ip4/96.0.0.0/ipcidr/4",
            "/ip4/112.0.0.0/ipcidr/5",
            "/ip4/120.0.0.0/ipcidr/6",
            "/ip4/124.0.0.0/ipcidr/7",
            "/ip4/126.0.0.0/ipcidr/8",
            "/ip4/128.0.0.0/ipcidr/1",
            "/ip6/::/ipcidr/0",
        ]);
        config["DNS"]["Resolvers"] = serde_json::json!({".": "https://127.0.0.1:9/dns-query"});
    }

    /// The shipped Kubo in both modes on one data root. Needs
    /// `ELASTOS_TEST_KUBO=<kubo 0.40.1 binary>`; the public daemon is kept
    /// on loopback by `confine_kubo_to_loopback`.
    #[test]
    #[ignore = "needs ELASTOS_TEST_KUBO"]
    #[cfg(unix)]
    fn public_mode_real_kubo() {
        let kubo = PathBuf::from(std::env::var("ELASTOS_TEST_KUBO").expect("ELASTOS_TEST_KUBO"));
        let root = tempfile::tempdir().unwrap();
        // The private store holds the metadata and exports its CAR.
        let mut private = cold_fixture_provider(root.path());
        private.kubo_binary = Some(kubo.clone());
        let mut public = IpfsProvider::new();
        let init = public.init(public_config_with(
            root.path(),
            unshared_port(),
            &KUBO_DEFAULT_BOOTSTRAP,
            &[],
        ));
        public.kubo_binary = Some(kubo);
        public.public.as_mut().unwrap().config_hook = Some(confine_kubo_to_loopback);
        let refs_local = |provider: &IpfsProvider| -> Result<Vec<String>, String> {
            let response = ureq::post(&kubo_rpc_url(
                provider.runtime.api_port(),
                "refs/local",
                &[],
            ))
            .timeout(Duration::from_secs(10))
            .call()
            .map_err(|e| e.to_string())?;
            let mut refs: Vec<String> = response
                .into_string()
                .map_err(|e| e.to_string())?
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .filter_map(|line| line["Ref"].as_str().map(str::to_owned))
                .collect();
            refs.sort();
            Ok(refs)
        };
        let checks = (|| -> Result<(), String> {
            if !matches!(init, Response::Ok { .. }) {
                return Err(format!("public init: {init:?}"));
            }
            let added = private.add_bytes(
                &BASE64.encode(br#"{"name":"public metadata fixture"}"#),
                "metadata.json",
                true,
                false,
                None,
                None,
            );
            let Response::Ok { data: Some(added) } = added else {
                return Err(format!("private add: {added:?}"));
            };
            let cid = added["cid"].as_str().ok_or("no cid")?.to_string();
            let exported = private.handle(request(serde_json::json!({
                "op": "runtime_export_car", "cid": cid, "max_bytes": 1024 * 1024,
            })));
            let Response::Ok {
                data: Some(exported),
            } = exported
            else {
                return Err(format!("export: {exported:?}"));
            };
            let car_base64 = exported["car_base64"].as_str().ok_or("no car")?.to_string();
            let car = BASE64.decode(&car_base64).map_err(|e| e.to_string())?;
            if car_header_roots(&car)? != [cid.as_str()] {
                return Err("exported CAR header does not name the root".into());
            }

            let started = public.handle(request(serde_json::json!({"op": "ensure_started"})));
            if !matches!(started, Response::Ok { .. }) {
                return Err(format!("public start: {started:?}"));
            }
            let repo = root.path().join(PUBLIC_REPO_DIR);
            let config: serde_json::Value =
                serde_json::from_slice(&fs::read(repo.join("config")).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            if config["Bootstrap"] != serde_json::json!(KUBO_DEFAULT_BOOTSTRAP) {
                return Err(format!("Bootstrap: {}", config["Bootstrap"]));
            }
            let shown: serde_json::Value =
                ureq::post(&kubo_rpc_url(public.runtime.api_port(), "config/show", &[]))
                    .call()
                    .map_err(|e| e.to_string())?
                    .into_json()
                    .map_err(|e| e.to_string())?;
            if shown["Addresses"]["Gateway"] != serde_json::json!([]) {
                return Err(format!("gateway: {}", shown["Addresses"]["Gateway"]));
            }
            check_public_hardening_config(&shown)?;
            let pid = public.runtime.child_pid().ok_or("no child")?;

            // A CAR whose header root differs is refused before any RPC.
            let before = refs_local(&public)?;
            let header_length = car[0] as usize;
            let wrong = car_with_roots(&[hex(CAR_V1_ROOT_HEX)], &car[1 + header_length..]);
            let refused = public.handle(request(serde_json::json!({
                "op": "runtime_public_import_car", "root": cid,
                "car_base64": BASE64.encode(wrong),
            })));
            if error_code(&refused) != "invalid_car" || refs_local(&public)? != before {
                return Err(format!("wrong-root CAR: {refused:?}"));
            }
            let imported = public.handle(request(serde_json::json!({
                "op": "runtime_public_import_car", "root": cid, "car_base64": car_base64,
            })));
            if !matches!(imported, Response::Ok { .. }) {
                return Err(format!("import: {imported:?}"));
            }
            let pinned = public.handle(request(
                serde_json::json!({"op": "runtime_public_pin", "cid": cid}),
            ));
            if !matches!(pinned, Response::Ok { .. }) {
                return Err(format!("pin: {pinned:?}"));
            }
            let status =
                public.handle(request(serde_json::json!({"op": "pin_status", "cid": cid})));
            if !matches!(&status, Response::Ok { data: Some(data) } if data["pinned"] == true) {
                return Err(format!("pin status: {status:?}"));
            }
            // The daemon holds no connection outside loopback and binds no mDNS UDP:5353 socket.
            match Command::new("lsof")
                .args(["-a", "-n", "-P", "-i", "-p", &pid.to_string()])
                .output()
            {
                Ok(out) => {
                    if !out.status.success() {
                        return Err(format!(
                            "lsof exited with {:?}: {}",
                            out.status.code(),
                            String::from_utf8_lossy(&out.stderr)
                        ));
                    }
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let remote: Vec<String> = stdout
                        .lines()
                        .filter(|line| line.contains("->") && !line.contains("->127.0.0.1:"))
                        .map(str::to_owned)
                        .collect();
                    if !remote.is_empty() {
                        return Err(format!("non-loopback connections: {remote:?}"));
                    }
                    let mdns_sockets: Vec<String> = stdout
                        .lines()
                        .filter(|line| line.contains("UDP") && line.contains(":5353"))
                        .map(str::to_owned)
                        .collect();
                    if !mdns_sockets.is_empty() {
                        return Err(format!(
                            "unexpected mDNS UDP:5353 listeners: {mdns_sockets:?}"
                        ));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => return Err(format!("lsof invocation failed: {err}")),
            }
            Ok(())
        })();
        let shutdown = public.handle(Request::Shutdown);
        stop_fixture_daemon(&mut private);
        checks.unwrap();
        assert!(matches!(shutdown, Response::Ok { .. }), "{shutdown:?}");
        assert!(!public_coord_path(root.path()).exists());
    }

    #[test]
    #[cfg(unix)]
    fn public_ensure_started_identity_failure_kills_child_removes_coord_and_releases_lock() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_fixture_provider(root.path());
        let repo = root.path().join(PUBLIC_REPO_DIR);
        let started_path = repo.with_extension("started");
        let addr_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let reserved_port = addr_listener.local_addr().unwrap().port();
        drop(addr_listener);

        let body_good = serde_json::json!({
            "ID": "fixture-peer",
            "Addresses": [
                format!("/ip4/127.0.0.1/tcp/{}", provider.public.as_ref().unwrap().settings.swarm_port),
                format!("/ip4/127.0.0.1/udp/{}/quic-v1", provider.public.as_ref().unwrap().settings.swarm_port),
                format!("/ip6/::1/tcp/{}", provider.public.as_ref().unwrap().settings.swarm_port),
                format!("/ip6/::1/udp/{}/quic-v1", provider.public.as_ref().unwrap().settings.swarm_port),
            ]
        })
        .to_string();
        let server_thread = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(12);
            let port = loop {
                if let Ok(address) = fs::read_to_string(&started_path) {
                    if let Some(port) = address
                        .rsplit('/')
                        .next()
                        .and_then(|v| v.parse::<u16>().ok())
                    {
                        break port;
                    }
                }
                assert!(
                    Instant::now() < deadline,
                    "public daemon never wrote .started"
                );
                std::thread::sleep(Duration::from_millis(10));
            };
            let _ = reserved_port;
            let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
            listener.set_nonblocking(true).unwrap();
            // Call 1 (`public_await_health` -> `/api/v0/id`): succeed with valid Addresses.
            let mut s1 = accept_in_time(|| listener.accept());
            let _ = read_bounded_fixture_headers(&mut s1);
            s1.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body_good.len(),
                    body_good
                )
                .as_bytes(),
            )
            .unwrap();
            // Call 2 (`public_ensure_started` -> `/api/v0/id`): return JSON lacking `"ID"`.
            let mut s2 = accept_in_time(|| listener.accept());
            let _ = read_bounded_fixture_headers(&mut s2);
            let missing_id = "{}";
            s2.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    missing_id.len(),
                    missing_id
                )
                .as_bytes(),
            )
            .unwrap();
        });

        let resp = provider.public_ensure_started(Instant::now() + Duration::from_secs(15));
        server_thread.join().unwrap();
        assert_eq!(error_code(&resp), "not_ready");
        assert!(
            provider.runtime.child_pid().is_none(),
            "child must be reaped"
        );
        assert_eq!(provider.runtime.wire_state(), KuboState::Error);
        assert!(
            !public_coord_path(root.path()).exists(),
            "coord must be removed after /api/v0/id failure"
        );
        #[cfg(unix)]
        fn wait_flock_exclusive(file: &fs::File) -> bool {
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline {
                if try_flock_exclusive(file) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            try_flock_exclusive(file)
        }
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.path().join(PUBLIC_LOCK_FILE))
            .unwrap();
        assert!(
            wait_flock_exclusive(&lock),
            "startup lock must be released after /api/v0/id failure"
        );
        if let Ok(pid_str) = fs::read_to_string(repo.with_extension("pid")) {
            if let Ok(pid) = pid_str.trim().parse::<u32>() {
                assert!(was_waited_for(pid), "spawned Kubo pid {pid} must be reaped");
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn public_health_failure_stops_child_removes_coord_and_allows_restart() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = public_fixture_provider(root.path());
        let repo = root.path().join(PUBLIC_REPO_DIR);
        let api1 = serve_fixture_api(repo.clone(), false);
        let started = provider.public_ensure_started(Instant::now() + Duration::from_secs(15));
        assert!(matches!(started, Response::Ok { .. }), "{started:?}");
        let old_pid = provider
            .runtime
            .child_pid()
            .expect("ready public child pid");
        assert!(public_coord_path(root.path()).exists());
        // Simulate RPC endpoint dying while the Kubo child is still alive.
        api1.finish();

        let health = provider.handle_public(Request::Health);
        match &health {
            Response::Ok { data: Some(d) } => {
                assert_eq!(d["healthy"], false);
                assert_eq!(d["state"], "error");
                assert_eq!(d["reason"], "health_check_failed");
            }
            other => panic!("expected health_check_failed Ok payload, got {other:?}"),
        }
        assert!(provider.runtime.child_pid().is_none());
        assert!(
            was_waited_for(old_pid),
            "unhealthy public child pid {old_pid} must be stopped and reaped"
        );
        assert!(
            !public_coord_path(root.path()).exists(),
            "public coord must be removed after stopping unhealthy child"
        );
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(root.path().join(PUBLIC_LOCK_FILE))
            .unwrap();
        let release_deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < release_deadline && !try_flock_exclusive(&lock) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            try_flock_exclusive(&lock),
            "startup lock must be released once unhealthy public child is reaped"
        );
        drop(lock);

        // Subsequent EnsureStarted cleanly starts a replacement child without repo/startup lock wedging.
        let _ = fs::remove_file(repo.with_extension("started"));
        let _ = fs::remove_file(repo.with_extension("pid"));
        let api2 = serve_fixture_api(repo, false);
        let restarted = provider.public_ensure_started(Instant::now() + Duration::from_secs(15));
        assert!(matches!(restarted, Response::Ok { .. }), "{restarted:?}");
        assert!(provider.runtime.is_ready());
        let _ = provider.handle_public(Request::Shutdown);
        api2.finish();
    }

    #[test]
    #[cfg(unix)]
    fn ensure_kubo_retires_unreaped_child_before_starting() {
        let root = tempfile::tempdir().unwrap();
        let mut provider = cold_fixture_provider(root.path());
        provider.kubo_binary = None;
        let child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        write_coord_file(
            root.path(),
            &CoordFile {
                kubo_pid: pid,
                kubo_birth: None,
                api_port: 5001,
                gateway_port: 8080,
                started_at: 1,
                last_used: 1,
                offline: true,
                synced: true,
            },
        );
        provider.runtime = KuboRuntime::Unreaped {
            child,
            last_error: Some("stale error".to_string()),
            _lock: None,
        };
        assert!(provider.ensure_kubo().is_err());
        assert!(
            was_waited_for(pid),
            "ensure_kubo must kill/reap any Unreaped child instead of dropping ownership"
        );
        assert!(provider.runtime.child_pid().is_none());
        assert!(read_coord_file(root.path()).is_none());
    }

    #[test]
    #[cfg(unix)]
    fn starting_child_drop_kills_private_child_and_removes_coord_without_commit() {
        let root = tempfile::tempdir().unwrap();
        let child = Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        write_coord_file(
            root.path(),
            &CoordFile {
                kubo_pid: pid,
                kubo_birth: None,
                api_port: 12345,
                gateway_port: 0,
                started_at: 1,
                last_used: 1,
                offline: true,
                synced: true,
            },
        );
        assert!(coord_file_path(root.path()).exists());
        {
            let _guard = StartingChild::new_private(child, root.path(), 12345, 0);
            // Drop without calling `.commit_ready(...)`
        }
        assert!(
            was_waited_for(pid),
            "StartingChild::Drop must kill & reap child"
        );
        assert!(
            !coord_file_path(root.path()).exists(),
            "StartingChild::Drop must remove owned coord file"
        );
    }

    #[test]
    fn public_swarm_fallback_port_is_deterministic_per_repo_and_in_range() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let repo_a = dir_a.path().join(PUBLIC_REPO_DIR);
        let repo_b = dir_b.path().join(PUBLIC_REPO_DIR);

        let slot_a1 = public_store::deterministic_fallback_port_slot(&repo_a);
        let slot_a2 = public_store::deterministic_fallback_port_slot(&repo_a);
        assert_eq!(slot_a1, slot_a2);
        assert!((public_store::PUBLIC_FALLBACK_PORT_START
            ..public_store::PUBLIC_FALLBACK_PORT_START + public_store::PUBLIC_FALLBACK_PORT_COUNT)
            .contains(&slot_a1));
        // After directory creation, canonical resolution still picks the exact same slot.
        fs::create_dir_all(&repo_a).unwrap();
        assert_eq!(
            public_store::deterministic_fallback_port_slot(&repo_a),
            slot_a1
        );

        // Hold an ephemeral preferred port with TCP so select_public_swarm_port falls back.
        let holder = std::net::TcpListener::bind(("0.0.0.0", 0)).unwrap();
        let busy_preferred = holder.local_addr().unwrap().port();
        let (chosen, preferred_busy) =
            public_store::select_public_swarm_port(busy_preferred, &repo_a).unwrap();
        assert!(preferred_busy);
        assert_ne!(chosen, busy_preferred);
        assert!((public_store::PUBLIC_FALLBACK_PORT_START
            ..public_store::PUBLIC_FALLBACK_PORT_START + public_store::PUBLIC_FALLBACK_PORT_COUNT)
            .contains(&chosen));
        // Calling twice while the same condition holds yields the identical deterministic port.
        let (chosen2, preferred_busy2) =
            public_store::select_public_swarm_port(busy_preferred, &repo_a).unwrap();
        assert_eq!((chosen, preferred_busy), (chosen2, preferred_busy2));
        // Distinct repo generally maps to a distinct deterministic slot (when slots don't collide).
        let _slot_b = public_store::deterministic_fallback_port_slot(&repo_b);
    }

    /// Real 2-node Kubo integration test for #702:
    /// 1. Hold preferred port so Node A chooses a deterministic fallback port in 4100..=4899.
    /// 2. Restart Node A and confirm it selects the exact same deterministic fallback port.
    /// 3. Start real Kubo Node B, dial Node A on that fallback port, and fetch a pinned CID.
    #[test]
    #[ignore = "needs ELASTOS_TEST_KUBO"]
    #[cfg(unix)]
    fn public_mode_fallback_port_stable_across_restarts_and_peer_fetch_real_kubo() {
        let kubo = PathBuf::from(std::env::var("ELASTOS_TEST_KUBO").expect("ELASTOS_TEST_KUBO"));
        let holder = std::net::TcpListener::bind(("0.0.0.0", 0)).unwrap();
        let busy_preferred = holder.local_addr().unwrap().port();

        let root_a = tempfile::tempdir().unwrap();
        let root_b = tempfile::tempdir().unwrap();

        let start_node_a = || {
            let mut node = IpfsProvider::new();
            let init = node.init(public_config_with(
                root_a.path(),
                busy_preferred,
                &[],
                &["/ip4/127.0.0.1/udp/4001/quic-v1/p2p/12D3KooWNieM3HRBJdVqaQucZEJdqA3oWKrKf3Gx3hp2cmtR9GNK"],
            ));
            assert!(matches!(init, Response::Ok { .. }), "{init:?}");
            node.kubo_binary = Some(kubo.clone());
            node.public.as_mut().unwrap().config_hook = Some(confine_kubo_to_loopback);
            node
        };

        let mut node_a = start_node_a();
        let started_a1 = node_a.handle(request(serde_json::json!({"op": "ensure_started"})));
        let Response::Ok { data: Some(data1) } = started_a1 else {
            panic!("first start failed: {started_a1:?}");
        };
        let peer_a = data1["peer_id"].as_str().unwrap().to_string();
        let port1 = data1["swarm_port"].as_u64().unwrap() as u16;
        assert_eq!(data1["preferred_port_busy"], true);
        assert_eq!(data1["preferred_swarm_port"], busy_preferred);
        assert!((public_store::PUBLIC_FALLBACK_PORT_START
            ..public_store::PUBLIC_FALLBACK_PORT_START + public_store::PUBLIC_FALLBACK_PORT_COUNT)
            .contains(&port1));
        let coord: PublicCoord =
            serde_json::from_slice(&fs::read(root_a.path().join(PUBLIC_COORD_FILE)).unwrap())
                .unwrap();
        assert_eq!(coord.swarm_port, Some(port1));
        assert!(coord.preferred_port_busy);

        assert!(matches!(
            node_a.handle(Request::Shutdown),
            Response::Ok { .. }
        ));

        // Seed stale unsafe config before restarting Node A to prove ensure_started overwrites it.
        seed_unsafe_public_kubo_config(&root_a.path().join(PUBLIC_REPO_DIR).join("config"));

        // Restart Node A while preferred port is still occupied -> must get the exact same fallback port.
        let mut node_a2 = start_node_a();
        let started_a2 = node_a2.handle(request(serde_json::json!({"op": "ensure_started"})));
        let Response::Ok { data: Some(data2) } = started_a2 else {
            panic!("second start failed: {started_a2:?}");
        };
        assert_eq!(data2["swarm_port"].as_u64().unwrap() as u16, port1);
        assert_eq!(data2["preferred_port_busy"], true);
        assert_eq!(data2["peer_id"].as_str().unwrap(), peer_a);
        let shown_a2: serde_json::Value = ureq::post(&kubo_rpc_url(
            node_a2.runtime.api_port(),
            "config/show",
            &[],
        ))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
        check_public_hardening_config(&shown_a2).unwrap();

        // Pin payload bytes via private store CAR -> public_import_car -> public_pin on Node A.
        let mut private_a = cold_fixture_provider(root_a.path());
        private_a.kubo_binary = Some(kubo.clone());
        let payload = br#"{"hello":"elastos-702-fallback-peer-fetch"}"#;
        let added = private_a.add_bytes(
            &BASE64.encode(payload),
            "test.json",
            true,
            false,
            None,
            None,
        );
        let Response::Ok {
            data: Some(added_data),
        } = added
        else {
            panic!("private add: {added:?}");
        };
        let cid = added_data["cid"].as_str().unwrap().to_string();
        let exported = private_a.handle(request(serde_json::json!({
            "op": "runtime_export_car", "cid": cid, "max_bytes": 1024 * 1024,
        })));
        let Response::Ok {
            data: Some(exp_data),
        } = exported
        else {
            panic!("export: {exported:?}");
        };
        let car_b64 = exp_data["car_base64"].as_str().unwrap();
        assert!(matches!(
            node_a2.handle(request(serde_json::json!({
                "op": "runtime_public_import_car", "root": cid, "car_base64": car_b64,
            }))),
            Response::Ok { .. }
        ));
        assert!(matches!(
            node_a2.handle(request(
                serde_json::json!({"op": "runtime_public_pin", "cid": cid})
            )),
            Response::Ok { .. }
        ));
        stop_fixture_daemon(&mut private_a);

        // Start real Kubo Node B, dial Node A on /ip4/127.0.0.1/tcp/<port1>/p2p/<peer_a>, and fetch CID.
        let mut node_b = IpfsProvider::new();
        assert!(matches!(
            node_b.init(public_config_with(
                root_b.path(),
                unshared_port(),
                &[],
                &["/ip4/127.0.0.1/udp/4002/quic-v1/p2p/12D3KooWNieM3HRBJdVqaQucZEJdqA3oWKrKf3Gx3hp2cmtR9GNK"],
            )),
            Response::Ok { .. }
        ));
        node_b.kubo_binary = Some(kubo);
        node_b.public.as_mut().unwrap().config_hook = Some(confine_kubo_to_loopback);
        assert!(matches!(
            node_b.handle(request(serde_json::json!({"op": "ensure_started"}))),
            Response::Ok { .. }
        ));

        // Verify Node B can connect over QUIC as well as TCP (WebRTCDirect/WebTransport are off, QUIC stays active).
        let quic_dial_addr = format!("/ip4/127.0.0.1/udp/{port1}/quic-v1/p2p/{peer_a}");
        let quic_connected = ureq::post(&kubo_rpc_url(
            node_b.runtime.api_port(),
            "swarm/connect",
            &[("arg", &quic_dial_addr)],
        ))
        .timeout(Duration::from_secs(15))
        .call();
        assert!(
            quic_connected.is_ok(),
            "node B QUIC swarm/connect to fallback port failed: {quic_connected:?}"
        );

        let dial_addr = format!("/ip4/127.0.0.1/tcp/{port1}/p2p/{peer_a}");
        let connected = ureq::post(&kubo_rpc_url(
            node_b.runtime.api_port(),
            "swarm/connect",
            &[("arg", &dial_addr)],
        ))
        .timeout(Duration::from_secs(15))
        .call();
        assert!(
            connected.is_ok(),
            "node B swarm/connect to fallback port failed: {connected:?}"
        );

        let fetched = ureq::post(&kubo_rpc_url(
            node_b.runtime.api_port(),
            "cat",
            &[("arg", &cid)],
        ))
        .timeout(Duration::from_secs(15))
        .call()
        .expect("node B must fetch pinned CID from node A over fallback port");
        let mut fetched_bytes = Vec::new();
        use std::io::Read as _;
        fetched
            .into_reader()
            .read_to_end(&mut fetched_bytes)
            .unwrap();
        assert_eq!(fetched_bytes.as_slice(), payload);

        let _ = node_b.handle(Request::Shutdown);
        let _ = node_a2.handle(Request::Shutdown);
    }
}
