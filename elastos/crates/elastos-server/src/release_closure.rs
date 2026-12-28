//! Archive custody for the shared release dependency traversal.
use crate::bundle_admission::{self, WalkedBundle};
use crate::capsule_record::AdmittedRow;
use elastos_bundle_identity::{
    Budget, RELEASE_CAPSULE_MAX_BYTES, RELEASE_CAPSULE_MAX_ENTRIES, RELEASE_CAPSULE_RECEIPT_BYTES,
    RELEASE_CAPSULE_RECEIPT_ENTRIES,
};
use std::path::{Path, PathBuf};

// Leave time for Home to answer a launch within the client's 30-second wait.
#[cfg(any(unix, test))]
pub(crate) const RUNTIME_PUBLICATION_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(20);

// The published updater freezes the entire capsules tree until after its
// first GET /home/. It installs the folders but does not keep the archives.
// The gateway serves the first request from checked copies. Once the writer
// is free it can publish the archives for Runtime without replacing folders.
#[cfg(unix)]
struct RestartCopy {
    name: String,
    file: std::sync::Arc<std::fs::File>,
    cutover: std::sync::Arc<tokio::sync::RwLock<()>>,
}

#[cfg(unix)]
type RestartCopies = std::collections::BTreeMap<PathBuf, RestartCopy>;

#[cfg(unix)]
fn restart_archives() -> std::sync::MutexGuard<'static, RestartCopies> {
    static ARCHIVES: std::sync::Mutex<RestartCopies> = std::sync::Mutex::new(RestartCopies::new());
    ARCHIVES.lock().unwrap_or_else(|err| err.into_inner())
}

/// Archives that arrived for a Home start, kept outside `capsules`. A slow line
/// can need longer than one start has; the next start fetches only the rest.
#[cfg(unix)]
const ARRIVED: &str = "release-archives";

#[cfg(unix)]
const FETCHES_AT_A_TIME: usize = 4;

/// The archive of `row` that an earlier start kept, else from the release source.
/// Only bytes with the signed size and digest are kept or used.
#[cfg(unix)]
async fn kept_or_fetched(
    data: &Path,
    archive: &Path,
    row: &AdmittedRow,
) -> anyhow::Result<std::fs::File> {
    use anyhow::Context as _;
    use std::io::Write as _;
    let folder = data.join(ARRIVED);
    let kept = folder.join(archive.file_name().context("archive has no name")?);
    let size = row.info().size.context("archive has no size")?;
    if let Ok(bytes) = read_regular_archive(&kept, size) {
        if crate::setup::verify_release_bytes(row.name(), &bytes, row.info()).is_ok() {
            return Ok(open_archive_file(&kept)?);
        }
    }
    let bytes = crate::setup::fetch_first_party_component_via_carrier(
        data,
        row,
        crate::setup::FirstPartyCarrierContext::Runtime,
    )
    .await?;
    crate::setup::require_component_space(data, &bytes, false)?;
    // Kept whole or not at all. What cannot be kept still serves this start.
    let _ = std::fs::create_dir(&folder);
    let mut file = tempfile::NamedTempFile::new_in(&folder)
        .or_else(|_| tempfile::NamedTempFile::new_in(data))?;
    file.write_all(&bytes)?;
    Ok(file
        .persist(kept)
        .unwrap_or_else(|unkept| unkept.file.into_file()))
}

/// The archives are in `capsules`, or no start waits for them any more.
#[cfg(unix)]
pub(crate) fn drop_arrived_archives(data: &Path) {
    let _ = std::fs::remove_dir_all(data.join(ARRIVED));
}

#[cfg(unix)]
pub(crate) struct RestartArchives {
    data: PathBuf,
    paths: Vec<PathBuf>,
}

#[cfg(unix)]
impl Drop for RestartArchives {
    fn drop(&mut self) {
        let mut active = restart_archives();
        for path in &self.paths {
            active.remove(path);
        }
    }
}

#[cfg(unix)]
impl RestartArchives {
    pub(crate) async fn prepare(data: &Path) -> anyhow::Result<Self> {
        use anyhow::Context as _;
        let data = std::fs::canonicalize(data)?;
        let pins = crate::setup::installed_launch_release_pins(&data)?
            .context("Home restart requires a signed release")?;
        let capsules = data.join("capsules");
        anyhow::ensure!(
            std::fs::symlink_metadata(&capsules)?.is_dir(),
            "invalid capsule root"
        );
        use futures_util::StreamExt as _;
        let mut missing = std::collections::BTreeMap::new();
        let cutover =
            crate::update_controller::signed_archive_cutover_gate(&data).unwrap_or_default();
        for entry in std::fs::read_dir(capsules)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let Some(row) = name
                .to_str()
                .and_then(|name| pins.resolve(name, false).ok())
            else {
                continue;
            };
            let path = archive_path(&data, &row)?;
            if matches!(archive_node(&path)?, ArchiveNode::Absent) {
                missing.entry(path).or_insert(row);
            }
        }
        let home = data.clone();
        let mut arriving = futures_util::stream::iter(missing)
            .map(move |(path, row)| {
                let (home, cutover) = (home.clone(), cutover.clone());
                async move {
                    let file = kept_or_fetched(&home, &path, &row).await?;
                    let copy = RestartCopy {
                        name: row.name().to_owned(),
                        file: std::sync::Arc::new(file),
                        cutover,
                    };
                    anyhow::Ok((path, copy))
                }
            })
            .buffer_unordered(FETCHES_AT_A_TIME);
        let mut copies = RestartCopies::new();
        while let Some(arrived) = arriving.next().await {
            let (path, copy) = arrived?;
            copies.insert(path, copy);
        }
        let mut active = restart_archives();
        anyhow::ensure!(
            copies.keys().all(|path| !active.contains_key(path)),
            "Home already has a restart archive owner"
        );
        let paths = copies.keys().cloned().collect();
        active.extend(copies);
        Ok(Self { data, paths })
    }

    // Every archive write changes the directory captured by all browser
    // snapshots in this Home. Readers keep this gate through the asset read.
    pub(crate) fn cutover_gate(data: &Path) -> Option<std::sync::Arc<tokio::sync::RwLock<()>>> {
        let active = restart_archives();
        if active.is_empty() {
            return None;
        }
        let cache = data.join("capsules/.archives");
        active
            .iter()
            .find_map(|(path, copy)| (path.parent() == Some(&cache)).then(|| copy.cutover.clone()))
    }

    /// The gateway can stay on the sign-in screen for its whole lifetime.
    /// Drive publication alongside the server, then flush before dropping
    /// the private files if shutdown won the race.
    pub(crate) async fn serve<F: std::future::Future>(self, server: F) -> F::Output {
        if self.paths.is_empty() {
            return server.await;
        }
        tokio::pin!(server);
        let result = tokio::select! {
            result = &mut server => result,
            published = self.publish_after_update() => {
                if let Err(error) = published {
                    eprintln!("[gateway] Could not save restart archives: {error:#}");
                }
                server.await
            }
        };
        if let Err(error) = Self::publish_once(&self.data).await {
            eprintln!("[gateway] Could not save restart archives at shutdown: {error:#}");
        }
        result
    }

    const RETRY_INTERVAL: std::time::Duration = std::time::Duration::from_millis(200);

    async fn publish_after_update(&self) -> anyhow::Result<()> {
        use crate::install_transaction::{installed_binary, InstallTransaction};
        use anyhow::Context as _;
        let binary = installed_binary(&self.data, None)?.context("missing installed binary")?;
        loop {
            tokio::time::sleep(Self::RETRY_INTERVAL).await;
            if InstallTransaction::has_pending_recovery(&binary) {
                continue;
            }
            // The controller can still own the writer after clearing its
            // journal. The writer checks the journal again under lock.
            match Self::publish_once(&self.data).await {
                Err(error) if error.is::<crate::install_transaction::WriterUnavailable>() => {
                    continue
                }
                result => return result,
            }
        }
    }

    pub(crate) async fn publish_for_runtime(data: &Path) -> anyhow::Result<()> {
        use tokio::time::{sleep_until, timeout_at, Instant};

        // Home can answer before the old controller clears its journal and
        // releases the writer. Give both conditions one deadline. Between
        // attempts the browser can still read the private archives.
        let deadline = Instant::now() + RUNTIME_PUBLICATION_TIMEOUT;
        let mut last_error = None;
        while Instant::now() < deadline {
            match timeout_at(deadline, Self::publish_once(data)).await {
                Ok(Err(error)) if error.is::<crate::install_transaction::WriterUnavailable>() => {
                    last_error = Some(error);
                    sleep_until(deadline.min(Instant::now() + Self::RETRY_INTERVAL)).await;
                }
                Ok(result) => return result,
                Err(_) => break,
            }
        }
        Err(last_error.unwrap_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "timed out publishing Runtime archives",
            )
            .into()
        }))
    }

    async fn publish_once(data: &Path) -> anyhow::Result<()> {
        if restart_archives().is_empty() {
            return Ok(());
        }
        let data = tokio::fs::canonicalize(data).await?;
        let Some(gate) = Self::cutover_gate(&data) else {
            return Ok(());
        };
        let guard = gate.write_owned().await;
        tokio::task::spawn_blocking(move || {
            // Cancellation of the async caller cannot interrupt file writes.
            let _guard = guard;
            Self::publish(&data)
        })
        .await?
    }

    fn publish(data: &Path) -> anyhow::Result<()> {
        use anyhow::Context as _;
        let capsules = data.join("capsules");
        let cache = capsules.join(".archives");
        let pending: Vec<_> = restart_archives()
            .iter()
            .filter(|(path, _)| path.parent() == Some(&cache))
            .map(|(path, copy)| (path.clone(), copy.name.clone()))
            .collect();
        if pending.is_empty() {
            return Ok(());
        }

        // Runtime admission holds the installation writer and refuses a
        // pending journal. Resolve each copy against the now committed release.
        let release = crate::setup::admit_installed_components(
            data,
            crate::setup::FirstPartyCarrierContext::Runtime,
        )?
        .context("Home restart requires a signed release")?;
        let pins = release
            .admission
            .pins
            .as_ref()
            .context("missing signed capsule records")?;
        anyhow::ensure!(
            std::fs::symlink_metadata(&capsules)?.is_dir(),
            "invalid capsule root"
        );
        match std::fs::create_dir(&cache) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                anyhow::ensure!(
                    std::fs::symlink_metadata(&cache)?.is_dir(),
                    "invalid archive directory"
                );
            }
            Err(err) => return Err(err.into()),
        }
        let session = Session::new(data, None);
        for (path, name) in pending {
            let row = pins.resolve(&name, false)?;
            anyhow::ensure!(
                archive_path(data, &row)? == path,
                "restart archive changed for {name}"
            );
            // The read checks the signed size and digest, including for an
            // archive another writer already supplied. Never repair folders here.
            let bytes = futures_lite::future::block_on(session.read_archive(&row))?;
            if matches!(archive_node(&path)?, ArchiveNode::Absent) {
                crate::setup::require_component_space(&cache, &bytes, false)?;
                crate::setup::atomic_write_file(&path, &bytes)?;
            }
            restart_archives().remove(&path);
        }
        drop_arrived_archives(data);
        Ok(())
    }
}

#[cfg(unix)]
pub(crate) fn restart_copy(path: &Path) -> Option<std::sync::Arc<std::fs::File>> {
    restart_archives().get(path).map(|copy| copy.file.clone())
}

pub(crate) struct Session<'a> {
    data: &'a Path,
    fetch: Option<&'a crate::update::FetchFn>,
    pending: Vec<(AdmittedRow, Vec<u8>, tempfile::TempDir, PathBuf)>,
}

impl<'a> Session<'a> {
    pub(crate) fn new(data: &'a Path, fetch: Option<&'a crate::update::FetchFn>) -> Self {
        Self {
            data,
            fetch,
            pending: Vec::new(),
        }
    }

    pub(crate) async fn open(
        &mut self,
        row: &AdmittedRow,
        budget: Budget,
    ) -> anyhow::Result<WalkedBundle> {
        // Archive bytes are bounded by the admitted record. The identity
        // walk below accounts only for the files it actually reads.
        let bytes = self.read_archive(row).await?;
        #[cfg(unix)]
        if self.fetch.is_some() {
            crate::setup::require_component_space(
                &self.data.join(row.info().install_path.as_ref().unwrap()),
                &bytes,
                true,
            )?;
        }
        let (temp, folder) = unpack(&bytes, row)?;
        let walked = bundle_admission::walk_folder(&folder, budget)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        if self.fetch.is_none() {
            let installed = self.data.join(row.info().install_path.as_ref().unwrap());
            let actual = bundle_admission::walk_folder(&installed, budget)
                .map_err(|error| anyhow::anyhow!("{error}"))?;
            fn entries(
                bundle: &elastos_bundle_identity::CheckedBundle,
            ) -> std::collections::BTreeMap<&str, &[u8]> {
                bundle
                    .entries()
                    .iter()
                    .filter(|entry| {
                        !matches!(
                            entry.path.as_str(),
                            ".elastos-cid"
                                | ".elastos-artifact-sha256"
                                | ".elastos-executable-sha256"
                        )
                    })
                    .map(|entry| (entry.path.as_str(), entry.content.as_slice()))
                    .collect()
            }
            anyhow::ensure!(
                entries(&actual.bundle) == entries(&walked.bundle),
                "installed bytes differ from the signed release archive"
            );
        } else {
            self.pending.push((row.clone(), bytes, temp, folder));
        }
        Ok(walked)
    }

    /// Release records name the compressed archive. Verify installed payloads
    /// with streaming digests, so large binaries never enter the bundle encoder
    /// or its in-memory byte budget. Manifest and tree metadata stay bounded.
    pub(crate) async fn open_artifact(
        &mut self,
        row: &AdmittedRow,
        budget: Budget,
        walked: Option<&WalkedBundle>,
    ) -> anyhow::Result<(Vec<u8>, usize)> {
        anyhow::ensure!(walked.is_none() || self.fetch.is_none(), "local walks only");
        anyhow::ensure!(
            budget.max_entries > 0,
            "bundle_walk_over_budget: {} passes the entry limit",
            row.name()
        );
        let bytes = self.read_archive(row).await?;
        #[cfg(unix)]
        if self.fetch.is_some() {
            crate::setup::require_component_space(
                &self.data.join(row.info().install_path.as_ref().unwrap()),
                &bytes,
                true,
            )?;
        }
        let (temp, folder) = unpack(&bytes, row)?;
        let manifest = elastos_common::capsule_manifest_file::read(&folder.join("capsule.json"))?;
        anyhow::ensure!(
            manifest.len() as u64 <= budget.max_total_bytes,
            "bundle_walk_over_budget: {} manifest passes the total bytes limit",
            row.name()
        );
        let (expected, entries) = artifact_files(&folder, budget, None)?;
        if self.fetch.is_none() {
            let receipts = marker_receipts(row);
            let actual = if let Some(walked) = walked {
                artifact_files_from_walk(walked, budget, &receipts)?
            } else {
                let installed = self.data.join(row.info().install_path.as_ref().unwrap());
                artifact_files(&installed, budget, Some(&receipts))?.0
            };
            anyhow::ensure!(
                expected == actual,
                "installed bytes differ from the signed release archive"
            );
        } else {
            self.pending.push((row.clone(), bytes, temp, folder));
        }
        Ok((manifest, entries))
    }

    async fn read_archive(&self, row: &AdmittedRow) -> anyhow::Result<Vec<u8>> {
        let size = row
            .info()
            .size
            .ok_or_else(|| anyhow::anyhow!("release archive has no declared size"))?;
        let path = archive_path(self.data, row)?;
        // A folder, link, or special file is present. It is not a missing
        // archive, and opening it must not follow a link or block.
        match archive_node(&path)? {
            ArchiveNode::Other => anyhow::bail!("release archive is not a regular file"),
            ArchiveNode::Absent | ArchiveNode::File => {}
        }
        let bytes = match read_regular_archive(&path, size) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if !matches!(archive_node(&path)?, ArchiveNode::Absent) {
                    anyhow::bail!("release archive is not a regular file");
                }
                #[cfg(unix)]
                if self.fetch.is_none() {
                    use std::os::unix::fs::FileExt as _;
                    let copy = restart_copy(&path).ok_or(error)?;
                    anyhow::ensure!(
                        copy.metadata()?.len() == size,
                        "restart archive size differs"
                    );
                    let mut bytes = vec![0; usize::try_from(size)?];
                    copy.read_exact_at(&mut bytes, 0)?;
                    crate::setup::verify_release_bytes(row.name(), &bytes, row.info())?;
                    return Ok(bytes);
                }
                let fetch = self.fetch.ok_or(error)?;
                fetch(
                    row.info()
                        .cid
                        .clone()
                        .ok_or_else(|| anyhow::anyhow!("release archive has no CID"))?,
                )
                .await?
            }
            Err(error) => return Err(error.into()),
        };
        crate::setup::verify_release_bytes(row.name(), &bytes, row.info())?;
        Ok(bytes)
    }

    /// What one file of a signed archive hashes to, from one read of the
    /// archive that matched its signed checksum. `member` names it in full.
    #[cfg(unix)]
    pub(crate) async fn member_sha256(
        &self,
        row: &AdmittedRow,
        member: &Path,
    ) -> anyhow::Result<String> {
        use sha2::Digest as _;
        use std::io::Read as _;
        const MAX_MEMBER_BYTES: u64 = 512 << 20;
        let bytes = self.read_archive(row).await?;
        let mut found = None;
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes.as_slice()));
        for entry in archive.entries()? {
            let entry = entry?;
            let path = entry.path()?.into_owned();
            if path.strip_prefix(".").unwrap_or(&path) != member {
                continue;
            }
            anyhow::ensure!(
                entry.header().entry_type().is_file() && found.is_none(),
                "signed archive names {} twice or not as a file",
                member.display()
            );
            let mut hasher = sha2::Sha256::new();
            let read = std::io::copy(&mut entry.take(MAX_MEMBER_BYTES + 1), &mut hasher)?;
            anyhow::ensure!(
                read <= MAX_MEMBER_BYTES,
                "{} is too large",
                member.display()
            );
            found = Some(hex::encode(hasher.finalize()));
        }
        found.ok_or_else(|| anyhow::anyhow!("signed archive lacks {}", member.display()))
    }

    pub(crate) fn publish(
        self,
        pins: Option<&crate::capsule_record::ReleasePins>,
    ) -> anyhow::Result<Vec<AdmittedRow>> {
        #[cfg(unix)]
        {
            // Receipts and the signed folder CID are checked on every staged
            // tree before any swap or install-CID record. A refusal leaves the
            // data directory unchanged.
            let mut ready = Vec::new();
            for (row, bytes, temp, folder) in self.pending.into_iter().rev() {
                let pins = pins.or(row.pins.as_deref());
                crate::setup::write_recorded_receipts(&row, &folder, pins)?;
                if let Some(pins) = pins {
                    crate::bundle_admission::staged_folder_matches_record(pins, &folder, &row)
                        .map_err(|error| anyhow::anyhow!("{error}"))?;
                }
                ready.push((row, bytes, temp, folder));
            }
            let mut published = Vec::new();
            for (row, bytes, _temp, folder) in ready {
                let dest = self.data.join(row.info().install_path.as_ref().unwrap());
                // The archive follows the swap: if it is missing, repair fetches it.
                crate::setup::atomic_copy_dir(&folder, &dest)?;
                crate::setup::atomic_write_file(&archive_path(self.data, &row)?, &bytes)?;
                if crate::setup::installed_release_source(self.data)?.is_some() {
                    crate::setup::record_installed_capsule_folder(self.data, &dest);
                }
                published.push(row);
            }
            Ok(published)
        }
        #[cfg(not(unix))]
        {
            let _ = pins;
            anyhow::ensure!(
                self.pending.is_empty(),
                "release dependency publication requires Unix custody"
            );
            Ok(Vec::new())
        }
    }
}

/// What `symlink_metadata` reports at an archive path. A link is `Other`:
/// metadata succeeds and the node itself is not a regular file.
enum ArchiveNode {
    Absent,
    File,
    Other,
}

fn archive_node(path: &Path) -> std::io::Result<ArchiveNode> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(ArchiveNode::File),
        Ok(_) => Ok(ArchiveNode::Other),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ArchiveNode::Absent),
        Err(error) => Err(error),
    }
}

fn open_archive_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options.open(path)
}

pub(crate) fn read_regular_archive(path: &Path, size: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = open_archive_file(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "release archive is not a regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(size.saturating_add(1)).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The signed archive of `row` that this Home keeps. Bytes that are not the signed
/// ones are no copy: the caller fetches the row then.
pub(crate) fn kept_archive(data: &Path, row: &AdmittedRow) -> Option<Vec<u8>> {
    let path = archive_path(data, row).ok()?;
    let bytes = read_regular_archive(&path, row.info().size?).ok()?;
    crate::setup::verify_release_bytes(row.name(), &bytes, row.info()).ok()?;
    Some(bytes)
}

pub(crate) fn archive_path(data: &Path, row: &AdmittedRow) -> anyhow::Result<PathBuf> {
    let digest = row
        .info()
        .checksum
        .as_deref()
        .and_then(|value| value.strip_prefix("sha256:"))
        .ok_or_else(|| anyhow::anyhow!("release archive has no sha256 digest"))?;
    digest_path(data, digest)
}

pub(crate) fn digest_path(data: &Path, digest: &str) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(
        digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "release archive digest is invalid"
    );
    Ok(data.join("capsules/.archives").join(digest))
}

pub(crate) fn unpack(
    bytes: &[u8],
    row: &AdmittedRow,
) -> anyhow::Result<(tempfile::TempDir, PathBuf)> {
    let relative = row
        .info()
        .extract_path
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("Tarball component missing extract_path"))?;
    anyhow::ensure!(
        !Path::new(relative).is_absolute()
            && Path::new(relative)
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_))),
        "unsafe extract_path"
    );
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("archive");
    std::fs::create_dir(&root)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Like tar xzf, keep the caller's creation mask. A new directory
        // reveals it without changing the process-wide umask while threads run.
        // The enclosing temporary directory keeps this root private.
        archive.set_mask(!std::fs::metadata(&root)?.permissions().mode() & 0o777);
    }
    archive.unpack(&root)?;
    let folder = root.join(relative);
    Ok((temp, folder))
}

#[cfg(unix)]
pub(crate) struct VerifiedArchiveComponent {
    pub(crate) manifest: elastos_common::CapsuleManifest,
    pub(crate) manifest_bytes: Vec<u8>,
    pub(crate) entrypoint: Vec<u8>,
    /// Files of the parts folder and `record.json`, by bundle path.
    pub(crate) parts: Vec<(String, Vec<u8>)>,
    pub(crate) remaining_closure_budget: Budget,
    pub(crate) row: AdmittedRow,
    pub(crate) cid: String,
}

/// Resolve a release member by its destination, not by a name supplied by
/// the installed folder. Both launch entrances use this same archive check.
#[cfg(unix)]
pub(crate) fn installed_archive_component(
    data: Option<&Path>,
    folder: &Path,
) -> anyhow::Result<VerifiedArchiveComponent> {
    use anyhow::Context;
    let data = data.context("archive_launch_not_release_member: no Home data directory")?;
    let pins = crate::setup::installed_launch_release_pins(data)?
        .context("archive_launch_not_release_member: no installed release pins")?;
    installed_archive_component_with_pins(data, folder, pins)
}

#[cfg(unix)]
pub(crate) fn installed_archive_component_with_pins(
    data: &Path,
    folder: &Path,
    pins: std::sync::Arc<crate::capsule_record::ReleasePins>,
) -> anyhow::Result<VerifiedArchiveComponent> {
    use anyhow::Context;
    let row = pins
        .resolve_installed_path(data, folder)
        .context("archive_launch_not_release_member: folder is outside the signed destinations")?;
    let signed_folder = data.join(
        row.info()
            .install_path
            .as_ref()
            .expect("resolved destination"),
    );
    anyhow::ensure!(
        std::fs::symlink_metadata(signed_folder).is_ok_and(|meta| meta.is_dir()),
        "archive_launch_not_release_member: signed destination is not a directory"
    );
    let mut verified = verify_installed_archive_component(data, folder, &row, pins.record(&row)?)?;
    verified.row.pins = Some(pins);
    Ok(verified)
}

#[cfg(unix)]
struct ArchiveHashReader<R> {
    inner: R,
    hash: sha2::Sha256,
    unixfs: Option<crate::content::FileCidReducer>,
}

#[cfg(unix)]
impl<R> ArchiveHashReader<R> {
    fn new(inner: R, cid: &cid::Cid) -> Self {
        Self {
            inner,
            hash: sha2::Sha256::default(),
            // Use the same Kubo importer as Carrier, with the leaf profile
            // selected by the requested CID. Raw CIDs use the archive SHA-256.
            unixfs: (cid.codec() == 0x70).then(|| crate::content::FileCidReducer::new(cid)),
        }
    }
}

#[cfg(unix)]
impl<R: std::io::Read> std::io::Read for ArchiveHashReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        use sha2::Digest;
        let n = self.inner.read(buf)?;
        self.hash.update(&buf[..n]);
        if let Some(reducer) = &mut self.unixfs {
            reducer.push(&buf[..n]);
        }
        Ok(n)
    }
}

#[cfg(unix)]
pub(crate) fn verify_installed_archive_component(
    data: &Path,
    folder: &Path,
    row: &AdmittedRow,
    record: &crate::capsule_record::CapsuleRecord,
) -> anyhow::Result<VerifiedArchiveComponent> {
    use anyhow::{ensure, Context};
    use sha2::{Digest, Sha256};
    use std::io::{BufRead, BufReader, Read, Seek};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    ensure!(
        !record.bundle_cid.is_empty(),
        "archive_launch_bundle_cid_missing"
    );
    ensure!(
        record.bundle_cid == record.cid && row.info().cid.as_deref() == Some(&record.cid),
        "archive_launch_bundle_cid_mismatch"
    );
    let size = row
        .info()
        .size
        .filter(|size| {
            *size == record.size
                && (1..=elastos_common::MAX_WHOLE_CONTENT_BYTES as u64).contains(size)
        })
        .context("archive_launch_size_invalid")?;
    ensure!(
        row.info()
            .checksum
            .as_deref()
            .and_then(|s| s.strip_prefix("sha256:"))
            == Some(record.sha256.as_str()),
        "archive_launch_digest_mismatch"
    );
    let cid = cid::Cid::try_from(record.cid.as_str()).context("archive_launch_cid_invalid")?;
    match cid.codec() {
        0x55 | 0x70 => {}
        codec => anyhow::bail!("archive_launch_unsupported_cid_codec: {codec:#x}"),
    }
    ensure!(
        cid.hash().code() == 0x12 && cid.hash().size() == 32,
        "archive_launch_cid_invalid"
    );
    let prefix = row
        .info()
        .extract_path
        .as_deref()
        .context("archive_launch_extract_path_missing")?;
    safe_tar_path(prefix, bundle_admission::BUNDLE_WALK_BUDGET)?;
    let path = archive_path(data, row)?;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .context("archive_launch_archive_unavailable")?;
    let before = file.metadata()?;
    ensure!(
        before.is_file() && before.len() == size,
        "archive_launch_size_invalid"
    );

    // Hash the compressed bytes that the decoder actually receives. An fd
    // alone prevents replacement, but does not prevent writes to that inode.
    const TAR_LIMIT: u64 =
        RELEASE_CAPSULE_MAX_BYTES + RELEASE_CAPSULE_MAX_ENTRIES as u64 * 4096 + 10240;
    let mut reader = ArchiveHashReader::new((&mut file).take(size + 1), &cid);
    let mut compressed = BufReader::new(&mut reader);
    let mut tar =
        tar::Archive::new(flate2::bufread::GzDecoder::new(&mut compressed).take(TAR_LIMIT + 1));
    let scanned = scan_capsule_tar(&mut tar, Path::new(prefix));
    // On a malformed stream, report an archive refusal and never use the
    // provisional scan. A successful scan must also validate the gzip tail.
    let ScannedCapsule {
        files: expected,
        offsets,
        manifest_bytes,
    } = scanned.context("archive_launch_tar_invalid")?;
    let mut decoded = tar.into_inner();
    let mut buffer = [0; 65536];
    loop {
        let n = decoded
            .read(&mut buffer)
            .context("archive_launch_tar_invalid")?;
        if n == 0 {
            break;
        }
        ensure!(
            buffer[..n].iter().all(|b| *b == 0),
            "archive_launch_tar_invalid: trailing data"
        );
    }
    ensure!(
        decoded.limit() != 0,
        "archive_launch_tar_invalid: decoded byte limit"
    );
    ensure!(
        compressed.fill_buf()?.is_empty() && reader.inner.limit() == 1,
        "archive_launch_size_invalid"
    );
    let digest: [u8; 32] = reader.hash.finalize().into();
    ensure!(
        hex::encode(digest) == record.sha256,
        "archive_launch_digest_mismatch"
    );
    if let Some(reducer) = reader.unixfs {
        ensure!(reducer.matches(&cid), "archive_launch_unixfs_cid_mismatch");
    } else {
        ensure!(
            cid.hash().digest() == digest,
            "archive_launch_raw_cid_mismatch"
        );
    }

    let budget = bundle_admission::BUNDLE_WALK_BUDGET;
    let (installed, report) = artifact_tree(folder, budget, Some(&marker_receipts(row)), true)
        .context("archive_launch_installed_tree_invalid")?;
    ensure!(
        expected == installed,
        "archive_launch_installed_tree_mismatch"
    );
    let manifest = crate::bundle_admission::ordinary_manifest(&manifest_bytes)
        .context("archive_launch_manifest_invalid")?;
    manifest
        .validate()
        .map_err(|err| anyhow::anyhow!("archive_launch_manifest_invalid: {err}"))?;
    ensure!(
        manifest.name == row.name() && manifest.is_component_capsule(),
        "archive_launch_manifest_mismatch"
    );

    // Tar entry order is arbitrary. Seek in decoded coordinates on the same
    // fd, then authenticate each bounded buffer against the verified scan.
    let limit = elastos_compute::providers::COMPONENT_MAX_BYTES as u64;
    ensure!(
        expected
            .get(&manifest.entrypoint)
            .context("archive_launch_entrypoint_missing")?
            .0
            <= limit,
        "archive_launch_entrypoint_over_budget"
    );
    // The app's parts load with it, and a record.json is checked with it.
    let mut wanted = Vec::new();
    let mut parts_left = elastos_module_record::MAX_DEPENDENCIES_BYTES as u64;
    for (name, (len, hash)) in &expected {
        let part = name.starts_with(bundle_admission::PARTS_FOLDER);
        if part {
            parts_left = parts_left
                .checked_sub(*len)
                .context("archive_launch_parts_over_budget")?;
        }
        let record = name == bundle_admission::MODULE_RECORD_FILE;
        ensure!(
            !record || *len <= elastos_module_record::MAX_RECORD_BYTES as u64,
            "archive_launch_record_over_budget"
        );
        if part || record || *name == manifest.entrypoint {
            let offset = offsets
                .get(name)
                .context("archive_launch_entrypoint_missing")?;
            wanted.push((*offset, *len, hash, name));
        }
    }
    wanted.sort();
    file.rewind()?;
    let mut decoded = flate2::read::GzDecoder::new((&mut file).take(size));
    let (mut at, mut entrypoint, mut parts) = (0, Vec::new(), Vec::new());
    for (offset, len, hash, name) in wanted {
        let skip = offset
            .checked_sub(at)
            .context("archive_launch_entrypoint_mismatch")?;
        ensure!(
            std::io::copy(&mut (&mut decoded).take(skip), &mut std::io::sink())? == skip,
            "archive_launch_entrypoint_mismatch"
        );
        let mut bytes = Vec::with_capacity(len as usize);
        (&mut decoded).take(len).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 == len && <[u8; 32]>::from(Sha256::digest(&bytes)) == *hash,
            "archive_launch_entrypoint_mismatch"
        );
        at = offset + len;
        match *name == manifest.entrypoint {
            true => entrypoint = bytes,
            false => parts.push((name.clone(), bytes)),
        }
    }
    drop(decoded);
    let after = file.metadata()?;
    ensure!(
        (
            before.dev(),
            before.ino(),
            before.len(),
            before.modified()?,
            before.ctime(),
            before.ctime_nsec()
        ) == (
            after.dev(),
            after.ino(),
            after.len(),
            after.modified()?,
            after.ctime(),
            after.ctime_nsec()
        ),
        "archive_launch_archive_changed"
    );
    Ok(VerifiedArchiveComponent {
        row: row.clone(),
        manifest,
        manifest_bytes,
        entrypoint,
        parts,
        remaining_closure_budget: bundle_admission::budget_after(budget, &report),
        cid: record.cid.clone(),
    })
}

#[cfg(unix)]
fn safe_tar_path(text: &str, budget: Budget) -> anyhow::Result<()> {
    anyhow::ensure!(
        !text.is_empty()
            && text.len() <= budget.max_path_bytes
            && text.split('/').count() <= budget.max_depth
            && text
                .split('/')
                .all(|part| !matches!(part, "" | "." | "..") && !part.contains('\0')),
        "unsafe archive path"
    );
    Ok(())
}

#[cfg(unix)]
struct ScannedCapsule {
    files: ArtifactFiles,
    offsets: std::collections::BTreeMap<String, u64>,
    manifest_bytes: Vec<u8>,
}

#[cfg(unix)]
fn scan_capsule_tar(
    tar: &mut tar::Archive<impl std::io::Read>,
    prefix: &Path,
) -> anyhow::Result<ScannedCapsule> {
    use anyhow::{ensure, Context};
    use sha2::{Digest, Sha256};
    use std::io::Read;

    let budget = bundle_admission::BUNDLE_WALK_BUDGET;
    let mut files = ArtifactFiles::new();
    let mut offsets = std::collections::BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut manifest = None;
    let mut pax = None;
    let mut bytes = RELEASE_CAPSULE_RECEIPT_BYTES;
    let mut buffer = [0; 65536];
    // Raw iteration lets us bound extension records before tar allocates for
    // them. The release publisher uses local PAX path records for long names.
    for (i, entry) in tar.entries()?.raw(true).enumerate() {
        ensure!(
            i < RELEASE_CAPSULE_MAX_ENTRIES * 2 + 1,
            "too many tar headers"
        );
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if kind.is_pax_local_extensions() {
            ensure!(pax.is_none() && entry.size() <= 4096, "invalid PAX header");
            let mut path = None;
            for pair in entry.pax_extensions()?.context("missing PAX metadata")? {
                let pair = pair?;
                ensure!(
                    pair.key()? == "path" && path.is_none(),
                    "unsupported PAX metadata"
                );
                path = Some(pair.value()?.to_owned());
            }
            pax = Some(path.context("missing PAX path")?);
            continue;
        }
        ensure!(kind.is_file() || kind.is_dir(), "unsupported tar entry");
        let path = match pax.take() {
            Some(path) => path,
            None => entry
                .path()?
                .to_str()
                .context("non-UTF-8 tar path")?
                .to_owned(),
        };
        let path = if kind.is_dir() {
            path.strip_suffix('/').unwrap_or(&path)
        } else {
            &path
        };
        safe_tar_path(
            path,
            Budget {
                max_path_bytes: budget.max_path_bytes + prefix.as_os_str().len() + 1,
                max_depth: budget.max_depth + prefix.components().count(),
                ..budget
            },
        )?;
        let relative = Path::new(path)
            .strip_prefix(prefix)?
            .to_str()
            .context("non-UTF-8 archive entry")?;
        ensure!(seen.insert(relative.to_owned()), "duplicate tar path");
        ensure!(
            seen.len()
                <= budget.max_entries.min(RELEASE_CAPSULE_MAX_ENTRIES)
                    - RELEASE_CAPSULE_RECEIPT_ENTRIES
                    + 1,
            "too many tar entries"
        );
        if relative.is_empty() {
            ensure!(
                kind.is_dir() && entry.size() == 0,
                "archive root is not a directory"
            );
            continue;
        }
        safe_tar_path(relative, budget)?;
        ensure!(
            !marker_name(relative),
            "archive contains an install receipt"
        );
        for parent in Path::new(relative)
            .ancestors()
            .skip(1)
            .take_while(|p| !p.as_os_str().is_empty())
        {
            let parent = parent.to_str().context("non-UTF-8 archive parent")?;
            let value = files.entry(parent.to_owned()).or_insert(ARTIFACT_DIRECTORY);
            ensure!(
                *value == ARTIFACT_DIRECTORY,
                "archive path is both file and directory"
            );
        }
        ensure!(
            files.len()
                < budget.max_entries.min(RELEASE_CAPSULE_MAX_ENTRIES)
                    - RELEASE_CAPSULE_RECEIPT_ENTRIES,
            "too many archive entries"
        );
        if kind.is_dir() {
            ensure!(entry.size() == 0, "invalid tar directory");
            let value = files
                .entry(relative.to_owned())
                .or_insert(ARTIFACT_DIRECTORY);
            ensure!(
                *value == ARTIFACT_DIRECTORY,
                "archive path is both file and directory"
            );
            continue;
        }
        let len = entry.size();
        bytes = bytes.checked_add(len).context("archive byte overflow")?;
        ensure!(
            bytes <= RELEASE_CAPSULE_MAX_BYTES,
            "archive file bytes over budget"
        );
        let keep = relative == "capsule.json";
        if keep {
            ensure!(
                len <= elastos_common::capsule_manifest_file::MAX_CAPSULE_MANIFEST_BYTES,
                "archive manifest over budget"
            );
        }
        let mut hash = Sha256::new();
        let mut remaining = len;
        let mut captured = Vec::new();
        offsets.insert(relative.to_owned(), entry.raw_file_position());
        while remaining != 0 {
            let n = remaining.min(buffer.len() as u64) as usize;
            entry.read_exact(&mut buffer[..n])?;
            hash.update(&buffer[..n]);
            if keep {
                captured.extend_from_slice(&buffer[..n]);
            }
            remaining -= n as u64;
        }
        if keep {
            manifest = Some(captured);
        }
        ensure!(
            files
                .insert(relative.to_owned(), (len, hash.finalize().into()))
                .is_none(),
            "archive path is both file and directory"
        );
    }
    ensure!(pax.is_none(), "dangling PAX header");
    Ok(ScannedCapsule {
        files,
        offsets,
        manifest_bytes: manifest.context("missing archive manifest")?,
    })
}

/// Keep only paths, lengths and digests. Each file uses one fixed-size buffer;
/// entry, path and depth limits bound the retained metadata and recursion.
type ArtifactFiles = std::collections::BTreeMap<String, (u64, [u8; 32])>;
const ARTIFACT_DIRECTORY: (u64, [u8; 32]) = (u64::MAX, [0; 32]);

/// Receipt files setup writes beside an extracted capsule. A larger file is
/// not a receipt: it must not be skipped, and it must not push the folder
/// walk over its byte budget.
const MARKER_MAX_BYTES: u64 =
    RELEASE_CAPSULE_RECEIPT_BYTES / RELEASE_CAPSULE_RECEIPT_ENTRIES as u64;

pub(crate) struct MarkerReceipts {
    cid: String,
    sha256: String,
}

fn marker_receipts(row: &AdmittedRow) -> MarkerReceipts {
    let checksum = row.info().checksum.as_deref().unwrap_or("");
    MarkerReceipts {
        cid: row.info().cid.clone().unwrap_or_default(),
        sha256: checksum
            .strip_prefix("sha256:")
            .unwrap_or(checksum)
            .to_owned(),
    }
}

fn marker_name(relative: &str) -> bool {
    matches!(
        relative,
        ".elastos-cid" | ".elastos-artifact-sha256" | ".elastos-executable-sha256"
    )
}

fn read_bounded_marker(
    path: &Path,
    metadata: &std::fs::Metadata,
    relative: &str,
) -> anyhow::Result<Vec<u8>> {
    use std::io::Read;
    anyhow::ensure!(
        metadata.is_file(),
        "artifact marker is not a regular file: {relative}"
    );
    anyhow::ensure!(
        metadata.len() <= MARKER_MAX_BYTES,
        "artifact marker exceeds its bound: {relative}"
    );
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    anyhow::ensure!(
        file.metadata()?.is_file(),
        "artifact marker is not a regular file: {relative}"
    );
    let mut bytes = Vec::new();
    file.take(MARKER_MAX_BYTES + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 == metadata.len(),
        "artifact marker changed during verification: {relative}"
    );
    Ok(bytes)
}

fn require_marker(
    found: &std::collections::BTreeMap<String, Vec<u8>>,
    name: &str,
    expected: &str,
) -> anyhow::Result<()> {
    if expected.is_empty() {
        return Ok(());
    }
    let Some(bytes) = found.get(name) else {
        anyhow::bail!("artifact marker {name} is missing");
    };
    anyhow::ensure!(
        bytes.as_slice() == format!("{expected}\n").as_bytes(),
        "artifact marker {name} differs from the signed record"
    );
    Ok(())
}

fn check_markers(
    found: &std::collections::BTreeMap<String, Vec<u8>>,
    receipts: &MarkerReceipts,
    files: &ArtifactFiles,
) -> anyhow::Result<()> {
    // A receipt the record hashes and that is absent is not the signed folder.
    // Repair treats that as a byte difference and writes the receipt again.
    require_marker(found, ".elastos-cid", &receipts.cid)?;
    require_marker(found, ".elastos-artifact-sha256", &receipts.sha256)?;
    if let Some(bytes) = found.get(".elastos-executable-sha256") {
        let hex_digit = |byte: u8| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase();
        anyhow::ensure!(
            bytes.len() == 65 && bytes[64] == b'\n' && bytes[..64].iter().copied().all(hex_digit),
            "artifact marker .elastos-executable-sha256 is not a sha256 receipt"
        );
        let text = std::str::from_utf8(&bytes[..64]).unwrap_or("");
        anyhow::ensure!(
            files
                .values()
                .any(|&(len, digest)| len != u64::MAX && hex::encode(digest) == text),
            "artifact marker .elastos-executable-sha256 does not name an installed file"
        );
    }
    Ok(())
}

/// Reuse the installed tree already checked for its bundle CID.
fn artifact_files_from_walk(
    walked: &WalkedBundle,
    budget: Budget,
    receipts: &MarkerReceipts,
) -> anyhow::Result<ArtifactFiles> {
    use sha2::{Digest, Sha256};

    let reject_marker_directory = |path: &str| {
        anyhow::ensure!(
            !marker_name(path.split('/').next().unwrap_or(path)),
            "artifact marker is not a regular file: {path}"
        );
        Ok(())
    };
    for folder in &walked.report.empty_folders {
        reject_marker_directory(folder)?;
    }
    let mut files = ArtifactFiles::new();
    let mut markers = std::collections::BTreeMap::new();
    let mut payload_bytes = 0u64;
    for entry in walked.bundle.entries() {
        let len = entry.content.len() as u64;
        if marker_name(&entry.path) {
            anyhow::ensure!(
                len <= MARKER_MAX_BYTES,
                "artifact marker exceeds its bound: {}",
                entry.path
            );
            markers.insert(entry.path.clone(), entry.content.clone());
        } else {
            reject_marker_directory(&entry.path)?;
            payload_bytes = payload_bytes.saturating_add(len);
            files.insert(
                entry.path.clone(),
                (len, Sha256::digest(&entry.content).into()),
            );
        }
    }
    let entries = walked
        .report
        .entries
        .saturating_sub(markers.len())
        .saturating_add(RELEASE_CAPSULE_RECEIPT_ENTRIES);
    anyhow::ensure!(
        entries <= budget.max_entries.min(RELEASE_CAPSULE_MAX_ENTRIES),
        "bundle_walk_over_budget: artifact passes the entries limit"
    );
    anyhow::ensure!(
        payload_bytes.saturating_add(RELEASE_CAPSULE_RECEIPT_BYTES) <= RELEASE_CAPSULE_MAX_BYTES,
        "bundle_walk_over_budget: artifact passes the total bytes limit"
    );
    check_markers(&markers, receipts, &files)?;
    Ok(files)
}

pub(crate) fn artifact_files(
    root: &Path,
    budget: Budget,
    receipts: Option<&MarkerReceipts>,
) -> anyhow::Result<(ArtifactFiles, usize)> {
    artifact_tree(root, budget, receipts, false).map(|(files, report)| (files, report.entries))
}

fn artifact_tree(
    root: &Path,
    budget: Budget,
    receipts: Option<&MarkerReceipts>,
    include_directories: bool,
) -> anyhow::Result<(ArtifactFiles, elastos_bundle_identity::WalkReport)> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    struct Usage {
        entries: usize,
        bytes: u64,
        include_directories: bool,
    }
    fn visit(
        root: &Path,
        path: &Path,
        budget: Budget,
        usage: &mut Usage,
        files: &mut ArtifactFiles,
        markers: &mut std::collections::BTreeMap<String, Vec<u8>>,
        buffer: &mut [u8; 65536],
    ) -> anyhow::Result<()> {
        let relative = path
            .strip_prefix(root)?
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("artifact path is not UTF-8"))?;
        let metadata = std::fs::symlink_metadata(path)?;
        if marker_name(relative) {
            let marker = read_bounded_marker(path, &metadata, relative)?;
            if usage.include_directories {
                usage.entries += 1;
                usage.bytes = usage.bytes.saturating_add(marker.len() as u64);
            }
            markers.insert(relative.to_owned(), marker);
            return Ok(());
        }
        usage.entries += 1;
        let entry_limit = budget.max_entries.min(RELEASE_CAPSULE_MAX_ENTRIES);
        anyhow::ensure!(
            usage.entries <= entry_limit,
            "bundle_walk_over_budget: {relative} exceeds the artifact metadata limits ({entry_limit} entries)"
        );
        anyhow::ensure!(
            Path::new(relative).components().count() <= budget.max_depth
                && relative.len() <= budget.max_path_bytes,
            "bundle_walk_over_budget: {relative} passes the artifact metadata limits"
        );
        if metadata.is_dir() {
            if usage.include_directories {
                files.insert(relative.to_owned(), ARTIFACT_DIRECTORY);
            }
            for entry in std::fs::read_dir(path)? {
                visit(root, &entry?.path(), budget, usage, files, markers, buffer)?;
            }
        } else {
            anyhow::ensure!(
                metadata.is_file(),
                "artifact entry is not a regular file: {relative}"
            );
            usage.bytes = usage.bytes.saturating_add(metadata.len());
            // Complete metadata accounting after a byte overflow, without
            // hashing an oversized payload. Entry overflow keeps priority.
            if usage.bytes > RELEASE_CAPSULE_MAX_BYTES {
                return Ok(());
            }
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let mut file = options.open(path)?;
            anyhow::ensure!(
                file.metadata()?.is_file(),
                "artifact entry is not a regular file: {relative}"
            );
            let before = file.metadata()?;
            let mut digest = Sha256::new();
            let mut length = 0u64;
            loop {
                let read = file.read(buffer)?;
                if read == 0 {
                    break;
                }
                length += read as u64;
                anyhow::ensure!(
                    length <= metadata.len(),
                    "artifact file grew during verification: {relative}"
                );
                digest.update(&buffer[..read]);
            }
            let after = file.metadata()?;
            anyhow::ensure!(
                length == metadata.len()
                    && before.len() == after.len()
                    && before.modified()? == after.modified()?,
                "artifact file changed during verification: {relative}"
            );
            files.insert(relative.to_owned(), (length, digest.finalize().into()));
        }
        Ok(())
    }
    anyhow::ensure!(
        std::fs::symlink_metadata(root)?.is_dir(),
        "artifact root is not a directory"
    );
    let mut files = ArtifactFiles::new();
    let mut markers = std::collections::BTreeMap::new();
    // Installation reserves receipt space. Launch accounts for the installed
    // tree like a folder walk: each directory and each actual receipt once.
    let (entries, bytes) = if include_directories {
        (0, 0)
    } else {
        (
            RELEASE_CAPSULE_RECEIPT_ENTRIES,
            RELEASE_CAPSULE_RECEIPT_BYTES,
        )
    };
    let mut usage = Usage {
        entries,
        bytes,
        include_directories,
    };
    let mut buffer = [0u8; 65536];
    for entry in std::fs::read_dir(root)? {
        visit(
            root,
            &entry?.path(),
            budget,
            &mut usage,
            &mut files,
            &mut markers,
            &mut buffer,
        )?;
    }
    anyhow::ensure!(
        usage.entries <= budget.max_entries.min(RELEASE_CAPSULE_MAX_ENTRIES),
        "bundle_walk_over_budget: artifact passes the entries limit"
    );
    anyhow::ensure!(
        usage.bytes <= RELEASE_CAPSULE_MAX_BYTES,
        "bundle_walk_over_budget: artifact passes the total bytes limit"
    );
    if let Some(receipts) = receipts {
        check_markers(&markers, receipts, &files)?;
    }
    let report = elastos_bundle_identity::WalkReport {
        entries: usage.entries,
        bytes: usage.bytes,
        ..Default::default()
    };
    Ok((files, report))
}

#[cfg(test)]
mod tests {
    use super::{artifact_files, MarkerReceipts, MARKER_MAX_BYTES};
    use crate::bundle_admission::BUNDLE_WALK_BUDGET;

    fn receipts() -> MarkerReceipts {
        MarkerReceipts {
            cid: "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu".into(),
            sha256: "ab".repeat(32),
        }
    }

    #[test]
    fn artifact_parity_reuses_the_checked_files_and_validates_receipts() {
        let root = tempfile::tempdir().unwrap();
        let receipts = receipts();
        let manifest = root.path().join("capsule.json");
        std::fs::write(
            &manifest,
            r#"{"schema":"elastos.capsule/v1","version":"1.0.0","name":"fixture","role":"content","type":"data","projections":["content"],"entrypoint":"payload.bin"}"#,
        )
        .unwrap();
        std::fs::write(
            root.path().join(".elastos-cid"),
            format!("{}\n", receipts.cid),
        )
        .unwrap();
        let sha = root.path().join(".elastos-artifact-sha256");
        std::fs::write(&sha, format!("{}\n", receipts.sha256)).unwrap();
        let expected = artifact_files(root.path(), BUNDLE_WALK_BUDGET, Some(&receipts))
            .unwrap()
            .0;
        let walked = crate::bundle_admission::walk_folder(root.path(), BUNDLE_WALK_BUDGET).unwrap();
        std::fs::remove_file(&manifest).unwrap();
        std::fs::remove_file(&sha).unwrap();
        let actual =
            super::artifact_files_from_walk(&walked, BUNDLE_WALK_BUDGET, &receipts).unwrap();
        assert_eq!(actual, expected);
        let wrong = MarkerReceipts {
            sha256: "cd".repeat(32),
            ..receipts
        };
        let error =
            super::artifact_files_from_walk(&walked, BUNDLE_WALK_BUDGET, &wrong).unwrap_err();
        assert!(
            error.to_string().contains("differs from the signed record"),
            "{error}"
        );
    }

    #[test]
    fn artifact_entries_accept_the_shared_ceiling_and_refuse_the_next_directory() {
        use elastos_bundle_identity::{
            RELEASE_CAPSULE_MAX_ENTRIES, RELEASE_CAPSULE_RECEIPT_ENTRIES,
        };
        let root = tempfile::tempdir().unwrap();
        for index in 0..RELEASE_CAPSULE_MAX_ENTRIES - RELEASE_CAPSULE_RECEIPT_ENTRIES {
            std::fs::create_dir(root.path().join(format!("d{index}"))).unwrap();
        }
        let (files, entries) = artifact_files(root.path(), BUNDLE_WALK_BUDGET, None).unwrap();
        assert!(files.is_empty());
        assert_eq!(entries, RELEASE_CAPSULE_MAX_ENTRIES);
        std::fs::create_dir(root.path().join("extra")).unwrap();
        let error = artifact_files(root.path(), BUNDLE_WALK_BUDGET, None).unwrap_err();
        assert!(error.to_string().contains("metadata limits"), "{error}");
    }

    #[test]
    fn an_artifact_over_the_shared_byte_ceiling_is_refused_without_reading_it() {
        let root = tempfile::tempdir().unwrap();
        std::fs::File::create(root.path().join("payload"))
            .unwrap()
            .set_len(elastos_bundle_identity::RELEASE_CAPSULE_MAX_BYTES)
            .unwrap();
        let error = artifact_files(root.path(), BUNDLE_WALK_BUDGET, None).unwrap_err();
        assert!(error.to_string().contains("total bytes"), "{error}");
    }

    #[test]
    fn directories_and_receipt_slots_share_the_artifact_entry_bound() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("bin")).unwrap();
        std::fs::write(root.path().join("bin/tool"), b"payload").unwrap();
        let budget = elastos_bundle_identity::Budget {
            max_entries: 5,
            ..BUNDLE_WALK_BUDGET
        };
        assert_eq!(artifact_files(root.path(), budget, None).unwrap().1, 5);
        let budget = elastos_bundle_identity::Budget {
            max_entries: 4,
            ..budget
        };
        assert!(artifact_files(root.path(), budget, None)
            .unwrap_err()
            .to_string()
            .contains("metadata limits"));
        // Actual receipts occupy the reserved slots and never add another charge.
        std::fs::write(root.path().join(".elastos-cid"), b"cid\n").unwrap();
        std::fs::write(root.path().join(".elastos-artifact-sha256"), b"hash\n").unwrap();
        std::fs::write(root.path().join(".elastos-executable-sha256"), b"hash\n").unwrap();
        let budget = elastos_bundle_identity::Budget {
            max_entries: 5,
            ..budget
        };
        assert_eq!(artifact_files(root.path(), budget, None).unwrap().1, 5);
    }

    #[cfg(unix)]
    #[test]
    fn archive_launch_stream_matches_pinned_kubo_file_imports() {
        use std::io::{self, Read};

        // All-zero vectors from content.rs Kubo parity tests. The larger
        // CIDv0 opens a second link layer. The CIDv1 uses raw leaves.
        for (size, expected) in [
            (1, "QmS9JArPwa55ePgDnyg6TzX24mYTS1b1vLqWNebyVotKxQ"),
            (
                174 * 262_144 + 1,
                "QmehMASWcBsX7VcEQqs6rpR5AHoBfKyBVEgmkJHjpPg8jq",
            ),
            (
                64 * 1024 * 1024 + 1,
                "bafybeifky37h74hoftm3v3ecyfh5bg6ozwbplp7bavvbjf2ari2jbqtuyu",
            ),
        ] {
            let cid = cid::Cid::try_from(expected).unwrap();
            let mut reader = super::ArchiveHashReader::new(io::repeat(0).take(size), &cid);
            assert_eq!(io::copy(&mut reader, &mut io::sink()).unwrap(), size);
            assert!(reader.unixfs.unwrap().matches(&cid), "{expected}");
        }
    }

    #[test]
    fn archive_launch_charges_only_installed_entries_and_bytes() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("bin")).unwrap();
        std::fs::write(root.path().join("bin/tool"), b"payload").unwrap();
        let expected = receipts();
        let cid = format!("{}\n", expected.cid);
        let sha256 = format!("{}\n", expected.sha256);
        std::fs::write(root.path().join(".elastos-cid"), &cid).unwrap();
        std::fs::write(root.path().join(".elastos-artifact-sha256"), &sha256).unwrap();
        let (_, report) =
            super::artifact_tree(root.path(), BUNDLE_WALK_BUDGET, Some(&expected), true).unwrap();
        let exact = elastos_bundle_identity::Budget {
            max_entries: 4,
            max_total_bytes: (7 + cid.len() + sha256.len()) as u64,
            ..BUNDLE_WALK_BUDGET
        };
        let remainder = crate::bundle_admission::budget_after(exact, &report);
        assert_eq!(report.entries, exact.max_entries);
        assert_eq!(report.bytes, exact.max_total_bytes);
        assert_eq!(remainder.max_entries, 0);
        assert_eq!(remainder.max_total_bytes, 0);
    }

    #[test]
    fn an_oversized_receipt_marker_is_refused() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("payload.bin"), b"payload").unwrap();
        std::fs::write(
            root.path().join(".elastos-cid"),
            vec![b'x'; MARKER_MAX_BYTES as usize + 1],
        )
        .unwrap();
        let error = artifact_files(root.path(), BUNDLE_WALK_BUDGET, Some(&receipts())).unwrap_err();
        assert!(error.to_string().contains("exceeds its bound"), "{error}");
    }

    #[test]
    fn a_missing_receipt_marker_is_refused() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("payload.bin"), b"payload").unwrap();
        let error = artifact_files(root.path(), BUNDLE_WALK_BUDGET, Some(&receipts())).unwrap_err();
        assert!(
            error.to_string().contains(".elastos-cid is missing"),
            "{error}"
        );
    }

    #[test]
    fn a_receipt_marker_must_match_the_signed_record() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("payload.bin"), b"payload").unwrap();
        let expected = receipts();
        std::fs::write(
            root.path().join(".elastos-cid"),
            format!("{}\n", expected.cid),
        )
        .unwrap();
        std::fs::write(
            root.path().join(".elastos-artifact-sha256"),
            b"not-the-signed-checksum\n",
        )
        .unwrap();
        let error = artifact_files(root.path(), BUNDLE_WALK_BUDGET, Some(&expected)).unwrap_err();
        assert!(
            error.to_string().contains(".elastos-artifact-sha256"),
            "{error}"
        );
        std::fs::write(
            root.path().join(".elastos-artifact-sha256"),
            format!("{}\n", expected.sha256),
        )
        .unwrap();
        let digest = {
            use sha2::{Digest, Sha256};
            hex::encode(Sha256::digest(b"payload"))
        };
        std::fs::write(
            root.path().join(".elastos-executable-sha256"),
            format!("{digest}\n"),
        )
        .unwrap();
        let (files, _) = artifact_files(root.path(), BUNDLE_WALK_BUDGET, Some(&expected)).unwrap();
        assert!(files.contains_key("payload.bin"));
        assert!(!files.contains_key(".elastos-cid"));
        std::fs::write(
            root.path().join(".elastos-executable-sha256"),
            format!("{}\n", "cd".repeat(32)),
        )
        .unwrap();
        let error = artifact_files(root.path(), BUNDLE_WALK_BUDGET, Some(&expected)).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("does not name an installed file"),
            "{error}"
        );
    }
}
