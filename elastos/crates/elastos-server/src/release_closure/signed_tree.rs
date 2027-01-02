//! The files of a signed archive, told from the archive itself.
//!
//! To compare an installed folder with its signed archive, Home needs the
//! name, length and digest of every signed file. This reads them from the
//! archive in memory. Home used to write the archive out to a temporary folder
//! first and to read it back from there, for each app several times in one
//! start. An archive with anything but plain files and folders under its one
//! name is not known here and is still written out and read back, so which
//! archives are accepted, and what is said of the others, stays as it is.
//!
//! The same bytes always hold the same files. So the answer is kept under the
//! digest that the caller has just checked the bytes against, and is given
//! again for bytes that were checked against the same one.

use super::{scan_capsule_tar, ArtifactFiles, ARTIFACT_DIRECTORY};
use crate::capsule_record::AdmittedRow;
use elastos_bundle_identity::{
    Budget, RELEASE_CAPSULE_MAX_BYTES, RELEASE_CAPSULE_MAX_ENTRIES, RELEASE_CAPSULE_RECEIPT_BYTES,
    RELEASE_CAPSULE_RECEIPT_ENTRIES,
};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub(crate) struct SignedTree {
    pub(crate) manifest: Vec<u8>,
    pub(super) files: ArtifactFiles,
    folders: Vec<String>,
}

/// The most names kept for all archives together.
const MOST_NAMES: usize = 32 * 1024;
type Kept = BTreeMap<(String, String), Arc<SignedTree>>;
static KEPT: Mutex<Kept> = Mutex::new(Kept::new());

impl SignedTree {
    /// `bytes` have just been checked against the checksum of `row`.
    pub(crate) fn of(bytes: &[u8], row: &AdmittedRow) -> Option<Arc<Self>> {
        let checksum = row.info().checksum.as_deref()?;
        let prefix = row.info().extract_path.as_deref()?;
        if !checksum.starts_with("sha256:") || prefix.is_empty() {
            return None;
        }
        let key = (checksum.to_owned(), prefix.to_owned());
        if let Some(tree) = kept().get(&key) {
            return Some(tree.clone());
        }
        let tree = Arc::new(Self::read(bytes, prefix)?);
        let mut kept = kept();
        let names = kept.values().map(|tree| tree.names()).sum::<usize>() + tree.names();
        if names > MOST_NAMES {
            kept.clear();
        }
        kept.insert(key, tree.clone());
        Some(tree)
    }

    fn read(bytes: &[u8], prefix: &str) -> Option<Self> {
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
        let scanned = scan_capsule_tar(&mut archive, Path::new(prefix)).ok()?;
        let (folders, files): (ArtifactFiles, ArtifactFiles) = scanned
            .files
            .into_iter()
            .partition(|(_, file)| *file == ARTIFACT_DIRECTORY);
        Some(Self {
            manifest: scanned.manifest_bytes,
            files,
            folders: folders.into_keys().collect(),
        })
    }

    fn names(&self) -> usize {
        self.files.len() + self.folders.len()
    }

    /// The entries that this tree takes from a budget, with the same limits
    /// and words as a walk of the same tree on disk.
    pub(super) fn entries_within(&self, budget: Budget) -> anyhow::Result<usize> {
        let limit = budget.max_entries.min(RELEASE_CAPSULE_MAX_ENTRIES);
        let mut entries = RELEASE_CAPSULE_RECEIPT_ENTRIES;
        for name in self.files.keys().chain(&self.folders) {
            entries += 1;
            anyhow::ensure!(
                entries <= limit,
                "bundle_walk_over_budget: {name} exceeds the artifact metadata limits ({limit} entries)"
            );
            anyhow::ensure!(
                Path::new(name).components().count() <= budget.max_depth
                    && name.len() <= budget.max_path_bytes,
                "bundle_walk_over_budget: {name} passes the artifact metadata limits"
            );
        }
        anyhow::ensure!(
            entries <= limit,
            "bundle_walk_over_budget: artifact passes the entries limit"
        );
        let bytes = self
            .files
            .values()
            .fold(RELEASE_CAPSULE_RECEIPT_BYTES, |sum, (length, _)| {
                sum.saturating_add(*length)
            });
        anyhow::ensure!(
            bytes <= RELEASE_CAPSULE_MAX_BYTES,
            "bundle_walk_over_budget: artifact passes the total bytes limit"
        );
        Ok(entries)
    }
}

fn kept() -> std::sync::MutexGuard<'static, Kept> {
    KEPT.lock().unwrap_or_else(|err| err.into_inner())
}

#[cfg(test)]
mod tests {
    use super::super::artifact_files;
    use super::*;
    use crate::bundle_admission::BUNDLE_WALK_BUDGET;

    type Entry<'a> = (&'a str, tar::EntryType, &'a [u8]);
    const FILE: tar::EntryType = tar::EntryType::Regular;
    const FOLDER: tar::EntryType = tar::EntryType::Directory;

    fn archive(entries: &[Entry<'_>]) -> Vec<u8> {
        let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(gzip);
        for (name, kind, content) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(*kind);
            header.set_mode(0o755);
            header.set_size(content.len() as u64);
            if *kind == tar::EntryType::Symlink {
                header.set_link_name("capsule.json").unwrap();
            }
            header.set_path(name).unwrap();
            header.set_cksum();
            tar.append(&header, *content).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    /// What the same archive holds once it is written out.
    fn written_out(bytes: &[u8], budget: Budget) -> anyhow::Result<(ArtifactFiles, usize)> {
        let folder = tempfile::tempdir()?;
        tar::Archive::new(flate2::read::GzDecoder::new(bytes)).unpack(folder.path())?;
        artifact_files(&folder.path().join("app"), budget, None)
    }

    #[test]
    fn an_archive_tells_the_same_files_as_the_folder_it_makes() {
        let long = format!("app/{}/end.js", "n".repeat(80));
        let entries: [Entry<'_>; 7] = [
            ("app", FOLDER, b""),
            ("app/capsule.json", FILE, b"{}"),
            ("app/empty", FOLDER, b""),
            ("app/part/deep/one.wasm", FILE, &[7; 70_000]),
            ("app/part/two.js", FILE, b""),
            ("app/web/index.html", FILE, b"<html>"),
            (&long, FILE, b"long"),
        ];
        let bytes = archive(&entries);
        let tree = SignedTree::read(&bytes, "app").unwrap();
        assert_eq!(tree.manifest, b"{}");
        let (files, count) = written_out(&bytes, BUNDLE_WALK_BUDGET).unwrap();
        assert_eq!(tree.files, files);
        assert_eq!(tree.entries_within(BUNDLE_WALK_BUDGET).unwrap(), count);

        // Both stop at the same number of entries, depth and length of a name.
        let deepest = 3;
        for (entries, depth, name) in [
            (count, deepest, 90),
            (count - 1, deepest, 90),
            (count, deepest - 1, 90),
            (count, deepest, 80),
        ] {
            let budget = Budget {
                max_entries: entries,
                max_depth: depth,
                max_path_bytes: name,
                ..BUNDLE_WALK_BUDGET
            };
            assert_eq!(
                tree.entries_within(budget).is_ok(),
                written_out(&bytes, budget).is_ok(),
                "{entries} entries, depth {depth}, name {name}"
            );
        }
    }

    #[test]
    fn an_archive_with_anything_else_in_it_is_left_to_the_reader_on_disk() {
        let manifest: Entry<'_> = ("app/capsule.json", FILE, b"{}");
        let others: [Entry<'_>; 4] = [
            ("app/link", tar::EntryType::Symlink, b""),
            manifest,
            ("other/file", FILE, b"x"),
            ("app/.elastos-cid", FILE, b"x"),
        ];
        for other in others {
            let bytes = archive(&[manifest, other]);
            assert!(SignedTree::read(&bytes, "app").is_none(), "{}", other.0);
        }
        let bytes = archive(&[("app/other.json", FILE, b"{}")]);
        assert!(SignedTree::read(&bytes, "app").is_none());
        let bytes = archive(&[manifest]);
        assert!(SignedTree::read(&bytes[..bytes.len() / 2], "app").is_none());
        assert!(SignedTree::read(&bytes, "other").is_none());
    }
}
