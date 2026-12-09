//! Runtime's installed signed inputs. Publisher keeps independent publication custody.

use std::collections::BTreeSet;
#[cfg(unix)]
use std::fs::OpenOptions;
use std::fs::{self, File};
use std::io::Read;
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::path::PathBuf;

use anyhow::{Context, Result};
use elastos_common::localhost::{
    installation_release_head_path, installation_release_manifest_path,
    publisher_release_head_path, publisher_release_manifest_path,
};
use sha2::{Digest, Sha256};

use crate::install_transaction::{InstallTransaction, InstallationGuard};
use crate::sources::TrustedSource;

const MAX_METADATA: u64 = 256 * 1024;
const MAX_COMPONENTS: u64 = 4 * 1024 * 1024;
const MIGRATION: &str = ".elastos.installation-migrate";
const HEAD: &str = "release-head.json";
const RELEASE: &str = "release.json";
pub(crate) const REPAIR: &str = "Installed release inputs require repair. Preserve the installation files and ask the operator to restore the verified signed pair.";

pub(crate) struct InstalledRelease {
    pub(crate) head: Vec<u8>,
    pub(crate) release: Vec<u8>,
    pub(crate) binary_sha256: String,
}

/// The caller holds the installation guard across migration and its next mutation.
pub(crate) fn load_or_migrate(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    guard: &InstallationGuard,
) -> Result<InstalledRelease> {
    load_or_migrate_for_update(data, binary, source, guard, false)
}

pub(crate) fn load_or_migrate_for_update(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    guard: &InstallationGuard,
    repair_version: bool,
) -> Result<InstalledRelease> {
    guard.require_binary(binary)?;
    require_no_pending(binary)?;
    check_data_root(data)?;
    require_current_source(data, source)?;
    let root = data.join("installation");
    let stage = data.join(MIGRATION);
    if consumed_present(data, false)? {
        let admitted = read_pair(
            data,
            binary,
            source,
            &installation_release_head_path(data),
            &installation_release_manifest_path(data),
            true,
            repair_version,
        )?;
        if present(&stage)? {
            clean_partial_stage(&stage, &admitted)?;
        }
        return Ok(admitted);
    }
    let mut legacy = None;
    if present(&stage)? {
        let names = stage_inventory(&stage)?;
        if names.len() == 2 {
            let admitted = read_pair(
                data,
                binary,
                source,
                &stage.join(HEAD),
                &stage.join(RELEASE),
                true,
                repair_version,
            )?;
            publish_stage(data, binary, &stage, &root)?;
            return Ok(admitted);
        }
        let admitted = read_pair(
            data,
            binary,
            source,
            &publisher_release_head_path(data),
            &publisher_release_manifest_path(data),
            false,
            repair_version,
        )?;
        clean_partial_stage(&stage, &admitted)?;
        legacy = Some(admitted);
    }
    let admitted = match legacy {
        Some(admitted) => admitted,
        None => read_pair(
            data,
            binary,
            source,
            &publisher_release_head_path(data),
            &publisher_release_manifest_path(data),
            false,
            repair_version,
        )?,
    };
    crate::install_transaction::require_controller_update_space(
        data,
        (admitted.head.len() + admitted.release.len()) as u64,
    )?;
    create_private_directory(&stage)?;
    sync(data)?;
    write_private(&stage.join(HEAD), &admitted.head)?;
    write_private(&stage.join(RELEASE), &admitted.release)?;
    sync(&stage)?;
    publish_stage(data, binary, &stage, &root)?;
    Ok(admitted)
}

/// Early space refusal can admit an unchanged Home without creating migration state.
/// Any present consumed state remains authoritative, including a partial or unsafe pair.
pub(crate) fn read_without_migration(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
) -> Result<InstalledRelease> {
    read_without_migration_for_update(data, binary, source, false)
}

pub(crate) fn read_without_migration_for_update(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    repair_version: bool,
) -> Result<InstalledRelease> {
    require_no_pending(binary)?;
    require_current_source(data, source)?;
    if consumed_present(data, false)? {
        read_pair(
            data,
            binary,
            source,
            &installation_release_head_path(data),
            &installation_release_manifest_path(data),
            true,
            repair_version,
        )
    } else {
        read_pair(
            data,
            binary,
            source,
            &publisher_release_head_path(data),
            &publisher_release_manifest_path(data),
            false,
            repair_version,
        )
    }
}

/// The installed signed components, before their support is admitted. Repair of a
/// missing catalogue or a mismatched component trusts only these bytes. Launch
/// selects the generation-authorized host-start reader.
pub(crate) fn read_signed_components(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    repair_version: bool,
    for_host_start: bool,
) -> Result<Vec<u8>> {
    read_signed_release(data, binary, source, repair_version, for_host_start)
        .map(|(_, components)| components)
}

/// The installed signed release envelope bytes and the components it binds.
/// Host starts admit only the update controller's claimed generation while a journal is pending.
pub(crate) fn read_signed_release(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    repair_version: bool,
    for_host_start: bool,
) -> Result<(Vec<u8>, Vec<u8>)> {
    if for_host_start {
        crate::install_transaction::authorize_host_start(data, binary)?;
    } else {
        require_no_pending(binary)?;
    }
    read_signed_release_after_gate(data, binary, source, repair_version, for_host_start)
        .map(|(installed, components, _)| (installed.release, components))
}

/// Tests drive the host-start gate with an explicit update generation and
/// process id; production reads both from the environment and this process.
#[cfg(test)]
pub(crate) fn read_signed_release_for_host_start_with_generation(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    repair_version: bool,
    generation: Option<&str>,
    process_id: u32,
) -> Result<(Vec<u8>, Vec<u8>)> {
    crate::install_transaction::authorize_host_start_with_generation(
        data, binary, generation, process_id,
    )?;
    let (installed, components, _) =
        read_signed_release_after_gate(data, binary, source, repair_version, true)?;
    Ok((installed.release, components))
}

fn read_signed_release_after_gate(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    repair_version: bool,
    for_host_start: bool,
) -> Result<(InstalledRelease, Vec<u8>, bool)> {
    require_current_source(data, source)?;
    let private = consumed_present(
        data,
        for_host_start && InstallTransaction::has_pending_recovery(binary),
    )?;
    let (head, release) = release_pair_paths(data, private);
    let (installed, release) = read_pair_and_binary(
        data,
        binary,
        source,
        &head,
        &release,
        private,
        repair_version,
    )
    .context("Installed release envelope verification failed")?;
    let components = read_regular(&data.join("components.json"), MAX_COMPONENTS, false)
        .context("Installed component manifest verification failed")?;
    admit_descriptor(
        &release["payload"]["platforms"][crate::update::detect_release_platform()]["components"],
        &hex::encode(Sha256::digest(&components)),
        components.len() as u64,
    )
    .context(REPAIR)
    .context("Installed component manifest verification failed")?;
    Ok((installed, components, private))
}

#[cfg(test)]
pub(crate) fn release_cid(data: &Path, binary: &Path, source: &TrustedSource) -> Result<String> {
    let (release, _) = read_signed_release(data, binary, source, false, false)?;
    let head = if consumed_present(data, false)? {
        installation_release_head_path(data)
    } else {
        publisher_release_head_path(data)
    };
    let head: serde_json::Value =
        serde_json::from_slice(&read_regular(&head, MAX_METADATA, false)?)?;
    let cid = head["payload"]["latest_release_cid"]
        .as_str()
        .context("Release CID missing")?;
    crate::update::verify_release_metadata_cid(cid, &release)?;
    Ok(cid.to_owned())
}

/// Setup holds this guard while it obtains signed support for an installed binary.
/// Its authority starts with Runtime's private pair, before support is present.
pub(crate) fn read_for_setup(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    guard: &InstallationGuard,
) -> Result<InstalledRelease> {
    guard.require_binary(binary)?;
    require_no_pending(binary)?;
    require_current_source(data, source)?;
    anyhow::ensure!(consumed_present(data, false)?, "{REPAIR}");
    read_pair_and_binary(
        data,
        binary,
        source,
        &installation_release_head_path(data),
        &installation_release_manifest_path(data),
        true,
        false,
    )
    .map(|(installed, _)| installed)
}

/// Recovery owns the namespace permanently selected by its journal schema.
pub(crate) fn read_for_transaction(
    transaction: &InstallTransaction,
    source: &TrustedSource,
) -> Result<InstalledRelease> {
    transaction
        .writer_guard()
        .require_binary(transaction.binary_path())?;
    read_pair(
        transaction.data_dir(),
        transaction.binary_path(),
        source,
        transaction.release_head_path(),
        transaction.release_manifest_path(),
        transaction.uses_consumed_layout(),
        false,
    )
}

fn require_current_source(data: &Path, source: &TrustedSource) -> Result<()> {
    let current = crate::sources::load_trusted_sources(data)?;
    anyhow::ensure!(
        current
            .source_named(Some(&source.name))
            .is_some_and(
                |stored| serde_json::to_value(stored).ok() == serde_json::to_value(source).ok()
            ),
        "Installed trusted source changed. Check the update again."
    );
    Ok(())
}

fn require_no_pending(binary: &Path) -> Result<()> {
    anyhow::ensure!(!InstallTransaction::has_pending_recovery(binary),
        "An interrupted update requires its original recovery owner before installed-input migration.");
    Ok(())
}

fn read_pair(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    head: &Path,
    release: &Path,
    private: bool,
    repair_version: bool,
) -> Result<InstalledRelease> {
    let (installed, release) =
        read_pair_and_binary(data, binary, source, head, release, private, repair_version)?;
    admit_complete_support(data, binary, &release).context(REPAIR)?;
    Ok(installed)
}

fn admit_complete_support(data: &Path, binary: &Path, release: &serde_json::Value) -> Result<()> {
    let platform = &release["payload"]["platforms"][crate::update::detect_release_platform()];
    let components = read_regular(&data.join("components.json"), MAX_COMPONENTS, false)?;
    let components_sha256 = hex::encode(Sha256::digest(&components));
    admit_descriptor(
        &platform["components"],
        &components_sha256,
        components.len() as u64,
    )?;
    // The signed descriptor binds chunked artifact bytes by checksum and size;
    // the head/release envelopes additionally have reconstructible metadata CIDs.
    admit_support(data, binary, &components)
}

fn read_pair_and_binary(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    head: &Path,
    release: &Path,
    private: bool,
    repair_version: bool,
) -> Result<(InstalledRelease, serde_json::Value)> {
    check_parents(data, head.parent().context(REPAIR)?, private)?;
    let head_bytes = read_regular(head, MAX_METADATA, private).context(REPAIR)?;
    let release_bytes = read_regular(release, MAX_METADATA, private).context(REPAIR)?;
    admit_pair_and_binary(binary, source, &head_bytes, &release_bytes, repair_version)
        .context(REPAIR)
}

fn admit_pair_and_binary(
    binary: &Path,
    source: &TrustedSource,
    head_bytes: &[u8],
    release_bytes: &[u8],
    repair_version: bool,
) -> Result<(InstalledRelease, serde_json::Value)> {
    let release = admit_pair(source, head_bytes, release_bytes, repair_version)?;
    anyhow::ensure!(
        fs::symlink_metadata(&source.install_path)?.is_file()
            && fs::canonicalize(&source.install_path)? == binary,
        "Installed source binary path differs from its writer"
    );
    let platform = &release["payload"]["platforms"][crate::update::detect_release_platform()];
    let (binary_sha256, binary_size) = file_digest(binary)?;
    admit_descriptor(&platform["binary"], &binary_sha256, binary_size)?;
    Ok((
        InstalledRelease {
            head: head_bytes.to_vec(),
            release: release_bytes.to_vec(),
            binary_sha256,
        },
        release,
    ))
}

/// The installer admits its candidate set before the shared writer stages it.
/// Its source is the explicit trust choice, so it may pin a new publisher key.
pub(crate) fn admit_candidate(
    binary: &Path,
    source: &TrustedSource,
    executable: &[u8],
    head_bytes: &[u8],
    release_bytes: &[u8],
) -> Result<()> {
    let release = admit_pair(source, head_bytes, release_bytes, false)?;
    crate::update::verify_source_channel(
        source,
        release["payload"]["channel"].as_str().unwrap_or(""),
    )?;
    anyhow::ensure!(
        Path::new(&source.install_path) == binary,
        "Installer source binary path differs from its writer"
    );
    let platform = &release["payload"]["platforms"][crate::update::detect_release_platform()];
    admit_descriptor(
        &platform["binary"],
        &hex::encode(Sha256::digest(executable)),
        executable.len() as u64,
    )
}

fn admit_pair(
    source: &TrustedSource,
    head_bytes: &[u8],
    release_bytes: &[u8],
    repair_version: bool,
) -> Result<serde_json::Value> {
    anyhow::ensure!(
        !source.publisher_dids.is_empty()
            && source.publisher_dids.iter().all(|did| !did.is_empty()),
        "Installed publisher pins are missing"
    );
    let (head, _) = crate::crypto::verify_release_envelope_against_dids(
        head_bytes,
        "elastos.release.head.v1",
        &source.publisher_dids,
    )?;
    let (release, _) = crate::crypto::verify_release_envelope_against_dids(
        release_bytes,
        "elastos.release.v1",
        &source.publisher_dids,
    )?;
    // Older verified installers saved an empty discovery pin. Their signed pair
    // still binds the installed release; an independently saved pin remains exact.
    if !source.head_cid.is_empty() {
        crate::update::verify_release_metadata_cid(&source.head_cid, head_bytes)?;
    }
    let release_cid = head["payload"]["latest_release_cid"]
        .as_str()
        .context("Installed release CID is missing")?;
    crate::update::verify_release_metadata_cid(release_cid, release_bytes)?;
    crate::update::verify_release_binding(&head, release_bytes, &release)?;
    crate::update::verify_installed_channel(
        source,
        head["payload"]["channel"].as_str().unwrap_or(""),
    )?;
    let signed_version = head["payload"]["version"]
        .as_str()
        .context("Installed signed version missing")?;
    semver::Version::parse(signed_version)?;
    if !(repair_version
        && !source.installed_version.is_empty()
        && semver::Version::parse(&source.installed_version).is_err())
    {
        anyhow::ensure!(
            signed_version == source.installed_version,
            "Installed signed version differs from its source record"
        );
        semver::Version::parse(&source.installed_version)?;
    }
    Ok(release)
}

pub(crate) fn admit_descriptor(
    descriptor: &serde_json::Value,
    hash: &str,
    size: u64,
) -> Result<()> {
    let cid = cid::Cid::try_from(
        descriptor["cid"]
            .as_str()
            .context("Installed artifact CID is missing")?,
    )?;
    anyhow::ensure!(
        cid.hash().code() == 0x12
            && cid.hash().digest().len() == 32
            && matches!(cid.codec(), 0x55 | 0x70),
        "Installed artifact CID is unsupported"
    );
    anyhow::ensure!(
        descriptor["sha256"].as_str() == Some(hash),
        "Installed artifact differs from its signed checksum"
    );
    if cid.codec() == 0x55 {
        anyhow::ensure!(
            cid.hash().digest() == hex::decode(hash)?.as_slice(),
            "Installed raw artifact CID differs from its checksum"
        );
    }
    anyhow::ensure!(
        descriptor["size"].as_u64() == Some(size),
        "Installed artifact differs from its signed size"
    );
    Ok(())
}

fn admit_support(data: &Path, binary: &Path, components: &[u8]) -> Result<()> {
    let excluded = BTreeSet::from([
        binary.to_path_buf(),
        binary
            .parent()
            .context(REPAIR)?
            .join(".elastos.install.lock"),
    ]);
    crate::update::frozen_support_snapshot(
        data,
        components,
        components,
        &crate::setup::detect_platform(),
        &excluded,
    )?;
    let manifest: crate::setup::ComponentsManifest = serde_json::from_slice(components)?;
    let platform = crate::setup::detect_platform();
    let required = manifest
        .profiles
        .get("home")
        .map(|profile| &profile.components);
    for (name, component) in &manifest.external {
        let info = crate::setup::resolve_platform_info(component, &platform);
        let relative = crate::setup::resolve_install_path(component, info);
        if component.provider_runtime.is_some() {
            crate::setup::validate_provider_runtime(name, component)?;
            // A provider outside the Home profile (for example custody-provider)
            // is optional: verify it when installed, never require it.
            let path = relative.map(|relative| data.join(relative));
            let present = path
                .as_ref()
                .is_some_and(|path| fs::symlink_metadata(path).is_ok());
            if present || required.is_some_and(|names| names.contains(name)) {
                let path = path.context("Installed native provider path is missing")?;
                check_parents(data, path.parent().context(REPAIR)?, false)?;
                file_digest(&path)?;
                crate::setup::verify_installed_component_binary(data, name, &path)?;
            }
        } else if let (Some(info), Some(relative)) = (info, relative) {
            if info.extract_path.is_none() && name != "home" {
                let path = data.join(relative);
                let state = fs::symlink_metadata(&path);
                if state.is_ok() || required.is_some_and(|names| names.contains(name)) {
                    check_parents(data, path.parent().context(REPAIR)?, false)?;
                    let (hash, _) = file_digest(&path)?;
                    anyhow::ensure!(
                        info.checksum.as_deref() == Some(format!("sha256:{hash}").as_str()),
                        "Installed component differs from its signed checksum"
                    );
                }
            }
        }
    }
    // The pinned catalogue is not Home's to require: Local AI verifies it on every
    // read, and Update/Undo repair it before admission.
    if manifest.external.contains_key("home") || manifest.capsules.contains_key("home") {
        let document = crate::api::browser_capsules::installed_home_document(data)
            .context("Installed Home document is unavailable")?;
        read_regular(&document, 2 * 1024 * 1024, false)?;
    }
    Ok(())
}

fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn consumed_present(data: &Path, allow_update_scratch: bool) -> Result<bool> {
    let root = data.join("installation");
    if !present(&root)? {
        return Ok(false);
    }
    check_directory(&root, true)?;
    let mut count = 0;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if allow_update_scratch
            && (name == ".elastos.update-stage" || name == ".elastos.update-rollback")
        {
            check_directory(&entry.path(), true)?;
            continue;
        }
        anyhow::ensure!(name == HEAD || name == RELEASE, "{REPAIR}");
        count += 1;
    }
    Ok(count > 0)
}

fn check_directory(path: &Path, private: bool) -> Result<()> {
    check_directory_mode(path, 0o7022, private)
}

/// The data root keeps its owner's group permissions (Ubuntu umask 002), as
/// the installation writer admits it; descendants stay strict.
fn check_data_root(path: &Path) -> Result<()> {
    check_directory_mode(path, 0o7002, false)
}

#[cfg(unix)]
fn check_directory_mode(path: &Path, refused: u32, private: bool) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    anyhow::ensure!(
        metadata.is_dir()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & refused == 0
            && (!private || metadata.mode() & 0o7777 == 0o700),
        "{REPAIR}"
    );
    Ok(())
}

#[cfg(windows)]
fn check_directory_mode(_path: &Path, _refused: u32, _private: bool) -> Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "installed release owner-only directory checks are unsupported on Windows",
    )
    .into())
}

fn check_parents(data: &Path, parent: &Path, private: bool) -> Result<()> {
    check_data_root(data)?;
    let relative = parent.strip_prefix(data).context(REPAIR)?;
    let mut path = data.to_path_buf();
    for part in relative.components() {
        anyhow::ensure!(matches!(part, std::path::Component::Normal(_)), "{REPAIR}");
        path.push(part);
        check_directory(&path, private)?;
    }
    Ok(())
}

#[cfg(unix)]
fn open_regular(path: &Path, private: bool) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file()
            && metadata.nlink() == 1
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o7022 == 0
            && (!private || metadata.mode() & 0o7777 == 0o600),
        "{REPAIR}"
    );
    Ok(file)
}

#[cfg(windows)]
fn open_regular(_path: &Path, _private: bool) -> Result<File> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "installed release no-follow file admission is unsupported on Windows",
    )
    .into())
}

fn read_regular(path: &Path, limit: u64, private: bool) -> Result<Vec<u8>> {
    read_capped(
        open_regular(path, private)?,
        limit,
        "Installed input exceeds its byte bound",
    )
}

fn read_capped(file: File, limit: u64, bound: &str) -> Result<Vec<u8>> {
    anyhow::ensure!(file.metadata()?.len() <= limit, "{bound}");
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 <= limit, "{bound}");
    Ok(bytes)
}

pub(crate) fn file_digest(path: &Path) -> Result<(String, u64)> {
    let mut file = open_regular(path, false)?;
    let before = file.metadata()?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
    }
    let after = file.metadata()?;
    anyhow::ensure!(
        before.len() == after.len() && before.modified()? == after.modified()?,
        "Installed artifact changed during admission"
    );
    Ok((hex::encode(digest.finalize()), after.len()))
}

fn stage_inventory(stage: &Path) -> Result<BTreeSet<String>> {
    check_directory(stage, true)?;
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(stage)? {
        let name = entry?
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!(REPAIR))?;
        anyhow::ensure!(
            matches!(name.as_str(), HEAD | RELEASE) && names.insert(name.clone()),
            "{REPAIR}"
        );
        read_regular(&stage.join(name), MAX_METADATA, true)?;
    }
    Ok(names)
}

fn clean_partial_stage(stage: &Path, admitted: &InstalledRelease) -> Result<()> {
    let names = stage_inventory(stage)?;
    anyhow::ensure!(names.len() < 2, "{REPAIR}");
    for name in &names {
        let bytes = read_regular(&stage.join(name), MAX_METADATA, true)?;
        let expected = if name == HEAD {
            &admitted.head
        } else {
            &admitted.release
        };
        anyhow::ensure!(expected.starts_with(&bytes), "{REPAIR}");
    }
    for name in names {
        fs::remove_file(stage.join(name))?;
    }
    fs::remove_dir(stage)?;
    sync(stage.parent().context(REPAIR)?)
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(windows)]
fn write_private(_path: &Path, _bytes: &[u8]) -> Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "installed release private writes are unsupported on Windows",
    )
    .into())
}

#[cfg(unix)]
fn create_private_directory(path: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    Ok(())
}

#[cfg(windows)]
fn create_private_directory(_path: &Path) -> Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "installed release private directories are unsupported on Windows",
    )
    .into())
}

fn publish_stage(data: &Path, binary: &Path, stage: &Path, root: &Path) -> Result<()> {
    require_no_pending(binary)?;
    anyhow::ensure!(!consumed_present(data, false)?, "{REPAIR}");
    sync(stage)?;
    fs::rename(stage, root)?;
    sync(data)
}

fn sync(path: &Path) -> Result<()> {
    #[cfg(all(test, unix))]
    tests::note_sync(path);
    File::open(path)?.sync_all().map_err(Into::into)
}

/// The signed release a managed runtime child verifies for itself.
/// The head and the release are the bytes of one verified read. The copy does
/// not open that head again. `sources.json` is a bounded no-follow read.
/// A Home with no release clears any projection instead, and does not copy
/// `dev_mode`.
#[cfg(unix)]
pub(crate) fn project_verified_release(
    parent: &Path,
    child: &Path,
    source: &TrustedSource,
) -> Result<()> {
    let runtime = fs::canonicalize(Path::new(&source.install_path))?;
    crate::install_transaction::authorize_host_start(parent, &runtime)?;
    let (installed, _, private) =
        read_signed_release_after_gate(parent, &runtime, source, false, true)?;
    let sources = read_bounded(&parent.join("sources.json"), MAX_METADATA)?;
    #[cfg(all(test, unix))]
    tests::after_verified_release_read();
    let (head, release) = release_pair_paths(child, private);
    place_projected_file(child, &head, &installed.head)?;
    place_projected_file(child, &release, &installed.release)?;
    place_projected_file(child, &child.join("sources.json"), &sources)?;
    if private {
        remove_projected_file(&publisher_release_head_path(child))?;
        remove_projected_file(&publisher_release_manifest_path(child))?;
    } else {
        remove_tree_nofollow(&child.join("installation"))?;
    }
    // The rename lands in the pair's directory. fsync that directory, then the data root.
    sync(head.parent().context(REPAIR)?)?;
    sync(child)
}

#[cfg(all(not(unix), test))]
pub(crate) fn project_verified_release(
    _parent: &Path,
    _child: &Path,
    _source: &TrustedSource,
) -> Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "managed runtime release projection is unsupported on Windows",
    )
    .into())
}

// This configuration belongs to the child. It locates the parent's capsule
// installation but cannot select a different Home or a different release.
#[cfg(unix)]
const CAPSULE_PARENT_CONFIG: &str = "managed-home-capsule-parent.json";

#[cfg(unix)]
pub(crate) fn configure_managed_home_capsule_parent(parent: &Path, child: &Path) -> Result<()> {
    let parent = fs::canonicalize(parent)?;
    let child = fs::canonicalize(child)?;
    anyhow::ensure!(
        crate::runtime_control::managed_home_child_data_dir(&parent) == child,
        "managed Home child is outside its expected data directory"
    );
    place_projected_file(
        &child,
        &child.join(CAPSULE_PARENT_CONFIG),
        &serde_json::to_vec(&parent)?,
    )?;
    sync(&child)
}

#[cfg(unix)]
pub(crate) fn verified_managed_home_capsule_parent(
    child: &Path,
) -> Result<Option<std::path::PathBuf>> {
    let config = child.join(CAPSULE_PARENT_CONFIG);
    match fs::symlink_metadata(&config) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        result => {
            result?;
        }
    }
    let parent: std::path::PathBuf = serde_json::from_slice(&read_bounded(&config, MAX_METADATA)?)?;
    let child = fs::canonicalize(child)?;
    let parent = fs::canonicalize(parent)?;
    anyhow::ensure!(
        crate::runtime_control::managed_home_child_data_dir(&parent) == child,
        "managed Home capsule parent does not own the child data directory"
    );
    let child_source = crate::setup::installed_release_source(&child)?.context(REPAIR)?;
    let parent_source = crate::setup::installed_release_source(&parent)?.context(REPAIR)?;
    let binary = fs::canonicalize(&child_source.install_path)?;
    anyhow::ensure!(
        fs::canonicalize(&parent_source.install_path)? == binary
            && parent_source.head_cid == child_source.head_cid
            && parent_source.publisher_dids == child_source.publisher_dids,
        "managed Home capsule parent differs from the projected release"
    );
    let child_release = read_signed_release(&child, &binary, &child_source, false, true)?;
    let parent_release = read_signed_release(&parent, &binary, &parent_source, false, true)?;
    anyhow::ensure!(
        parent_release == child_release,
        "managed Home capsule parent differs from the projected release"
    );
    Ok(Some(parent))
}

/// Remove a managed child's projected release. The parent no longer admits one,
/// so the child must not keep the previous pair. Symlinks are removed, not followed.
#[cfg(unix)]
pub(crate) fn clear_projected_release(child: &Path) -> Result<()> {
    remove_projected_file(&child.join(CAPSULE_PARENT_CONFIG))?;
    remove_projected_file(&child.join("sources.json"))?;
    remove_projected_file(&publisher_release_head_path(child))?;
    remove_projected_file(&publisher_release_manifest_path(child))?;
    remove_tree_nofollow(&child.join("installation"))?;
    sync(child)
}

#[cfg(all(not(unix), test))]
pub(crate) fn clear_projected_release(_child: &Path) -> Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "managed runtime release projection is unsupported on Windows",
    )
    .into())
}

#[cfg(unix)]
fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    anyhow::ensure!(file.metadata()?.is_file(), "{REPAIR}");
    read_capped(file, limit, REPAIR)
}

fn release_pair_paths(data: &Path, private: bool) -> (PathBuf, PathBuf) {
    if private {
        (
            installation_release_head_path(data),
            installation_release_manifest_path(data),
        )
    } else {
        (
            publisher_release_head_path(data),
            publisher_release_manifest_path(data),
        )
    }
}

#[cfg(unix)]
fn place_projected_file(data: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context(REPAIR)?;
    ensure_projected_dirs(data, parent)?;
    if let Ok(meta) = fs::symlink_metadata(path) {
        anyhow::ensure!(meta.is_file() && !meta.file_type().is_symlink(), "{REPAIR}");
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context(REPAIR)?;
    let temporary = parent.join(format!(".{name}.project"));
    if let Ok(meta) = fs::symlink_metadata(&temporary) {
        anyhow::ensure!(meta.is_file() && !meta.file_type().is_symlink(), "{REPAIR}");
        fs::remove_file(&temporary)?;
    }
    let write = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if write.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    write
}

#[cfg(unix)]
fn ensure_projected_dirs(data: &Path, parent: &Path) -> Result<()> {
    if parent == data {
        return Ok(());
    }
    let relative = parent.strip_prefix(data).context(REPAIR)?;
    let mut path = data.to_path_buf();
    for part in relative.components() {
        anyhow::ensure!(matches!(part, std::path::Component::Normal(_)), "{REPAIR}");
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) => {
                anyhow::ensure!(meta.is_dir() && !meta.file_type().is_symlink(), "{REPAIR}")
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::DirBuilder::new().mode(0o700).create(&path)?;
            }
            Err(error) => return Err(error.into()),
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(unix)]
fn remove_projected_file(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(meta) if meta.file_type().is_symlink() || meta.is_file() => {
            fs::remove_file(path).map_err(Into::into)
        }
        Ok(_) => anyhow::bail!("{REPAIR}"),
    }
}

#[cfg(unix)]
fn remove_tree_nofollow(path: &Path) -> Result<()> {
    fn walk(path: &Path, depth: u32) -> Result<()> {
        let meta = match fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
            Ok(meta) => meta,
        };
        if meta.file_type().is_symlink() || meta.is_file() {
            return fs::remove_file(path).map_err(Into::into);
        }
        anyhow::ensure!(meta.is_dir() && depth < 6, "{REPAIR}");
        for entry in fs::read_dir(path)? {
            walk(&entry?.path(), depth + 1)?;
        }
        fs::remove_dir(path).map_err(Into::into)
    }
    walk(path, 0)
}

#[cfg(all(test, unix))]
pub(crate) mod tests;

#[cfg(all(test, windows))]
#[test]
fn windows_refuses_installed_release_admission() {
    let error = check_directory_mode(Path::new("C:\\invalid"), 0o7022, true).unwrap_err();
    assert_eq!(
        error
            .downcast_ref::<std::io::Error>()
            .map(std::io::Error::kind),
        Some(std::io::ErrorKind::Unsupported)
    );
}
