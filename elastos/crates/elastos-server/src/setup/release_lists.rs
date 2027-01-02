//! The signed lists of a release that setup reads before anything else: its
//! components, and what they pin. A download that holds every part of a release
//! has them beside the archives, each under its digest. The release source is
//! asked only for what is not there.
use super::setup_transport::CarrierClient;
use crate::release_closure::{digest_path, read_regular_archive};
use std::path::Path;

pub(super) struct ReleaseLists<'a> {
    data_dir: &'a Path,
    source: &'a crate::sources::TrustedSource,
    client: Option<CarrierClient>,
}

impl<'a> ReleaseLists<'a> {
    pub(super) fn new(data_dir: &'a Path, source: &'a crate::sources::TrustedSource) -> Self {
        Self {
            data_dir,
            source,
            client: None,
        }
    }

    /// A list whose CID names its raw bytes.
    pub(super) async fn pinned(&mut self, cid: &str, limit: usize) -> anyhow::Result<Vec<u8>> {
        self.fetch(cid, None, limit).await
    }

    /// `sha256` is the signed digest of a list whose CID does not hold it.
    pub(super) async fn fetch(
        &mut self,
        cid: &str,
        sha256: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<u8>> {
        let digest = sha256.map(str::to_owned).or_else(|| raw_cid_sha256(cid));
        if let Some(bytes) = digest.and_then(|digest| read(self.data_dir, &digest, limit)) {
            return Ok(bytes);
        }
        let client = match self.client.take() {
            Some(client) => client,
            None => {
                tell!("cli.connecting_to_the_release_source");
                CarrierClient::connect_trusted_source(self.source, 15).await?
            }
        };
        self.client
            .insert(client)
            .fetch_content_bounded(cid, limit)
            .await
    }

    pub(super) async fn close(&self) {
        if let Some(client) = &self.client {
            client.close().await;
        }
    }
}

pub(super) fn admit(descriptor: &serde_json::Value, bytes: &[u8]) -> anyhow::Result<String> {
    use sha2::Digest as _;
    let hash = hex::encode(sha2::Sha256::digest(bytes));
    crate::installed_release::admit_descriptor(descriptor, &hash, bytes.len() as u64)?;
    Ok(hash)
}

/// Publish only a digest-addressed copy. Setup checks it again like any
/// other archive. Take the installation writer after the download.
pub(super) fn keep(
    data: &Path,
    source: &crate::sources::TrustedSource,
    descriptor: &serde_json::Value,
    bytes: &[u8],
) -> anyhow::Result<()> {
    use crate::install_transaction::InstallTransaction;
    use anyhow::Context as _;
    let hash = admit(descriptor, bytes)?;
    let writer = InstallTransaction::acquire(data, Path::new(&source.install_path))?;
    anyhow::ensure!(
        !InstallTransaction::has_pending_recovery(writer.binary_path()),
        say!("cli.a_home_update_is_still_in_progress_open_home")
    );
    let path = digest_path(writer.data_dir(), &hash)?;
    let folder = path
        .parent()
        .with_context(|| said!("cli.destination_has_no_parent_dest", dest = path.display()))?;
    writer.check_parent(folder, true)?;
    super::atomic_write_file(&path, bytes)
}

/// Whether the list that `descriptor` signs is in this folder.
pub(super) fn kept(folder: &Path, descriptor: &serde_json::Value, limit: usize) -> bool {
    let digest = descriptor["sha256"].as_str();
    digest.is_some_and(|digest| read(folder, digest, limit).is_some())
}

/// Other bytes under that name are no copy.
fn read(data_dir: &Path, sha256: &str, limit: usize) -> Option<Vec<u8>> {
    use sha2::Digest as _;
    let path = digest_path(data_dir, sha256).ok()?;
    let bytes = read_regular_archive(&path, limit as u64).ok()?;
    (bytes.len() <= limit && hex::encode(sha2::Sha256::digest(&bytes)) == sha256).then_some(bytes)
}

/// The digest inside a CID that names raw bytes.
fn raw_cid_sha256(cid: &str) -> Option<String> {
    let cid = cid::Cid::try_from(cid).ok()?;
    (cid.codec() == 0x55 && cid.hash().code() == 0x12).then(|| hex::encode(cid.hash().digest()))
}

/// The catalogue and the Community network are pinned by a CID that holds their digest.
#[cfg(test)]
#[test]
fn a_raw_cid_names_the_kept_list_and_another_cid_none() {
    use sha2::Digest as _;
    let list = include_bytes!("../../../../../model-catalog.json");
    let digest = hex::encode(sha2::Sha256::digest(list));
    let cid = super::catalog_head_cid(list).unwrap();
    assert_eq!(raw_cid_sha256(&cid), Some(digest));
    for other in ["QmXhSc6W64w6xHQUeRBM4EmBk28jBLPJJsqYyimnV7tCRU", "../x", ""] {
        assert_eq!(raw_cid_sha256(other), None, "{other}");
    }
}
