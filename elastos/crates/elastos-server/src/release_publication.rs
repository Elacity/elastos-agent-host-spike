//! Publisher admission of an independently pinned, already signed byte set.
//! Candidate files are data: this module runs neither candidates nor signers.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

const MAX_METADATA: u64 = 256 * 1024;
const MAX_COMPONENTS: u64 = 2 * 1024 * 1024;
const MAX_FILES: usize = 512;
const METADATA: [&str; 3] = ["release-head.json", "release.json", "install.sh"];

#[cfg(test)]
thread_local! {
    static STREAM_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactDescriptor {
    pub name: String,
    pub cid: String,
    pub sha256: String,
    pub size: u64,
}

struct Artifact {
    descriptor: ArtifactDescriptor,
    file: File,
    admitted: StatStamp,
}

struct AdmittedMetadata {
    file: File,
    admitted: StatStamp,
    sha256: String,
}

/// Open files retain the admitted directory and inode identities. Artifact
/// reads and snapshots also verify the signed bytes before publication/use.
pub struct Publication {
    #[cfg(test)]
    full_checks: std::sync::atomic::AtomicUsize,
    root_path: PathBuf,
    _root: File,
    _artifact_directory: File,
    root_stamp: DirectoryStamp,
    artifact_directory_stamp: DirectoryStamp,
    metadata_files: [AdmittedMetadata; 3],
    published: bool,
    version: String,
    channel: String,
    release_cid: String,
    head: Vec<u8>,
    release: Vec<u8>,
    installer: Vec<u8>,
    descriptors: Vec<ArtifactDescriptor>,
    artifacts: BTreeMap<String, Artifact>,
}

impl Publication {
    pub fn open_flat(input: &Path, pinned_did: &str) -> Result<Self> {
        Self::open(input, pinned_did, false)
    }

    pub fn open_published(root: &Path, pinned_did: &str) -> Result<Self> {
        Self::open(root, pinned_did, true)
    }

    fn open(path: &Path, pinned_did: &str, published: bool) -> Result<Self> {
        let key = crate::crypto::decode_did_key(pinned_did)?;
        ensure!(
            crate::crypto::encode_did_key(&key)? == pinned_did,
            "noncanonical publisher pin"
        );
        let root = directory(path)?;
        let root_stamp = directory_stamp(&root)?;
        let artifact_directory = if published {
            open_at(&root, "artifacts", libc::O_RDONLY | libc::O_DIRECTORY)?
        } else {
            root.try_clone()?
        };
        let artifact_directory_stamp = directory_stamp(&artifact_directory)?;
        let (head_file, head) = admitted_metadata(&root, METADATA[0], MAX_METADATA)?;
        let (release_file, release) = admitted_metadata(&root, METADATA[1], MAX_METADATA)?;
        let (installer_file, installer) = admitted_metadata(&root, METADATA[2], MAX_COMPONENTS)?;
        let head_envelope =
            crate::crypto::verify_release_envelope(&head, "elastos.release.head.v1", pinned_did)?;
        let release_envelope =
            crate::crypto::verify_release_envelope(&release, "elastos.release.v1", pinned_did)?;
        let h = &head_envelope["payload"];
        let r = &release_envelope["payload"];
        integer_json(h)?;
        integer_json(r)?;
        ensure!(
            text(h, "schema")? == "elastos.release.head/v1"
                && text(r, "schema")? == "elastos.release/v1",
            "release schema refused"
        );
        let version = text(r, "version")?.to_owned();
        semver::Version::parse(&version).context("release version refused")?;
        let channel = text(r, "channel")?.to_owned();
        ensure!(
            matches!(channel.as_str(), "stable" | "canary" | "jetson-test"),
            "release channel refused"
        );
        ensure!(
            text(h, "version")? == version
                && text(h, "channel")? == channel
                && text(h, "signer_did")? == pinned_did,
            "head identity differs from release/pin"
        );
        let source = r
            .get("source")
            .and_then(Value::as_object)
            .context("release source required")?;
        ensure!(source.len() == 2, "release source fields refused");
        for field in ["commit", "tree"] {
            let oid = source
                .get(field)
                .and_then(Value::as_str)
                .context("source OID required")?;
            checked_hex(oid, 40)?;
        }
        if let Some(head_source) = h.get("source") {
            ensure!(head_source == &r["source"], "head source differs");
        }
        checked_time(r, "released_at")?;
        checked_time(h, "updated_at")?;
        previous_cid(r, "prev_release_cid")?;
        previous_cid(h, "prev_head_cid")?;
        ensure!(
            checked_hash(text(h, "release_sha256")?)? == digest(&release),
            "head release hash differs"
        );
        ensure!(
            checked_hash(text(r, "installer_sha256")?)? == digest(&installer),
            "installer hash differs"
        );
        let release_cid = text(h, "latest_release_cid")?.to_owned();
        checked_cid(&release_cid)?;
        crate::update::verify_release_metadata_cid(&release_cid, &release)?;
        let names = directory_names(&artifact_directory)?;
        let mut artifacts = BTreeMap::new();
        let platforms = r
            .get("platforms")
            .and_then(Value::as_object)
            .context("release platforms required")?;
        ensure!(
            !platforms.is_empty() && platforms.len() <= 3,
            "release platforms refused"
        );
        for (platform, refs) in platforms {
            ensure!(
                matches!(
                    platform.as_str(),
                    "x86_64-linux" | "aarch64-linux" | "aarch64-darwin"
                ),
                "unsupported release platform"
            );
            let refs = refs.as_object().context("platform descriptors required")?;
            let glibc = refs.get("glibc");
            ensure!(
                refs.len() == 2 + usize::from(glibc.is_some())
                    && refs.contains_key("binary")
                    && refs.contains_key("components"),
                "platform descriptor fields refused"
            );
            let mut files = vec![
                (format!("elastos-{platform}"), &refs["binary"]),
                (format!("components-{platform}.json"), &refs["components"]),
            ];
            if let Some(glibc) = glibc {
                ensure!(
                    platform.ends_with("-linux")
                        && glibc.as_object().is_some_and(|fields| fields.len() == 2)
                        && crate::release_program::is_c_library_version(&glibc["min_version"]),
                    "platform descriptor fields refused"
                );
                files.push((format!("elastos-{platform}-glibc"), &glibc["binary"]));
            }
            for (name, descriptor) in files {
                admit_descriptor(
                    &artifact_directory,
                    &names,
                    &mut artifacts,
                    descriptor,
                    Some(&name),
                )?;
            }
        }
        // Each capsule record is signed on its own by the pinned publisher and
        // matches its components row; platforms stay limited to their programs and components.
        let capsule_records =
            crate::capsule_record::CapsuleRecords::from_release(r, &[pinned_did.to_owned()])?;
        let mut visited = BTreeSet::new();
        loop {
            let next = artifacts
                .keys()
                .find(|name| name.ends_with(".json") && !visited.contains(*name))
                .cloned();
            let Some(name) = next else { break };
            visited.insert(name.clone());
            let bytes = read_artifact(&artifacts[&name], Some(MAX_COMPONENTS))?;
            let component: Value =
                serde_json::from_slice(&bytes).context("artifact JSON refused")?;
            integer_json(&component)?;
            if name.starts_with("components-") {
                ensure!(
                    text(&component, "schema")? == "elastos.components/v1",
                    "components schema refused"
                );
            }
            if component.get("schema").and_then(Value::as_str) != Some("elastos.components/v1") {
                continue;
            }
            if let Some(platform) = name
                .strip_prefix("components-")
                .and_then(|name| name.strip_suffix(".json"))
            {
                let manifest = serde_json::from_value(component.clone())?;
                // The publishing Runtime knows every kind it ships.
                let unknown = crate::setup::admit_release_components(&manifest, platform)?;
                ensure!(
                    unknown.is_empty(),
                    "component(s) {} have a development or unsupported release strategy",
                    unknown.join(", ")
                );
                if let Some(records) = &capsule_records {
                    records.admit_manifest(&manifest)?;
                }
            }
            component_refs(&component, &artifact_directory, &names, &mut artifacts)?;
            if let Some(catalog) = component.get("model_catalog") {
                let cid = text(catalog, "head_cid")?;
                ensure!(
                    checked_cid(cid)?.codec() == 0x55,
                    "catalog head must be raw CID"
                );
                let file = regular(&artifact_directory, "model-catalog.json", MAX_COMPONENTS)?;
                let bytes = bounded_bytes(&file, MAX_COMPONENTS)?;
                crate::update::verify_release_metadata_cid(cid, &bytes)?;
                let descriptor =
                    serde_json::json!({"cid":cid,"sha256":digest(&bytes),"size":bytes.len()});
                admit_descriptor(
                    &artifact_directory,
                    &names,
                    &mut artifacts,
                    &descriptor,
                    Some("model-catalog.json"),
                )?;
            }
            if let Some(network) = component.get("collaboration_network") {
                admit_collaboration_network(&artifact_directory, &names, &mut artifacts, network)?;
            }
        }
        ensure!(
            !artifacts.is_empty() && artifacts.len() <= MAX_FILES,
            "artifact count refused"
        );
        if !published {
            let expected: BTreeSet<_> = artifacts
                .keys()
                .cloned()
                .chain(METADATA.iter().map(|s| (*s).to_owned()))
                .collect();
            ensure!(names == expected, "unadvertised flat publication file");
        }
        let descriptors = artifacts.values().map(|a| a.descriptor.clone()).collect();
        let publication = Self {
            #[cfg(test)]
            full_checks: std::sync::atomic::AtomicUsize::new(0),
            root_path: path.to_owned(),
            _root: root,
            _artifact_directory: artifact_directory,
            root_stamp,
            artifact_directory_stamp,
            metadata_files: [head_file, release_file, installer_file],
            published,
            version,
            channel,
            release_cid,
            head,
            release,
            installer,
            descriptors,
            artifacts,
        };
        publication.unchanged()?;
        if !published {
            ensure!(
                directory_names(&publication._artifact_directory)? == names,
                "flat publication namespace changed"
            );
        }
        Ok(publication)
    }

    pub fn version(&self) -> &str {
        &self.version
    }
    pub fn channel(&self) -> &str {
        &self.channel
    }
    pub fn release_cid(&self) -> &str {
        &self.release_cid
    }
    pub fn head_bytes(&self) -> &[u8] {
        &self.head
    }
    pub fn release_bytes(&self) -> &[u8] {
        &self.release
    }
    pub fn installer_bytes(&self) -> &[u8] {
        &self.installer
    }
    pub fn artifacts(&self) -> &[ArtifactDescriptor] {
        &self.descriptors
    }

    /// Cached publication bytes belong to this admitted immutable generation.
    /// Check identity and content: timestamps can miss same-size in-place writes.
    /// Read only the admitted set, once per check, using a 64 KiB stream buffer;
    /// large artifacts are hashed against their signed digests without buffering
    /// the whole artifact.
    pub fn unchanged_published(&self) -> Result<()> {
        ensure!(self.published, "published layout required");
        self.unchanged()?;
        self.contents_unchanged()?;
        self.unchanged()
    }

    /// Cheap per-request namespace and identity check. Content is checked at
    /// admission, on the gateway's bounded interval, and for each served file.
    pub(crate) fn check_published_identity(&self) -> Result<()> {
        ensure!(self.published, "published layout required");
        self.unchanged()
    }

    /// Hash the held metadata file before returning the admitted memory bytes.
    /// Same-size writes inside a coarse timestamp tick still fail this check.
    pub(crate) fn verify_published_metadata(&self, name: &str) -> Result<()> {
        ensure!(self.published, "published layout required");
        let index = METADATA
            .iter()
            .position(|candidate| *candidate == name)
            .context("metadata outside current signed set")?;
        let metadata = &self.metadata_files[index];
        ensure!(
            stream_file(&metadata.file, metadata.admitted.size, |_| Ok(()))? == metadata.sha256,
            "publication metadata hash differs"
        );
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn full_check_count(&self) -> usize {
        self.full_checks.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn model_coarse_ctime(&mut self, name: &str) {
        let (file, admitted) = if let Some(index) = METADATA.iter().position(|item| *item == name) {
            let metadata = &mut self.metadata_files[index];
            (&metadata.file, &mut metadata.admitted)
        } else {
            let artifact = self
                .artifacts
                .get_mut(name.strip_prefix("artifacts/").unwrap())
                .unwrap();
            (&artifact.file, &mut artifact.admitted)
        };
        let actual = stamp(file).unwrap();
        admitted.ctime = actual.ctime;
        admitted.ctime_nsec = actual.ctime_nsec;
        self.check_published_identity().unwrap();
    }

    fn contents_unchanged(&self) -> Result<()> {
        #[cfg(test)]
        self.full_checks
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        for metadata in &self.metadata_files {
            ensure!(
                stream_file(&metadata.file, metadata.admitted.size, |_| Ok(()))? == metadata.sha256,
                "publication metadata hash differs"
            );
        }
        for artifact in self.artifacts.values() {
            stream_verified(artifact, |_| Ok(()))?;
        }
        Ok(())
    }

    fn held_unchanged(&self) -> Result<()> {
        ensure!(
            directory_stamp(&self._root)? == self.root_stamp
                && directory_stamp(&self._artifact_directory)? == self.artifact_directory_stamp,
            "publication directory changed"
        );
        for metadata in &self.metadata_files {
            ensure!(
                stamp(&metadata.file)? == metadata.admitted,
                "publication metadata changed"
            );
        }
        for artifact in self.artifacts.values() {
            ensure!(
                stamp(&artifact.file)? == artifact.admitted,
                "publication artifact changed"
            );
        }
        Ok(())
    }

    fn unchanged(&self) -> Result<()> {
        self.held_unchanged()?;
        let root = directory(&self.root_path)?;
        ensure!(
            directory_stamp(&root)? == self.root_stamp,
            "publication root changed"
        );
        let artifacts = if self.published {
            open_at(&root, "artifacts", libc::O_RDONLY | libc::O_DIRECTORY)?
        } else {
            root.try_clone()?
        };
        ensure!(
            directory_stamp(&artifacts)? == self.artifact_directory_stamp,
            "publication artifact directory changed"
        );
        for (name, metadata) in METADATA.iter().zip(&self.metadata_files) {
            ensure!(
                stamp(&regular(&root, name, metadata.admitted.size)?)? == metadata.admitted,
                "publication metadata path changed: {name}"
            );
        }
        for (name, artifact) in &self.artifacts {
            ensure!(
                stamp(&regular(&artifacts, name, artifact.descriptor.size)?)? == artifact.admitted,
                "publication artifact path changed: {name}"
            );
        }
        self.held_unchanged()?;
        let root = directory(&self.root_path)?;
        ensure!(
            directory_stamp(&root)? == self.root_stamp,
            "publication root changed during check"
        );
        if self.published {
            ensure!(
                directory_stamp(&open_at(
                    &root,
                    "artifacts",
                    libc::O_RDONLY | libc::O_DIRECTORY
                )?)? == self.artifact_directory_stamp,
                "publication artifact directory changed during check"
            );
        }
        Ok(())
    }

    pub fn read_verified_artifact(&self, name: &str) -> Result<Vec<u8>> {
        safe_name(name)?;
        read_artifact(
            self.artifacts
                .get(name)
                .context("artifact outside current signed set")?,
            None,
        )
    }

    /// Apply the caller's memory budget before reserving or reading bytes.
    /// The held descriptor and signed hash still govern an admitted read.
    pub fn read_verified_artifact_bounded(&self, name: &str, max_bytes: u64) -> Result<Vec<u8>> {
        safe_name(name)?;
        read_artifact(
            self.artifacts
                .get(name)
                .context("artifact outside current signed set")?,
            Some(max_bytes),
        )
    }

    /// Create a new private snapshot outside the admitted root. Callers promote
    /// only this successful result; failure removes this method's partial set.
    pub fn snapshot_into(&self, output: &Path) -> Result<()> {
        ensure!(
            output.is_absolute() && !output.starts_with(&self.root_path),
            "snapshot must be outside input root"
        );
        let parent_path = output.parent().context("snapshot parent required")?;
        let name = output
            .file_name()
            .and_then(|n| n.to_str())
            .context("snapshot name required")?;
        safe_name(name)?;
        let parent = directory(parent_path)?;
        let meta = parent.metadata()?;
        ensure!(
            meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o022 == 0,
            "snapshot parent must be operator-owned and protected"
        );
        // Also reject aliases of the input root reached through directory moves.
        reject_ancestor(&parent, &self._root)?;
        let total = self.artifacts.values().try_fold(
            (self.head.len() + self.release.len() + self.installer.len()) as u64,
            |total, a| {
                total
                    .checked_add(a.descriptor.size)
                    .context("snapshot size overflow")
            },
        )?;
        available_space(&parent, total, self.artifacts.len() + 3)?;
        mkdir_at(&parent, name)?;
        let target = open_at(&parent, name, libc::O_RDONLY | libc::O_DIRECTORY)?;
        let mut copied = Vec::new();
        let mut artifact_target = None;
        let result = (|| -> Result<()> {
            mkdir_at(&target, "artifacts")?;
            let dir = open_at(&target, "artifacts", libc::O_RDONLY | libc::O_DIRECTORY)?;
            artifact_target = Some(dir);
            let dir = artifact_target.as_ref().unwrap();
            for (name, artifact) in &self.artifacts {
                let mut out = create_at(dir, name)?;
                copied.push(name.clone());
                stream_verified(artifact, |bytes| {
                    out.write_all(bytes)?;
                    Ok(())
                })?;
                seal(&out)?;
            }
            for (name, bytes) in METADATA
                .iter()
                .zip([&self.head, &self.release, &self.installer])
            {
                let mut out = create_at(&target, name)?;
                out.write_all(bytes)?;
                seal(&out)?;
            }
            dir.sync_all()?;
            target.sync_all()?;
            parent.sync_all()?;
            let visible = directory(output)?;
            let expected = target.metadata()?;
            let actual = visible.metadata()?;
            ensure!(
                (expected.dev(), expected.ino()) == (actual.dev(), actual.ino()),
                "snapshot destination changed"
            );
            Ok(())
        })();
        if result.is_err() {
            if let Some(dir) = artifact_target {
                for name in copied {
                    let _ = unlink_at(&dir, &name, false);
                }
            }
            for name in METADATA {
                let _ = unlink_at(&target, name, false);
            }
            let _ = unlink_at(&target, "artifacts", true);
            let _ = unlink_at(&parent, name, true);
        }
        result
    }
}

/// Whether a check ended because this computer could not read: no free file
/// descriptor, no memory, a disk error. That says nothing about the files.
/// Every other error counts as a difference from the signed set.
pub(crate) fn could_not_read(error: &anyhow::Error) -> bool {
    const READ_ERRORS: [i32; 5] = [
        libc::EMFILE,
        libc::ENFILE,
        libc::ENOMEM,
        libc::EIO,
        libc::EINTR,
    ];
    error.chain().any(|cause| {
        cause.is::<std::collections::TryReserveError>()
            || cause
                .downcast_ref::<std::io::Error>()
                .and_then(std::io::Error::raw_os_error)
                .is_some_and(|code| READ_ERRORS.contains(&code))
    })
}

fn text<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    value
        .get(name)
        .and_then(Value::as_str)
        .with_context(|| format!("{name} string required"))
}
fn integer_json(value: &Value) -> Result<()> {
    match value {
        Value::Number(number) => ensure!(
            number.is_i64() || number.is_u64(),
            "noninteger JSON refused"
        ),
        Value::Array(array) => {
            for child in array {
                integer_json(child)?;
            }
        }
        Value::Object(object) => {
            for child in object.values() {
                integer_json(child)?;
            }
        }
        _ => {}
    }
    Ok(())
}
fn checked_time(value: &Value, name: &str) -> Result<()> {
    ensure!(
        value.get(name).and_then(Value::as_u64).is_some(),
        "{name} integer required"
    );
    Ok(())
}
fn previous_cid(value: &Value, name: &str) -> Result<()> {
    let v = value
        .get(name)
        .with_context(|| format!("{name} required"))?;
    if !v.is_null() {
        checked_cid(v.as_str().context("previous CID type refused")?)?;
    }
    Ok(())
}
fn checked_hex(value: &str, len: usize) -> Result<()> {
    ensure!(
        value.len() == len
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "lowercase hex identity required"
    );
    Ok(())
}
fn checked_hash(value: &str) -> Result<&str> {
    checked_hex(value, 64)?;
    Ok(value)
}
fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
fn checked_cid(value: &str) -> Result<cid::Cid> {
    let cid = cid::Cid::try_from(value).context("malformed artifact CID")?;
    ensure!(
        matches!(cid.codec(), 0x55 | 0x70)
            && cid.hash().code() == 0x12
            && cid.hash().digest().len() == 32
            && cid.to_string() == value,
        "unsupported/noncanonical artifact CID"
    );
    Ok(cid)
}
fn safe_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 240
            && !name.starts_with('.')
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
        "unsafe flat file name"
    );
    Ok(())
}

fn admit_descriptor(
    dir: &File,
    names: &BTreeSet<String>,
    artifacts: &mut BTreeMap<String, Artifact>,
    value: &Value,
    path: Option<&str>,
) -> Result<()> {
    let cid = text(value, "cid")?;
    let digest = if let Some(checksum) = value.get("checksum") {
        let checksum = checksum
            .as_str()
            .context("component checksum type refused")?;
        let digest = checksum
            .strip_prefix("sha256:")
            .context("component checksum refused")?;
        if let Some(sha) = value.get("sha256") {
            ensure!(sha.as_str() == Some(digest), "component checksum differs");
        }
        ensure!(path.is_some(), "component release_path required");
        digest
    } else {
        text(value, "sha256")?
    };
    checked_hash(digest)?;
    let decoded = checked_cid(cid)?;
    if decoded.codec() == 0x55 {
        ensure!(
            hex::encode(decoded.hash().digest()) == digest,
            "raw CID hash differs"
        );
    }
    let size = value
        .get("size")
        .and_then(Value::as_u64)
        .context("artifact size integer required")?;
    ensure!(size > 0 && size <= i64::MAX as u64, "artifact size refused");
    let matches = if let Some(name) = path {
        safe_name(name)?;
        vec![name.to_owned()]
    } else {
        // Legacy capsule descriptors omit release_path. Their signed digest and
        // size identify bytes; each matching flat name becomes explicitly owned.
        let mut matches = Vec::new();
        for name in names {
            if METADATA.contains(&name.as_str()) || safe_name(name).is_err() {
                continue;
            }
            let file = match regular(dir, name, size) {
                Ok(file) => file,
                // An unread file could be the one that is named here.
                Err(error) if could_not_read(&error) => return Err(error),
                Err(_) => continue,
            };
            if file.metadata()?.len() != size {
                continue;
            }
            let descriptor = ArtifactDescriptor {
                name: name.clone(),
                cid: cid.to_owned(),
                sha256: digest.to_owned(),
                size,
            };
            let admitted = stamp(&file)?;
            let artifact = Artifact {
                descriptor,
                file,
                admitted,
            };
            match stream_verified(&artifact, |_| Ok(())) {
                Ok(()) if stamp(&artifact.file)? == admitted => matches.push(name.clone()),
                Err(error) if could_not_read(&error) => return Err(error),
                _ => {}
            }
        }
        ensure!(
            !matches.is_empty(),
            "artifact reference absent from snapshot"
        );
        matches
    };
    for name in matches {
        ensure!(
            !METADATA.contains(&name.as_str()) && names.contains(&name),
            "artifact path absent/reserved"
        );
        let descriptor = ArtifactDescriptor {
            name: name.clone(),
            cid: cid.to_owned(),
            sha256: digest.to_owned(),
            size,
        };
        if let Some(prior) = artifacts.get(&name) {
            ensure!(
                prior.descriptor == descriptor,
                "artifact references disagree"
            );
            continue;
        }
        ensure!(artifacts.len() < MAX_FILES, "artifact count refused");
        let file = regular(dir, &name, size)?;
        let admitted = stamp(&file)?;
        let artifact = Artifact {
            descriptor,
            file,
            admitted,
        };
        stream_verified(&artifact, |_| Ok(()))?;
        ensure!(
            stamp(&artifact.file)? == admitted,
            "artifact changed during admission"
        );
        artifacts.insert(name, artifact);
    }
    Ok(())
}

/// A manifest pin names one release file by its raw CID; the file is served
/// beside the components manifest under its fixed name.
fn admit_pinned_file(
    dir: &File,
    names: &BTreeSet<String>,
    artifacts: &mut BTreeMap<String, Artifact>,
    pin: &Value,
    name: &str,
) -> Result<Vec<u8>> {
    let cid = text(pin, "head_cid")?;
    ensure!(
        checked_cid(cid)?.codec() == 0x55,
        "{name} pin must be a raw CID"
    );
    let file = regular(dir, name, MAX_COMPONENTS)?;
    let bytes = bounded_bytes(&file, MAX_COMPONENTS)?;
    crate::update::verify_release_metadata_cid(cid, &bytes)?;
    let descriptor = serde_json::json!({"cid":cid,"sha256":digest(&bytes),"size":bytes.len()});
    admit_descriptor(dir, names, artifacts, &descriptor, Some(name))?;
    Ok(bytes)
}

/// The release network is checked as every Home checks it before joining.
fn admit_collaboration_network(
    dir: &File,
    names: &BTreeSet<String>,
    artifacts: &mut BTreeMap<String, Artifact>,
    pin: &Value,
) -> Result<()> {
    use crate::collaboration_release_network as release_network;
    let bytes = admit_pinned_file(
        dir,
        names,
        artifacts,
        pin,
        release_network::RELEASE_COLLABORATION_NETWORK_FILE,
    )?;
    let pin: release_network::CollaborationNetworkPin =
        serde_json::from_value(pin.clone()).context("collaboration network pin refused")?;
    release_network::verify_release_network_bytes(&pin, &bytes)
}

fn component_refs(
    value: &Value,
    dir: &File,
    names: &BTreeSet<String>,
    artifacts: &mut BTreeMap<String, Artifact>,
) -> Result<()> {
    match value {
        Value::Object(object) => {
            if object.contains_key("cid") {
                let path = if object.contains_key("release_path") {
                    Some(text(value, "release_path")?)
                } else {
                    None
                };
                admit_descriptor(dir, names, artifacts, value, path)?;
            }
            for child in object.values() {
                component_refs(child, dir, names, artifacts)?;
            }
        }
        Value::Array(array) => {
            for child in array {
                component_refs(child, dir, names, artifacts)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn open_at(dir: &File, name: &str, flags: i32) -> Result<File> {
    let name = CString::new(name)?;
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).context("open publication file");
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}
fn directory(path: &Path) -> Result<File> {
    ensure!(path.is_absolute(), "absolute publication path required");
    let mut dir = File::open("/")?;
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => {
                dir = open_at(
                    &dir,
                    name.to_str().context("non-UTF8 directory")?,
                    libc::O_RDONLY | libc::O_DIRECTORY,
                )?
            }
            _ => anyhow::bail!("canonical publication path required"),
        }
    }
    Ok(dir)
}
fn regular(dir: &File, name: &str, limit: u64) -> Result<File> {
    safe_name(name)?;
    let file = open_at(dir, name, libc::O_RDONLY)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && meta.len() > 0 && meta.len() <= limit,
        "regular single-link bounded file required: {name}"
    );
    Ok(file)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StatStamp {
    dev: u64,
    ino: u64,
    size: u64,
    mode: u32,
    nlink: u64,
    mtime: i64,
    mtime_nsec: i64,
    ctime: i64,
    ctime_nsec: i64,
}

impl StatStamp {
    fn from_metadata(m: &std::fs::Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.len(),
            mode: m.mode(),
            nlink: m.nlink(),
            mtime: m.mtime(),
            mtime_nsec: m.mtime_nsec(),
            ctime: m.ctime(),
            ctime_nsec: m.ctime_nsec(),
        }
    }
}

fn stamp(file: &File) -> Result<StatStamp> {
    let m = file.metadata()?;
    ensure!(m.is_file() && m.nlink() == 1, "file link/type changed");
    Ok(StatStamp::from_metadata(&m))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DirectoryStamp {
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
}

fn directory_stamp(file: &File) -> Result<DirectoryStamp> {
    let m = file.metadata()?;
    ensure!(m.is_dir(), "publication directory type changed");
    // Publisher bookkeeping and historical entries share these directories;
    // directory ownership and identity bind the signed files' namespace.
    Ok(DirectoryStamp {
        dev: m.dev(),
        ino: m.ino(),
        mode: m.mode(),
        uid: m.uid(),
        gid: m.gid(),
    })
}

fn admitted_metadata(dir: &File, name: &str, limit: u64) -> Result<(AdmittedMetadata, Vec<u8>)> {
    let file = regular(dir, name, limit)?;
    let admitted = stamp(&file)?;
    let bytes = bounded_bytes(&file, limit)?;
    ensure!(
        stamp(&file)? == admitted,
        "metadata changed during admission"
    );
    let sha256 = digest(&bytes);
    Ok((
        AdmittedMetadata {
            file,
            admitted,
            sha256,
        },
        bytes,
    ))
}
fn stream_file(
    file: &File,
    size: u64,
    mut consume: impl FnMut(&[u8]) -> Result<()>,
) -> Result<String> {
    let before = stamp(file)?;
    ensure!(before.size == size, "artifact size differs");
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut offset = 0;
    while offset < size {
        let wanted = (size - offset).min(buffer.len() as u64) as usize;
        let count = file.read_at(&mut buffer[..wanted], offset)?;
        #[cfg(test)]
        STREAM_READS.with(|reads| reads.set(reads.get() + 1));
        ensure!(count > 0, "artifact truncated");
        hasher.update(&buffer[..count]);
        consume(&buffer[..count])?;
        offset += count as u64;
    }
    ensure!(before == stamp(file)?, "artifact changed during read");
    Ok(hex::encode(hasher.finalize()))
}
fn stream_verified(artifact: &Artifact, consume: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
    ensure!(
        stream_file(&artifact.file, artifact.descriptor.size, consume)?
            == artifact.descriptor.sha256,
        "artifact hash differs: {}",
        artifact.descriptor.name
    );
    Ok(())
}
fn bounded_bytes(file: &File, limit: u64) -> Result<Vec<u8>> {
    let size = file.metadata()?.len();
    ensure!(size <= limit, "metadata too large");
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(usize::try_from(size)?)?;
    stream_file(file, size, |part| {
        bytes.extend_from_slice(part);
        Ok(())
    })?;
    Ok(bytes)
}
fn read_artifact(artifact: &Artifact, limit: Option<u64>) -> Result<Vec<u8>> {
    if let Some(limit) = limit {
        ensure!(
            artifact.descriptor.size <= limit,
            "artifact exceeds read limit"
        );
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(usize::try_from(artifact.descriptor.size)?)?;
    stream_verified(artifact, |part| {
        bytes.extend_from_slice(part);
        Ok(())
    })?;
    Ok(bytes)
}

fn directory_names(dir: &File) -> Result<BTreeSet<String>> {
    let fd = open_at(dir, ".", libc::O_RDONLY | libc::O_DIRECTORY)?;
    let raw = unsafe { libc::dup(fd.as_raw_fd()) };
    if raw < 0 {
        return Err(std::io::Error::last_os_error()).context("duplicate directory failed");
    }
    let entries = unsafe { libc::fdopendir(raw) };
    if entries.is_null() {
        unsafe { libc::close(raw) };
        return Err(std::io::Error::last_os_error().into());
    }
    let result = (|| {
        let mut names = BTreeSet::new();
        loop {
            // readdir uses a null pointer for both EOF and error.
            #[cfg(target_os = "macos")]
            unsafe {
                *libc::__error() = 0;
            }
            #[cfg(target_os = "linux")]
            unsafe {
                *libc::__errno_location() = 0;
            }
            let entry = unsafe { libc::readdir(entries) };
            if entry.is_null() {
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                {
                    let error = std::io::Error::last_os_error();
                    if error.raw_os_error() != Some(0) {
                        return Err(error).context("read publication directory failed");
                    }
                }
                break;
            }
            let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }
                .to_str()
                .context("non-UTF8 publication file")?;
            if matches!(name, "." | "..") {
                continue;
            }
            ensure!(names.len() < 4096, "publication directory too large");
            names.insert(name.to_owned());
        }
        Ok(names)
    })();
    unsafe { libc::closedir(entries) };
    result
}
fn mkdir_at(dir: &File, name: &str) -> Result<()> {
    let name = CString::new(name)?;
    ensure!(
        unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) } == 0,
        "create snapshot directory: {}",
        std::io::Error::last_os_error()
    );
    Ok(())
}
fn create_at(dir: &File, name: &str) -> Result<File> {
    open_at(dir, name, libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL)
}
fn seal(file: &File) -> Result<()> {
    file.set_permissions(std::fs::Permissions::from_mode(0o444))?;
    file.sync_all()?;
    Ok(())
}
fn unlink_at(dir: &File, name: &str, directory: bool) -> Result<()> {
    let name = CString::new(name)?;
    ensure!(
        unsafe {
            libc::unlinkat(
                dir.as_raw_fd(),
                name.as_ptr(),
                if directory { libc::AT_REMOVEDIR } else { 0 },
            )
        } == 0,
        "remove snapshot failed"
    );
    Ok(())
}
fn reject_ancestor(parent: &File, root: &File) -> Result<()> {
    let expected = root.metadata()?;
    let mut dir = parent.try_clone()?;
    loop {
        let meta = dir.metadata()?;
        ensure!(
            (meta.dev(), meta.ino()) != (expected.dev(), expected.ino()),
            "snapshot parent inside input root"
        );
        let next = open_at(&dir, "..", libc::O_RDONLY | libc::O_DIRECTORY)?;
        let above = next.metadata()?;
        if (meta.dev(), meta.ino()) == (above.dev(), above.ino()) {
            return Ok(());
        }
        dir = next;
    }
}
fn space_fits(capacity: u128, available: u128, reserved: u128) -> bool {
    capacity > 0 && available <= capacity && reserved <= available
}
fn available_space(parent: &File, total: u64, count: usize) -> Result<()> {
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    ensure!(
        unsafe { libc::fstatvfs(parent.as_raw_fd(), stats.as_mut_ptr()) } == 0,
        "snapshot disk observation failed"
    );
    let stats = unsafe { stats.assume_init() };
    let unit = u128::from(stats.f_frsize);
    let reserved = u128::from(total) + unit * (count as u128 + 4);
    ensure!(
        space_fits(
            u128::from(stats.f_blocks) * unit,
            u128::from(stats.f_bavail) * unit,
            reserved
        ),
        "snapshot needs more free space than the volume has"
    );
    Ok(())
}

/// Tests that take the free file descriptors away. The limit is for the whole
/// process, so such a test runs alone in a process of its own.
#[cfg(test)]
pub(crate) mod few_descriptors {
    const CHILD: &str = "ELASTOS_TEST_FEW_DESCRIPTORS_CHILD";

    /// Runs `test` in its own process and returns what it printed. In that
    /// process it returns nothing, and the test goes on with a low limit.
    pub(crate) fn in_own_process(test: &str) -> Option<String> {
        use elastos_common::test_process::TestCommand as _;
        if std::env::var_os(CHILD).is_some() {
            let mut limit = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            let read = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) };
            assert_eq!(read, 0);
            limit.rlim_cur = limit.rlim_cur.min(128);
            let set = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) };
            assert_eq!(set, 0);
            return None;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture", "--test-threads=1"])
            .args(["--color", "never"])
            .env(CHILD, "1")
            .stdin(std::process::Stdio::null())
            .test_output()
            .unwrap();
        let printed = String::from_utf8_lossy(&output.stdout).into_owned();
        assert!(
            output.status.success() && printed.contains("1 passed;"),
            "{printed}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Some(printed)
    }

    /// Takes every free descriptor but `free` until the answer is dropped.
    pub(crate) fn hold_all_but(free: usize) -> Vec<std::fs::File> {
        let mut held = Vec::new();
        let error = loop {
            match std::fs::File::open("/dev/null") {
                Ok(file) => held.push(file),
                Err(error) => break error,
            }
        };
        assert_eq!(error.raw_os_error(), Some(libc::EMFILE));
        held.truncate(held.len().checked_sub(free).unwrap());
        held
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use elastos_runtime::signature::{generate_keypair, SigningKey};
    use serde_json::json;
    use std::os::unix::fs::symlink;

    // Each test owns an isolated, memory-only disposable signing key. The
    // temporary filesystem contains public envelopes and harmless fixture data.
    struct PublicPublicationFixture {
        _temporary: tempfile::TempDir,
        parent: PathBuf,
        input: PathBuf,
        key: SigningKey,
        did: String,
        release: Value,
    }

    fn raw_cid(bytes: &[u8]) -> String {
        let hash = cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap();
        cid::Cid::new_v1(0x55, hash).to_string()
    }

    fn descriptor(bytes: &[u8]) -> Value {
        json!({"cid":raw_cid(bytes),"sha256":digest(bytes),"size":bytes.len()})
    }

    fn envelope(key: &SigningKey, domain: &str, payload: &Value) -> Vec<u8> {
        let bytes = serde_json::to_vec(payload).unwrap();
        let (signature, signer_did) = crate::crypto::domain_separated_sign(key, domain, &bytes);
        serde_json::to_vec(
            &json!({"payload":payload,"signature":signature,"signer_did":signer_did}),
        )
        .unwrap()
    }

    impl PublicPublicationFixture {
        fn new() -> Self {
            let temporary = tempfile::tempdir().unwrap();
            let parent = temporary.path().canonicalize().unwrap();
            let input = parent.join("input");
            std::fs::create_dir(&input).unwrap();
            let (key, _) = generate_keypair();
            let did = crate::crypto::encode_signing_key_did(&key);
            let binary = b"#!/bin/sh\ncat /custodian/unopened-signing.pem > candidate-executed\n";
            let support = b"public qualified support archive";
            let catalog = br#"{"payload":{"entries":[],"schema":"elastos.model.catalog/v1"}}"#;
            let mut support_ref = descriptor(support);
            support_ref["release_path"] = json!("home.tar.gz");
            support_ref["checksum"] = json!(format!("sha256:{}", digest(support)));
            support_ref.as_object_mut().unwrap().remove("sha256");
            let components = serde_json::to_vec(&json!({
                "schema":"elastos.components/v1", "capsules":{}, "profiles":{},
                "external":{"home":{"platforms":{"*":support_ref}}},
                "model_catalog":{"head_cid":raw_cid(catalog),"publisher_dids":[did]}
            }))
            .unwrap();
            let installer = b"#!/bin/sh\n# public frozen installer\n";
            for (name, data) in [
                ("elastos-aarch64-darwin", &binary[..]),
                ("components-aarch64-darwin.json", &components[..]),
                ("home.tar.gz", &support[..]),
                ("model-catalog.json", &catalog[..]),
                ("install.sh", &installer[..]),
            ] {
                std::fs::write(input.join(name), data).unwrap();
            }
            let record = crate::capsule_record::signed_record_v2(
                &key,
                json!({
                    "schema":"elastos.capsule.record/v2", "name":"home", "platform":"*",
                    "capsule_version":null, "sha256":digest(support), "size":support.len(),
                    "cid":raw_cid(support), "bundle_cid":raw_cid(b"fixture folder"),
                    "release_path":"home.tar.gz", "signer_did":did
                }),
            );
            let release = crate::capsule_record::with_record_fields(
                json!({"schema":"elastos.release/v1","version":"0.7.1","channel":"canary",
                "source":{"commit":"a".repeat(40),"tree":"b".repeat(40)},
                "released_at":1,"prev_release_cid":null,"installer_sha256":digest(installer),
                "platforms":{"aarch64-darwin":{"binary":descriptor(binary),"components":descriptor(&components)}}}),
                crate::capsule_record::record_release_fields(&key, vec![record]),
            );
            let fixture = Self {
                _temporary: temporary,
                parent,
                input,
                key,
                did,
                release,
            };
            fixture.write_signed();
            fixture
        }

        fn write_signed(&self) {
            let release = envelope(&self.key, "elastos.release.v1", &self.release);
            let head = json!({"schema":"elastos.release.head/v1","version":self.release["version"],
                "channel":self.release["channel"],"signer_did":self.did,"updated_at":2,
                "prev_head_cid":null,"latest_release_cid":raw_cid(&release),"release_sha256":digest(&release)});
            std::fs::write(self.input.join("release.json"), release).unwrap();
            self.write_head(&head);
        }

        fn write_head(&self, head: &Value) {
            std::fs::write(
                self.input.join("release-head.json"),
                envelope(&self.key, "elastos.release.head.v1", head),
            )
            .unwrap();
        }

        fn head(&self) -> Value {
            let bytes = std::fs::read(self.input.join("release-head.json")).unwrap();
            serde_json::from_slice::<Value>(&bytes).unwrap()["payload"].clone()
        }

        fn open(&self) -> Result<Publication> {
            Publication::open_flat(&self.input, &self.did)
        }

        fn write_components(&mut self, components: &Value) {
            let bytes = serde_json::to_vec(components).unwrap();
            std::fs::write(self.input.join("components-aarch64-darwin.json"), &bytes).unwrap();
            self.release["platforms"]["aarch64-darwin"]["components"] = descriptor(&bytes);
            self.write_signed();
        }

        fn pin_network(&mut self, pin: Value) {
            let mut components: Value = serde_json::from_slice(
                &std::fs::read(self.input.join("components-aarch64-darwin.json")).unwrap(),
            )
            .unwrap();
            components["collaboration_network"] = pin;
            self.write_components(&components);
        }
    }

    #[test]
    fn real_crypto_admits_complete_public_set_and_exact_snapshot() {
        let fixture = PublicPublicationFixture::new();
        let publication = fixture.open().unwrap();
        assert_eq!(publication.version(), "0.7.1");
        assert_eq!(publication.channel(), "canary");
        assert_eq!(publication.artifacts().len(), 4);
        let output = fixture.parent.join("snapshot");
        publication.snapshot_into(&output).unwrap();
        let published = Publication::open_published(&output, &fixture.did).unwrap();
        assert_eq!(published.head_bytes(), publication.head_bytes());
        assert_eq!(published.release_bytes(), publication.release_bytes());
        assert_eq!(published.installer_bytes(), publication.installer_bytes());
        for record in publication.artifacts() {
            assert_eq!(
                published.read_verified_artifact(&record.name).unwrap(),
                publication.read_verified_artifact(&record.name).unwrap()
            );
        }
        assert!(!fixture.input.join("candidate-executed").exists());
    }

    /// Wherever a check runs out of file descriptors, it says that it could not
    /// read. About a file that differs or is gone it never says so.
    #[test]
    fn a_check_that_could_not_read_is_told_from_files_that_differ() {
        if few_descriptors::in_own_process(
            "release_publication::tests::a_check_that_could_not_read_is_told_from_files_that_differ",
        )
        .is_some()
        {
            return;
        }
        let mut fixture = PublicPublicationFixture::new();
        let path = fixture.input.join("components-aarch64-darwin.json");
        let mut components: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        // An older descriptor names no file: its bytes are looked for in all.
        components["older"] = descriptor(b"public qualified support archive");
        fixture.write_components(&components);
        let mut unread = 0;
        loop {
            let held = few_descriptors::hold_all_but(unread);
            let opened = fixture.open();
            drop(held);
            let Err(error) = opened else { break };
            assert!(could_not_read(&error), "{unread} free: {error:#}");
            unread += 1;
        }
        assert!(unread > 8, "stopped only with fewer than {unread} free");

        let artifact = fixture.input.join("home.tar.gz");
        std::fs::write(&artifact, b"public qualified support ARCHIVE").unwrap();
        assert!(!could_not_read(&fixture.open().err().unwrap()));
        std::fs::remove_file(&artifact).unwrap();
        assert!(!could_not_read(&fixture.open().err().unwrap()));
    }

    #[test]
    fn a_release_with_a_browser_image_is_published() {
        let mut fixture = PublicPublicationFixture::new();
        let mut components: Value = serde_json::from_slice(
            &std::fs::read(fixture.input.join("components-aarch64-darwin.json")).unwrap(),
        )
        .unwrap();
        let image = b"the archive of the image";
        std::fs::write(fixture.input.join("browser-vm-image.tar.gz"), image).unwrap();
        let record = crate::capsule_record::signed_record_v2(
            &fixture.key,
            json!({
                "schema":"elastos.capsule.record/v2", "name":"browser-vm-image", "platform":"darwin-arm64",
                "capsule_version":null, "sha256":digest(image), "size":image.len(), "cid":raw_cid(image),
                "bundle_cid":raw_cid(b"image folder"), "release_path":"browser-vm-image.tar.gz",
                "signer_did":fixture.did
            }),
        );
        let home = fixture.release["capsule_records_v2"][0].clone();
        fixture.release = crate::capsule_record::with_record_fields(
            fixture.release.clone(),
            crate::capsule_record::record_release_fields(&fixture.key, vec![record, home]),
        );
        let entry = |name: &str| {
            json!({"path":"rootfs.ext4","size":4,"sha256":digest(b"disk"),name:raw_cid(b"disk"),
                "kernel":{"path":"vmlinux","size":6,"sha256":digest(b"kernel")},
                "initrd":{"path":"initrd","size":6,"sha256":digest(b"initrd")}})
        };
        let mut publish = |vm_image: Value| {
            components["external"]["browser-vm-image"] = json!({"platforms":{"darwin-arm64":{
                "strategy":"browser-vm-image","install_path":"browser-vm/image-set",
                "extract_path":"browser-vm-image","release_path":"browser-vm-image.tar.gz","cid":raw_cid(image),
                "checksum":format!("sha256:{}", digest(image)),"size":image.len(),
                "bundle_cid":raw_cid(b"image folder"),"vm_image":vm_image}}});
            fixture.write_components(&components);
            fixture.open()
        };
        // The disk lies inside the archive. Its name is no file of the release.
        let publication = publish(entry("image_cid")).unwrap();
        assert!(publication
            .artifacts()
            .iter()
            .any(|artifact| artifact.name == "browser-vm-image.tar.gz"));
        // Runtimes before 3.0 read each `cid` as a file of the release, so the entry may not use that name.
        assert!(publish(entry("cid"))
            .err()
            .unwrap()
            .to_string()
            .contains("unknown field `cid`"));
    }

    #[test]
    fn published_cache_check_hashes_each_admitted_file_once_per_check() {
        let mut fixture = PublicPublicationFixture::new();
        // Include an artifact that crosses stream-buffer boundaries.
        let binary = vec![7u8; 2 * 64 * 1024 + 1];
        std::fs::write(fixture.input.join("elastos-aarch64-darwin"), &binary).unwrap();
        fixture.release["platforms"]["aarch64-darwin"]["binary"] = descriptor(&binary);
        fixture.write_signed();
        let output = fixture.parent.join("published");
        fixture.open().unwrap().snapshot_into(&output).unwrap();
        let publication = Publication::open_published(&output, &fixture.did).unwrap();
        let reads = STREAM_READS.with(|reads| reads.get());
        let reads_per_check: u64 = publication
            .metadata_files
            .iter()
            .map(|metadata| metadata.admitted.size)
            .chain(publication.artifacts().iter().map(|artifact| artifact.size))
            .map(|size| size.div_ceil(64 * 1024))
            .sum();
        for _ in 0..3 {
            publication.unchanged_published().unwrap();
        }
        assert_eq!(
            STREAM_READS.with(|reads| reads.get()),
            reads + 3 * reads_per_check
        );
        let reads = STREAM_READS.with(|reads| reads.get());
        publication.read_verified_artifact("home.tar.gz").unwrap();
        assert!(STREAM_READS.with(|reads| reads.get()) > reads);
    }

    #[test]
    fn published_cache_hashes_only_admitted_files_despite_ledger_and_history_updates() {
        let fixture = PublicPublicationFixture::new();
        let output = fixture.parent.join("published");
        fixture.open().unwrap().snapshot_into(&output).unwrap();
        let publication = Publication::open_published(&output, &fixture.did).unwrap();
        let reads = STREAM_READS.with(|reads| reads.get());
        let reads_per_check = (METADATA.len() + publication.artifacts().len()) as u64;
        let ledger = output.join("release-ledger.json");
        std::fs::write(&ledger, br#"{"receipts":[]}"#).unwrap();
        publication.unchanged_published().unwrap();
        let next_ledger = output.join("release-ledger.next");
        std::fs::write(&next_ledger, br#"{"receipts":["public receipt"]}"#).unwrap();
        std::fs::rename(&next_ledger, &ledger).unwrap();
        std::fs::write(
            output.join("artifacts/historical-runtime"),
            b"public historical bytes",
        )
        .unwrap();
        publication.unchanged_published().unwrap();
        assert_eq!(
            STREAM_READS.with(|reads| reads.get()),
            reads + 2 * reads_per_check
        );
        let reads = STREAM_READS.with(|reads| reads.get());
        assert_eq!(
            publication.read_verified_artifact("home.tar.gz").unwrap(),
            b"public qualified support archive"
        );
        assert!(STREAM_READS.with(|reads| reads.get()) > reads);
        assert!(publication
            .read_verified_artifact("historical-runtime")
            .is_err());
    }

    #[test]
    fn published_cache_refuses_same_size_in_place_metadata_and_artifact_changes() {
        for name in METADATA.into_iter().chain([
            "artifacts/elastos-aarch64-darwin",
            "artifacts/components-aarch64-darwin.json",
            "artifacts/home.tar.gz",
            "artifacts/model-catalog.json",
        ]) {
            let fixture = PublicPublicationFixture::new();
            let output = fixture.parent.join("published");
            fixture.open().unwrap().snapshot_into(&output).unwrap();
            let path = output.join(name);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            let publication = Publication::open_published(&output, &fixture.did).unwrap();
            let before = std::fs::metadata(&path).unwrap().len();
            let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            let first = std::fs::read(&path).unwrap()[0];
            file.write_at(&[first ^ 1], 0).unwrap();
            file.sync_all().unwrap();
            assert_eq!(std::fs::metadata(&path).unwrap().len(), before);
            assert!(publication.unchanged_published().is_err(), "{name}");
        }
    }

    #[test]
    fn published_cache_refuses_same_size_edits_with_restored_mtime() {
        for name in METADATA.into_iter().chain([
            "artifacts/elastos-aarch64-darwin",
            "artifacts/components-aarch64-darwin.json",
            "artifacts/home.tar.gz",
            "artifacts/model-catalog.json",
        ]) {
            let fixture = PublicPublicationFixture::new();
            let output = fixture.parent.join("published");
            fixture.open().unwrap().snapshot_into(&output).unwrap();
            let path = output.join(name);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            let mut publication = Publication::open_published(&output, &fixture.did).unwrap();
            let before = std::fs::metadata(&path).unwrap();
            let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            let first = std::fs::read(&path).unwrap()[0];
            file.write_at(&[first ^ 1], 0).unwrap();
            file.set_times(std::fs::FileTimes::new().set_modified(before.modified().unwrap()))
                .unwrap();
            file.sync_all().unwrap();
            let after = std::fs::metadata(&path).unwrap();
            assert_eq!(after.len(), before.len());
            assert_eq!(after.modified().unwrap(), before.modified().unwrap());
            // The OS owns ctime. Model a coarse ctime tick by aligning only
            // those cached fields; the real mtime was restored above.
            let admitted =
                if let Some(index) = METADATA.iter().position(|metadata| *metadata == name) {
                    &mut publication.metadata_files[index].admitted
                } else {
                    &mut publication
                        .artifacts
                        .get_mut(name.strip_prefix("artifacts/").unwrap())
                        .unwrap()
                        .admitted
                };
            admitted.ctime = after.ctime();
            admitted.ctime_nsec = after.ctime_nsec();
            publication.unchanged().unwrap();
            let error = publication.unchanged_published().unwrap_err();
            assert!(
                error.to_string().contains("hash differs"),
                "{name}: {error}"
            );
        }
    }

    #[test]
    fn bounded_artifact_read_refuses_before_reading_and_keeps_signed_tamper_checks() {
        let fixture = PublicPublicationFixture::new();
        let publication = fixture.open().unwrap();
        let name = "home.tar.gz";
        let size = publication
            .artifacts()
            .iter()
            .find(|record| record.name == name)
            .unwrap()
            .size;
        let reads = STREAM_READS.with(|reads| reads.get());
        let error = publication
            .read_verified_artifact_bounded(name, size - 1)
            .unwrap_err();
        assert!(error.to_string().contains("read limit"));
        assert_eq!(STREAM_READS.with(|reads| reads.get()), reads);
        assert_eq!(
            publication
                .read_verified_artifact_bounded(name, size)
                .unwrap(),
            std::fs::read(fixture.input.join(name)).unwrap()
        );
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(fixture.input.join(name))
            .unwrap();
        file.write_at(b"X", 0).unwrap();
        file.sync_all().unwrap();
        assert!(publication
            .read_verified_artifact_bounded(name, size)
            .is_err());
        assert!(publication
            .read_verified_artifact_bounded("../install.sh", size)
            .is_err());
    }

    #[test]
    fn published_cache_refuses_replacement_links_and_mode_changes() {
        for name in ["install.sh", "artifacts/home.tar.gz"] {
            for mutation in ["replacement", "symlink", "hardlink", "mode"] {
                let fixture = PublicPublicationFixture::new();
                let output = fixture.parent.join("published");
                fixture.open().unwrap().snapshot_into(&output).unwrap();
                let publication = Publication::open_published(&output, &fixture.did).unwrap();
                let path = output.join(name);
                let retained = fixture.parent.join("retained-public-file");
                match mutation {
                    "replacement" | "symlink" => {
                        std::fs::rename(&path, &retained).unwrap();
                        if mutation == "symlink" {
                            symlink(&retained, &path).unwrap();
                        } else {
                            std::fs::copy(&retained, &path).unwrap();
                        }
                    }
                    "hardlink" => std::fs::hard_link(&path, retained).unwrap(),
                    _ => std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
                        .unwrap(),
                }
                assert!(
                    publication.unchanged_published().is_err(),
                    "{name}: {mutation}"
                );
            }
        }
    }

    #[test]
    fn published_cache_refuses_root_and_artifact_directory_namespace_changes() {
        for name in ["", "artifacts"] {
            for replacement in ["directory", "symlink", "mode"] {
                let fixture = PublicPublicationFixture::new();
                let output = fixture.parent.join("published");
                fixture.open().unwrap().snapshot_into(&output).unwrap();
                let publication = Publication::open_published(&output, &fixture.did).unwrap();
                let path = if name.is_empty() {
                    output.clone()
                } else {
                    output.join(name)
                };
                if replacement == "mode" {
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
                        .unwrap();
                } else {
                    let retained = fixture.parent.join("retained-public-directory");
                    std::fs::rename(&path, &retained).unwrap();
                    if replacement == "symlink" {
                        symlink(retained, &path).unwrap();
                    } else {
                        std::fs::create_dir(&path).unwrap();
                    }
                }
                assert!(
                    publication.unchanged_published().is_err(),
                    "{name}: {replacement}"
                );
            }
        }
    }

    #[test]
    fn independent_wrong_pin_and_corrupt_signature_refused() {
        let fixture = PublicPublicationFixture::new();
        let (other, _) = generate_keypair();
        assert!(Publication::open_flat(
            &fixture.input,
            &crate::crypto::encode_signing_key_did(&other)
        )
        .is_err());
        let path = fixture.input.join("release-head.json");
        let mut head: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        head["signature"] = json!("00".repeat(64));
        std::fs::write(path, serde_json::to_vec(&head).unwrap()).unwrap();
        assert!(fixture.open().is_err());
    }

    #[test]
    fn installer_binary_and_support_tamper_refused() {
        for name in [
            "install.sh",
            "elastos-aarch64-darwin",
            "home.tar.gz",
            "model-catalog.json",
        ] {
            let fixture = PublicPublicationFixture::new();
            std::fs::write(fixture.input.join(name), b"tampered public bytes").unwrap();
            assert!(fixture.open().is_err(), "{name}");
        }
    }

    #[test]
    fn signed_head_must_bind_release_hash_cid_and_identity() {
        for field in [
            "release_sha256",
            "latest_release_cid",
            "version",
            "channel",
            "signer_did",
        ] {
            let fixture = PublicPublicationFixture::new();
            let mut head = fixture.head();
            head[field] = match field {
                "release_sha256" => json!("0".repeat(64)),
                "latest_release_cid" => json!(raw_cid(b"other")),
                "version" => json!("0.7.2"),
                "channel" => json!("stable"),
                _ => json!("untrusted"),
            };
            fixture.write_head(&head);
            assert!(fixture.open().is_err(), "{field}");
        }
    }

    #[test]
    fn malformed_cid_raw_mismatch_and_signed_size_refused() {
        for (field, value) in [
            ("cid", json!("not-a-cid")),
            ("cid", json!(raw_cid(b"different"))),
            ("size", json!(1)),
            ("size", json!(-1)),
        ] {
            let mut fixture = PublicPublicationFixture::new();
            fixture.release["platforms"]["aarch64-darwin"]["binary"][field] = value;
            fixture.write_signed();
            assert!(fixture.open().is_err());
        }
    }

    #[test]
    fn approved_dag_pb_artifact_preserves_root_cid_without_file_hash_equivalence() {
        let mut fixture = PublicPublicationFixture::new();
        let hash = cid::multihash::Multihash::<64>::wrap(
            0x12,
            &Sha256::digest(b"independent UnixFS root"),
        )
        .unwrap();
        let unixfs = cid::Cid::new_v0(hash).unwrap().to_string();
        fixture.release["platforms"]["aarch64-darwin"]["binary"]["cid"] = json!(unixfs);
        fixture.write_signed();
        let publication = fixture.open().unwrap();
        assert_eq!(
            publication
                .artifacts()
                .iter()
                .find(|r| r.name == "elastos-aarch64-darwin")
                .unwrap()
                .cid,
            unixfs
        );
    }

    #[test]
    fn unsupported_platform_and_source_identity_refused() {
        let mut fixture = PublicPublicationFixture::new();
        let refs = fixture.release["platforms"]["aarch64-darwin"].take();
        fixture.release["platforms"] = json!({"x86_64-windows":refs});
        fixture.write_signed();
        assert!(fixture.open().is_err());
        let mut fixture = PublicPublicationFixture::new();
        fixture.release["source"]["tree"] = json!("B".repeat(40));
        fixture.write_signed();
        assert!(fixture.open().is_err());
    }

    #[test]
    fn a_linux_platform_may_have_a_second_program_and_no_other_platform_may() {
        let system = b"program for the system's C library";
        let linux = |change: fn(&mut Value)| {
            let mut fixture = PublicPublicationFixture::new();
            for name in ["elastos-", "components-"] {
                let end = if name == "elastos-" { "" } else { ".json" };
                std::fs::rename(
                    fixture.input.join(format!("{name}aarch64-darwin{end}")),
                    fixture.input.join(format!("{name}x86_64-linux{end}")),
                )
                .unwrap();
            }
            std::fs::write(fixture.input.join("elastos-x86_64-linux-glibc"), system).unwrap();
            let mut platform = fixture.release["platforms"]["aarch64-darwin"].take();
            platform["glibc"] = json!({"min_version":"2.35","binary":descriptor(system)});
            change(&mut platform);
            fixture.release["platforms"] = json!({"x86_64-linux":platform});
            fixture.write_signed();
            fixture
        };
        let fixture = linux(|_| {});
        let publication = fixture.open().unwrap();
        assert_eq!(
            publication
                .read_verified_artifact("elastos-x86_64-linux-glibc")
                .unwrap(),
            system
        );
        for change in [
            (|platform| {
                platform["glibc"].as_object_mut().unwrap().remove("binary");
            }) as fn(&mut Value),
            |platform| platform["glibc"]["min_version"] = json!("2.35.1"),
            |platform| platform["glibc"]["min_version"] = json!(null),
            |platform| platform["glibc"]["note"] = json!("text"),
            |platform| platform["glibc"] = json!([]),
            |platform| platform["glibc"]["binary"]["size"] = json!(1),
            |platform| platform["glibc"]["binary"] = platform["binary"].clone(),
            |platform| platform["glibc"]["binary"] = descriptor(b"absent bytes"),
            |platform| platform["other"] = platform["glibc"].take(),
        ] {
            assert!(linux(change).open().is_err());
        }
        // A file the release does not name is refused as before.
        let unnamed = linux(|platform| {
            platform.as_object_mut().unwrap().remove("glibc");
        });
        assert!(unnamed.open().is_err());
        let mut mac = PublicPublicationFixture::new();
        std::fs::write(mac.input.join("elastos-aarch64-darwin-glibc"), system).unwrap();
        mac.release["platforms"]["aarch64-darwin"]["glibc"] =
            json!({"min_version":"2.35","binary":descriptor(system)});
        mac.write_signed();
        let error = mac.open().err().expect("a Mac has one program");
        assert!(format!("{error:#}").contains("platform descriptor fields refused"));
    }

    #[test]
    fn symlink_hardlink_unadvertised_and_oversized_metadata_refused() {
        let fixture = PublicPublicationFixture::new();
        let binary = fixture.input.join("elastos-aarch64-darwin");
        let outside = fixture.parent.join("public-marker");
        std::fs::rename(&binary, &outside).unwrap();
        symlink(&outside, &binary).unwrap();
        assert!(fixture.open().is_err());
        let fixture = PublicPublicationFixture::new();
        std::fs::hard_link(
            fixture.input.join("home.tar.gz"),
            fixture.parent.join("link"),
        )
        .unwrap();
        assert!(fixture.open().is_err());
        let fixture = PublicPublicationFixture::new();
        std::fs::write(fixture.input.join("unadvertised"), b"public marker").unwrap();
        assert!(fixture.open().is_err());
        let fixture = PublicPublicationFixture::new();
        std::fs::write(
            fixture.input.join("release-head.json"),
            vec![b' '; MAX_METADATA as usize + 1],
        )
        .unwrap();
        assert!(fixture.open().is_err());
    }

    #[test]
    fn publication_component_admission_refuses_optional_checksum_and_development_strategy() {
        for info in [
            json!({}),
            json!({"strategy":"source-build"}),
            json!({"strategy":"local-copy"}),
        ] {
            let mut fixture = PublicPublicationFixture::new();
            let path = fixture.input.join("components-aarch64-darwin.json");
            let mut components: Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            components["external"]["optional"] = json!({"platforms":{"*":info}});
            let bytes = serde_json::to_vec(&components).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            fixture.release["platforms"]["aarch64-darwin"]["components"] = descriptor(&bytes);
            fixture.write_signed();
            let error = fixture
                .open()
                .err()
                .expect("invalid release component admitted");
            let message = format!("{error:#}");
            assert!(
                message.contains("checksum")
                    || message.contains("strategy")
                    || message.contains("release_path is required"),
                "{message}"
            );
        }
    }

    /// Released Runtimes import and serve the releases after them with this same
    /// walk, which wants a release file behind every "cid".
    #[test]
    fn a_release_with_the_browser_image_row_is_admitted() {
        let home = tempfile::tempdir().unwrap();
        // The entry as Home checks it when it unpacks and starts the image.
        crate::setup::install_signed_browser_vm_image_fixture(home.path());
        let installed: Value =
            serde_json::from_slice(&std::fs::read(home.path().join("components.json")).unwrap())
                .unwrap();
        let entry = installed["external"]["browser-vm-image"]["platforms"]
            .as_object()
            .and_then(|rows| rows.values().next())
            .unwrap()["vm_image"]
            .clone();
        let archive = b"public Browser image archive";
        let mut fixture = PublicPublicationFixture::new();
        std::fs::write(fixture.input.join("browser-image.tar.gz"), archive).unwrap();
        let mut components: Value = serde_json::from_slice(
            &std::fs::read(fixture.input.join("components-aarch64-darwin.json")).unwrap(),
        )
        .unwrap();
        components["external"]["browser-vm-image"] = json!({
            "install_path":"browser-vm/image-set", "platforms":{"darwin-arm64":{
                "strategy":"browser-vm-image", "release_path":"browser-image.tar.gz",
                "install_path":"browser-vm/image-set", "extract_path":"browser-vm-image",
                "checksum":format!("sha256:{}", digest(archive)), "size":archive.len(),
                "cid":raw_cid(archive), "bundle_cid":raw_cid(archive), "vm_image":entry}}});
        let mut records = fixture.release["capsule_records_v2"]
            .as_array()
            .unwrap()
            .clone();
        records.push(crate::capsule_record::signed_record_v2(
            &fixture.key,
            json!({
                "schema":"elastos.capsule.record/v2", "name":"browser-vm-image",
                "platform":"darwin-arm64", "capsule_version":null, "sha256":digest(archive),
                "size":archive.len(), "cid":raw_cid(archive), "bundle_cid":raw_cid(archive),
                "release_path":"browser-image.tar.gz", "signer_did":fixture.did
            }),
        ));
        fixture.release = crate::capsule_record::with_record_fields(
            fixture.release,
            crate::capsule_record::record_release_fields(&fixture.key, records),
        );
        fixture.write_components(&components);
        assert_eq!(fixture.open().unwrap().artifacts().len(), 5);

        // With a plain "cid" the walk alone, here on a row without the image's own
        // checks, looks for a file that no release holds.
        let rows = &mut components["external"];
        let mut entry = rows["browser-vm-image"]["platforms"]["darwin-arm64"]["vm_image"].clone();
        entry["cid"] = entry.as_object_mut().unwrap().remove("image_cid").unwrap();
        rows["home"]["platforms"]["*"]["vm_image"] = entry;
        fixture.write_components(&components);
        let error = fixture
            .open()
            .err()
            .expect("a file inside the archive was named as a release file");
        let message = format!("{error:#}");
        assert!(
            message.contains("artifact reference absent from snapshot"),
            "{message}"
        );
    }

    #[test]
    fn component_path_checksum_size_and_catalog_pin_refused() {
        for field in ["release_path", "checksum", "size", "catalog"] {
            let mut fixture = PublicPublicationFixture::new();
            let path = fixture.input.join("components-aarch64-darwin.json");
            let mut components: Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            if field == "catalog" {
                components["model_catalog"]["head_cid"] = json!(raw_cid(b"wrong catalog"));
            } else {
                components["external"]["home"]["platforms"]["*"][field] = match field {
                    "release_path" => json!("../public-marker"),
                    "checksum" => json!(format!("sha256:{}", "0".repeat(64))),
                    _ => json!(999),
                };
            }
            let bytes = serde_json::to_vec(&components).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            fixture.release["platforms"]["aarch64-darwin"]["components"] = descriptor(&bytes);
            fixture.write_signed();
            assert!(fixture.open().is_err(), "{field}");
        }
    }

    fn network_pin(bytes: &[u8]) -> Value {
        let config: Value = serde_json::from_slice(bytes).unwrap();
        json!({
            "head_cid": raw_cid(bytes),
            "expected_network_id": config["expected_network_id"],
            "trusted_profile_signer_dids": config["trusted_profile_signer_dids"],
        })
    }

    #[test]
    fn pinned_collaboration_network_is_admitted_only_with_its_exact_file() {
        use crate::collaboration_release_network::RELEASE_COLLABORATION_NETWORK_FILE as NETWORK;
        let (_signer, chain) =
            crate::collaboration_release_network::tests::signed_profile_chain_config(1);
        let (_other, other) =
            crate::collaboration_release_network::tests::signed_profile_chain_config(1);
        let mut fixture = PublicPublicationFixture::new();
        fixture.pin_network(network_pin(&chain[0]));
        std::fs::write(fixture.input.join(NETWORK), &chain[0]).unwrap();
        let publication = fixture.open().unwrap();
        let admitted = publication
            .artifacts()
            .iter()
            .find(|artifact| artifact.name == NETWORK)
            .unwrap();
        assert_eq!(admitted.cid, raw_cid(&chain[0]));
        assert_eq!(
            publication.read_verified_artifact(NETWORK).unwrap(),
            chain[0]
        );

        let mut another_network = network_pin(&chain[0]);
        another_network["expected_network_id"] = json!("another-network");
        for (case, pin, file) in [
            ("missing file", network_pin(&chain[0]), None),
            ("other bytes", network_pin(&chain[0]), Some(&other[0])),
            ("other network ID", another_network, Some(&chain[0])),
        ] {
            let mut fixture = PublicPublicationFixture::new();
            fixture.pin_network(pin);
            if let Some(file) = file {
                std::fs::write(fixture.input.join(NETWORK), file).unwrap();
            }
            assert!(fixture.open().is_err(), "{case}");
        }

        let fixture = PublicPublicationFixture::new();
        std::fs::write(fixture.input.join(NETWORK), &chain[0]).unwrap();
        let error = fixture.open().err().unwrap().to_string();
        assert!(error.contains("unadvertised"), "{error}");
    }

    #[test]
    fn signed_capsule_records_are_admitted_only_when_each_matches_its_row() {
        let support = b"public qualified support archive";
        let record = |key: &SigningKey, did: &str, change: Value| {
            let mut payload = json!({"schema":"elastos.capsule.record/v2", "bundle_cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu","name":"home",
                "platform":"*","capsule_version":null,"sha256":digest(support),
                "size":support.len(),"cid":raw_cid(support),"release_path":"home.tar.gz",
                "signer_did":did});
            payload
                .as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            crate::capsule_record::signed_record_v2(key, payload)
        };
        let mut fixture = PublicPublicationFixture::new();
        fixture.release = crate::capsule_record::with_record_fields(
            fixture.release,
            crate::capsule_record::record_release_fields(
                &fixture.key,
                vec![record(&fixture.key, &fixture.did, json!({}))],
            ),
        );
        fixture.write_signed();
        assert_eq!(fixture.open().unwrap().artifacts().len(), 4);

        let (other, _) = generate_keypair();
        let other_did = crate::crypto::encode_signing_key_did(&other);
        let extra = json!({"name":"services","release_path":"services.tar.gz"});
        for (case, records) in [
            (
                "size",
                json!([record(&fixture.key, &fixture.did, json!({"size": 1}))]),
            ),
            (
                "version",
                json!([record(
                    &fixture.key,
                    &fixture.did,
                    json!({"capsule_version": "2"})
                )]),
            ),
            ("signer", json!([record(&other, &other_did, json!({}))])),
            ("missing", json!([])),
            (
                "unused",
                json!([
                    record(&fixture.key, &fixture.did, json!({})),
                    record(&fixture.key, &fixture.did, extra.clone())
                ]),
            ),
        ] {
            fixture.release = crate::capsule_record::with_record_fields(
                fixture.release,
                crate::capsule_record::record_release_fields(
                    &fixture.key,
                    records.as_array().unwrap().clone(),
                ),
            );
            fixture.write_signed();
            assert!(fixture.open().is_err(), "{case}");
        }
        // Records belong at the release top level; platform descriptors stay strict.
        fixture.release = crate::capsule_record::with_record_fields(
            fixture.release,
            crate::capsule_record::record_release_fields(
                &fixture.key,
                vec![record(&fixture.key, &fixture.did, json!({}))],
            ),
        );
        fixture.release["platforms"]["aarch64-darwin"]["capsule_records"] = json!([]);
        fixture.write_signed();
        let error = fixture.open().err().expect("platform records admitted");
        assert!(format!("{error:#}").contains("platform descriptor fields refused"));
    }

    #[test]
    fn held_file_and_directory_fds_defeat_path_replacement() {
        let fixture = PublicPublicationFixture::new();
        let publication = fixture.open().unwrap();
        let binary = fixture.input.join("elastos-aarch64-darwin");
        let expected = publication
            .read_verified_artifact("elastos-aarch64-darwin")
            .unwrap();
        std::fs::rename(&binary, fixture.parent.join("retained-public-binary")).unwrap();
        let marker = fixture.parent.join("marker");
        std::fs::write(&marker, b"different public marker").unwrap();
        symlink(&marker, &binary).unwrap();
        std::fs::rename(&fixture.input, fixture.parent.join("retained-input")).unwrap();
        symlink(&fixture.parent, &fixture.input).unwrap();
        let output = fixture.parent.join("snapshot");
        publication.snapshot_into(&output).unwrap();
        assert_eq!(
            std::fs::read(output.join("artifacts/elastos-aarch64-darwin")).unwrap(),
            expected
        );
    }

    #[test]
    fn next_canary_admits_a_changed_runtime_with_identical_qualified_support() {
        let mut fixture = PublicPublicationFixture::new();
        let first = fixture.open().unwrap();
        let support = first
            .artifacts()
            .iter()
            .filter(|record| record.name != "elastos-aarch64-darwin")
            .cloned()
            .collect::<Vec<_>>();
        let next_binary = b"public next-version Runtime fixture";
        std::fs::write(fixture.input.join("elastos-aarch64-darwin"), next_binary).unwrap();
        fixture.release["version"] = json!("0.7.2");
        fixture.release["prev_release_cid"] = json!(first.release_cid());
        fixture.release["platforms"]["aarch64-darwin"]["binary"] = descriptor(next_binary);
        fixture.write_signed();
        let mut next_head = fixture.head();
        next_head["prev_head_cid"] = json!(raw_cid(first.head_bytes()));
        fixture.write_head(&next_head);
        let next = fixture.open().unwrap();
        assert_eq!(next.version(), "0.7.2");
        assert_eq!(
            next.artifacts()
                .iter()
                .filter(|record| record.name != "elastos-aarch64-darwin")
                .cloned()
                .collect::<Vec<_>>(),
            support
        );
        for record in support {
            assert_eq!(
                next.read_verified_artifact(&record.name).unwrap(),
                first.read_verified_artifact(&record.name).unwrap()
            );
        }
        assert_eq!(next.installer_bytes(), first.installer_bytes());
        assert_eq!(
            next.read_verified_artifact("elastos-aarch64-darwin")
                .unwrap(),
            next_binary
        );
    }

    #[test]
    fn changed_held_inode_refused_and_partial_snapshot_removed() {
        let fixture = PublicPublicationFixture::new();
        let publication = fixture.open().unwrap();
        std::fs::write(fixture.input.join("home.tar.gz"), b"in-place tamper").unwrap();
        assert!(publication.read_verified_artifact("home.tar.gz").is_err());
        let output = fixture.parent.join("snapshot");
        assert!(publication.snapshot_into(&output).is_err());
        assert!(!output.exists());
    }

    #[test]
    fn published_historical_extras_are_unservable() {
        let fixture = PublicPublicationFixture::new();
        let output = fixture.parent.join("published");
        fixture.open().unwrap().snapshot_into(&output).unwrap();
        std::fs::write(
            output.join("artifacts/old-platform"),
            b"historical public bytes",
        )
        .unwrap();
        let publication = Publication::open_published(&output, &fixture.did).unwrap();
        assert!(publication.read_verified_artifact("old-platform").is_err());
        assert!(publication.read_verified_artifact("../install.sh").is_err());
    }

    #[test]
    fn snapshot_existing_symlink_and_inside_input_refused() {
        let fixture = PublicPublicationFixture::new();
        let publication = fixture.open().unwrap();
        let output = fixture.parent.join("existing");
        std::fs::create_dir(&output).unwrap();
        assert!(publication.snapshot_into(&output).is_err());
        symlink(&output, fixture.parent.join("symlink")).unwrap();
        assert!(publication
            .snapshot_into(&fixture.parent.join("symlink"))
            .is_err());
        assert!(publication
            .snapshot_into(&fixture.input.join("inside"))
            .is_err());
        assert!(std::fs::read_dir(output).unwrap().next().is_none());
    }

    #[test]
    fn snapshot_reservation_must_fit_available_bytes() {
        assert!(space_fits(1000, 200, 50));
        assert!(space_fits(1000, 200, 200));
        assert!(!space_fits(1000, 200, 201));
        // Volume size alone never refuses a snapshot that fits.
        assert!(space_fits(1 << 50, 10, 10));
        assert!(!space_fits(1000, 1001, 0));
        assert!(!space_fits(0, 0, 0));
    }
}
