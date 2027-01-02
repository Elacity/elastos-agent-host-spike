//! A publisher owns one signed sequence of app versions and withdrawals.
//! Consumers separately pin the expected publisher and enforce their cursor.
//! The signed catalog allows 48 apps, 64 withdrawals and 64 KiB in total.
//! All three limits rise when CC-4 unit 1 raises the envelope cap.
use crate::auth_state_files as custody;
use crate::built_webspaces::offer;
use crate::bundle_admission::{admit_bundle_manifest, BundleKind};
use crate::bundle_revocation::{sign_revocation, verify_revocation_envelope, RevocationPayload};
use crate::marketplace_capsule_discovery::CapsuleAnnouncementV1;
use crate::outside_services::Service;
use crate::publisher_key::{open_publisher_key, sign_bundle, PublisherKey};
use crate::signature_envelope::{sign_envelope, verify_envelope, EnvelopeV1, SignaturePolicy};
use anyhow::{ensure, Context, Result};
use elastos_bundle_identity::{CheckedBundle, LabCid};
use elastos_common::localhost::{publisher_artifacts_path, publisher_root_path};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::Path,
};

const SCHEMA: &str = "elastos.capsule.catalog/v1";
const DOMAIN: &str = "elastos.capsule.catalog.v1";
const FILE: &str = "app-catalog.json";
// The signed byte limit also applies to mixed catalogs and variable-length fields.
pub const MAX_CATALOG_ENTRIES: usize = 48;
pub const MAX_REVOCATIONS: usize = 64;
pub const MAX_CATALOG_BYTES: usize = crate::signature_envelope::MAX_ENVELOPE_BYTES;
// The private file adds a sequence and pretty-printed JSON around the envelope.
const MAX_STATE_BYTES: usize = MAX_CATALOG_BYTES + 512;

#[derive(Debug)]
pub(crate) enum CatalogLimit {
    Apps,
    Withdrawals,
    Bytes,
}

impl std::fmt::Display for CatalogLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Apps => write!(
                f,
                say!("server.catalog_exceeds_max_catalog_entries_apps"),
                MAX_CATALOG_ENTRIES = MAX_CATALOG_ENTRIES
            ),
            Self::Withdrawals => write!(
                f,
                say!("server.catalog_exceeds_max_revocations_withdrawals"),
                MAX_REVOCATIONS = MAX_REVOCATIONS
            ),
            Self::Bytes => write!(
                f,
                say!("server.signed_catalog_exceeds_max_catalog_bytes"),
                MAX_CATALOG_BYTES = MAX_CATALOG_BYTES
            ),
        }
    }
}

impl std::error::Error for CatalogLimit {}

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

/// How the archive of a service is called. A Home that knows only apps reads the
/// same list and leaves such an entry alone.
pub(crate) const SERVICE_ARCHIVE: &str = "service-";

/// The same for the archive of a WebSpace.
pub(crate) const WEBSPACE_ARCHIVE: &str = "webspace-";
pub(crate) const APP_ARCHIVE: &str = "app-";

/// What an entry offers. One name of a publisher stands for one of the three.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Offered {
    App,
    Service,
    WebSpace,
}

impl Offered {
    fn archive(self) -> &'static str {
        match self {
            Self::App => APP_ARCHIVE,
            Self::Service => SERVICE_ARCHIVE,
            Self::WebSpace => WEBSPACE_ARCHIVE,
        }
    }

    pub(crate) fn bundle_kind(self) -> BundleKind {
        match self {
            Self::App => BundleKind::Program,
            Self::Service => BundleKind::Provider,
            Self::WebSpace => BundleKind::Content,
        }
    }
}

impl CatalogAppEntry {
    pub(crate) fn offers(&self) -> Offered {
        let other = [Offered::Service, Offered::WebSpace].into_iter();
        let mut other = other.filter(|kind| self.archive_path.starts_with(kind.archive()));
        other.next().unwrap_or(Offered::App)
    }

    /// Whether it is a service for apps and not an app.
    pub(crate) fn is_service(&self) -> bool {
        self.offers() == Offered::Service
    }

    pub(crate) fn is_app(&self) -> bool {
        self.offers() == Offered::App
    }
}

pub fn verify_catalog_envelope(bytes: &[u8]) -> Result<AppCatalogPayload> {
    Ok(verify_catalog(bytes)?.payload)
}

struct VerifiedCatalog {
    payload: AppCatalogPayload,
    // CID to the signed notice's position and reason.
    withdrawals: HashMap<String, (usize, String)>,
}

fn check_counts(catalog: &AppCatalogPayload) -> Result<()> {
    ensure!(
        catalog.entries.len() <= MAX_CATALOG_ENTRIES,
        CatalogLimit::Apps
    );
    ensure!(
        catalog.revocations.len() <= MAX_REVOCATIONS,
        CatalogLimit::Withdrawals
    );
    Ok(())
}

fn verify_catalog(bytes: &[u8]) -> Result<VerifiedCatalog> {
    ensure!(bytes.len() <= MAX_CATALOG_BYTES, CatalogLimit::Bytes);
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
    check_counts(&catalog)?;
    let mut withdrawals = HashMap::new();
    for (index, envelope) in catalog.revocations.iter().enumerate() {
        let notice = verify_revocation_envelope(envelope)?;
        ensure!(
            notice.publisher_did == catalog.publisher_did,
            "Another publisher signed a withdrawal"
        );
        ensure!(
            withdrawals
                .insert(notice.revoked_cid, (index, notice.reason))
                .is_none(),
            "Duplicate withdrawal"
        );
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
            !withdrawals.contains_key(&entry.bundle_cid),
            "This app version was revoked"
        );
        ensure!(
            entry.archive_size > 0
                && entry.archive_sha256.len() == 64
                && entry
                    .archive_sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                && !entry.archive_path.is_empty()
                && !entry.archive_path.starts_with('.')
                && entry
                    .archive_path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
            "Invalid catalog archive"
        );
    }
    Ok(VerifiedCatalog {
        payload: catalog,
        withdrawals,
    })
}

// Open each component relative to the previous directory. Only a missing
// file can denote a new catalog. Never follow a link or block on a FIFO.
#[cfg(unix)]
fn read_file(data: &Path, path: &Path, limit: usize) -> Result<Option<Vec<u8>>> {
    use nix::{
        fcntl::{openat, OFlag},
        sys::stat::Mode,
    };
    use std::{io::Read, os::unix::fs::MetadataExt};
    let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let mut parent = fs::File::open(data)?;
    for dir in path.strip_prefix(data)?.parent().unwrap().iter() {
        parent = match openat(&parent, dir, flags | OFlag::O_DIRECTORY, Mode::empty()) {
            Ok(fd) => fd.into(),
            Err(nix::errno::Errno::ENOENT) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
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
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, CatalogLimit::Bytes);
    Ok(Some(bytes))
}

#[cfg(not(unix))]
fn read_file(_: &Path, _: &Path, _: usize) -> Result<Option<Vec<u8>>> {
    anyhow::bail!("Catalog files are unsupported on this platform")
}

pub(crate) fn catalog_bytes(data: &Path) -> Result<Option<Vec<u8>>> {
    read_file(
        data,
        &publisher_root_path(data).join(FILE),
        MAX_CATALOG_BYTES,
    )
}

// Keep the signed bytes with the private sequence. If publication stops
// between renames, the next edit retains every committed withdrawal.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogState {
    sequence: u64,
    envelope: EnvelopeV1,
}

struct PendingArchive {
    name: String,
    bytes: Vec<u8>,
}

fn publish(
    data: &Path,
    withdrawal: Option<(&str, &str)>,
    edit: impl FnOnce(&PublisherKey, &mut AppCatalogPayload) -> Result<Option<PendingArchive>>,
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
    let mut catalog = match read_file(data, &state, MAX_STATE_BYTES)? {
        Some(bytes) => {
            let saved: CatalogState = serde_json::from_slice(&bytes)?;
            let signed = serde_json::to_vec(&saved.envelope)?;
            let VerifiedCatalog {
                payload: mut catalog,
                withdrawals,
            } = verify_catalog(&signed)?;
            ensure!(
                catalog.sequence == saved.sequence && catalog.publisher_did == key.did(),
                "Catalog state differs from publisher"
            );
            if let Some(old) = public.as_ref().filter(|old| *old != &signed) {
                let previous = verify_catalog_envelope(old)?;
                ensure!(
                    previous.publisher_did == key.did() && previous.sequence < saved.sequence,
                    "Published catalog conflicts with state"
                );
            }
            if let Some((cid, reason)) = withdrawal {
                if let Some((index, previous)) = withdrawals.get(cid) {
                    if previous == reason {
                        // The private rename committed this withdrawal. Finish only
                        // the public rename, even if the sequence is exhausted.
                        if public.as_ref() != Some(&signed) {
                            custody::write_secret_bytes_atomic(&root.join(FILE), &signed)?;
                        }
                        return Ok(catalog);
                    }
                    catalog.revocations.remove(*index);
                }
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
    let archive = edit(&key, &mut catalog)?;
    check_counts(&catalog)?;
    let bytes = sign_envelope(key.signing_key(), &serde_json::to_vec(&catalog)?, DOMAIN)
        .context(CatalogLimit::Bytes)?;
    verify_catalog_envelope(&bytes)?;
    let saved = CatalogState {
        sequence: catalog.sequence,
        envelope: serde_json::from_slice(&bytes)?,
    };
    // Only a validated catalog can stage an archive. Both state files can
    // refer to it as soon as their respective renames succeed.
    if let Some(archive) = archive {
        let artifacts = publisher_artifacts_path(data);
        custody::ensure_regular_auth_parent(data, &artifacts)?;
        custody::write_secret_bytes_atomic(&artifacts.join(archive.name), &archive.bytes)?;
    }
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
    publish(data, None, |key, catalog| {
        let scratch = tempfile::tempdir_in(data.join("publisher"))?;
        let signed = sign_bundle(data, folder, Some(&scratch.path().join("signature.json")))?;
        let bundle = crate::stage_cmd::staged_bundle(folder)?;
        ensure!(
            bundle.cid().to_string() == signed.cid,
            "Bundle changed after signing"
        );
        ensure!(signed.signer_did == key.did(), "Publisher key changed");
        let app = admit_bundle_manifest(&bundle)?;
        let offered = match Service::of(&bundle, &app, key.did())? {
            Some(_) => Offered::Service,
            None if offer::sealed_in(&bundle, &app, key.did())?.is_some() => Offered::WebSpace,
            None => Offered::App,
        };
        ensure!(
            app.kind == offered.bundle_kind(),
            "Expected an app component"
        );
        let manifest = app.manifest;
        ensure!(
            semver::Version::parse(&manifest.version).is_ok(),
            say!("cli.publish_version_format")
        );
        if let Some(old) = catalog.entries.iter().find(|e| e.name == manifest.name) {
            // The one would take the place of the other for everybody.
            ensure!(
                old.offers() == offered,
                say!("server.you_offer_an_app_and_a_service_under_one_name")
            );
            ensure!(
                old.bundle_cid == signed.cid
                    || crate::update::compare_release_versions(&old.version, &manifest.version)?
                        .is_gt(),
                "Publish a newer app version: raise `version` in capsule.json and build again"
            );
        }
        let bytes = archive(&bundle)?;
        let archive_sha256 = hex::encode(Sha256::digest(&bytes));
        let archive_path = format!("{}{archive_sha256}.tar.gz", offered.archive());
        catalog.entries.retain(|e| e.name != manifest.name);
        catalog.entries.push(CatalogAppEntry {
            name: manifest.name,
            version: manifest.version,
            bundle_cid: signed.cid,
            bundle_signature_json: fs::read_to_string(signed.signature_file)?,
            archive_path: archive_path.clone(),
            archive_sha256,
            archive_size: bytes.len() as u64,
            requires_cids: app.pins.into_iter().map(|(_, cid)| cid).collect(),
        });
        Ok(Some(PendingArchive {
            name: archive_path,
            bytes,
        }))
    })
}

pub fn publish_catalog_revocation(
    data: &Path,
    cid: &str,
    reason: &str,
) -> Result<AppCatalogPayload> {
    let withdrawn = publish(data, Some((cid, reason)), |key, catalog| {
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
        Ok(None)
    })?;
    // This Home no longer offers it to others either.
    if let Ok(offer) = cid.parse::<elastos_bundle_identity::LabCid>() {
        let notice = data.join(format!("marketplace-published/{offer}.notice"));
        // An older Home, or an interrupted publish, may still hold the reservation.
        let paid = read_file(data, &notice, 65536)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice::<CapsuleAnnouncementV1>(&bytes).ok())
            .filter(|listing| {
                listing.bundle_cid() == cid
                    && listing.publisher_did() == withdrawn.publisher_did
                    && crate::marketplace_capsule_discovery::verify_notice(listing).is_ok()
            })
            .and_then(|listing| Some((listing.payload.name, listing.payload.access?)));
        if let Some((name, access)) = paid {
            if let Err(error) = crate::app_pass_sale::mark_published(data, &name, &access) {
                tracing::warn!(%error, "could not release the withdrawn app's reservation");
            }
        }
        match std::fs::remove_file(notice) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        crate::carrier::remove_published_bundle(data, &offer)?;
    }
    // A service of this publisher can be here too, and no other Home tells of it.
    let here = crate::outside_services::kept::here(data)?;
    if here.values().any(|service| service.all.contains(cid)) {
        let mut notices = withdrawn.revocations.clone();
        notices.retain(|it| verify_revocation_envelope(it).is_ok_and(|it| it.revoked_cid == cid));
        crate::bundle_revocation::record_revocations(data, &notices)?;
    }
    Ok(withdrawn)
}

/// The apps this Home offers now, in its catalog and in Marketplace: the ID
/// that publishing gave each of them, with its name and version.
fn offered_apps(data: &Path) -> Result<BTreeMap<String, String>> {
    let mut apps = BTreeMap::new();
    if let Some(catalog) = catalog_bytes(data)? {
        for app in verify_catalog_envelope(&catalog)?.entries {
            apps.insert(app.bundle_cid, format!("{} {}", app.name, app.version));
        }
    }
    for cid in crate::carrier::offered(data) {
        // Home announces no notice that it cannot read, and it stops no withdrawal.
        let notice = fs::read(data.join(format!("marketplace-published/{cid}.notice")));
        let notice = notice.map(|bytes| serde_json::from_slice::<CapsuleAnnouncementV1>(&bytes));
        if let Ok(Ok(CapsuleAnnouncementV1 { payload: app, .. })) = notice {
            apps.insert(cid, format!("{} {}", app.name, app.version));
        }
    }
    Ok(apps)
}

/// Older withdrawals kept only the signed CID and the bundle, without a notice.
pub(crate) fn published_pass(data: &Path, sale: &crate::app_pass_sale::PassSale) -> bool {
    let crate::app_pass_sale::Progress::OnSale { item, .. } = &sale.progress else {
        return false;
    };
    let Ok(Some(bytes)) = catalog_bytes(data) else {
        return false;
    };
    let Ok(catalog) = verify_catalog(&bytes) else {
        return false;
    };
    if catalog.payload.publisher_did != sale.publisher_did {
        return false;
    }
    // The catalog can list a bundle before Home starts offering it.
    catalog.withdrawals.keys().any(|cid| {
        let slot = data.join("marketplace-published").join(cid);
        // Walk the whole bundle only for a matching manifest.
        let limit = elastos_common::capsule_manifest_file::MAX_CAPSULE_MANIFEST_BYTES as usize;
        let Ok(Some(bytes)) = read_file(data, &slot.join("capsule.json"), limit) else {
            return false;
        };
        crate::bundle_admission::ordinary_manifest(&bytes).is_ok_and(|app| {
            app.name == sale.app_name
                && app
                    .access
                    .as_ref()
                    .is_some_and(|access| crate::app_pass_sale::same_item(item, access))
        }) && crate::stage_cmd::staged_bundle(&slot).is_ok_and(|bundle| {
            bundle.cid().to_string() == *cid
                && bundle.entry("capsule.json") == Some(bytes.as_slice())
        })
    })
}

/// The IDs that this publisher has withdrawn.
pub(crate) fn withdrawn_ids(data: &Path) -> Result<HashSet<String>> {
    let Some(catalog) = catalog_bytes(data)? else {
        return Ok(HashSet::new());
    };
    Ok(verify_catalog(&catalog)?.withdrawals.into_keys().collect())
}

fn offer_list(apps: &BTreeMap<String, String>) -> String {
    if apps.is_empty() {
        return say!("server.you_offer_no_app_now").into();
    }
    let lines = apps.iter().map(|(cid, app)| format!("\n  {app}  {cid}"));
    format!(
        say!("server.you_offer_now_lines"),
        lines = lines.collect::<String>()
    )
}

const NEXT_VERSION: &str = say!("server.give_a_repaired_version_a_higher_number_than");

/// Withdraw an app for the person who published it, and tell them what they
/// still offer. Home refuses an ID that it does not offer, unless the person
/// says that the app is `unlisted`: most often it is the one that the build
/// printed, and then the published app would stay offered.
pub fn withdraw_app(
    data: &Path,
    cid: &str,
    reason: &str,
    unlisted: bool,
) -> Result<(AppCatalogPayload, String)> {
    let offered = offered_apps(data)?;
    let withdrawn = withdrawn_ids(data)?.contains(cid);
    ensure!(
        unlisted || withdrawn || offered.contains_key(cid),
        say!("server.nothing_was_withdrawn_you_offer_no_app_with"),
        offered = offer_list(&offered)
    );
    let catalog = publish_catalog_revocation(data, cid, reason)?;
    let app = offered.get(cid).map_or(cid, String::as_str);
    let told = format!(
        "Withdrawn: {app}\n{}\n{NEXT_VERSION}",
        offer_list(&offered_apps(data)?)
    );
    Ok((catalog, told))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::bundle_admission::tests::{signed, CID_A, CID_B};
    use crate::signature_envelope::MAX_ENVELOPE_BYTES;

    fn interrupt_after_private_write(data: &Path) {
        // Stop immediately after the private rename and directory sync.
        custody::AUTH_STATE_WRITE_HOOKS
            .get_or_init(Default::default)
            .lock()
            .unwrap()
            .insert(
                data.join("publisher/catalog-state.json"),
                Box::new(|_| anyhow::bail!("interrupted after private write")),
            );
    }

    #[test]
    fn recovers_withdrawal_between_catalog_writes() -> Result<()> {
        let home = tempfile::tempdir()?;
        let data = home.path();
        publish(data, None, |_, _| Ok(None))?;
        let public = publisher_root_path(data).join(FILE);
        let before = fs::read(&public)?;
        interrupt_after_private_write(data);
        let err = publish_catalog_revocation(data, CID_A, "Withdrawn").unwrap_err();
        assert_eq!(err.to_string(), "interrupted after private write");
        assert_eq!(fs::read(&public)?, before);
        publish_catalog_revocation(data, CID_B, "Another withdrawal")?;
        let recovered = verify_catalog_envelope(&fs::read(public)?)?;
        assert_eq!(recovered.sequence, 3);
        assert_eq!(recovered.revocations.len(), 2);
        let retained = verify_revocation_envelope(&recovered.revocations[0])?;
        assert_eq!(retained.revoked_cid, CID_A);
        assert_eq!(retained.sequence, 2);
        Ok(())
    }

    #[test]
    fn refuses_conflicting_public_sequence() -> Result<()> {
        let home = tempfile::tempdir()?;
        let data = home.path();
        let mut other = publish_catalog_revocation(data, CID_A, "Withdrawn")?;
        let key = open_publisher_key(data)?;
        let public = publisher_root_path(data).join(FILE);
        let state = data.join("publisher/catalog-state.json");
        let saved = fs::read(&state)?;
        other.revocations.clear();
        for sequence in [2, 1] {
            other.sequence = sequence;
            let bytes = sign_envelope(key.signing_key(), &serde_json::to_vec(&other)?, DOMAIN)?;
            fs::write(&public, &bytes)?;
            let err = publish_catalog_revocation(data, CID_B, "Retry").unwrap_err();
            assert_eq!(err.to_string(), "Published catalog conflicts with state");
            assert_eq!(fs::read(&public)?, bytes);
            assert_eq!(fs::read(&state)?, saved);
        }
        Ok(())
    }

    #[test]
    fn refuses_missing_private_state() -> Result<()> {
        let home = tempfile::tempdir()?;
        let data = home.path();
        publish_catalog_revocation(data, CID_A, "Withdrawn")?;
        let before = catalog_bytes(data)?.unwrap();
        let state = data.join("publisher/catalog-state.json");
        fs::remove_file(&state)?;
        let err = publish_catalog_revocation(data, CID_B, "Retry").unwrap_err();
        assert_eq!(err.to_string(), "Publisher catalog state is missing");
        assert!(!state.try_exists()?);
        assert_eq!(catalog_bytes(data)?.unwrap(), before);
        Ok(())
    }

    fn publish_apps(data: &Path, count: usize, fill: bool) -> Result<AppCatalogPayload> {
        publish(data, None, |key, catalog| {
            for i in 0..count {
                catalog.entries.push(CatalogAppEntry {
                    name: format!("app-{i}"),
                    version: "1.0.0".into(),
                    bundle_cid: CID_A.into(),
                    bundle_signature_json: String::from_utf8(signed(CID_A, key.signing_key()))?,
                    archive_path: "app.tar.gz".into(),
                    archive_sha256: "a".repeat(64),
                    archive_size: 1,
                    requires_cids: vec![],
                });
            }
            if fill {
                // Fill the remaining base64url payload space with valid JSON whitespace.
                let overhead = sign_envelope(key.signing_key(), b"", DOMAIN)?.len();
                let remaining =
                    (MAX_ENVELOPE_BYTES - overhead) * 3 / 4 - serde_json::to_vec(catalog)?.len();
                catalog.entries[0]
                    .bundle_signature_json
                    .push_str(&" ".repeat(remaining));
            }
            Ok(None)
        })
    }

    #[test]
    fn full_catalog_round_trips_through_private_state() -> Result<()> {
        let home = tempfile::tempdir()?;
        let data = home.path();
        publish_apps(data, 48, true)?;
        let mut bytes = catalog_bytes(data)?.unwrap();
        assert_eq!(bytes.len(), MAX_ENVELOPE_BYTES);
        assert_eq!(verify_catalog_envelope(&bytes)?.entries.len(), 48);
        bytes.push(b' ');
        assert!(verify_catalog_envelope(&bytes).is_err());
        let file = publisher_root_path(data).join(FILE);
        fs::write(&file, &bytes)?;
        assert!(catalog_bytes(data).is_err());
        fs::write(file, &bytes[..MAX_ENVELOPE_BYTES])?;
        let err = publish(data, None, |_, catalog| {
            let mut extra = catalog.entries[1].clone();
            extra.name = "extra".into();
            catalog.entries[0].bundle_signature_json = extra.bundle_signature_json.clone();
            catalog.entries.push(extra);
            Ok(None)
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "Catalog exceeds 48 apps");
        assert_eq!(
            publish_catalog_revocation(data, CID_A, "Withdrawn")?.sequence,
            2
        );
        Ok(())
    }

    fn cid(i: u8) -> String {
        cid::Cid::new_v1(
            0x55,
            cid::multihash::Multihash::wrap(0x12, &[i; 32]).unwrap(),
        )
        .to_string()
    }

    fn publish_withdrawals(data: &Path, count: u8) -> Result<AppCatalogPayload> {
        publish(data, None, |key, catalog| {
            for i in 0..count {
                catalog
                    .revocations
                    .push(crate::bundle_start_tests::withdrawal(
                        key.signing_key(),
                        &cid(i),
                    ));
            }
            Ok(None)
        })
    }

    #[test]
    fn retry_interrupted_64th_revocation_preserves_signed_catalog() -> Result<()> {
        let home = tempfile::tempdir()?;
        let data = home.path();
        publish_withdrawals(data, 63)?;
        let before = catalog_bytes(data)?.unwrap();
        let state = data.join("publisher/catalog-state.json");
        let withdraw = || publish_catalog_revocation(data, &cid(63), "Withdrawn");
        interrupt_after_private_write(data);
        assert_eq!(
            withdraw().unwrap_err().to_string(),
            "interrupted after private write"
        );
        assert_eq!(catalog_bytes(data)?.unwrap(), before);
        let saved = fs::read(&state)?;
        let committed: CatalogState = serde_json::from_slice(&saved)?;
        let signed = serde_json::to_vec(&committed.envelope)?;

        // Recover the missing public write, then repeat with both files current.
        for _ in 0..2 {
            let catalog = withdraw()?;
            assert_eq!(catalog.sequence, committed.sequence);
            assert_eq!(catalog.revocations.len(), 64);
            assert_eq!(
                verify_revocation_envelope(&catalog.revocations[63])?.revoked_cid,
                cid(63)
            );
            assert_eq!(catalog_bytes(data)?.unwrap(), signed);
            assert_eq!(fs::read(&state)?, saved);
        }
        Ok(())
    }

    #[test]
    fn changed_reason_replaces_the_existing_withdrawal() -> Result<()> {
        let home = tempfile::tempdir()?;
        let data = home.path();
        publish_catalog_revocation(data, CID_A, "Withdrawn")?;
        publish_catalog_revocation(data, CID_A, "Superseded")?;
        let catalog = verify_catalog_envelope(&catalog_bytes(data)?.unwrap())?;
        assert_eq!(catalog.sequence, 2);
        assert_eq!(catalog.revocations.len(), 1);
        let notice = verify_revocation_envelope(&catalog.revocations[0])?;
        assert_eq!(notice.revoked_cid, CID_A);
        assert_eq!(notice.sequence, 2);
        assert_eq!(notice.reason, "Superseded");
        Ok(())
    }

    async fn check_limit(
        data: &Path,
        edit: impl FnOnce() -> Result<AppCatalogPayload>,
        overflow: Vec<u8>,
        expected: &str,
    ) -> Result<()> {
        use crate::bundle_start_tests::get_app_catalog;
        use axum::{body::to_bytes, http::StatusCode};
        let file = publisher_root_path(data).join(FILE);
        let state = data.join("publisher/catalog-state.json");
        let before = fs::read(&file)?;
        let saved = fs::read(&state)?;
        let error = edit().unwrap_err();
        assert_eq!(fs::read(&file)?, before);
        assert_eq!(fs::read(&state)?, saved);
        let response = get_app_catalog(data).await?;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(response.into_body(), MAX_CATALOG_BYTES).await?,
            before
        );

        // Simulate an over-limit file supplied independently of the command.
        fs::write(&file, &overflow)?;
        let response = get_app_catalog(data).await?;
        assert_eq!(fs::read(&file)?, overflow);
        assert_eq!(fs::read(&state)?, saved);
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(to_bytes(response.into_body(), 256).await?, expected);
        assert_eq!(error.to_string(), expected);
        Ok(())
    }

    #[tokio::test]
    async fn publisher_and_gateway_refuse_49th_app() -> Result<()> {
        use crate::runtime::tests::{component_manifest_json, quiet_component};
        let home = tempfile::tempdir()?;
        let data = home.path();
        let app = data.join("extra");
        fs::create_dir(&app)?;
        fs::write(app.join("capsule.json"), component_manifest_json("extra"))?;
        fs::write(app.join("app.component.wasm"), quiet_component())?;
        let mut catalog = publish_apps(data, 48, false)?;
        let mut extra = catalog.entries[0].clone();
        extra.name = "extra".into();
        catalog.entries.push(extra);
        let key = open_publisher_key(data)?;
        let overflow = sign_envelope(key.signing_key(), &serde_json::to_vec(&catalog)?, DOMAIN)?;
        check_limit(
            data,
            || publish_catalog_app(data, &app),
            overflow,
            "Catalog exceeds 48 apps",
        )
        .await?;
        assert!(!publisher_artifacts_path(data).exists());
        Ok(())
    }

    #[tokio::test]
    async fn publisher_and_gateway_refuse_65th_withdrawal() -> Result<()> {
        let home = tempfile::tempdir()?;
        let data = home.path();
        let mut catalog = publish_withdrawals(data, 64)?;
        let key = open_publisher_key(data)?;
        catalog
            .revocations
            .push(crate::bundle_start_tests::withdrawal(
                key.signing_key(),
                &cid(64),
            ));
        let overflow = sign_envelope(key.signing_key(), &serde_json::to_vec(&catalog)?, DOMAIN)?;
        check_limit(
            data,
            || publish_catalog_revocation(data, &cid(64), "Withdrawn"),
            overflow,
            "Catalog exceeds 64 withdrawals",
        )
        .await
    }

    #[tokio::test]
    async fn publisher_and_gateway_refuse_65537th_byte() -> Result<()> {
        let home = tempfile::tempdir()?;
        let data = home.path();
        publish_catalog_revocation(data, CID_B, "Withdrawn")?;
        publish_apps(data, 1, true)?;
        let mut overflow = catalog_bytes(data)?.unwrap();
        assert_eq!(overflow.len(), 65536);
        overflow.push(b' ');
        check_limit(
            data,
            || publish_catalog_revocation(data, CID_B, "A longer withdrawal reason"),
            overflow,
            "Signed catalog exceeds 65536 bytes",
        )
        .await
    }

    #[test]
    fn catalog_withdrawal_count_fits_the_signed_envelope() -> Result<()> {
        let home = tempfile::tempdir()?;
        let data = home.path();
        let catalog = publish_withdrawals(data, 64)?;
        assert_eq!(catalog.revocations.len(), 64);
        let err = publish_catalog_revocation(data, &cid(64), "Withdrawn").unwrap_err();
        assert_eq!(err.to_string(), "Catalog exceeds 64 withdrawals");
        assert_eq!(
            verify_catalog_envelope(&catalog_bytes(data)?.unwrap())?.sequence,
            1
        );
        Ok(())
    }
}
