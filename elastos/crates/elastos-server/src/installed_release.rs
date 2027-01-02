//! Runtime's installed signed inputs. Publisher keeps independent publication custody.

use std::collections::BTreeSet;
#[cfg(unix)]
use std::fs::OpenOptions;
use std::fs::{self, File};
use std::io::Read;
#[cfg(unix)]
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::path::PathBuf;

use anyhow::{Context, Result};
use elastos_common::localhost::{
    installation_release_head_path, installation_release_manifest_path,
    publisher_release_head_path, publisher_release_manifest_path,
};
use sha2::{Digest, Sha256};

use crate::changed_part::{ChangedPart, Differs};
use crate::install_transaction::{InstallTransaction, InstallationGuard};
use crate::sources::TrustedSource;

const MAX_METADATA: u64 = 256 * 1024;
const MAX_COMPONENTS: u64 = 4 * 1024 * 1024;
const MIGRATION: &str = ".elastos.installation-migrate";
const HEAD: &str = "release-head.json";
const RELEASE: &str = "release.json";
pub(crate) const REPAIR: &str = say!("cli.installed_release_inputs_require_repair_keep_2");
const SETUP: &str = say!("cli.installed_component_manifest_verification_2");

/// A refusal that names its part says what to do about it, and stays the first
/// that a person reads. Every other one gets `context` in front.
fn unless_named(error: anyhow::Error, context: &'static str) -> anyhow::Error {
    if error.is::<ChangedPart>() {
        error
    } else {
        error.context(context)
    }
}

/// How one check reads the installed pair and the program it names.
#[derive(Clone, Copy)]
struct Reading {
    repair_version: bool,
    /// A launch check may use the hash kept for an unchanged program file.
    /// Setup, update, Undo and repair read the whole file.
    launch: bool,
}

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

/// The installed signed release envelope bytes and the components it binds.
/// Host starts admit only the update controller's claimed generation while a journal is pending.
pub(crate) fn read_signed_release(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    repair_version: bool,
    for_host_start: bool,
) -> Result<(Vec<u8>, Vec<u8>)> {
    read_signed_installation(data, binary, source, repair_version, for_host_start)
        .map(|(installed, components)| (installed.release, components))
}

/// The digest of the installed program, which its signed release names.
pub(crate) fn read_signed_program(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
) -> Result<String> {
    read_signed_installation(data, binary, source, false, true)
        .map(|(installed, _)| installed.binary_sha256)
}

/// The two signed files of the installed release, as they were signed: the head
/// and the envelope.
pub(crate) fn read_signed_pair(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
) -> Result<(Vec<u8>, Vec<u8>)> {
    read_signed_installation(data, binary, source, false, true)
        .map(|(installed, _)| (installed.head, installed.release))
}

fn read_signed_installation(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
    repair_version: bool,
    for_host_start: bool,
) -> Result<(InstalledRelease, Vec<u8>)> {
    if for_host_start {
        crate::install_transaction::authorize_host_start(data, binary)?;
    } else {
        require_no_pending(binary)?;
    }
    require_current_source(data, source)?;
    read_signed_release_after_gate(data, binary, source, repair_version, for_host_start)
        .map(|(installed, components, _)| (installed, components))
}

#[cfg(unix)]
pub(crate) fn read_catalogue_release(
    data: &Path,
    binary: &Path,
    source: &TrustedSource,
) -> Result<(Vec<u8>, Vec<u8>)> {
    require_source_match(&crate::sources::load_catalogue_sources(data)?, source)?;
    anyhow::ensure!(
        Path::new(&source.install_path).is_absolute(),
        "installed writer binary path must be absolute"
    );
    crate::install_transaction::authorize_catalogue_probe(data, binary)?;
    read_signed_release_after_gate(data, binary, source, false, true)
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
    require_current_source(data, source)?;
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
        Reading {
            repair_version,
            launch: for_host_start,
        },
    )
    .map_err(|error| unless_named(error, say!("cli.installed_release_envelope_verification")))?;
    let components =
        read_regular(&data.join("components.json"), MAX_COMPONENTS, false).context(SETUP)?;
    admit_descriptor(
        &release["payload"]["platforms"][crate::update::detect_release_platform()]["components"],
        &hex::encode(Sha256::digest(&components)),
        components.len() as u64,
    )
    .context(REPAIR)
    .context(SETUP)?;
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
        Reading {
            repair_version: false,
            launch: false,
        },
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
    require_source_match(&crate::sources::load_trusted_sources(data)?, source)
}

fn require_source_match(
    current: &crate::sources::TrustedSourcesConfig,
    source: &TrustedSource,
) -> Result<()> {
    anyhow::ensure!(
        current
            .source_named(Some(&source.name))
            .is_some_and(
                |stored| serde_json::to_value(stored).ok() == serde_json::to_value(source).ok()
            ),
        say!("cli.installed_trusted_source_changed_check_the")
    );
    Ok(())
}

/// `has_pending_recovery` is true. Callers that may wait match this type.
#[derive(Debug)]
pub(crate) struct PendingRecoveryOwner;

const PENDING_RECOVERY_OWNER: &str = say!("cli.an_interrupted_update_requires_its_original");

impl std::fmt::Display for PendingRecoveryOwner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(PENDING_RECOVERY_OWNER)
    }
}

impl std::error::Error for PendingRecoveryOwner {}

fn require_no_pending(binary: &Path) -> Result<()> {
    if InstallTransaction::has_pending_recovery(binary) {
        let next = crate::install_transaction::recovery_instruction(binary).unwrap_or_default();
        return Err(anyhow::Error::from(PendingRecoveryOwner).context(format!(
            say!("cli.an_interrupted_update_must_be_finished_before"),
            next = next
        )));
    }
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
    let reading = Reading {
        repair_version,
        launch: false,
    };
    let (installed, release) =
        read_pair_and_binary(data, binary, source, head, release, private, reading)?;
    admit_complete_support(data, binary, &release).map_err(|error| unless_named(error, REPAIR))?;
    Ok(installed)
}

fn changed_list(path: &Path, error: anyhow::Error) -> anyhow::Error {
    let part = ChangedPart::list(path, &error);
    error.context(part)
}

fn admit_complete_support(data: &Path, binary: &Path, release: &serde_json::Value) -> Result<()> {
    let platform = &release["payload"]["platforms"][crate::update::detect_release_platform()];
    let list = data.join("components.json");
    let components =
        read_regular(&list, MAX_COMPONENTS, false).map_err(|error| changed_list(&list, error))?;
    let components_sha256 = hex::encode(Sha256::digest(&components));
    admit_descriptor(
        &platform["components"],
        &components_sha256,
        components.len() as u64,
    )
    .map_err(|error| changed_list(&list, error))?;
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
    reading: Reading,
) -> Result<(InstalledRelease, serde_json::Value)> {
    #[cfg(unix)]
    let (head_bytes, release_bytes) =
        elastos_runtime::provider::installed_release::read_pair(data, head, release, private)
            .context(REPAIR)?;
    #[cfg(windows)]
    let (head_bytes, release_bytes) = {
        check_parents(data, head.parent().context(REPAIR)?, private)?;
        (
            read_regular(head, MAX_METADATA, private)?,
            read_regular(release, MAX_METADATA, private)?,
        )
    };
    admit_pair_and_binary(binary, source, &head_bytes, &release_bytes, reading)
        .map_err(|error| unless_named(error, REPAIR))
}

fn admit_pair_and_binary(
    binary: &Path,
    source: &TrustedSource,
    head_bytes: &[u8],
    release_bytes: &[u8],
    reading: Reading,
) -> Result<(InstalledRelease, serde_json::Value)> {
    let release = admit_pair(source, head_bytes, release_bytes, reading.repair_version)?;
    anyhow::ensure!(
        fs::symlink_metadata(&source.install_path)?.is_file()
            && fs::canonicalize(&source.install_path)? == binary,
        say!("cli.installed_source_binary_path_differs_from_its")
    );
    let platform = &release["payload"]["platforms"][crate::update::detect_release_platform()];
    let checked = program_digest(binary, reading.launch).and_then(|(sha256, size)| {
        crate::release_program::admit(platform, &sha256, size)?;
        Ok(sha256)
    });
    let binary_sha256 = checked.map_err(|error| {
        let part = ChangedPart::program(binary, &error);
        error.context(part)
    })?;
    Ok((
        InstalledRelease {
            head: head_bytes.to_vec(),
            release: release_bytes.to_vec(),
            binary_sha256,
        },
        release,
    ))
}

/// The file is opened under the same owner, mode and no-symlink rules either way.
fn program_digest(binary: &Path, launch: bool) -> Result<(String, u64)> {
    #[cfg(unix)]
    if launch {
        let checked = crate::program_digest::launch_digest(&mut open_regular(binary, false)?)?;
        #[cfg(test)]
        note_marketplace_check(binary);
        return Ok(checked);
    }
    let _ = launch;
    file_digest(binary)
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
        say!("cli.installer_source_binary_path_differs_from_its")
    );
    let platform = &release["payload"]["platforms"][crate::update::detect_release_platform()];
    crate::release_program::admit(
        platform,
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
    let release = elastos_runtime::provider::release_admission::admit_pair(
        &serde_json::to_value(source)?,
        head_bytes,
        release_bytes,
        repair_version
            && !source.installed_version.is_empty()
            && semver::Version::parse(&source.installed_version).is_err(),
    )?;
    let signed_version = release["payload"]["version"]
        .as_str()
        .context(say!("cli.installed_signed_version_missing"))?;
    semver::Version::parse(signed_version)?;
    if !(repair_version
        && !source.installed_version.is_empty()
        && semver::Version::parse(&source.installed_version).is_err())
    {
        anyhow::ensure!(
            signed_version == source.installed_version,
            say!("cli.installed_signed_version_differs_from_its")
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
            .context(say!("cli.installed_artifact_cid_is_missing"))?,
    )?;
    anyhow::ensure!(
        cid.hash().code() == 0x12
            && cid.hash().digest().len() == 32
            && matches!(cid.codec(), 0x55 | 0x70),
        say!("cli.installed_artifact_cid_is_unsupported")
    );
    Differs::check(
        descriptor["sha256"].as_str() == Some(hash),
        say!("cli.installed_artifact_differs_from_its_signed"),
    )?;
    if cid.codec() == 0x55 {
        anyhow::ensure!(
            cid.hash().digest() == hex::decode(hash)?.as_slice(),
            say!("cli.installed_raw_artifact_cid_differs_from_its")
        );
    }
    Differs::check(
        descriptor["size"].as_u64() == Some(size),
        say!("cli.installed_artifact_differs_from_its_signed_2"),
    )?;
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
        let every_home = required.is_some_and(|names| names.contains(name));
        if component.provider_runtime.is_some() {
            crate::setup::validate_provider_runtime(name, component)?;
            anyhow::ensure!(
                relative.is_some() || !every_home,
                say!("cli.installed_native_provider_path_is_missing")
            );
        } else if name == "home" || info.is_none_or(|info| info.extract_path.is_some()) {
            continue;
        }
        let Some(path) = relative.map(|relative| data.join(relative)) else {
            continue;
        };
        // A part outside the Home profile (for example custody-provider) is
        // optional: verify it when installed, never require it.
        let checked = present(&path).and_then(|present| {
            if !present && !every_home {
                return Ok(());
            }
            check_parents(data, path.parent().context(REPAIR)?, false)?;
            let (hash, _) = file_digest(&path)?;
            if component.provider_runtime.is_some() {
                crate::setup::verify_installed_component_binary(data, name, &path)?;
                return Ok(());
            }
            let signed = info.and_then(|info| info.checksum.as_deref());
            Differs::check(
                signed == Some(format!("sha256:{hash}").as_str()),
                say!("cli.installed_component_differs_from_its_signed"),
            )?;
            Ok(())
        });
        checked.map_err(|error| {
            let part = ChangedPart::listed(name, &path, info, every_home, &error);
            error.context(part)
        })?;
    }
    // The pinned catalogue is not Home's to require: Local AI verifies it on every
    // read, and Update/Undo repair it before admission.
    if manifest.external.contains_key("home") || manifest.capsules.contains_key("home") {
        let document = crate::api::browser_capsules::installed_home_document(data)
            .context(say!("cli.installed_home_document_is_unavailable"))?;
        read_regular(&document, 2 * 1024 * 1024, false)?;
    }
    Ok(())
}

pub(crate) fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn consumed_present(data: &Path, allow_update_scratch: bool) -> Result<bool> {
    #[cfg(unix)]
    {
        elastos_runtime::provider::installed_release::consumed_present(data, allow_update_scratch)
            .context(REPAIR)
    }
    #[cfg(windows)]
    {
        let _ = allow_update_scratch;
        let root = data.join("installation");
        if present(&root)? {
            check_directory(&root, true)?;
        }
        Ok(false)
    }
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
    elastos_runtime::provider::installed_release::check_directory_mode(path, refused, private)
        .context(REPAIR)
}

#[cfg(windows)]
fn check_directory_mode(_path: &Path, _refused: u32, _private: bool) -> Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "installed release owner-only directory checks are unsupported on Windows",
    )
    .into())
}

#[cfg(unix)]
fn check_parents(data: &Path, parent: &Path, private: bool) -> Result<()> {
    elastos_runtime::provider::installed_release::check_parents(data, parent, private)
        .context(REPAIR)
}

#[cfg(windows)]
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
    elastos_runtime::provider::host_executable::open_signed_input(path, private)
        .with_context(|| REPAIR)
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
        say!("cli.installed_input_exceeds_its_byte_bound"),
    )
}

fn read_capped(file: File, limit: u64, bound: &str) -> Result<Vec<u8>> {
    anyhow::ensure!(file.metadata()?.len() <= limit, "{bound}");
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() as u64 <= limit, "{bound}");
    Ok(bytes)
}

// Observe the actual digest reads for the Marketplace fixture, across blocking workers.
#[cfg(all(test, unix))]
pub(crate) static MARKETPLACE_DIGESTS: std::sync::OnceLock<(
    PathBuf,
    std::sync::atomic::AtomicUsize,
)> = std::sync::OnceLock::new();

pub(crate) fn file_digest(path: &Path) -> Result<(String, u64)> {
    let mut file = open_regular(path, false)?;
    let before = file.metadata()?;
    let digest = crate::running_executable::sha256_of_file(&mut file)?;
    let after = file.metadata()?;
    anyhow::ensure!(
        before.len() == after.len() && before.modified()? == after.modified()?,
        say!("cli.installed_artifact_changed_during_admission")
    );
    #[cfg(all(test, unix))]
    note_marketplace_check(path);
    Ok((digest, after.len()))
}

/// Each time the watched program was checked against its signed release, whether
/// its bytes were read for that or its unchanged file already had a kept hash.
#[cfg(all(test, unix))]
fn note_marketplace_check(path: &Path) {
    if let Some((watched, checks)) = MARKETPLACE_DIGESTS.get() {
        if path == watched {
            checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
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
    require_current_source(parent, source)?;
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

#[cfg(all(
    unix,
    any(
        test,
        all(
            feature = "browser-vm-joined-launch",
            target_os = "macos",
            target_arch = "aarch64"
        )
    )
))]
pub(crate) fn sign_recorded_test_install(
    data_dir: &Path,
    capsule_records: Option<serde_json::Value>,
) {
    use ed25519_dalek::SigningKey;
    use elastos_common::localhost::{publisher_release_head_path, publisher_release_manifest_path};
    let cid = |bytes: &[u8]| {
        cid::Cid::new_v1(
            0x55,
            cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap(),
        )
        .to_string()
    };
    let descriptor = |bytes: &[u8]| {
        serde_json::json!({
            "cid":cid(bytes), "sha256":hex::encode(Sha256::digest(bytes)), "size":bytes.len()
        })
    };
    let key = SigningKey::from_bytes(&[0x71; 32]);
    let publisher = crate::crypto::encode_signing_key_did(&key);
    let signed = |payload: serde_json::Value, domain: &str| {
        let (signature, signer_did) = crate::crypto::domain_separated_sign(
            &key,
            domain,
            &serde_json::to_vec(&payload).unwrap(),
        );
        serde_json::to_vec(&serde_json::json!({
            "payload":payload, "signature":signature, "signer_did":signer_did
        }))
        .unwrap()
    };
    let runtime = data_dir.join("fixture-runtime-bin");
    // A test whose Home starts its app Runtime puts a copy of itself there.
    if !runtime.exists() {
        std::fs::write(&runtime, b"fixture runtime").unwrap();
    }
    let runtime_bytes = std::fs::read(&runtime).unwrap();
    let components = std::fs::read(data_dir.join("components.json")).unwrap();
    let mut payload = serde_json::json!({
        "schema":"elastos.release/v1", "version":"0.7.0", "channel":"stable",
        "platforms":{(crate::update::detect_release_platform()):{
            "binary":descriptor(&runtime_bytes), "components":descriptor(&components)
        }}
    });
    if let Some(records) = capsule_records {
        payload
            .as_object_mut()
            .unwrap()
            .extend(records.as_object().unwrap().clone());
    }
    let release = signed(payload, "elastos.release.v1");
    let head = signed(
        serde_json::json!({
            "schema":"elastos.release.head/v1", "version":"0.7.0", "channel":"stable",
            "latest_release_cid":cid(&release), "release_sha256":hex::encode(Sha256::digest(&release))
        }),
        "elastos.release.head.v1",
    );
    let head_path = publisher_release_head_path(data_dir);
    std::fs::create_dir_all(head_path.parent().unwrap()).unwrap();
    std::fs::write(head_path, &head).unwrap();
    std::fs::write(publisher_release_manifest_path(data_dir), &release).unwrap();
    std::fs::write(
        data_dir.join("sources.json"),
        serde_json::to_vec(&serde_json::json!({
            "schema":"elastos.trusted-sources/v1", "default_source":"fixture", "sources":[{
                "name":"fixture", "publisher_dids":[publisher], "channel":"stable",
                "installed_version":"0.7.0", "install_path":runtime, "head_cid":cid(&head)
            }]
        }))
        .unwrap(),
    )
    .unwrap();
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
