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
        anyhow::ensure!(
            row.info()
                .size
                .is_some_and(|size| size <= budget.max_total_bytes),
            "dependency archive exceeds the closure budget"
        );
        let cache = archive_path(self.data, row)?;
        let bytes = match std::fs::File::open(cache).and_then(|file| {
            use std::io::Read;
            let mut bytes = Vec::new();
            file.take(budget.max_total_bytes.saturating_add(1))
                .read_to_end(&mut bytes)?;
            Ok(bytes)
        }) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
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
        let mut entries = 0;
        let mut size = 0u64;
        for entry in tar::Archive::new(flate2::read::GzDecoder::new(bytes.as_slice())).entries()? {
            entries += 1;
            size = size.saturating_add(entry?.size());
            anyhow::ensure!(
                entries <= budget.max_entries && size <= budget.max_total_bytes,
                "dependency archive exceeds the closure budget"
            );
        }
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

    pub(crate) fn publish(self) -> anyhow::Result<()> {
        #[cfg(unix)]
        for (row, bytes, _temp, folder) in self.pending.into_iter().rev() {
            let dest = self.data.join(row.info().install_path.as_ref().unwrap());
            crate::setup::atomic_copy_dir(&folder, &dest)?;
            crate::setup::write_platform_cache_metadata(row.info(), &dest)?;
            if crate::setup::installed_release_source(self.data)?.is_some() {
                crate::setup::record_installed_capsule_folder(self.data, &dest);
            }
            crate::setup::atomic_write_file(&archive_path(self.data, &row)?, &bytes)?;
        }
        #[cfg(not(unix))]
        anyhow::ensure!(
            self.pending.is_empty(),
            "release dependency publication requires Unix custody"
        );
        Ok(())
    }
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
    tar::Archive::new(flate2::read::GzDecoder::new(bytes)).unpack(temp.path())?;
    let folder = temp.path().join(relative);
    Ok((temp, folder))
}
