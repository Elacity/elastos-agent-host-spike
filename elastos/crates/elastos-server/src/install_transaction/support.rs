//! Hash-bound support trees share the release journal and its recovery owner.
use super::*;
use crate::capsule_record::Admission;
#[cfg(unix)]
use crate::crypto::FileHash;
use elastos_common::durable_file::step;

pub(super) const SCRATCH: &str = ".elastos.update-support";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub path: PathBuf,
    pub(super) original: Option<String>,
    pub(super) candidate: Option<String>,
}

pub(super) fn scratch(tx: &InstallTransaction, index: usize, candidate: bool) -> PathBuf {
    tx.data_dir.join(SCRATCH).join(format!(
        "{}-{index}",
        if candidate { "stage" } else { "rollback" }
    ))
}

// Delivery copies are consumed by atomic renames. stage/rollback remain the
// immutable, journal-bound recovery sources until the transaction is retired.
pub(super) fn delivery(tx: &InstallTransaction, index: usize, candidate: bool) -> PathBuf {
    tx.data_dir.join(SCRATCH).join(format!(
        "{}-{index}",
        if candidate { "activate" } else { "restore" }
    ))
}

/// The signed model catalogue is the one top-level file a release's support may replace.
const MODEL_CATALOG: &str = "model-catalog.json";

pub(crate) fn validate_support_path(path: &Path) -> anyhow::Result<()> {
    if path == Path::new(MODEL_CATALOG) {
        return Ok(());
    }
    let mut parts = path.components();
    anyhow::ensure!(matches!(parts.next(), Some(std::path::Component::Normal(name)) if ["bin", "capsules", "libexec", "tools", "scripts"].iter().any(|allowed| name == *allowed))
        && parts.all(|part| matches!(part, std::path::Component::Normal(name) if !name.to_string_lossy().starts_with(".elastos."))), "unsafe release support path");
    Ok(())
}

pub(super) fn validate_entries(tx: &InstallTransaction, entries: &[Entry]) -> anyhow::Result<()> {
    for (index, entry) in entries.iter().enumerate() {
        let path = &entry.path;
        validate_support_path(path)?;
        if path.components().count() == 1
            && path != Path::new(MODEL_CATALOG)
            && (entry.original.is_some() || entry.candidate.is_none())
            || tx
                .destinations
                .values()
                .any(|dest| dest.starts_with(tx.data_dir.join(path)))
            || entries[..index]
                .iter()
                .any(|other| other.path.starts_with(path) || path.starts_with(&other.path))
            || entry
                .original
                .as_ref()
                .is_some_and(|hash| !valid_hash(hash))
            || entry
                .candidate
                .as_ref()
                .is_some_and(|hash| !valid_hash(hash))
        {
            bail!("unsafe or overlapping release support path");
        }
        tx.check_parent(tx.data_dir.join(path).parent().unwrap(), false)?;
    }
    Ok(())
}

// The digest frames names, types, modes, lengths and link targets, independent of
// the tree's stage/live/rollback location. Open regular files without following links.
#[cfg(unix)]
pub(super) fn state(path: &Path) -> anyhow::Result<Option<String>> {
    state_with(path, 0)
}

/// [`state`], as it would be without the permissions `opened` of the tree's own folder.
#[cfg(unix)]
fn state_with(path: &Path, opened: u32) -> anyhow::Result<Option<String>> {
    let top = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
        Ok(meta) => meta.mode() & 0o777 & !opened,
    };
    fn visit(path: &Path, top: Option<u32>, hash: &mut FileHash) -> anyhow::Result<()> {
        let meta = fs::symlink_metadata(path)?;
        if meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o7022 != 0 && !meta.file_type().is_symlink()
        {
            bail!(
                say!("cli.unsafe_release_support_ownership_or_mode_at"),
                path = path.display()
            );
        }
        hash.update(top.unwrap_or(meta.mode() & 0o777).to_le_bytes());
        if meta.file_type().is_symlink() {
            hash.update(b"link");
            let target = fs::read_link(path)?;
            let bytes = target.as_os_str().as_encoded_bytes();
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        } else if meta.is_dir() {
            hash.update(b"directory");
            let mut children = fs::read_dir(path)?.collect::<Result<Vec<_>, _>>()?;
            children.sort_by_key(|child| child.file_name());
            hash.update((children.len() as u64).to_le_bytes());
            for child in children {
                let name = child.file_name();
                let bytes = name.as_encoded_bytes();
                hash.update((bytes.len() as u64).to_le_bytes());
                hash.update(bytes);
                visit(&child.path(), None, hash)?;
            }
        } else if meta.is_file() {
            hash.update(b"file");
            hash.update(meta.len().to_le_bytes());
            let mut input = open_read(path)?;
            check_file(&input, path, false)?;
            std::io::copy(&mut input, &mut HashWriter(hash))?;
        } else {
            bail!("unsupported release support file type");
        }
        Ok(())
    }
    let mut digest = FileHash::new();
    visit(path, Some(top), &mut digest)?;
    Ok(Some(hex::encode(digest.finalize())))
}

#[cfg(windows)]
fn state(_path: &Path) -> anyhow::Result<Option<String>> {
    Err(unsupported_windows(
        "installation support tree identity and ownership",
    ))
}

#[cfg(unix)]
struct HashWriter<'a>(&'a mut FileHash);
#[cfg(unix)]
impl Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A copy that keeps the shared free space.
pub(crate) fn copy_tree(source: &Path, dest: &Path) -> anyhow::Result<()> {
    copy_tree_with(source, dest, None, &require_controller_update_space)
}

/// Only the old terminal updater needs a copy beside it. `goes_on` is asked before each
/// file and each block of one: a slow copy of a large part ends with whoever wanted it.
#[cfg(unix)]
pub(crate) fn copy_support_tree(
    source: &Path,
    dest: &Path,
    goes_on: &dyn Fn() -> bool,
) -> anyhow::Result<()> {
    copy_tree_with(
        source,
        dest,
        Some(goes_on),
        &require_controller_update_space,
    )
}

#[cfg(unix)]
fn recovery_file(
    source: &Path,
    dest: &Path,
    meta: &fs::Metadata,
) -> anyhow::Result<(File, File, bool)> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    use std::os::fd::AsRawFd as _;

    // A legacy helper can have several names or have been installed under
    // umask 002. Check the opened source and give the copy its own safe mode.
    let input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(source)?;
    let opened = input.metadata()?;
    anyhow::ensure!(
        opened.is_file()
            && opened.uid() == unsafe { libc::geteuid() }
            && opened.nlink() > 0
            && opened.mode() & 0o6000 == 0
            && (opened.dev(), opened.ino()) == (meta.dev(), meta.ino()),
        "unsafe recovery source"
    );
    require_controller_update_space(dest.parent().unwrap(), opened.len())?;
    #[cfg(target_os = "macos")]
    {
        let name = std::ffi::CString::new(dest.as_os_str().as_encoded_bytes())?;
        // SAFETY: input stays open and name is terminated. A clone creates a new inode.
        if unsafe { libc::fclonefileat(input.as_raw_fd(), libc::AT_FDCWD, name.as_ptr(), 0) } == 0 {
            let output = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(dest)?;
            return Ok((input, output, true));
        }
    }
    let output = open_new(dest, 0o600)?;
    #[cfg(target_os = "linux")]
    // SAFETY: both descriptors remain open throughout this file-to-file clone.
    let cloned = unsafe { libc::ioctl(output.as_raw_fd(), libc::FICLONE, input.as_raw_fd()) } == 0;
    #[cfg(not(target_os = "linux"))]
    let cloned = false;
    Ok((input, output, cloned))
}

#[cfg(unix)]
fn sync_copy(file: &File, recovery: bool) -> anyhow::Result<()> {
    if recovery {
        // Linux flushes the whole copy with syncfs. On macOS push each file
        // to the device and pay for one hardware flush at the end of the tree.
        #[cfg(target_os = "linux")]
        return Ok(());
        #[cfg(target_os = "macos")]
        {
            use std::os::fd::AsRawFd as _;
            // SAFETY: the borrowed file holds the descriptor open.
            return match unsafe { libc::fsync(file.as_raw_fd()) } {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error().into()),
            };
        }
    }
    Ok(file.sync_all()?)
}

#[cfg(unix)]
fn copy_tree_with(
    source: &Path,
    dest: &Path,
    recovery: Option<&dyn Fn() -> bool>,
    room: &dyn Fn(&Path, u64) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let check = || {
        anyhow::ensure!(
            recovery.is_none_or(|goes_on| goes_on()),
            "the updater has ended"
        );
        Ok::<_, anyhow::Error>(())
    };
    check()?;
    let meta = fs::symlink_metadata(source)?;
    let mode = meta.mode() & if recovery.is_some() { 0o755 } else { 0o777 };
    if meta.file_type().is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(source)?, dest)?;
        let name = std::ffi::CString::new(dest.as_os_str().as_encoded_bytes())?;
        let times = [
            libc::timespec {
                tv_sec: meta.atime(),
                tv_nsec: meta.atime_nsec() as _,
            },
            libc::timespec {
                tv_sec: meta.mtime(),
                tv_nsec: meta.mtime_nsec() as _,
            },
        ];
        if unsafe {
            libc::utimensat(
                libc::AT_FDCWD,
                name.as_ptr(),
                times.as_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
    } else if meta.is_dir() {
        // Open for the copy: the source can be a folder that Home sealed.
        fs::DirBuilder::new().mode(mode | 0o700).create(dest)?;
        for child in fs::read_dir(source)? {
            let child = child?;
            copy_tree_with(&child.path(), &dest.join(child.file_name()), recovery, room)?;
        }
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(dest)?;
        directory.set_permissions(fs::Permissions::from_mode(mode))?;
        directory.set_times(fs::FileTimes::new().set_modified(meta.modified()?))?;
        sync_copy(&directory, recovery.is_some())?;
    } else if meta.is_file() {
        let (mut input, mut output, cloned) = match recovery {
            Some(_) => recovery_file(source, dest, &meta)?,
            None => (open_read(source)?, open_new(dest, mode)?, false),
        };
        if !cloned {
            let mut buffer = [0; 64 * 1024];
            loop {
                check()?;
                let count = input.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                room(dest.parent().unwrap(), count as u64)?;
                output.write_all(&buffer[..count])?;
            }
        }
        output.set_permissions(fs::Permissions::from_mode(mode))?;
        output.set_times(fs::FileTimes::new().set_modified(meta.modified()?))?;
        if recovery.is_some() {
            check_file(&output, dest, false)?;
            anyhow::ensure!(
                output.metadata()?.len() == meta.len(),
                "incomplete recovery copy"
            );
        }
        sync_copy(&output, recovery.is_some())?;
    } else {
        bail!("unsupported release support file type");
    }
    Ok(())
}

#[cfg(windows)]
fn copy_tree_with(
    _source: &Path,
    _dest: &Path,
    _recovery: Option<&dyn Fn() -> bool>,
    _room: &dyn Fn(&Path, u64) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    Err(unsupported_windows("installation support tree copy"))
}

pub(super) fn remove(path: &Path) -> anyhow::Result<()> {
    crate::setup::local_model_engine_receipt::remove_protected_tree(path)
}

// Home seals the local AI engine: its folders have no write permission. Such a folder
// can get another name beside itself, but it cannot go to another parent, because that
// writes to the folder. So it passes through one reserved name beside its live path.
// A stop then leaves the live path whole or absent, which recovery accepts, and
// `restore` clears the reserved name.

#[cfg(unix)]
fn is_sealed(path: &Path) -> anyhow::Result<bool> {
    let meta = fs::symlink_metadata(path)?;
    Ok(meta.is_dir() && meta.mode() & 0o200 == 0)
}

/// The reserved name beside `live`, cleared of what an earlier stop left there.
#[cfg(unix)]
fn beside(live: &Path) -> anyhow::Result<PathBuf> {
    let (Some(parent), Some(name)) = (live.parent(), live.file_name()) else {
        bail!("release support has no parent: {}", live.display());
    };
    let path = crate::setup::replacement_scratch(parent, name);
    anyhow::ensure!(
        crate::setup::remove_replacement_leftover(&path, unsafe { libc::geteuid() })?,
        "cannot move {}: its replacement name is taken",
        live.display()
    );
    Ok(path)
}

/// Moves a sealed folder to another parent, and seals it again there.
#[cfg(unix)]
fn move_sealed(from: &Path, to: &Path) -> anyhow::Result<()> {
    let mode = fs::symlink_metadata(from)?.mode() & 0o777;
    fs::set_permissions(from, fs::Permissions::from_mode(mode | 0o200))?;
    step()?;
    fs::rename(from, to)?;
    step()?;
    fs::set_permissions(to, fs::Permissions::from_mode(mode))?;
    Ok(())
}

/// Takes a tree off its live path in one step.
#[cfg(unix)]
fn take_off(live: &Path, to: &Path) -> anyhow::Result<()> {
    if !is_sealed(live)? {
        return Ok(fs::rename(live, to)?);
    }
    let beside = beside(live)?;
    fs::rename(live, &beside)?;
    step()?;
    move_sealed(&beside, to)
}

/// Gives a tree its live path in one step. `copy` leaves a sealed `from` as it is
/// recorded: until the update is decided, recovery accepts no change to it.
#[cfg(unix)]
fn put_live(from: &Path, live: &Path, copy: bool) -> anyhow::Result<()> {
    if !is_sealed(from)? {
        return Ok(fs::rename(from, live)?);
    }
    let beside = beside(live)?;
    if copy {
        copy_tree(from, &beside)?;
    } else {
        move_sealed(from, &beside)?;
    }
    step()?;
    Ok(fs::rename(&beside, live)?)
}

/// Whether `path` is the recorded tree. [`move_sealed`] opens a sealed folder while
/// it moves it, and a stop leaves it open. That folder is the recorded one too.
#[cfg(unix)]
fn is_recorded(path: &Path, recorded: &Option<String>) -> anyhow::Result<bool> {
    Ok(recorded.is_some()
        && (state(path)? == *recorded
            || fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
                && state_with(path, 0o200)? == *recorded))
}

/// [`is_recorded`], and the folder that a stop left open is sealed again.
#[cfg(unix)]
fn take_recorded(path: &Path, recorded: &Option<String>) -> anyhow::Result<bool> {
    let found = is_recorded(path, recorded)?;
    if found && state(path)? != *recorded {
        let mode = fs::symlink_metadata(path)?.mode() & 0o777;
        fs::set_permissions(path, fs::Permissions::from_mode(mode & !0o200))?;
    }
    Ok(found)
}

/// Where a stop can leave a sealed folder on its way between two parents.
#[cfg(unix)]
fn on_its_way(live: &Path) -> Option<PathBuf> {
    Some(crate::setup::replacement_scratch(
        live.parent()?,
        live.file_name()?,
    ))
}

#[cfg(windows)]
fn is_recorded(path: &Path, recorded: &Option<String>) -> anyhow::Result<bool> {
    Ok(recorded.is_some() && state(path)? == *recorded)
}

#[cfg(windows)]
fn take_recorded(path: &Path, recorded: &Option<String>) -> anyhow::Result<bool> {
    is_recorded(path, recorded)
}

#[cfg(windows)]
fn on_its_way(_live: &Path) -> Option<PathBuf> {
    None
}

/// Whether the tree of before is still there in one of the places from which
/// [`restore`] puts it back. Without room for another copy it uses the saved one.
fn is_saved(tx: &InstallTransaction, index: usize, entry: &Entry) -> anyhow::Result<bool> {
    if state(&scratch(tx, index, false))? == entry.original
        || is_recorded(&delivery(tx, index, false), &entry.original)?
    {
        return Ok(true);
    }
    match on_its_way(&tx.data_dir.join(&entry.path)) {
        Some(path) => is_recorded(&path, &entry.original),
        None => Ok(false),
    }
}

#[cfg(windows)]
fn take_off(live: &Path, to: &Path) -> anyhow::Result<()> {
    Ok(fs::rename(live, to)?)
}

#[cfg(windows)]
fn put_live(from: &Path, live: &Path, _copy: bool) -> anyhow::Result<()> {
    Ok(fs::rename(from, live)?)
}

pub(super) fn prepare(
    tx: &InstallTransaction,
    paths: &[(PathBuf, PathBuf)],
    _admission: Option<&Admission>,
) -> anyhow::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut journal = tx.read_journal()?.context("prepared release missing")?;
    anyhow::ensure!(
        journal.phase == Phase::Prepared && journal.support.is_empty() && journal.restart.is_none(),
        "support staging requires a prepared release"
    );
    for (relative, source) in paths {
        validate_support_path(relative)?;
        anyhow::ensure!(
            relative.components().count() > 1
                || relative == Path::new(MODEL_CATALOG)
                || source.is_dir(),
            "new support root must be a directory"
        );
        #[cfg(unix)]
        if relative == Path::new("capsules") {
            stage_capsule_records(&tx.data_dir, source, _admission)?;
        }
        journal.support.push(Entry {
            path: relative.clone(),
            original: state(&tx.data_dir.join(relative))?,
            candidate: if source.as_os_str().is_empty() {
                None
            } else {
                state(source)?
            },
        });
    }
    validate_entries(tx, &journal.support)?;
    let directory = tx.data_dir.join(SCRATCH);
    anyhow::ensure!(
        !directory.exists(),
        "unresolved support scratch requires recovery"
    );
    // Journal before any scratch allocation. Staging leaves the live set intact.
    journal.phase = Phase::Staging;
    tx.write_journal(&journal)?;
    let result = (|| {
        create_private_directory(&directory)?;
        sync_directory(&tx.data_dir)?;
        for (index, entry) in journal.support.iter().enumerate() {
            if entry.candidate.is_some() {
                copy_tree(&paths[index].1, &scratch(tx, index, true))?;
                copy_tree(&scratch(tx, index, true), &delivery(tx, index, true))?;
            }
            if entry.original.is_some() {
                copy_tree(&tx.data_dir.join(&entry.path), &scratch(tx, index, false))?;
            }
            require_original(tx, &journal.support)?;
        }
        journal.phase = Phase::Prepared;
        tx.write_journal(&journal)?;
        validate_scratch(tx, &journal)
    })();
    tx.restore_on_error(result)
}

pub(super) fn require_original(tx: &InstallTransaction, entries: &[Entry]) -> anyhow::Result<()> {
    require_installed(tx, entries, true)
}

// A complete capsules root already contains its ledger and sidecars. Host
// tools can also contain capsule.json, but their identity is the signed archive.
pub(super) fn is_capsule_folder(relative: &Path, source: &Path) -> bool {
    relative.starts_with("capsules")
        && relative != Path::new("capsules")
        && !source.as_os_str().is_empty()
        && source.join("capsule.json").is_file()
}

fn record_capsule_folders(tx: &InstallTransaction, entries: &[Entry]) -> anyhow::Result<()> {
    for entry in entries {
        let dest = tx.data_dir.join(&entry.path);
        if is_capsule_folder(&entry.path, &dest) {
            crate::setup::write_install_cid(&tx.data_dir, &dest, &dest)?;
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn verify_archive(
    data_dir: &Path,
    dir: &Path,
    admission: Option<&Admission>,
    error: anyhow::Error,
) -> anyhow::Result<()> {
    use crate::bundle_admission::{archive_walk_limit, walk_refusal};
    use elastos_bundle_identity::Refusal;
    // Only the two size limits can defer to archive identity. Replay the signed
    // release check, which compares streamed file digests without a folder CID.
    let Some(pins) = admission.and_then(|a| a.pins.as_deref()) else {
        return Err(error);
    };
    let refusal = error.downcast::<Refusal>()?;
    if !archive_walk_limit(&walk_refusal(refusal.clone())) {
        return Err(refusal.into());
    }
    let store = dir.ancestors().nth(2).context("missing capsule store")?;
    let row = pins
        .resolve_installed_path(store, dir)
        .context("capsule outside signed destinations")?;
    futures_lite::future::block_on(crate::setup::judge_installed_closure(
        data_dir, store, &row, pins,
    ))
    .map(|_| ())
}

#[cfg(unix)]
fn stage_capsule_records(
    data_dir: &Path,
    stage: &Path,
    admission: Option<&Admission>,
) -> anyhow::Result<()> {
    let mut rows = BTreeMap::new();
    let root = data_dir.join("capsules");
    for child in fs::read_dir(stage)? {
        let dir = child?.path();
        if dir.join("capsule.json").is_file() {
            match crate::setup::write_install_record(&dir, &dir) {
                Ok(cid) => {
                    let dest = root.join(dir.file_name().unwrap());
                    rows.insert(dest.to_string_lossy().into_owned(), cid);
                }
                Err(error) => verify_archive(data_dir, &dir, admission, error)?,
            }
        }
    }
    let ledger = stage.join(crate::setup::INSTALL_CID_LEDGER);
    write_new(&ledger, &serde_json::to_vec_pretty(&rows)?, 0o600)
}

#[cfg(all(test, unix))]
#[test]
fn cli_stages_capsule_records_for_non_utf8_data_dir() -> anyhow::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let stage = tempfile::tempdir()?;
    let dir = super::restart_tests::stage_test_capsule(stage.path(), "probe")?;
    let data_dir = Path::new(std::ffi::OsStr::from_bytes(b"/home/\xff"));
    stage_capsule_records(data_dir, stage.path(), None)?;
    let rows: BTreeMap<String, String> = serde_json::from_slice(&fs::read(
        stage.path().join(crate::setup::INSTALL_CID_LEDGER),
    )?)?;
    let cid = fs::read_to_string(crate::setup::install_cid_record(&dir)?)?;
    assert_eq!(rows["/home/\u{fffd}/capsules/probe"], cid.trim());
    Ok(())
}

pub(super) fn require_installed(
    tx: &InstallTransaction,
    entries: &[Entry],
    previous: bool,
) -> anyhow::Result<()> {
    for entry in entries {
        anyhow::ensure!(
            state(&tx.data_dir.join(&entry.path))?
                == if previous {
                    entry.original.clone()
                } else {
                    entry.candidate.clone()
                },
            say!("cli.installed_release_support_changed_at_path"),
            path = tx.data_dir.join(&entry.path).display(),
            binary = super::recovery_instruction(&tx.binary).unwrap_or_default()
        );
    }
    Ok(())
}

pub(super) fn validate_scratch(tx: &InstallTransaction, journal: &Journal) -> anyhow::Result<()> {
    let directory = tx.data_dir.join(SCRATCH);
    if !directory.exists() {
        if !journal.support.is_empty() && journal.phase != Phase::Staging {
            let previous = match journal.restart.as_ref().map(|restart| restart.phase) {
                None if journal.phase == Phase::Committed => false,
                None if journal.phase == Phase::Recovering => true,
                Some(RestartPhase::CandidateReady) => false,
                Some(RestartPhase::PreviousReady) => true,
                _ => bail!(say!("cli.support_scratch_missing_retain_recovery")),
            };
            require_installed(tx, &journal.support, previous)?;
        }
        return Ok(());
    }
    check_private_directory(&directory)?;
    for item in fs::read_dir(&directory)? {
        let item = item?;
        let mut found = false;
        for (index, entry) in journal.support.iter().enumerate() {
            for candidate in [false, true] {
                if item.path() == scratch(tx, index, candidate)
                    || item.path() == delivery(tx, index, candidate)
                {
                    // An interrupted copy has no activation authority.
                    if journal.phase != Phase::Staging {
                        // A late write to the parked original requires an intact snapshot.
                        let parked = !candidate
                            && entry.original.is_some()
                            && journal.phase != Phase::Prepared
                            && item.path() == delivery(tx, index, false);
                        // Restore moves a failed folder here only to delete it. Power can
                        // fail halfway through that; nothing reads it again.
                        let discarded = candidate
                            && journal.phase == Phase::Recovering
                            && item.path() == delivery(tx, index, true);
                        anyhow::ensure!(
                            discarded
                                || state(&item.path())?
                                    == if candidate {
                                        entry.candidate.clone()
                                    } else {
                                        entry.original.clone()
                                    }
                                || parked && is_saved(tx, index, entry)?,
                            say!("cli.release_support_scratch_changed_at_path_keep"),
                            path = item.path().display()
                        );
                    }
                    found = true;
                }
            }
        }
        anyhow::ensure!(found, "foreign release support scratch");
    }
    if matches!(journal.phase, Phase::Prepared) {
        for (index, entry) in journal.support.iter().enumerate() {
            anyhow::ensure!(
                state(&scratch(tx, index, true))? == entry.candidate
                    && state(&scratch(tx, index, false))? == entry.original,
                "incomplete release support stage"
            );
        }
    }
    Ok(())
}

pub(super) fn activate(tx: &InstallTransaction, entries: &[Entry]) -> anyhow::Result<()> {
    require_original(tx, entries)?;
    for (index, entry) in entries.iter().enumerate() {
        if entry.original.is_none() && entry.candidate.is_none() {
            continue;
        }
        let destination = tx.data_dir.join(&entry.path);
        tx.check_parent(destination.parent().unwrap(), true)?;
        if entry.original.is_some() {
            // Park the whole tree atomically. The snapshot stays independent of live handles.
            let previous = delivery(tx, index, false);
            anyhow::ensure!(state(&previous)?.is_none(), "support restore path occupied");
            take_off(&destination, &previous)?;
            sync_directory(destination.parent().unwrap())?;
            sync_directory(previous.parent().unwrap())?;
            anyhow::ensure!(state(&previous)? == entry.original, "support changed");
        }
        if entry.candidate.is_some() {
            let prepared = delivery(tx, index, true);
            // Journals from older controllers have only the stage copy.
            let prepared = if fs::symlink_metadata(&prepared).is_ok() {
                prepared
            } else {
                scratch(tx, index, true)
            };
            put_live(&prepared, &destination, true)?;
        }
        sync_directory(destination.parent().unwrap())?;
    }
    require_installed(tx, entries, false)
}

// This is a repair plan, never a replacement digest. Every source file, mode,
// and link must still match a journal-bound copy. Only regular Python cache
// files with a recorded source can be replaced or removed before exact hashing.
#[cfg(unix)]
fn cache_drift_only(current: &Path, recorded: &Path) -> anyhow::Result<bool> {
    if state(current)? == state(recorded)? {
        return Ok(true);
    }
    let live = fs::symlink_metadata(current).ok();
    let saved = fs::symlink_metadata(recorded).ok();
    if live.as_ref().is_some_and(|m| m.file_type().is_symlink())
        || saved.as_ref().is_some_and(|m| m.file_type().is_symlink())
    {
        return Ok(false);
    }
    let cache_directory = current
        .file_name()
        .is_some_and(|name| name == "__pycache__");
    if cache_directory {
        for directory in [current, recorded] {
            if let Ok(meta) = fs::symlink_metadata(directory) {
                if !meta.is_dir() {
                    return Ok(false);
                }
                for child in fs::read_dir(directory)? {
                    let child = child?;
                    let name = child.file_name();
                    let name = name.to_string_lossy();
                    let meta = fs::symlink_metadata(child.path())?;
                    let source = recorded
                        .parent()
                        .unwrap()
                        .join(format!("{}.py", name.split('.').next().unwrap_or("")));
                    if !meta.is_file()
                        || !name.ends_with(".pyc")
                        || !fs::symlink_metadata(source).is_ok_and(|m| m.is_file())
                    {
                        return Ok(false);
                    }
                }
            }
        }
        return Ok(true);
    }
    match (live, saved) {
        (Some(live), Some(saved))
            if live.is_dir() && saved.is_dir() && live.mode() == saved.mode() =>
        {
            let mut names = BTreeSet::new();
            for directory in [current, recorded] {
                for child in fs::read_dir(directory)? {
                    names.insert(child?.file_name());
                }
            }
            for name in names {
                if !cache_drift_only(&current.join(&name), &recorded.join(&name))? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

#[cfg(windows)]
fn cache_drift_only(_current: &Path, _recorded: &Path) -> anyhow::Result<bool> {
    Err(unsupported_windows("installation support cache identity"))
}

fn has_recorded_cache_repair(
    tx: &InstallTransaction,
    index: usize,
    entry: &Entry,
) -> anyhow::Result<bool> {
    for (candidate, expected) in [(true, &entry.candidate), (false, &entry.original)] {
        let recorded = scratch(tx, index, candidate);
        if expected.is_some()
            && state(&recorded)? == *expected
            && cache_drift_only(&tx.data_dir.join(&entry.path), &recorded)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn validate_restore(tx: &InstallTransaction, entries: &[Entry]) -> anyhow::Result<()> {
    let allow_missing = tx
        .read_journal()?
        .is_some_and(|journal| matches!(journal.phase, Phase::Committing | Phase::Recovering));
    for (index, entry) in entries.iter().enumerate() {
        let current = state(&tx.data_dir.join(&entry.path))?;
        anyhow::ensure!(
            current == entry.original
                || current == entry.candidate
                || allow_missing && current.is_none()
                || has_recorded_cache_repair(tx, index, entry)?,
            say!("cli.release_support_at_path_changed_this_path"),
            path = tx.data_dir.join(&entry.path).display()
        );
        if current != entry.original {
            anyhow::ensure!(
                is_saved(tx, index, entry)?,
                say!("cli.release_support_rollback_changed_at_the_false"),
                the_false = scratch(tx, index, false).display()
            );
        }
    }
    Ok(())
}

pub(super) fn restore(tx: &InstallTransaction, entries: &[Entry]) -> anyhow::Result<()> {
    validate_restore(tx, entries)?;
    for (index, entry) in entries.iter().enumerate() {
        let destination = tx.data_dir.join(&entry.path);
        // A stop can leave the folder of before under the reserved name, one step from
        // its place. It goes there now: no other copy may be left, nor room for one.
        if let Some(path) = on_its_way(&destination) {
            if state(&destination)?.is_none() && take_recorded(&path, &entry.original)? {
                fs::rename(&path, &destination)?;
                sync_directory(destination.parent().unwrap())?;
            }
        }
        // Anything else under that name goes. Restoring needs the name only for a
        // sealed folder, and then `beside` refuses a name that stays taken.
        #[cfg(unix)]
        let _ = beside(&destination);
        if state(&destination)? == entry.original {
            continue;
        }
        let recorded = scratch(tx, index, false);
        if entry.original.is_some()
            && state(&recorded)? == entry.original
            && cache_drift_only(&destination, &recorded)?
        {
            repair_cache_tree(&destination, &recorded)?;
        } else {
            let parked = delivery(tx, index, false);
            let refill = || -> anyhow::Result<()> {
                remove(&parked)?;
                match copy_tree(&recorded, &parked) {
                    // The way back must not ask for room. The saved copy is all it needs.
                    Err(error) if crate::update_controller::controller_space_error(&error) => {
                        remove(&parked)?;
                        step()?;
                        fs::rename(&recorded, &parked)?;
                        step()?;
                    }
                    copied => copied?,
                }
                anyhow::ensure!(state(&parked)? == entry.original, "rollback changed");
                Ok(())
            };
            // Take a folder off its live path in one step; cleanup deletes it later.
            // Deleting it in place could leave half of it there after a power cut,
            // and recovery refuses a folder it does not recognize.
            let discard = || -> anyhow::Result<()> {
                let discarded = delivery(tx, index, true);
                if state(&destination)?.is_some() {
                    remove(&discarded)?;
                    take_off(&destination, &discarded)?;
                    sync_directory(discarded.parent().unwrap())?;
                }
                Ok(())
            };
            if entry.original.is_some() && !take_recorded(&parked, &entry.original)? {
                refill()?;
            }
            discard()?;
            if entry.original.is_some() {
                put_live(&parked, &destination, false)?;
                if state(&destination)? != entry.original {
                    refill()?;
                    discard()?;
                    put_live(&parked, &destination, false)?;
                }
                sync_directory(recorded.parent().unwrap())?;
            }
        }
        sync_directory(destination.parent().unwrap())?;
    }
    require_original(tx, entries)
}

fn repair_cache_tree(current: &Path, recorded: &Path) -> anyhow::Result<()> {
    if state(current)? == state(recorded)? {
        return Ok(());
    }
    anyhow::ensure!(
        cache_drift_only(current, recorded)?,
        say!("cli.release_support_changed_at_current_keep_the"),
        current = current.display()
    );
    if current
        .file_name()
        .is_some_and(|name| name == "__pycache__")
    {
        remove(current)?;
        if recorded.exists() {
            // These files take the room of those that just went.
            copy_tree_with(recorded, current, None, &|_, _| Ok(()))?;
        }
        return sync_directory(current.parent().unwrap());
    }
    let mut names = BTreeSet::new();
    for directory in [current, recorded] {
        for child in fs::read_dir(directory)? {
            names.insert(child?.file_name());
        }
    }
    for name in names {
        repair_cache_tree(&current.join(&name), &recorded.join(&name))?;
    }
    Ok(())
}

/// The restart owner has proved its Home process gone. Repair only cache drift
/// against the requested, exact journal identity before accepting readiness.
pub(super) fn repair_installed(
    tx: &InstallTransaction,
    entries: &[Entry],
    previous: bool,
) -> anyhow::Result<()> {
    let mut repairs = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let expected = if previous {
            &entry.original
        } else {
            &entry.candidate
        };
        let destination = tx.data_dir.join(&entry.path);
        if state(&destination)? == *expected {
            continue;
        }
        let source = scratch(tx, index, !previous);
        anyhow::ensure!(
            expected.is_some()
                && state(&source)? == *expected
                && cache_drift_only(&destination, &source)?,
            say!("cli.release_support_at_destination_needs_repair"),
            destination = destination.display()
        );
        repairs.push((source, destination));
    }
    // Refused above, nothing has changed.
    tx.release_spare();
    for (source, destination) in repairs {
        repair_cache_tree(&destination, &source)?;
    }
    require_installed(tx, entries, previous)
}

/// A folder in the place where the last clean-up puts the support copies.
pub(super) fn cleanup_obstacle(data_dir: &Path, journal: &Journal) -> Option<PathBuf> {
    let scratch = data_dir.join(SCRATCH);
    let retired = scratch.with_added_extension(&journal.transaction_id);
    (!journal.support.is_empty() && scratch.exists() && retired.symlink_metadata().is_ok())
        .then_some(retired)
}

pub(super) fn cleanup(tx: &InstallTransaction, journal: &Journal) -> anyhow::Result<()> {
    validate_scratch(tx, journal)?;
    let scratch = tx.data_dir.join(SCRATCH);
    if journal.phase == Phase::Committed || journal.restart.is_some() {
        record_capsule_folders(tx, &journal.support)?;
    }
    // A stop at any of these steps leaves the journal, and the next start does
    // the whole clean-up again.
    step()?;
    if journal.support.is_empty() {
        remove(&scratch)?;
        return sync_directory(&tx.data_dir);
    }
    let retired = scratch.with_added_extension(&journal.transaction_id);
    if scratch.exists() {
        anyhow::ensure!(
            !retired.try_exists()?,
            "cleanup path occupied: {}",
            retired.display()
        );
        fs::rename(scratch, &retired)?;
        step()?;
        sync_directory(&tx.data_dir)?;
    }
    step()?;
    remove(&retired)?;
    step()?;
    sync_directory(&tx.data_dir)
}

#[cfg(all(test, unix))]
mod sealed_copy_tests {
    use super::*;

    #[test]
    fn copy_tree_and_remove_handle_sealed_0500_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("sealed");
        let nested = src.join("sub");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("weights.bin"), b"payload").unwrap();
        fs::set_permissions(
            nested.join("weights.bin"),
            fs::Permissions::from_mode(0o400),
        )
        .unwrap();
        fs::set_permissions(&nested, fs::Permissions::from_mode(0o500)).unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o500)).unwrap();

        let dest = tmp.path().join("copied");
        copy_tree(&src, &dest).expect("copy_tree must copy 0o500 dir trees");
        assert_eq!(fs::read(dest.join("sub/weights.bin")).unwrap(), b"payload");
        assert_eq!(
            fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
            0o500
        );
        assert_eq!(
            fs::metadata(dest.join("sub")).unwrap().permissions().mode() & 0o777,
            0o500
        );

        remove(&src).expect("remove must clean sealed source");
        remove(&dest).expect("remove must clean sealed copy");
        assert!(!src.exists());
        assert!(!dest.exists());
    }
}
