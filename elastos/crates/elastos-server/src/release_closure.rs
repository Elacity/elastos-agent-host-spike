//! Archive custody for the shared release dependency traversal.
use crate::bundle_admission::{self, WalkedBundle};
use crate::capsule_record::AdmittedRow;
use elastos_bundle_identity::Budget;
use std::path::{Path, PathBuf};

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
    ) -> anyhow::Result<(Vec<u8>, usize)> {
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
        let (expected, entries) = artifact_files(&folder, budget)?;
        if self.fetch.is_none() {
            let installed = self.data.join(row.info().install_path.as_ref().unwrap());
            anyhow::ensure!(
                expected == artifact_files(&installed, budget)?.0,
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

    pub(crate) fn publish(self) -> anyhow::Result<()> {
        #[cfg(unix)]
        for (row, bytes, _temp, folder) in self.pending.into_iter().rev() {
            let dest = self.data.join(row.info().install_path.as_ref().unwrap());
            crate::setup::atomic_write_file(&archive_path(self.data, &row)?, &bytes)?;
            crate::setup::atomic_copy_dir(&folder, &dest)?;
            crate::setup::write_platform_cache_metadata(row.info(), &dest)?;
            if crate::setup::installed_release_source(self.data)?.is_some() {
                crate::setup::record_installed_capsule_folder(self.data, &dest);
            }
        }
        #[cfg(not(unix))]
        anyhow::ensure!(
            self.pending.is_empty(),
            "release dependency publication requires Unix custody"
        );
        Ok(())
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

fn read_regular_archive(path: &Path, size: u64) -> std::io::Result<Vec<u8>> {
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

pub(crate) fn archive_path(data: &Path, row: &AdmittedRow) -> anyhow::Result<PathBuf> {
    let digest = row
        .info()
        .checksum
        .as_deref()
        .and_then(|value| value.strip_prefix("sha256:"))
        .ok_or_else(|| anyhow::anyhow!("release archive has no sha256 digest"))?;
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

/// Keep only paths, lengths and digests. Each file uses one fixed-size buffer;
/// entry, path and depth limits bound the retained metadata and recursion.
type ArtifactFiles = std::collections::BTreeMap<String, (u64, [u8; 32])>;

pub(crate) fn artifact_files(
    root: &Path,
    budget: Budget,
) -> anyhow::Result<(ArtifactFiles, usize)> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    type Files = std::collections::BTreeMap<String, (u64, [u8; 32])>;
    fn visit(
        root: &Path,
        path: &Path,
        budget: Budget,
        count: &mut usize,
        files: &mut Files,
        buffer: &mut [u8; 65536],
    ) -> anyhow::Result<()> {
        let relative = path
            .strip_prefix(root)?
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("artifact path is not UTF-8"))?;
        let metadata = std::fs::symlink_metadata(path)?;
        if matches!(
            relative,
            ".elastos-cid" | ".elastos-artifact-sha256" | ".elastos-executable-sha256"
        ) {
            anyhow::ensure!(
                metadata.is_file(),
                "artifact marker is not a regular file: {relative}"
            );
            return Ok(());
        }
        *count += 1;
        anyhow::ensure!(
            *count <= budget.max_entries
                && Path::new(relative).components().count() <= budget.max_depth
                && relative.len() <= budget.max_path_bytes,
            "bundle_walk_over_budget: {relative} passes the artifact metadata limits"
        );
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path)? {
                visit(root, &entry?.path(), budget, count, files, buffer)?;
            }
        } else {
            anyhow::ensure!(
                metadata.is_file(),
                "artifact entry is not a regular file: {relative}"
            );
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
    let mut files = Files::new();
    let mut count = 0;
    let mut buffer = [0u8; 65536];
    for entry in std::fs::read_dir(root)? {
        visit(
            root,
            &entry?.path(),
            budget,
            &mut count,
            &mut files,
            &mut buffer,
        )?;
    }
    Ok((files, count))
}
