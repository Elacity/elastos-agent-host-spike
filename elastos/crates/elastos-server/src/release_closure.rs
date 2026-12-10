//! Archive custody for the shared release dependency traversal.
use crate::bundle_admission::{self, WalkedBundle};
use crate::capsule_record::AdmittedRow;
use elastos_bundle_identity::{
    Budget, RELEASE_CAPSULE_MAX_BYTES, RELEASE_CAPSULE_MAX_ENTRIES, RELEASE_CAPSULE_RECEIPT_BYTES,
    RELEASE_CAPSULE_RECEIPT_ENTRIES,
};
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
        walked_installed: Option<&WalkedBundle>,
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
        let (expected, entries) = artifact_files(&folder, budget, None)?;
        if self.fetch.is_none() {
            let receipts = marker_receipts(row);
            let actual = if let Some(walked) = walked_installed {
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
                .any(|(_, digest)| hex::encode(digest) == text),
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
    use sha2::{Digest, Sha256};
    use std::io::Read;
    type Files = std::collections::BTreeMap<String, (u64, [u8; 32])>;
    struct Usage {
        entries: usize,
        bytes: u64,
    }
    fn visit(
        root: &Path,
        path: &Path,
        budget: Budget,
        usage: &mut Usage,
        files: &mut Files,
        markers: &mut std::collections::BTreeMap<String, Vec<u8>>,
        buffer: &mut [u8; 65536],
    ) -> anyhow::Result<()> {
        let relative = path
            .strip_prefix(root)?
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("artifact path is not UTF-8"))?;
        let metadata = std::fs::symlink_metadata(path)?;
        if marker_name(relative) {
            markers.insert(
                relative.to_owned(),
                read_bounded_marker(path, &metadata, relative)?,
            );
            return Ok(());
        }
        usage.entries += 1;
        anyhow::ensure!(
            usage.entries <= budget.max_entries.min(RELEASE_CAPSULE_MAX_ENTRIES)
                && Path::new(relative).components().count() <= budget.max_depth
                && relative.len() <= budget.max_path_bytes,
            "bundle_walk_over_budget: {relative} passes the artifact metadata limits"
        );
        if metadata.is_dir() {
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
    let mut files = Files::new();
    let mut markers = std::collections::BTreeMap::new();
    // Reserve all receipt slots for both the archive and installed tree.
    let mut usage = Usage {
        entries: RELEASE_CAPSULE_RECEIPT_ENTRIES,
        bytes: RELEASE_CAPSULE_RECEIPT_BYTES,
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
    Ok((files, usage.entries))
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
