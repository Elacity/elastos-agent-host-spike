//! A publisher owns one signed sequence of app versions and withdrawals.
//! Consumers separately pin the expected publisher and enforce their cursor.
use crate::auth_state_files as custody;
use crate::bundle_admission::{admit_bundle_manifest, BundleKind, BUNDLE_WALK_BUDGET};
use crate::bundle_revocation::{sign_revocation, verify_revocation_envelope, RevocationPayload};
use crate::publisher_key::{open_publisher_key, sign_bundle, PublisherKey};
use crate::signature_envelope::{sign_envelope, verify_envelope, EnvelopeV1, SignaturePolicy};
use anyhow::{ensure, Context, Result};
use elastos_bundle_identity::{checked_bundle_within, CheckedBundle, LabCid};
use elastos_common::localhost::{publisher_artifacts_path, publisher_root_path};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, path::Path};

const SCHEMA: &str = "elastos.capsule.catalog/v1";
const DOMAIN: &str = "elastos.capsule.catalog.v1";
const FILE: &str = "app-catalog.json";
pub const MAX_CATALOG_ENTRIES: usize = 256;
pub const MAX_REVOCATIONS: usize = 1024;
pub const MAX_CATALOG_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppCatalogPayload {
    pub schema: String,
    pub publisher_did: String,
    pub sequence: u64,
    pub published_at: u64,
    pub entries: Vec<CatalogAppEntry>,
    pub revocations: Vec<EnvelopeV1>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogAppEntry {
    pub name: String,
    pub version: String,
    pub bundle_cid: String,
    pub bundle_signature_json: String,
    /// A single file name relative to the publisher's artifacts directory.
    pub archive_path: String,
    pub archive_sha256: String,
    pub archive_size: u64,
    pub requires_cids: Vec<String>,
}

pub fn verify_catalog_envelope(bytes: &[u8]) -> Result<AppCatalogPayload> {
    ensure!(bytes.len() <= MAX_CATALOG_BYTES, "Catalog is too large");
    let policy = SignaturePolicy {
        required: &["ed25519"],
        optional: &[],
    };
    let (payload, signer) = verify_envelope(bytes, DOMAIN, &policy)?;
    let catalog: AppCatalogPayload = serde_json::from_slice(&payload)?;
    ensure!(catalog.schema == SCHEMA, "Unknown catalog schema");
    ensure!(
        catalog.publisher_did == signer,
        "Catalog signer differs from publisher"
    );
    ensure!(catalog.sequence > 0, "Invalid catalog sequence");
    ensure!(
        catalog.entries.len() <= MAX_CATALOG_ENTRIES,
        "Too many apps"
    );
    ensure!(
        catalog.revocations.len() <= MAX_REVOCATIONS,
        "Too many withdrawals"
    );
    let mut revoked = HashSet::new();
    for envelope in &catalog.revocations {
        let notice = verify_revocation_envelope(envelope)?;
        ensure!(
            notice.publisher_did == catalog.publisher_did,
            "Another publisher signed a withdrawal"
        );
        revoked.insert(notice.revoked_cid);
    }
    let mut names = HashSet::new();
    for entry in &catalog.entries {
        ensure!(
            !entry.name.is_empty() && names.insert(&entry.name),
            "Missing or duplicate app name"
        );
        semver::Version::parse(&entry.version)?;
        entry.bundle_cid.parse::<LabCid>()?;
        for cid in &entry.requires_cids {
            cid.parse::<LabCid>()?;
        }
        ensure!(
            !revoked.contains(&entry.bundle_cid),
            "This app version was revoked"
        );
        ensure!(
            entry.archive_size > 0
                && entry.archive_sha256.len() == 64
                && entry.archive_sha256.bytes().all(|b| b.is_ascii_hexdigit())
                && !entry.archive_path.is_empty()
                && !entry.archive_path.starts_with('.')
                && entry
                    .archive_path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "Invalid catalog archive"
        );
    }
    Ok(catalog)
}

// Open each component relative to the previous directory. Only a missing
// file can denote a new catalog. Never follow a link or block on a FIFO.
#[cfg(unix)]
fn read_file(data: &Path, path: &Path) -> Result<Option<Vec<u8>>> {
    use nix::{
        fcntl::{openat, OFlag},
        sys::stat::Mode,
    };
    use std::{io::Read, os::unix::fs::MetadataExt};
    let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let mut parent = fs::File::open(data)?;
    for dir in path.strip_prefix(data)?.parent().unwrap().iter() {
        parent = openat(&parent, dir, flags | OFlag::O_DIRECTORY, Mode::empty())?.into();
    }
    let file = match openat(parent, path.file_name().unwrap(), flags, Mode::empty()) {
        Ok(fd) => fs::File::from(fd),
        Err(nix::errno::Errno::ENOENT) => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1,
        "Expected a regular catalog file"
    );
    let mut bytes = Vec::new();
    file.take(MAX_CATALOG_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_CATALOG_BYTES, "Catalog is too large");
    Ok(Some(bytes))
}

#[cfg(not(unix))]
fn read_file(_: &Path, _: &Path) -> Result<Option<Vec<u8>>> {
    anyhow::bail!("Catalog files are unsupported on this platform")
}

pub(crate) fn catalog_bytes(data: &Path) -> Result<Option<Vec<u8>>> {
    read_file(data, &publisher_root_path(data).join(FILE))
}

// Keep the signed bytes with the private sequence. If publication stops
// between renames, the next edit retains every committed withdrawal.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogState {
    sequence: u64,
    envelope: EnvelopeV1,
}

fn publish(
    data: &Path,
    edit: impl FnOnce(&PublisherKey, &mut AppCatalogPayload) -> Result<()>,
) -> Result<AppCatalogPayload> {
    static LOCKS: custody::HomeMutexes = std::sync::OnceLock::new();
    let _guard = custody::home_mutex(&LOCKS, data)
        .lock()
        .map_err(|_| anyhow::anyhow!("Catalog lock failed"))?;
    let key = open_publisher_key(data)?;
    let state = data.join("publisher/catalog-state.json");
    let lock = custody::open_regular_lock_file(&state.with_extension("lock"), "catalog")?;
    let _lock = crate::host_lock::FileLock::exclusive(lock)?;
    let root = publisher_root_path(data);
    custody::ensure_regular_auth_parent(data, &root)?;
    let public = catalog_bytes(data)?;
    let mut catalog = match read_file(data, &state)? {
        Some(bytes) => {
            let saved: CatalogState = serde_json::from_slice(&bytes)?;
            let signed = serde_json::to_vec(&saved.envelope)?;
            let catalog = verify_catalog_envelope(&signed)?;
            ensure!(
                catalog.sequence == saved.sequence && catalog.publisher_did == key.did(),
                "Catalog state differs from publisher"
            );
            if let Some(old) = public.filter(|old| old != &signed) {
                let previous = verify_catalog_envelope(&old)?;
                ensure!(
                    previous.publisher_did == key.did() && previous.sequence < saved.sequence,
                    "Published catalog conflicts with state"
                );
            }
            catalog
        }
        None => {
            ensure!(public.is_none(), "Publisher catalog state is missing");
            AppCatalogPayload {
                schema: SCHEMA.into(),
                publisher_did: key.did().into(),
                sequence: 0,
                published_at: 0,
                entries: vec![],
                revocations: vec![],
            }
        }
    };
    catalog.sequence = catalog
        .sequence
        .checked_add(1)
        .context("Catalog sequence exhausted")?;
    catalog.published_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    edit(&key, &mut catalog)?;
    let bytes = sign_envelope(key.signing_key(), &serde_json::to_vec(&catalog)?, DOMAIN)?;
    verify_catalog_envelope(&bytes)?;
    let saved = CatalogState {
        sequence: catalog.sequence,
        envelope: serde_json::from_slice(&bytes)?,
    };
    custody::write_secret_json_atomic(&state, &saved)?;
    custody::write_secret_bytes_atomic(&root.join(FILE), &bytes)?;
    Ok(catalog)
}

fn archive(bundle: &CheckedBundle) -> Result<Vec<u8>> {
    let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gzip);
    let mut files: Vec<_> = bundle.entries().iter().collect();
    files.sort_unstable_by_key(|file| &file.path);
    for file in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(file.content.len() as u64);
        header.set_mode(0o644);
        tar.append_data(&mut header, &file.path, file.content.as_slice())?;
    }
    Ok(tar.into_inner()?.finish()?)
}

pub fn publish_catalog_app(data: &Path, folder: &Path) -> Result<AppCatalogPayload> {
    publish(data, |key, catalog| {
        let scratch = tempfile::tempdir_in(data.join("publisher"))?;
        let signed = sign_bundle(data, folder, Some(&scratch.path().join("signature.json")))?;
        let bundle = checked_bundle_within(folder, BUNDLE_WALK_BUDGET)?;
        let named: LabCid = signed
            .cid
            .parse()
            .context("Catalog entry is not a lab CID")?;
        ensure!(bundle.cid() == named, "Catalog entry names another bundle");
        ensure!(signed.signer_did == key.did(), "Publisher key changed");
        let app = admit_bundle_manifest(&bundle)?;
        ensure!(app.kind == BundleKind::Program, "Expected an app component");
        let manifest = app.manifest;
        if let Some(old) = catalog.entries.iter().find(|e| e.name == manifest.name) {
            ensure!(
                old.bundle_cid == signed.cid
                    || crate::update::compare_release_versions(&old.version, &manifest.version)?
                        .is_gt(),
                "Publish a newer app version"
            );
        }
        let bytes = archive(&bundle)?;
        let archive_sha256 = hex::encode(Sha256::digest(&bytes));
        let archive_path = format!("app-{archive_sha256}.tar.gz");
        let artifacts = publisher_artifacts_path(data);
        custody::ensure_regular_auth_parent(data, &artifacts)?;
        custody::write_secret_bytes_atomic(&artifacts.join(&archive_path), &bytes)?;
        catalog.entries.retain(|e| e.name != manifest.name);
        catalog.entries.push(CatalogAppEntry {
            name: manifest.name,
            version: manifest.version,
            bundle_cid: signed.cid,
            bundle_signature_json: fs::read_to_string(signed.signature_file)?,
            archive_path,
            archive_sha256,
            archive_size: bytes.len() as u64,
            requires_cids: app.pins.into_iter().map(|(_, cid)| cid).collect(),
        });
        Ok(())
    })
}

pub fn publish_catalog_revocation(
    data: &Path,
    cid: &str,
    reason: &str,
) -> Result<AppCatalogPayload> {
    publish(data, |key, catalog| {
        let payload = RevocationPayload {
            schema: "elastos.capsule.revocation/v1".into(),
            publisher_did: key.did().into(),
            revoked_cid: cid.into(),
            sequence: catalog.sequence,
            revoked_at: catalog.published_at,
            reason: reason.into(),
        };
        catalog
            .revocations
            .push(sign_revocation(key.signing_key(), &payload)?);
        catalog.entries.retain(|e| e.bundle_cid != cid);
        Ok(())
    })
}
