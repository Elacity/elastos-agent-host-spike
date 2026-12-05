//! Per-capsule signed records. A release lists one `elastos.capsule.record/v2`
//! envelope per published archive under its top-level `capsule_records`. Each
//! record is signed on its own and names only the archive's bytes and declared
//! capsule version, so it stays byte-identical while the capsule is unchanged.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::setup::PlatformInfo;

pub(crate) const DOMAIN: &str = "elastos.capsule.record.v1";
pub(crate) const SCHEMA: &str = "elastos.capsule.record/v2";
/// Every signed release carries capsule records.
pub(crate) const REQUIRED: bool = true;
/// The installed release predates the signed record contract. Only an update
/// to a recorded release can restore capsule admission.
#[derive(Debug)]
pub(crate) struct UpdateRequired;

impl std::fmt::Display for UpdateRequired {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("update required: this Home's release predates signed capsule records")
    }
}

impl std::error::Error for UpdateRequired {}

/// A release is one 256 KiB chunk; each record takes about 600 bytes.
const MAX_RECORDS: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CapsuleRecord {
    pub(crate) schema: String,
    pub(crate) name: String,
    pub(crate) platform: String,
    pub(crate) capsule_version: Option<String>,
    pub(crate) sha256: String,
    pub(crate) size: u64,
    pub(crate) cid: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) bundle_cid: String,
    pub(crate) release_path: String,
    pub(crate) signer_did: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: serde_json::Value,
    signature: String,
    signer_did: String,
}

/// The verified records of one release, keyed by capsule name and release path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CapsuleRecords(BTreeMap<(String, String), CapsuleRecord>);

impl CapsuleRecords {
    /// Verify every record a verified release payload lists, each against the
    /// accepted publisher DIDs. A missing `capsule_records` key is the
    /// pre-records refusal while records are required, and `None` while they
    /// are optional. An empty list is a records release with no capsule rows.
    pub(crate) fn from_release(
        release: &serde_json::Value,
        publisher_dids: &[String],
    ) -> Result<Option<Self>> {
        let Some(listed) = release.get("capsule_records") else {
            if REQUIRED {
                return Err(UpdateRequired.into());
            }
            return Ok(None);
        };
        let listed = listed
            .as_array()
            .context("Release capsule records must be a list")?;
        // An empty list is a records release with no capsule rows. A missing
        // key stays the pre-records update refusal.
        if listed.is_empty() {
            return Ok(Some(Self(BTreeMap::new())));
        }
        anyhow::ensure!(
            listed.len() <= MAX_RECORDS,
            "Release lists too many capsule records"
        );
        let mut records = BTreeMap::new();
        for envelope in listed {
            let record = verify(envelope, publisher_dids)?;
            let key = (record.name.clone(), record.release_path.clone());
            anyhow::ensure!(
                records.insert(key, record).is_none(),
                "Release lists a capsule record twice"
            );
        }
        Ok(Some(Self(records)))
    }

    fn get(&self, name: &str, release_path: Option<&str>) -> Option<&CapsuleRecord> {
        self.0.get(&(name.to_owned(), release_path?.to_owned()))
    }

    /// The signed record of this release row matches the row's checksum, size
    /// and CID. Bytes fetched for the row are then checked against the same values.
    pub(crate) fn admit(&self, name: &str, info: &PlatformInfo) -> Result<()> {
        let record = self
            .get(name, info.release_path.as_deref())
            .with_context(|| format!("The release has no signed capsule record for {name}"))?;
        let checksum = info
            .checksum
            .as_deref()
            .and_then(|value| value.strip_prefix("sha256:"));
        anyhow::ensure!(
            checksum == Some(record.sha256.as_str())
                && info.size == Some(record.size)
                && info.cid.as_deref() == Some(record.cid.as_str()),
            "The signed capsule record for {name} differs from the release components"
        );
        Ok(())
    }

    /// The DID that signed this release row's record, when the record matches it.
    pub(crate) fn signer(&self, name: &str, info: &PlatformInfo) -> Option<&str> {
        self.admit(name, info).ok()?;
        self.get(name, info.release_path.as_deref())
            .map(|record| record.signer_did.as_str())
    }

    /// Every released row of a components manifest has exactly the record the
    /// release signer derives from it, and every record belongs to a row.
    pub(crate) fn admit_manifest(&self, manifest: &crate::setup::ComponentsManifest) -> Result<()> {
        // The signer lists records for `external` rows only and publishes an empty
        // capsule registry; a registry entry would be a fetchable row without one.
        anyhow::ensure!(
            manifest.capsules.is_empty(),
            "The release lists capsule records, so its capsule registry must be empty"
        );
        let mut used = std::collections::BTreeSet::new();
        for (name, component) in &manifest.external {
            let metadata = component
                .capsule_metadata
                .iter()
                .flat_map(|metadata| metadata.platforms.iter());
            for (platform, info) in component.platforms.iter().chain(metadata) {
                let Some(release_path) =
                    info.release_path.as_deref().filter(|path| !path.is_empty())
                else {
                    continue;
                };
                self.admit(name, info)?;
                let record = &self.0[&(name.clone(), release_path.to_owned())];
                anyhow::ensure!(
                    &record.platform == platform && record.capsule_version == component.version,
                    "The signed capsule record for {name} differs from the release components"
                );
                used.insert((name.clone(), release_path.to_owned()));
            }
        }
        anyhow::ensure!(
            used.len() == self.0.len(),
            "The release lists a capsule record no component row uses"
        );
        Ok(())
    }
}

fn verify(envelope: &serde_json::Value, publisher_dids: &[String]) -> Result<CapsuleRecord> {
    let envelope: Envelope =
        serde_json::from_value(envelope.clone()).context("Capsule record envelope refused")?;
    anyhow::ensure!(
        publisher_dids.iter().any(|did| did == &envelope.signer_did),
        "Capsule record is not signed by an accepted publisher"
    );
    // Release payloads are canonical: sorted keys, compact, as signed.
    let payload = serde_json::to_vec(&envelope.payload)?;
    crate::crypto::verify_domain_separated_signature(
        &envelope.signer_did,
        DOMAIN,
        &payload,
        &envelope.signature,
    )
    .context("Capsule record signature refused")?;
    let record: CapsuleRecord =
        serde_json::from_value(envelope.payload.clone()).context("Capsule record refused")?;
    // Every field is present, so the signed bytes and the record agree.
    anyhow::ensure!(
        serde_json::to_value(&record)? == envelope.payload,
        "Capsule record fields refused"
    );
    anyhow::ensure!(
        record.schema == SCHEMA && record.signer_did == envelope.signer_did,
        "Capsule record schema or signer refused"
    );
    anyhow::ensure!(
        !record.name.is_empty()
            && !record.platform.is_empty()
            && !record.release_path.is_empty()
            && record.size > 0
            && record.capsule_version.as_deref() != Some("")
            && record.sha256.len() == 64
            && record
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "Capsule record fields refused"
    );
    cid::Cid::try_from(record.cid.as_str()).context("Capsule record CID refused")?;
    cid::Cid::try_from(record.bundle_cid.as_str()).context("Capsule record bundle CID refused")?;
    Ok(record)
}

/// The admission of one release's components: every row a Home may fetch from
/// it is checked here, and only rows of the admitted manifest are admitted.
/// Only this module constructs an `Admission`.
pub(crate) struct Admission {
    #[cfg(unix)]
    publisher: Option<String>,
    records: Option<CapsuleRecords>,
    signed: bool,
    /// A pre-records release may still supply its Browser image. Capsule rows stay refused.
    image_only: bool,
    /// The admitted manifest's fetchable rows; tests of planning may leave it unbound.
    rows: Option<ManifestRows>,
    #[cfg(unix)]
    pub(crate) pins: Option<std::sync::Arc<ReleasePins>>,
}

/// Every fetchable row of one manifest, as signed: `external` rows, their
/// capsule metadata rows, and capsule registry entries.
struct ManifestRows {
    external: BTreeMap<String, Vec<serde_json::Value>>,
    #[cfg(any(unix, test))]
    registry: BTreeMap<String, serde_json::Value>,
}

impl ManifestRows {
    fn of(manifest: &crate::setup::ComponentsManifest) -> Result<Self> {
        let mut external = BTreeMap::new();
        for (name, component) in &manifest.external {
            let metadata = component
                .capsule_metadata
                .iter()
                .flat_map(|metadata| metadata.platforms.values());
            let rows = component
                .platforms
                .values()
                .chain(metadata)
                .map(serde_json::to_value)
                .collect::<Result<Vec<_>, _>>()?;
            external.insert(name.clone(), rows);
        }
        let registry = manifest
            .capsules
            .iter()
            .map(|(name, entry)| Ok((name.clone(), serde_json::to_value(entry)?)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        #[cfg(windows)]
        let _ = &registry;
        Ok(Self {
            external,
            #[cfg(any(unix, test))]
            registry,
        })
    }
}

/// One release row a caller may fetch and install. Only an `Admission`
/// constructs it, and every download and fetch of component bytes takes one,
/// so no acquisition path can skip admission.
#[derive(Clone)]
pub(crate) struct AdmittedRow {
    #[cfg(unix)]
    publisher: Option<String>,
    name: String,
    info: PlatformInfo,
    #[cfg(unix)]
    pub(crate) pins: Option<std::sync::Arc<ReleasePins>>,
}

impl AdmittedRow {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn info(&self) -> &PlatformInfo {
        &self.info
    }

    /// The row the staged check walks. Callers pass the install path they
    /// resolved, including one inherited from the component or its metadata.
    #[cfg(unix)]
    pub(crate) fn with_install_path(&self, install_path: &str) -> Self {
        let mut row = self.clone();
        row.info.install_path = Some(install_path.to_owned());
        row
    }

    /// Archive closure checks use the signer admitted with this row, even while
    /// its update owns a pending journal. Installed readers keep their own gate.
    #[cfg(unix)]
    pub(crate) fn release_trust(
        &self,
    ) -> Result<Option<elastos_runtime::signature::SignatureVerifier>> {
        self.publisher
            .as_ref()
            .map(|publisher| {
                let mut trust = elastos_runtime::signature::SignatureVerifier::new();
                trust.add_trusted_key(crate::crypto::decode_did_key(publisher)?)?;
                Ok(trust)
            })
            .transpose()
    }

    /// A row for transport tests that exercise the fetch path itself.
    #[cfg(test)]
    pub(crate) fn for_test(name: &str, info: &PlatformInfo) -> Self {
        Self {
            name: name.to_owned(),
            info: info.clone(),
            #[cfg(unix)]
            pins: None,
            #[cfg(unix)]
            publisher: None,
        }
    }
}

impl Admission {
    /// A Home without an installed signed release (a source or CI Home): its
    /// local manifest carries no records to check. Refused on a Home that has
    /// a signed release, which must admit that release's records instead.
    pub(crate) fn unsigned_home(
        data_dir: &std::path::Path,
        manifest: &crate::setup::ComponentsManifest,
    ) -> Result<Self> {
        anyhow::ensure!(
            crate::setup::installed_release_source(data_dir)?.is_none(),
            "This Home has an installed signed release; its capsule records must be admitted"
        );
        Ok(Self {
            records: None,
            signed: false,
            image_only: false,
            rows: Some(ManifestRows::of(manifest)?),
            #[cfg(unix)]
            pins: None,
            #[cfg(unix)]
            publisher: None,
        })
    }

    /// Signed components of a release that predates capsule records, limited
    /// to the Browser image. Launch and repair keep the update refusal.
    pub(crate) fn pre_records_browser_image(
        manifest: &crate::setup::ComponentsManifest,
    ) -> Result<Self> {
        Ok(Self {
            records: None,
            signed: false,
            image_only: true,
            rows: Some(ManifestRows::of(manifest)?),
            #[cfg(unix)]
            pins: None,
            #[cfg(unix)]
            publisher: None,
        })
    }

    /// A signed release's admission with these records, for tests that
    /// exercise planning and staging.
    #[cfg(test)]
    pub(crate) fn listing(records: Option<CapsuleRecords>) -> Self {
        Self {
            records,
            signed: true,
            image_only: false,
            rows: None,
            #[cfg(unix)]
            pins: None,
            #[cfg(unix)]
            publisher: None,
        }
    }

    pub(crate) fn records(&self) -> Option<&CapsuleRecords> {
        self.records.as_ref()
    }

    /// Admit one row of the admitted manifest before any of its bytes are
    /// fetched or written.
    pub(crate) fn row(&self, name: &str, info: &PlatformInfo) -> Result<AdmittedRow> {
        if let Some(rows) = &self.rows {
            let value = serde_json::to_value(info)?;
            anyhow::ensure!(
                rows.external
                    .get(name)
                    .is_some_and(|rows| rows.contains(&value)),
                "'{name}' is not a row of the admitted release"
            );
        }
        if self.image_only {
            anyhow::ensure!(
                name == "browser-vm-image",
                "a release without capsule records admits only its Browser image"
            );
        }
        match &self.records {
            Some(records) => records.admit(name, info)?,
            None if REQUIRED && self.signed => {
                anyhow::bail!("The release lists no capsule records")
            }
            None => {}
        }
        Ok(AdmittedRow {
            name: name.to_owned(),
            info: info.clone(),
            #[cfg(unix)]
            pins: self.pins.clone(),
            #[cfg(unix)]
            publisher: self.publisher.clone(),
        })
    }

    /// Admit a capsule registry entry. Only a release without records (before
    /// 0.8.0) or a Home without a signed release can carry registry downloads.
    #[cfg(any(unix, test))]
    pub(crate) fn registry_entry(
        &self,
        name: &str,
        entry: &crate::setup::CapsuleEntry,
    ) -> Result<AdmittedRow> {
        anyhow::ensure!(
            !self.image_only,
            "a release without capsule records admits only its Browser image"
        );
        anyhow::ensure!(
            self.records.is_none() && !(REQUIRED && self.signed),
            "The release lists capsule records, so its capsule registry must be empty"
        );
        if let Some(rows) = &self.rows {
            anyhow::ensure!(
                rows.registry.get(name) == Some(&serde_json::to_value(entry)?),
                "'{name}' is not a registry entry of the admitted release"
            );
        }
        anyhow::ensure!(
            entry.sha256.len() == 64
                && entry
                    .sha256
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "No sha256 checksum for capsule '{name}'. Integrity verification is mandatory."
        );
        let info = serde_json::from_value(serde_json::json!({
            "cid": entry.cid, "checksum": format!("sha256:{}", entry.sha256),
            // Older registries leave size unset (0); the checksum still binds the bytes.
            "size": (entry.size > 0).then_some(entry.size),
        }))?;
        Ok(AdmittedRow {
            name: name.to_owned(),
            info,
            #[cfg(unix)]
            pins: None,
            #[cfg(unix)]
            publisher: None,
        })
    }
}

/// Admit a signed release's components for acquisition. The release envelope
/// must verify against an accepted publisher DID, `components` must be the exact
/// bytes its `release_platform` descriptor binds, and every row the release can
/// serve must have exactly its signed record (optional before records are
/// required). This is the only way to admit rows of a signed release.
pub(crate) fn admit_release(
    release: &[u8],
    publisher_dids: &[String],
    components: &[u8],
    release_platform: &str,
) -> Result<(crate::setup::ComponentsManifest, Admission)> {
    use sha2::Digest as _;
    let (envelope, _) = crate::crypto::verify_release_envelope_against_dids(
        release,
        "elastos.release.v1",
        publisher_dids,
    )?;
    let payload = &envelope["payload"];
    crate::installed_release::admit_descriptor(
        &payload["platforms"][release_platform]["components"],
        &hex::encode(sha2::Sha256::digest(components)),
        components.len() as u64,
    )?;
    let manifest: crate::setup::ComponentsManifest = serde_json::from_slice(components)?;
    let admission = admit_components(
        CapsuleRecords::from_release(payload, publisher_dids)?,
        &manifest,
        envelope["signer_did"]
            .as_str()
            .context("release signer missing")?,
    )?;
    Ok((manifest, admission))
}

/// Admit a release's whole components manifest against its records before any
/// capsule of it is written: every row the release can serve, replaced or kept,
/// has exactly its signed record. A release without records is admitted only
/// while records are optional.
fn admit_components(
    records: Option<CapsuleRecords>,
    manifest: &crate::setup::ComponentsManifest,
    publisher: &str,
) -> Result<Admission> {
    #[cfg(not(unix))]
    let _ = publisher;
    match &records {
        Some(records) => records.admit_manifest(manifest)?,
        None if REQUIRED => anyhow::bail!("The release lists no capsule records"),
        None => {}
    }
    Ok(Admission {
        #[cfg(unix)]
        publisher: Some(publisher.to_owned()),
        #[cfg(unix)]
        pins: records.as_ref().map(|records| {
            std::sync::Arc::new(ReleasePins {
                manifest: manifest.clone(),
                records: records.clone(),
                publisher: publisher.to_owned(),
            })
        }),
        records,
        signed: true,
        image_only: false,
        rows: Some(ManifestRows::of(manifest)?),
    })
}

/// Names and destinations from an admitted release, never from a capsule's own name.
#[cfg(unix)]
pub(crate) struct ReleasePins {
    manifest: crate::setup::ComponentsManifest,
    records: CapsuleRecords,
    publisher: String,
}

#[cfg(unix)]
impl ReleasePins {
    pub(crate) fn trust(&self) -> Result<elastos_runtime::signature::SignatureVerifier> {
        let mut trust = elastos_runtime::signature::SignatureVerifier::new();
        trust.add_trusted_key(crate::crypto::decode_did_key(&self.publisher)?)?;
        Ok(trust)
    }

    pub(crate) fn resolve(&self, name: &str, external: bool) -> Result<AdmittedRow> {
        let component = self
            .manifest
            .external
            .get(name)
            .with_context(|| format!("{name} is not in the signed release"))?;
        let platform = crate::setup::detect_platform();
        let info =
            if let Some(metadata) = component.capsule_metadata.as_ref().filter(|_| !external) {
                metadata
                    .platforms
                    .get(&platform)
                    .or_else(|| metadata.platforms.get("*"))
            } else {
                crate::setup::resolve_platform_info(component, &platform)
            }
            .with_context(|| format!("{name} is not in the signed release"))?;
        self.records.admit(name, info)?;
        let path = info
            .install_path
            .as_deref()
            .or_else(|| {
                if external {
                    None
                } else {
                    component.capsule_metadata.as_ref()?.install_path.as_deref()
                }
            })
            .or(component.install_path.as_deref())
            .context("signed dependency has no destination")?;
        crate::install_transaction::validate_support_path(std::path::Path::new(path))?;
        anyhow::ensure!(
            external || path == format!("capsules/{name}"),
            "{name} is not in the signed release capsule destinations"
        );
        let mut info = info.clone();
        info.install_path = Some(path.to_owned());
        Ok(AdmittedRow {
            name: name.to_owned(),
            info,
            #[cfg(unix)]
            pins: None,
            #[cfg(unix)]
            publisher: Some(self.publisher.clone()),
        })
    }

    pub(crate) fn record(&self, row: &AdmittedRow) -> Result<&CapsuleRecord> {
        self.records.admit(row.name(), row.info())?;
        self.records
            .get(row.name(), row.info().release_path.as_deref())
            .context("The release has no signed capsule record")
    }

    pub(crate) fn component(&self, name: &str) -> Option<&crate::setup::Component> {
        self.manifest.external.get(name)
    }

    /// A copy whose one record names a different bundle CID. Tests use it to
    /// show launch compares that field.
    #[cfg(test)]
    pub(crate) fn rebind_bundle_cid(
        &self,
        name: &str,
        release_path: &str,
        bundle_cid: &str,
    ) -> Self {
        let mut records = self.records.clone();
        let record = records
            .0
            .get_mut(&(name.to_owned(), release_path.to_owned()))
            .expect("record");
        record.bundle_cid = bundle_cid.to_owned();
        Self {
            manifest: self.manifest.clone(),
            records,
            publisher: self.publisher.clone(),
        }
    }

    pub(crate) fn by_cid(&self, cid: &str) -> Result<AdmittedRow> {
        self.manifest
            .external
            .keys()
            .filter_map(|name| self.resolve(name, false).ok())
            .find(|row| row.info.cid.as_deref() == Some(cid))
            .context("dependency CID is not in the signed release")
    }

    pub(crate) fn member(&self, data: &std::path::Path, dest: &std::path::Path) -> bool {
        let Ok(dest) = canonical_install_path(dest) else {
            return false;
        };
        self.manifest.external.keys().any(|name| {
            self.resolve(name, false).is_ok_and(|row| {
                let Some(path) = row.info.install_path.as_deref() else {
                    return false;
                };
                canonical_install_path(&data.join(path)).is_ok_and(|signed| signed == dest)
            })
        })
    }
}

/// The same path after resolving the existing ancestor. A missing final
/// component stays on that ancestor, so an install destination matches its
/// signed path before the directory is created. A symlink in the ancestor,
/// including macOS `/var` and `/private/var`, resolves to one path. Any other
/// error refuses the path.
#[cfg(unix)]
pub(crate) fn canonical_install_path(
    path: &std::path::Path,
) -> std::io::Result<std::path::PathBuf> {
    let mut pending = Vec::new();
    let mut cursor = path.to_path_buf();
    let existing = loop {
        if cursor.as_os_str().is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "install path has no existing ancestor",
            ));
        }
        match std::fs::canonicalize(&cursor) {
            Ok(found) => break found,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = cursor.file_name() else {
                    return Err(error);
                };
                pending.push(name.to_os_string());
                let Some(parent) = cursor.parent() else {
                    return Err(error);
                };
                if parent == cursor {
                    return Err(error);
                }
                cursor = parent.to_path_buf();
            }
            Err(error) => return Err(error),
        }
    };
    let mut resolved = existing;
    for part in pending.iter().rev() {
        if part == ".." {
            if !resolved.pop() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "install path leaves its existing ancestor",
                ));
            }
        } else if part != "." {
            resolved.push(part);
        }
    }
    Ok(resolved)
}

#[cfg(not(unix))]
pub(crate) enum ReleasePins {}

#[cfg(not(unix))]
impl ReleasePins {
    pub(crate) fn resolve(&self, _: &str, _: bool) -> Result<AdmittedRow> {
        match *self {}
    }

    pub(crate) fn record(&self, _: &AdmittedRow) -> Result<&CapsuleRecord> {
        match *self {}
    }
}

/// Records of the installed release and the admission of the release an
/// update installs.
pub(crate) struct UpdateRecords {
    pub(crate) installed: Option<CapsuleRecords>,
    pub(crate) next: Admission,
}

#[cfg(test)]
impl Default for UpdateRecords {
    /// A signed release without records on both sides (before 0.8.0).
    fn default() -> Self {
        Self {
            installed: None,
            next: Admission::listing(None),
        }
    }
}

impl UpdateRecords {
    /// `next` is the admission of the release being installed. The installed
    /// release's records are read only to compare, so an unreadable installed
    /// list makes every row count as changed by its description alone.
    pub(crate) fn new(
        installed_release: &[u8],
        next: Admission,
        publisher_dids: &[String],
    ) -> Self {
        let installed = serde_json::from_slice::<serde_json::Value>(installed_release)
            .ok()
            .and_then(|release| {
                CapsuleRecords::from_release(&release["payload"], publisher_dids)
                    .ok()
                    .flatten()
            });
        Self { installed, next }
    }

    /// When both releases list records, a row whose record differs is replaced
    /// even if its components description did not change.
    pub(crate) fn changed(
        &self,
        name: &str,
        installed: Option<&PlatformInfo>,
        next: &PlatformInfo,
    ) -> bool {
        let (Some(old), Some(new)) = (&self.installed, self.next.records()) else {
            return false;
        };
        old.get(
            name,
            installed.and_then(|info| info.release_path.as_deref()),
        ) != new.get(name, next.release_path.as_deref())
    }
}

/// Records that match every complete external row. Incomplete rows are left
/// unmatched so admission still refuses them. Test releases use this so an
/// update target is a records release. A row that carries `bundle_cid` signs
/// that folder CID; other rows use a syntactic pin.
#[cfg(test)]
pub(crate) fn records_matching_components(
    components: &[u8],
    key: &elastos_runtime::signature::SigningKey,
) -> serde_json::Value {
    records_matching_components_with(components, key, |_, info| {
        info.extra
            .get("bundle_cid")
            .and_then(|value| value.as_str())
            .filter(|cid| !cid.is_empty())
            .map(str::to_owned)
    })
}

/// As [`records_matching_components`]. `bundle_cid` supplies the folder CID for
/// a named row; other rows use a syntactic pin.
#[cfg(test)]
pub(crate) fn records_matching_components_with(
    components: &[u8],
    key: &elastos_runtime::signature::SigningKey,
    bundle_cid: impl Fn(&str, &crate::setup::PlatformInfo) -> Option<String>,
) -> serde_json::Value {
    let Ok(manifest) = serde_json::from_slice::<crate::setup::ComponentsManifest>(components)
    else {
        return serde_json::json!([]);
    };
    let did = crate::crypto::encode_signing_key_did(key);
    let mut records = Vec::new();
    for (name, component) in &manifest.external {
        let metadata = component
            .capsule_metadata
            .iter()
            .flat_map(|metadata| metadata.platforms.iter());
        for (platform, info) in component.platforms.iter().chain(metadata) {
            let Some(release_path) = info.release_path.as_deref().filter(|path| !path.is_empty())
            else {
                continue;
            };
            let Some(checksum) = info.checksum.as_deref().and_then(|value| {
                let bare = value.strip_prefix("sha256:")?;
                (bare.len() == 64
                    && bare
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
                .then_some(bare)
            }) else {
                continue;
            };
            let Some(size) = info.size else {
                continue;
            };
            let Some(cid) = info.cid.as_deref().filter(|cid| !cid.is_empty()) else {
                continue;
            };
            records.push(signed_record(
                key,
                serde_json::json!({
                    "schema": SCHEMA,
                    "name": name,
                    "platform": platform,
                    "capsule_version": component.version,
                    "sha256": checksum,
                    "size": size,
                    "cid": cid,
                    "bundle_cid": bundle_cid(name, info).unwrap_or_else(|| {
                        "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu".to_owned()
                    }),
                    "release_path": release_path,
                    "signer_did": did,
                }),
            ));
        }
    }
    serde_json::Value::Array(records)
}

/// A record envelope signed by `key`, as the release signer writes it.
#[cfg(test)]
pub(crate) fn signed_record(
    key: &elastos_runtime::signature::SigningKey,
    payload: serde_json::Value,
) -> serde_json::Value {
    let (signature, signer_did) =
        crate::crypto::domain_separated_sign(key, DOMAIN, &serde_json::to_vec(&payload).unwrap());
    serde_json::json!({"payload": payload, "signature": signature, "signer_did": signer_did})
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &[u8] = include_bytes!("../tests/fixtures/capsule-record.json");

    fn fixture() -> (serde_json::Value, String) {
        let envelope: serde_json::Value = serde_json::from_slice(FIXTURE).unwrap();
        let did = envelope["signer_did"].as_str().unwrap().to_owned();
        (envelope, did)
    }

    fn row(record: &serde_json::Value) -> PlatformInfo {
        serde_json::from_value(serde_json::json!({
            "checksum": format!("sha256:{}", record["sha256"].as_str().unwrap()),
            "size": record["size"], "cid": record["cid"], "release_path": record["release_path"],
            "install_path": "capsules/system", "extract_path": "system"
        }))
        .unwrap()
    }

    fn listed(records: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({"schema": "elastos.release/v1", "capsule_records": records})
    }

    #[test]
    fn release_signer_fixture_verifies_and_admits_its_row() {
        let (envelope, did) = fixture();
        let records = CapsuleRecords::from_release(&listed(vec![envelope.clone()]), &[did])
            .unwrap()
            .unwrap();
        records.admit("system", &row(&envelope["payload"])).unwrap();
    }

    #[test]
    fn records_need_their_own_publisher_signature() {
        let (envelope, did) = fixture();
        let mut forged = envelope.clone();
        let signature = forged["signature"].as_str().unwrap();
        let flipped = if signature.starts_with('0') { "1" } else { "0" };
        forged["signature"] = serde_json::json!(format!("{flipped}{}", &signature[1..]));
        let error = CapsuleRecords::from_release(&listed(vec![forged]), std::slice::from_ref(&did))
            .unwrap_err();
        assert!(format!("{error:#}").contains("Capsule record signature refused"));

        // The signature covers the payload: a changed size is refused.
        let mut tampered = envelope.clone();
        tampered["payload"]["size"] = serde_json::json!(38);
        let error = CapsuleRecords::from_release(&listed(vec![tampered]), &[did]).unwrap_err();
        assert!(format!("{error:#}").contains("Capsule record signature refused"));

        // A record signed by a key the Home does not accept is refused, even when it verifies.
        let (other, _) = elastos_runtime::signature::generate_keypair();
        let other_did = crate::crypto::encode_signing_key_did(&other);
        let error = CapsuleRecords::from_release(
            &listed(vec![envelope.clone()]),
            std::slice::from_ref(&other_did),
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("not signed by an accepted publisher"));
        let mut payload = envelope["payload"].clone();
        payload["signer_did"] = serde_json::json!(other_did);
        let error = CapsuleRecords::from_release(
            &listed(vec![signed_record(&other, payload)]),
            &[fixture().1],
        )
        .unwrap_err();
        assert!(format!("{error:#}").contains("not signed by an accepted publisher"));
    }

    #[test]
    fn signed_records_must_match_the_row_they_admit() {
        let (envelope, did) = fixture();
        let records = CapsuleRecords::from_release(&listed(vec![envelope.clone()]), &[did])
            .unwrap()
            .unwrap();
        let payload = &envelope["payload"];
        let other = format!("sha256:{}", "0".repeat(64));
        for (field, change) in [
            ("size", serde_json::json!(36)),
            ("checksum", serde_json::json!(other)),
            (
                "cid",
                serde_json::json!("QmQE64AZECkdQfesc8DfxbrC2aHif5ftTqwdXc3EqqPUmj"),
            ),
        ] {
            let mut info = serde_json::to_value(row(payload)).unwrap();
            info[field] = change;
            let error = records
                .admit("system", &serde_json::from_value(info).unwrap())
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("differs from the release components"),
                "{field}"
            );
        }
        // A row the release has no record for is refused, by name and by path.
        assert!(records.admit("services", &row(payload)).is_err());
        let mut info = serde_json::to_value(row(payload)).unwrap();
        info["release_path"] = serde_json::json!("system-v2.tar.gz");
        let error = records
            .admit("system", &serde_json::from_value(info).unwrap())
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("no signed capsule record for system"));
    }

    #[test]
    fn record_shape_is_exact_and_listed_once() {
        let (key, _) = elastos_runtime::signature::generate_keypair();
        let did = crate::crypto::encode_signing_key_did(&key);
        let payload = |extra: serde_json::Value| {
            let mut payload = serde_json::json!({
                "schema": SCHEMA, "name": "system", "platform": "*", "capsule_version": null,
                "sha256": "7cf3f4bff5fcfb9e2586e73f7d5ac35bef446db8e7fc6987b7064d31a7f7480d",
                "bundle_cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu",
                "size": 37, "cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu",
                "release_path": "system.tar.gz", "signer_did": did
            });
            payload
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            payload
        };
        let accepted = signed_record(&key, payload(serde_json::json!({})));
        assert!(CapsuleRecords::from_release(
            &listed(vec![accepted.clone()]),
            std::slice::from_ref(&did)
        )
        .is_ok());
        for (case, extra) in [
            (
                "unknown field",
                serde_json::json!({"release_version": "0.8.0"}),
            ),
            (
                "schema",
                serde_json::json!({"schema": "elastos.capsule.record/v1"}),
            ),
            ("hash", serde_json::json!({"sha256": "ABC"})),
            ("size", serde_json::json!({"size": 0})),
            ("cid", serde_json::json!({"cid": "not-a-cid"})),
            ("bundle cid", serde_json::json!({"bundle_cid": "not-a-cid"})),
        ] {
            let record = signed_record(&key, payload(extra));
            assert!(
                CapsuleRecords::from_release(&listed(vec![record]), std::slice::from_ref(&did))
                    .is_err(),
                "{case}"
            );
        }
        let mut missing = payload(serde_json::json!({}));
        missing.as_object_mut().unwrap().remove("capsule_version");
        assert!(CapsuleRecords::from_release(
            &listed(vec![signed_record(&key, missing)]),
            std::slice::from_ref(&did)
        )
        .is_err());
        let error = CapsuleRecords::from_release(&listed(vec![accepted.clone(), accepted]), &[did])
            .unwrap_err();
        assert!(error.to_string().contains("twice"));
    }

    #[test]
    fn every_released_row_needs_exactly_its_record_even_when_unchanged() {
        let (envelope, did) = fixture();
        let records = CapsuleRecords::from_release(&listed(vec![envelope.clone()]), &[did])
            .unwrap()
            .unwrap();
        let row = serde_json::to_value(row(&envelope["payload"])).unwrap();
        let manifest = |external: serde_json::Value| -> crate::setup::ComponentsManifest {
            serde_json::from_value(serde_json::json!({"profiles": {}, "external": external}))
                .unwrap()
        };
        records
            .admit_manifest(&manifest(
                serde_json::json!({"system": {"platforms": {"*": row}}}),
            ))
            .unwrap();
        let mut sized = row.clone();
        sized["size"] = serde_json::json!(38);
        let other = serde_json::json!({"platforms": {"*": {
            "release_path": "services.tar.gz", "checksum": format!("sha256:{}", "1".repeat(64)),
            "size": 1, "cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu"}}});
        for (case, external, refusal) in [
            (
                "size differs from an unchanged record",
                serde_json::json!({"system": {"platforms": {"*": sized}}}),
                "differs from the release components",
            ),
            (
                "a row without a record",
                serde_json::json!({"system": {"platforms": {"*": row}}, "services": other}),
                "no signed capsule record for services",
            ),
            (
                "another platform key",
                serde_json::json!({"system": {"platforms": {"darwin-arm64": row}}}),
                "differs from the release components",
            ),
            (
                "another declared version",
                serde_json::json!({"system": {"version": "2", "platforms": {"*": row}}}),
                "differs from the release components",
            ),
            (
                "a record without a row",
                serde_json::json!({}),
                "no component row uses",
            ),
        ] {
            let error = records.admit_manifest(&manifest(external)).unwrap_err();
            assert!(error.to_string().contains(refusal), "{case}: {error:#}");
        }
    }

    #[test]
    fn a_release_listing_records_admits_no_capsule_registry_download() {
        let (envelope, did) = fixture();
        let entry: crate::setup::CapsuleEntry = serde_json::from_value(serde_json::json!({
            "cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu",
            "sha256": "1".repeat(64), "size": 1
        }))
        .unwrap();
        let registry: crate::setup::ComponentsManifest =
            serde_json::from_value(serde_json::json!({
                "profiles": {}, "external": {}, "capsules": {"fixture-app": entry}
            }))
            .unwrap();
        // An empty list is a records release. It still refuses a registry download.
        let empty = CapsuleRecords::from_release(&listed(vec![]), std::slice::from_ref(&did))
            .unwrap()
            .unwrap();
        let error = empty.admit_manifest(&registry).unwrap_err();
        assert!(error.to_string().contains("capsule registry must be empty"));
        let listing = CapsuleRecords::from_release(&listed(vec![envelope]), &[did]).unwrap();
        let error = Admission::listing(listing)
            .registry_entry("fixture-app", &entry)
            .err()
            .unwrap();
        assert!(error.to_string().contains("capsule registry must be empty"));
        assert!(admit_components(None, &registry, "").is_err());
        let mut unsigned = entry.clone();
        unsigned.sha256.clear();
        let local: crate::setup::ComponentsManifest = serde_json::from_value(serde_json::json!({
            "profiles": {}, "external": {}, "capsules": {"fixture-app": unsigned}
        }))
        .unwrap();
        let home = tempfile::tempdir().unwrap();
        let admission = Admission::unsigned_home(home.path(), &local).unwrap();
        assert!(admission.registry_entry("fixture-app", &unsigned).is_err());
        // Only rows of the admitted manifest are admitted.
        let home = tempfile::tempdir().unwrap();
        let admission = Admission::unsigned_home(home.path(), &registry).unwrap();
        let error = admission
            .registry_entry("fixture-app", &unsigned)
            .err()
            .unwrap();
        assert!(error
            .to_string()
            .contains("not a registry entry of the admitted release"));
        let error = admission
            .row(
                "fixture-app",
                &serde_json::from_value(serde_json::json!({})).unwrap(),
            )
            .err()
            .unwrap();
        assert!(error
            .to_string()
            .contains("not a row of the admitted release"));
    }

    #[test]
    fn release_without_records_is_refused() {
        let missing = CapsuleRecords::from_release(&serde_json::json!({}), &[]).unwrap_err();
        assert!(missing.is::<UpdateRequired>());
        let empty = CapsuleRecords::from_release(&listed(vec![]), &[])
            .unwrap()
            .unwrap();
        let manifest =
            serde_json::from_value(serde_json::json!({"profiles": {}, "external": {}})).unwrap();
        assert!(admit_components(None, &manifest, "").is_err());
        assert!(admit_components(Some(empty.clone()), &manifest, "").is_ok());
        let row = serde_json::json!({
            "checksum": format!("sha256:{}", "ab".repeat(32)),
            "size": 1,
            "cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu",
            "release_path": "system.tar.gz"
        });
        let with_row = serde_json::from_value(serde_json::json!({
            "profiles": {},
            "external": {"system": {"platforms": {"*": row}}}
        }))
        .unwrap();
        let error = empty.admit_manifest(&with_row).unwrap_err();
        assert!(error.to_string().contains("no signed capsule record"));
    }

    #[test]
    fn record_without_bundle_cid_is_refused() {
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[71; 32]);
        let did = crate::crypto::encode_signing_key_did(&key);
        let (envelope, _) = fixture();
        for schema in [SCHEMA, "elastos.capsule.record/v1"] {
            let mut payload = envelope["payload"].clone();
            payload["schema"] = serde_json::json!(schema);
            payload["signer_did"] = serde_json::json!(did);
            payload.as_object_mut().unwrap().remove("bundle_cid");
            assert!(CapsuleRecords::from_release(
                &listed(vec![signed_record(&key, payload)]),
                std::slice::from_ref(&did)
            )
            .is_err());
        }
    }

    #[test]
    fn rows_are_admitted_only_from_a_verified_release_and_the_components_it_binds() {
        use sha2::Digest as _;
        let (key, _) = elastos_runtime::signature::generate_keypair();
        let did = crate::crypto::encode_signing_key_did(&key);
        let (mut record, _) = fixture();
        record["payload"]["signer_did"] = serde_json::json!(did);
        let record = signed_record(&key, record["payload"].clone());
        let components = serde_json::to_vec(&serde_json::json!({"profiles":{},"external":{"system":{"platforms":{"*": row(&record["payload"])}}}})).unwrap();
        let multihash =
            cid::multihash::Multihash::<64>::wrap(0x12, &sha2::Sha256::digest(&components))
                .unwrap();
        let payload = serde_json::json!({"schema": "elastos.release/v1", "capsule_records": [record],
            "platforms": {"aarch64-darwin": {"components": {
                "cid": cid::Cid::new_v1(0x55, multihash).to_string(),
                "sha256": hex::encode(sha2::Sha256::digest(&components)),
                "size": components.len()}}}});
        let sign = |key: &elastos_runtime::signature::SigningKey, payload: &serde_json::Value| {
            let (signature, signer_did) = crate::crypto::domain_separated_sign(
                key,
                "elastos.release.v1",
                &serde_json::to_vec(payload).unwrap(),
            );
            serde_json::to_vec(
                &serde_json::json!({"payload": payload, "signature": signature, "signer_did": signer_did}),
            )
            .unwrap()
        };
        let release = sign(&key, &payload);
        let dids = std::slice::from_ref(&did);
        assert!(admit_release(&release, dids, &components, "aarch64-darwin").is_ok());
        // Another publisher's release, other components bytes, or another
        // platform's descriptor admit nothing.
        let (other, _) = elastos_runtime::signature::generate_keypair();
        assert!(
            admit_release(&sign(&other, &payload), dids, &components, "aarch64-darwin").is_err()
        );
        let mut altered = components.clone();
        altered.push(b'\n');
        assert!(admit_release(&release, dids, &altered, "aarch64-darwin").is_err());
        assert!(admit_release(&release, dids, &components, "x86_64-linux").is_err());
    }
}
