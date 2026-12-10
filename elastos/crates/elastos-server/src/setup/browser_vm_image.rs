//! Receipt-bound image acquisition through the existing first-party installer.
//! This prepares image bytes; Engine host admission still owns launch readiness.

use super::{replace_directory, ComponentsManifest, PlatformInfo};
use anyhow::{bail, ensure, Context};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::collections::VecDeque;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

pub(super) const NAME: &str = "browser-vm-image";
pub(super) const INSTALL_PATH: &str = "browser-vm/image-set";
const RECEIPT: &str = "browser-vm-rootfs-manifest.json";
const MAX_RECEIPT_BYTES: u64 = 1024 * 1024;
const RECEIPT_HASH: &str = ".elastos-image-manifest-sha256";
const SIGNED_IMAGE: &str = ".elastos-signed-image.json";
const FILES: [&str; 4] = [RECEIPT, "rootfs.ext4", "vmlinux", "initrd"];
// An exact stamped size bounds each disk-backed transfer independently of RAM.
const MAX_ARCHIVE_SIZE: u64 = 64 * 1024 * 1024 * 1024;
const IO_CHUNK_SIZE: usize = 64 * 1024;
const STAGING_PREFIX: &str = ".browser-image-stage-";
// Each image-set directory owns its admission budget across releases/platforms.
const VERIFIED_SET_CACHE_LIMIT: usize = 8;
const VERIFIED_SET_TOTAL_CACHE_LIMIT: usize = 32;
// The unpacked set: the 4096 MiB root disk that
// scripts/build/build-browser-vm-rootfs.sh builds, plus kernel, initrd and
// receipts (about 120 MB). A test keeps it above the builder's root disk size.
const UNPACKED_SET_BYTES: u64 = 4352 * 1024 * 1024;
// Unit tests unpack small fixtures, so they do not ask for the full set's room.
const UNPACK_ESTIMATE: u64 = if cfg!(test) { 0 } else { UNPACKED_SET_BYTES };

#[derive(Debug)]
pub(crate) struct BrowserVmImageInvalid(anyhow::Error);

impl BrowserVmImageInvalid {
    pub(crate) fn new(error: anyhow::Error) -> Self {
        Self(error)
    }
}

impl std::fmt::Display for BrowserVmImageInvalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for BrowserVmImageInvalid {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VmImageEntry {
    path: String,
    size: u64,
    sha256: String,
    cid: String,
    kernel: VmImageFile,
    initrd: VmImageFile,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VmImageFile {
    path: String,
    size: u64,
    sha256: String,
}

fn valid_image_file(entry: &VmImageFile, path: &str) -> bool {
    entry.path == path
        && entry.size > 0
        && entry.size <= MAX_ARCHIVE_SIZE
        && entry.sha256.len() == 64
        && entry
            .sha256
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn signed_image(info: &PlatformInfo) -> anyhow::Result<Option<VmImageEntry>> {
    let entry = info.extra.get("vm_image");
    ensure!(
        entry.is_some() || info.cid.is_none(),
        "Browser image has no signed VM image entry"
    );
    let Some(entry) = entry else { return Ok(None) };
    let entry: VmImageEntry = serde_json::from_value(entry.clone())?;
    let cid = cid::Cid::try_from(entry.cid.as_str())?;
    ensure!(
        entry.path == "rootfs.ext4"
            && entry.size > 0
            && entry.size <= MAX_ARCHIVE_SIZE
            && entry.sha256.len() == 64
            && entry
                .sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && cid.codec() == 0x55
            && cid.hash().code() == 0x12
            && cid.hash().digest() == hex::decode(&entry.sha256)?.as_slice()
            && cid.to_string() == entry.cid
            && valid_image_file(&entry.kernel, "vmlinux")
            && valid_image_file(&entry.initrd, "initrd"),
        "Browser signed VM image entry is invalid"
    );
    Ok(Some(entry))
}

fn signed_image_for_home(data: &Path, info: &PlatformInfo) -> anyhow::Result<Option<VmImageEntry>> {
    if !info.extra.contains_key("vm_image") {
        // A source Home explicitly opted into dev mode can retain an older
        // archive pin without a signed image entry. An installed release always
        // uses its signed entry, even if its config still says dev_mode = true.
        ensure!(
            super::source_home_dev_mode(data) && super::installed_release_source(data)?.is_none(),
            "Browser image has no signed VM image entry"
        );
        return Ok(None);
    }
    signed_image(info)
}

fn verify_signed_image(
    bundle: &Path,
    entry: Option<&VmImageEntry>,
    digests: &[String; 3],
) -> anyhow::Result<()> {
    if let Some(entry) = entry {
        for (path, size, hash, digest) in [
            (&entry.path, entry.size, &entry.sha256, &digests[0]),
            (
                &entry.kernel.path,
                entry.kernel.size,
                &entry.kernel.sha256,
                &digests[1],
            ),
            (
                &entry.initrd.path,
                entry.initrd.size,
                &entry.initrd.sha256,
                &digests[2],
            ),
        ] {
            if fs::metadata(bundle.join(path))?.len() != size || digest != hash {
                return Err(BrowserVmImageInvalid::new(anyhow::anyhow!(
                    "Browser extracted image differs from signed VM image entry: {path}"
                ))
                .into());
            }
        }
    }
    Ok(())
}

fn signed_image_receipt(entry: &VmImageEntry) -> Value {
    json!({
        "rootfs_sha256": entry.sha256,
        "kernel_sha256": entry.kernel.sha256,
        "initrd_sha256": entry.initrd.sha256,
    })
}

// Bind verified bytes to metadata, with content checks while timestamps can
// still conceal a same-size rewrite within one filesystem clock tick.
use elastos_common::browser_vm_seed::{BrowserVmSeedIdentity, FileIdentity};

#[derive(Clone, PartialEq, Eq)]
struct VerifiedSetKey {
    paths: [PathBuf; 4],
    platform: String,
    release: String,
    identities: Vec<(FileIdentity, FileIdentity)>,
}

struct VerifiedSet {
    key: VerifiedSetKey,
    verification: Arc<ImageVerification>,
}

#[derive(Clone, Debug)]
struct VerifiedDigests {
    receipt: String,
    artifacts: [String; 3],
    // Advance only after a content check clears the racy window. Keeping the
    // previous observation prevents a concealed write from aging into trust.
    checked_at: Arc<Mutex<std::time::SystemTime>>,
}

#[derive(Default)]
struct ImageVerification {
    // These digests come only from bytes hashed by this Runtime process.
    result: OnceLock<Result<VerifiedDigests, (bool, String)>>,
    changed: Mutex<()>,
    ready: Condvar,
}

impl ImageVerification {
    fn wait(&self, cancelled: Option<&AtomicBool>) -> anyhow::Result<VerifiedDigests> {
        let mut changed = self.changed.lock().unwrap_or_else(|err| err.into_inner());
        loop {
            check_cancelled(cancelled)?;
            if let Some(result) = self.result.get() {
                return result.clone().map_err(|(invalid, message)| {
                    let error = anyhow::Error::msg(message);
                    if invalid {
                        BrowserVmImageInvalid::new(error).into()
                    } else {
                        error
                    }
                });
            }
            changed = self
                .ready
                .wait_timeout(changed, std::time::Duration::from_millis(50))
                .unwrap_or_else(|err| err.into_inner())
                .0;
        }
    }
}

struct VerificationOwner<'a> {
    cache: &'a Mutex<VecDeque<VerifiedSet>>,
    image_set: &'a Path,
    verification: Arc<ImageVerification>,
}

impl VerificationOwner<'_> {
    fn publish(&self, result: Result<VerifiedDigests, (bool, String)>) {
        {
            let _changed = self
                .verification
                .changed
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            let _ = self.verification.result.set(result);
        }
        let mut cache = self.cache.lock().unwrap_or_else(|err| err.into_inner());
        cache.retain(|entry| !entry.verification.result.get().is_some_and(Result::is_err));
        while cache
            .iter()
            .filter(|entry| {
                entry.key.paths[0].parent() == Some(self.image_set)
                    && entry.verification.result.get().is_some()
            })
            .count()
            > VERIFIED_SET_CACHE_LIMIT
        {
            let oldest = cache
                .iter()
                .position(|entry| {
                    entry.key.paths[0].parent() == Some(self.image_set)
                        && entry.verification.result.get().is_some()
                })
                .unwrap();
            cache.remove(oldest);
        }
        drop(cache);
        self.verification.ready.notify_all();
    }
}

impl Drop for VerificationOwner<'_> {
    fn drop(&mut self) {
        if self.verification.result.get().is_none() {
            self.publish(Err((
                false,
                "Browser image not verified: verification worker stopped; retry Browser open"
                    .into(),
            )));
        }
    }
}

fn verified_sets() -> &'static Mutex<VecDeque<VerifiedSet>> {
    static CACHE: OnceLock<Mutex<VecDeque<VerifiedSet>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::new()))
}

/// Capture only identities whose bytes this process admitted. Alias links may
/// select the verified target; changed target bytes require another admission.
pub(crate) fn verified_seed_identity(
    rootfs: &Path,
    platform: &str,
) -> anyhow::Result<BrowserVmSeedIdentity> {
    verified_seed_identity_in(verified_sets(), rootfs, platform)
}

fn verified_seed_identity_in(
    cache: &Mutex<VecDeque<VerifiedSet>>,
    rootfs: &Path,
    platform: &str,
) -> anyhow::Result<BrowserVmSeedIdentity> {
    let mut identity = BrowserVmSeedIdentity::read_metadata(rootfs)?;
    let entries = cache
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .iter()
        .filter_map(|entry| {
            let digests = entry.verification.result.get()?.as_ref().ok()?;
            Some((entry.key.clone(), digests.clone()))
        })
        .collect::<Vec<_>>();
    let (_, digests) = entries
        .iter()
        .find(|(key, digests)| {
            key.platform == platform
                && key.identities[1].1 == identity.target
                && set_matches_identities(&key.paths, &key.identities, digests, None)
                    .unwrap_or(false)
        })
        .context("Browser rootfs seed has no current Runtime admission; retry Browser open")?;
    if identity.target.is_racily_fresh(
        *digests
            .checked_at
            .lock()
            .unwrap_or_else(|err| err.into_inner()),
    ) || identity
        .target
        .is_racily_fresh(std::time::SystemTime::now())
    {
        identity = identity.with_target_sha256(digests.artifacts[0].clone());
    }
    Ok(identity)
}

fn image_identities(paths: &[PathBuf; 4]) -> anyhow::Result<Vec<(FileIdentity, FileIdentity)>> {
    paths
        .iter()
        .map(|path| {
            let target = fs::metadata(path)?;
            ensure!(
                target.is_file(),
                "Browser image artifact must be a regular file"
            );
            Ok((
                FileIdentity::from_metadata(&fs::symlink_metadata(path)?),
                FileIdentity::from_metadata(&target),
            ))
        })
        .collect()
}

fn set_matches_identities(
    paths: &[PathBuf; 4],
    expected: &[(FileIdentity, FileIdentity)],
    digests: &VerifiedDigests,
    cancelled: Option<&AtomicBool>,
) -> anyhow::Result<bool> {
    set_matches_identities_at(
        paths,
        expected,
        digests,
        cancelled,
        std::time::SystemTime::now(),
    )
}

fn set_matches_identities_at(
    paths: &[PathBuf; 4],
    expected: &[(FileIdentity, FileIdentity)],
    digests: &VerifiedDigests,
    cancelled: Option<&AtomicBool>,
    now: std::time::SystemTime,
) -> anyhow::Result<bool> {
    let mut checked_at = digests
        .checked_at
        .lock()
        .unwrap_or_else(|err| err.into_inner());
    if image_identities(paths)? != expected {
        return Ok(false);
    }
    let mut hashed = false;
    for (index, (path, (_, target))) in paths.iter().zip(expected).enumerate() {
        if target.is_racily_fresh(*checked_at) || target.is_racily_fresh(now) {
            let mut file = fs::File::open(path)?;
            if FileIdentity::from_metadata(&file.metadata()?) != *target {
                return Ok(false);
            }
            let digest = if index == 0 {
                if target.byte_len() > MAX_RECEIPT_BYTES {
                    return Ok(false);
                }
                hash_reader(&mut (&mut file).take(MAX_RECEIPT_BYTES + 1), cancelled)?
            } else {
                hash_reader(&mut file, cancelled)?
            };
            let wanted = if index == 0 {
                &digests.receipt
            } else {
                &digests.artifacts[index - 1]
            };
            if &digest != wanted || FileIdentity::from_metadata(&file.metadata()?) != *target {
                return Ok(false);
            }
            hashed = true;
        }
    }
    if hashed && image_identities(paths)? != expected {
        return Ok(false);
    }
    *checked_at = now;
    Ok(true)
}

fn verify_cached_payload(
    paths: &[PathBuf; 4],
    platform: &str,
    release: &str,
    cancelled: Option<&AtomicBool>,
    verify: impl FnOnce() -> anyhow::Result<VerifiedDigests>,
) -> anyhow::Result<[String; 3]> {
    verify_cached_payload_in_with_cancel(
        verified_sets(),
        paths,
        platform,
        release,
        cancelled,
        verify,
    )
}

#[cfg(test)]
fn verify_cached_payload_in(
    cache: &Mutex<VecDeque<VerifiedSet>>,
    paths: &[PathBuf; 4],
    platform: &str,
    release: &str,
    verify: impl FnOnce() -> anyhow::Result<VerifiedDigests>,
) -> anyhow::Result<[String; 3]> {
    verify_cached_payload_in_with_cancel(cache, paths, platform, release, None, verify)
}

fn verify_cached_payload_in_with_cancel(
    cache: &Mutex<VecDeque<VerifiedSet>>,
    paths: &[PathBuf; 4],
    platform: &str,
    release: &str,
    cancelled: Option<&AtomicBool>,
    verify: impl FnOnce() -> anyhow::Result<VerifiedDigests>,
) -> anyhow::Result<[String; 3]> {
    check_cancelled(cancelled)?;
    let image_set = paths[0]
        .parent()
        .context("Browser image set directory required")?;
    let mut selected = None;
    // A completed stale entry can be replaced once. An in-flight mutation
    // fails its admission rather than passing the same work to another owner.
    for _ in 0..2 {
        let key = VerifiedSetKey {
            paths: paths.clone(),
            platform: platform.to_owned(),
            release: release.to_owned(),
            identities: image_identities(paths)?,
        };
        // The process cache lock protects memory operations only.
        let (verification, owner, completed) = {
            let mut cache = cache.lock().unwrap_or_else(|err| err.into_inner());
            if let Some(entry) = cache.iter().find(|entry| entry.key == key) {
                (
                    entry.verification.clone(),
                    false,
                    entry.verification.result.get().is_some(),
                )
            } else {
                cache.retain(|entry| {
                    entry.key.paths != key.paths || entry.verification.result.get().is_none()
                });
                let verification = Arc::new(ImageVerification::default());
                cache.push_back(VerifiedSet {
                    key: key.clone(),
                    verification: verification.clone(),
                });
                while cache.len() > VERIFIED_SET_TOTAL_CACHE_LIMIT {
                    cache.pop_front();
                }
                (verification, true, false)
            }
        };
        if owner {
            selected = Some((key, verification));
            break;
        }
        let digests = verification.wait(cancelled)?;
        if set_matches_identities(paths, &key.identities, &digests, cancelled)? {
            return Ok(digests.artifacts);
        }
        if completed {
            cache
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .retain(|entry| !Arc::ptr_eq(&entry.verification, &verification));
            continue;
        }
        bail!("Browser image set changed during verification; retry preparation");
    }
    let (key, verification) =
        selected.context("Browser image set changed during verification; retry preparation")?;
    let owner = VerificationOwner {
        cache,
        image_set,
        verification,
    };
    let checked = (|| -> anyhow::Result<VerifiedDigests> {
        let digests = verify()?;
        check_cancelled(cancelled)?;
        // Replacement during verification fails this admission and invalidates
        // any earlier successful entry before another caller can use it.
        ensure!(
            set_matches_identities(paths, &key.identities, &digests, cancelled)?,
            "Browser image set changed during verification; retry preparation"
        );
        Ok(digests)
    })();
    owner.publish(checked.as_ref().map(Clone::clone).map_err(|err| {
        (
            err.downcast_ref::<BrowserVmImageInvalid>().is_some(),
            format!("Browser image not verified: {err}"),
        )
    }));
    checked.map(|digests| digests.artifacts)
}

/// A Home owns this read-only warmup until gateway shutdown. It uses a dedicated
/// thread so Linux per-thread scheduling changes stay off Tokio's blocking pool.
pub(crate) struct BackgroundVerification {
    cancelled: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl BackgroundVerification {
    fn spawn(
        platform: String,
        verify: impl FnOnce(&AtomicBool) -> anyhow::Result<()> + Send + 'static,
    ) -> std::io::Result<Self> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let worker = std::thread::Builder::new()
            .name("browser-image-verification".into())
            .spawn(move || {
                let result = lower_background_priority(&platform).and_then(|()| verify(&flag));
                if let Err(error) = result {
                    if !flag.load(Ordering::Acquire) {
                        tracing::warn!(%error, "Browser startup image verification failed; open will verify or prepare the image");
                    }
                }
            })?;
        Ok(Self {
            cancelled,
            worker: Some(worker),
        })
    }

    pub(crate) async fn shutdown(mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = tokio::task::spawn_blocking(move || worker.join()).await;
        }
    }
}

impl Drop for BackgroundVerification {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

fn lower_background_priority(platform: &str) -> anyhow::Result<()> {
    if platform.starts_with("linux-") {
        #[cfg(target_os = "linux")]
        {
            // Linux pid 0 here names the calling thread. Idle I/O and nice 19
            // let foreground Home work run first, without requiring privilege.
            let io = unsafe { libc::syscall(libc::SYS_ioprio_set, 1, 0, 3 << 13) };
            let cpu = unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 19) };
            ensure!(
                io == 0 && cpu == 0,
                "Browser background priority could not be set: {}",
                std::io::Error::last_os_error()
            );
        }
    }
    Ok(())
}

/// Hash existing local Engine artifacts at Home start. Acquisition stays with
/// an explicit Browser open; source Homes and released Homes share this cache.
pub(crate) fn start_background_verification(
    data: &Path,
    platform: &str,
) -> Option<BackgroundVerification> {
    if !super::browser_config::local_vm_configured(data, platform).unwrap_or(false)
        || !aliases(platform)
            .iter()
            .find(|(_, file)| *file == "rootfs.ext4")
            .is_some_and(|(alias, file)| {
                data.join(INSTALL_PATH).join(file).is_file() || data.join(alias).is_file()
            })
    {
        return None;
    }
    let data = data.to_path_buf();
    let platform = platform.to_owned();
    let result = BackgroundVerification::spawn(platform.clone(), move |cancelled| {
        let manifest_path = data.join("components.json");
        if manifest_path.exists() {
            let manifest = super::load_manifest_from_path(&manifest_path)?;
            if manifest.external.contains_key(NAME) {
                let info = component_info(&manifest, &platform)?;
                return verify_installed_with_cancel(&data, info, &platform, Some(cancelled));
            }
        }
        verify_legacy_with_cancel(&data, &platform, Some(cancelled))
    });
    match result {
        Ok(worker) => Some(worker),
        Err(error) => {
            tracing::warn!(%error, "Browser startup image verification could not start");
            None
        }
    }
}

fn guest_platform(platform: &str) -> anyhow::Result<&str> {
    match platform {
        "darwin-arm64" | "linux-arm64" => Ok("linux-arm64"),
        "linux-amd64" => Ok("linux-amd64"),
        _ => bail!("Browser local Engine image acquisition is unsupported for {platform}"),
    }
}

pub(super) fn component_info<'a>(
    manifest: &'a ComponentsManifest,
    platform: &str,
) -> anyhow::Result<&'a PlatformInfo> {
    guest_platform(platform)?;
    let component = manifest.external.get(NAME).context(
        "Browser image release package is unavailable; install a release with a Browser local Engine image package or select an approved remote Engine",
    )?;
    // Images require an exact host row. A universal capsule row cannot certify an Engine host.
    let info = component
        .platforms
        .get(platform)
        .with_context(|| format!("Browser image release package is unavailable for {platform}"))?;
    ensure!(
        super::resolve_install_path(component, Some(info)) == Some(INSTALL_PATH),
        "Browser image package must install to {INSTALL_PATH}"
    );
    validate_info(info)?;
    if info.extra.contains_key("vm_image") {
        signed_image(info)?;
    }
    Ok(info)
}

fn validate_info(info: &PlatformInfo) -> anyhow::Result<()> {
    ensure!(
        info.install_path.as_deref() == Some(INSTALL_PATH)
            && info.extract_path.as_deref() == Some(NAME)
            && info.strategy.as_deref() == Some(NAME)
            && info.binary_path.is_none()
            && info.source.is_none(),
        "Browser image package requires its atomic image-set layout and strategy"
    );
    let path = info
        .release_path
        .as_deref()
        .context("Browser image package requires a trusted-source release_path")?;
    ensure!(
        path.ends_with(".tar.gz")
            && Path::new(path)
                .components()
                .all(|p| matches!(p, std::path::Component::Normal(_))),
        "Browser image release_path must be a relative tar.gz artifact path"
    );
    let checksum = info.checksum.as_deref().unwrap_or_default();
    let digest = checksum.strip_prefix("sha256:").unwrap_or_default();
    ensure!(
        digest.len() == 64
            && digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "Browser image release package requires a stamped lowercase SHA-256 checksum"
    );
    ensure!(
        info.size.is_some_and(|size| size > 0),
        "Browser image release package requires its archive size"
    );
    ensure!(
        info.size.is_some_and(|size| size <= MAX_ARCHIVE_SIZE),
        "Browser image archive exceeds the 64 GiB package bound"
    );
    Ok(())
}

fn aliases(platform: &str) -> Vec<(&'static str, &'static str)> {
    vec![
        ("browser-vm/rootfs.ext4", "rootfs.ext4"),
        ("browser-vm/browser-vm-rootfs-manifest.json", RECEIPT),
        (
            if platform == "darwin-arm64" {
                "bin/vmlinux"
            } else {
                "browser-vm/vmlinux"
            },
            "vmlinux",
        ),
        (
            if platform == "darwin-arm64" {
                "bin/initrd"
            } else {
                "browser-vm/initrd"
            },
            "initrd",
        ),
    ]
}

fn check_aliases(data: &Path, platform: &str, require: bool) -> anyhow::Result<()> {
    for (alias, file) in aliases(platform) {
        let path = data.join(alias);
        match fs::symlink_metadata(&path) {
            Ok(meta) => ensure!(
                meta.file_type().is_symlink() && fs::read_link(&path)? == data.join(INSTALL_PATH).join(file),
                "Browser image path {} belongs to another installation; preserve it and use the release migration procedure", path.display()
            ),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound && !require => {},
            Err(err) => return Err(err).with_context(|| format!("Browser image path {} requires repair", path.display())),
        }
    }
    Ok(())
}

pub(super) fn validate_request(
    data: &Path,
    info: &PlatformInfo,
    dest: &Path,
    platform: &str,
) -> anyhow::Result<()> {
    guest_platform(platform)?;
    validate_info(info)?;
    signed_image_for_home(data, info)?;
    ensure!(
        data.is_absolute() && dest == data.join(INSTALL_PATH),
        "Browser image destination must be the Runtime image-set directory"
    );
    for directory in [
        data.to_path_buf(),
        data.join("browser-vm"),
        data.join("bin"),
        dest.to_path_buf(),
    ] {
        match fs::symlink_metadata(&directory) {
            Ok(meta) => ensure!(
                meta.file_type().is_dir(),
                "Browser image directory must be a regular directory: {}",
                directory.display()
            ),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
    }
    check_aliases(data, platform, false)
}

fn verify_payload_with_cancel(
    bundle: &Path,
    platform: &str,
    cancelled: Option<&AtomicBool>,
) -> anyhow::Result<VerifiedDigests> {
    for name in FILES {
        ensure!(
            fs::symlink_metadata(bundle.join(name))?
                .file_type()
                .is_file(),
            "Browser image package {name} must be a regular file"
        );
    }
    verify_payload_paths_with_cancel(&FILES.map(|name| bundle.join(name)), platform, cancelled)
}

pub(super) fn verify_legacy_or_missing_release(data: &Path, platform: &str) -> anyhow::Result<()> {
    verify_legacy_with_cancel(data, platform, None)
}

fn verify_legacy_with_cancel(
    data: &Path,
    platform: &str,
    cancelled: Option<&AtomicBool>,
) -> anyhow::Result<()> {
    guest_platform(platform)?;
    // Existing source-home installations own these paths. Verify their bytes and
    // receipt in place; setup acquisition neither copies nor rewrites them.
    let image_aliases = aliases(platform);
    let mut kernel = data.join(image_aliases[2].0);
    if platform.starts_with("linux-")
        && matches!(fs::symlink_metadata(&kernel), Err(err) if err.kind() == std::io::ErrorKind::NotFound)
    {
        // Source Home staged the guest kernel here before release image aliases.
        // The receipt must still bind its bytes; an existing Browser alias wins,
        // including a broken or corrupt alias that requires repair.
        kernel = data.join("bin/vmlinux");
    }
    let paths = [
        data.join(image_aliases[1].0),
        data.join(image_aliases[0].0),
        kernel,
        data.join(image_aliases[3].0),
    ];
    verify_cached_payload(&paths, platform, "legacy", cancelled, || verify_payload_paths_with_cancel(&paths, platform, cancelled))
        .map(|_| ())
        .map_err(|err| anyhow::anyhow!("Browser image release package metadata is unavailable and the installed image set requires preparation ({err}); install a release with browser-vm-image metadata or select an approved remote Engine"))
}

#[cfg(test)]
fn verify_payload_paths(paths: &[PathBuf; 4], platform: &str) -> anyhow::Result<VerifiedDigests> {
    verify_payload_paths_with_cancel(paths, platform, None)
}

fn verify_payload_paths_with_cancel(
    paths: &[PathBuf; 4],
    platform: &str,
    cancelled: Option<&AtomicBool>,
) -> anyhow::Result<VerifiedDigests> {
    check_cancelled(cancelled)?;
    let observed_at = std::time::SystemTime::now();
    let identities = image_identities(paths)?;
    let target = guest_platform(platform)?;
    let receipt_path = &paths[0];
    ensure!(
        fs::metadata(receipt_path)?.file_type().is_file()
            && fs::metadata(receipt_path)?.len() <= MAX_RECEIPT_BYTES,
        "Browser image receipt must be a regular file of at most 1 MiB"
    );
    let mut receipt_bytes = Vec::new();
    fs::File::open(receipt_path)?
        .take(MAX_RECEIPT_BYTES + 1)
        .read_to_end(&mut receipt_bytes)?;
    ensure!(
        receipt_bytes.len() as u64 <= MAX_RECEIPT_BYTES,
        "Browser image receipt must be a regular file of at most 1 MiB"
    );
    let receipt_digest = hex::encode(Sha256::digest(&receipt_bytes));
    let receipt: Value = serde_json::from_slice(&receipt_bytes)?;
    ensure!(
        receipt["schema"] == "elastos.browser.vm-rootfs-build/v1" && receipt["ok"] == true,
        "Browser image build receipt is invalid"
    );
    ensure!(
        receipt["target_platform"] == target,
        "Browser image architecture does not match {platform}"
    );
    let mut digests = Vec::with_capacity(3);
    for (path, name, entry) in [
        (&paths[1], "rootfs.ext4", &receipt),
        (&paths[2], "vmlinux", &receipt["kernel"]),
        (&paths[3], "initrd", &receipt["initrd"]),
    ] {
        let meta =
            fs::metadata(path).with_context(|| format!("Browser image set is missing {name}"))?;
        let hash = entry["sha256"].as_str().unwrap_or_default();
        ensure!(
            meta.file_type().is_file()
                && meta.len() > 0
                && entry["size"].as_u64() == Some(meta.len()),
            "Browser image {name} size or file type is invalid"
        );
        let digest = hash_reader(&mut fs::File::open(path)?, cancelled)?;
        ensure!(
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                && digest == hash,
            "Browser image {name} checksum mismatch"
        );
        digests.push(digest);
    }
    let preflight = &receipt["preflight"];
    ensure!(
        preflight["ok"] == true && preflight["audio_default_ready"] == true,
        "Browser image preflight must verify media and audio dependencies"
    );
    for key in ["missing", "manifest_errors", "script_errors"] {
        ensure!(
            preflight[key].as_array().is_some_and(Vec::is_empty),
            "Browser image preflight {key} must be empty"
        );
    }
    for (group, required) in [
        ("required", "manifest init native_proxy runtime_relay guest_control_bridge control_service selkies_start node chromium xvfb python3 gst_inspect"),
        ("optional_audio", "pipewire pipewire_pulse wireplumber pw_cli"),
    ] {
        for name in required.split_whitespace() {
            ensure!(preflight[group][name]["ok"] == true, "Browser image preflight requires {name}");
        }
    }
    let contract = &preflight["manifest"];
    let expected = json!({"schema":"elastos.browser.vm-target/v1", "engine":"chromium_microvm", "network_mode":"runtime_net_only", "direct_network":false, "wallet_injection":false, "media_transport":"runtime_relay", "display_mode":"webrtc_remote_display", "guarantee_level":"mechanism_microvm", "control_transport":"vsock_relay", "control_port":19092});
    for (key, value) in expected.as_object().unwrap() {
        ensure!(
            contract[key] == *value,
            "Browser image contract {key} is incompatible"
        );
    }
    ensure!(
        matches!(
            contract["runtime_exit_transport"].as_str(),
            Some("carrier_stream" | "vsock_relay")
        ) && matches!(
            contract["display_backend"].as_str(),
            Some("vm_selkies_gstreamer_webrtc" | "vm_native_webrtc")
        ),
        "Browser image transport contract is incompatible"
    );
    let digests = VerifiedDigests {
        receipt: receipt_digest,
        artifacts: digests.try_into().unwrap(),
        checked_at: Arc::new(Mutex::new(observed_at)),
    };
    ensure!(
        set_matches_identities(paths, &identities, &digests, cancelled)?,
        "Browser image set changed during verification; retry preparation"
    );
    check_cancelled(cancelled)?;
    Ok(digests)
}

pub(super) fn verify_installed(
    data: &Path,
    info: &PlatformInfo,
    platform: &str,
) -> anyhow::Result<()> {
    verify_installed_with_cancel(data, info, platform, None)
}

fn verify_installed_with_cancel(
    data: &Path,
    info: &PlatformInfo,
    platform: &str,
    cancelled: Option<&AtomicBool>,
) -> anyhow::Result<()> {
    let dest = data.join(INSTALL_PATH);
    validate_request(data, info, &dest, platform)?;
    check_aliases(data, platform, true)?;
    let signed = signed_image_for_home(data, info)?;
    if signed.is_none() {
        ensure!(
            super::extracted_bundle_cache_stale_reason(&dest, info).is_none(),
            "Browser image archive identity is stale"
        );
    }
    ensure!(
        fs::read_to_string(dest.join(RECEIPT_HASH))?.trim()
            == super::compute_sha256_checksum(&dest.join(RECEIPT))?,
        "Browser image receipt identity is stale"
    );
    if let Some(entry) = signed.as_ref() {
        let receipt = dest.join(SIGNED_IMAGE);
        let recorded: Value = serde_json::from_slice(
            &fs::read(&receipt)
                .with_context(|| {
                    format!(
                        "Browser signed image receipt is unavailable: {}",
                        receipt.display()
                    )
                })
                .map_err(BrowserVmImageInvalid::new)?,
        )
        .context("Browser signed image receipt is malformed")
        .map_err(BrowserVmImageInvalid::new)?;
        ensure!(
            recorded == signed_image_receipt(entry),
            "Browser signed image installation receipt differs from signed image"
        );
    }
    let paths = FILES.map(|name| dest.join(name));
    let digests = verify_cached_payload(
        &paths,
        platform,
        &serde_json::to_string(info)?,
        cancelled,
        || {
            let digests = verify_payload_with_cancel(&dest, platform, cancelled)?;
            verify_signed_image(&dest, signed.as_ref(), &digests.artifacts)?;
            Ok(digests)
        },
    )?;
    verify_signed_image(&dest, signed.as_ref(), &digests)?;
    Ok(())
}

fn check_cancelled(cancelled: Option<&AtomicBool>) -> anyhow::Result<()> {
    ensure!(
        !cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)),
        "Browser image preparation cancelled (previous set preserved)"
    );
    Ok(())
}

fn hash_reader(reader: &mut impl Read, cancelled: Option<&AtomicBool>) -> anyhow::Result<String> {
    let mut hash = Sha256::new();
    let mut chunk = [0u8; IO_CHUNK_SIZE];
    loop {
        check_cancelled(cancelled)?;
        let count = reader.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        hash.update(&chunk[..count]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

// Dropping the async preparation cancels its blocking reader before commit.
// The anonymous download file and TempDir stages clean up when their owners exit.
#[derive(Default)]
struct PreparationCancellation(Arc<AtomicBool>);

impl Drop for PreparationCancellation {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

struct CancellableReader<'a, R> {
    reader: R,
    cancelled: &'a AtomicBool,
}

impl<R: Read> Read for CancellableReader<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(std::io::Error::other("Browser image preparation cancelled"));
        }
        self.reader.read(buffer)
    }
}

pub(super) async fn install_via_carrier(
    data: &Path,
    row: &crate::capsule_record::AdmittedRow,
    dest: &Path,
    platform: &str,
    context: super::FirstPartyCarrierContext,
) -> anyhow::Result<()> {
    let info = row.info();
    validate_request(data, info, dest, platform)?;
    let bind_addr = super::first_party_carrier_bind_addr(data, context)?;
    let source = crate::sources::load_trusted_sources(data)?
        .default_source()
        .cloned()
        .ok_or_else(super::missing_trusted_source_error)?;
    let parent = dest.parent().unwrap();
    require_space(dest, info)?;
    let size = info.size.unwrap();
    let cancellation = PreparationCancellation::default();
    // tempfile creates an unlinked/private file on supported Unix Engine hosts.
    // Process exit or cancellation cannot leave a partial archive pathname.
    let temporary = tempfile::tempfile_in(parent)?;
    let mut download = tokio::fs::File::from_std(temporary);
    let mut checkpoint = 0;
    let mut displayed = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let mut progress = |received: u64, total: u64| -> anyhow::Result<()> {
        check_cancelled(Some(&cancellation.0))?;
        if received == 0
            || received == total
            || displayed.elapsed() >= std::time::Duration::from_secs(1)
        {
            eprint!(
                "\rBrowser image: {} / {} MiB ({}%)",
                received / (1024 * 1024),
                total / (1024 * 1024),
                received.saturating_mul(100) / total.max(1)
            );
            if received == total {
                eprintln!();
                eprintln!("Checking and unpacking the Browser image...");
            }
            displayed = std::time::Instant::now();
        }
        if received == 0
            || received == total
            || received.saturating_sub(checkpoint) >= 16 * 1024 * 1024
        {
            // The rest of the download and the unpacked set still need room.
            check_disk_space(
                parent,
                total
                    .saturating_sub(received)
                    .saturating_add(UNPACK_ESTIMATE),
            )?;
            checkpoint = received;
            // Debug: an INFO line here would cut through the progress line above.
            tracing::debug!(
                component = NAME,
                phase = "downloading",
                bytes_received = received,
                total_bytes = total,
                "Browser image preparation"
            );
        }
        Ok(())
    };
    // The download fails only when no bytes arrive for 30 s (each Carrier
    // read/write has that idle limit); progress keeps it alive.
    crate::carrier::fetch_file_from_trusted_source_to_bound(
        &source,
        info.release_path.as_deref().unwrap(),
        &mut download,
        size,
        &mut progress,
        bind_addr,
    )
    .await
    .context("Browser image download failed (previous set preserved)")?;
    tokio::time::timeout(std::time::Duration::from_secs(30), download.sync_all())
        .await
        .context("Browser image download sync deadline")??;
    let file = download.into_std().await;
    let data = data.to_path_buf();
    let info = info.clone();
    let platform = platform.to_owned();
    let cancelled = cancellation.0.clone();
    tokio::task::spawn_blocking(move || {
        install_archive_reader(&data, file, &info, &platform, &cancelled)
    })
    .await?
    .map_err(|error| BrowserVmImageInvalid::new(error).into())
}

#[cfg(test)]
fn install_archive(
    data: &Path,
    bytes: &[u8],
    info: &PlatformInfo,
    platform: &str,
) -> anyhow::Result<()> {
    install_archive_reader(
        data,
        std::io::Cursor::new(bytes),
        info,
        platform,
        &AtomicBool::new(false),
    )
}

fn install_archive_reader(
    data: &Path,
    mut reader: impl Read + Seek,
    info: &PlatformInfo,
    platform: &str,
    cancelled: &AtomicBool,
) -> anyhow::Result<()> {
    let dest = data.join(INSTALL_PATH);
    validate_request(data, info, &dest, platform)?;
    check_cancelled(Some(cancelled))?;
    ensure!(
        info.size == Some(reader.seek(SeekFrom::End(0))?),
        "Browser image archive is incomplete: size mismatch"
    );
    reader.rewind()?;
    tracing::debug!(
        component = NAME,
        phase = "verifying",
        "Browser image preparation"
    );
    ensure!(
        info.checksum.as_deref()
            == Some(&format!(
                "sha256:{}",
                hash_reader(&mut reader, Some(cancelled))?
            )),
        "Browser image archive checksum mismatch (previous set preserved)"
    );
    reader.rewind()?;
    let parent = dest.parent().unwrap();
    fs::create_dir_all(parent)?;
    let _install_lock = lock_installation(parent)?;
    validate_request(data, info, &dest, platform)?;
    remove_abandoned_stages(parent)?;
    // Same-volume staging allows a single rename/exchange at the commit point.
    let staging = tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(parent)?;
    let bundle = staging.path().join(NAME);
    fs::create_dir(&bundle)?;
    let reader = CancellableReader { reader, cancelled };
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(reader));
    tracing::debug!(
        component = NAME,
        phase = "installing",
        "Browser image preparation"
    );
    let mut found = BTreeSet::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        if path == Path::new(NAME) && entry.header().entry_type().is_dir() {
            continue;
        }
        let name = path
            .strip_prefix(NAME)?
            .to_str()
            .context("Browser image archive path is not UTF-8")?;
        ensure!(
            FILES.contains(&name)
                && entry.header().entry_type().is_file()
                && found.insert(name.to_owned()),
            "Browser image archive contains an unexpected, duplicate or linked file: {}",
            path.display()
        );
        ensure!(
            entry.size() > 0
                && entry.size()
                    <= if name == RECEIPT {
                        1024 * 1024
                    } else {
                        64 * 1024 * 1024 * 1024
                    },
            "Browser image archive file size is outside the package bound"
        );
        check_disk_space(&bundle, entry.size())?;
        entry.unpack(bundle.join(name))?;
    }
    // Read the gzip trailer too; tar iteration stops at its end-of-archive blocks.
    std::io::copy(&mut archive.into_inner(), &mut std::io::sink())?;
    ensure!(
        found.len() == FILES.len(),
        "Browser image archive is missing a required image-set file"
    );
    let identities = image_identities(&FILES.map(|name| bundle.join(name)))?;
    let digests = verify_payload_with_cancel(&bundle, platform, Some(cancelled))?;
    let signed = signed_image_for_home(data, info)?;
    verify_signed_image(&bundle, signed.as_ref(), &digests.artifacts)?;
    if let Some(entry) = signed.as_ref() {
        fs::write(
            bundle.join(SIGNED_IMAGE),
            serde_json::to_vec(&signed_image_receipt(entry))?,
        )?;
    }
    super::write_platform_cache_metadata(info, &bundle)?;
    fs::write(
        bundle.join(RECEIPT_HASH),
        super::compute_sha256_checksum(&bundle.join(RECEIPT))?,
    )?;
    for file in fs::read_dir(&bundle)? {
        fs::File::open(file?.path())?.sync_all()?;
    }
    let mut created = Vec::<PathBuf>::new();
    let outcome = (|| {
        check_cancelled(Some(cancelled))?;
        check_aliases(data, platform, false)?;
        for (alias, file) in aliases(platform) {
            let alias = data.join(alias);
            if fs::symlink_metadata(&alias).is_ok() {
                continue;
            }
            fs::create_dir_all(alias.parent().unwrap())?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(dest.join(file), &alias)?;
            #[cfg(not(unix))]
            bail!("Browser image acquisition requires a supported Unix Engine host");
            created.push(alias);
        }
        check_cancelled(Some(cancelled))?;
        replace_directory(&bundle, &dest)
    })();
    if outcome.is_err() {
        for path in created.iter().rev() {
            let _ = fs::remove_file(path);
        }
    }
    // TempDir removes the old set after exchange, or failed staging before it.
    outcome?;
    check_aliases(data, platform, true)?;
    let paths = FILES.map(|name| dest.join(name));
    // The rename preserves the verified files. Admit their installed paths
    // using those hashes only while their identities still match staging.
    // Cancellation ends at the atomic commit above; a committed set is complete.
    verify_cached_payload(
        &paths,
        platform,
        &serde_json::to_string(info)?,
        None,
        || {
            ensure!(
                image_identities(&paths)? == identities,
                "Browser image set changed during installation; retry preparation"
            );
            Ok(digests)
        },
    )
    .map(|_| ())
}

fn lock_installation(parent: &Path) -> anyhow::Result<crate::host_lock::FileLock> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(parent.join(".browser-image-install.lock"))?;
        ensure!(
            file.metadata()?.is_file(),
            "Browser image install lock must be a regular file"
        );
        crate::host_lock::FileLock::exclusive(file).context("Browser image install lock failed")
    }
    #[cfg(not(unix))]
    bail!("Browser image installation requires a supported Unix host")
}

/// Before the first byte is fetched, the download and the unpacked set must
/// both fit with the shared reserve kept free. Otherwise one sentence names the
/// space needed, instead of a refusal after the whole download.
pub(super) fn require_space(dest: &Path, info: &PlatformInfo) -> anyhow::Result<()> {
    require_space_measured(dest, info, UNPACK_ESTIMATE, available_space)
}

fn require_space_measured(
    dest: &Path,
    info: &PlatformInfo,
    unpacked: u64,
    available: impl FnOnce(&Path) -> anyhow::Result<u64>,
) -> anyhow::Result<()> {
    let parent = dest
        .parent()
        .context("Browser image install path has no parent")?;
    fs::create_dir_all(parent)?;
    // An unpack stopped by Ctrl+C or a crash leaves its stage behind; it must
    // not count against the space a retry needs.
    {
        let _install_lock = lock_installation(parent)?;
        remove_abandoned_stages(parent)?;
    }
    image_space(available(parent)?, info.size.unwrap_or_default(), unpacked)
}

/// A process interruption releases the install lock. With that lock held, the
/// next install discards only this installer's abandoned stage directories.
fn remove_abandoned_stages(parent: &Path) -> anyhow::Result<()> {
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(STAGING_PREFIX)
            && entry.file_type()?.is_dir()
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

fn image_space(available: u64, archive: u64, unpacked: u64) -> anyhow::Result<()> {
    let needed = archive.saturating_add(unpacked);
    if elastos_common::require_free_space(u128::from(available), u128::from(needed)).is_err() {
        bail!(
            "the Browser Engine image needs {} of free disk space to download and unpack, and {} is free",
            super::progress::format_size(
                needed.saturating_add(elastos_common::FREE_SPACE_RESERVE_BYTES)
            ),
            super::progress::format_size(available)
        );
    }
    Ok(())
}

/// Cheap check for setup's download summary: the installed set's receipts name
/// this release row. `verify_installed` still hashes the files before use.
pub(super) fn receipts_match(data: &Path, info: &PlatformInfo) -> bool {
    let dest = data.join(INSTALL_PATH);
    let identity_matches = match signed_image_for_home(data, info) {
        Ok(Some(entry)) => fs::read(dest.join(SIGNED_IMAGE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .is_some_and(|receipt| receipt == signed_image_receipt(&entry)),
        Ok(None) => super::extracted_bundle_cache_stale_reason(&dest, info).is_none(),
        Err(_) => false,
    };
    identity_matches
        && fs::read_to_string(dest.join(RECEIPT_HASH))
            .ok()
            .zip(super::compute_sha256_checksum(&dest.join(RECEIPT)).ok())
            .is_some_and(|(recorded, current)| recorded.trim() == current)
}

fn check_disk_space(path: &Path, needed: u64) -> anyhow::Result<()> {
    Ok(elastos_common::require_free_space(
        u128::from(available_space(path)?),
        u128::from(needed),
    )?)
}

fn available_space(path: &Path) -> anyhow::Result<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error())
                .context("Browser image free-space check failed");
        }
        let stats = unsafe { stats.assume_init() };
        fn disk_block_count(count: impl Into<u64>) -> u64 {
            count.into()
        }
        #[cfg(target_pointer_width = "64")]
        let block_size = stats.f_frsize;
        #[cfg(target_pointer_width = "32")]
        let block_size = u64::from(stats.f_frsize);
        Ok(disk_block_count(stats.f_bavail).saturating_mul(block_size))
    }
    #[cfg(not(unix))]
    bail!("Browser image free-space check requires a supported Unix host")
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::test_support::wait_for_later_ctime;
    use sha2::Digest;

    fn sha(bytes: &[u8]) -> String {
        hex::encode(sha2::Sha256::digest(bytes))
    }

    fn fixture(rootfs: &[u8]) -> Vec<(String, Vec<u8>)> {
        fixture_for_platform(rootfs, &super::super::detect_platform())
    }

    fn arm64_fixture(rootfs: &[u8]) -> Vec<(String, Vec<u8>)> {
        fixture_for_platform(rootfs, "linux-arm64")
    }

    /// Installs of entry-less unsigned fixtures exercise the dev-branch, which
    /// only `signed_image_for_home` grants inside a dev-marked source Home.
    fn mark_dev_home(data: &Path) {
        fs::create_dir_all(data).unwrap();
        fs::write(data.join("config.toml"), "dev_mode = true\n").unwrap();
    }

    fn fixture_for_platform(rootfs: &[u8], platform: &str) -> Vec<(String, Vec<u8>)> {
        let target = guest_platform(platform).unwrap();
        let mut receipt = json!({
            "schema":"elastos.browser.vm-rootfs-build/v1", "ok":true, "target_platform":target,
            "inputs_sha256":"c".repeat(64),
            "recipe_options":{"target_platform":target, "rootfs_size":"8192M",
                "debian_suite":"bookworm", "debian_mirror":"https://deb.debian.org/debian",
                "cdp_timeout_ms":"20000"},
            "size":rootfs.len(), "sha256":sha(rootfs),
            "kernel":{"size":6,"sha256":sha(b"kernel")},
            "initrd":{"size":6,"sha256":sha(b"initrd")},
            "preflight":{"ok":true,"audio_default_ready":true,"missing":[],"manifest_errors":[],"script_errors":[],
                "manifest":{"schema":"elastos.browser.vm-target/v1","engine":"chromium_microvm","network_mode":"runtime_net_only","direct_network":false,"wallet_injection":false,"media_transport":"runtime_relay","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm","control_transport":"vsock_relay","control_port":19092,"runtime_exit_transport":"vsock_relay","display_backend":"vm_selkies_gstreamer_webrtc"}}
        });
        for (group, names) in [("required", "manifest init native_proxy runtime_relay guest_control_bridge control_service selkies_start node chromium xvfb python3 gst_inspect"), ("optional_audio", "pipewire pipewire_pulse wireplumber pw_cli")] {
            receipt["preflight"][group] = names.split_whitespace().map(|name| (name.to_owned(), json!({"ok":true}))).collect::<serde_json::Map<_,_>>().into();
        }
        vec![
            (RECEIPT.into(), serde_json::to_vec(&receipt).unwrap()),
            ("rootfs.ext4".into(), rootfs.into()),
            ("vmlinux".into(), b"kernel".to_vec()),
            ("initrd".into(), b"initrd".to_vec()),
        ]
    }

    fn archive(files: &[(String, Vec<u8>)]) -> (Vec<u8>, PlatformInfo) {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (name, bytes) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, format!("{NAME}/{name}"), &bytes[..])
                .unwrap();
        }
        let bytes = builder.into_inner().unwrap().finish().unwrap();
        let info = serde_json::from_value(json!({"install_path":INSTALL_PATH,"extract_path":NAME,"strategy":NAME,"release_path":"test/browser-image.tar.gz","checksum":format!("sha256:{}",sha(&bytes)),"size":bytes.len()})).unwrap();
        (bytes, info)
    }

    fn manifest(info: &PlatformInfo) -> ComponentsManifest {
        serde_json::from_value(json!({"external":{NAME:{"install_path":INSTALL_PATH,"platforms":{"darwin-arm64":info}}},"profiles":{}})).unwrap()
    }

    pub(crate) fn install_signed_browser_vm_image_fixture(data: &Path) {
        let rootfs = b"signed-image";
        let (archive, mut info) = archive(&fixture(rootfs));
        info.cid = Some(super::super::catalog_head_cid(&archive).unwrap());
        info.extra.insert(
            "vm_image".into(),
            json!({
                "path":"rootfs.ext4", "size":rootfs.len(), "sha256":sha(rootfs),
                "cid":super::super::catalog_head_cid(rootfs).unwrap(),
                "kernel":{"path":"vmlinux","size":6,"sha256":sha(b"kernel")},
                "initrd":{"path":"initrd","size":6,"sha256":sha(b"initrd")}
            }),
        );
        let platform = super::super::detect_platform();
        let manifest_path = data.join("components.json");
        let mut components: Value = if manifest_path.exists() {
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap()
        } else {
            json!({"external":{},"profiles":{}})
        };
        components["external"][NAME] = json!({
            "install_path":INSTALL_PATH,"platforms":{(platform.clone()):info}
        });
        fs::write(&manifest_path, serde_json::to_vec(&components).unwrap()).unwrap();
        let record_key = ed25519_dalek::SigningKey::from_bytes(&[0x71; 32]);
        let checksum = info
            .checksum
            .as_deref()
            .unwrap()
            .strip_prefix("sha256:")
            .unwrap();
        let cid = info.cid.clone().unwrap();
        let record = crate::capsule_record::signed_record_v2(
            &record_key,
            json!({
                "schema": "elastos.capsule.record/v2",
                "name": NAME,
                "platform": platform.clone(),
                "capsule_version": serde_json::Value::Null,
                "sha256": checksum,
                "size": info.size.unwrap(),
                "cid": cid.clone(),
                "bundle_cid": cid,
                "release_path": info.release_path.as_deref().unwrap(),
                "signer_did": crate::crypto::encode_signing_key_did(&record_key),
            }),
        );
        crate::installed_release::tests::sign_recorded_test_install(
            data,
            Some(crate::capsule_record::record_release_fields(
                &record_key,
                vec![record],
            )),
        );
        install_archive(data, &archive, &info, &platform).unwrap();
        verify_installed(data, &info, &platform).unwrap();
    }

    #[tokio::test]
    async fn signed_image_fixture_keeps_existing_rows_admitted() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("components.json"),
            serde_json::to_vec(&json!({
                "external":{"browser-vz-engine-supervisor":{
                    "install_path":"bin/browser-vz-engine-supervisor","platforms":{}
                }},
                "profiles":{"browser-host":{"components":["browser-vz-engine-supervisor"]}}
            }))
            .unwrap(),
        )
        .unwrap();
        install_signed_browser_vm_image_fixture(temp.path());
        let admitted = super::super::admit_installed_components(
            temp.path(),
            super::super::FirstPartyCarrierContext::Runtime,
        )
        .unwrap()
        .unwrap();
        assert!(admitted
            .manifest
            .external
            .contains_key("browser-vz-engine-supervisor"));
        assert!(admitted.manifest.external.contains_key(NAME));
        drop(admitted);
        super::super::ensure_browser_vm_image_for_local_engine(temp.path())
            .await
            .unwrap();
        let release_path = elastos_common::localhost::publisher_release_manifest_path(temp.path());
        let old_release = fs::read(&release_path).unwrap();
        let paths = FILES.map(|name| temp.path().join(INSTALL_PATH).join(name));
        let old_image = image_identities(&paths).unwrap();
        let manifest_path = temp.path().join("components.json");
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        manifest["external"][NAME]["description"] = json!("rotated signed release");
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        crate::installed_release::tests::sign_test_install(temp.path());
        assert_ne!(fs::read(&release_path).unwrap(), old_release);
        super::super::ensure_browser_vm_image_for_local_engine(temp.path())
            .await
            .unwrap();
        assert_eq!(image_identities(&paths).unwrap(), old_image);
    }

    const GUEST_ROOTFS_MANIFEST: &str = r#"{
  "schema": "elastos.browser.vm-target/v1",
  "engine": "chromium_microvm",
  "network_mode": "runtime_net_only",
  "direct_network": false,
  "wallet_injection": false,
  "media_transport": "runtime_relay",
  "display_mode": "webrtc_remote_display",
  "guarantee_level": "mechanism_microvm",
  "runtime_exit_transport": "vsock_relay",
  "display_backend": "vm_selkies_gstreamer_webrtc",
  "control_transport": "vsock_relay",
  "control_port": 19092
}
"#;

    const GUEST_INIT: &str = r#"#!/bin/sh
rootfs_checkpoint() { :; }
ELASTOS_BROWSER_VM_SERIAL_LOG_DEV=""
rootfs_checkpoint "rootfs diagnostics initialized"
rootfs_checkpoint "runtime filesystems mounted"
virtio_net
/opt/elastos/bin/browser-vm-runtime-relay
rootfs_checkpoint "starting browser stack"
/opt/elastos/bin/browser-vm-selkies-start
rootfs_checkpoint "browser control socket present"
ELASTOS_BROWSER_SELKIES_CONTROL_CONFIG=
/opt/elastos/bin/node /opt/elastos/bin/browser-selkies-control-service.mjs
ELASTOS_BROWSER_VM_CONTROL_BRIDGE_CONFIG=
/opt/elastos/bin/browser-vm-guest-control-bridge
rootfs_checkpoint "guest control bridge started"
"#;

    const GUEST_SELKIES_START: &str = r#"#!/bin/sh
selkies_checkpoint() { :; }
selkies_checkpoint "dependencies checked"
echo runtime_net_only
echo '--proxy-server={proxy_url}'
echo '--host-resolver-rules=MAP * ~NOTFOUND'
echo '--web_root=/opt/gst-web'
echo 'ELASTOS_BROWSER_VM_SELKIES_ENCODER'
echo '--encoder="$ELASTOS_BROWSER_VM_SELKIES_ENCODER"'
echo 'PipeWire is required for Browser audio'
echo 'pipewire-pulse is required for Browser audio'
echo 'WirePlumber is required for Browser audio'
echo 'pw-cli is required for Browser audio'
echo configure_browser_wireplumber_headless
echo browser-vm-wireplumber-config.log
echo 'alsa_monitor.properties["alsa.reserve"] = false'
echo 'bluez_monitor.properties["with-logind"] = false'
echo 'support.logind = disabled'
echo 'pulsesrc.set_property("device", "auto_null.monitor")'
echo 'gst-inspect-1.0 pulsesrc'
/opt/elastos/bin/browser-native-proxy-engine
selkies-gstreamer
cat > /run/elastos/browser-selkies-control.json <<'JSON'
{}
JSON
"#;

    const GUEST_STUBS: &[&str] = &[
        "opt/elastos/bin/browser-native-proxy-engine",
        "opt/elastos/bin/browser-vm-runtime-relay",
        "opt/elastos/bin/browser-vm-guest-control-bridge",
        "opt/elastos/bin/browser-selkies-control-service.mjs",
        "opt/elastos/bin/node",
        "opt/elastos/bin/chromium",
        "usr/bin/Xvfb",
        "usr/bin/python3",
        "usr/bin/gst-inspect-1.0",
        "usr/bin/pipewire",
        "usr/bin/pipewire-pulse",
        "usr/bin/wireplumber",
        "usr/bin/pw-cli",
    ];

    fn write_guest_file(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn e2fs_program(name: &str) -> Option<PathBuf> {
        if let Some(paths) = std::env::var_os("PATH") {
            for directory in std::env::split_paths(&paths) {
                let candidate = directory.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        for directory in [
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/opt/homebrew/opt/e2fsprogs/sbin",
            "/usr/local/opt/e2fsprogs/sbin",
            "/usr/sbin",
            "/sbin",
        ] {
            let candidate = Path::new(directory).join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    fn mke2fs_program() -> PathBuf {
        e2fs_program("mke2fs")
            .expect("mke2fs from e2fsprogs is required to build the Browser image fixture")
    }

    fn debugfs_program() -> PathBuf {
        e2fs_program("debugfs")
            .expect("debugfs from e2fsprogs is required to inspect the Browser image fixture")
    }

    /// Directory of the resolved debugfs, then the caller's PATH. The source-home
    /// harness drops every `ELASTOS_*` variable, so the preflight can see debugfs
    /// only through `PATH`.
    fn path_with_debugfs_first() -> std::ffi::OsString {
        let directory = debugfs_program()
            .parent()
            .expect("debugfs path includes its directory")
            .to_path_buf();
        let mut directories = vec![directory];
        if let Some(path) = std::env::var_os("PATH") {
            directories.extend(std::env::split_paths(&path));
        }
        std::env::join_paths(directories).expect("debugfs directory can be placed on PATH")
    }

    /// Build an ext4 rootfs whose guest files satisfy `browser-vm-artifact-preflight.sh`.
    /// `mke2fs -d` is the same pack the image preflight smoke uses. debugfs reads
    /// these paths and script snippets during `--verify-image-set` when this test
    /// has found debugfs.
    fn verified_guest_rootfs() -> Vec<u8> {
        guest_rootfs_image(None)
    }

    fn guest_rootfs_image(omit: Option<&str>) -> Vec<u8> {
        debugfs_program();
        if let Some(skipped) = omit {
            assert!(
                GUEST_STUBS.contains(&skipped),
                "omitted guest path {skipped} is not one of the expected guest files"
            );
        }
        let scratch = tempfile::tempdir().unwrap();
        let tree = scratch.path().join("guest");
        write_guest_file(
            &tree,
            "etc/elastos/browser-vm-target.json",
            GUEST_ROOTFS_MANIFEST,
        );
        write_guest_file(&tree, "opt/elastos/bin/browser-vm-init", GUEST_INIT);
        write_guest_file(
            &tree,
            "opt/elastos/bin/browser-vm-selkies-start",
            GUEST_SELKIES_START,
        );
        for relative in GUEST_STUBS {
            if omit.is_some_and(|skipped| skipped == *relative) {
                continue;
            }
            write_guest_file(&tree, relative, "#!/bin/sh\nexit 0\n");
        }
        let image = scratch.path().join("rootfs.ext4");
        let output = std::process::Command::new(mke2fs_program())
            .args(["-q", "-t", "ext4", "-d"])
            .arg(&tree)
            .arg("-F")
            .arg(&image)
            .arg("16M")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "mke2fs failed to build the Browser image fixture: {}{}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        fs::read(image).unwrap()
    }

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
    }

    fn install_guest_image_set(data: &Path, rootfs: &[u8]) -> String {
        let platform = guest_platform(&super::super::detect_platform())
            .unwrap()
            .to_owned();
        let (bytes, mut info) = archive(&fixture_for_platform(rootfs, &platform));
        info.cid = Some(super::super::catalog_head_cid(&bytes).unwrap());
        install_archive(data, &bytes, &info, &platform).unwrap();
        fs::write(
            data.join("components.json"),
            serde_json::to_vec(&json!({"external": {NAME: {
                "install_path": INSTALL_PATH, "platforms": {(platform.clone()): info}
            }}, "profiles": {}}))
            .unwrap(),
        )
        .unwrap();
        platform
    }

    fn run_retained_browser_pin(data: &Path) -> std::process::Output {
        std::process::Command::new("python3")
            .arg(repo_root().join("scripts/setup-source-home-native-browser-test.py"))
            .arg("--emit-retained-browser-pin")
            .arg(data)
            .env("PATH", path_with_debugfs_first())
            .output()
            .unwrap()
    }

    /// The source-home harness does not return `rootfs_contract`. Run the same
    /// preflight the harness runs, with debugfs's directory first on PATH and
    /// without `ELASTOS_DEBUGFS_BIN`, and require the smoke's inspection fields.
    fn preflight_installed_image(data: &Path, platform: &str) -> Value {
        let image_aliases = aliases(platform);
        let kernel = data.join(
            image_aliases
                .iter()
                .find(|(_, file)| *file == "vmlinux")
                .expect("vmlinux alias")
                .0,
        );
        let initrd = data.join(
            image_aliases
                .iter()
                .find(|(_, file)| *file == "initrd")
                .expect("initrd alias")
                .0,
        );
        let output = std::process::Command::new(
            repo_root().join("scripts/browser-vm-artifact-preflight.sh"),
        )
        .arg("--verify-image-set")
        .env("PATH", path_with_debugfs_first())
        .env_remove("ELASTOS_DEBUGFS_BIN")
        .env("ELASTOS_BROWSER_VM_PLATFORM", platform)
        .env("ELASTOS_BROWSER_VM_DATA_DIR", data)
        .env("ELASTOS_BROWSER_VM_STAGED_ROOTFS", "")
        .env(
            "ELASTOS_BROWSER_VM_ROOTFS",
            data.join("browser-vm/rootfs.ext4"),
        )
        .env(
            "ELASTOS_BROWSER_VM_ROOTFS_MANIFEST",
            data.join("browser-vm/browser-vm-rootfs-manifest.json"),
        )
        .env("ELASTOS_BROWSER_VM_KERNEL", &kernel)
        .env("ELASTOS_BROWSER_VM_INITRAMFS", &initrd)
        .env("ELASTOS_BROWSER_VM_INITRD", &initrd)
        .output()
        .expect("browser-vm-artifact-preflight.sh runs");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        serde_json::from_str(stdout.trim()).unwrap_or_else(|error| {
            panic!("preflight did not return JSON ({error}): {stderr}{stdout}")
        })
    }

    fn assert_ext4_inspection_ran(proof: &Value) {
        let contract = &proof["rootfs_contract"];
        assert_eq!(
            contract["source_kind"],
            json!("ext4_image"),
            "receipt-only fallback skips ext4 inspection: {proof}"
        );
        assert_eq!(
            contract["inspectable"],
            json!(true),
            "receipt-only fallback skips ext4 inspection: {proof}"
        );
        println!(
            "browser image inspection source_kind={} inspectable={} ok={} debugfs={}",
            contract["source_kind"],
            contract["inspectable"],
            proof["ok"],
            contract["debugfs"]["path"]
        );
    }

    #[tokio::test]
    async fn source_home_producer_pin_prepares_on_local_engine_launch_only_in_dev_mode() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("xdg/elastos");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("config.toml"), "dev_mode = true\n").unwrap();
        let platform = install_guest_image_set(&data, &verified_guest_rootfs());
        let proof = preflight_installed_image(&data, &platform);
        assert_ext4_inspection_ran(&proof);
        assert_eq!(
            proof["ok"],
            json!(true),
            "valid ext4 image was refused: {proof}"
        );
        let output = run_retained_browser_pin(&data);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let produced =
            super::super::load_manifest_from_path(&data.join("components.json")).unwrap();
        let retained = component_info(&produced, &platform).unwrap();
        assert!(retained.cid.is_some() && !retained.extra.contains_key("vm_image"));
        super::super::ensure_browser_vm_image_in_context_for_platform(
            &data,
            super::super::FirstPartyCarrierContext::Runtime,
            platform.clone(),
        )
        .await
        .unwrap();
        let manifest_path = data.join("components.json");
        let original_manifest = fs::read(&manifest_path).unwrap();
        let mut malformed: Value = serde_json::from_slice(&original_manifest).unwrap();
        malformed["external"][NAME]["platforms"][platform.as_str()]["vm_image"] =
            json!({"bad": true});
        fs::write(&manifest_path, serde_json::to_vec(&malformed).unwrap()).unwrap();
        let error = super::super::ensure_browser_vm_image_in_context_for_platform(
            &data,
            super::super::FirstPartyCarrierContext::Runtime,
            platform.clone(),
        )
        .await
        .unwrap_err();
        assert!(
            error.downcast_ref::<BrowserVmImageInvalid>().is_some(),
            "{error:#}"
        );
        fs::write(&manifest_path, original_manifest).unwrap();
        fs::write(data.join("config.toml"), "dev_mode = false\n").unwrap();
        assert!(
            super::super::ensure_browser_vm_image_in_context_for_platform(
                &data,
                super::super::FirstPartyCarrierContext::Runtime,
                platform,
            )
            .await
            .is_err()
        );
    }

    #[test]
    fn source_home_setup_refuses_real_ext4_missing_guest_file() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("xdg/elastos");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("config.toml"), "dev_mode = true\n").unwrap();
        let platform = install_guest_image_set(&data, &guest_rootfs_image(Some("usr/bin/Xvfb")));
        let proof = preflight_installed_image(&data, &platform);
        assert_ext4_inspection_ran(&proof);
        assert_eq!(
            proof["ok"],
            json!(false),
            "ext4 image missing a guest file was accepted: {proof}"
        );
        let missing = proof["rootfs_contract"]["missing"]
            .as_array()
            .expect("inspection reports missing guest files");
        assert!(
            missing.iter().any(|item| item == "xvfb"),
            "inspection did not report the omitted guest file: {proof}"
        );
        let output = run_retained_browser_pin(&data);
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(
            !output.status.success(),
            "setup accepted an ext4 image missing a guest file: {combined}"
        );
        assert!(
            combined.contains("Browser image set failed verification"),
            "{combined}"
        );
    }

    #[test]
    fn signed_image_receipt_survives_release_rotation_and_refetches_changed_image() {
        let temp = tempfile::tempdir().unwrap();
        let (bytes, mut info) = archive(&arm64_fixture(b"signed-image"));
        info.cid = Some(super::super::catalog_head_cid(&bytes).unwrap());
        info.extra.insert(
            "vm_image".into(),
            json!({"path":"rootfs.ext4", "size":12,
                "sha256":sha(b"signed-image"),
                "cid":super::super::catalog_head_cid(b"signed-image").unwrap(),
                "kernel":{"path":"vmlinux","size":6,"sha256":sha(b"kernel")},
                "initrd":{"path":"initrd","size":6,"sha256":sha(b"initrd")}}),
        );
        install_archive(temp.path(), &bytes, &info, "darwin-arm64").unwrap();
        let original = fs::read(temp.path().join(INSTALL_PATH).join("rootfs.ext4")).unwrap();
        let mut next_release = info.clone();
        next_release.cid = Some(super::super::catalog_head_cid(b"repacked-archive").unwrap());
        next_release.checksum = Some(format!("sha256:{}", sha(b"repacked-archive")));
        verify_installed(temp.path(), &next_release, "darwin-arm64").unwrap();
        assert!(receipts_match(temp.path(), &next_release));
        assert_eq!(
            fs::read(temp.path().join(INSTALL_PATH).join("rootfs.ext4")).unwrap(),
            original
        );

        let (replacement, mut changed) = archive(&arm64_fixture(b"changed-image"));
        changed.cid = Some(super::super::catalog_head_cid(&replacement).unwrap());
        changed.extra = info.extra.clone();
        let vm_image = changed.extra.get_mut("vm_image").unwrap();
        vm_image["size"] = json!(b"changed-image".len());
        vm_image["sha256"] = json!(sha(b"changed-image"));
        vm_image["cid"] = json!(super::super::catalog_head_cid(b"changed-image").unwrap());
        assert!(verify_installed(temp.path(), &changed, "darwin-arm64").is_err());
        assert!(!receipts_match(temp.path(), &changed));
        install_archive(temp.path(), &replacement, &changed, "darwin-arm64").unwrap();
        verify_installed(temp.path(), &changed, "darwin-arm64").unwrap();
    }

    #[tokio::test]
    async fn malformed_signed_entry_is_an_invalid_artifact_even_with_dev_mode_config() {
        let temp = tempfile::tempdir().unwrap();
        install_signed_browser_vm_image_fixture(temp.path());
        fs::write(temp.path().join("config.toml"), "dev_mode = true\n").unwrap();
        let manifest_path = temp.path().join("components.json");
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        let platform = super::super::detect_platform();
        manifest["external"][NAME]["platforms"][&platform]["vm_image"]["kernel"]["sha256"] =
            json!("invalid");
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        crate::installed_release::tests::sign_test_install(temp.path());
        let error = super::super::ensure_browser_vm_image_for_local_engine(temp.path())
            .await
            .unwrap_err();
        assert!(
            error.downcast_ref::<BrowserVmImageInvalid>().is_some(),
            "{error:#}"
        );
        manifest["external"][NAME]["platforms"][&platform]
            .as_object_mut()
            .unwrap()
            .remove("vm_image");
        fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        crate::installed_release::tests::sign_test_install(temp.path());
        let missing = super::super::ensure_browser_vm_image_for_local_engine(temp.path())
            .await
            .unwrap_err();
        assert!(
            missing.downcast_ref::<BrowserVmImageInvalid>().is_some(),
            "{missing:#}"
        );
        assert!(missing.to_string().contains("signed VM image entry"));
    }

    #[test]
    fn installed_release_beats_dev_mode_when_entry_removed() {
        let (_, info) = archive(&fixture(b"signed-image"));
        assert!(info.cid.is_none() && !info.extra.contains_key("vm_image"));
        let released = tempfile::tempdir().unwrap();
        fs::write(released.path().join("config.toml"), "dev_mode = true\n").unwrap();
        fs::write(
            released.path().join("components.json"),
            serde_json::to_vec(&json!({"external":{}, "profiles":{}})).unwrap(),
        )
        .unwrap();
        crate::installed_release::tests::sign_test_install(released.path());
        let error = signed_image_for_home(released.path(), &info)
            .err()
            .expect("installed release forces the signed entry outside dev mode");
        assert!(
            error.to_string().contains("no signed VM image entry"),
            "{error:#}"
        );
        let dev = tempfile::tempdir().unwrap();
        fs::write(dev.path().join("config.toml"), "dev_mode = true\n").unwrap();
        assert!(signed_image_for_home(dev.path(), &info).unwrap().is_none());
    }

    #[test]
    fn missing_signed_image_receipt_has_artifact_context() {
        let temp = tempfile::tempdir().unwrap();
        install_signed_browser_vm_image_fixture(temp.path());
        fs::remove_file(temp.path().join(INSTALL_PATH).join(SIGNED_IMAGE)).unwrap();
        let manifest =
            super::super::load_manifest_from_path(&temp.path().join("components.json")).unwrap();
        let info = component_info(&manifest, &super::super::detect_platform()).unwrap();
        let error =
            verify_installed(temp.path(), info, &super::super::detect_platform()).unwrap_err();
        assert!(
            error.downcast_ref::<BrowserVmImageInvalid>().is_some(),
            "{error:#}"
        );
        assert!(error
            .to_string()
            .contains("Browser signed image receipt is unavailable"));
    }

    #[test]
    fn image_verification_waiter_preserves_invalid_image_error() {
        use std::sync::mpsc;
        use std::time::Duration;
        let temp = tempfile::tempdir().unwrap();
        let paths = cache_fixture(temp.path());
        let cache = Mutex::new(VecDeque::new());
        let (entered, started) = mpsc::channel();
        let (release, released) = mpsc::channel();
        std::thread::scope(|scope| {
            let (cache_ref, paths_ref) = (&cache, &paths);
            let owner = scope.spawn(move || {
                verify_cached_payload_in(cache_ref, paths_ref, "darwin-arm64", "signed", || {
                    entered.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(5)).unwrap();
                    Err(BrowserVmImageInvalid::new(anyhow::anyhow!("signed image refused")).into())
                })
            });
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            let verification = cache.lock().unwrap()[0].verification.clone();
            let waiter = scope.spawn(move || verification.wait(None));
            release.send(()).unwrap();
            for error in [
                owner.join().unwrap().unwrap_err(),
                waiter.join().unwrap().unwrap_err(),
            ] {
                assert!(error.downcast_ref::<BrowserVmImageInvalid>().is_some());
                assert!(error.to_string().contains("signed image refused"));
            }
        });
        assert!(cache.lock().unwrap().is_empty());
    }

    #[test]
    fn signed_image_install_refuses_changed_bytes_and_missing_entry() {
        let temp = tempfile::tempdir().unwrap();
        let (original, mut info) = archive(&arm64_fixture(b"signed-image"));
        info.cid = Some(super::super::catalog_head_cid(&original).unwrap());
        assert!(
            install_archive(temp.path(), &original, &info, "darwin-arm64")
                .unwrap_err()
                .to_string()
                .contains("no signed VM image entry")
        );
        info.extra.insert(
            "vm_image".into(),
            json!({"path":"rootfs.ext4", "size":12,
            "sha256":sha(b"signed-image"),
            "cid":super::super::catalog_head_cid(b"signed-image").unwrap(),
            "kernel":{"path":"vmlinux","size":6,"sha256":sha(b"kernel")},
            "initrd":{"path":"initrd","size":6,"sha256":sha(b"initrd")}}),
        );
        let mut cidless = info.clone();
        cidless
            .extra
            .get_mut("vm_image")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .retain(|key, _| key != "cid");
        assert!(
            install_archive(temp.path(), &original, &cidless, "darwin-arm64")
                .unwrap_err()
                .to_string()
                .contains("cid")
        );
        install_archive(temp.path(), &original, &info, "darwin-arm64").unwrap();
        verify_installed(temp.path(), &info, "darwin-arm64").unwrap();
        let installed = temp.path().join(INSTALL_PATH);
        let original_receipt = fs::read(installed.join(RECEIPT)).unwrap();
        for (name, role) in [("vmlinux", "kernel"), ("initrd", "initrd")] {
            let path = installed.join(name);
            let original_file = fs::read(&path).unwrap();
            wait_for_later_ctime(&[
                path.clone(),
                installed.join(RECEIPT),
                installed.join(RECEIPT_HASH),
            ]);
            let replacement = installed.join(format!("{name}.replacement"));
            fs::write(&replacement, b"forged").unwrap();
            fs::rename(&replacement, &path).unwrap();
            let mut receipt: Value = serde_json::from_slice(&original_receipt).unwrap();
            receipt[role]["sha256"] = json!(sha(b"forged"));
            fs::write(
                installed.join(RECEIPT),
                serde_json::to_vec(&receipt).unwrap(),
            )
            .unwrap();
            fs::write(
                installed.join(RECEIPT_HASH),
                super::super::compute_sha256_checksum(&installed.join(RECEIPT)).unwrap(),
            )
            .unwrap();
            assert!(
                verify_installed(temp.path(), &info, "darwin-arm64")
                    .unwrap_err()
                    .to_string()
                    .contains(name),
                "{name}"
            );
            assert!(
                verified_seed_identity(&installed.join("rootfs.ext4"), "darwin-arm64").is_err()
            );
            wait_for_later_ctime(&[
                path.clone(),
                installed.join(RECEIPT),
                installed.join(RECEIPT_HASH),
            ]);
            fs::write(&replacement, original_file).unwrap();
            fs::rename(&replacement, &path).unwrap();
            fs::write(installed.join(RECEIPT), &original_receipt).unwrap();
            fs::write(
                installed.join(RECEIPT_HASH),
                super::super::compute_sha256_checksum(&installed.join(RECEIPT)).unwrap(),
            )
            .unwrap();
            verify_installed(temp.path(), &info, "darwin-arm64").unwrap();
        }
        let (changed, mut changed_info) = archive(&arm64_fixture(b"changed-image"));
        changed_info.cid = info.cid.clone();
        changed_info.extra = info.extra.clone();
        assert!(
            install_archive(temp.path(), &changed, &changed_info, "darwin-arm64")
                .unwrap_err()
                .to_string()
                .contains("differs from signed VM image entry")
        );
        verify_installed(temp.path(), &info, "darwin-arm64").unwrap();
        for (name, bytes) in [
            ("vmlinux", b"forged".as_slice()),
            ("initrd", b"forged".as_slice()),
        ] {
            let mut files = arm64_fixture(b"signed-image");
            let file = files.iter_mut().find(|(file, _)| file == name).unwrap();
            file.1 = bytes.to_vec();
            let mut receipt: Value = serde_json::from_slice(&files[0].1).unwrap();
            let role = if name == "vmlinux" {
                "kernel"
            } else {
                "initrd"
            };
            receipt[role]["sha256"] = json!(sha(bytes));
            files[0].1 = serde_json::to_vec(&receipt).unwrap();
            let (forged, mut forged_info) = archive(&files);
            forged_info.extra = info.extra.clone();
            assert!(
                install_archive(temp.path(), &forged, &forged_info, "darwin-arm64")
                    .unwrap_err()
                    .to_string()
                    .contains(name),
                "{name}"
            );
            verify_installed(temp.path(), &info, "darwin-arm64").unwrap();
        }
    }

    #[test]
    fn browser_image_cold_install_admits_first_launch_without_rehash() {
        for platform in ["darwin-arm64", "linux-arm64", "linux-amd64"] {
            let temp = tempfile::tempdir().unwrap();
            let data = temp.path();
            // An unsigned fixture image installs only into a development Home.
            mark_dev_home(data);
            let mut files = fixture(b"first-image");
            let mut receipt: Value = serde_json::from_slice(&files[0].1).unwrap();
            receipt["target_platform"] = json!(guest_platform(platform).unwrap());
            files[0].1 = serde_json::to_vec(&receipt).unwrap();
            let (bytes, info) = archive(&files);
            let rootfs = data.join(aliases(platform)[0].0);
            assert!(verified_seed_identity(&rootfs, platform).is_err());

            install_archive(data, &bytes, &info, platform).unwrap();
            // The gateway requests this identity on the same open, before any
            // later verify_installed call can populate the process cache.
            let seed = verified_seed_identity(&rootfs, platform)
                .expect("cold acquisition must admit the seed for the first Browser open");
            seed.check(&rootfs).unwrap();
            let paths = FILES.map(|name| data.join(INSTALL_PATH).join(name));
            verify_cached_payload(
                &paths,
                platform,
                &serde_json::to_string(&info).unwrap(),
                None,
                || panic!("installed bytes already verified in staging must reuse their hashes"),
            )
            .unwrap();
            verify_installed(data, &info, platform).unwrap();

            for path in &paths {
                // Even identical bytes rewritten after admission change the
                // file identity; receipt and sibling mutations also revoke it.
                wait_for_later_ctime(std::slice::from_ref(path));
                fs::write(path, fs::read(path).unwrap()).unwrap();
                assert!(verified_seed_identity(&rootfs, platform).is_err());
                verify_installed(data, &info, platform).unwrap();

                // Atomic replacement gives identical bytes a distinct inode;
                // receipt and sibling replacements also revoke admission.
                let replacement = data.join("replacement");
                fs::write(&replacement, fs::read(path).unwrap()).unwrap();
                fs::rename(replacement, path).unwrap();
                assert!(verified_seed_identity(&rootfs, platform).is_err());
                verify_installed(data, &info, platform).unwrap();
            }
        }
    }

    #[test]
    fn browser_image_install_update_and_repair_keep_one_complete_set() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        let (old, old_info) = archive(&arm64_fixture(b"first-image"));
        mark_dev_home(data);
        install_archive(data, &old, &old_info, "darwin-arm64").unwrap();
        verify_installed(data, &old_info, "darwin-arm64").unwrap();
        let (next, info) = archive(&arm64_fixture(b"next-image"));
        install_archive(data, &next, &info, "darwin-arm64").unwrap();
        verify_installed(data, &info, "darwin-arm64").unwrap();
        assert_eq!(
            fs::read(data.join("browser-vm/rootfs.ext4")).unwrap(),
            b"next-image"
        );
        assert!(verify_installed(data, &old_info, "darwin-arm64").is_err());
        fs::write(data.join("bin/initrd"), b"broken").unwrap();
        assert!(verify_installed(data, &info, "darwin-arm64").is_err());
        install_archive(data, &next, &info, "darwin-arm64").unwrap();
        verify_installed(data, &info, "darwin-arm64").unwrap();
        assert_eq!(
            fs::read_dir(data.join("browser-vm")).unwrap().count(),
            4,
            "only image-set, install lock and two aliases remain"
        );
    }

    #[test]
    fn browser_image_refuses_forged_current_identity_record_on_each_host() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        for platform in ["darwin-arm64", "linux-arm64", "linux-amd64"] {
            let temp = tempfile::tempdir().unwrap();
            let data = temp.path();
            let mut files = arm64_fixture(b"original-image");
            mark_dev_home(data);
            let mut receipt: Value = serde_json::from_slice(&files[0].1).unwrap();
            receipt["target_platform"] = json!(guest_platform(platform).unwrap());
            files[0].1 = serde_json::to_vec(&receipt).unwrap();
            let (bytes, info) = archive(&files);
            install_archive(data, &bytes, &info, platform).unwrap();
            verify_installed(data, &info, platform).unwrap();
            let dest = data.join(INSTALL_PATH);
            let image = dest.join("rootfs.ext4");
            fs::write(&image, b"modified-image").unwrap();
            let meta = fs::metadata(&image).unwrap();
            let record = dest.join(".elastos-verified-identity.json");
            fs::write(
                &record,
                serde_json::to_vec(&json!({
                    "schema": "elastos.browser.vm-image-verified-identity/v1",
                    "files": {"rootfs.ext4": {"sha256": sha(b"original-image"), "identity": {
                        "dev": meta.dev(), "ino": meta.ino(), "size": meta.len(),
                        "mtime_ns": meta.mtime() * 1_000_000_000 + meta.mtime_nsec(),
                        "ctime_ns": meta.ctime() * 1_000_000_000 + meta.ctime_nsec(),
                    }}}
                }))
                .unwrap(),
            )
            .unwrap();
            fs::set_permissions(&record, fs::Permissions::from_mode(0o600)).unwrap();
            assert!(
                verify_installed(data, &info, platform).is_err(),
                "{platform} must hash changed bytes despite the forged record"
            );
        }
    }

    #[test]
    fn browser_image_disk_reader_verifies_before_replacing_and_cleans_cancelled_staging() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let (bytes, info) = archive(&arm64_fixture(b"working-image"));
        let mut file = tempfile::tempfile_in(temp.path()).unwrap();
        file.write_all(&bytes).unwrap();
        assert_eq!(
            fs::read_dir(temp.path()).unwrap().count(),
            0,
            "download file has no orphan pathname"
        );
        mark_dev_home(temp.path());
        install_archive_reader(
            temp.path(),
            &mut file,
            &info,
            "darwin-arm64",
            &AtomicBool::new(false),
        )
        .unwrap();
        verify_installed(temp.path(), &info, "darwin-arm64").unwrap();
        let (replacement, next_info) = archive(&arm64_fixture(b"replacement"));
        struct CancelAfterVerification<'a> {
            reader: std::io::Cursor<&'a [u8]>,
            cancelled: &'a AtomicBool,
            rewinds: usize,
        }
        impl Read for CancelAfterVerification<'_> {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                assert!(bytes.len() <= IO_CHUNK_SIZE);
                self.reader.read(bytes)
            }
        }
        impl Seek for CancelAfterVerification<'_> {
            fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
                if matches!(position, SeekFrom::Start(0)) {
                    self.rewinds += 1;
                    if self.rewinds == 2 {
                        self.cancelled.store(true, Ordering::Release);
                    }
                }
                self.reader.seek(position)
            }
        }
        let cancelled = AtomicBool::new(false);
        let reader = CancelAfterVerification {
            reader: std::io::Cursor::new(&replacement),
            cancelled: &cancelled,
            rewinds: 0,
        };
        let error =
            install_archive_reader(temp.path(), reader, &next_info, "darwin-arm64", &cancelled)
                .unwrap_err();
        assert!(format!("{error:#}").contains("cancelled"));
        verify_installed(temp.path(), &info, "darwin-arm64").unwrap();
        assert_eq!(
            fs::read_dir(temp.path().join("browser-vm"))
                .unwrap()
                .count(),
            4
        );
        let owner = PreparationCancellation::default();
        let flag = owner.0.clone();
        drop(owner);
        assert!(install_archive_reader(temp.path(), file, &info, "darwin-arm64", &flag).is_err());
        verify_installed(temp.path(), &info, "darwin-arm64").unwrap();
    }

    #[test]
    fn browser_image_streaming_metadata_accepts_large_exact_size_and_retains_bound() {
        let (_, mut info) = archive(&arm64_fixture(b"image"));
        info.size = Some(200 * 1024 * 1024 + 1);
        validate_info(&info).unwrap();
        info.size = Some(MAX_ARCHIVE_SIZE);
        validate_info(&info).unwrap();
        info.size = Some(MAX_ARCHIVE_SIZE + 1);
        assert!(validate_info(&info).is_err());
    }

    #[tokio::test]
    async fn browser_image_first_party_stream_installs_verified_file_and_preserves_set_on_bad_hash()
    {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let platform = super::super::detect_platform();
        let Ok(guest) = guest_platform(&platform) else {
            return;
        };
        let target = tempfile::tempdir().unwrap();
        let mut files = fixture(b"working-image");
        let mut receipt: Value = serde_json::from_slice(&files[0].1).unwrap();
        receipt["target_platform"] = json!(guest);
        files[0].1 = serde_json::to_vec(&receipt).unwrap();
        let (bytes, info) = archive(&files);
        let publisher = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .clear_ip_transports()
            .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
            .alpns(vec![b"elastos/carrier/1".to_vec()])
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .unwrap()
            .bind()
            .await
            .unwrap();
        let runtime = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .clear_ip_transports()
            .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .unwrap()
            .bind()
            .await
            .unwrap();
        let bind_addr = runtime.bound_sockets()[0];
        fs::write(
            target.path().join("config.toml"),
            format!("carrier_bind_addr = \"{bind_addr}\"\ndev_mode = true\n"),
        )
        .unwrap();
        let address = crate::carrier::tests::wait_for_direct_endpoint_addr(&publisher).await;
        let ticket = data_encoding::BASE32_NOPAD
            .encode(&serde_json::to_vec(&json!({"endpoints":[address]})).unwrap())
            .to_ascii_lowercase();
        let sources = serde_json::from_value(json!({
            "schema":"elastos.trusted-sources/v1", "default_source":"test",
            "sources":[{"name":"test","publisher_node_id":publisher.id().to_string(),"connect_ticket":ticket}]
        })).unwrap();
        crate::sources::save_trusted_sources(target.path(), &sources).unwrap();
        let dest = target.path().join(INSTALL_PATH);
        let refused = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            super::super::install_first_party_component_via_carrier(
                target.path(),
                &crate::capsule_record::AdmittedRow::for_test(NAME, &info),
                &dest,
                super::super::FirstPartyCarrierContext::Setup,
            ),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(format!("{refused:#}").contains(&bind_addr.to_string()));
        assert!(!dest.exists());
        let server = publisher.clone();
        let release_path = info.release_path.clone().unwrap();
        let serving = tokio::spawn(async move {
            for _ in 0..2 {
                let incoming = server.accept().await.unwrap();
                let iroh::endpoint::IncomingAddr::Ip(client_addr) = incoming.remote_addr() else {
                    panic!("image download must use the configured loopback IP");
                };
                assert_eq!(client_addr.ip(), bind_addr.ip());
                assert_ne!(client_addr.port(), bind_addr.port());
                let connection = incoming.await.unwrap();
                let (mut send, recv) = connection.accept_bi().await.unwrap();
                let mut request = String::new();
                BufReader::new(recv).read_line(&mut request).await.unwrap();
                assert_eq!(
                    serde_json::from_str::<Value>(&request).unwrap()["path"],
                    release_path
                );
                send.write_all(&(bytes.len() as u64).to_be_bytes())
                    .await
                    .unwrap();
                send.write_all(&bytes).await.unwrap();
                send.finish().unwrap();
                assert!(matches!(
                    connection.closed().await,
                    iroh::endpoint::ConnectionError::ApplicationClosed(_)
                ));
                tokio::time::timeout(std::time::Duration::from_secs(1), async {
                    loop {
                        match std::net::UdpSocket::bind(client_addr) {
                            Ok(socket) => break drop(socket),
                            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                            }
                            Err(error) => panic!("image download port cleanup failed: {error}"),
                        }
                    }
                })
                .await
                .expect("image download must close its temporary listener");
            }
        });
        super::super::install_first_party_component_via_carrier(
            target.path(),
            &crate::capsule_record::AdmittedRow::for_test(NAME, &info),
            &dest,
            super::super::FirstPartyCarrierContext::Runtime,
        )
        .await
        .unwrap();
        verify_installed(target.path(), &info, &platform).unwrap();
        assert!(!runtime.is_closed());
        assert!(std::net::UdpSocket::bind(bind_addr).is_err());
        let mut corrupt = info.clone();
        corrupt.checksum = Some(format!("sha256:{}", "0".repeat(64)));
        let error = super::super::install_first_party_component_via_carrier(
            target.path(),
            &crate::capsule_record::AdmittedRow::for_test(NAME, &corrupt),
            &dest,
            super::super::FirstPartyCarrierContext::Runtime,
        )
        .await
        .unwrap_err();
        assert!(format!("{error:#}").contains("checksum mismatch"));
        verify_installed(target.path(), &info, &platform).unwrap();
        assert!(!runtime.is_closed());
        assert_eq!(runtime.bound_sockets(), vec![bind_addr]);
        assert!(std::net::UdpSocket::bind(bind_addr).is_err());
        let mut expected_entries = BTreeSet::from([
            "image-set".to_string(),
            ".browser-image-install.lock".to_string(),
        ]);
        expected_entries.extend(aliases(&platform).into_iter().filter_map(|(alias, _)| {
            Path::new(alias)
                .strip_prefix("browser-vm")
                .ok()
                .map(|name| name.to_string_lossy().into_owned())
        }));
        assert_eq!(
            fs::read_dir(target.path().join("browser-vm"))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .collect::<BTreeSet<_>>(),
            expected_entries,
            "download and failed stages leave only the installed set, aliases and lock"
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), serving)
            .await
            .unwrap()
            .unwrap();
        runtime.close().await;
        publisher.close().await;
    }
    /// The engine gate the gateway queries must see a corrupt re-download as a
    /// typed invalid-image error, while a fetch-phase failure stays untyped.
    #[tokio::test]
    async fn browser_image_corrupt_redownload_reports_an_invalid_artifact_to_the_engine_gate() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let target = tempfile::tempdir().unwrap();
        install_signed_browser_vm_image_fixture(target.path());
        // A damaged installed set forces the engine gate to repair by re-download.
        fs::write(
            target.path().join(INSTALL_PATH).join("rootfs.ext4"),
            b"damaged-image",
        )
        .unwrap();
        // The archive helper is deterministic, so the same-length payload keeps
        // the fetch's size contract and fails only the signed checksum.
        let (bytes, info) = archive(&fixture(b"signed-image"));
        let mut corrupt_bytes = bytes.clone();
        corrupt_bytes[0] = corrupt_bytes[0].wrapping_add(1);
        let publisher = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .clear_ip_transports()
            .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
            .alpns(vec![b"elastos/carrier/1".to_vec()])
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .unwrap()
            .bind()
            .await
            .unwrap();
        let runtime = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
            .clear_ip_transports()
            .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
            .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
            .unwrap()
            .bind()
            .await
            .unwrap();
        let bind_addr = runtime.bound_sockets()[0];
        fs::write(
            target.path().join("config.toml"),
            format!("carrier_bind_addr = \"{bind_addr}\"\n"),
        )
        .unwrap();
        let address = crate::carrier::tests::wait_for_direct_endpoint_addr(&publisher).await;
        let ticket = data_encoding::BASE32_NOPAD
            .encode(&serde_json::to_vec(&json!({"endpoints":[address]})).unwrap())
            .to_ascii_lowercase();
        // The fixture's installed release drives admission; merge the Carrier
        // transport into its default source so one source serves both roles.
        let mut sources = crate::sources::load_trusted_sources(target.path()).unwrap();
        let mut source = sources.default_source().cloned().unwrap();
        source.publisher_node_id = publisher.id().to_string();
        source.connect_ticket = ticket;
        sources.sources = vec![source];
        crate::sources::save_trusted_sources(target.path(), &sources).unwrap();
        let server = publisher.clone();
        let release_path = info.release_path.clone().unwrap();
        let serving = tokio::spawn(async move {
            let incoming = server.accept().await.unwrap();
            let connection = incoming.await.unwrap();
            let (mut send, recv) = connection.accept_bi().await.unwrap();
            let mut request = String::new();
            BufReader::new(recv).read_line(&mut request).await.unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&request).unwrap()["path"],
                release_path
            );
            send.write_all(&(corrupt_bytes.len() as u64).to_be_bytes())
                .await
                .unwrap();
            send.write_all(&corrupt_bytes).await.unwrap();
            send.finish().unwrap();
            assert!(matches!(
                connection.closed().await,
                iroh::endpoint::ConnectionError::ApplicationClosed(_)
            ));
        });
        let error = super::super::ensure_browser_vm_image_for_local_engine(target.path())
            .await
            .unwrap_err();
        serving.abort();
        runtime.close().await;
        publisher.close().await;
        assert!(
            error.downcast_ref::<BrowserVmImageInvalid>().is_some(),
            "a corrupt re-download must reach the engine gate as an invalid image: {error:#}"
        );
    }

    /// A fetch-phase failure keeps its raw error so the gateway reports
    /// PreparationRequired instead of an invalid artifact.
    #[tokio::test]
    async fn browser_image_failed_carrier_fetch_stays_untyped_for_the_engine_gate() {
        let target = tempfile::tempdir().unwrap();
        install_signed_browser_vm_image_fixture(target.path());
        fs::write(
            target.path().join(INSTALL_PATH).join("rootfs.ext4"),
            b"damaged-image",
        )
        .unwrap();
        // No trusted source: the Carrier fetch phase fails before any archive check.
        let error = super::super::ensure_browser_vm_image_for_local_engine(target.path())
            .await
            .unwrap_err();
        assert!(
            error.downcast_ref::<BrowserVmImageInvalid>().is_none(),
            "a fetch-phase failure must stay untyped for the engine gate: {error:#}"
        );
        assert!(format!("{error:#}").contains("Trusted source Carrier fetch failed"));
    }

    /// An image row with neither a signed vm_image entry nor a cid is refused
    /// by name before any Carrier fetch or filesystem write.
    #[tokio::test]
    async fn download_component_refuses_an_unverifiable_image_row_before_any_fetch_or_write() {
        let target = tempfile::tempdir().unwrap();
        let (_, info) = archive(&fixture(b"unverifiable-image"));
        let row = crate::capsule_record::AdmittedRow::for_test(NAME, &info);
        let dest = target.path().join(INSTALL_PATH);
        let error = super::super::download_component(
            target.path(),
            &row,
            &dest,
            super::super::FirstPartyCarrierContext::Setup,
        )
        .await
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("Browser image has no signed VM image entry"),
            "the refusal must name the missing signed entry: {error:#}"
        );
        assert!(!dest.exists());
        assert_eq!(
            fs::read_dir(target.path()).unwrap().count(),
            0,
            "the refusal must leave no fetch or write behind"
        );
    }

    #[test]
    fn browser_image_corrupt_missing_and_mixed_files_preserve_installed_set() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path();
        let (old, old_info) = archive(&arm64_fixture(b"working-image"));
        mark_dev_home(data);
        install_archive(data, &old, &old_info, "darwin-arm64").unwrap();
        for index in 0..FILES.len() {
            for missing in [false, true] {
                let mut files = arm64_fixture(b"replacement");
                if missing {
                    files.remove(index);
                } else {
                    files[index].1 = b"corrupt".to_vec();
                }
                let (bad, info) = archive(&files);
                assert!(
                    install_archive(data, &bad, &info, "darwin-arm64").is_err(),
                    "index {index}, missing {missing}"
                );
                verify_installed(data, &old_info, "darwin-arm64").unwrap();
            }
        }
        assert_eq!(
            fs::read_dir(data.join("browser-vm")).unwrap().count(),
            4,
            "failed staging was removed"
        );
    }

    #[test]
    fn browser_image_interrupted_download_and_invalid_archive_preserve_working_set() {
        let temp = tempfile::tempdir().unwrap();
        let (old, info) = archive(&arm64_fixture(b"working-image"));
        mark_dev_home(temp.path());
        install_archive(temp.path(), &old, &info, "darwin-arm64").unwrap();
        assert!(
            install_archive(temp.path(), &old[..old.len() / 2], &info, "darwin-arm64").is_err()
        );
        let mut wrong_hash = old.clone();
        wrong_hash[0] ^= 1;
        assert!(install_archive(temp.path(), &wrong_hash, &info, "darwin-arm64").is_err());
        let mut malformed = info.clone();
        malformed.size = Some(3);
        malformed.checksum = Some(format!("sha256:{}", sha(b"bad")));
        assert!(install_archive(temp.path(), b"bad", &malformed, "darwin-arm64").is_err());
        verify_installed(temp.path(), &info, "darwin-arm64").unwrap();
    }

    #[test]
    fn browser_image_architecture_and_contract_fail_before_installation() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("fresh");
        let (bytes, info) = archive(&arm64_fixture(b"image"));
        mark_dev_home(&data);
        assert!(install_archive(&data, &bytes, &info, "darwin-amd64").is_err());
        let installed: Vec<String> = fs::read_dir(&data)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            installed,
            ["config.toml".to_owned()],
            "a refused install must create nothing but the dev-mode config"
        );
        let error = install_archive(&data, &bytes, &info, "linux-amd64").unwrap_err();
        assert!(error.to_string().contains("architecture does not match"));
        assert!(!data.join(INSTALL_PATH).exists());
        let mut files = arm64_fixture(b"image");
        let mut receipt: Value = serde_json::from_slice(&files[0].1).unwrap();
        receipt["preflight"]["manifest"]["direct_network"] = json!(true);
        files[0].1 = serde_json::to_vec(&receipt).unwrap();
        let (bytes, info) = archive(&files);
        assert!(install_archive(&data, &bytes, &info, "darwin-arm64").is_err());
        assert!(!data.join("bin").exists());
    }

    #[test]
    fn browser_image_archive_rejects_duplicates_and_unexpected_members() {
        let temp = tempfile::tempdir().unwrap();
        // The dev opt-in lets the entry-less fixture reach the archive member
        // check instead of refusing earlier for a missing signed image entry.
        mark_dev_home(temp.path());
        for name in ["vmlinux", "extra-file"] {
            let mut files = arm64_fixture(b"image");
            files.push((name.into(), b"unexpected".to_vec()));
            let (bytes, info) = archive(&files);
            let error = install_archive(temp.path(), &bytes, &info, "darwin-arm64").unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("unexpected, duplicate or linked file"),
                "{name}: {error:#}"
            );
            assert!(
                error.to_string().contains(name),
                "the refusal must name the offending member {name}: {error:#}"
            );
            assert!(!temp.path().join(INSTALL_PATH).exists());
        }
    }

    #[test]
    fn browser_image_linux_keeps_capsule_kernel_owned_separately() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("bin")).unwrap();
        fs::write(temp.path().join("bin/vmlinux"), b"capsule kernel").unwrap();
        let (bytes, info) = archive(&arm64_fixture(b"image"));
        mark_dev_home(temp.path());
        install_archive(temp.path(), &bytes, &info, "linux-arm64").unwrap();
        verify_installed(temp.path(), &info, "linux-arm64").unwrap();
        assert_eq!(
            fs::read(temp.path().join("bin/vmlinux")).unwrap(),
            b"capsule kernel"
        );
        assert_eq!(
            fs::read(temp.path().join("browser-vm/image-set/vmlinux")).unwrap(),
            b"kernel"
        );
    }

    #[test]
    fn browser_image_foreign_paths_are_actionable() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("bin")).unwrap();
        fs::write(temp.path().join("bin/vmlinux"), b"operator-owned").unwrap();
        let (bytes, info) = archive(&arm64_fixture(b"image"));
        mark_dev_home(temp.path());
        assert!(install_archive(temp.path(), &bytes, &info, "darwin-arm64")
            .unwrap_err()
            .to_string()
            .contains("belongs to another installation"));
        assert_eq!(
            fs::read(temp.path().join("bin/vmlinux")).unwrap(),
            b"operator-owned"
        );
        assert!(!temp.path().join("browser-vm").exists());
    }

    #[test]
    fn browser_image_failed_atomic_replacement_keeps_old_directory() {
        let temp = tempfile::tempdir().unwrap();
        let dest = temp.path().join("installed");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("good"), b"preserved").unwrap();
        assert!(replace_directory(&temp.path().join("absent"), &dest).is_err());
        assert_eq!(fs::read(dest.join("good")).unwrap(), b"preserved");
    }

    #[cfg(unix)]
    #[test]
    fn browser_image_ended_install_lock_is_free_while_a_command_spawned_under_it_runs() {
        use crate::host_lock::test_support::{lock_is_free, SpawnedWhileOpen};

        let temp = tempfile::tempdir().unwrap();
        let lock = lock_installation(temp.path()).unwrap();
        let path = temp.path().join(".browser-image-install.lock");
        let _command = SpawnedWhileOpen::new(&path);
        drop(lock);
        assert!(
            lock_is_free(&path),
            "the next install must not wait for a command spawned under the last"
        );
    }

    #[test]
    fn browser_image_retry_cleans_abandoned_stage_and_preserves_runtime_state() {
        let temp = tempfile::tempdir().unwrap();
        let abandoned = temp
            .path()
            .join("browser-vm")
            .join(format!("{STAGING_PREFIX}interrupted"));
        fs::create_dir_all(abandoned.join(NAME)).unwrap();
        fs::write(abandoned.join(NAME).join("rootfs.ext4"), b"partial").unwrap();
        fs::write(temp.path().join("browser-vm/profile-state"), b"user-state").unwrap();
        let (bytes, info) = archive(&arm64_fixture(b"complete-image"));
        mark_dev_home(temp.path());
        install_archive(temp.path(), &bytes, &info, "darwin-arm64").unwrap();
        assert!(!abandoned.exists());
        assert_eq!(
            fs::read(temp.path().join("browser-vm/profile-state")).unwrap(),
            b"user-state"
        );
        verify_installed(temp.path(), &info, "darwin-arm64").unwrap();
    }

    #[test]
    fn browser_image_requires_exact_release_metadata_before_fetch() {
        let (_, info) = archive(&arm64_fixture(b"image"));
        let mut manifest = manifest(&info);
        component_info(&manifest, "darwin-arm64").unwrap();
        assert!(component_info(&manifest, "linux-arm64").is_err());
        manifest
            .external
            .get_mut(NAME)
            .unwrap()
            .platforms
            .insert("*".into(), info.clone());
        assert!(component_info(&manifest, "linux-arm64").is_err());
        manifest
            .external
            .get_mut(NAME)
            .unwrap()
            .platforms
            .get_mut("darwin-arm64")
            .unwrap()
            .checksum = None;
        assert!(component_info(&manifest, "darwin-arm64").is_err());
        manifest.external.clear();
        assert!(component_info(&manifest, "darwin-arm64")
            .err()
            .unwrap()
            .to_string()
            .contains("release package is unavailable"));
    }

    #[test]
    fn browser_image_invalid_published_bundle_metadata_preserves_existing_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let (bytes, info) = archive(&arm64_fixture(b"working-image"));
        mark_dev_home(temp.path());
        install_archive(temp.path(), &bytes, &info, "darwin-arm64").unwrap();
        let base = serde_json::to_value(&info).unwrap();
        for (key, value) in [
            ("size", json!(0)),
            ("size", json!(MAX_ARCHIVE_SIZE + 1)),
            ("checksum", json!("sha256:placeholder")),
            ("checksum", Value::Null),
            ("release_path", json!("../image.tar.gz")),
            ("release_path", Value::Null),
            ("extract_path", json!("../image")),
            ("install_path", json!("browser-vm")),
            ("strategy", json!("local-copy")),
            ("binary_path", json!("vmlinux")),
        ] {
            let mut invalid = base.clone();
            invalid[key] = value;
            let invalid: PlatformInfo = serde_json::from_value(invalid).unwrap();
            assert!(
                install_archive(temp.path(), &bytes, &invalid, "darwin-arm64").is_err(),
                "{key}"
            );
            verify_installed(temp.path(), &info, "darwin-arm64").unwrap();
        }
        let mut invalid = info.clone();
        invalid.checksum = Some(format!("sha256:{}", "0".repeat(64)));
        assert!(install_archive(temp.path(), &bytes, &invalid, "darwin-arm64").is_err());
        verify_installed(temp.path(), &info, "darwin-arm64").unwrap();
    }

    #[tokio::test]
    async fn browser_image_existing_verified_manual_paths_survive_missing_release_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let data = temp.path().join("legacy");
        fs::create_dir_all(data.join("browser-vm")).unwrap();
        fs::create_dir_all(data.join("bin")).unwrap();
        fs::create_dir(&source).unwrap();
        let platform = super::super::detect_platform();
        let target = match guest_platform(&platform) {
            Ok(target) => target,
            Err(_) => return,
        };
        let mut files = arm64_fixture(b"existing-image");
        let mut receipt: Value = serde_json::from_slice(&files[0].1).unwrap();
        receipt["target_platform"] = json!(target);
        files[0].1 = serde_json::to_vec(&receipt).unwrap();
        for (name, bytes) in &files {
            fs::write(source.join(name), bytes).unwrap();
        }
        for (alias, file) in aliases(&platform) {
            #[cfg(unix)]
            std::os::unix::fs::symlink(source.join(file), data.join(alias)).unwrap();
        }
        // A non-dev Home refuses a manually staged image without a release.
        assert!(
            super::super::ensure_browser_vm_image_for_local_engine(&data)
                .await
                .unwrap_err()
                .to_string()
                .contains("installed signed release")
        );
        fs::write(
            data.join("components.json"),
            br#"{"external":{},"profiles":{}}"#,
        )
        .unwrap();
        assert!(
            super::super::ensure_browser_vm_image_for_local_engine(&data)
                .await
                .unwrap_err()
                .to_string()
                .contains("installed signed release")
        );
        fs::write(data.join("config.toml"), b"dev_mode = true\n").unwrap();
        // Explicit source Home mode admits a complete local image without a fetch path.
        super::super::ensure_browser_vm_image_for_local_engine(&data)
            .await
            .unwrap();
        fs::write(
            data.join("components.json"),
            br#"{"external":{},"profiles":{}}"#,
        )
        .unwrap();
        super::super::ensure_browser_vm_image_for_local_engine(&data)
            .await
            .unwrap();
        for (name, bytes) in &files {
            assert_eq!(fs::read(source.join(name)).unwrap(), *bytes);
        }
        assert!(!data.join(INSTALL_PATH).exists());
        fs::write(source.join("initrd"), b"mixed-initrd").unwrap();
        assert!(
            super::super::ensure_browser_vm_image_for_local_engine(&data)
                .await
                .unwrap_err()
                .to_string()
                .contains("metadata is unavailable")
        );
        let fresh = temp.path().join("fresh");
        let err = super::super::ensure_browser_vm_image_for_local_engine(&fresh)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("installed signed release"));
        assert!(!fresh.exists());
    }

    #[test]
    fn browser_image_manual_aliases_verify_the_guest_kernel_on_each_host() {
        for platform in ["darwin-arm64", "linux-arm64", "linux-amd64"] {
            let temp = tempfile::tempdir().unwrap();
            let data = temp.path();
            let source = data.join("source");
            fs::create_dir_all(data.join("browser-vm")).unwrap();
            fs::create_dir_all(data.join("bin")).unwrap();
            fs::create_dir(&source).unwrap();
            let mut files = arm64_fixture(b"manual-image");
            let mut receipt: Value = serde_json::from_slice(&files[0].1).unwrap();
            receipt["target_platform"] = json!(guest_platform(platform).unwrap());
            files[0].1 = serde_json::to_vec(&receipt).unwrap();
            for (name, bytes) in &files {
                fs::write(source.join(name), bytes).unwrap();
            }
            for (alias, file) in aliases(platform) {
                #[cfg(unix)]
                std::os::unix::fs::symlink(source.join(file), data.join(alias)).unwrap();
            }
            if platform.starts_with("linux-") {
                // The capsule VM kernel is a separate artifact from the Browser guest.
                fs::write(data.join("bin/vmlinux"), b"capsule-kernel").unwrap();
            }
            verify_legacy_or_missing_release(data, platform).unwrap();
            if platform.starts_with("linux-") {
                fs::remove_file(data.join("browser-vm/vmlinux")).unwrap();
                fs::write(data.join("bin/vmlinux"), b"kernel").unwrap();
                verify_legacy_or_missing_release(data, platform).unwrap();
                #[cfg(unix)]
                std::os::unix::fs::symlink(
                    source.join("missing-kernel"),
                    data.join("browser-vm/vmlinux"),
                )
                .unwrap();
                assert!(verify_legacy_or_missing_release(data, platform).is_err());
                fs::remove_file(data.join("browser-vm/vmlinux")).unwrap();
                #[cfg(unix)]
                std::os::unix::fs::symlink(source.join("vmlinux"), data.join("browser-vm/vmlinux"))
                    .unwrap();
            }
            fs::write(source.join("vmlinux"), b"mutated").unwrap();
            assert!(verify_legacy_or_missing_release(data, platform).is_err());
        }
    }

    #[tokio::test]
    async fn browser_image_missing_trusted_source_keeps_working_set() {
        let temp = tempfile::tempdir().unwrap();
        let (old, info) = archive(&arm64_fixture(b"working-image"));
        mark_dev_home(temp.path());
        let platform = super::super::detect_platform();
        if platform != "darwin-arm64" && platform != "linux-arm64" {
            return;
        }
        install_archive(temp.path(), &old, &info, &platform).unwrap();
        let (_, new_info) = archive(&arm64_fixture(b"new-image"));
        assert!(super::super::install_first_party_component_via_carrier(
            temp.path(),
            &crate::capsule_record::AdmittedRow::for_test(NAME, &new_info),
            &temp.path().join(INSTALL_PATH),
            super::super::FirstPartyCarrierContext::Setup,
        )
        .await
        .is_err());
        verify_installed(temp.path(), &info, &platform).unwrap();
    }

    #[test]
    fn browser_image_packaging_output_installs_with_existing_component_contract() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        fs::create_dir(&source).unwrap();
        for (name, bytes) in arm64_fixture(b"fixture-image-never-launched") {
            fs::write(source.join(name), bytes).unwrap();
        }
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let archive = temp.path().join("image.tar.gz");
        let metadata = temp.path().join("components.json");
        let run = || {
            std::process::Command::new("python3")
                .arg(repo.join("scripts/package-browser-vm-image.py"))
                .arg("--image-dir")
                .arg(&source)
                .args([
                    "--platform",
                    "darwin-arm64",
                    "--release-path",
                    "test/browser-image.tar.gz",
                ])
                .arg("--archive")
                .arg(&archive)
                .arg("--manifest-output")
                .arg(&metadata)
                .env("ELASTOS_DEBUGFS_BIN", temp.path().join("absent-debugfs"))
                .output()
                .unwrap()
        };
        let output = run();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let first_archive = fs::read(&archive).unwrap();
        let first_metadata = fs::read(&metadata).unwrap();
        let output = run();
        assert!(output.status.success());
        assert_eq!(
            fs::read(&archive).unwrap(),
            first_archive,
            "archive must reproduce byte-for-byte"
        );
        assert_eq!(fs::read(&metadata).unwrap(), first_metadata);
        let manifest: ComponentsManifest = serde_json::from_slice(&first_metadata).unwrap();
        let info = component_info(&manifest, "darwin-arm64").unwrap();
        let installed = temp.path().join("installed");
        install_archive(&installed, &first_archive, info, "darwin-arm64").unwrap();
        verify_installed(&installed, info, "darwin-arm64").unwrap();
        fs::write(source.join("vmlinux"), b"wrong-kernel").unwrap();
        assert!(!run().status.success());
        assert_eq!(fs::read(&archive).unwrap(), first_archive);
        assert_eq!(fs::read(&metadata).unwrap(), first_metadata);
    }

    fn cache_fixture(path: &Path) -> [PathBuf; 4] {
        fs::create_dir_all(path).unwrap();
        for (name, bytes) in arm64_fixture(b"working-image") {
            fs::write(path.join(name), bytes).unwrap();
        }
        let paths = FILES.map(|name| path.join(name));
        // The image identity detects a same-size, mtime-restored rewrite by
        // ctime; each test mutation must land in a later ctime tick.
        wait_for_later_ctime(&paths);
        paths
    }

    #[test]
    fn browser_image_startup_skips_unconfigured_or_missing_images() {
        for platform in ["darwin-arm64", "linux-arm64"] {
            let temp = tempfile::tempdir().unwrap();
            assert!(start_background_verification(temp.path(), platform).is_none());
            fs::create_dir_all(temp.path().join("config")).unwrap();
            fs::write(temp.path().join("config/browser-engine-adapter.json"),
                br#"{"adapters":[{"kind":"chromium_microvm","supervisor":{"program":"browser-vm-launcher"}}]}"#).unwrap();
            assert!(start_background_verification(temp.path(), platform).is_none());
            let (bytes, info) = archive(&arm64_fixture(b"startup-image"));
            mark_dev_home(temp.path());
            install_archive(temp.path(), &bytes, &info, platform).unwrap();
            fs::remove_file(temp.path().join("config/browser-engine-adapter.json")).unwrap();
            assert!(start_background_verification(temp.path(), platform).is_none());
            fs::write(
                temp.path().join("config/browser-engine-adapter.json"),
                br#"{"adapters":[]}"#,
            )
            .unwrap();
            assert!(start_background_verification(temp.path(), platform).is_none());
        }
    }

    #[test]
    fn browser_image_verification_keeps_other_homes_and_missing_opens_independent() {
        use std::sync::mpsc;
        use std::time::Duration;
        let temp = tempfile::tempdir().unwrap();
        let first = cache_fixture(&temp.path().join("first"));
        let second = cache_fixture(&temp.path().join("second"));
        let missing = FILES.map(|name| temp.path().join("missing").join(name));
        let cache = Mutex::new(VecDeque::new());
        let (entered, started) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        std::thread::scope(|scope| {
            let (cache, first) = (&cache, &first);
            let hashing = scope.spawn(move || {
                verify_cached_payload_in(cache, first, "darwin-arm64", "legacy", || {
                    entered.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(5)).unwrap();
                    verify_payload_paths(first, "darwin-arm64")
                })
            });
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            let other = scope.spawn(move || {
                let digests =
                    verify_cached_payload_in(cache, &second, "darwin-arm64", "legacy", || {
                        verify_payload_paths(&second, "darwin-arm64")
                    })
                    .unwrap();
                verified_seed_identity_in(cache, &second[1], "darwin-arm64").unwrap();
                assert!(verify_cached_payload_in(
                    cache,
                    &missing,
                    "darwin-arm64",
                    "legacy",
                    || { panic!("an absent image returns before hashing") }
                )
                .is_err());
                done.send(digests).unwrap();
            });
            let independent = finished.recv_timeout(Duration::from_millis(500));
            release.send(()).unwrap();
            hashing.join().unwrap().unwrap();
            other.join().unwrap();
            assert!(
                independent.is_ok(),
                "one Home held another Home's admission: {independent:?}"
            );
        });
    }

    #[tokio::test]
    async fn browser_image_background_verification_and_open_share_one_hash_on_each_host() {
        use std::sync::{atomic::AtomicUsize, mpsc};
        use std::time::Duration;
        for platform in ["darwin-arm64", "linux-arm64"] {
            let temp = tempfile::tempdir().unwrap();
            let paths = cache_fixture(temp.path());
            let cache = Arc::new(Mutex::new(VecDeque::new()));
            let count = Arc::new(AtomicUsize::new(0));
            let (entered, started) = mpsc::channel();
            let (release, released) = mpsc::channel();
            let (background_cache, background_paths, background_count) =
                (cache.clone(), paths.clone(), count.clone());
            let worker = BackgroundVerification::spawn(platform.into(), move |cancelled| {
                verify_cached_payload_in(
                    &background_cache,
                    &background_paths,
                    platform,
                    "legacy",
                    || {
                        background_count.fetch_add(1, Ordering::SeqCst);
                        entered.send(()).unwrap();
                        released.recv_timeout(Duration::from_secs(5)).unwrap();
                        verify_payload_paths_with_cancel(
                            &background_paths,
                            platform,
                            Some(cancelled),
                        )
                    },
                )
                .unwrap();
                Ok(())
            })
            .unwrap();
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            let (opening, opened) = mpsc::channel();
            let (done, finished) = mpsc::channel();
            std::thread::scope(|scope| {
                let open = scope.spawn(|| {
                    opening.send(()).unwrap();
                    let digests =
                        verify_cached_payload_in(&cache, &paths, platform, "legacy", || {
                            count.fetch_add(1, Ordering::SeqCst);
                            verify_payload_paths(&paths, platform)
                        })
                        .unwrap();
                    done.send(()).unwrap();
                    digests
                });
                opened.recv_timeout(Duration::from_secs(5)).unwrap();
                assert!(
                    matches!(finished.try_recv(), Err(mpsc::TryRecvError::Empty)),
                    "open must wait for background verification"
                );
                release.send(()).unwrap();
                assert_eq!(open.join().unwrap()[0], sha(b"working-image"));
            });
            worker.shutdown().await;
            assert_eq!(count.load(Ordering::SeqCst), 1, "{platform}");
            let digests = verify_cached_payload_in(&cache, &paths, platform, "legacy", || {
                panic!("unchanged identity must reuse process-owned digests")
            })
            .unwrap();
            assert_eq!(digests[0], sha(b"working-image"));
        }
    }

    #[tokio::test]
    async fn browser_image_home_start_warms_released_and_legacy_sets_on_each_host() {
        for platform in ["darwin-arm64", "linux-arm64"] {
            for released in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let data = temp.path();
                mark_dev_home(data);
                let (bytes, info) = archive(&arm64_fixture(b"startup-image"));
                install_archive(data, &bytes, &info, platform).unwrap();
                fs::create_dir_all(data.join("config")).unwrap();
                fs::write(data.join("config/browser-engine-adapter.json"),
                    br#"{"adapters":[{"kind":"chromium_microvm","supervisor":{"program":"browser-vm-launcher"}}]}"#).unwrap();
                if released {
                    let manifest = json!({"external": {NAME: {"install_path": INSTALL_PATH,
                        "platforms": {platform: info}}}, "profiles": {}});
                    fs::write(
                        data.join("components.json"),
                        serde_json::to_vec(&manifest).unwrap(),
                    )
                    .unwrap();
                }
                let mut worker = start_background_verification(data, platform).unwrap();
                worker.worker.take().unwrap().join().unwrap();
                let paths = if released {
                    FILES.map(|name| data.join(INSTALL_PATH).join(name))
                } else {
                    let names = aliases(platform);
                    [
                        data.join(names[1].0),
                        data.join(names[0].0),
                        data.join(names[2].0),
                        data.join(names[3].0),
                    ]
                };
                let release = if released {
                    serde_json::to_string(&info).unwrap()
                } else {
                    "legacy".into()
                };
                let digests = verify_cached_payload(&paths, platform, &release, None, || {
                    panic!("Home startup must fill the same cache used by Browser open")
                })
                .unwrap();
                assert_eq!(digests[0], sha(b"startup-image"));
                assert!(!data
                    .join(INSTALL_PATH)
                    .join(".elastos-verified-identity.json")
                    .exists());
                worker.shutdown().await;
            }
        }
        let fresh = tempfile::tempdir().unwrap();
        assert!(start_background_verification(fresh.path(), "linux-amd64").is_none());
        assert!(start_background_verification(fresh.path(), "windows-amd64").is_none());
    }

    #[tokio::test]
    async fn browser_image_background_shutdown_cancels_and_joins_verification() {
        use std::sync::mpsc;
        let (entered, started) = mpsc::channel();
        let (done, finished) = mpsc::channel();
        let worker = BackgroundVerification::spawn("darwin-arm64".into(), move |cancelled| {
            entered.send(()).unwrap();
            while !cancelled.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            assert!(hash_reader(&mut std::io::Cursor::new(b"image"), Some(cancelled)).is_err());
            done.send(()).unwrap();
            Ok(())
        })
        .unwrap();
        started
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        worker.shutdown().await;
        finished.try_recv().unwrap();
    }

    #[test]
    fn browser_image_waiters_are_released_when_verifier_cancels_or_panics() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        for panic in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let paths = cache_fixture(temp.path());
            let cache = Arc::new(Mutex::new(VecDeque::new()));
            let (entered, started) = mpsc::channel();
            let (background_cache, background_paths) = (cache.clone(), paths.clone());
            let mut worker =
                BackgroundVerification::spawn("darwin-arm64".into(), move |cancelled| {
                    verify_cached_payload_in_with_cancel(
                        &background_cache,
                        &background_paths,
                        "darwin-arm64",
                        "legacy",
                        Some(cancelled),
                        || {
                            entered.send(()).unwrap();
                            while !cancelled.load(Ordering::Acquire) {
                                std::thread::yield_now();
                            }
                            assert!(!panic, "fixture verifier panic");
                            verify_payload_paths_with_cancel(
                                &background_paths,
                                "darwin-arm64",
                                Some(cancelled),
                            )
                        },
                    )
                    .map(|_| ())
                })
                .unwrap();
            started.recv_timeout(Duration::from_secs(5)).unwrap();
            std::thread::scope(|scope| {
                let open = scope.spawn(|| {
                    verify_cached_payload_in(&cache, &paths, "darwin-arm64", "legacy", || {
                        panic!("a waiter receives the active verifier's failure")
                    })
                });
                let deadline = Instant::now() + Duration::from_secs(5);
                while Arc::strong_count(&cache.lock().unwrap()[0].verification) < 3 {
                    assert!(
                        Instant::now() < deadline,
                        "Browser open did not join its verifier"
                    );
                    std::thread::yield_now();
                }
                let join = worker.worker.take().unwrap();
                drop(worker);
                assert_eq!(join.join().is_err(), panic);
                let error = open.join().unwrap().unwrap_err().to_string();
                assert!(error.contains("not verified"), "{error}");
            });
            assert!(cache.lock().unwrap().is_empty());
            verify_cached_payload_in(&cache, &paths, "darwin-arm64", "legacy", || {
                verify_payload_paths(&paths, "darwin-arm64")
            })
            .unwrap();
        }
    }

    #[tokio::test]
    async fn browser_image_cancelled_background_waiter_leaves_foreground_hash_running() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        let temp = tempfile::tempdir().unwrap();
        let paths = cache_fixture(temp.path());
        let cache = Arc::new(Mutex::new(VecDeque::new()));
        let (entered, started) = mpsc::channel();
        let (release, released) = mpsc::channel();
        let (foreground_cache, foreground_paths) = (cache.clone(), paths.clone());
        let foreground = std::thread::spawn(move || {
            verify_cached_payload_in(
                &foreground_cache,
                &foreground_paths,
                "darwin-arm64",
                "legacy",
                || {
                    entered.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(5)).unwrap();
                    verify_payload_paths(&foreground_paths, "darwin-arm64")
                },
            )
        });
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let background_cache = cache.clone();
        let worker = BackgroundVerification::spawn("darwin-arm64".into(), move |cancelled| {
            verify_cached_payload_in_with_cancel(
                &background_cache,
                &paths,
                "darwin-arm64",
                "legacy",
                Some(cancelled),
                || panic!("background startup joins the foreground hash"),
            )
            .map(|_| ())
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(&cache.lock().unwrap()[0].verification) < 3 {
            assert!(
                Instant::now() < deadline,
                "background verifier did not join"
            );
            std::thread::yield_now();
        }
        let stopped = tokio::time::timeout(Duration::from_millis(500), worker.shutdown()).await;
        release.send(()).unwrap();
        foreground.join().unwrap().unwrap();
        assert!(stopped.is_ok(), "shutdown waited for another worker's hash");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn browser_image_background_linux_priority_is_thread_local_and_idle() {
        let foreground_nice = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        let foreground_io = unsafe { libc::syscall(libc::SYS_ioprio_get, 1, 0) };
        let thread = std::thread::spawn(|| {
            lower_background_priority("linux-arm64").unwrap();
            assert_eq!(unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) }, 19);
            assert_eq!(
                unsafe { libc::syscall(libc::SYS_ioprio_get, 1, 0) } >> 13,
                3
            );
        });
        thread.join().unwrap();
        assert_eq!(
            unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) },
            foreground_nice
        );
        assert_eq!(
            unsafe { libc::syscall(libc::SYS_ioprio_get, 1, 0) },
            foreground_io
        );
    }

    #[test]
    fn browser_image_concurrent_opens_share_one_verification() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc,
        };
        let temp = tempfile::tempdir().unwrap();
        let paths = cache_fixture(temp.path());
        let cache = Mutex::new(VecDeque::new());
        let count = AtomicUsize::new(0);
        let (entered, started) = mpsc::channel();
        let (release, released) = mpsc::channel();
        std::thread::scope(|scope| {
            let (cache_ref, paths_ref, count_ref) = (&cache, &paths, &count);
            let first = scope.spawn(move || {
                verify_cached_payload_in(cache_ref, paths_ref, "darwin-arm64", "legacy", || {
                    count_ref.fetch_add(1, Ordering::SeqCst);
                    entered.send(()).unwrap();
                    released.recv().unwrap();
                    verify_payload_paths(paths_ref, "darwin-arm64")
                })
            });
            started.recv().unwrap();
            let second = scope.spawn(|| {
                verify_cached_payload_in(&cache, &paths, "darwin-arm64", "legacy", || {
                    count.fetch_add(1, Ordering::SeqCst);
                    verify_payload_paths(&paths, "darwin-arm64")
                })
            });
            release.send(()).unwrap();
            first.join().unwrap().unwrap();
            second.join().unwrap().unwrap();
        });
        assert_eq!(count.load(Ordering::SeqCst), 1);
        verify_cached_payload_in(&cache, &paths, "darwin-arm64", "legacy", || {
            panic!("the completed verification must remain cached")
        })
        .unwrap();
    }

    #[test]
    fn browser_image_cache_reuses_unchanged_set_and_invalidates_release_receipt_and_replacement() {
        for platform in ["darwin-arm64", "linux-arm64"] {
            let temp = tempfile::tempdir().unwrap();
            let paths = cache_fixture(temp.path());
            let cache = Mutex::new(VecDeque::new());
            let count = std::cell::Cell::new(0);
            let check = |release| {
                verify_cached_payload_in(&cache, &paths, platform, release, || {
                    count.set(count.get() + 1);
                    verify_payload_paths(&paths, platform)
                })
            };
            check("release-one").unwrap();
            check("release-one").unwrap();
            assert_eq!(
                count.get(),
                1,
                "unchanged set must reuse its verified result"
            );
            check("release-two").unwrap();
            assert_eq!(
                count.get(),
                2,
                "selected release changes require a fresh verification"
            );
            let replacement = temp.path().join("replacement");
            fs::write(&replacement, fs::read(&paths[1]).unwrap()).unwrap();
            fs::rename(&replacement, &paths[1]).unwrap();
            check("release-two").unwrap();
            assert_eq!(
                count.get(),
                3,
                "same-byte replacement must invalidate the cache"
            );
            let old_receipt = fs::read(&paths[0]).unwrap();
            let mut receipt: Value = serde_json::from_slice(&old_receipt).unwrap();
            receipt["target_platform"] = json!("linux-amd64");
            fs::write(&paths[0], serde_json::to_vec(&receipt).unwrap()).unwrap();
            assert!(check("release-two").is_err());
            assert!(cache.lock().unwrap().is_empty());
            fs::write(&paths[0], old_receipt).unwrap();
            check("release-two").unwrap();
            assert_eq!(count.get(), 5);
        }
    }

    #[test]
    fn browser_image_cache_rejects_same_size_mutation_with_restored_mtime_and_keeps_failures_uncached(
    ) {
        for platform in ["darwin-arm64", "linux-arm64"] {
            let temp = tempfile::tempdir().unwrap();
            let paths = cache_fixture(temp.path());
            let cache = Mutex::new(VecDeque::new());
            let count = std::cell::Cell::new(0);
            let check = || {
                verify_cached_payload_in(&cache, &paths, platform, "legacy", || {
                    count.set(count.get() + 1);
                    verify_payload_paths(&paths, platform)
                })
            };
            check().unwrap();
            let before = fs::metadata(&paths[1]).unwrap();
            fs::write(&paths[1], b"changed-image").unwrap();
            fs::File::open(&paths[1])
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(before.modified().unwrap()))
                .unwrap();
            assert_eq!(before.len(), fs::metadata(&paths[1]).unwrap().len());
            assert_eq!(
                before.modified().unwrap(),
                fs::metadata(&paths[1]).unwrap().modified().unwrap()
            );
            assert!(
                check().is_err(),
                "same-size mutation must fail before admission"
            );
            assert!(check().is_err(), "a failed verification must run again");
            assert_eq!(count.get(), 3);
            assert!(cache.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn browser_image_cache_rejects_mutation_between_verification_and_admission() {
        let temp = tempfile::tempdir().unwrap();
        let paths = cache_fixture(temp.path());
        let cache = Mutex::new(VecDeque::new());
        let result = verify_cached_payload_in(&cache, &paths, "darwin-arm64", "legacy", || {
            let digests = verify_payload_paths(&paths, "darwin-arm64")?;
            fs::write(&paths[1], b"changed-image")?;
            Ok(digests)
        });
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("changed during verification"));
        assert!(cache.lock().unwrap().is_empty());
    }

    #[test]
    fn browser_image_cache_rejects_receipt_mutation_during_verification() {
        let temp = tempfile::tempdir().unwrap();
        let paths = cache_fixture(temp.path());
        let cache = Mutex::new(VecDeque::new());
        let result = verify_cached_payload_in(&cache, &paths, "darwin-arm64", "legacy", || {
            let digests = verify_payload_paths(&paths, "darwin-arm64")?;
            let receipt = fs::read_to_string(&paths[0])?;
            let changed = receipt.replace("linux-arm64", "linux-amd64");
            assert_ne!(receipt, changed);
            assert_eq!(receipt.len(), changed.len());
            fs::write(&paths[0], changed)?;
            Ok(digests)
        });
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("changed during verification"));
        assert!(cache.lock().unwrap().is_empty());
    }

    #[test]
    fn browser_image_cold_admission_keeps_staging_receipt_digest_and_check_time() {
        let temp = tempfile::tempdir().unwrap();
        let paths = cache_fixture(temp.path());
        let cache = Mutex::new(VecDeque::new());
        let digests = verify_payload_paths(&paths, "darwin-arm64").unwrap();
        // Pin the staging observation to a racy time. Admission happens after
        // the window, as can occur while sync_all completes a cold install.
        *digests.checked_at.lock().unwrap() = std::time::UNIX_EPOCH;
        let mut receipt = fs::read(&paths[0]).unwrap();
        receipt[0] ^= 1;
        fs::write(&paths[0], receipt).unwrap();
        let identities = image_identities(&paths).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(10);
        assert!(!set_matches_identities_at(&paths, &identities, &digests, None, later).unwrap());
        // The cache key sees the rewritten metadata, modelling a staging to
        // installed-path collision; only the original parsed digest can reject it.
        assert!(
            verify_cached_payload_in(&cache, &paths, "darwin-arm64", "legacy", || { Ok(digests) })
                .is_err()
        );
        assert!(cache.lock().unwrap().is_empty());
    }

    #[test]
    fn browser_image_cache_checks_bytes_when_metadata_cannot_distinguish_a_rewrite() {
        for index in 0..FILES.len() {
            let temp = tempfile::tempdir().unwrap();
            let paths = cache_fixture(temp.path());
            let cache = Mutex::new(VecDeque::new());
            verify_cached_payload_in(&cache, &paths, "darwin-arm64", "legacy", || {
                verify_payload_paths(&paths, "darwin-arm64")
            })
            .unwrap();
            let (digests, observed_at) = {
                let entries = cache.lock().unwrap();
                let digests = entries[0]
                    .verification
                    .result
                    .get()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .clone();
                // Force a racy baseline without depending on test scheduling.
                let observed_at = std::time::UNIX_EPOCH;
                *digests.checked_at.lock().unwrap() = observed_at;
                (digests, observed_at)
            };
            let mut bytes = fs::read(&paths[index]).unwrap();
            bytes[0] ^= 1;
            fs::write(&paths[index], bytes).unwrap();
            // Model a coarse-clock collision on every host: retain the admitted
            // digest, but give the cache the exact metadata of the changed file.
            let identities = image_identities(&paths).unwrap();
            assert!(!set_matches_identities(&paths, &identities, &digests, None).unwrap());
            assert_eq!(*digests.checked_at.lock().unwrap(), observed_at);
            cache.lock().unwrap()[0].key.identities = identities;
            assert!(verified_seed_identity_in(&cache, &paths[1], "darwin-arm64").is_err());
            let mut verified = false;
            assert!(
                verify_cached_payload_in(&cache, &paths, "darwin-arm64", "legacy", || {
                    verified = true;
                    verify_payload_paths(&paths, "darwin-arm64")
                })
                .is_err()
            );
            assert!(
                verified,
                "a stale completed entry must be evicted and verified again"
            );
            assert!(cache.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn browser_image_cache_clears_racy_window_only_after_checking_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let paths = cache_fixture(temp.path());
        let observed_at = std::time::UNIX_EPOCH;
        let identities = image_identities(&paths).unwrap();
        let mut digests = verify_payload_paths(&paths, "darwin-arm64").unwrap();
        *digests.checked_at.lock().unwrap() = observed_at;
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(10);
        // The wall clock advances without a sleep. A still-racy admission must
        // check bytes even when the metadata has since aged past the window.
        let original = digests.receipt.clone();
        digests.receipt = "wrong digest".into();
        assert!(!set_matches_identities_at(&paths, &identities, &digests, None, later).unwrap());
        digests.receipt = original;
        assert!(set_matches_identities_at(&paths, &identities, &digests, None, later).unwrap());
        assert_eq!(*digests.checked_at.lock().unwrap(), later);
        // Once a mature identity has passed its content check, wrong digests
        // prove that steady-state reuse performs no further file hashing.
        digests.receipt = "unused digest".into();
        digests.artifacts = std::array::from_fn(|_| "unused digest".into());
        assert!(set_matches_identities_at(&paths, &identities, &digests, None, later).unwrap());
    }

    #[test]
    fn browser_image_launch_identity_requires_process_admission_and_binds_link_and_target() {
        use std::os::unix::fs::symlink;
        for platform in ["darwin-arm64", "linux-arm64"] {
            let temp = tempfile::tempdir().unwrap();
            let paths = cache_fixture(temp.path());
            let cache = Mutex::new(VecDeque::new());
            let alias = temp.path().join("seed-link");
            symlink(&paths[1], &alias).unwrap();
            assert!(verified_seed_identity_in(&cache, &alias, platform).is_err());
            verify_cached_payload_in(&cache, &paths, platform, "legacy", || {
                verify_payload_paths(&paths, platform)
            })
            .unwrap();
            let identity = verified_seed_identity_in(&cache, &alias, platform).unwrap();
            identity.check(&alias).unwrap();
            let replacement = temp.path().join("replacement-link");
            symlink(&paths[1], &replacement).unwrap();
            fs::rename(replacement, &alias).unwrap();
            assert!(identity
                .check(&alias)
                .unwrap_err()
                .contains("changed after Runtime admission"));
            let identity = verified_seed_identity_in(&cache, &alias, platform).unwrap();
            identity.check(&alias).unwrap();

            wait_for_later_ctime(std::slice::from_ref(&alias));
            fs::remove_file(&alias).unwrap();
            symlink(&paths[1], &alias).unwrap();
            assert!(identity
                .check(&alias)
                .unwrap_err()
                .contains("changed after Runtime admission"));
            // The unchanged target can be admitted through the new link.
            let identity = verified_seed_identity_in(&cache, &alias, platform).unwrap();
            fs::write(&paths[1], b"changed-image").unwrap();
            assert!(identity.check(&alias).is_err());
            assert!(verified_seed_identity_in(&cache, &alias, platform).is_err());
            assert!(
                verify_cached_payload_in(&cache, &paths, platform, "legacy", || {
                    verify_payload_paths(&paths, platform)
                })
                .is_err(),
                "a modified rootfs must still fail Runtime launch admission"
            );
        }
    }

    #[test]
    fn browser_image_cache_keeps_other_home_admission_after_eviction() {
        let temp = tempfile::tempdir().unwrap();
        let first = cache_fixture(&temp.path().join("first-home"));
        verify_cached_payload(&first, "darwin-arm64", "legacy", None, || {
            verify_payload_paths(&first, "darwin-arm64")
        })
        .unwrap();
        for index in 0..VERIFIED_SET_CACHE_LIMIT + 1 {
            let paths = cache_fixture(&temp.path().join(format!("other-home-{index}")));
            verify_cached_payload(&paths, "darwin-arm64", "legacy", None, || {
                verify_payload_paths(&paths, "darwin-arm64")
            })
            .unwrap();
            verified_seed_identity(&paths[1], "darwin-arm64").unwrap();
        }
        verified_seed_identity(&first[1], "darwin-arm64").unwrap();
        verify_cached_payload(&first, "darwin-arm64", "legacy", None, || {
            panic!("other Homes must retain this Home's verification")
        })
        .unwrap();
    }

    #[test]
    fn browser_image_cache_has_total_limit_across_image_sets() {
        let temp = tempfile::tempdir().unwrap();
        let cache = Mutex::new(VecDeque::new());
        let mut sets = Vec::new();
        for index in 0..33 {
            let paths = cache_fixture(&temp.path().join(format!("home-{index}")));
            verify_cached_payload_in(&cache, &paths, "darwin-arm64", "legacy", || {
                verify_payload_paths(&paths, "darwin-arm64")
            })
            .unwrap();
            sets.push(paths);
        }
        assert_eq!(cache.lock().unwrap().len(), 32);
        let cached = cache.lock().unwrap();
        assert_eq!(cached.front().unwrap().key.paths, sets[1]);
        assert_eq!(cached.back().unwrap().key.paths, sets[32]);
        drop(cached);
        verify_cached_payload_in(&cache, &sets[32], "darwin-arm64", "legacy", || {
            panic!("the newest set must remain cached")
        })
        .unwrap();
        let called = std::cell::Cell::new(false);
        verify_cached_payload_in(&cache, &sets[0], "darwin-arm64", "legacy", || {
            called.set(true);
            verify_payload_paths(&sets[0], "darwin-arm64")
        })
        .unwrap();
        assert!(
            called.get(),
            "the oldest set must require verification again"
        );
        assert_eq!(cache.lock().unwrap().len(), 32);
    }

    #[test]
    fn browser_image_successful_verification_cache_is_bounded() {
        let temp = tempfile::tempdir().unwrap();
        let cache = Mutex::new(VecDeque::new());
        let mut first = None;
        for index in 0..VERIFIED_SET_CACHE_LIMIT + 1 {
            let paths = FILES.map(|name| temp.path().join(format!("{index}-{name}")));
            let files = arm64_fixture(b"working-image");
            assert_eq!(FILES.len(), files.len(), "cache fixture file count changed");
            for (path, (_, bytes)) in paths.iter().zip(files) {
                fs::write(path, bytes).unwrap();
            }
            verify_cached_payload_in(&cache, &paths, "darwin-arm64", "legacy", || {
                verify_payload_paths(&paths, "darwin-arm64")
            })
            .unwrap();
            if first.is_none() {
                first = Some(paths);
            }
        }
        assert_eq!(cache.lock().unwrap().len(), VERIFIED_SET_CACHE_LIMIT);
        let paths = first.unwrap();
        let called = std::cell::Cell::new(false);
        verify_cached_payload_in(&cache, &paths, "darwin-arm64", "legacy", || {
            called.set(true);
            verify_payload_paths(&paths, "darwin-arm64")
        })
        .unwrap();
        assert!(
            called.get(),
            "the oldest verified set should have been evicted"
        );
    }

    #[test]
    fn browser_image_refuses_before_download_unless_download_and_unpack_fit() {
        // The unpacked estimate covers the root disk the release image builder makes.
        let builder = include_str!("../../../../../scripts/build/build-browser-vm-rootfs.sh");
        let root_disk_mib: u64 = builder
            .split("rootfs_size=\"${ELASTOS_BROWSER_VM_ROOTFS_SIZE:-")
            .nth(1)
            .and_then(|rest| rest.split("M}\"").next())
            .unwrap()
            .parse()
            .unwrap();
        assert!(UNPACKED_SET_BYTES >= (root_disk_mib + 128) * 1024 * 1024);
        // The 2.0.0 Mac image: 868 MiB to download, about 4.2 GB unpacked.
        let archive = 868 * 1024 * 1024;
        let fits = archive + UNPACKED_SET_BYTES + elastos_common::FREE_SPACE_RESERVE_BYTES;
        assert!(image_space(fits, archive, UNPACKED_SET_BYTES).is_ok());
        assert!(image_space(fits - 1, archive, UNPACKED_SET_BYTES).is_err());
        // A 3-7 GB disk once downloaded the whole archive and then failed to unpack.
        assert_eq!(
            image_space(5 * 1024 * 1024 * 1024, archive, UNPACKED_SET_BYTES)
                .unwrap_err()
                .to_string(),
            "the Browser Engine image needs 7.62 GB of free disk space to download and unpack, and 5.37 GB is free"
        );
    }

    #[test]
    fn browser_image_receipts_match_only_the_installed_release_row() {
        let temp = tempfile::tempdir().unwrap();
        mark_dev_home(temp.path());
        let (bytes, info) = archive(&arm64_fixture(b"rootfs"));
        assert!(!receipts_match(temp.path(), &info));
        install_archive(temp.path(), &bytes, &info, "darwin-arm64").unwrap();
        assert!(receipts_match(temp.path(), &info));
        let mut other = info.clone();
        other.checksum = Some(format!("sha256:{}", "0".repeat(64)));
        assert!(!receipts_match(temp.path(), &other));
    }

    #[test]
    fn browser_image_space_check_discards_an_interrupted_unpack_before_measuring() {
        let temp = tempfile::tempdir().unwrap();
        let dest = temp.path().join(INSTALL_PATH);
        let parent = dest.parent().unwrap();
        // Ctrl+C during unpack left a 3 GiB stage (sparse here) next to a set
        // and Browser state that stay.
        let abandoned = parent.join(format!("{STAGING_PREFIX}interrupted"));
        fs::create_dir_all(abandoned.join(NAME)).unwrap();
        fs::File::create(abandoned.join(NAME).join("rootfs.ext4"))
            .unwrap()
            .set_len(3 << 30)
            .unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("rootfs.ext4"), b"working set").unwrap();
        fs::write(parent.join("profile-state"), b"user-state").unwrap();
        fn used(path: &Path) -> u64 {
            fs::read_dir(path)
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    let meta = entry.metadata().unwrap();
                    if meta.is_dir() {
                        used(&entry.path())
                    } else {
                        meta.len()
                    }
                })
                .sum()
        }
        // The disk fits the download and unpack only without the abandoned stage.
        let (archive, unpacked) = (868 << 20, UNPACKED_SET_BYTES);
        let disk = archive
            + unpacked
            + elastos_common::FREE_SPACE_RESERVE_BYTES
            + (1 << 20)
            + used(parent)
            - (3 << 30);
        let free = |path: &Path| -> anyhow::Result<u64> { Ok(disk - used(path)) };
        assert!(image_space(free(parent).unwrap(), archive, unpacked).is_err());
        let info = PlatformInfo {
            size: Some(archive),
            ..serde_json::from_value(json!({})).unwrap()
        };
        require_space_measured(&dest, &info, unpacked, free).unwrap();
        assert!(!abandoned.exists());
        assert_eq!(fs::read(dest.join("rootfs.ext4")).unwrap(), b"working set");
        assert_eq!(
            fs::read(parent.join("profile-state")).unwrap(),
            b"user-state"
        );
    }
}
