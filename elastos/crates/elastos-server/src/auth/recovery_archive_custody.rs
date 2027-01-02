//! Runtime opens the archive key from the unlocked Home vault.
//! Only wrap-keys can migrate a legacy key or create a new wrapped key.

use super::*;
use crate::auth_state_files::*;
use crate::home_key_custody::{
    CustodyError, EnvelopeSummary, HomeKekBackend, HomeKeyState, HomeKeyVault, HomeLockedError,
    WrappedHomeKeyEnvelopeV1 as Envelope, *,
};
use crate::key_keeper::KeyFiles;
use anyhow::{ensure, Result};
use elastos_identity::object_helper_process;
use std::fs::File;
use std::path::{Path, PathBuf};

const PURPOSE: &str = "recovery-archive";

#[cfg(test)]
mod tests;

fn custody(message: impl Into<String>) -> anyhow::Error {
    CustodyError(message.into()).into()
}

/// A Home that had a passphrase never goes on as if nothing had been locked.
pub(crate) const KEY_LOST: &str = say!("server.this_home_has_a_passphrase_but_its_key_file");

/// Written with the first audit row about the passphrase. The audit record
/// keeps its last 512 rows only, so it forgets.
const PASSPHRASE_MARK: &str = "home-passphrase-set";

fn has_passphrase_mark(dir: &Path) -> Result<bool> {
    let mark = recovery_archive_key_path(dir)?.with_file_name(PASSPHRASE_MARK);
    match std::fs::symlink_metadata(mark) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(custody(error.to_string())),
    }
}

/// A mark that cannot be written stops nothing. The next unlock tries again.
pub(crate) fn mark_passphrase(dir: &Path) {
    let marked = has_passphrase_mark(dir).and_then(|there| {
        if !there {
            let mark = recovery_archive_key_path(dir)?.with_file_name(PASSPHRASE_MARK);
            write_secret_bytes_atomic(&mark, b"1\n")?;
        }
        Ok(())
    });
    if let Err(error) = marked {
        tracing::warn!(%error, "Home could not note that it has a passphrase");
    }
}

/// Whether private files exist, and whether this Home was ever opened with a
/// passphrase. A mark says so. Before the first unlock with this version the
/// audit record can say it, and the first unlock leaves the wallet key in its
/// wrapped file only.
fn history(dir: &Path) -> Result<(bool, bool)> {
    let verified = crate::auth::reads::verify_ready(dir).map_err(|e| custody(e.to_string()))?;
    let recorded = verified.state().audit.iter().any(|row| {
        matches!(
            row.event_type.as_str(),
            "auth.home.keys_wrapped" | "auth.home.unlocked"
        )
    });
    let passphrase =
        recorded || has_passphrase_mark(dir)? || crate::wallet_key_custody::only_wrapped(dir);
    Ok((!verified.protections().is_empty(), passphrase))
}

/// The wrapped key is gone from a Home that had a passphrase.
pub(crate) fn key_lost(dir: &Path) -> Result<bool> {
    let enc = recovery_archive_key_path(dir)?.with_extension("key.enc");
    Ok(!observe_key_file(&enc, "wrapped recovery key")? && history(dir)?.1)
}

fn key_for_first_unlock(path: &Path, legacy: bool) -> Result<Key> {
    let mut key = Key::default();
    if legacy {
        let mut file = open_secret_key(path)?;
        ensure!(file.metadata()?.len() == 32, "invalid recovery archive key");
        file.read_exact(&mut *key)?;
    } else {
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut *key);
    }
    Ok(key)
}

/// Reading changes nothing, so an older version can still use the same file.
fn read_existing_key(path: &Path) -> Result<Key> {
    let mut key = Key::default();
    let mut file = crate::auth_state_files::open_verified_private_file(path)?;
    ensure!(file.metadata()?.len() == 32, "invalid recovery archive key");
    file.read_exact(&mut *key)?;
    Ok(key)
}

fn lock_directory(dir: &Path, path: &Path) -> Result<File> {
    let parent = path.parent().context("missing archive directory")?;
    ensure_regular_auth_parent(dir, parent)?;
    let file = open_auth_directory(parent)?;
    file.lock()?;
    Ok(file)
}

/// Runtime holds the archive key. The helper never reads Auth.
pub(crate) fn prepare_object_helper_key(_dir: &Path) -> Result<()> {
    Ok(())
}

fn observe_key_file(path: &Path, purpose: &str) -> Result<bool> {
    let Some(_) = observe_optional_regular_file_identity(path, purpose)
        .map_err(|error| custody(error.to_string()))?
    else {
        return Ok(false);
    };
    if purpose == PURPOSE {
        inspect_legacy_key(path)?;
    }
    Ok(true)
}

/// The key files of a Home, and the key when it can be used now. The Auth directory
/// flock serializes the file snapshot with migration. Callers can already hold an
/// Auth or principal-root mutation lock.
pub(crate) fn key_files(dir: &Path) -> Result<(KeyFiles, Option<Key>)> {
    let path = recovery_archive_key_path(dir)?;
    let enc = path.with_extension("key.enc");
    let parent = path.parent().context("missing archive directory")?;
    let _guard = parent
        .try_exists()?
        .then(|| lock_directory(dir, &path))
        .transpose()?;
    let plain = observe_key_file(&path, PURPOSE)?;
    if !observe_key_file(&enc, "wrapped recovery key")? {
        return Ok(match plain {
            // A key beside an open vault is refused by the caller, unread.
            true if HomeKeyVault::is_unlocked(dir) => (KeyFiles::Plain, None),
            true => (KeyFiles::Plain, Some(read_existing_key(&path)?)),
            false => (KeyFiles::None, None),
        });
    }
    let envelope = Envelope::read(&enc, PURPOSE).map_err(|error| custody(error.to_string()))?;
    envelope
        .validate_structure()
        .map_err(|error| custody(error.to_string()))?;
    if plain {
        if HomeKeyVault::is_unlocked(dir) {
            return Err(custody(
                crate::auth_state_files::RECOVERY_ARCHIVE_KEY_PLAINTEXT_BESIDE_ENVELOPE,
            ));
        }
    } else if let Some(key) = HomeKeyVault::wrapped_archive_key(dir, &envelope)? {
        return Ok((KeyFiles::Open, Some(key)));
    }
    // Locked Home with both files is interrupted migration. Startup stays
    // locked; unlock opens the envelope and finishes the unlink.
    Ok((KeyFiles::Locked, None))
}

/// The Home works with the key as an older version wrote it. This looks at the names
/// of the files and waits for no lock.
pub(crate) fn has_no_passphrase(dir: &Path) -> bool {
    recovery_archive_key_path(dir)
        .is_ok_and(|path| path.is_file() && !path.with_extension("key.enc").exists())
}

pub(crate) fn inspect_locked(dir: &Path) -> Result<HomeKeyState> {
    ensure!(!object_helper_process(), OBJECT_HELPER_RECOVERY_KEY_REFUSAL);
    let path = recovery_archive_key_path(dir)?;
    ensure_no_symlink_components(dir, &path)?;
    let (protections, passphrase) = history(dir)?;
    let kept = crate::key_keeper::kept(dir);
    let (files, key) = match &kept {
        Some(keeper) => (keeper.key_files()?, None),
        None => key_files(dir)?,
    };
    match files {
        KeyFiles::Open => {
            return Ok(key.map_or(HomeKeyState::Kept { passphrase: true }, |key| {
                HomeKeyState::Unlocked(key)
            }))
        }
        KeyFiles::Locked => {
            return Ok(HomeKeyState::LockedWrapped(EnvelopeSummary {
                path: path.with_extension("key.enc"),
            }))
        }
        KeyFiles::Plain | KeyFiles::None => {}
    }
    if passphrase {
        return Err(custody(KEY_LOST));
    }
    if files == KeyFiles::Plain {
        if HomeKeyVault::is_unlocked(dir) {
            return Err(custody(RECOVERY_ARCHIVE_KEY_MISSING));
        }
        return match key {
            Some(key) => Ok(HomeKeyState::NoPassphrase(key)),
            None if kept.is_some() => Ok(HomeKeyState::Kept { passphrase: false }),
            None => Err(custody(RECOVERY_ARCHIVE_KEY_MISSING)),
        };
    }
    if protections || HomeKeyVault::is_unlocked(dir) {
        return Err(custody(RECOVERY_ARCHIVE_KEY_MISSING));
    }
    Ok(HomeKeyState::FreshUninitialized)
}

/// Protected files can be opened and written now, by whoever has the key.
pub(crate) fn ensure_open(dir: &Path) -> Result<()> {
    ensure!(!object_helper_process(), OBJECT_HELPER_RECOVERY_KEY_REFUSAL);
    match HomeKeyVault::inspect(dir)? {
        HomeKeyState::Unlocked(_) | HomeKeyState::NoPassphrase(_) | HomeKeyState::Kept { .. } => {
            Ok(())
        }
        HomeKeyState::FreshUninitialized | HomeKeyState::LockedWrapped(_) => {
            Err(HomeLockedError.into())
        }
    }
}

fn open_unlocked_archive_key(dir: &Path) -> Result<Key> {
    ensure!(!object_helper_process(), OBJECT_HELPER_RECOVERY_KEY_REFUSAL);
    if crate::key_keeper::keeping() {
        return key_files(dir)?.1.ok_or_else(|| HomeLockedError.into());
    }
    match HomeKeyVault::inspect(dir)? {
        HomeKeyState::Unlocked(key) | HomeKeyState::NoPassphrase(key) => Ok(key),
        HomeKeyState::FreshUninitialized | HomeKeyState::LockedWrapped(_) => {
            Err(HomeLockedError.into())
        }
        HomeKeyState::Kept { .. } => {
            anyhow::bail!("this process does not have the keys of this Home")
        }
    }
}

pub(crate) fn load_or_create_recovery_archive_key(dir: &Path) -> Result<Key> {
    open_unlocked_archive_key(dir)
}

/// Open the archive key that already seals a recovery kit. Never creates one.
pub(crate) fn load_existing_recovery_archive_key(dir: &Path) -> Result<Key> {
    open_unlocked_archive_key(dir)
}

pub(crate) fn lock_archive_directory(dir: &Path) -> Option<File> {
    let path = recovery_archive_key_path(dir).ok()?;
    if path.parent().is_some_and(Path::exists) {
        lock_directory(dir, &path).ok()
    } else {
        None
    }
}

pub(crate) fn unlock(
    dir: &Path,
    backend: impl HomeKekBackend,
    wrap: bool,
    cancel: Option<&CancellationFlag>,
) -> Result<(HomeKeyVault, File)> {
    unlock_checked(dir, backend, wrap, None, cancel)
}

pub(crate) fn unlock_checked<B: HomeKekBackend>(
    dir: &Path,
    backend: B,
    wrap: bool,
    authorize: Option<&dyn Fn() -> Result<()>>,
    cancel: Option<&CancellationFlag>,
) -> Result<(HomeKeyVault, File)> {
    ensure!(!object_helper_process(), "only Runtime can unlock Home");
    ensure!(
        passphrase_unlock_compiled() || fixture_unlock_allowed(),
        PASSPHRASE_UNLOCK_DISABLED
    );
    let check_active = || -> Result<()> {
        ensure!(
            !cancel.is_some_and(CancellationFlag::is_cancelled),
            "Home unlock was cancelled"
        );
        Ok(())
    };
    check_active()?;
    let path = recovery_archive_key_path(dir)?;
    ensure_no_symlink_components(dir, &path)?;
    // Check Auth before creating directories. With the Home mutex held,
    // take the directory lock only for the snapshot and final write.
    let history = history(dir)?;
    if let Some(keeper) = crate::key_keeper::kept(dir) {
        let vault = if let Some(way) = B::KEEPER_HAS {
            keeper.unlock_by(way, history, authorize, &check_active)?
        } else {
            let phrase = backend
                .passphrase()
                .context("only a passphrase opens this Home")?;
            keeper.unlock(phrase, wrap, history, authorize, &check_active)?
        };
        let guard = lock_directory(dir, &path)?;
        return Ok((
            HomeKeyVault {
                keys: VaultKeys::Kept(vault),
                did: elastos_identity::existing_runtime_did(dir)?,
                unlocked_by: None,
            },
            guard,
        ));
    }
    unlock_here(dir, backend, wrap, history, authorize, &check_active)
}

/// Opens or sets the passphrase in the process that may have the keys. `history`
/// is what [`history`] says about this Home.
pub(crate) fn unlock_here(
    dir: &Path,
    backend: impl HomeKekBackend,
    wrap: bool,
    (protections, passphrase): (bool, bool),
    authorize: Option<&dyn Fn() -> Result<()>>,
    check_active: &dyn Fn() -> Result<()>,
) -> Result<(HomeKeyVault, File)> {
    let did = elastos_identity::existing_runtime_did(dir)?;
    let path = recovery_archive_key_path(dir)?;
    let enc = path.with_extension("key.enc");
    let mut guard = lock_directory(dir, &path)?;
    let read_envelope = || -> Result<Option<Envelope>> {
        observe_optional_regular_file_identity(&enc, PURPOSE)?
            .map(|_| Envelope::read(&enc, PURPOSE))
            .transpose()
    };
    let mut envelope = read_envelope()?;
    let legacy = observe_key_file(&path, PURPOSE)?;
    if envelope.is_none() {
        ensure!(!passphrase, KEY_LOST);
        ensure!(
            wrap,
            if legacy {
                PLAINTEXT_PRESENT
            } else {
                NO_WRAPPED_KEY
            }
        );
        ensure!(
            !HomeKeyVault::is_unlocked(dir) && (legacy || !protections),
            "the wrapped recovery archive key is missing"
        );
    }
    let salt = envelope.as_ref().map_or_else(rand::random, |e| e.salt);
    let keks = backend.passphrase_keks(&salt, envelope.is_none())?;
    if let Some(check) = authorize {
        drop(guard);
        check()?;
        guard = lock_directory(dir, &path)?;
        let current = read_envelope()?;
        ensure!(
            current.as_ref().map(|e| e.salt) == envelope.as_ref().map(|e| e.salt)
                && legacy == observe_key_file(&path, PURPOSE)?,
            "the wrapped recovery key changed"
        );
        envelope = current;
    }
    let mut created = false;
    let (kek, archive) = if let Some(envelope) = envelope {
        let (kek, key) = open_with_any(&envelope, &did, keks)?;
        if HomeKeyVault::is_unlocked(dir) {
            HomeKeyVault::cached_archive_matches(dir, &key)?;
        }
        (kek, key)
    } else {
        let kek = keks.into_iter().next().ok_or(HomePassphraseMismatch)?;
        let key = key_for_first_unlock(&path, legacy)?;
        let wrapped = Envelope::wrap((PURPOSE, &did), salt, &kek, &key)?;
        // The Auth directory flock still covers both migration steps.
        check_active()?;
        // The wallet key is wrapped and read back first. This Home has a
        // passphrase only from the moment its own envelope exists, and both
        // old files stay until that one is read back too.
        let saved = crate::wallet_key_custody::wrap_existing(dir, salt, &did, &kek)
            .and_then(|()| write_secret_json_atomic(&enc, &wrapped))
            .and_then(|()| {
                #[cfg(test)]
                stop::here("archive wrapped");
                let verified = Envelope::read(&enc, PURPOSE)?.open(&did, &kek)?;
                ensure!(
                    key.ct_eq(&verified),
                    "the saved key differs from the recovery archive key"
                );
                Ok(())
            });
        if let Err(error) = saved {
            withdraw(&enc);
            return Err(error);
        }
        created = true;
        (kek, key)
    };
    if legacy {
        // A resumed migration can reach the unlink without writing an envelope.
        // The caller that sets a passphrase holds the installation already.
        let _accepted = (!wrap)
            .then(|| crate::update_controller::accepted_installation(dir))
            .transpose()?;
        let removed = check_active().and_then(|()| remove_verified_archive_key(&path, &archive));
        if let Err(error) = removed {
            if created && path.exists() {
                withdraw(&enc);
            }
            return Err(error);
        }
        #[cfg(test)]
        stop::here("archive removed");
    }
    if let Err(error) = remove_files(&enc, unfinished) {
        tracing::warn!(%error, "an unfinished copy of the wrapped key stays on disk");
    }
    Ok((
        HomeKeyVault {
            keys: VaultKeys::Here { kek, archive },
            did,
            unlocked_by: None,
        },
        guard,
    ))
}

/// The change may or may not be on the disk, and Home can no longer say which.
pub(crate) const CHANGE_UNSURE: &str = say!("server.home_could_not_finish_changing_the_passphrase");

/// Both wrapped files as the next passphrase opens them. It is on the disk only
/// while Home changes its passphrase, and opens nothing that they do not.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ChangeRecord {
    schema: String,
    pub(crate) archive: Envelope,
    pub(crate) wallet: Option<Envelope>,
}

const CHANGE_SCHEMA: &str = "elastos.home.passphrase-change/v1";
const CHANGE_FILE: &str = "home-passphrase-change.enc";

pub(crate) fn change_record(dir: &Path) -> Result<Option<ChangeRecord>> {
    const LONGEST: u64 = 16 * 1024;
    let path = recovery_archive_key_path(dir)?.with_file_name(CHANGE_FILE);
    if observe_optional_regular_file_identity(&path, "passphrase change record")?.is_none() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    open_verified_private_file(&path)?
        .take(LONGEST + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LONGEST, "the record is too large");
    let record: ChangeRecord = serde_json::from_slice(&bytes)?;
    ensure!(record.schema == CHANGE_SCHEMA, "unknown record");
    Ok(Some(record))
}

pub(crate) fn forget_change(dir: &Path) -> Result<()> {
    let path = recovery_archive_key_path(dir)?.with_file_name(CHANGE_FILE);
    match std::fs::remove_file(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        removed => {
            removed?;
            sync_parent_directory(&path)
        }
    }
}

fn refuse_readable_key(dir: &Path) -> Result<PathBuf> {
    let path = recovery_archive_key_path(dir)?;
    ensure!(
        !observe_key_file(&path, PURPOSE)?,
        RECOVERY_ARCHIVE_KEY_PLAINTEXT_BESIDE_ENVELOPE
    );
    Ok(path)
}

/// Home's wrapped file, before its passphrase changes.
pub(crate) fn rewrap_file(dir: &Path) -> Result<Envelope> {
    let path = refuse_readable_key(dir)?;
    let _guard = lock_directory(dir, &path)?;
    Envelope::read(&path.with_extension("key.enc"), PURPOSE)
}

/// Wrap the same key with the key of another passphrase. Nobody reads the file
/// until `publish` has given this process the new key. When a step fails, the
/// file is as it was. `wallet` is the wallet's new file, for the record.
pub(crate) fn rewrap(
    dir: &Path,
    (did, kek, archive): (&str, &Key, &Key),
    (salt, next): ([u8; 16], &Key),
    wallet: Option<Envelope>,
    publish: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let path = refuse_readable_key(dir)?;
    let _guard = lock_directory(dir, &path)?;
    let enc = path.with_extension("key.enc");
    // A copy that the old passphrase opens would outlive the change.
    remove_files(&enc, unfinished)?;
    let opens = |with: &Key| {
        Envelope::read(&enc, PURPOSE)
            .and_then(|file| file.open(did, with))
            .is_ok_and(|key| key.ct_eq(archive))
    };
    let before = Envelope::read(&enc, PURPOSE)?;
    ensure!(
        archive.ct_eq(&before.open(did, kek)?),
        "the wrapped recovery archive key does not match the open Home key"
    );
    let record = ChangeRecord {
        schema: CHANGE_SCHEMA.into(),
        archive: Envelope::wrap((PURPOSE, did), salt, next, archive)?,
        wallet,
    };
    let changed = write_secret_json_atomic(&path.with_file_name(CHANGE_FILE), &record)
        .and_then(|()| {
            #[cfg(test)]
            stop::here("change recorded");
            write_secret_json_atomic(&enc, &record.archive)
        })
        .and_then(|()| {
            #[cfg(test)]
            stop::here("archive rewrapped");
            ensure!(
                opens(next),
                "the saved key differs from the recovery archive key"
            );
            Ok(())
        })
        .and_then(|()| publish());
    let Err(error) = changed else {
        return Ok(());
    };
    if !opens(kek) {
        let back = write_secret_json_atomic(&enc, &before);
        ensure!(back.is_ok() && opens(kek), CHANGE_UNSURE);
    }
    if let Err(error) = forget_change(dir) {
        tracing::warn!(%error, "the record of an unfinished change stays until the next unlock");
    }
    Err(error)
}

pub(crate) fn open_with_any(envelope: &Envelope, did: &str, keks: Vec<Key>) -> Result<(Key, Key)> {
    let mut refused = HomePassphraseMismatch.into();
    for kek in keks {
        match envelope.open(did, &kek) {
            Ok(key) => return Ok((kek, key)),
            Err(error) => refused = error,
        }
    }
    Err(refused)
}

/// A copy of the wrapped key that a stopped write left.
fn unfinished(name: &str) -> bool {
    name.starts_with(".recovery-archive.key.enc.") && name.ends_with(".tmp")
}

/// The salt of Home's own file, which its passphrase needs.
pub(crate) fn wrapped_salt(dir: &Path) -> Result<[u8; 16]> {
    let path = recovery_archive_key_path(dir)?;
    let _guard = lock_directory(dir, &path)?;
    Ok(Envelope::read(&path.with_extension("key.enc"), PURPOSE)?.salt)
}

/// The keys of a Home for a command in a terminal, which opens nothing for others.
pub(crate) fn open_wrapped(dir: &Path, did: &str, keks: Vec<Key>) -> Result<(Key, Key)> {
    let path = recovery_archive_key_path(dir)?;
    let _guard = lock_directory(dir, &path)?;
    open_with_any(
        &Envelope::read(&path.with_extension("key.enc"), PURPOSE)?,
        did,
        keks,
    )
}

/// Setting the passphrase failed, so the Home goes on with the keys it has.
fn withdraw(enc: &Path) {
    match std::fs::remove_file(enc) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        removed => {
            let settled = removed
                .map_err(Into::into)
                .and_then(|()| crate::auth_state_files::sync_parent_directory(enc));
            if let Err(error) = settled {
                tracing::warn!(%error, "an unfinished wrapped key can stay on disk");
            }
        }
    }
}

/// Ends a test run at one write, as a power cut would.
#[cfg(test)]
pub(crate) mod stop {
    thread_local! {
        static AT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
    }
    #[cfg(feature = "passphrase-unlock")]
    pub(crate) fn at(step: &'static str) {
        AT.set(step);
    }
    type Meeting = (&'static str, std::sync::Arc<std::sync::Barrier>);
    thread_local! {
        static MEETS: std::cell::RefCell<Option<Meeting>> = const { std::cell::RefCell::new(None) };
    }
    /// This thread meets another one at the step, and goes on at their second meeting.
    #[cfg(feature = "passphrase-unlock")]
    pub(crate) fn wait_at(step: &'static str, other: std::sync::Arc<std::sync::Barrier>) {
        MEETS.set(Some((step, other)));
    }
    pub(crate) fn here(step: &'static str) {
        assert!(AT.get() != step, "stopped: {step}");
        let meets = MEETS.with_borrow_mut(|meeting| meeting.take_if(|(at, _)| *at == step));
        if let Some((_, other)) = meets {
            other.wait();
            other.wait();
        }
    }
}

#[cfg(test)]
fn plant_legacy_key(dir: &Path) -> Result<Key> {
    let path = recovery_archive_key_path(dir)?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    let key = Key::new([7; 32]);
    open_new_secret_file(&path)?.write_all(key.as_ref())?;
    Ok(key)
}

#[cfg(all(test, unix, not(feature = "passphrase-unlock")))]
thread_local! {
    static FIXTURE_UNLOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn fixture_unlock_allowed() -> bool {
    #[cfg(all(test, unix, not(feature = "passphrase-unlock")))]
    {
        FIXTURE_UNLOCK.with(std::cell::Cell::get)
    }
    #[cfg(not(all(test, unix, not(feature = "passphrase-unlock"))))]
    {
        false
    }
}

#[cfg(all(test, unix, not(feature = "passphrase-unlock")))]
struct FixtureKek;

#[cfg(all(test, unix, not(feature = "passphrase-unlock")))]
impl HomeKekBackend for FixtureKek {
    fn derive_passphrase_kek(self, _: &[u8; 16]) -> Result<Key> {
        Ok(Key::new([9; 32]))
    }
}

#[cfg(all(test, unix))]
pub(crate) fn unlock_fixture(dir: &Path) {
    if !HomeKeyVault::is_unlocked(dir) {
        elastos_identity::load_or_create_did(dir).unwrap();
        #[cfg(feature = "passphrase-unlock")]
        HomeKeyVault::unlock_for_test(dir).unwrap();
        #[cfg(not(feature = "passphrase-unlock"))]
        {
            FIXTURE_UNLOCK.with(|flag| flag.set(true));
            let result = HomeKeyVault::unlock_with_kek(dir, FixtureKek);
            FIXTURE_UNLOCK.with(|flag| flag.set(false));
            result.unwrap();
        }
    }
}

#[cfg(test)]
#[test]
fn fresh_locked_home_refuses_archive_attach_without_plaintext() -> Result<()> {
    check_locked_attach(false)
}

#[cfg(test)]
#[test]
fn locked_archive_refuses_attach_without_creating_plaintext() -> anyhow::Result<()> {
    check_locked_attach(true)
}

#[cfg(test)]
pub(crate) fn assert_no_archive_key_files(dir: &Path) -> Result<()> {
    let plain = recovery_archive_key_path(dir)?;
    assert!(!plain.try_exists()?);
    assert!(!plain.with_extension("key.enc").try_exists()?);
    Ok(())
}

#[cfg(all(test, feature = "passphrase-unlock"))]
fn assert_archive_loaders_refuse(dir: &Path) -> Result<()> {
    assert!(load_or_create_recovery_archive_key(dir).is_err());
    assert!(load_existing_recovery_archive_key(dir).is_err());
    match HomeKeyVault::inspect(dir) {
        Ok(
            HomeKeyState::Unlocked(_) | HomeKeyState::NoPassphrase(_) | HomeKeyState::Kept { .. },
        ) => {
            panic!("inspect reported an open Home while loaders refused")
        }
        Ok(HomeKeyState::FreshUninitialized | HomeKeyState::LockedWrapped(_)) | Err(_) => {}
    }
    Ok(())
}

#[cfg(test)]
fn check_locked_attach(wrapped: bool) -> Result<()> {
    let source = tempfile::tempdir()?;
    let mut protection = store_test_principal_root_protection(source.path(), "person:local:owner");
    let archive = protection.protectors[0].archive.take().unwrap();
    let kit = recovery_kit_from_archive(source.path(), &archive)?;
    let home = tempfile::tempdir()?;
    let plain = recovery_archive_key_path(home.path())?;
    if wrapped {
        std::fs::create_dir_all(plain.parent().unwrap())?;
        write_secret_bytes_atomic(&plain.with_extension("key.enc"), b"{}")?;
    }
    let result = attach_recovery_archive(home.path(), &mut protection, &kit);
    if wrapped {
        assert!(!plain.try_exists()?);
    } else {
        assert!(
            !plain.try_exists()?,
            "locked attach created a plaintext key"
        );
        assert_no_archive_key_files(home.path())?;
    }
    assert!(write_secret_bytes_atomic(&plain, &[7; 32]).is_err());
    let error = result.unwrap_err();
    if wrapped {
        assert!(
            !error.is::<HomeLockedError>(),
            "an invalid envelope is a custody error, got {error}"
        );
    } else {
        assert!(error.is::<HomeLockedError>(), "{error}");
    }
    assert!(protection.protectors[0].archive.is_none());
    Ok(())
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn archive_migration_and_crash_recovery() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let plain = super::recovery_archive_key_path(dir)?;
    let enc = plain.with_extension("key.enc");
    let original = plant_legacy_key(dir)?;
    assert!(load_or_create_recovery_archive_key(dir)? == original);
    assert!(load_existing_recovery_archive_key(dir)? == original);
    let mut held = File::open(&plain)?;
    let unlock = |s: &str| HomeKeyVault::unlock_with_kek(dir, zeroize::Zeroizing::new(s.into()));
    let phrase = "twelve chars";
    assert!(unlock("ééééééééééé").is_err());
    // Before rename only a partial temporary file can survive. After rename
    // the envelope is complete, even if verification and publication never run.
    std::fs::write(
        enc.with_file_name(".recovery-archive.key.enc.1.2.tmp"),
        b"{",
    )?;
    AUTH_STATE_WRITE_HOOKS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(
            plain.canonicalize()?.with_extension("key.enc"),
            Box::new(|_| anyhow::bail!("interrupted after rename")),
        );
    assert_eq!(
        unlock(phrase).unwrap_err().to_string(),
        "interrupted after rename"
    );
    // An error is undone, and the Home goes on with the key it has.
    assert!(!enc.exists() && plain.exists() && !HomeKeyVault::is_unlocked(dir));
    assert!(load_existing_recovery_archive_key(dir)? == original);
    // A power cut leaves the complete envelope beside the old file.
    unlock(phrase)?;
    HomeKeyVault::lock(dir);
    assert!(plant_legacy_key(dir)? == original);
    assert!(enc.exists() && plain.exists() && !HomeKeyVault::is_unlocked(dir));
    crate::gateway_cmd::verify_ready_after_prepare(dir)?;
    assert!(matches!(
        HomeKeyVault::inspect(dir)?,
        crate::home_key_custody::HomeKeyState::LockedWrapped(_)
    ));
    unlock(phrase)?;
    assert!(HomeKeyVault::is_unlocked(&dir.join(".")));
    assert!(!plain.exists() && enc.metadata()?.permissions().mode() & 0o7777 == 0o600);
    let mut retained = Key::default();
    held.read_exact(&mut *retained)?;
    assert!(retained == Key::default());
    open_new_secret_file(&plain)?.write_all(&[1; 32])?;
    let restored = load_or_create_recovery_archive_key(dir).unwrap_err();
    assert!(
        restored
            .to_string()
            .contains(crate::auth_state_files::RECOVERY_ARCHIVE_KEY_PLAINTEXT_BESIDE_ENVELOPE),
        "{restored}"
    );
    assert!(load_existing_recovery_archive_key(dir)
        .unwrap_err()
        .to_string()
        .contains(crate::auth_state_files::RECOVERY_ARCHIVE_KEY_PLAINTEXT_BESIDE_ENVELOPE));
    HomeKeyVault::lock(dir);
    let error = load_or_create_recovery_archive_key(dir).err().unwrap();
    assert!(error.is::<HomeLockedError>());
    assert!(unlock(phrase).is_err() && plain.exists() && enc.exists());
    std::fs::write(&plain, &original[..])?;
    assert!(unlock("wrong phrase").is_err() && !HomeKeyVault::is_unlocked(dir));
    unlock(phrase)?;
    assert!(!plain.exists() && original == load_or_create_recovery_archive_key(dir)?);
    HomeKeyVault::lock(dir);
    std::fs::set_permissions(&enc, std::fs::Permissions::from_mode(0o644))?;
    assert!(unlock(phrase).is_err());
    let mut padded = std::fs::read(&enc)?;
    padded.resize(8193, b' ');
    write_secret_bytes_atomic(&enc, &padded)?;
    assert!(unlock(phrase).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn a_home_without_a_passphrase_works_with_its_existing_key() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let original = plant_legacy_key(dir)?;
    let plain = recovery_archive_key_path(dir)?;
    let before = std::fs::read(&plain)?;
    assert!(load_or_create_recovery_archive_key(dir)? == original);
    assert!(load_existing_recovery_archive_key(dir)? == original);
    assert!(!HomeKeyVault::is_unlocked(dir));
    assert!(!crate::home_key_custody::locked(dir) && !crate::home_key_custody::apps_locked(dir));
    // Reading leaves the file as the older version wrote it.
    assert!(std::fs::read(&plain)? == before && !plain.with_extension("key.enc").exists());
    Ok(())
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn restored_plaintext_beside_wrapped_key_keeps_home_locked() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    unlock_fixture(dir);
    let original = load_or_create_recovery_archive_key(dir)?;
    let plain = recovery_archive_key_path(dir)?;
    open_new_secret_file(&plain)?.write_all(&[9; 32])?;
    let error = load_or_create_recovery_archive_key(dir).err().unwrap();
    assert!(
        error
            .to_string()
            .contains(crate::auth_state_files::RECOVERY_ARCHIVE_KEY_PLAINTEXT_BESIDE_ENVELOPE),
        "{error}"
    );
    assert!(load_existing_recovery_archive_key(dir)
        .unwrap_err()
        .to_string()
        .contains(crate::auth_state_files::RECOVERY_ARCHIVE_KEY_PLAINTEXT_BESIDE_ENVELOPE));
    assert!(HomeKeyVault::inspect(dir).is_err());
    assert_archive_loaders_refuse(dir)?;
    assert_ne!(&original[..], &[9; 32]);
    Ok(())
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn wrong_passphrase_keeps_the_unlocked_vault() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let unlock = |s: &str| HomeKeyVault::unlock_with_kek(dir, zeroize::Zeroizing::new(s.into()));
    unlock("twelve chars")?;
    let original = load_or_create_recovery_archive_key(dir)?;
    assert!(unlock("wrong phrase").is_err());
    assert!(HomeKeyVault::is_unlocked(dir));
    assert!(load_or_create_recovery_archive_key(dir)? == original);
    HomeKeyVault::lock(dir);
    Ok(())
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn pending_vault_keeps_directory_locked_until_publication() -> Result<()> {
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    let pending = unlock(
        dir,
        zeroize::Zeroizing::new(String::from("twelve chars")),
        true,
        None,
    )?;
    let reader = File::open(recovery_archive_key_path(dir)?.parent().unwrap())?;
    assert!(matches!(
        reader.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    drop(pending);
    // The directory stays locked until this pending vault is dropped. A sibling
    // test can fork in that window and inherit the flock until exec, so the
    // release is polled for at most 5s.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match reader.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) => {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                ensure!(
                    !left.is_zero(),
                    "directory lock stayed held for 5s after the pending vault was dropped"
                );
                std::thread::sleep(std::cmp::min(std::time::Duration::from_millis(20), left));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
#[cfg(feature = "passphrase-unlock")]
#[test]
fn object_helper_refuses_legacy_archive_key() -> Result<()> {
    use elastos_common::test_process::TestCommand as _;
    use std::os::unix::process::CommandExt;
    const FIXTURE: &str = "TEST_ARCHIVE_HELPER_HOME";
    if let Some(path) = std::env::var_os(FIXTURE) {
        assert!(object_helper_process());
        let dir = Path::new(&path);
        assert!(load_or_create_recovery_archive_key(dir).is_err());
        assert!(open_secret_key(&recovery_archive_key_path(dir)?).is_err());
        return Ok(());
    }
    let home = tempfile::tempdir()?;
    let dir = home.path();
    elastos_identity::load_or_create_did(dir)?;
    plant_legacy_key(dir)?;
    let status = std::process::Command::new(std::env::current_exe()?)
        .arg0("object-provider")
        .env("ELASTOS_OBJECT_HELPER", "1")
        .env(FIXTURE, dir)
        .arg("object_helper_refuses_legacy_archive_key")
        .test_status()?;
    HomeKeyVault::lock(dir);
    assert!(status.success());
    Ok(())
}
