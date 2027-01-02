use super::*;
#[cfg(unix)]
use crate::release_publication::{could_not_read, Publication};
#[cfg(unix)]
use std::ffi::CString;
#[cfg(unix)]
use std::fs::File;
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};
#[cfg(unix)]
use std::os::unix::fs::{FileExt, MetadataExt};

#[cfg(unix)]
#[derive(Deserialize)]
struct PublicationReceipt {
    publisher_did: String,
    last_release_cid: String,
    last_head_cid: String,
    last_version: String,
}

// Admission verifies the signed set once, outside the cache lock, while other
// requests wait asynchronously for its result. Every request checks receipt
// content and file identities; response bytes are digest-verified before
// delivery. Full-set content checks recur at most once per 60 seconds.
// Files that differ refuse the release until the next one is committed. A check
// that could not read refuses its own request; the first check of a release is
// then repeated once at once, and after that at the same 60 seconds.
// The permit protects cache selection only. Blocking disk work is capped by an
// async semaphore, and artifact buffering has its own async budget gate held
// through the blocking read and post-read checks; metadata responses and full
// scans run outside the artifact buffer gate.
pub(super) const MAX_CONCURRENT_RELEASE_BLOCKING_READS: usize = 4;

#[cfg(all(test, unix))]
struct ActiveCounterGuard {
    active: Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(all(test, unix))]
impl ActiveCounterGuard {
    fn enter(
        active: &Arc<std::sync::atomic::AtomicUsize>,
        peak: Option<&Arc<std::sync::atomic::AtomicUsize>>,
    ) -> Self {
        use std::sync::atomic::Ordering;
        let current = active.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(peak) = peak {
            peak.fetch_max(current, Ordering::SeqCst);
        }
        Self {
            active: active.clone(),
        }
    }
}

#[cfg(all(test, unix))]
impl Drop for ActiveCounterGuard {
    fn drop(&mut self) {
        self.active
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[derive(Clone)]
pub(super) struct ReleaseReadGate {
    pub(super) permit: Arc<tokio::sync::Semaphore>,
    pub(super) blocking_reads: Arc<tokio::sync::Semaphore>,
    #[cfg(unix)]
    cache: Arc<std::sync::Mutex<Option<Arc<CachedPublication>>>>,
    // The last cause in the log, and when it was written there.
    #[cfg(unix)]
    logged: Arc<std::sync::Mutex<Option<(String, std::time::Instant)>>>,
    #[cfg(unix)]
    pub(super) artifact_buffer: Arc<tokio::sync::Semaphore>,
    pub(super) max_http_artifact_bytes: u64,
    #[cfg(test)]
    pub(super) admissions: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(all(test, unix))]
    pub(super) blocking_read_delay: std::time::Duration,
    #[cfg(all(test, unix))]
    active_blocking_tasks: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(all(test, unix))]
    peak_blocking_tasks: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(all(test, unix))]
    active_artifact_reads: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(all(test, unix))]
    peak_artifact_reads: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(all(test, unix))]
    artifact_waiters: Arc<std::sync::atomic::AtomicUsize>,
}

impl ReleaseReadGate {
    pub(super) fn new() -> Self {
        Self {
            permit: Arc::new(tokio::sync::Semaphore::new(1)),
            blocking_reads: Arc::new(tokio::sync::Semaphore::new(
                MAX_CONCURRENT_RELEASE_BLOCKING_READS,
            )),
            #[cfg(unix)]
            cache: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(unix)]
            logged: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(unix)]
            artifact_buffer: Arc::new(tokio::sync::Semaphore::new(1)),
            max_http_artifact_bytes: 200 * 1024 * 1024,
            #[cfg(test)]
            admissions: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(all(test, unix))]
            blocking_read_delay: std::time::Duration::ZERO,
            #[cfg(all(test, unix))]
            active_blocking_tasks: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(all(test, unix))]
            peak_blocking_tasks: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(all(test, unix))]
            active_artifact_reads: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(all(test, unix))]
            peak_artifact_reads: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            #[cfg(all(test, unix))]
            artifact_waiters: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }
}

#[cfg(unix)]
impl ReleaseReadGate {
    /// Tells the operator why a request was refused. Anybody can ask, so the
    /// same cause is written once per interval.
    fn log_refusal(&self, error: &anyhow::Error) {
        let cause = format!("{error:#}");
        let Ok(mut logged) = self.logged.lock() else {
            return;
        };
        if logged.as_ref().is_some_and(|(last, written)| {
            *last == cause && written.elapsed() < PUBLICATION_SCAN_INTERVAL
        }) {
            return;
        }
        tracing::warn!("Release page refused a request: {cause}");
        *logged = Some((cause, std::time::Instant::now()));
    }
}

#[cfg(unix)]
type ReceiptStamp = (u64, u64, u64, i64, i64, i64, i64, u32, u64);

#[cfg(unix)]
fn receipt_stamp(metadata: &std::fs::Metadata) -> ReceiptStamp {
    (
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec(),
        metadata.mode(),
        metadata.nlink(),
    )
}

#[cfg(unix)]
#[derive(PartialEq, Eq)]
struct PublicationKey {
    root_path: std::path::PathBuf,
    receipt_stamp: ReceiptStamp,
    receipt_sha256: [u8; 32],
    head_stamp: ReceiptStamp,
}

#[cfg(unix)]
struct PublicationContext {
    key: PublicationKey,
    receipt: PublicationReceipt,
    receipt_file: File,
    head_file: File,
}

#[cfg(unix)]
struct CachedPublication {
    key: PublicationKey,
    // Retaining the receipt descriptor prevents inode reuse for this cache key.
    _receipt_file: File,
    _head_file: File,
    // OnceCell shares cold admission asynchronously without parking blocking threads.
    publication: tokio::sync::OnceCell<Option<Publication>>,
    // An admission could not read the files; the next one follows `scan_due`.
    unread: std::sync::atomic::AtomicBool,
    refused: std::sync::atomic::AtomicBool,
    last_scan: std::sync::Mutex<Option<std::time::Instant>>,
}

#[cfg(unix)]
const PUBLICATION_SCAN_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

#[cfg(unix)]
impl CachedPublication {
    fn scan_due(&self) -> Result<bool, StatusCode> {
        let mut last = self
            .last_scan
            .lock()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        if last.is_some_and(|instant| instant.elapsed() < PUBLICATION_SCAN_INTERVAL) {
            return Ok(false);
        }
        // Reserve this interval before releasing the short scheduling lock.
        // Other responses still verify their own bytes while this scan runs.
        *last = Some(std::time::Instant::now());
        Ok(true)
    }
}

#[cfg(all(test, unix))]
impl ReleaseReadGate {
    pub(super) fn model_coarse_ctime(&self, name: &str) {
        let mut cache = self.cache.lock().unwrap();
        let saved = Arc::get_mut(cache.as_mut().unwrap()).unwrap();
        if name == "publish-state.json" {
            let actual = receipt_stamp(&saved._receipt_file.metadata().unwrap());
            saved.key.receipt_stamp.5 = actual.5;
            saved.key.receipt_stamp.6 = actual.6;
            assert_eq!(saved.key.receipt_stamp, actual);
        } else {
            if name == "release-head.json" {
                let actual = receipt_stamp(&saved._head_file.metadata().unwrap());
                saved.key.head_stamp.5 = actual.5;
                saved.key.head_stamp.6 = actual.6;
                assert_eq!(saved.key.head_stamp, actual);
            }
            saved
                .publication
                .get_mut()
                .unwrap()
                .as_mut()
                .unwrap()
                .model_coarse_ctime(name);
        }
    }

    pub(super) fn full_check_count(&self) -> usize {
        let cache = self.cache.lock().unwrap();
        cache
            .as_ref()
            .unwrap()
            .publication
            .get()
            .unwrap()
            .as_ref()
            .unwrap()
            .full_check_count()
    }

    pub(super) fn hold_artifact_buffer(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.artifact_buffer.clone().try_acquire_owned().unwrap()
    }

    pub(super) fn expire_content_check(&self) {
        let cache = self.cache.lock().unwrap();
        *cache.as_ref().unwrap().last_scan.lock().unwrap() = None;
    }

    pub(super) fn active_blocking_tasks(&self) -> usize {
        self.active_blocking_tasks
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(super) fn peak_blocking_tasks(&self) -> usize {
        self.peak_blocking_tasks
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(super) fn active_artifact_reads(&self) -> usize {
        self.active_artifact_reads
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(super) fn peak_artifact_reads(&self) -> usize {
        self.peak_artifact_reads
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(super) fn artifact_waiters(&self) -> usize {
        self.artifact_waiters
            .load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[cfg(unix)]
fn publication_open_at(parent: &File, name: &str, directory: bool) -> std::io::Result<File> {
    let name = CString::new(name)?;
    let flags = libc::O_RDONLY
        | libc::O_NOFOLLOW
        | libc::O_NONBLOCK
        | libc::O_CLOEXEC
        | if directory { libc::O_DIRECTORY } else { 0 };
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(unix)]
fn publication_directory(path: &std::path::Path) -> std::io::Result<File> {
    use std::path::Component;
    let mut directory = File::open("/")?;
    if !path.is_absolute() {
        return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
    }
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => {
                let name = name.to_str().ok_or(std::io::ErrorKind::InvalidInput)?;
                directory = publication_open_at(&directory, name, true)?;
            }
            _ => return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput)),
        }
    }
    Ok(directory)
}

#[cfg(unix)]
fn read_publication_receipt(
    root: &File,
) -> anyhow::Result<(PublicationReceipt, File, ReceiptStamp, [u8; 32])> {
    let file = publication_open_at(root, "publish-state.json", false)?;
    let before = file.metadata()?;
    anyhow::ensure!(
        before.is_file()
            && before.nlink() == 1
            && before.uid() == unsafe { libc::geteuid() }
            && before.mode() & 0o022 == 0
            && before.len() > 0
            && before.len() <= 64 * 1024,
        "unsafe publisher receipt"
    );
    let mut bytes = vec![0; before.len() as usize];
    file.read_exact_at(&mut bytes, 0)?;
    let stamp = receipt_stamp(&before);
    anyhow::ensure!(
        stamp == receipt_stamp(&file.metadata()?),
        "publisher receipt changed"
    );
    let sha256 = Sha256::digest(&bytes).into();
    Ok((serde_json::from_slice(&bytes)?, file, stamp, sha256))
}

/// The release this Home publishes, or none when it publishes nothing.
#[cfg(unix)]
fn publication_context(data_dir: &std::path::Path) -> anyhow::Result<Option<PublicationContext>> {
    // Runtime owns data_dir. Normalize its OS alias (e.g. macOS /var) before
    // the no-follow walk of the publication and its saved policy receipt.
    let opened = data_dir.canonicalize().and_then(|base| {
        let root_path = elastos_common::localhost::publisher_root_path(&base);
        publication_directory(&root_path).map(|root| (root_path, root))
    });
    let (root_path, root) = match opened {
        Ok(opened) => opened,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let metadata = root.metadata()?;
    anyhow::ensure!(
        metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o022 == 0,
        "unsafe publisher root"
    );
    let (receipt, receipt_file, stamp, sha256) = read_publication_receipt(&root)?;
    // Receipt promotion precedes the head. Its final identity activates the
    // new set even when a request refused the intermediate mixed snapshot.
    let head_file = publication_open_at(&root, "release-head.json", false)?;
    let head = head_file.metadata()?;
    anyhow::ensure!(
        head.is_file() && head.nlink() == 1 && head.len() > 0 && head.len() <= 256 * 1024,
        "unsafe publication head"
    );
    Ok(Some(PublicationContext {
        key: PublicationKey {
            root_path,
            receipt_stamp: stamp,
            receipt_sha256: sha256,
            head_stamp: receipt_stamp(&head),
        },
        receipt,
        receipt_file,
        head_file,
    }))
}

#[cfg(unix)]
fn load_release_publication(context: &PublicationContext) -> anyhow::Result<Publication> {
    // The operator's committed receipt owns the pin, rather than the envelope.
    let receipt = &context.receipt;
    let publication = Publication::open_published(&context.key.root_path, &receipt.publisher_did)?;
    anyhow::ensure!(
        receipt.last_release_cid == publication.release_cid()
            && receipt.last_version == publication.version(),
        "publisher receipt differs from signed set"
    );
    crate::update::verify_release_metadata_cid(&receipt.last_head_cid, publication.head_bytes())?;
    Ok(publication)
}

enum ReleaseFile {
    Head,
    Release,
    Installer,
    Artifact(String),
}

#[cfg(unix)]
fn release_error_response(status: StatusCode) -> Response {
    match status {
        StatusCode::NOT_FOUND => (StatusCode::NOT_FOUND, "Release file not found").into_response(),
        StatusCode::PAYLOAD_TOO_LARGE => (
            StatusCode::PAYLOAD_TOO_LARGE,
            "Release artifact requires bounded Carrier delivery",
        )
            .into_response(),
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Release publication unavailable",
        )
            .into_response(),
    }
}

#[cfg(unix)]
async fn signed_release_response(
    state: GatewayState,
    gate: ReleaseReadGate,
    file: ReleaseFile,
    media_type: &'static str,
) -> Response {
    let data_dir = state.data_dir;
    let saved = {
        let Ok(permit) = gate.permit.clone().acquire_owned().await else {
            return release_error_response(StatusCode::SERVICE_UNAVAILABLE);
        };
        let Ok(blocking) = gate.blocking_reads.clone().acquire_owned().await else {
            return release_error_response(StatusCode::SERVICE_UNAVAILABLE);
        };
        let gate = gate.clone();
        let data_dir = data_dir.clone();
        #[cfg(test)]
        let active_blocking = gate.active_blocking_tasks.clone();
        #[cfg(test)]
        let peak_blocking = gate.peak_blocking_tasks.clone();
        let selected = tokio::task::spawn_blocking(move || {
            let selected = {
                #[cfg(test)]
                let _blocking_guard =
                    ActiveCounterGuard::enter(&active_blocking, Some(&peak_blocking));
                let context = publication_context(&data_dir)
                    .map_err(|error| {
                        gate.log_refusal(&error);
                        StatusCode::SERVICE_UNAVAILABLE
                    })?
                    .ok_or(StatusCode::NOT_FOUND)?;
                let mut cache = gate
                    .cache
                    .lock()
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
                if cache.as_ref().is_none_or(|saved| saved.key != context.key) {
                    *cache = Some(Arc::new(CachedPublication {
                        key: context.key,
                        _receipt_file: context.receipt_file,
                        _head_file: context.head_file,
                        publication: tokio::sync::OnceCell::new(),
                        unread: std::sync::atomic::AtomicBool::new(false),
                        refused: std::sync::atomic::AtomicBool::new(false),
                        last_scan: std::sync::Mutex::new(None),
                    }));
                }
                cache
                    .as_ref()
                    .cloned()
                    .ok_or(StatusCode::SERVICE_UNAVAILABLE)
            };
            drop(blocking);
            drop(permit);
            selected
        })
        .await
        .unwrap_or(Err(StatusCode::SERVICE_UNAVAILABLE));
        match selected {
            Ok(saved) => saved,
            Err(status) => return release_error_response(status),
        }
    };

    let mut admitted = false;
    let needs_artifact_buffer = {
        let admitted_ref = &mut admitted;
        let saved_ref = &saved;
        let gate_ref = &gate;
        let data_dir_ref = &data_dir;
        let publication = saved
            .publication
            .get_or_try_init(move || async move {
                if saved_ref.unread.load(std::sync::atomic::Ordering::Acquire)
                    && !saved_ref.scan_due()?
                {
                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                }
                let Ok(blocking) = gate_ref.blocking_reads.clone().acquire_owned().await else {
                    return Ok(None);
                };
                *admitted_ref = true;
                let saved = saved_ref.clone();
                let gate = gate_ref.clone();
                let data_dir = data_dir_ref.clone();
                #[cfg(test)]
                let admissions = gate_ref.admissions.clone();
                #[cfg(test)]
                let active_blocking = gate_ref.active_blocking_tasks.clone();
                #[cfg(test)]
                let peak_blocking = gate_ref.peak_blocking_tasks.clone();
                #[cfg(test)]
                let delay = gate_ref.blocking_read_delay;
                tokio::task::spawn_blocking(move || {
                    let result = {
                        #[cfg(test)]
                        let _blocking_guard =
                            ActiveCounterGuard::enter(&active_blocking, Some(&peak_blocking));
                        #[cfg(test)]
                        admissions.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        #[cfg(test)]
                        if !delay.is_zero() {
                            std::thread::sleep(delay);
                        }
                        let checked = (|| -> anyhow::Result<Publication> {
                            // open_published already hashes every admitted artifact and verifies
                            // the exact metadata bytes retained for responses: one admission.
                            let context = publication_context(&data_dir)?
                                .ok_or_else(|| anyhow::anyhow!("release publication is gone"))?;
                            anyhow::ensure!(
                                context.key == saved.key,
                                "release publication changed before its check"
                            );
                            let publication = load_release_publication(&context)?;
                            *saved
                                .last_scan
                                .lock()
                                .map_err(|_| anyhow::anyhow!("release check state is lost"))? =
                                Some(std::time::Instant::now());
                            Ok(publication)
                        })();
                        checked.map(Some).or_else(|error| {
                            gate.log_refusal(&error);
                            if could_not_read(&error) {
                                saved
                                    .unread
                                    .store(true, std::sync::atomic::Ordering::Release);
                                return Err(StatusCode::SERVICE_UNAVAILABLE);
                            }
                            Ok(None)
                        })
                    };
                    drop(blocking);
                    result
                })
                .await
                .unwrap_or(Ok(None))
            })
            .await;
        if saved.refused.load(std::sync::atomic::Ordering::Acquire) {
            return release_error_response(StatusCode::SERVICE_UNAVAILABLE);
        }
        let publication = match publication {
            Ok(publication) => publication,
            Err(status) => return release_error_response(status),
        };
        let Some(publication) = publication.as_ref() else {
            saved
                .refused
                .store(true, std::sync::atomic::Ordering::Release);
            return release_error_response(StatusCode::SERVICE_UNAVAILABLE);
        };
        match &file {
            ReleaseFile::Artifact(name) => publication
                .artifacts()
                .iter()
                .find(|record| record.name == *name)
                .is_some_and(|record| record.size <= gate.max_http_artifact_bytes),
            _ => false,
        }
    };

    // Keep one active HTTP artifact buffer, acquired asynchronously before
    // entering the blocking pool and held through all post-read checks.
    let artifact_permit = if needs_artifact_buffer {
        #[cfg(test)]
        let _waiter = ActiveCounterGuard::enter(&gate.artifact_waiters, None);
        let Ok(buffer) = gate.artifact_buffer.clone().acquire_owned().await else {
            return release_error_response(StatusCode::SERVICE_UNAVAILABLE);
        };
        Some(buffer)
    } else {
        None
    };

    let Ok(blocking) = gate.blocking_reads.clone().acquire_owned().await else {
        return release_error_response(StatusCode::SERVICE_UNAVAILABLE);
    };
    let max_http_artifact_bytes = gate.max_http_artifact_bytes;
    #[cfg(test)]
    let active_blocking = gate.active_blocking_tasks.clone();
    #[cfg(test)]
    let peak_blocking = gate.peak_blocking_tasks.clone();
    #[cfg(test)]
    let active_artifacts = gate.active_artifact_reads.clone();
    #[cfg(test)]
    let peak_artifacts = gate.peak_artifact_reads.clone();
    #[cfg(test)]
    let delay = gate.blocking_read_delay;
    let result = tokio::task::spawn_blocking(move || {
        let checked = {
            #[cfg(test)]
            let _blocking_guard = ActiveCounterGuard::enter(&active_blocking, Some(&peak_blocking));
            #[cfg(test)]
            let _artifact_guard = artifact_permit
                .as_ref()
                .map(|_| ActiveCounterGuard::enter(&active_artifacts, Some(&peak_artifacts)));
            let unread = std::cell::Cell::new(false);
            let refuse = |error: anyhow::Error| {
                gate.log_refusal(&error);
                unread.set(could_not_read(&error));
                StatusCode::SERVICE_UNAVAILABLE
            };
            let checked = (|| {
                use std::sync::atomic::Ordering;
                if saved.refused.load(Ordering::Acquire) {
                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                }
                let publication = saved
                    .publication
                    .get()
                    .and_then(Option::as_ref)
                    .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
                if !admitted && saved.scan_due()? {
                    publication.unchanged_published().map_err(refuse)?;
                }
                publication.check_published_identity().map_err(refuse)?;
                let metadata_name = match &file {
                    ReleaseFile::Head => Some("release-head.json"),
                    ReleaseFile::Release => Some("release.json"),
                    ReleaseFile::Installer => Some("install.sh"),
                    ReleaseFile::Artifact(_) => None,
                };
                if let Some(name) = metadata_name {
                    publication
                        .verify_published_metadata(name)
                        .map_err(refuse)?;
                }
                let response = match file {
                    ReleaseFile::Head => Ok(publication.head_bytes().to_vec()),
                    ReleaseFile::Release => Ok(publication.release_bytes().to_vec()),
                    ReleaseFile::Installer => Ok(publication.installer_bytes().to_vec()),
                    ReleaseFile::Artifact(name) => {
                        match publication
                            .artifacts()
                            .iter()
                            .find(|record| record.name == name)
                        {
                            Some(record) if record.size > max_http_artifact_bytes => {
                                Err(StatusCode::PAYLOAD_TOO_LARGE)
                            }
                            Some(_) => {
                                if artifact_permit.is_none() {
                                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                                }
                                publication
                                    .read_verified_artifact_bounded(&name, max_http_artifact_bytes)
                                    .map_err(refuse)
                            }
                            None => Err(StatusCode::NOT_FOUND),
                        }
                    }
                };
                if matches!(response, Err(StatusCode::SERVICE_UNAVAILABLE)) {
                    return response;
                }
                #[cfg(test)]
                if !delay.is_zero() {
                    std::thread::sleep(delay);
                }
                publication.check_published_identity().map_err(refuse)?;
                let after = publication_context(&data_dir).map_err(refuse)?;
                if after.is_none_or(|after| after.key != saved.key) {
                    return Err(refuse(anyhow::anyhow!(
                        "release publication changed while it was read"
                    )));
                }
                if saved.refused.load(Ordering::Acquire) {
                    return Err(StatusCode::SERVICE_UNAVAILABLE);
                }
                response
            })();
            if matches!(checked, Err(StatusCode::SERVICE_UNAVAILABLE)) && !unread.get() {
                saved
                    .refused
                    .store(true, std::sync::atomic::Ordering::Release);
            }
            checked
        };
        drop(blocking);
        drop(artifact_permit);
        checked
    })
    .await
    .unwrap_or(Err(StatusCode::SERVICE_UNAVAILABLE));
    match result {
        Ok(bytes) => (StatusCode::OK, [("content-type", media_type)], bytes).into_response(),
        Err(status) => release_error_response(status),
    }
}

#[cfg(windows)]
async fn signed_release_response(
    _state: GatewayState,
    gate: ReleaseReadGate,
    file: ReleaseFile,
    _media_type: &'static str,
) -> Response {
    // Publication reads need identity-stable, owner-only, no-follow opens.
    // Keep the HTTP endpoint closed until those checks exist on Windows.
    let _permit = gate.permit.acquire().await;
    let _limit = gate.max_http_artifact_bytes;
    let _requested = match file {
        ReleaseFile::Head => "head",
        ReleaseFile::Release => "release",
        ReleaseFile::Installer => "installer",
        ReleaseFile::Artifact(ref name) => name,
    };
    (
        StatusCode::SERVICE_UNAVAILABLE,
        "Release publication is unsupported on Windows",
    )
        .into_response()
}

#[derive(Clone, PartialEq, Eq)]
enum HomeDownload {
    Page,
    Listing,
    Other,
}

impl HomeDownload {
    fn for_file(path: &str, bytes: &[u8]) -> Self {
        if matches!(path, "" | "index.html")
            && bytes == include_bytes!("../../../../../website/elastos/index.html")
        {
            Self::Page
        } else if path == "downloads/home.js"
            && bytes.starts_with(b"offer({")
            && std::str::from_utf8(bytes).is_ok_and(|s| s.contains("\"elastos.home-downloads/v1\""))
        {
            Self::Listing
        } else {
            Self::Other
        }
    }
}

fn permits_home_downloads(response: &Response) -> bool {
    response.headers().contains_key("x-elastos-site-origin")
        && response.extensions().get::<HomeDownload>() == Some(&HomeDownload::Page)
}

pub(super) async fn sandbox_content_response(mut response: Response) -> Response {
    // User content has an opaque origin and keeps its scripts and form controls.
    // Its scripts cannot use the gateway's opaque-app CORS path to read APIs.
    let content = "sandbox allow-scripts allow-forms allow-popups; connect-src 'none'";
    // The initiating document needs download permission. Only the site's
    // shipped Home page gets it, including when served from a published bundle.
    let policy = if permits_home_downloads(&response) {
        "sandbox allow-scripts allow-forms allow-popups allow-downloads; connect-src 'none'"
    } else {
        content
    };
    response.headers_mut().insert(
        axum::http::header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(policy),
    );
    response
}

pub(super) async fn refuse_content_api_resources(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let headers = request.headers();
    let opaque_or_cross_site = headers.get("origin").is_some_and(|value| value == "null")
        || headers
            .get("sec-fetch-site")
            .is_some_and(|value| value == "cross-site");
    let resource_or_navigation = headers
        .get("sec-fetch-dest")
        .is_some_and(|value| value != "empty")
        || headers
            .get("sec-fetch-mode")
            .is_some_and(|value| value == "navigate");
    // This connection redeems a single-use ticket after upgrade. WebKit marks
    // opaque WebSockets as a cross-site websocket destination, rather than empty.
    let walletconnect_websocket = request.uri().path() == "/api/apps/wallet-walletconnect/relay"
        && request.method() == axum::http::Method::GET
        && headers.get("origin").is_some_and(|value| value == "null")
        && headers
            .get("upgrade")
            .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"))
        && headers
            .get("sec-fetch-mode")
            .is_none_or(|value| value == "websocket")
        && headers
            .get("sec-fetch-dest")
            .is_some_and(|value| value == "websocket" || value == "empty");
    // Content can use forms and links, but API documents and resource loads
    // cross the opaque boundary. App fetches and ticketed streams retain their
    // own capability checks; untrusted content's CSP blocks those connections.
    if request.uri().path().starts_with("/api/apps/")
        && opaque_or_cross_site
        && resource_or_navigation
        && !walletconnect_websocket
    {
        return (
            StatusCode::FORBIDDEN,
            "API resource access requires an app connection",
        )
            .into_response();
    }
    next.run(request).await
}

#[derive(Debug, Deserialize)]
struct EdgeBinding {
    target: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct SiteHeadPayload {
    pub(super) schema: String,
    pub(super) target: String,
    #[serde(default)]
    pub(super) bundle_cid: Option<String>,
    #[serde(default)]
    pub(super) release_name: Option<String>,
    #[serde(default)]
    pub(super) channel_name: Option<String>,
    pub(super) content_digest: String,
    pub(super) entry_count: u64,
    pub(super) total_bytes: u64,
    pub(super) activated_at: u64,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct SiteHeadEnvelope {
    pub(super) payload: SiteHeadPayload,
    pub(super) signature: String,
    pub(super) signer_did: String,
}

struct ResolvedSiteRoot {
    target: String,
    explicit_binding: bool,
}

pub(super) async fn serve_public_root(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let resolved = match resolve_bound_site_root(&state, &headers).await {
        Ok(resolved) => resolved,
        Err(status) => return (status, "Bad gateway binding").into_response(),
    };
    match serve_site_file(&state, &resolved.target, "").await {
        Ok(response) => response,
        Err(StatusCode::SERVICE_UNAVAILABLE) => site_not_available(),
        Err(status) if resolved.explicit_binding => (status, "Not found").into_response(),
        Err(_) => landing_page(&headers).await.into_response(),
    }
}

async fn resolve_bound_site_root(
    state: &GatewayState,
    headers: &HeaderMap,
) -> Result<ResolvedSiteRoot, StatusCode> {
    let host = match request_host(headers) {
        Ok(Some(host)) => host,
        Ok(None) => {
            return Ok(ResolvedSiteRoot {
                target: MY_WEBSITE_URI.to_string(),
                explicit_binding: false,
            });
        }
        Err(_) => return Err(StatusCode::BAD_REQUEST),
    };
    let binding_path = edge_binding_path(&state.data_dir, &host);
    let Ok(bytes) = tokio::fs::read(&binding_path).await else {
        return Ok(ResolvedSiteRoot {
            target: MY_WEBSITE_URI.to_string(),
            explicit_binding: false,
        });
    };
    let binding: EdgeBinding =
        serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_GATEWAY)?;
    if rooted_localhost_fs_path(&state.data_dir, &binding.target).is_none() {
        return Err(StatusCode::BAD_GATEWAY);
    }
    Ok(ResolvedSiteRoot {
        target: binding.target,
        explicit_binding: true,
    })
}

pub(super) fn request_host(headers: &HeaderMap) -> anyhow::Result<Option<String>> {
    if headers.get("host").is_none() {
        return Ok(None);
    }
    Ok(Some(validated_gateway_host(headers)?))
}

pub(super) async fn healthz() -> &'static str {
    "OK"
}

pub(super) async fn serve_release_manifest(
    State(state): State<GatewayState>,
    Extension(gate): Extension<ReleaseReadGate>,
) -> Response {
    signed_release_response(state, gate, ReleaseFile::Release, "application/json").await
}

pub(super) async fn serve_release_head(
    State(state): State<GatewayState>,
    Extension(gate): Extension<ReleaseReadGate>,
) -> Response {
    signed_release_response(state, gate, ReleaseFile::Head, "application/json").await
}

pub(super) async fn serve_artifact_file(
    State(state): State<GatewayState>,
    Extension(gate): Extension<ReleaseReadGate>,
    Path(path): Path<String>,
) -> Response {
    if path.is_empty()
        || path.len() > 240
        || path.starts_with('.')
        || validate_file_path(&path).is_err()
        || !path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    {
        return (StatusCode::BAD_REQUEST, "Invalid artifact name").into_response();
    }
    let media_type = content_type(&path);
    signed_release_response(state, gate, ReleaseFile::Artifact(path), media_type).await
}

pub(super) async fn serve_install_script(
    State(state): State<GatewayState>,
    Extension(gate): Extension<ReleaseReadGate>,
    _headers: axum::http::HeaderMap,
) -> Response {
    signed_release_response(state, gate, ReleaseFile::Installer, "text/x-shellscript").await
}

pub(super) async fn serve_site_head_document(
    State(state): State<GatewayState>,
    headers: HeaderMap,
) -> Response {
    let resolved = match resolve_bound_site_root(&state, &headers).await {
        Ok(resolved) => resolved,
        Err(status) => return (status, "Bad gateway binding").into_response(),
    };
    let site_head = match load_site_head(&state, &resolved.target).await {
        Ok(Some(site_head)) => site_head,
        Ok(None) => return (StatusCode::NOT_FOUND, "site head not found").into_response(),
        Err(_) => return site_not_available(),
    };
    match serde_json::to_vec(&site_head) {
        Ok(bytes) => (
            StatusCode::OK,
            [("content-type", "application/json")],
            bytes,
        )
            .into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "site head encode failed").into_response(),
    }
}

pub(super) async fn serve_public_site_path(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(path): Path<String>,
) -> Response {
    let resolved = match resolve_bound_site_root(&state, &headers).await {
        Ok(resolved) => resolved,
        Err(status) => return (status, "Bad gateway binding").into_response(),
    };
    match serve_site_file(&state, &resolved.target, &path).await {
        Ok(response)
            if response.extensions().get::<HomeDownload>() == Some(&HomeDownload::Listing) =>
        {
            // The site can change independently of Runtime. Without the list,
            // the page keeps its Install link instead of offering blocked files.
            let index = serve_site_file(&state, &resolved.target, "").await;
            if index.as_ref().is_ok_and(permits_home_downloads) {
                return response;
            }
            tracing::warn!(
                "Home downloads disabled. Stage and activate the website/elastos directory shipped with this Runtime."
            );
            (
                StatusCode::CONFLICT,
                say!("server.use_the_install_command_on_the_home_page"),
            )
                .into_response()
        }
        Ok(response) => response,
        Err(StatusCode::SERVICE_UNAVAILABLE) => site_not_available(),
        Err(status) => (status, "Not found").into_response(),
    }
}

/// What this Home published at `site_root_uri`. `None` only where no such file
/// is. A file that is there and names no version answers 503: the working
/// folder is served only for a site that was never published.
async fn load_site_head(
    state: &GatewayState,
    site_root_uri: &str,
) -> Result<Option<SiteHeadEnvelope>, StatusCode> {
    let path = edge_site_head_path(&state.data_dir, site_root_uri);
    let read = match tokio::fs::read(&path).await {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => Err(error.to_string()),
    };
    read.map(Some).map_err(|error| {
        tracing::warn!(
            "The published version of {site_root_uri} is not readable in {}: {error}. \
             `elastos site activate` writes it again.",
            path.display()
        );
        StatusCode::SERVICE_UNAVAILABLE
    })
}

fn site_not_available() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        "This site is not available right now",
    )
        .into_response()
}

pub(super) async fn redirect_cid_root(Path(cid): Path<String>) -> Redirect {
    Redirect::permanent(&format!("/s/{}/", cid))
}

pub(super) async fn serve_cid_root(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(cid): Path<String>,
) -> Response {
    if !is_valid_cid(&cid) {
        return (StatusCode::BAD_REQUEST, "Invalid CID").into_response();
    }
    let Some(reader) = cid_route_admitted(&state, &headers, &cid).await else {
        return cid_route_refused();
    };

    serve_directory_root(&state, &cid, reader).await
}

/// Published CID content is embeddable by a capsule page.
///
/// A capsule runs under `Cross-Origin-Embedder-Policy: require-corp` in an
/// opaque origin, so every subresource it loads must say it may be embedded.
/// Without this the fetch succeeds and the browser throws the bytes away:
/// `ERR_BLOCKED_BY_RESPONSE.NotSameOriginAfterDefaultedToSameOriginByCoep`,
/// a 200 that renders nothing. Capsule assets already answer `cross-origin`
/// for the same reason, and this content is public by construction.
const CID_CONTENT_CORP: &str = "cross-origin";

/// Published CID content is also readable by a capsule's own `fetch`.
///
/// `Cross-Origin-Resource-Policy` lets a capsule EMBED this content -- an
/// `<img>`, which is a no-cors request. Reading it with `fetch`, as the shelf
/// does for an item's metadata document, is a CORS request from an opaque
/// origin, and without this it fails before any status is seen: not a 404 a
/// caller can act on, but a network error it cannot tell from a missing file.
///
/// `null` is the capsule origin, the same value the capsule's own assets are
/// served with.
const CID_CONTENT_ORIGIN: &str = "null";

/// What a bare CID's bytes actually are.
///
/// A CID carries no name, so this route answered `application/octet-stream`
/// for everything -- which a browser treats as a file to save rather than a
/// picture to show, and which made every channel cover arrive in the
/// downloads tray instead of on the card.
///
/// Decided from the bytes' own magic number, never from anything a caller
/// said. Only a short list, and deliberately no `text/html` or `image/svg+xml`
/// from an unnamed blob: both are documents that can carry script, and this
/// origin is the one the Home's own pages are served from. A named path inside
/// a CID bundle is a different case, handled by `content_type` and by the
/// publishing flow that put a name there.
pub(super) fn sniffed_cid_content_type(bytes: &[u8]) -> &'static str {
    const UNKNOWN: &str = "application/octet-stream";
    if bytes.len() < 12 {
        return UNKNOWN;
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return "image/png";
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return "image/jpeg";
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif";
    }
    if bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        return "image/x-icon";
    }
    if bytes.starts_with(b"%PDF-") {
        return "application/pdf";
    }
    // ISO base media: `ftyp` at offset 4, with the brand deciding which.
    if &bytes[4..8] == b"ftyp" {
        return match &bytes[8..11] {
            b"M4A" => "audio/mp4",
            b"qt " => "video/quicktime",
            _ => "video/mp4",
        };
    }
    if bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        return "video/webm";
    }
    if bytes.starts_with(b"OggS") {
        return "audio/ogg";
    }
    if bytes.starts_with(b"ID3") || bytes.starts_with(&[0xff, 0xfb]) {
        return "audio/mpeg";
    }
    UNKNOWN
}

pub(super) async fn serve_ipfs_cid_root(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path(cid): Path<String>,
) -> Response {
    if !is_valid_cid(&cid) {
        return (StatusCode::BAD_REQUEST, "Invalid CID").into_response();
    }
    let Some(reader) = cid_route_admitted(&state, &headers, &cid).await else {
        return cid_route_refused();
    };

    match fetch_file_inline(&state, &cid, "", reader).await {
        Ok(bytes) => (
            StatusCode::OK,
            [
                ("content-type", sniffed_cid_content_type(&bytes)),
                ("cross-origin-resource-policy", CID_CONTENT_CORP),
                ("access-control-allow-origin", CID_CONTENT_ORIGIN),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => serve_directory_root(&state, &cid, reader).await,
    }
}

/// Who a raw CID read is for, which decides how far it reaches.
#[derive(Clone, Copy)]
enum CidReader {
    /// This Home's own signed-in session or app: a file this Home does not
    /// hold is read from the holders Carrier knows, as the `/listing` route
    /// reads an item's folder (D4, STAB-20).
    App,
    /// The public CID gateway of a node that serves publisher content: its
    /// own store only, as before.
    Public,
}

/// Whether the raw CID routes serve this request, and for whom. An ordinary
/// Home reads its local store over HTTP only for its own signed-in sessions
/// and apps: it shares files with others over Carrier, with its contacts,
/// never over open HTTP, so a file that stops being shared is never served
/// here either. A file that is here for other people of this Home alone is not
/// here for this one. What is not here at all is kept from nobody. A node that
/// serves publisher content (a seed) keeps its public CID gateway. A published
/// site is served through its own route.
async fn cid_route_admitted(
    state: &GatewayState,
    headers: &HeaderMap,
    cid: &str,
) -> Option<CidReader> {
    let data_dir = &state.data_dir;
    if let Ok(reader) = super::gateway_home_token::require_gateway_launch(data_dir, headers) {
        // A person's own files wait for the unlock like the rest of Home.
        #[cfg(unix)]
        if crate::home_key_custody::apps_locked(data_dir) {
            return None;
        }
        let look = || crate::library::may_read_here(data_dir, cid, reader.principal_id());
        let mut may_read = look();
        if let (Some(false), Some(registry)) = (may_read, &state.provider_registry) {
            crate::library::forget_what_is_not_here(data_dir, registry, cid).await;
            may_read = look();
        }
        if may_read == Some(true) {
            return Some(CidReader::App);
        }
    }
    crate::carrier::is_trusted_source_runtime(data_dir).then_some(CidReader::Public)
}

fn cid_route_refused() -> Response {
    (StatusCode::NOT_FOUND, "File not found").into_response()
}

async fn serve_directory_root(state: &GatewayState, cid: &str, reader: CidReader) -> Response {
    match serve_cid_path_result(state, cid, "index.html", reader).await {
        Ok(response) => response,
        Err(_) => (StatusCode::NOT_FOUND, "index.html not found in CID bundle").into_response(),
    }
}

async fn serve_cid_path_result(
    state: &GatewayState,
    cid: &str,
    file_path: &str,
    reader: CidReader,
) -> Result<Response, StatusCode> {
    validate_file_path(file_path).map_err(|_| StatusCode::BAD_REQUEST)?;

    // Every read goes to the local content store; the gateway keeps no copy.
    match fetch_file_inline(state, cid, file_path, reader).await {
        Ok(bytes) => {
            let ct = content_type(file_path);
            Ok((
                StatusCode::OK,
                Extension(HomeDownload::for_file(file_path, &bytes)),
                [
                    ("content-type", ct),
                    ("cross-origin-resource-policy", CID_CONTENT_CORP),
                    ("access-control-allow-origin", CID_CONTENT_ORIGIN),
                ],
                bytes,
            )
                .into_response())
        }
        Err(_) => Err(StatusCode::NOT_FOUND),
    }
}

fn stamp_site_headers(
    response: &mut Response,
    site_root_uri: &str,
    site_head: Option<&SiteHeadEnvelope>,
) -> Result<(), StatusCode> {
    let site_origin = HeaderValue::from_str(site_root_uri).map_err(|_| StatusCode::BAD_GATEWAY)?;
    response
        .headers_mut()
        .insert("X-Elastos-Site-Origin", site_origin);
    if let Some(site_head) = site_head {
        response.headers_mut().insert(
            "X-Elastos-Site-Head-Schema",
            HeaderValue::from_str(&site_head.payload.schema)
                .map_err(|_| StatusCode::BAD_GATEWAY)?,
        );
        response.headers_mut().insert(
            "X-Elastos-Site-Head-Digest",
            HeaderValue::from_str(&site_head.payload.content_digest)
                .map_err(|_| StatusCode::BAD_GATEWAY)?,
        );
        response.headers_mut().insert(
            "X-Elastos-Site-Head-Signer",
            HeaderValue::from_str(&site_head.signer_did).map_err(|_| StatusCode::BAD_GATEWAY)?,
        );
        if let Some(bundle_cid) = site_head.payload.bundle_cid.as_deref() {
            response.headers_mut().insert(
                "X-Elastos-Site-Head-Cid",
                HeaderValue::from_str(bundle_cid).map_err(|_| StatusCode::BAD_GATEWAY)?,
            );
        }
        if let Some(release_name) = site_head.payload.release_name.as_deref() {
            response.headers_mut().insert(
                "X-Elastos-Site-Head-Release",
                HeaderValue::from_str(release_name).map_err(|_| StatusCode::BAD_GATEWAY)?,
            );
        }
        if let Some(channel_name) = site_head.payload.channel_name.as_deref() {
            response.headers_mut().insert(
                "X-Elastos-Site-Head-Channel",
                HeaderValue::from_str(channel_name).map_err(|_| StatusCode::BAD_GATEWAY)?,
            );
        }
    }
    Ok(())
}

async fn serve_site_file(
    state: &GatewayState,
    site_root_uri: &str,
    request_path: &str,
) -> Result<Response, StatusCode> {
    let requested = request_path.trim_start_matches('/');
    if !requested.is_empty() {
        validate_file_path(requested).map_err(|_| StatusCode::BAD_REQUEST)?;
    }

    let site_head = load_site_head(state, site_root_uri).await?;
    if let Some(site_head) = site_head.as_ref() {
        if let Some(bundle_cid) = site_head.payload.bundle_cid.as_deref() {
            let bundle_candidates: Vec<String> = if requested.is_empty() {
                vec!["index.html".to_string()]
            } else {
                vec![requested.to_string(), format!("{}/index.html", requested)]
            };
            for bundle_path in bundle_candidates {
                // A published site is served from this Home's own store.
                if let Ok(mut response) =
                    serve_cid_path_result(state, bundle_cid, &bundle_path, CidReader::Public).await
                {
                    stamp_site_headers(&mut response, site_root_uri, Some(site_head))?;
                    return Ok(response);
                }
            }
            return Err(StatusCode::NOT_FOUND);
        }
    }

    let site_root =
        rooted_localhost_fs_path(&state.data_dir, site_root_uri).ok_or(StatusCode::BAD_GATEWAY)?;
    let mut candidates = Vec::new();
    if requested.is_empty() {
        candidates.push(site_root.join("index.html"));
    } else {
        candidates.push(site_root.join(requested));
        candidates.push(site_root.join(requested).join("index.html"));
    }

    let root_canonical = tokio::fs::canonicalize(&site_root)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;

    for candidate in candidates {
        let Ok(metadata) = tokio::fs::metadata(&candidate).await else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let Ok(candidate_canonical) = tokio::fs::canonicalize(&candidate).await else {
            continue;
        };
        if !candidate_canonical.starts_with(&root_canonical) {
            return Err(StatusCode::BAD_REQUEST);
        }
        let bytes = tokio::fs::read(&candidate_canonical)
            .await
            .map_err(|_| StatusCode::NOT_FOUND)?;
        let path_for_type = candidate_canonical
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("index.html");
        let mut response = (
            StatusCode::OK,
            Extension(HomeDownload::for_file(requested, &bytes)),
            [("content-type", content_type(path_for_type))],
            bytes,
        )
            .into_response();
        stamp_site_headers(&mut response, site_root_uri, site_head.as_ref())?;
        return Ok(response);
    }

    Err(StatusCode::NOT_FOUND)
}

pub(super) async fn serve_cid_file(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Path((cid, file_path)): Path<(String, String)>,
) -> Response {
    if !is_valid_cid(&cid) {
        return (StatusCode::BAD_REQUEST, "Invalid CID").into_response();
    }
    let Some(reader) = cid_route_admitted(&state, &headers, &cid).await else {
        return cid_route_refused();
    };
    match serve_cid_path_result(&state, &cid, &file_path, reader).await {
        Ok(response) => response,
        Err(StatusCode::BAD_REQUEST) => (
            StatusCode::BAD_REQUEST,
            [("access-control-allow-origin", CID_CONTENT_ORIGIN)],
            "Invalid file path",
        )
            .into_response(),
        Err(_) => (
            StatusCode::NOT_FOUND,
            [("access-control-allow-origin", CID_CONTENT_ORIGIN)],
            "File not found",
        )
            .into_response(),
    }
}

/// Apply the admitted reader's scope to the Content read.
async fn fetch_file_inline(
    state: &GatewayState,
    cid: &str,
    path: &str,
    reader: CidReader,
) -> anyhow::Result<Vec<u8>> {
    let registry = state
        .provider_registry
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("gateway provider registry unavailable"))?;
    let scope = match reader {
        CidReader::App => crate::content::CidReadScope::LocalThenKnownHolders,
        CidReader::Public => crate::content::CidReadScope::LocalOnly,
    };
    crate::content::fetch_bounded_cid_bytes(
        registry,
        cid,
        (!path.is_empty()).then_some(path),
        MAX_GATEWAY_FILE_SIZE,
        scope,
    )
    .await
}

// ---------------------------------------------------------------------------
// Path validation
// ---------------------------------------------------------------------------

/// Validate a request file path — reject traversal, absolute paths, backslashes.
pub(in crate::api) fn validate_file_path(path: &str) -> Result<(), &'static str> {
    // Reject absolute paths
    if path.starts_with('/') || path.starts_with('\\') {
        return Err("Absolute paths not allowed");
    }
    // Reject backslashes (Windows-style)
    if path.contains('\\') {
        return Err("Backslashes not allowed");
    }
    // Reject traversal (raw and URL-encoded)
    if path.contains("..") {
        return Err("Path traversal not allowed");
    }
    // Check URL-encoded traversal variants
    let decoded = path.replace("%2e", ".").replace("%2E", ".");
    if decoded.contains("..") {
        return Err("Encoded path traversal not allowed");
    }
    let decoded_slash = path.replace("%2f", "/").replace("%2F", "/");
    if decoded_slash.contains("..") {
        return Err("Encoded path traversal not allowed");
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// MIME types
// ---------------------------------------------------------------------------

pub(in crate::api) fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("css") => "text/css",
        Some("js" | "mjs") => "application/javascript",
        Some("json") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("md") => "text/markdown; charset=utf-8",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("wasm") => "application/wasm",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("txt" | "sh") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

// ---------------------------------------------------------------------------
// CID validation (one-liner, avoids depending on main.rs)
// ---------------------------------------------------------------------------

pub(super) fn is_valid_cid(s: &str) -> bool {
    cid::Cid::try_from(s).is_ok()
}

const LANDING_PAGE_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="color-scheme" content="light dark" />
  <title data-say="server.elastos_home">ElastOS Home</title>
  <style>
    body { margin: 0; min-height: 100vh; display: grid; place-items: center; padding: 1.5rem; box-sizing: border-box; font-family: system-ui, sans-serif; line-height: 1.5; background: #ffffff; color: #1a1a1a; }
    main { max-width: 32rem; }
    h1 { font-size: 1.5rem; margin: 0 0 0.5rem; }
    a { color: #0b57d0; }
    @media (prefers-color-scheme: dark) {
      body { background: #121212; color: #ececec; }
      a { color: #8ab4f8; }
    }
  </style>
</head>
<body>
  <main>
    <h1 data-say="server.elastos_home">ElastOS Home</h1>
    <p data-say="server.this_is_an_elastos_home">This is an ElastOS Home. No public website is available here.</p>
    <p><a href="https://elastos.elacitylabs.com/" data-say="server.about_elastos">About ElastOS</a></p>
  </main>
</body>
</html>
"#;

async fn landing_page(headers: &HeaderMap) -> Html<String> {
    let languages = headers
        .get(axum::http::header::ACCEPT_LANGUAGE)
        .and_then(|value| value.to_str().ok());
    Html(crate::words::page(LANDING_PAGE_HTML, languages))
}
