//! An operator can stage an existing archive on the destination Home. The
//! browser submits a small possession credential under the usual recovery
//! approval. Only the local CLI accepts filesystem paths.
use crate::collaboration_core::{
    ensure_owner_only_directory, validate_owner_only_directory, validate_owner_only_regular_file,
};
use anyhow::{bail, ensure, Context};
use elastos_common::host_memory::{observe_host_memory, HostMemory, MemoryPressure};
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::ffi::{CStr, CString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

const DIRECTORY: &str = "recovery-kit-transfer";
const ENABLED: &str = ".local-export-enabled";
const KEY_NAME: &str = ".possession-key";
const REFERENCE: &str = "elastos.full-recovery-bundle.local-reference/v1";
const PLAIN: &str = "elastos.full-recovery-bundle/v1";
const PASSWORD: &str = "elastos.full-recovery-bundle.package/v1";

#[derive(clap::Subcommand)]
pub enum Command {
    #[command(about = say!("server.prepare_a_private_local_copy_and_a_small"))]
    Stage {
        #[arg(long)]
        file: PathBuf,
    },
    #[command(about = say!("server.allow_system_to_save_an_approved_recovery_kit"))]
    EnableExport,
    #[command(about = say!("server.list_saved_recovery_kits_stored_on_this_home"))]
    List,
    #[command(about = say!("server.remove_saved_recovery_kits_from_this_home"))]
    Remove {
        #[arg(long, conflicts_with = "all", required_unless_present = "all")]
        sha256: Option<String>,
        #[arg(long, required_unless_present = "sha256")]
        all: bool,
    },
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(crate) struct SavedLocalArchive {
    pub(crate) folder: &'static str,
    pub(crate) sha256: String,
    pub(crate) filename: String,
    pub(crate) bytes: u64,
    pub(crate) kind: String,
    pub(crate) encrypted: bool,
    pub(crate) has_profile: bool,
    pub(crate) principal_id: String,
    pub(crate) localhost_root: String,
}

const MAX_REFERENCE_BYTES: usize = 32 * 1024;

pub fn run(command: Command, data_dir: &Path) -> anyhow::Result<()> {
    match command {
        Command::Stage { file } => {
            let descriptor = stage_file(data_dir, &file)?;
            let filename = descriptor["sha256"]
                .as_str()
                .context("missing archive digest")?;
            tell!("server.select_this_private_reference_in_home_or");
            println!(
                "{}",
                data_dir
                    .join(DIRECTORY)
                    .join(format!("{filename}.reference.json"))
                    .display()
            );
            tell!("server.keep_the_original_recovery_kit_for_your");
        }
        Command::EnableExport => {
            enable_export(data_dir)?;
            tell!("server.in_system_open_recovery_kit_and_choose_the");
        }
        Command::List => {
            let archives = list_saved_archives(data_dir, None)?;
            if archives.is_empty() {
                tell!(
                    "server.no_saved_recovery_kits_found_in_directory",
                    directory = data_dir.join(DIRECTORY).display()
                );
            } else {
                for archive in archives {
                    let protection = if archive.encrypted {
                        "password-protected"
                    } else {
                        "plain text (NOT encrypted; no password set)"
                    };
                    tell!(
                        "server.sha256_filename_bytes_bytes_protection_remove",
                        sha256 = archive.sha256,
                        filename = archive.filename,
                        bytes = archive.bytes,
                        protection = protection
                    );
                }
            }
        }
        Command::Remove { sha256, all } => {
            if all {
                let removed = remove_all_saved_archives(data_dir, None)?;
                tell!(
                    "server.removed_removed_saved_recovery_kit_s_from",
                    removed = removed
                );
            } else if let Some(sha256) = sha256 {
                if remove_saved_archive(data_dir, &sha256, None)? {
                    tell!(
                        "server.removed_saved_recovery_kit_sha256_from_this",
                        sha256 = sha256
                    );
                } else {
                    tell!(
                        "server.no_saved_recovery_kit_found_for_sha256",
                        sha256 = sha256
                    );
                }
            } else {
                bail!(say!("server.specify_sha256_or_all"));
            }
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    schema: String,
    kind: String,
    sha256: String,
    bytes: u64,
    principal_id: String,
    localhost_root: String,
    has_profile: bool,
    filename: String,
    capability: String,
}

#[derive(Deserialize)]
struct PeopleHeader {
    profile_authority_bundle: Option<std::collections::BTreeMap<String, serde::de::IgnoredAny>>,
}

#[derive(Deserialize, Default)]
struct IncludedHeader {
    #[serde(default)]
    people_identity: bool,
}

#[derive(Deserialize)]
struct Header {
    schema: String,
    principal_id: String,
    localhost_root: String,
    people_identity: Option<PeopleHeader>,
    #[serde(default)]
    included: IncludedHeader,
}

impl Header {
    fn has_profile(&self) -> bool {
        if self.schema == PASSWORD {
            self.included.people_identity
        } else {
            self.people_identity
                .as_ref()
                .is_some_and(|p| p.profile_authority_bundle.is_some())
        }
    }

    fn kind(&self) -> anyhow::Result<&'static str> {
        ensure!(
            !self.principal_id.is_empty()
                && self.principal_id.len() <= 4096
                && !self.localhost_root.is_empty()
                && self.localhost_root.len() <= 4096,
            "Recovery Kit account is missing"
        );
        match self.schema.as_str() {
            PLAIN => Ok("bundle"),
            PASSWORD => Ok("package"),
            _ => bail!(say!("server.select_a_full_recovery_kit_archive")),
        }
    }
}

pub(crate) fn is_reference(value: &Value) -> bool {
    value["schema"].as_str() == Some(REFERENCE)
}

/// A lock that ends with this guard. A program that Home starts meanwhile keeps
/// the open file until it runs, so closing ours alone would hold it longer.
struct Locked(File);

impl std::ops::Deref for Locked {
    type Target = File;

    fn deref(&self) -> &File {
        &self.0
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub(crate) struct TransferPermit {
    _home_lock: Locked,
    budget: usize,
}

impl TransferPermit {
    pub(crate) fn file_budget(&self) -> usize {
        self.budget
    }
}

fn observed_memory(_dir: &Path) -> io::Result<HostMemory> {
    #[cfg(test)]
    if let Some(observed) = test_memory::get(_dir) {
        return observed.ok_or_else(|| io::Error::other("Unavailable test memory observation"));
    }
    observe_host_memory(std::env::consts::OS)
}

fn open_locked_transfer_dir(data_dir: &Path, exclusive: bool) -> anyhow::Result<Option<Locked>> {
    let dir_path = data_dir.join(DIRECTORY);
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(&dir_path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    validate_owner_only_directory(&dir_path, &file.metadata()?)?;
    if exclusive {
        file.try_lock()
            .context(say!("server.another_process_is_using_this_homes_local"))?;
    } else {
        file.try_lock_shared()
            .context(say!("server.another_process_is_using_this_homes_local"))?;
    }
    Ok(Some(Locked(file)))
}

fn c_component(name: &str) -> io::Result<CString> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid Recovery Kit filename",
        ));
    }
    CString::new(name).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in filename"))
}

fn open_regular_at(dir: &File, filename: &str) -> anyhow::Result<File> {
    let name = c_component(filename)?;
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: `fd` was just returned as an open descriptor by `openat`.
    let file = unsafe { File::from_raw_fd(fd) };
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file(),
        say!("server.select_a_regular_recovery_kit_file")
    );
    validate_owner_only_regular_file(Path::new(filename), &metadata)
        .map_err(|_| anyhow::anyhow!(say!("server.local_recovery_kit_storage_needs_owner_only")))?;
    Ok(file)
}

fn read_dir_names_at(dir: &File) -> io::Result<Vec<String>> {
    let duplicate = unsafe { libc::fcntl(dir.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    if duplicate < 0 {
        return Err(io::Error::last_os_error());
    }
    let stream = unsafe { libc::fdopendir(duplicate) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        unsafe { libc::close(duplicate) };
        return Err(error);
    }
    // The duplicate goes on where the last list through `dir` ended.
    unsafe { libc::rewinddir(stream) };
    let mut names = Vec::new();
    loop {
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            break;
        }
        let raw_name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) };
        if raw_name != c"." && raw_name != c".." {
            if let Ok(text) = raw_name.to_str() {
                names.push(text.to_string());
            }
        }
    }
    unsafe { libc::closedir(stream) };
    Ok(names)
}

fn read_key_at(dir: &File) -> anyhow::Result<Zeroizing<[u8; 32]>> {
    let mut key = Zeroizing::new([0u8; 32]);
    let mut file = open_regular_at(dir, KEY_NAME)?;
    ensure!(
        file.metadata()?.len() == 32,
        say!("server.invalid_local_recovery_kit_possession_key")
    );
    file.read_exact(key.as_mut())?;
    Ok(key)
}

fn possession_at(dir: &File, hash: &[u8]) -> anyhow::Result<Hmac<Sha256>> {
    let key = read_key_at(dir)?;
    let mut mac = Hmac::new_from_slice(key.as_ref())?;
    mac.update(b"elastos.recovery-kit.local-possession/v1\0");
    mac.update(hash);
    Ok(mac)
}

fn unlink_owner_regular_at(dir: &File, filename: &str, missing_ok: bool) -> anyhow::Result<()> {
    let name = c_component(filename)?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        let err = io::Error::last_os_error();
        if missing_ok && err.kind() == io::ErrorKind::NotFound {
            return Ok(());
        }
        return Err(err.into());
    }
    ensure!(
        (st.st_mode & libc::S_IFMT) == libc::S_IFREG,
        say!("server.refusing_to_remove_non_regular_recovery_kit")
    );
    let euid = unsafe { libc::geteuid() };
    ensure!(
        st.st_uid == euid && (st.st_mode & 0o077) == 0,
        say!("server.local_recovery_kit_storage_needs_owner_only")
    );
    if unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) } != 0 {
        let err = io::Error::last_os_error();
        if missing_ok && err.kind() == io::ErrorKind::NotFound {
            return Ok(());
        }
        return Err(err.into());
    }
    Ok(())
}

/// A save that was stopped leaves the whole kit under the name that `tempfile`
/// gave it, and no list shows that. The caller has the folder alone, so nobody
/// writes there now. Every other file stays.
fn remove_unfinished(dir: &File) -> anyhow::Result<()> {
    let mut removed = false;
    for name in read_dir_names_at(dir)? {
        let random = name.strip_prefix(".tmp").unwrap_or_default();
        if random.len() == 6 && random.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            unlink_owner_regular_at(dir, &name, true)?;
            removed = true;
        }
    }
    if removed {
        dir.sync_all()?;
    }
    Ok(())
}

/// Home starts. A folder that another program uses is cleared at its next use.
pub(crate) fn clear_unfinished(data_dir: &Path) {
    let cleared = match open_locked_transfer_dir(data_dir, true) {
        Ok(Some(dir)) => remove_unfinished(&dir),
        Ok(None) => Ok(()),
        Err(error) => Err(error),
    };
    if let Err(error) = cleared {
        tracing::warn!("an unfinished Recovery Kit may be left: {error:#}");
    }
}

fn admit(dir: &Path) -> anyhow::Result<TransferPermit> {
    let home_lock = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)?;
    validate_owner_only_directory(dir, &home_lock.metadata()?)?;
    home_lock
        .try_lock()
        .context(say!("server.another_process_is_using_this_homes_local"))?;
    let home_lock = Locked(home_lock);
    if let Err(error) = remove_unfinished(&home_lock) {
        tracing::warn!("an unfinished Recovery Kit is left: {error:#}");
    }
    let memory =
        observed_memory(dir).context(say!("server.cannot_measure_memory_available_for_a_local"))?;
    ensure!(
        matches!(
            memory.pressure,
            MemoryPressure::Normal | MemoryPressure::NotReported
        ),
        say!("server.free_memory_on_this_home_and_try_the_recovery")
    );
    // One whole-message v1 decryption/validation at a time. Reserve room for
    // the gateway and allow for concurrent wire, JSON, AEAD and rollback data.
    let budget = memory
        .available
        .min(memory.total)
        .saturating_sub(256 * 1024 * 1024)
        / 64;
    Ok(TransferPermit {
        _home_lock: home_lock,
        budget: usize::try_from(budget)?,
    })
}

fn private_dir(data_dir: &Path) -> anyhow::Result<PathBuf> {
    let path = data_dir.join(DIRECTORY);
    validate_owner_only_directory(&path, &fs::symlink_metadata(&path)?).map_err(|_| {
        anyhow::anyhow!(say!("server.the_local_recovery_kit_directory_needs_owner"))
    })?;
    Ok(path)
}

fn open_regular(path: &Path, private: bool) -> anyhow::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file(),
        say!("server.select_a_regular_recovery_kit_file")
    );
    if private {
        validate_owner_only_regular_file(path, &metadata).map_err(|_| {
            anyhow::anyhow!(say!("server.local_recovery_kit_storage_needs_owner_only"))
        })?;
    }
    Ok(file)
}

fn read_key(dir: &Path) -> anyhow::Result<Zeroizing<[u8; 32]>> {
    let mut key = Zeroizing::new([0u8; 32]);
    let mut file = open_regular(&dir.join(KEY_NAME), true)?;
    ensure!(
        file.metadata()?.len() == 32,
        say!("server.invalid_local_recovery_kit_possession_key")
    );
    file.read_exact(key.as_mut())?;
    Ok(key)
}

fn initialize(data_dir: &Path) -> anyhow::Result<PathBuf> {
    let dir = data_dir.join(DIRECTORY);
    ensure_owner_only_directory(&dir)?;
    let path = dir.join(KEY_NAME);
    if matches!(fs::symlink_metadata(&path), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        let mut key = Zeroizing::new([0u8; 32]);
        rand::rngs::OsRng.try_fill_bytes(key.as_mut())?;
        let mut staged = NamedTempFile::new_in(&dir)?;
        staged.write_all(key.as_ref())?;
        staged.as_file().sync_all()?;
        match staged.persist_noclobber(&path) {
            Ok(_) => File::open(&dir)?.sync_all()?,
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.error.into()),
        }
    }
    read_key(&dir)?;
    Ok(dir)
}

pub(crate) fn enable_export(data_dir: &Path) -> anyhow::Result<()> {
    ensure_owner_only_directory(&data_dir.join(DIRECTORY))?;
    // Whoever has the folder alone removes unfinished files. These are not.
    let _alone = open_locked_transfer_dir(data_dir, true)?;
    let dir = initialize(data_dir)?;
    let marker = NamedTempFile::new_in(&dir)?;
    let digest = file_hash(marker.as_file())?;
    persist(&dir, marker, ENABLED, &digest)
}

pub(crate) fn export_available(data_dir: &Path) -> bool {
    private_dir(data_dir)
        .and_then(|dir| {
            let marker = open_regular(&dir.join(ENABLED), true)?;
            ensure!(
                marker.metadata()?.len() == 0,
                say!("server.invalid_local_export_setting")
            );
            read_key(&dir)
        })
        .is_ok()
}

pub(crate) fn begin_export(data_dir: &Path) -> anyhow::Result<TransferPermit> {
    ensure!(
        export_available(data_dir),
        say!("server.enable_local_archive_export_on_this_home")
    );
    admit(&private_dir(data_dir)?)
}

fn possession(dir: &Path, hash: &[u8]) -> anyhow::Result<Hmac<Sha256>> {
    let key = read_key(dir)?;
    let mut mac = Hmac::new_from_slice(key.as_ref())?;
    mac.update(b"elastos.recovery-kit.local-possession/v1\0");
    mac.update(hash);
    Ok(mac)
}

fn descriptor(dir: &Path, header: Header, hash: &[u8], bytes: u64) -> anyhow::Result<Value> {
    let sha256 = hex::encode(hash);
    Ok(serde_json::to_value(Reference {
        schema: REFERENCE.into(),
        has_profile: header.has_profile(),
        kind: header.kind()?.into(),
        filename: format!("{sha256}.json"),
        sha256,
        bytes,
        principal_id: header.principal_id,
        localhost_root: header.localhost_root,
        capability: hex::encode(possession(dir, hash)?.finalize().into_bytes()),
    })?)
}

fn check_disk(dir: &Path, needed: u64) -> anyhow::Result<()> {
    let (_, available) = crate::install_transaction::disk_space(dir)?;
    Ok(elastos_common::require_free_space(
        available,
        needed.into(),
    )?)
}

fn fit(bytes: u64, permit: &TransferPermit) -> anyhow::Result<()> {
    ensure!(
        bytes > 0 && bytes <= permit.budget as u64,
        say!("server.this_home_has_too_little_available_memory_for")
    );
    Ok(())
}

fn file_hash(mut file: &File) -> anyhow::Result<[u8; 32]> {
    file.rewind()?;
    let mut digest = Sha256::new();
    let bytes = file.metadata()?.len();
    let copied = io::copy(&mut (&mut file).take(bytes.saturating_add(1)), &mut digest)?;
    ensure!(
        copied == bytes,
        say!("server.the_recovery_kit_changed_while_it_was_being")
    );
    file.rewind()?;
    Ok(digest.finalize().into())
}

// Commit immutable files by content. An existing file must match in full.
// No input or previously stored archive is ever replaced.
fn persist(dir: &Path, staged: NamedTempFile, name: &str, digest: &[u8]) -> anyhow::Result<()> {
    let target = dir.join(name);
    let bytes = staged.as_file().metadata()?.len();
    staged.as_file().sync_all()?;
    match staged.persist_noclobber(&target) {
        Ok(_) => {}
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
            ensure!(
                {
                    let prior = open_regular(&target, true)?;
                    prior.metadata()?.len() == bytes && file_hash(&prior)? == digest
                },
                say!("server.a_different_private_file_already_occupies")
            );
        }
        Err(e) => return Err(e.error.into()),
    }
    File::open(dir)?.sync_all()?;
    Ok(())
}

fn finish_staging(dir: &Path, staged: NamedTempFile, header: Header) -> anyhow::Result<Value> {
    let file = staged.as_file();
    let hash = file_hash(file)?;
    let reference = descriptor(dir, header, &hash, file.metadata()?.len())?;
    let name = reference["filename"]
        .as_str()
        .expect("generated archive filename");
    let mut small = NamedTempFile::new_in(dir)?;
    serde_json::to_writer(small.as_file_mut(), &reference)?;
    let small_hash = file_hash(small.as_file())?;
    persist(
        dir,
        small,
        &format!("{}.reference.json", hex::encode(hash)),
        &small_hash,
    )?;
    // Make the small reference durable first. A failure publishing the archive
    // can leave a reference to retry, without leaving a new complete backup
    // after a failed attempt to create its reference.
    persist(dir, staged, name, &hash)?;
    Ok(reference)
}

pub(crate) fn stage_file(data_dir: &Path, original: &Path) -> anyhow::Result<Value> {
    let source = open_regular(original, false)
        .context(say!("server.cannot_open_the_selected_recovery_kit"))?;
    let bytes = source.metadata()?.len();
    let dir = data_dir.join(DIRECTORY);
    ensure_owner_only_directory(&dir)?;
    let permit = admit(&dir)?;
    fit(bytes, &permit)?;
    check_disk(&dir, bytes)?;
    let mut staged = NamedTempFile::new_in(&dir)?;
    ensure!(
        io::copy(&mut source.take(bytes + 1), &mut staged)? == bytes,
        say!("server.the_selected_recovery_kit_changed_stage_it")
    );
    staged.rewind()?;
    let header: Header = serde_json::from_reader(BufReader::new(staged.as_file()))?;
    header.kind()?;
    initialize(data_dir)?;
    finish_staging(&dir, staged, header)
}

pub(crate) fn open_reference(
    data_dir: &Path,
    value: &Value,
) -> anyhow::Result<(Value, TransferPermit)> {
    let fields = value
        .as_object()
        .context(say!("server.invalid_recovery_kit_reference"))?;
    ensure!(
        fields.len() == 9
            && fields.iter().all(|(key, value)| match key.as_str() {
                "bytes" => value.is_u64(),
                "has_profile" => value.is_boolean(),
                "principal_id" | "localhost_root" =>
                    value.as_str().is_some_and(|s| s.len() <= 4096),
                "schema" | "kind" | "filename" | "sha256" | "capability" =>
                    value.as_str().is_some_and(|s| s.len() <= 96),
                _ => false,
            }),
        say!("server.invalid_recovery_kit_reference")
    );
    let reference = Reference::deserialize(value)
        .map_err(|_| anyhow::anyhow!(say!("server.invalid_recovery_kit_reference")))?;
    ensure!(
        reference.schema == REFERENCE
            && reference.sha256.len() == 64
            && reference.capability.len() == 64,
        say!("server.invalid_recovery_kit_reference")
    );
    let hash: [u8; 32] = hex::decode(&reference.sha256)?
        .try_into()
        .map_err(|_| anyhow::anyhow!(say!("server.invalid_archive_digest")))?;
    let filename = format!("{}.json", hex::encode(hash));
    ensure!(
        reference.filename == filename && hex::encode(hash) == reference.sha256,
        say!("server.invalid_archive_filename")
    );
    let dir = private_dir(data_dir)?;
    possession(&dir, &hash)?
        .verify_slice(&hex::decode(&reference.capability)?)
        .map_err(|_| {
            anyhow::anyhow!(say!("server.stage_the_original_recovery_kit_on_this_home"))
        })?;
    let permit = admit(&dir)?;
    fit(reference.bytes, &permit)?;
    let file = open_regular(&dir.join(filename), true)?;
    ensure!(
        file.metadata()?.len() == reference.bytes,
        say!("server.the_staged_recovery_kit_has_changed")
    );
    // The digest covers the same snapshot that is parsed. A concurrent file
    // replacement cannot substitute material after passkey approval.
    let mut bytes = Zeroizing::new(Vec::new());
    bytes.try_reserve_exact(usize::try_from(reference.bytes)? + 1)?;
    file.take(reference.bytes + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 == reference.bytes && Sha256::digest(&bytes).as_slice() == hash,
        say!("server.the_staged_recovery_kit_has_changed")
    );
    let document: Value = serde_json::from_slice(&bytes)?;
    let expected = match reference.kind.as_str() {
        "bundle" => PLAIN,
        "package" => PASSWORD,
        _ => bail!(say!("server.invalid_recovery_kit_kind")),
    };
    ensure!(
        Header::deserialize(&document)?.has_profile() == reference.has_profile
            && document["schema"].as_str() == Some(expected)
            && document["principal_id"].as_str() == Some(&reference.principal_id)
            && document["localhost_root"].as_str() == Some(&reference.localhost_root),
        say!("server.the_recovery_kit_account_or_format_does_not")
    );
    Ok((document, permit))
}

struct Count(u64);
impl Write for Count {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| io::Error::other("Recovery Kit length overflow"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn save_export(
    data_dir: &Path,
    doc: &Value,
    permit: &TransferPermit,
) -> anyhow::Result<Value> {
    let dir = private_dir(data_dir)?;
    let header = Header::deserialize(doc)?;
    header.kind()?;
    let mut size = Count(0);
    serde_json::to_writer_pretty(&mut size, doc)?;
    fit(size.0, permit)?;
    check_disk(&dir, size.0)?;
    let mut staged = NamedTempFile::new_in(&dir)?;
    {
        let mut writer = BufWriter::new(staged.as_file_mut());
        serde_json::to_writer_pretty(&mut writer, doc)?;
        writer.flush()?;
    }
    finish_staging(&dir, staged, header)
}

pub(crate) fn validate_archive_sha256(sha256: &str) -> anyhow::Result<[u8; 32]> {
    ensure!(
        sha256.len() == 64
            && sha256
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        say!("server.invalid_recovery_kit_archive_identifier")
    );
    let raw =
        hex::decode(sha256).context(say!("server.invalid_recovery_kit_archive_identifier"))?;
    raw.try_into()
        .map_err(|_| anyhow::anyhow!(say!("server.invalid_recovery_kit_archive_identifier")))
}

fn read_verified_reference_at(
    dir: &File,
    ref_filename: &str,
    expected_sha256: &str,
) -> anyhow::Result<(Reference, [u8; 32])> {
    let file = open_regular_at(dir, ref_filename)?;
    let mut bytes = Vec::new();
    file.take((MAX_REFERENCE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= MAX_REFERENCE_BYTES,
        say!("server.invalid_recovery_kit_reference_size")
    );
    let reference: Reference = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!(say!("server.invalid_recovery_kit_reference")))?;
    let hash = validate_archive_sha256(&reference.sha256)?;
    ensure!(
        reference.schema == REFERENCE
            && reference.sha256 == expected_sha256
            && reference.filename == format!("{expected_sha256}.json")
            && matches!(reference.kind.as_str(), "bundle" | "package")
            && reference.capability.len() == 64
            && !reference.principal_id.is_empty()
            && !reference.localhost_root.is_empty(),
        say!("server.invalid_recovery_kit_reference")
    );
    possession_at(dir, &hash)?
        .verify_slice(&hex::decode(&reference.capability)?)
        .map_err(|_| anyhow::anyhow!(say!("server.invalid_recovery_kit_reference_capability")))?;
    Ok((reference, hash))
}

fn matches_owner(reference: &Reference, filter: Option<(&str, &str)>) -> bool {
    filter.is_none_or(|(principal_id, localhost_root)| {
        reference.principal_id == principal_id && reference.localhost_root == localhost_root
    })
}

fn list_saved_archives_in_locked_dir(
    dir: &File,
    owner_filter: Option<(&str, &str)>,
) -> anyhow::Result<Vec<SavedLocalArchive>> {
    let mut out = Vec::new();
    for name in read_dir_names_at(dir)? {
        let Some(sha256) = name.strip_suffix(".reference.json") else {
            continue;
        };
        if validate_archive_sha256(sha256).is_err() {
            continue;
        }
        let Ok((reference, _)) = read_verified_reference_at(dir, &name, sha256) else {
            continue;
        };
        if !matches_owner(&reference, owner_filter) {
            continue;
        }
        let Ok(archive_file) = open_regular_at(dir, &reference.filename) else {
            continue;
        };
        let Ok(meta) = archive_file.metadata() else {
            continue;
        };
        out.push(SavedLocalArchive {
            folder: DIRECTORY,
            sha256: reference.sha256,
            filename: reference.filename,
            bytes: meta.len(),
            encrypted: reference.kind == "package",
            kind: reference.kind,
            has_profile: reference.has_profile,
            principal_id: reference.principal_id,
            localhost_root: reference.localhost_root,
        });
    }
    out.sort_by(|a, b| a.sha256.cmp(&b.sha256));
    Ok(out)
}

pub(crate) fn list_saved_archives(
    data_dir: &Path,
    owner_filter: Option<(&str, &str)>,
) -> anyhow::Result<Vec<SavedLocalArchive>> {
    let Some(dir) = open_locked_transfer_dir(data_dir, false)? else {
        return Ok(Vec::new());
    };
    list_saved_archives_in_locked_dir(&dir, owner_filter)
}

fn unlink_verified_archive_pair_at(
    dir: &File,
    sha256: &str,
    expected_owner: Option<(&str, &str)>,
) -> anyhow::Result<bool> {
    let ref_name = format!("{sha256}.reference.json");
    let (reference, _) = match read_verified_reference_at(dir, &ref_name, sha256) {
        Ok(verified) => verified,
        Err(err)
            if err
                .downcast_ref::<io::Error>()
                .is_some_and(|ioe| ioe.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(false);
        }
        Err(err) => return Err(err),
    };
    if !matches_owner(&reference, expected_owner) {
        // Treat another principal's digest identically to an absent digest to prevent probing.
        return Ok(false);
    }
    unlink_owner_regular_at(dir, &reference.filename, true)?;
    unlink_owner_regular_at(dir, &ref_name, false)?;
    Ok(true)
}

fn remove_saved_archive_in_locked_dir(
    dir: &File,
    sha256: &str,
    expected_owner: Option<(&str, &str)>,
) -> anyhow::Result<bool> {
    let removed = unlink_verified_archive_pair_at(dir, sha256, expected_owner)?;
    if removed {
        dir.sync_all()?;
    }
    Ok(removed)
}

pub(crate) fn remove_saved_archive(
    data_dir: &Path,
    sha256: &str,
    expected_owner: Option<(&str, &str)>,
) -> anyhow::Result<bool> {
    validate_archive_sha256(sha256)?;
    let Some(dir) = open_locked_transfer_dir(data_dir, true)? else {
        return Ok(false);
    };
    remove_saved_archive_in_locked_dir(&dir, sha256, expected_owner)
}

fn remove_all_saved_archives_in_locked_dir(
    dir: &File,
    expected_owner: Option<(&str, &str)>,
) -> anyhow::Result<usize> {
    let mut removed = 0usize;
    let mut candidate_shas = Vec::new();
    for name in read_dir_names_at(dir)? {
        let Some(sha256) = name.strip_suffix(".reference.json") else {
            continue;
        };
        if validate_archive_sha256(sha256).is_err() {
            continue;
        }
        let Ok((reference, _)) = read_verified_reference_at(dir, &name, sha256) else {
            continue;
        };
        if matches_owner(&reference, expected_owner) {
            candidate_shas.push(reference.sha256);
        }
    }
    candidate_shas.sort();
    for sha256 in candidate_shas {
        if unlink_verified_archive_pair_at(dir, &sha256, expected_owner)? {
            removed += 1;
        }
    }
    if removed > 0 {
        dir.sync_all()?;
    }
    // Only then nothing is left.
    remove_unfinished(dir)?;
    Ok(removed)
}

pub(crate) fn remove_all_saved_archives(
    data_dir: &Path,
    expected_owner: Option<(&str, &str)>,
) -> anyhow::Result<usize> {
    let Some(dir) = open_locked_transfer_dir(data_dir, true)? else {
        return Ok(0);
    };
    remove_all_saved_archives_in_locked_dir(&dir, expected_owner)
}

#[cfg(test)]
mod dirfd_race_tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    /// Home starts a program while a person looks at the saved kits. The program
    /// has the open folder until it runs, and nobody else is kept out by that.
    #[test]
    fn a_program_that_starts_meanwhile_holds_no_lock() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(DIRECTORY);
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        let locked = open_locked_transfer_dir(home.path(), true)
            .unwrap()
            .unwrap();
        let of_the_child = locked.try_clone().unwrap();
        assert!(list_saved_archives(home.path(), None).is_err());
        drop(locked);
        assert!(list_saved_archives(home.path(), None).unwrap().is_empty());
        drop(of_the_child);
    }

    /// The power went while a kit was saved. Its bytes have no name in any list, so
    /// the next start, the next save and "Remove all" take them away. A save that
    /// still runs, and a file that Home did not make, lose nothing.
    #[test]
    fn a_kit_that_was_cut_off_does_not_stay() {
        let home = tempfile::tempdir().unwrap();
        let data_dir = home.path();
        enable_export(data_dir).unwrap();
        let dir = data_dir.join(DIRECTORY);
        let other = dir.join(".tmp-of-a-person");
        fs::write(&other, b"mine").unwrap();
        type Clears = fn(&Path);
        let ways: [(&str, Clears); 3] = [
            ("the start", clear_unfinished),
            ("the next save", |home| drop(begin_export(home))),
            ("remove all", |home| {
                assert_eq!(remove_all_saved_archives(home, None).unwrap(), 0);
            }),
        ];
        for (way, clears) in ways {
            // What a stop leaves: the file is there, and nobody deletes it.
            let mut staged = NamedTempFile::new_in(&dir).unwrap();
            staged.write_all(b"a whole kit without a password").unwrap();
            let (_, left) = staged.keep().unwrap();
            let saving = open_locked_transfer_dir(data_dir, true).unwrap();
            clear_unfinished(data_dir);
            assert!(left.exists(), "{way}: somebody still saves");
            drop(saving);
            clears(data_dir);
            assert!(!left.exists(), "{way}");
        }
        assert_eq!(fs::read(&other).unwrap(), b"mine");
        assert!(export_available(data_dir));
    }

    #[test]
    fn dirfd_operations_resist_parent_rename_and_symlink_replacement() {
        let home = tempfile::tempdir().unwrap();
        let data_dir = home.path();
        enable_export(data_dir).unwrap();

        // Populate two archives in the genuine recovery-kit-transfer directory.
        let dir_path = data_dir.join(DIRECTORY);
        let decoy = home.path().join("decoy");
        fs::create_dir_all(&decoy).unwrap();
        fs::set_permissions(&decoy, fs::Permissions::from_mode(0o700)).unwrap();
        let digest_a = "a".repeat(64);
        let digest_b = "b".repeat(64);
        let write_pair = |target_dir: &Path, digest: &str, key_dir: &Path| {
            let payload = format!(r#"{{"schema":"{PLAIN}","digest":"{digest}"}}"#);
            let hash = hex::decode(digest).unwrap();
            let key = read_key(key_dir).unwrap();
            let mut mac = Hmac::<Sha256>::new_from_slice(key.as_ref()).unwrap();
            mac.update(b"elastos.recovery-kit.local-possession/v1\0");
            mac.update(&hash);
            let cap = hex::encode(mac.finalize().into_bytes());
            let ref_doc = serde_json::json!({
                "schema": REFERENCE,
                "kind": "bundle",
                "sha256": digest,
                "bytes": payload.len(),
                "principal_id": "person:test",
                "localhost_root": "localhost://test",
                "has_profile": true,
                "filename": format!("{digest}.json"),
                "capability": cap,
            });
            let data_path = target_dir.join(format!("{digest}.json"));
            let ref_path = target_dir.join(format!("{digest}.reference.json"));
            fs::write(&data_path, payload).unwrap();
            fs::write(&ref_path, ref_doc.to_string()).unwrap();
            fs::set_permissions(&data_path, fs::Permissions::from_mode(0o600)).unwrap();
            fs::set_permissions(&ref_path, fs::Permissions::from_mode(0o600)).unwrap();
        };
        write_pair(&dir_path, &digest_a, &dir_path);
        write_pair(&dir_path, &digest_b, &dir_path);
        // Mirror identical digests into a symlink-targeted decoy directory.
        write_pair(&decoy, &digest_a, &dir_path);
        write_pair(&decoy, &digest_b, &dir_path);

        // Lock genuine directory fd BEFORE simulating an external rename+symlink swap.
        let shared_fd = open_locked_transfer_dir(data_dir, false).unwrap().unwrap();
        let moved = home.path().join("moved-transfer");
        fs::rename(&dir_path, &moved).unwrap();
        symlink(&decoy, &dir_path).unwrap();

        // Public path-opening calls now see the symlink and must refuse fail-closed.
        assert!(list_saved_archives(data_dir, None).is_err());
        assert!(remove_saved_archive(data_dir, &digest_a, None).is_err());
        assert!(remove_all_saved_archives(data_dir, None).is_err());
        assert!(decoy.join(format!("{digest_a}.json")).exists());
        assert!(decoy.join(format!("{digest_b}.json")).exists());

        // Operations bound to the original locked fd operate strictly inside `moved`, leaving `decoy` untouched.
        let listed = list_saved_archives_in_locked_dir(&shared_fd, None).unwrap();
        assert_eq!(listed.len(), 2);
        drop(shared_fd);

        // Re-lock `moved` via an open dirfd directly (simulating rename after exclusive open).
        let excl_fd = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&moved)
            .unwrap();
        excl_fd.try_lock().unwrap();
        assert!(remove_saved_archive_in_locked_dir(&excl_fd, &digest_a, None).unwrap());
        assert!(!moved.join(format!("{digest_a}.json")).exists());
        assert!(decoy.join(format!("{digest_a}.json")).exists());
        assert_eq!(
            remove_all_saved_archives_in_locked_dir(&excl_fd, None).unwrap(),
            1
        );
        assert!(!moved.join(format!("{digest_b}.json")).exists());
        assert!(decoy.join(format!("{digest_b}.json")).exists());
    }
}

#[cfg(test)]
pub(crate) mod test_memory {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    static OBSERVED: LazyLock<Mutex<HashMap<PathBuf, Option<HostMemory>>>> =
        LazyLock::new(Default::default);

    pub(crate) struct Guard(PathBuf);

    pub(crate) fn set(data_dir: &Path, observed: Option<HostMemory>) -> Guard {
        let dir = data_dir.join(DIRECTORY);
        assert!(OBSERVED
            .lock()
            .unwrap()
            .insert(dir.clone(), observed)
            .is_none());
        Guard(dir)
    }

    pub(super) fn get(dir: &Path) -> Option<Option<HostMemory>> {
        OBSERVED.lock().unwrap().get(dir).copied()
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            OBSERVED.lock().unwrap().remove(&self.0);
        }
    }
}
