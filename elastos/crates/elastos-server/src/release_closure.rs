//! The signed archive of one admitted release row.
use crate::bundle_admission::{self, WalkedBundle};
use crate::capsule_record::AdmittedRow;
use elastos_bundle_identity::Budget;
use std::path::{Path, PathBuf};

pub(crate) struct Session<'a> {
    data: &'a Path,
}

impl<'a> Session<'a> {
    pub(crate) fn new(data: &'a Path) -> Self {
        Self { data }
    }

    pub(crate) async fn open(
        &self,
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
        let bytes = std::fs::File::open(cache).and_then(|file| {
            use std::io::Read;
            let mut bytes = Vec::new();
            file.take(budget.max_total_bytes.saturating_add(1))
                .read_to_end(&mut bytes)?;
            Ok(bytes)
        })?;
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
        let (_temp, folder) = unpack(&bytes, row)?;
        let walked = bundle_admission::walk_folder(&folder, budget)
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        {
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
        }
        Ok(walked)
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
