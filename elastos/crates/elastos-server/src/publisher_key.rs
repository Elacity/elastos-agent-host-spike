//! The person's publisher key, and the signature it makes over a bundle's name.
//!
//! `elastos keys publisher` opens `<data dir>/publisher/signing.key`. That
//! file is the Ed25519 secret the person signs bundles with. It stays in
//! their ElastOS data folder: the folder is mode 0700, the file is mode
//! 0600, and the command prints the path, the DID, and a fingerprint. It
//! does not print the secret and it does not take a path of its own.
//!
//! `elastos capsule sign` and `elastos sign-bundle` sign the bundle's CID text
//! with that key and write the four-field signature file the existing check
//! already accepts. A component bundle first gets `record.json`, an
//! `elastos.module.v1` record of its entrypoint signed by the same key, so the
//! CID covers that record. A component that carries a signed record inside gets
//! no second one. They also save the public half as `signing.pub`, which is all
//! that `elastos capsule dev` reads.

#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use ed25519_dalek::SigningKey;
use elastos_bundle_identity::CheckedBundle;
use sha2::{Digest, Sha256};
#[cfg(unix)]
use zeroize::Zeroizing;

use crate::bundle_admission::{BundleRefusal, BUNDLE_SIGNATURE_DOMAIN, BUNDLE_SIGNATURE_SCHEMA};
use crate::crypto::domain_separated_sign;
#[cfg(unix)]
use crate::crypto::encode_signing_key_did;
use crate::stage_cmd::{bundle_cid, staged_bundle};

#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

/// Bytes of `signing.key` read before the file is refused as too large.
#[cfg(unix)]
const PUBLISHER_KEY_READ_LIMIT: u64 = 128;
/// The same secret, sealed twice.
#[cfg(unix)]
const SEALED_KEY_READ_LIMIT: u64 = 4096;
#[cfg(unix)]
const KEY_FILE: &str = "signing.key";

#[cfg(all(test, unix))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PublisherKeyFault {
    BeforeKeyRename,
    BeforeSignatureRename,
}

#[cfg(all(test, unix))]
std::thread_local! {
    static PUBLISHER_KEY_FAULT: std::cell::Cell<Option<PublisherKeyFault>> =
        const { std::cell::Cell::new(None) };
    static BEFORE_PUBLISHER_KEY_OPEN: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
    static BEFORE_SIGNATURE_RENAME: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
    static BEFORE_SIGNATURE_PARENT_SWAP: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(all(test, unix))]
fn publisher_key_fault_is(fault: PublisherKeyFault) -> bool {
    PUBLISHER_KEY_FAULT.with(|slot| slot.get() == Some(fault))
}

#[cfg(all(test, unix))]
fn set_publisher_key_fault(fault: Option<PublisherKeyFault>) {
    PUBLISHER_KEY_FAULT.with(|slot| slot.set(fault));
}

#[cfg(all(test, unix))]
fn set_before_publisher_key_open(callback: Option<Box<dyn FnOnce()>>) {
    BEFORE_PUBLISHER_KEY_OPEN.with(|slot| *slot.borrow_mut() = callback);
}

#[cfg(all(test, unix))]
fn set_before_signature_rename(callback: Option<Box<dyn FnOnce()>>) {
    BEFORE_SIGNATURE_RENAME.with(|slot| *slot.borrow_mut() = callback);
}

#[cfg(all(test, unix))]
fn set_before_signature_parent_swap(callback: Option<Box<dyn FnOnce()>>) {
    BEFORE_SIGNATURE_PARENT_SWAP.with(|slot| *slot.borrow_mut() = callback);
}

#[cfg(unix)]
fn run_before_publisher_key_open() {
    #[cfg(test)]
    BEFORE_PUBLISHER_KEY_OPEN.with(|slot| {
        if let Some(callback) = slot.borrow_mut().take() {
            callback();
        }
    });
}

#[cfg(unix)]
fn run_before_signature_rename() {
    #[cfg(test)]
    BEFORE_SIGNATURE_RENAME.with(|slot| {
        if let Some(callback) = slot.borrow_mut().take() {
            callback();
        }
    });
}

/// Runs after the signature directory has been checked and before the write.
/// A test uses this to swap that directory. Production has no callback.
#[cfg(unix)]
fn run_before_signature_parent_swap() {
    #[cfg(test)]
    BEFORE_SIGNATURE_PARENT_SWAP.with(|slot| {
        if let Some(callback) = slot.borrow_mut().take() {
            callback();
        }
    });
}

/// What `elastos keys publisher` tells the person.
pub const PUBLISHER_KEY_LINE: &str = say!("server.your_publisher_key_stays_in_your_elastos");

/// What a publisher has to keep. The folder also holds the state of the app
/// catalog: other Homes refuse one that does not go on from the last they read.
pub fn keep_publisher_folder(key: &Path) -> String {
    #[cfg(unix)]
    let sealed = key
        .ancestors()
        .nth(2)
        .is_some_and(crate::home_key_custody::has_passphrase);
    #[cfg(not(unix))]
    let sealed = false;
    let mut keep = format!(
        say!("server.your_recovery_kit_does_not_contain_your"),
        key = key.parent().unwrap_or(key).display()
    );
    if sealed {
        keep.push('\n');
        keep.push_str(say!("server.on_another_computer_the_copy_opens_with_the"));
    }
    keep
}

/// What `elastos sign-bundle` tells the person.
pub const SIGN_BUNDLE_LINE: &str = say!("server.sign_the_bundles_name_not_its_files");

/// First bytes of the public-key digest that the fingerprint shows.
const FINGERPRINT_BYTES: usize = 8;

/// The publisher key opened from one ElastOS data folder.
pub struct PublisherKey {
    signing_key: SigningKey,
    path: PathBuf,
    did: String,
    fingerprint: String,
}

impl std::fmt::Debug for PublisherKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PublisherKey")
            .field("path", &self.path)
            .field("did", &self.did)
            .field("fingerprint", &self.fingerprint)
            .finish_non_exhaustive()
    }
}

impl PublisherKey {
    /// The secret. Callers that sign with it do not print it.
    pub fn signing_key(&self) -> &SigningKey {
        &self.signing_key
    }

    /// Where the secret is stored.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `did:key` of the public half.
    pub fn did(&self) -> &str {
        &self.did
    }

    /// The fingerprint printed for this key.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }
}

/// `<data_dir>/publisher/signing.key`.
pub fn publisher_key_path(data_dir: &Path) -> PathBuf {
    data_dir.join("publisher").join("signing.key")
}

fn publisher_key_dir_from(data_dir: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    let Some(data_dir) = data_dir else {
        anyhow::bail!("the publisher key stays out of the temporary data folder");
    };
    Ok(data_dir.join("elastos"))
}

/// The ElastOS data folder for the publisher key.
///
/// A computer with no data folder has nowhere private to keep this key.
pub fn publisher_key_data_dir() -> anyhow::Result<PathBuf> {
    publisher_key_dir_from(dirs::data_dir())
}

/// Lower-case hex of the first eight bytes of SHA-256 over the Ed25519
/// public key, in groups of four. The same key always prints the same text.
pub fn fingerprint(verifying_key: &ed25519_dalek::VerifyingKey) -> String {
    let digest = Sha256::digest(verifying_key.as_bytes());
    let hex = hex::encode(&digest[..FINGERPRINT_BYTES]);
    let mut grouped = String::with_capacity(hex.len() + hex.len() / 4);
    for (index, byte) in hex.bytes().enumerate() {
        if index > 0 && index.is_multiple_of(4) {
            grouped.push('-');
        }
        grouped.push(char::from(byte));
    }
    grouped
}

/// Open the publisher key, creating it the first time.
///
/// Creation holds an exclusive lock, writes a temporary file whose mode is
/// `0600` from the moment it exists, fsyncs that file, then renames it onto
/// `signing.key`. A crash or a second run cannot replace an existing key
/// with a partial one. The folder is mode `0700`.
pub fn open_publisher_key(data_dir: &Path) -> anyhow::Result<PublisherKey> {
    #[cfg(not(unix))]
    {
        let _ = data_dir;
        return refuse_publisher_key_custody();
    }
    #[cfg(unix)]
    {
        open_publisher_key_unix(data_dir)
    }
}

/// What signs for the apps that this Home offers. With a key keeper the key itself
/// does not come here.
pub(crate) fn publisher_signer(data_dir: &Path) -> anyhow::Result<elastos_identity::DidSigner> {
    #[cfg(unix)]
    if let Some(keeper) = crate::key_keeper::kept(data_dir) {
        return keeper.publisher_key();
    }
    Ok(open_publisher_key(data_dir)?.signing_key().clone().into())
}

#[cfg(any(test, not(unix)))]
fn refuse_publisher_key_custody() -> anyhow::Result<PublisherKey> {
    anyhow::bail!("publisher key custody is unsupported on this operating system")
}

#[cfg(unix)]
fn open_publisher_key_unix(data_dir: &Path) -> anyhow::Result<PublisherKey> {
    elastos_identity::may_open_keys(data_dir)?;
    let path = publisher_key_path(data_dir);
    let directory = open_publisher_dir(data_dir)?;
    let signing_key = load_or_create_publisher_key(data_dir, &directory, &path)?;
    let did = encode_signing_key_did(&signing_key);
    let fingerprint = fingerprint(&signing_key.verifying_key());
    Ok(PublisherKey {
        signing_key,
        path,
        did,
        fingerprint,
    })
}

/// The public half of this person's publisher key, as hex, or None before the
/// first signature. It reads `signing.pub` only: a process that shows apps
/// checks who signed them without the secret in its memory.
pub fn saved_public_key(data_dir: &Path) -> anyhow::Result<Option<String>> {
    #[cfg(not(unix))]
    {
        let _ = data_dir;
        refuse_publisher_key_custody().map(|_| None)
    }
    #[cfg(unix)]
    {
        read_public_key(data_dir)
    }
}

#[cfg(unix)]
fn read_public_key(data_dir: &Path) -> anyhow::Result<Option<String>> {
    let missing = |error: &std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
    // No step follows a link: each name is opened under the folder before it.
    let opened = open_directory(data_dir)
        .and_then(|data| open_at(&data, c"publisher", libc::O_RDONLY | libc::O_DIRECTORY))
        .and_then(|publisher| {
            let flags = libc::O_RDONLY | libc::O_NONBLOCK;
            open_at(&publisher, c"signing.pub", flags)
        });
    let file = match opened {
        Ok(file) => file,
        Err(error) if missing(&error) => return Ok(None),
        Err(error) => return Err(publisher_key_io(error)),
    };
    anyhow::ensure!(
        file.metadata()?.is_file(),
        "the saved public key is not a regular file"
    );
    let mut text = String::new();
    (&file)
        .take(PUBLISHER_KEY_READ_LIMIT)
        .read_to_string(&mut text)?;
    let mut bytes = [0u8; 32];
    hex::decode_to_slice(&text, &mut bytes)
        .ok()
        .and_then(|()| ed25519_dalek::VerifyingKey::from_bytes(&bytes).ok())
        .ok_or_else(|| {
            anyhow::anyhow!("the saved public key is damaged; sign the app again to replace it")
        })?;
    Ok(Some(text))
}

/// Write `signing.pub` under the same lock as the secret: a new `0600` file,
/// fsynced, then renamed onto the name.
#[cfg(unix)]
fn save_public_key(data_dir: &Path, key: &ed25519_dalek::VerifyingKey) -> anyhow::Result<()> {
    let directory = open_publisher_dir(data_dir)?;
    let _lock = lock_publisher_dir(&directory)?;
    let (temp_name, name) = (c".signing.pub.tmp", c"signing.pub");
    // SAFETY: `directory` is open and the name is a NUL-terminated literal.
    unsafe { libc::unlinkat(directory.as_raw_fd(), temp_name.as_ptr(), 0) };
    let mut temp = open_at(
        &directory,
        temp_name,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
    )?;
    temp.write_all(hex::encode(key.as_bytes()).as_bytes())?;
    temp.sync_all()?;
    let fd = directory.as_raw_fd();
    // SAFETY: both names are NUL-terminated literals inside `directory`.
    if unsafe { libc::renameat(fd, temp_name.as_ptr(), fd, name.as_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    directory.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn open_publisher_dir(data_dir: &Path) -> anyhow::Result<std::fs::File> {
    std::fs::create_dir_all(data_dir)?;
    let parent = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC)
        .open(data_dir)?;
    let publisher = data_dir.join("publisher");
    refuse_link(&publisher)?;
    refuse_link(&publisher.join("signing.key"))?;
    // SAFETY: `parent` is the open data directory. The name is a fixed
    // NUL-terminated literal, and 0700 is the mode of a new directory.
    if unsafe { libc::mkdirat(parent.as_raw_fd(), c"publisher".as_ptr(), 0o700) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(error.into());
        }
    } else {
        parent.sync_all()?;
    }
    let directory = open_at(&parent, c"publisher", libc::O_RDONLY | libc::O_DIRECTORY)
        .map_err(publisher_key_io)?;
    fchmod_fd(&directory, 0o700)?;
    Ok(directory)
}

#[cfg(unix)]
fn load_or_create_publisher_key(
    data_dir: &Path,
    directory: &std::fs::File,
    path: &Path,
) -> anyhow::Result<SigningKey> {
    let lock_guard = lock_publisher_dir(directory)?;
    let signing_key = read_or_create_publisher_key(data_dir, directory, path)?;
    drop(lock_guard);
    Ok(signing_key)
}

/// After an unlock: a key that is readable goes under the lock of Home, and one
/// whose copy still opens with an earlier passphrase is sealed again.
#[cfg(unix)]
pub(crate) fn seal_key_file(data_dir: &Path) -> anyhow::Result<()> {
    use crate::home_secrets::{seal_signing_key, wipe_after, APP_SIGNING_KEY};
    if !publisher_key_path(data_dir).try_exists()? {
        return Ok(());
    }
    let directory = open_publisher_dir(data_dir)?;
    let _lock = lock_publisher_dir(&directory)?;
    // A write that stopped can have left a readable key under this name.
    // SAFETY: the name is a NUL-terminated literal inside `directory`.
    unsafe { libc::unlinkat(directory.as_raw_fd(), KEY_TEMP.as_ptr(), 0) };
    let Some(bytes) = read_key_file(&directory)? else {
        return Ok(());
    };
    let Some(sealed) = seal_signing_key(data_dir, APP_SIGNING_KEY, KEY_FILE, &bytes)? else {
        return Ok(());
    };
    // Only a key that this reads back takes the place of the one that is there.
    signing_key_from_stored_bytes(&stored_key(data_dir, sealed.clone())?.0)?;
    let old = open_at(
        &directory,
        c"signing.key",
        libc::O_WRONLY | libc::O_NONBLOCK,
    )?;
    wipe_after(old, || write_key_file(&directory, &sealed))
}

#[cfg(unix)]
fn lock_publisher_dir(directory: &std::fs::File) -> anyhow::Result<std::fs::File> {
    // macOS openat(O_CREAT | O_NOFOLLOW) returns ENOENT when another caller
    // creates the same name in the lookup. Exclusive create, then open the
    // existing file, and retry while the name is missing. The lock is held
    // only when the descriptor is still the directory entry.
    for _ in 0..32 {
        let file = match open_publisher_lock(directory) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(publisher_key_io(error)),
        };
        if !file.metadata()?.is_file() {
            anyhow::bail!("the publisher key lock is not a regular file");
        }
        fchmod_fd(&file, 0o600)?;
        file.lock()?;
        if publisher_lock_is_current(directory, &file)? {
            return Ok(file);
        }
    }
    anyhow::bail!("the publisher key lock could not be held")
}

#[cfg(unix)]
fn open_publisher_lock(directory: &std::fs::File) -> std::io::Result<std::fs::File> {
    match open_at(
        directory,
        c"signing.lock",
        libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NONBLOCK,
    ) {
        Ok(file) => Ok(file),
        Err(error)
            if error.kind() == std::io::ErrorKind::AlreadyExists
                || error.kind() == std::io::ErrorKind::NotFound =>
        {
            open_at(directory, c"signing.lock", libc::O_RDWR | libc::O_NONBLOCK)
        }
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn publisher_lock_is_current(
    directory: &std::fs::File,
    held: &std::fs::File,
) -> anyhow::Result<bool> {
    let current = match open_at(directory, c"signing.lock", libc::O_RDWR | libc::O_NONBLOCK) {
        Ok(current) => current,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(publisher_key_io(error)),
    };
    let held = held.metadata()?;
    let current = current.metadata()?;
    Ok(held.dev() == current.dev() && held.ino() == current.ino())
}

#[cfg(unix)]
fn read_or_create_publisher_key(
    data_dir: &Path,
    directory: &std::fs::File,
    path: &Path,
) -> anyhow::Result<SigningKey> {
    run_before_publisher_key_open();
    match read_publisher_key(data_dir, directory)? {
        Some(signing_key) => Ok(signing_key),
        None => store_new_publisher_key(data_dir, directory, path),
    }
}

#[cfg(unix)]
fn read_publisher_key(
    data_dir: &Path,
    directory: &std::fs::File,
) -> anyhow::Result<Option<SigningKey>> {
    let Some(bytes) = read_key_file(directory)? else {
        return Ok(None);
    };
    let (secret, from_elsewhere) = stored_key(data_dir, bytes)?;
    let signing_key = signing_key_from_stored_bytes(&secret)?;
    if from_elsewhere {
        write_key_file(directory, &key_file_content(data_dir, &secret)?)?;
    }
    Ok(Some(signing_key))
}

/// The key's text in this file, opened when it is sealed. `true` when the file
/// is a copy from another Home.
#[cfg(unix)]
fn stored_key(data_dir: &Path, bytes: Vec<u8>) -> anyhow::Result<(Zeroizing<Vec<u8>>, bool)> {
    use crate::home_secrets::{open_signing_key, APP_SIGNING_KEY};
    open_signing_key(data_dir, APP_SIGNING_KEY, KEY_FILE, bytes)
}

/// What the file holds for this key: sealed once this Home has a passphrase.
#[cfg(unix)]
fn key_file_content(data_dir: &Path, secret: &[u8]) -> anyhow::Result<Vec<u8>> {
    use crate::home_secrets::{signing_key_content, APP_SIGNING_KEY};
    signing_key_content(data_dir, APP_SIGNING_KEY, KEY_FILE, secret)
}

#[cfg(unix)]
fn read_key_file(directory: &std::fs::File) -> anyhow::Result<Option<Vec<u8>>> {
    let file = match open_at(directory, c"signing.key", libc::O_RDONLY | libc::O_NONBLOCK) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) if error.raw_os_error() == Some(libc::EISDIR) => {
            anyhow::bail!("the publisher key file is not a regular file");
        }
        Err(error) => return Err(publisher_key_io(error)),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        anyhow::bail!("the publisher key file is not a regular file");
    }
    let mut bytes = Vec::new();
    (&file)
        .take(SEALED_KEY_READ_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    let limit = match crate::home_secrets::is_sealed(&bytes) {
        true => SEALED_KEY_READ_LIMIT,
        false => PUBLISHER_KEY_READ_LIMIT,
    };
    if bytes.len() as u64 > limit {
        anyhow::bail!("the publisher key file is corrupt");
    }
    fchmod_fd(&file, 0o600)?;
    Ok(Some(bytes))
}

#[cfg(unix)]
fn signing_key_from_stored_bytes(bytes: &[u8]) -> anyhow::Result<SigningKey> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| anyhow::anyhow!("the publisher key file is corrupt"))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        anyhow::bail!("the publisher key file is truncated");
    }
    let decoded = match hex::decode(trimmed) {
        Ok(decoded) => decoded,
        Err(_) => anyhow::bail!("the publisher key file is corrupt"),
    };
    if decoded.len() < 32 {
        anyhow::bail!("the publisher key file is truncated");
    }
    if decoded.len() > 32 {
        anyhow::bail!("the publisher key file is corrupt");
    }
    let mut secret = [0u8; 32];
    secret.copy_from_slice(&decoded);
    Ok(SigningKey::from_bytes(&secret))
}

/// The line printed when a publisher key is created.
#[cfg(unix)]
fn generated_publisher_key_notice(path: &Path) -> String {
    format!("Generated publisher key: {}", path.display())
}

#[cfg(unix)]
fn store_new_publisher_key(
    data_dir: &Path,
    directory: &std::fs::File,
    path: &Path,
) -> anyhow::Result<SigningKey> {
    let signing_key = create_publisher_key_file(data_dir, directory)?;
    eprintln!(
        "{}",
        crate::words::again(generated_publisher_key_notice(path))
    );
    eprintln!("{}", crate::words::again(keep_publisher_folder(path)));
    Ok(signing_key)
}

/// Make the secret and store it. In a Home with a passphrase it never lies
/// readable on the disk: without Home's keys there is no new one.
#[cfg(unix)]
fn create_publisher_key_file(
    data_dir: &Path,
    directory: &std::fs::File,
) -> anyhow::Result<SigningKey> {
    let (signing_key, _) = elastos_runtime::signature::generate_keypair();
    let text = Zeroizing::new(hex::encode(signing_key.to_bytes()));
    let content = key_file_content(data_dir, text.as_bytes())?;
    // A key that appeared meanwhile stays. Replacing it would lose a secret
    // that is already stored.
    if open_at(directory, c"signing.key", libc::O_RDONLY | libc::O_NONBLOCK).is_ok() {
        return read_publisher_key(data_dir, directory)?
            .ok_or_else(|| anyhow::anyhow!("the publisher key file is not a regular file"));
    }
    write_key_file(directory, &content)?;
    Ok(signing_key)
}

#[cfg(unix)]
const KEY_TEMP: &std::ffi::CStr = c".signing.key.tmp";

/// Write a new `0600` file, fsync it, then rename it onto `signing.key`. The
/// rename is the first time that name points at these bytes, so a crash leaves
/// the previous key, or no key.
#[cfg(unix)]
fn write_key_file(directory: &std::fs::File, content: &[u8]) -> anyhow::Result<()> {
    // SAFETY: `directory` is the open publisher directory. The name is a
    // fixed NUL-terminated literal, so unlinkat removes only this temp entry.
    unsafe {
        libc::unlinkat(directory.as_raw_fd(), KEY_TEMP.as_ptr(), 0);
    }
    let mut temp = open_at(
        directory,
        KEY_TEMP,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
    )?;
    fchmod_fd(&temp, 0o600)?;
    let stored = (|| {
        temp.write_all(content)?;
        temp.sync_all()?;
        #[cfg(test)]
        if publisher_key_fault_is(PublisherKeyFault::BeforeKeyRename) {
            anyhow::bail!("the publisher key was not stored");
        }
        // SAFETY: both names are NUL-terminated and live in `directory`.
        // renameat replaces the directory entry in one step.
        if unsafe {
            libc::renameat(
                directory.as_raw_fd(),
                KEY_TEMP.as_ptr(),
                directory.as_raw_fd(),
                c"signing.key".as_ptr(),
            )
        } != 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        directory.sync_all()?;
        Ok(())
    })();
    if stored.is_err() {
        // SAFETY: same temp name created above. A crash is what skips this.
        unsafe {
            libc::unlinkat(directory.as_raw_fd(), KEY_TEMP.as_ptr(), 0);
        }
    }
    stored
}

#[cfg(unix)]
fn open_at(
    directory: &std::fs::File,
    name: &std::ffi::CStr,
    flags: libc::c_int,
) -> std::io::Result<std::fs::File> {
    // SAFETY: `directory` is open. `name` is NUL-terminated. On success this
    // owns the new descriptor; on failure nothing was allocated.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

#[cfg(unix)]
fn fchmod_fd(file: &std::fs::File, mode: u32) -> std::io::Result<()> {
    // SAFETY: `file` is open. fchmod changes that descriptor only.
    if unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
fn publisher_key_io(error: std::io::Error) -> anyhow::Error {
    if error.raw_os_error() == Some(libc::ELOOP) {
        anyhow::anyhow!("the publisher key stays in the ElastOS folder")
    } else {
        anyhow::Error::from(error)
    }
}

/// The lines `elastos keys publisher` prints. The secret is not among them.
pub fn publisher_key_text(data_dir: &Path) -> anyhow::Result<String> {
    let key = open_publisher_key(data_dir)?;
    Ok(format!(
        "publisher key: {}\nDID: {}\nfingerprint: {}\n{}\n{}\n",
        key.path.display(),
        key.did,
        key.fingerprint,
        PUBLISHER_KEY_LINE,
        keep_publisher_folder(&key.path),
    ))
}

/// Print [`publisher_key_text`] for the person.
pub fn print_publisher_key(data_dir: &Path) -> anyhow::Result<()> {
    let text = publisher_key_text(data_dir)?;
    print!("{text}");
    Ok(())
}

#[cfg(unix)]
fn refuse_link(path: &Path) -> anyhow::Result<()> {
    if let Ok(metadata) = std::fs::symlink_metadata(path) {
        if metadata.file_type().is_symlink() {
            anyhow::bail!("the publisher key stays in the ElastOS folder");
        }
    }
    Ok(())
}

/// A signature written for one bundle.
#[derive(Debug)]
pub struct SignedBundle {
    pub cid: String,
    pub signer_did: String,
    pub fingerprint: String,
    pub signature_file: PathBuf,
    /// The entrypoint carries its own signed record, so no `record.json` was
    /// written.
    pub record_inside: bool,
}

/// What `elastos sign-bundle` prints when [`SignedBundle::record_inside`].
pub const RECORD_INSIDE_LINE: &str = say!("server.this_app_already_carries_its_signed_record");

/// Why `sign_bundle` wrote nothing.
#[derive(Debug)]
pub enum SignBundleError {
    /// `--out` is inside the bundle, so the file would change the CID.
    SignatureInsideBundle,
    /// Staging owns the signatures of bundles in Home's store.
    SignatureInsideStore,
    /// The walk of the bundle folder refused it.
    Walk(BundleRefusal),
    /// The publisher key could not be opened.
    Key(anyhow::Error),
    /// The signature file could not be written.
    Io(std::io::Error),
    /// The bundle's `elastos.module.v1` record was refused or not made.
    Record(String),
}

impl std::fmt::Display for SignBundleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SignatureInsideBundle => {
                write!(
                    formatter,
                    "the signature file would sit inside the bundle and change its name"
                )
            }
            Self::SignatureInsideStore => {
                formatter.write_str(say!("server.home_keeps_its_bundles_and_signatures_in"))
            }
            Self::Walk(error) => write!(formatter, "{error}"),
            Self::Key(error) => write!(formatter, "{error}"),
            Self::Io(error) => write!(formatter, "{error}"),
            Self::Record(why) => write!(formatter, "{why}"),
        }
    }
}

impl std::error::Error for SignBundleError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Walk(error) => Some(error),
            Self::Key(error) => Some(error.as_ref()),
            Self::Io(error) => Some(error),
            Self::SignatureInsideBundle | Self::SignatureInsideStore | Self::Record(_) => None,
        }
    }
}

#[derive(serde::Serialize)]
struct SignatureFile {
    schema: &'static str,
    cid: String,
    signer_did: String,
    signature: String,
}

#[derive(serde::Serialize)]
struct SignReport<'a> {
    cid: &'a str,
    signer_did: &'a str,
    fingerprint: &'a str,
    signature_file: &'a str,
}

/// Sign the CID of `folder` with the publisher key in `data_dir`, and save
/// that key's public half beside it for [`saved_public_key`].
///
/// The signed bytes are the CID text. The file is the schema
/// [`check_bundle_signature`](crate::bundle_admission::check_bundle_signature)
/// already reads. `out` inside `folder` is refused before the walk, because
/// that file would become part of the CID.
pub fn sign_bundle(
    data_dir: &Path,
    folder: &Path,
    out: Option<&Path>,
) -> Result<SignedBundle, SignBundleError> {
    let signature_file = match out {
        Some(path) => path.to_path_buf(),
        None => default_signature_path(folder)?,
    };
    // A managed runtime shares the gateway's store. Protect both destinations.
    let home = crate::runtime::shared_home_bundle_and_trust_dir(data_dir);
    let mut stores = vec![crate::bundle_admission::by_cid(data_dir)];
    if home != data_dir {
        stores.push(crate::bundle_admission::by_cid(&home));
    }
    #[cfg(unix)]
    for store in &stores {
        if signature_inside_bundle(store, &signature_file)
            || (!store.try_exists().map_err(SignBundleError::Io)?
                && resolved_write_path(&signature_file)
                    .map_err(SignBundleError::Io)?
                    .starts_with(resolved_write_path(store).map_err(SignBundleError::Io)?))
        {
            return Err(SignBundleError::SignatureInsideStore);
        }
    }
    if signature_inside_bundle(folder, &signature_file) {
        return Err(SignBundleError::SignatureInsideBundle);
    }
    let walked = staged_bundle(folder).map_err(SignBundleError::Walk)?;
    let key = open_publisher_key(data_dir).map_err(SignBundleError::Key)?;
    // Every refusal of the record comes before its write; the CID then
    // covers the record.
    let record = module_record(&walked, &key)?;
    let record_inside = matches!(record, RecordStep::Inside);
    #[cfg(unix)]
    save_public_key(data_dir, &key.signing_key().verifying_key()).map_err(SignBundleError::Key)?;
    let cid = match record {
        RecordStep::Write(record) => {
            write_module_record(folder, &record).map_err(SignBundleError::Io)?;
            // The next build may take this file away too.
            crate::build_list::add(&normalized(folder)?, MODULE_RECORD_FILE, &record)
                .map_err(SignBundleError::Io)?;
            bundle_cid(folder).map_err(SignBundleError::Walk)?
        }
        RecordStep::Keep | RecordStep::Inside => walked.cid().to_string(),
    };
    let (signature, signer_did) =
        domain_separated_sign(key.signing_key(), BUNDLE_SIGNATURE_DOMAIN, cid.as_bytes());
    let bytes = serde_json::to_vec(&SignatureFile {
        schema: BUNDLE_SIGNATURE_SCHEMA,
        cid: cid.clone(),
        signer_did: signer_did.clone(),
        signature,
    })
    .map_err(|error| {
        SignBundleError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    })?;
    if let Some(parent) = signature_file.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(SignBundleError::Io)?;
        }
    }
    write_signature_file(folder, &stores, &signature_file, &bytes)?;
    Ok(SignedBundle {
        cid,
        signer_did,
        fingerprint: key.fingerprint().to_string(),
        signature_file,
        record_inside,
    })
}

/// The JSON object `elastos sign-bundle` prints.
pub fn sign_bundle_json(signed: &SignedBundle) -> anyhow::Result<String> {
    let signature_file = signed.signature_file.display().to_string();
    Ok(serde_json::to_string(&SignReport {
        cid: &signed.cid,
        signer_did: &signed.signer_did,
        fingerprint: &signed.fingerprint,
        signature_file: &signature_file,
    })?)
}

/// Bundle file that carries the record `admit_module_record` reads.
const MODULE_RECORD_FILE: &str = "record.json";

enum RecordStep {
    /// Not a component, or `record.json` already verifies for this key.
    Keep,
    Write(Vec<u8>),
    /// The entrypoint carries its record in a custom section.
    Inside,
}

/// The `elastos.module.v1` record step for a bundle. A record that does not
/// verify for this key is refused, so the bundle is not signed with it. A
/// record made here pins no dependencies.
fn module_record(
    bundle: &CheckedBundle,
    key: &PublisherKey,
) -> Result<RecordStep, SignBundleError> {
    let (step, is_app) = record_step(bundle, key)?;
    if is_app {
        // Home's own question about the app and every part in it, so nobody
        // signs what Home then refuses.
        crate::bundle_admission::admit_module_record(bundle, key.did())
            .map_err(|refusal| SignBundleError::Record(refusal.to_string()))?;
    }
    Ok(step)
}

/// The step, and whether Home can already be asked about the whole bundle.
fn record_step(
    bundle: &CheckedBundle,
    key: &PublisherKey,
) -> Result<(RecordStep, bool), SignBundleError> {
    use elastos_module_record as record;
    let Some(manifest) = bundle
        .entry("capsule.json")
        .and_then(|bytes| crate::bundle_admission::ordinary_manifest(bytes).ok())
        .filter(|manifest| {
            let provides = manifest.provides.as_deref();
            manifest.is_component_capsule()
                || provides.is_some_and(crate::bundle_admission::provides_is_carrier)
        })
    else {
        return Ok((RecordStep::Keep, false));
    };
    // Home admits a connection module only with its record, so the question
    // about the whole bundle waits until the record is there.
    let is_app = manifest.is_component_capsule();
    let module = bundle.entry(&manifest.entrypoint).ok_or_else(|| {
        SignBundleError::Record(format!(
            "the app's program {} is missing; build the app again",
            manifest.entrypoint
        ))
    })?;
    if record_is_inside(
        module,
        bundle.entry(MODULE_RECORD_FILE).is_some(),
        key.did(),
    )? {
        return Ok((RecordStep::Inside, true));
    }
    if let Some(existing) = bundle.entry(MODULE_RECORD_FILE) {
        let verified = record::verify_module_record(existing, module, &[], &[key.did()]);
        if let Err(error) = verified {
            let why = error.text();
            return Err(SignBundleError::Record(format!(
                "{MODULE_RECORD_FILE} in the bundle does not verify for this publisher key: {why}"
            )));
        }
        return Ok((RecordStep::Keep, true));
    }
    let made = |error: record::ModuleRecordError| {
        let why = error.text();
        SignBundleError::Record(format!("the module record cannot be made: {why}"))
    };
    let payload = record::canonical_payload_for_module(&manifest.name, key.did(), module, &[])
        .map_err(made)?;
    let (signature, did) = domain_separated_sign(key.signing_key(), record::DOMAIN, &payload);
    let module_sha256 = record::encode_lower_hex(&record::content_sha256(module));
    record::canonical_record_bytes(&manifest.name, &did, &module_sha256, &[], &signature)
        .map(|record| (RecordStep::Write(record), is_app))
        .map_err(made)
}

/// Whether `module` carries its own record. Home takes that record out before
/// it hashes the module, so a `record.json` over the whole file would make it
/// refuse the app. The record inside must be this key's, and the only one: no
/// `record.json` may lie beside it. The parts it pins are checked after this, by Home's rule:
/// `DependencyListMismatch` comes only after creator, signature and hash hold.
fn record_is_inside(module: &[u8], beside: bool, did: &str) -> Result<bool, SignBundleError> {
    use elastos_module_record::{module_record_sections, verify_signed_wasm, ModuleRecordError};
    let refused = |error: ModuleRecordError| {
        let why = error.text();
        SignBundleError::Record(format!(
            "the signed record inside the app does not verify for this publisher key: {why}"
        ))
    };
    if !module.starts_with(b"\0asm") || module_record_sections(module).map_err(refused)? == 0 {
        return Ok(false);
    }
    match verify_signed_wasm(module, &[], &[did]) {
        Ok(_) | Err(ModuleRecordError::DependencyListMismatch) => {}
        Err(error) => return Err(refused(error)),
    }
    if beside {
        let why = crate::bundle_admission::RECORD_TWICE;
        return Err(SignBundleError::Record(why.to_string()));
    }
    Ok(true)
}

/// The record gets its name whole or not at all, and never over a file or link
/// that is already there. The unfinished file lies beside the bundle, not in it.
fn write_module_record(folder: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = folder.canonicalize()?;
    let mut file = tempfile::NamedTempFile::new_in(folder.parent().unwrap_or(&folder))?;
    std::io::Write::write_all(&mut file, bytes)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(folder.join(MODULE_RECORD_FILE))?;
    Ok(())
}

/// Where [`sign_bundle`] puts the signature when it is not told.
pub fn default_signature_path(folder: &Path) -> Result<PathBuf, SignBundleError> {
    let folder = normalized(folder)?;
    let name = folder.file_name().ok_or_else(|| {
        SignBundleError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the bundle folder has no name, so pass --out",
        ))
    })?;
    let parent = folder
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| {
            SignBundleError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the bundle folder has no parent, so pass --out",
            ))
        })?;
    let mut file_name = name.to_os_string();
    file_name.push(".sig.json");
    Ok(parent.join(file_name))
}

fn signature_inside_bundle(folder: &Path, signature: &Path) -> bool {
    if link_target_inside(folder, signature) || lexical_inside(folder, signature) {
        return true;
    }
    opened_signature_is_inside(folder, signature)
}

fn write_signature_file(
    folder: &Path,
    stores: &[PathBuf],
    signature: &Path,
    bytes: &[u8],
) -> Result<(), SignBundleError> {
    if signature_inside_bundle(folder, signature) {
        return Err(SignBundleError::SignatureInsideBundle);
    }
    #[cfg(unix)]
    {
        // One open of the directory that will hold the file. The containment
        // check and the write both use this descriptor, so a later swap of
        // the path cannot redirect the write into the bundle.
        let (directory, parent, file_name) =
            open_signature_directory(signature).map_err(SignBundleError::Io)?;
        if opened_parent_is_inside(folder, &directory) {
            return Err(SignBundleError::SignatureInsideBundle);
        }
        run_before_signature_parent_swap();
        if stores
            .iter()
            .any(|store| opened_parent_is_inside(store, &directory))
        {
            return Err(SignBundleError::SignatureInsideStore);
        }
        if opened_parent_is_inside(folder, &directory)
            || !signature_parent_is_still(&parent, &directory)
        {
            return Err(SignBundleError::SignatureInsideBundle);
        }
        write_signature_file_unix(folder, stores, &directory, &file_name, bytes)
    }
    #[cfg(not(unix))]
    {
        let _ = (stores, signature, bytes);
        Err(SignBundleError::Io(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "publisher key custody is unsupported on this operating system",
        )))
    }
}

/// A temp name that belongs to this call. Two writes of the same signature
/// file do not share it, so one call cannot unlink the other's bytes.
#[cfg(unix)]
fn signature_temp_name(file_name: &std::ffi::OsStr) -> std::io::Result<std::ffi::CString> {
    let mut nonce = [0u8; 16];
    getrandom::getrandom(&mut nonce).map_err(std::io::Error::other)?;
    let mut temp_owned = std::ffi::OsString::from(".");
    temp_owned.push(file_name);
    temp_owned.push(".");
    temp_owned.push(std::process::id().to_string());
    temp_owned.push(".");
    temp_owned.push(hex::encode(nonce));
    temp_owned.push(".tmp");
    std::ffi::CString::new(temp_owned.as_bytes()).map_err(std::io::Error::other)
}

/// Open the directory named by `path`'s parent. The returned descriptor is
/// the one the signature is written through.
#[cfg(unix)]
fn open_signature_directory(
    path: &Path,
) -> std::io::Result<(std::fs::File, PathBuf, std::ffi::OsString)> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => std::env::current_dir()?,
    };
    let file_name = path
        .file_name()
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the signature file has no name",
            )
        })?
        .to_os_string();
    let directory = open_directory(&parent)?;
    Ok((directory, parent, file_name))
}

/// `parent` still names the directory that was checked.
#[cfg(unix)]
fn signature_parent_is_still(parent: &Path, directory: &std::fs::File) -> bool {
    let Ok(opened) = open_directory(parent) else {
        return false;
    };
    match (directory.metadata(), opened.metadata()) {
        (Ok(held), Ok(current)) => held.dev() == current.dev() && held.ino() == current.ino(),
        _ => false,
    }
}

#[cfg(unix)]
fn write_signature_file_unix(
    folder: &Path,
    stores: &[PathBuf],
    directory: &std::fs::File,
    file_name: &std::ffi::OsStr,
    bytes: &[u8],
) -> Result<(), SignBundleError> {
    let temp_name = signature_temp_name(file_name).map_err(SignBundleError::Io)?;
    let dest_name = std::ffi::CString::new(file_name.as_bytes()).map_err(|error| {
        SignBundleError::Io(std::io::Error::new(std::io::ErrorKind::InvalidInput, error))
    })?;
    let mut temp = open_at(
        directory,
        &temp_name,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
    )
    .map_err(SignBundleError::Io)?;
    fchmod_fd(&temp, 0o644).map_err(SignBundleError::Io)?;
    let stored = (|| {
        temp.write_all(bytes).map_err(SignBundleError::Io)?;
        temp.sync_all().map_err(SignBundleError::Io)?;
        #[cfg(test)]
        if publisher_key_fault_is(PublisherKeyFault::BeforeSignatureRename) {
            return Err(SignBundleError::Io(std::io::Error::other(
                "the signature file was not stored",
            )));
        }
        run_before_signature_rename();
        if stores
            .iter()
            .any(|store| opened_parent_is_inside(store, directory))
        {
            return Err(SignBundleError::SignatureInsideStore);
        }
        if opened_parent_is_inside(folder, directory) {
            return Err(SignBundleError::SignatureInsideBundle);
        }
        // SAFETY: both names are NUL-terminated and live in `directory`.
        if unsafe {
            libc::renameat(
                directory.as_raw_fd(),
                temp_name.as_ptr(),
                directory.as_raw_fd(),
                dest_name.as_ptr(),
            )
        } != 0
        {
            return Err(SignBundleError::Io(std::io::Error::last_os_error()));
        }
        directory.sync_all().map_err(SignBundleError::Io)?;
        Ok(())
    })();
    if stored.is_err() {
        // SAFETY: same temp name created above.
        unsafe {
            libc::unlinkat(directory.as_raw_fd(), temp_name.as_ptr(), 0);
        }
    }
    stored
}

/// Compare the canonical paths of the opened bundle directory and the opened
/// directory that would hold the signature file.
#[cfg(unix)]
fn opened_signature_is_inside(folder: &Path, signature: &Path) -> bool {
    let Ok(bundle_dir) = open_directory(folder) else {
        return std::fs::metadata(folder).is_ok();
    };
    let Ok(bundle_path) = canonical_path_of(&bundle_dir) else {
        return true;
    };
    let Ok(signature_path) = resolved_write_path(signature) else {
        return true;
    };
    if signature_path.starts_with(&bundle_path) {
        return true;
    }
    let Some(parent) = signature_path.parent() else {
        return true;
    };
    if parent.as_os_str().is_empty() {
        return true;
    }
    let Ok(parent_dir) = open_directory(parent) else {
        return false;
    };
    opened_dirs_overlap(&bundle_dir, &bundle_path, &parent_dir)
}

/// The opened signature directory is the bundle directory, or sits inside it.
#[cfg(unix)]
fn opened_parent_is_inside(folder: &Path, parent_dir: &std::fs::File) -> bool {
    let Ok(bundle_dir) = open_directory(folder) else {
        return std::fs::metadata(folder).is_ok();
    };
    let Ok(bundle_path) = canonical_path_of(&bundle_dir) else {
        return true;
    };
    opened_dirs_overlap(&bundle_dir, &bundle_path, parent_dir)
}

#[cfg(unix)]
fn opened_dirs_overlap(
    bundle_dir: &std::fs::File,
    bundle_path: &Path,
    parent_dir: &std::fs::File,
) -> bool {
    let parent_path_inside = canonical_path_of(parent_dir)
        .map(|path| path == bundle_path || path.starts_with(bundle_path))
        .unwrap_or(true);
    parent_path_inside || opened_dir_is_inside(bundle_dir, parent_dir)
}

#[cfg(not(unix))]
fn opened_signature_is_inside(_folder: &Path, _signature: &Path) -> bool {
    true
}

#[cfg(unix)]
fn open_directory(path: &Path) -> std::io::Result<std::fs::File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC)
        .open(path)
}

#[cfg(unix)]
fn resolved_write_path(signature: &Path) -> std::io::Result<PathBuf> {
    let mut current = absolute_path(signature)?;
    for _ in 0..32 {
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let target = std::fs::read_link(&current)?;
                current = if target.is_absolute() {
                    target
                } else {
                    match current.parent() {
                        Some(parent) if !parent.as_os_str().is_empty() => parent.join(target),
                        _ => target,
                    }
                };
            }
            Ok(_) => {
                let file = OpenOptions::new().read(true).open(&current)?;
                return canonical_path_of(&file);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let (ancestor, rest) = existing_ancestor(&current)?;
                let directory = open_directory(&ancestor)?;
                let mut canonical = canonical_path_of(&directory)?;
                for name in rest.into_iter().rev() {
                    if name.as_os_str() == ".." {
                        canonical.pop();
                    } else if name.as_os_str() != "." {
                        canonical.push(name);
                    }
                }
                return Ok(canonical);
            }
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "the signature path has too many symlinks",
    ))
}

#[cfg(unix)]
fn absolute_path(path: &Path) -> std::io::Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

#[cfg(unix)]
fn existing_ancestor(path: &Path) -> std::io::Result<(PathBuf, Vec<std::ffi::OsString>)> {
    let mut rest = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        match std::fs::symlink_metadata(&current) {
            Ok(_) => return Ok((current, rest)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = current.file_name().map(|name| name.to_os_string()) else {
                    return Err(error);
                };
                if !current.pop() {
                    return Err(error);
                }
                rest.push(name);
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg(unix)]
fn opened_dir_is_inside(bundle: &std::fs::File, start: &std::fs::File) -> bool {
    let Ok(bundle_meta) = bundle.metadata() else {
        return true;
    };
    let mut current = match start.try_clone() {
        Ok(file) => file,
        Err(_) => return true,
    };
    for _ in 0..64 {
        let Ok(metadata) = current.metadata() else {
            return true;
        };
        if metadata.dev() == bundle_meta.dev() && metadata.ino() == bundle_meta.ino() {
            return true;
        }
        let parent = match open_parent(&current) {
            Ok(file) => file,
            Err(_) => return true,
        };
        let Ok(parent_meta) = parent.metadata() else {
            return true;
        };
        if parent_meta.dev() == metadata.dev() && parent_meta.ino() == metadata.ino() {
            return false;
        }
        current = parent;
    }
    true
}

#[cfg(unix)]
fn open_parent(directory: &std::fs::File) -> std::io::Result<std::fs::File> {
    // SAFETY: `directory` is open. `..` is a fixed name. The descriptor is
    // owned by the returned file.
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            c"..".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

#[cfg(all(unix, target_os = "macos"))]
fn canonical_path_of(file: &std::fs::File) -> std::io::Result<PathBuf> {
    let mut buffer = vec![0u8; libc::PATH_MAX as usize];
    // SAFETY: `buffer` is PATH_MAX writable bytes. F_GETPATH writes one
    // NUL-terminated path and does not keep the pointer.
    let rc = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buffer.as_mut_ptr()) };
    if rc == -1 {
        return Err(std::io::Error::last_os_error());
    }
    let end = buffer
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(buffer.len());
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(&buffer[..end])))
}

#[cfg(all(unix, target_os = "linux"))]
fn canonical_path_of(file: &std::fs::File) -> std::io::Result<PathBuf> {
    let path = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
    let bytes = path.as_os_str().as_bytes();
    if let Some(stripped) = bytes.strip_suffix(b" (deleted)") {
        return Ok(PathBuf::from(std::ffi::OsStr::from_bytes(stripped)));
    }
    Ok(path)
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn canonical_path_of(file: &std::fs::File) -> std::io::Result<PathBuf> {
    let _ = file;
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "the opened signature path cannot be resolved on this operating system",
    ))
}

fn link_target_inside(folder: &Path, signature: &Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(signature) else {
        return false;
    };
    if !metadata.file_type().is_symlink() {
        return false;
    }
    let Ok(target) = std::fs::read_link(signature) else {
        return true;
    };
    let target = if target.is_absolute() {
        target
    } else {
        signature.parent().unwrap_or(Path::new(".")).join(target)
    };
    lexical_inside(folder, &target)
}

fn lexical_inside(folder: &Path, signature: &Path) -> bool {
    match (normalized(folder), normalized(signature)) {
        (Ok(folder), Ok(signature)) => signature.starts_with(&folder),
        _ => true,
    }
}

fn normalized(path: &Path) -> Result<PathBuf, SignBundleError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(SignBundleError::Io)?
            .join(path)
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    Ok(out)
}

#[cfg(all(test, unix))]
mod tests {
    use std::collections::BTreeSet;
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::time::{Duration, Instant};

    use super::*;

    struct FaultGuard;

    impl FaultGuard {
        fn set(fault: PublisherKeyFault) -> Self {
            set_publisher_key_fault(Some(fault));
            Self
        }
    }

    impl Drop for FaultGuard {
        fn drop(&mut self) {
            set_publisher_key_fault(None);
        }
    }

    struct CallbackGuard;

    impl Drop for CallbackGuard {
        fn drop(&mut self) {
            set_before_publisher_key_open(None);
        }
    }

    struct SignatureParentGuard;

    impl Drop for SignatureParentGuard {
        fn drop(&mut self) {
            set_before_signature_parent_swap(None);
        }
    }

    struct UmaskGuard(libc::mode_t);

    impl UmaskGuard {
        fn permissive() -> Self {
            // SAFETY: umask is process-global. Call this only in the child
            // process started by `the_publisher_key_is_created_at_mode_0600`.
            // Restoring the mask here would not protect tests in the parent.
            Self(unsafe { libc::umask(0) })
        }
    }

    impl Drop for UmaskGuard {
        fn drop(&mut self) {
            // SAFETY: restores the mask saved by `permissive`.
            unsafe {
                libc::umask(self.0);
            }
        }
    }

    struct RemoveNewFiles {
        cwd: PathBuf,
        before: BTreeSet<PathBuf>,
    }

    impl Drop for RemoveNewFiles {
        fn drop(&mut self) {
            let Ok(entries) = std::fs::read_dir(&self.cwd) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !self.before.contains(&path) && path.is_file() {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }

    fn direct_entries(dir: &Path) -> BTreeSet<PathBuf> {
        let mut found = BTreeSet::new();
        let Ok(entries) = std::fs::read_dir(dir) else {
            return found;
        };
        for entry in entries.flatten() {
            found.insert(entry.path());
        }
        found
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn production_source() -> &'static str {
        let source = include_str!("publisher_key.rs");
        let end = source.find("\n#[cfg(all(test, unix))]\nmod tests").unwrap();
        &source[..end]
    }

    fn function_source(name: &str) -> String {
        let source = production_source();
        let marker = format!("fn {name}(");
        let start = source
            .find(&marker)
            .unwrap_or_else(|| panic!("missing {name}"));
        let rest = &source[start..];
        let mut end = rest.len();
        for needle in ["\nfn ", "\npub fn ", "\npub(crate) fn "] {
            if let Some(found) = rest[marker.len()..].find(needle) {
                end = end.min(marker.len() + found);
            }
        }
        rest[..end].to_string()
    }

    #[test]
    fn publisher_key_leaves_no_file_in_the_project() {
        let cwd = std::env::current_dir().unwrap();
        let before = direct_entries(&cwd);
        let _cleanup = RemoveNewFiles {
            cwd: cwd.clone(),
            before: before.clone(),
        };
        let project = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();

        let text = publisher_key_text(data.path()).unwrap();
        let after = direct_entries(&cwd);
        let created: Vec<_> = after.difference(&before).collect();
        assert!(
            created.is_empty(),
            "the publisher key was written into the current folder: {created:?}"
        );
        assert!(
            project.path().read_dir().unwrap().next().is_none(),
            "the publisher key was written into the project folder"
        );
        // A computer without a Home: the key alone, and nothing of a Home beside it.
        // The same where even the data folder is not there yet.
        let new = project.path().join("data");
        publisher_key_text(&new).unwrap();
        for data in [data.path(), new.as_path()] {
            let alone = BTreeSet::from([data.join("publisher")]);
            assert_eq!(direct_entries(data), alone);
        }

        let path = publisher_key_path(data.path());
        assert_eq!(path, data.path().join("publisher").join("signing.key"));
        assert!(text.contains(&format!("publisher key: {}", path.display())));
        assert!(text.contains(&format!("\n{PUBLISHER_KEY_LINE}\n")));
        assert!(text.contains("DID: did:key:z"));
        let key = open_publisher_key(data.path()).unwrap();
        let secret = hex::encode(key.signing_key().to_bytes());
        assert!(!text.contains(&secret), "the publisher key was printed");
        assert!(
            !format!("{key:?}").contains(&secret),
            "the publisher key was printed"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap().trim(), secret);
        assert_eq!(secret.len(), 64);
        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(mode_of(path.parent().unwrap()), 0o700);
        assert_eq!(
            key.fingerprint(),
            fingerprint(&key.signing_key().verifying_key())
        );
        assert!(text.contains(&format!("fingerprint: {}", key.fingerprint())));
        let groups: Vec<_> = key.fingerprint().split('-').collect();
        assert_eq!(groups.len(), 4);
        assert!(groups.iter().all(|group| {
            group.len() == 4
                && group
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        }));

        let stored = std::fs::read(&path).unwrap();
        let mut widened = std::fs::metadata(&path).unwrap().permissions();
        widened.set_mode(0o644);
        std::fs::set_permissions(&path, widened).unwrap();
        let again = publisher_key_text(data.path()).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), stored);
        assert!(!again.contains(&secret));
        assert_eq!(mode_of(&path), 0o600);

        let other = fingerprint(&SigningKey::from_bytes(&[7; 32]).verifying_key());
        assert_ne!(key.fingerprint(), other);

        for name in [
            "publisher_key_path",
            "fingerprint",
            "open_publisher_key",
            "publisher_key_text",
            "print_publisher_key",
            "refuse_link",
        ] {
            let body = function_source(name);
            assert!(
                !body.contains("current_dir")
                    && !body.contains("fs::write")
                    && !body.contains("File::create"),
                "{name} writes the publisher key into the current folder"
            );
        }

        let linked_project = tempfile::tempdir().unwrap();
        let linked_data = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(linked_project.path(), linked_data.path().join("publisher"))
            .unwrap();
        let refused = open_publisher_key(linked_data.path()).unwrap_err();
        assert!(refused.to_string().contains("ElastOS folder"), "{refused}");
        assert!(linked_project.path().read_dir().unwrap().next().is_none());

        let file_project = tempfile::tempdir().unwrap();
        let file_data = tempfile::tempdir().unwrap();
        let publisher = file_data.path().join("publisher");
        std::fs::create_dir(&publisher).unwrap();
        let stolen = file_project.path().join("signing.key");
        std::os::unix::fs::symlink(&stolen, publisher.join("signing.key")).unwrap();
        let refused = open_publisher_key(file_data.path()).unwrap_err();
        assert!(refused.to_string().contains("ElastOS folder"), "{refused}");
        assert!(!stolen.exists());
    }

    fn web_app() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../lab/capsule-identity/fixtures/web-app")
    }

    fn copy_tree(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let dest = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree(&entry.path(), &dest);
            } else {
                std::fs::copy(entry.path(), dest).unwrap();
            }
        }
    }

    fn trust_publisher(data: &Path) -> elastos_runtime::signature::SignatureVerifier {
        let key = open_publisher_key(data).unwrap();
        let mut verifier = elastos_runtime::signature::SignatureVerifier::new();
        verifier
            .add_trusted_key(key.signing_key().verifying_key())
            .unwrap();
        verifier
    }

    /// WIRE-U17: a component bundle gets a record this key signed. A record
    /// from another key stops `sign_bundle` before it writes anything.
    /// Deleting the `verify_module_record` call in `module_record` fails the
    /// refusal half; deleting the record write fails the control half.
    #[test]
    fn sign_bundle_refuses_a_module_record_from_another_key() {
        use elastos_module_record::verify_module_record;
        use std::fs;

        let manifest = include_str!("../../../../capsules/documents/capsule.json");
        let parsed: elastos_common::CapsuleManifest = serde_json::from_str(manifest).unwrap();
        assert!(parsed.is_component_capsule());
        let component = |dir: &Path| {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("capsule.json"), manifest).unwrap();
            let entry = dir.join(&parsed.entrypoint);
            fs::write(&entry, b"fixture").unwrap();
            (entry, dir.join(MODULE_RECORD_FILE))
        };
        let tempdir = || tempfile::tempdir().unwrap();
        let (data, other, work) = (tempdir(), tempdir(), tempdir());
        let (mine, theirs) = (work.path().join("mine"), work.path().join("theirs"));
        let (entry, record) = component(&mine);
        let (_, their_record) = component(&theirs);
        let their_out = work.path().join("theirs.sig.json");
        sign_bundle(other.path(), &theirs, Some(&their_out)).unwrap();
        let foreign = fs::read(&their_record).unwrap();
        fs::write(&record, &foreign).unwrap();
        let out = work.path().join("mine.sig.json");
        let error = sign_bundle(data.path(), &mine, Some(&out)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "record.json in the bundle does not verify for this publisher key: untrusted creator"
        );
        assert!(!out.exists());
        assert_eq!(fs::read(&record).unwrap(), foreign);

        fs::remove_file(&record).unwrap();
        let signed = sign_bundle(data.path(), &mine, Some(&out)).unwrap();
        let (record, wasm) = (fs::read(&record).unwrap(), fs::read(&entry).unwrap());
        let did = signed.signer_did.as_str();
        let verified = verify_module_record(&record, &wasm, &[], &[did]).unwrap();
        assert_eq!(verified.name, "documents");
        assert_eq!(signed.cid, bundle_cid(&mine).unwrap());
    }

    /// An app that carries its record inside gets no `record.json`, with or
    /// without pinned parts. Deleting the `record_is_inside` call fails the
    /// first half; accepting its other errors fails the refusals.
    #[test]
    fn sign_bundle_leaves_an_app_with_a_record_inside_alone() {
        use elastos_module_record as record;
        use std::fs;
        use wasm_encoder::{Encode, Section};

        let manifest = include_str!("../../../../capsules/documents/capsule.json");
        let parsed: elastos_common::CapsuleManifest = serde_json::from_str(manifest).unwrap();
        let data = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let bare = b"\0asm\x0d\0\x01\0".to_vec();
        // The bytes a build signs into the app, by the key in `home`.
        let signed_app = |home: &Path, parts: &[record::ModuleDependency<'_>]| {
            let key = open_publisher_key(home).unwrap();
            let name = "documents";
            let payload =
                record::canonical_payload_for_module(name, key.did(), &bare, parts).unwrap();
            let (signature, did) =
                domain_separated_sign(key.signing_key(), record::DOMAIN, &payload);
            let hash = |bytes: &[u8]| record::encode_lower_hex(&record::content_sha256(bytes));
            let hashes: Vec<_> = parts.iter().map(|part| hash(part.bytes)).collect();
            let pins: Vec<_> = parts
                .iter()
                .zip(&hashes)
                .map(|(part, sha256)| record::DependencyPin {
                    name: part.name,
                    sha256,
                })
                .collect();
            let bytes = record::canonical_record_bytes(name, &did, &hash(&bare), &pins, &signature)
                .unwrap();
            let section = wasm_encoder::CustomSection {
                name: record::SCHEMA.into(),
                data: bytes.as_slice().into(),
            };
            let mut app = bare.clone();
            app.push(section.id());
            section.encode(&mut app);
            (app, bytes)
        };
        let work = tempfile::tempdir().unwrap();
        let folder = work.path().join("app");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("capsule.json"), manifest).unwrap();
        let (entry, beside) = (folder.join(&parsed.entrypoint), folder.join("record.json"));
        let out = work.path().join("app.sig.json");
        let sign = || sign_bundle(data.path(), &folder, Some(&out));

        let real_part = wat::parse_str(
            r#"(module (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) i32.const 0)
            (func (export "run") (param i32 i32) (result i64) i64.const 0))"#,
        )
        .unwrap();
        let part = record::ModuleDependency {
            name: "part",
            bytes: &real_part,
        };
        let (plain, inside) = signed_app(data.path(), &[]);
        let with_part = signed_app(data.path(), &[part]).0;
        let empty = record::ModuleDependency {
            name: "part",
            bytes: b"\0asm\x01\0\0\0",
        };
        let with_empty = signed_app(data.path(), &[empty]).0;
        let part_file = folder.join("modules/part.wasm");
        fs::create_dir(folder.join("modules")).unwrap();
        for (app, brings) in [(&with_part, true), (&plain, false)] {
            fs::write(&entry, app).unwrap();
            match brings {
                true => fs::write(&part_file, part.bytes).unwrap(),
                false => fs::remove_dir_all(folder.join("modules")).unwrap(),
            }
            let signed = sign().unwrap();
            assert!(signed.record_inside);
            assert!(!beside.exists());
            assert_eq!(signed.cid, bundle_cid(&folder).unwrap());
        }
        // The app's parts are what its record names, or nothing is signed.
        fs::remove_file(&out).unwrap();
        for (app, file, why) in [
            (&with_part, None, "is missing"),
            (
                &with_part,
                Some(&b"\0asm\x01\0\0\0\0\x02\x01x"[..]),
                "was changed",
            ),
            (
                &with_empty,
                Some(empty.bytes),
                "is not a file an app can load",
            ),
            (&plain, Some(part.bytes), "\"part\""),
            (&bare, Some(part.bytes), "\"part\""),
        ] {
            fs::write(&entry, app).unwrap();
            if let Some(file) = file {
                fs::create_dir_all(folder.join("modules")).unwrap();
                fs::write(&part_file, file).unwrap();
            }
            let said = sign().unwrap_err().to_string();
            assert!(said.contains(why), "{said}");
            assert!(!out.exists() && !beside.exists());
        }
        fs::remove_dir_all(folder.join("modules")).unwrap();
        fs::remove_file(&entry).unwrap();
        let said = sign().unwrap_err().to_string();
        assert!(said.contains(&parsed.entrypoint) && said.contains("is missing"));
        assert!(!out.exists() && !beside.exists());
        fs::write(&entry, &plain).unwrap();
        sign().unwrap();

        // A record beside the app stops signing, also one with the same bytes.
        fs::write(&entry, &plain).unwrap();
        fs::remove_file(&out).unwrap();
        let refusal = |why: &str| {
            assert_eq!(sign().unwrap_err().to_string(), why);
            assert!(!out.exists());
        };
        for record in [&inside[..], b"{}"] {
            fs::write(&beside, record).unwrap();
            refusal(crate::bundle_admission::RECORD_TWICE);
        }
        // Admission says the same, whoever signed the folder's CID.
        fs::write(&beside, &inside).unwrap();
        let walked = crate::stage_cmd::staged_bundle(&folder).unwrap();
        let did = open_publisher_key(data.path()).unwrap().did().to_string();
        let refused = crate::bundle_admission::admit_module_record(&walked, &did).unwrap_err();
        assert!(refused
            .to_string()
            .contains(crate::bundle_admission::RECORD_TWICE));
        fs::remove_file(&beside).unwrap();
        let mut edited = plain.clone();
        edited.extend([0, 2, 1, b'x']);
        let doubled = [&plain[..], &plain[bare.len()..]].concat();
        for (app, why) in [
            (signed_app(other.path(), &[]).0, "untrusted creator"),
            (edited, record::ModuleRecordError::ModuleHashMismatch.text()),
            (
                doubled,
                record::ModuleRecordError::DuplicateRecordSection.text(),
            ),
        ] {
            fs::write(&entry, app).unwrap();
            refusal(&format!(
                "the signed record inside the app does not verify for this publisher key: {why}"
            ));
            assert!(!beside.exists());
        }
    }

    #[test]
    fn sign_bundle_output_passes_the_existing_check() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let folder = work.path().join("web-app");
        copy_tree(&web_app(), &folder);
        let out = work.path().join("explicit.sig.json");
        let signed = sign_bundle(data.path(), &folder, Some(&out)).unwrap();
        assert_eq!(signed.signature_file, out);
        assert!(!out.starts_with(&folder));
        // A web projection is not a component: its files stay as they were.
        assert!(!folder.join(MODULE_RECORD_FILE).exists());
        assert_eq!(mode_of(&out), 0o644);
        let sign = function_source("sign_bundle");
        assert!(
            !sign.contains("set_mode"),
            "sign_bundle changes the signature mode after rename: {sign}"
        );

        let raw = std::fs::read(&out).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(
            value["schema"],
            crate::bundle_admission::BUNDLE_SIGNATURE_SCHEMA
        );
        assert_eq!(value["cid"], signed.cid);
        assert_eq!(value["signer_did"], signed.signer_did);
        let signature = value["signature"].as_str().unwrap();
        assert_eq!(signature.len(), 128);
        assert!(signature
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
        assert_eq!(value.as_object().unwrap().len(), 4);
        let secret = hex::encode(
            open_publisher_key(data.path())
                .unwrap()
                .signing_key()
                .to_bytes(),
        );
        assert!(!String::from_utf8(raw).unwrap().contains(&secret));

        let cid: elastos_bundle_identity::LabCid = signed.cid.parse().unwrap();
        let accepted = crate::bundle_admission::check_bundle_signature(
            &out,
            &cid,
            &trust_publisher(data.path()),
        )
        .expect("the existing signature check accepts a signature over the bundle's name");
        assert_eq!(accepted.signer_did, signed.signer_did);

        let json = sign_bundle_json(&signed).unwrap();
        let report: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(report["cid"], signed.cid);
        assert_eq!(report["signer_did"], signed.signer_did);
        assert_eq!(report["fingerprint"], signed.fingerprint);
        assert_eq!(report["signature_file"], out.display().to_string());
        assert!(!json.contains(&secret));
        assert_eq!(SIGN_BUNDLE_LINE, "Sign the bundle's name, not its files.");
        let command = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/trust_cmd.rs"),
        )
        .unwrap();
        assert!(command.contains("SIGN_BUNDLE_LINE"));
    }

    #[test]
    fn sign_bundle_writes_beside_the_folder() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let folder = work.path().join("web-app");
        copy_tree(&web_app(), &folder);
        let signed = sign_bundle(data.path(), &folder, None).unwrap();
        let expected = work.path().join("web-app.sig.json");
        assert_eq!(signed.signature_file, expected);
        assert!(!expected.starts_with(&folder));
        let cid: elastos_bundle_identity::LabCid = signed.cid.parse().unwrap();
        crate::bundle_admission::check_bundle_signature(
            &expected,
            &cid,
            &trust_publisher(data.path()),
        )
        .expect("the signature beside the folder passes the existing check");
    }

    #[test]
    fn sign_bundle_keeps_outputs_out_of_the_home_store() -> anyhow::Result<()> {
        use std::{fs, os::unix::fs::symlink};
        let home = tempfile::tempdir()?;
        let data = home.path();
        let store = data.join("capsules/by-cid");
        let bundle = store.join(bundle_cid(&web_app())?);
        let refused = |folder: &Path, out: Option<&Path>| {
            let error = sign_bundle(data, folder, out).unwrap_err();
            assert!(matches!(error, SignBundleError::SignatureInsideStore));
            assert_eq!(
                error.to_string(),
                "Home keeps its bundles and signatures in capsules/by-cid. Use --out to save the signature outside that folder, for example in Documents."
            );
        };
        refused(&web_app(), Some(&store.join("new/sig")));
        let home_link = data.join("home-link");
        symlink(data, &home_link)?;
        refused(&web_app(), Some(&home_link.join("capsules/by-cid/new/sig")));
        assert!(!store.exists());
        copy_tree(&web_app(), &bundle);
        let stored = bundle.with_extension("sig.json");
        fs::write(&stored, b"original")?;
        let alias = data.join("alias");
        symlink(&store, &alias)?;
        let link = data.join("linked.sig");
        symlink(&stored, &link)?;
        refused(&bundle, None);
        {
            let gateway = tempfile::tempdir()?;
            let _shared = crate::api::gateway::set_test_home_launch_auth_data_dir(gateway.path());
            refused(
                &web_app(),
                Some(&gateway.path().join("capsules/by-cid/sig")),
            );
            refused(&bundle, None);
        }
        for path in [
            stored.clone(),
            store.join("./sub//Signatures?#/file"),
            alias.join("new/sig"),
            bundle.join("../other.sig"),
            link,
        ] {
            refused(&web_app(), Some(&path));
        }
        for name in ["CAPSULES/BY-CID", "Capsules/By-Cid"] {
            let folded = data.join(name);
            if folded.exists() {
                refused(&web_app(), Some(&folded.join("sig")));
            }
        }
        assert!(!publisher_key_path(data).exists());
        assert!(!store.join("sub").exists());
        assert!(!store.join("new").exists());
        assert_eq!(fs::read(&stored)?, b"original");
        let outside = data.join("capsules/by-cid-copies/My signatures: 📝.json");
        let signed = sign_bundle(data, &bundle, Some(&outside))?;
        assert_eq!(signed.signature_file, outside);
        assert!(outside.is_file());
        Ok(())
    }

    #[test]
    fn sign_bundle_rechecks_the_store_before_write_and_rename() -> anyhow::Result<()> {
        for before_rename in [false, true] {
            let home = tempfile::tempdir()?;
            let data = home.path();
            let out = data.join("out");
            let store = data.join("capsules/by-cid");
            std::fs::create_dir_all(&store)?;
            std::fs::create_dir(&out)?;
            let moved = store.join("moved");
            let swap = {
                let (from, to) = (out.clone(), moved.clone());
                Box::new(move || std::fs::rename(from, to).unwrap())
            };
            if before_rename {
                set_before_signature_rename(Some(swap));
            } else {
                set_before_signature_parent_swap(Some(swap));
            }
            let error = sign_bundle(data, &web_app(), Some(&out.join("sig"))).unwrap_err();
            assert!(matches!(error, SignBundleError::SignatureInsideStore));
            assert!(direct_entries(&moved).is_empty());
        }
        Ok(())
    }

    #[test]
    fn sign_bundle_refuses_a_signature_inside_the_folder() {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let inside = folder.path().join("sig.json");
        let error = sign_bundle(data.path(), folder.path(), Some(&inside)).unwrap_err();
        assert!(
            matches!(&error, SignBundleError::SignatureInsideBundle),
            "{error}"
        );
        assert!(!inside.exists());
        assert!(!data.path().join("publisher").exists());

        let relative = sign_bundle(
            data.path(),
            Path::new("web-app"),
            Some(Path::new("web-app/sig.json")),
        )
        .unwrap_err();
        assert!(
            matches!(&relative, SignBundleError::SignatureInsideBundle),
            "{relative}"
        );

        let beside = folder.path().join("../beside.sig.json");
        let walked = sign_bundle(data.path(), folder.path(), Some(&beside)).unwrap_err();
        assert!(
            !matches!(&walked, SignBundleError::SignatureInsideBundle),
            "{walked}"
        );
        let beside_file = folder.path().parent().unwrap().join("beside.sig.json");
        assert!(!beside_file.exists());

        let work = tempfile::tempdir().unwrap();
        let bundle = work.path().join("bundle");
        std::fs::create_dir(&bundle).unwrap();
        let link = work.path().join("outside.sig.json");
        std::os::unix::fs::symlink(bundle.join("inside.sig.json"), &link).unwrap();
        let linked = sign_bundle(data.path(), &bundle, Some(&link)).unwrap_err();
        assert!(
            matches!(&linked, SignBundleError::SignatureInsideBundle),
            "{linked}"
        );
        assert!(!bundle.join("inside.sig.json").exists());
    }

    #[test]
    fn a_second_open_waits_while_the_publisher_lock_is_held() {
        let data = tempfile::tempdir().unwrap();
        let first = open_publisher_key(data.path()).unwrap();
        let bytes = std::fs::read(first.path()).unwrap();
        let lock_path = data.path().join("publisher").join("signing.lock");
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_path)
            .unwrap();
        lock.lock().unwrap();
        let started = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let path = data.path().to_path_buf();
        let started_flag = Arc::clone(&started);
        let finished_flag = Arc::clone(&finished);
        let handle = std::thread::spawn(move || {
            started_flag.store(true, Ordering::SeqCst);
            let key = open_publisher_key(&path).unwrap();
            finished_flag.store(true, Ordering::SeqCst);
            key.signing_key().to_bytes()
        });
        while !started.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !finished.load(Ordering::SeqCst),
            "the publisher key lock did not exclude a second open"
        );
        lock.unlock().unwrap();
        let opened = handle.join().unwrap();
        assert_eq!(opened.as_slice(), hex::decode(bytes).unwrap());
    }

    #[test]
    fn concurrent_opens_keep_one_publisher_key() {
        let data = tempfile::tempdir().unwrap();
        let barrier = Arc::new(Barrier::new(8));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let barrier = Arc::clone(&barrier);
            let path = data.path().to_path_buf();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                open_publisher_key(&path).unwrap().signing_key().to_bytes()
            }));
        }
        let keys: Vec<[u8; 32]> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        for key in &keys[1..] {
            assert_eq!(key, &keys[0]);
        }
        let stored = std::fs::read(publisher_key_path(data.path())).unwrap();
        assert_eq!(stored, hex::encode(keys[0]).into_bytes());
        assert_eq!(mode_of(&publisher_key_path(data.path())), 0o600);
    }

    #[test]
    fn a_crash_before_the_publisher_key_is_renamed_leaves_no_partial_key() {
        let data = tempfile::tempdir().unwrap();
        let _fault = FaultGuard::set(PublisherKeyFault::BeforeKeyRename);
        let error = open_publisher_key(data.path()).unwrap_err();
        assert!(error.to_string().contains("was not stored"), "{error}");
        let path = publisher_key_path(data.path());
        assert!(!path.exists(), "a crash wrote a partial publisher key");
        drop(_fault);
        let key = open_publisher_key(data.path()).unwrap();
        let stored = std::fs::read(&path).unwrap();
        assert_eq!(stored.len(), 64);
        assert!(stored.iter().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(
            hex::encode(key.signing_key().to_bytes()).into_bytes(),
            stored
        );

        let _fault = FaultGuard::set(PublisherKeyFault::BeforeKeyRename);
        let again = open_publisher_key(data.path()).unwrap();
        assert_eq!(again.signing_key().to_bytes(), key.signing_key().to_bytes());
        assert_eq!(std::fs::read(&path).unwrap(), stored);
    }

    #[test]
    fn the_publisher_key_is_created_at_mode_0600() {
        use elastos_common::test_process::TestCommand as _;
        if std::env::var_os("PUBLISHER_KEY_MODE_CHILD").is_some() {
            watch_publisher_key_creation(Path::new(
                &std::env::var_os("PUBLISHER_KEY_MODE_DIR").unwrap(),
            ));
            return;
        }
        let opened = function_source("open_at");
        assert!(
            opened.contains("0o600,"),
            "open_at does not pass 0o600: {opened}"
        );
        let body = function_source("write_key_file");
        assert!(body.contains("0o600"), "{body}");
        assert!(body.contains("sync_all"), "{body}");
        assert!(body.contains("renameat"), "{body}");
        assert!(!body.contains("fs::write"), "{body}");
        assert!(!body.contains("File::create"), "{body}");

        let data = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .env("PUBLISHER_KEY_MODE_CHILD", "1")
            .env("PUBLISHER_KEY_MODE_DIR", data.path())
            .arg("--exact")
            .arg("publisher_key::tests::the_publisher_key_is_created_at_mode_0600")
            .arg("--test-threads=1")
            .test_output()
            .unwrap();
        if !output.status.success() {
            panic!(
                "mode child status {}\n{}{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let path = publisher_key_path(data.path());
        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(mode_of(path.parent().unwrap()), 0o700);
    }

    fn watch_publisher_key_creation(data: &Path) {
        let _umask = UmaskGuard::permissive();
        let seen_wide = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let watch_root = data.join("publisher");
        let flag = Arc::clone(&seen_wide);
        let stop_flag = Arc::clone(&stop);
        let watcher = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::SeqCst) {
                if modes_wider_than_owner(&watch_root) {
                    flag.store(true, Ordering::SeqCst);
                }
            }
        });
        open_publisher_key(data).unwrap();
        stop.store(true, Ordering::SeqCst);
        watcher.join().unwrap();
        assert!(
            !seen_wide.load(Ordering::SeqCst),
            "the publisher key was visible with a mode wider than 0600"
        );
    }

    fn modes_wider_than_owner(dir: &Path) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        for entry in entries.flatten() {
            let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            let mode = metadata.permissions().mode() & 0o777;
            let allowed = if metadata.is_dir() { 0o700 } else { 0o600 };
            if mode & !allowed != 0 {
                return true;
            }
            if metadata.is_dir() && modes_wider_than_owner(&entry.path()) {
                return true;
            }
        }
        false
    }

    #[test]
    fn publisher_key_does_not_follow_a_link_swapped_in_before_the_open() {
        let _callback = CallbackGuard;
        let data = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("stolen.key");
        std::fs::write(&target, b"").unwrap();
        let key_path = publisher_key_path(data.path());
        let swapped = target.clone();
        let link_at = key_path.clone();
        set_before_publisher_key_open(Some(Box::new(move || {
            let _ = std::fs::remove_file(&link_at);
            std::os::unix::fs::symlink(&swapped, &link_at).unwrap();
        })));
        let error = open_publisher_key(data.path()).unwrap_err();
        assert!(error.to_string().contains("ElastOS folder"), "{error}");
        assert_eq!(std::fs::read(&target).unwrap(), b"");
        assert!(key_path
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[test]
    fn publisher_key_refuses_a_fifo_without_reading_it() {
        if std::env::var_os("PUBLISHER_KEY_FIFO_CHILD").is_some() {
            let path = std::env::var("PUBLISHER_KEY_FIFO_DIR").unwrap();
            println!("\nopening");
            let error = open_publisher_key(Path::new(&path)).unwrap_err();
            std::fs::write(Path::new(&path).join("fifo-error.txt"), error.to_string()).unwrap();
            return;
        }
        let body = function_source("read_key_file");
        assert!(body.contains("take("), "{body}");
        assert!(body.contains("PUBLISHER_KEY_READ_LIMIT"), "{body}");
        assert!(!body.contains("read_to_string"), "{body}");
        assert_eq!(PUBLISHER_KEY_READ_LIMIT, 128);

        let data = tempfile::tempdir().unwrap();
        let publisher = data.path().join("publisher");
        std::fs::create_dir(&publisher).unwrap();
        let key = publisher.join("signing.key");
        let name = std::ffi::CString::new(key.to_str().unwrap()).unwrap();
        // SAFETY: `name` is a NUL-terminated path in the test directory.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .env("PUBLISHER_KEY_FIFO_CHILD", "1")
            .env("PUBLISHER_KEY_FIFO_DIR", data.path())
            .arg("--exact")
            .arg("publisher_key::tests::publisher_key_refuses_a_fifo_without_reading_it")
            .args(["--test-threads=1", "--nocapture"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        // The two seconds are for the open. How long this large program takes
        // to start says nothing about it, so the child says when it is there,
        // and the start has a limit of its own.
        let said = std::io::BufReader::new(child.stdout.take().unwrap());
        let (opening, opens) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufRead::lines(said).map_while(Result::ok) {
                if line == "opening" {
                    let _ = opening.send(());
                }
            }
        });
        if let Err(error) = opens.recv_timeout(Duration::from_secs(30)) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the child did not come to open the key: {error}");
        }
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if started.elapsed() >= Duration::from_secs(2) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("opening a fifo publisher key blocked");
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let text = std::fs::read_to_string(data.path().join("fifo-error.txt")).unwrap_or_default();
        assert!(status.success(), "{status}: {text}");
        assert!(text.contains("not a regular file"), "{text}");
        assert!(key.symlink_metadata().unwrap().file_type().is_fifo());
    }

    #[test]
    fn publisher_key_custody_refuses_on_other_operating_systems() {
        let write = function_source("write_signature_file");
        let marker = "#[cfg(not(unix))]";
        let start = write
            .find(marker)
            .expect("missing the other-operating-system signature write");
        let arm = &write[start..];
        assert!(
            !arm.contains("Ok(())"),
            "write_signature_file fails open on other operating systems: {arm}"
        );
        assert!(
            arm.contains("Unsupported"),
            "write_signature_file does not refuse on other operating systems: {arm}"
        );
        let open = function_source("open_publisher_key");
        assert!(open.contains("refuse_publisher_key_custody"), "{open}");
        assert!(
            !open.contains("create_dir_all"),
            "open_publisher_key touches the disk before refusing: {open}"
        );
        let refused = refuse_publisher_key_custody().unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("unsupported on this operating system"),
            "{refused}"
        );
    }

    #[test]
    fn publisher_key_custody_refuses_the_temporary_data_folder() {
        let missing = publisher_key_dir_from(None).unwrap_err();
        assert!(
            missing.to_string().contains("temporary data folder"),
            "{missing}"
        );
        let home = tempfile::tempdir().unwrap();
        let chosen = publisher_key_dir_from(Some(home.path().to_path_buf())).unwrap();
        assert_eq!(chosen, home.path().join("elastos"));
        assert_ne!(chosen, PathBuf::from("/tmp/elastos"));
        if let Some(located) = dirs::data_dir() {
            let folder = publisher_key_data_dir().unwrap();
            assert_eq!(folder, located.join("elastos"));
            assert_eq!(folder, crate::sources::default_data_dir());
        }

        let decision = function_source("publisher_key_dir_from");
        assert!(!decision.contains("/tmp"), "{decision}");
        assert!(!decision.contains("default_data_dir"), "{decision}");
        assert!(!decision.contains("create_dir"), "{decision}");
        let selected = function_source("publisher_key_data_dir");
        assert!(selected.contains("dirs::data_dir"), "{selected}");
        assert!(selected.contains("publisher_key_dir_from"), "{selected}");
        assert!(!selected.contains("default_data_dir"), "{selected}");
        assert!(!selected.contains("/tmp"), "{selected}");

        let sources = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/sources.rs"),
        )
        .unwrap();
        let start = sources
            .find("pub fn default_data_dir")
            .expect("missing default_data_dir");
        let rest = &sources[start..];
        let end = rest[1..]
            .find("\npub ")
            .map(|offset| offset + 1)
            .unwrap_or(rest.len());
        let fallback = &rest[..end];
        assert!(fallback.contains("unwrap_or_else"), "{fallback}");
        assert!(fallback.contains("\"/tmp\""), "{fallback}");
        assert!(fallback.contains("join(\"elastos\")"), "{fallback}");

        let trust = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/trust_cmd.rs"),
        )
        .unwrap();
        let publisher = command_arm(&trust, "KeysCommand::Publisher =>");
        assert!(publisher.contains("publisher_key_data_dir"), "{publisher}");
        assert!(!publisher.contains("default_data_dir"), "{publisher}");
        let node = command_arm(&trust, "KeysCommand::NodeId =>");
        assert!(node.contains("default_data_dir"), "{node}");
        let sign = command_fn(&trust, "run_sign_bundle");
        assert!(sign.contains("publisher_key_data_dir"), "{sign}");
        assert!(!sign.contains("default_data_dir"), "{sign}");
    }

    fn command_arm(source: &str, marker: &str) -> String {
        let start = source
            .find(marker)
            .unwrap_or_else(|| panic!("missing {marker}"));
        let rest = &source[start + marker.len()..];
        let end = rest
            .find("KeysCommand::")
            .or_else(|| rest.find("\n    }\n"))
            .unwrap_or(rest.len());
        rest[..end].to_string()
    }

    fn command_fn(source: &str, name: &str) -> String {
        let marker = format!("fn {name}(");
        let start = source
            .find(&marker)
            .unwrap_or_else(|| panic!("missing {name}"));
        let rest = &source[start..];
        let end = rest[marker.len()..]
            .find("\npub fn ")
            .map(|offset| marker.len() + offset)
            .unwrap_or(rest.len());
        rest[..end].to_string()
    }

    fn plant_key_bytes(data: &Path, bytes: &[u8]) -> PathBuf {
        let path = publisher_key_path(data);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_corrupt_publisher_key_is_refused_and_left_in_place() {
        let data = tempfile::tempdir().unwrap();
        let path = plant_key_bytes(data.path(), b"zzzz");
        let error = open_publisher_key(data.path()).unwrap_err();
        assert!(error.to_string().contains("corrupt"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), b"zzzz");
        let again = open_publisher_key(data.path()).unwrap_err();
        assert!(again.to_string().contains("corrupt"), "{again}");
        assert_eq!(std::fs::read(&path).unwrap(), b"zzzz");
    }

    #[test]
    fn an_overlong_publisher_key_is_refused_and_left_in_place() {
        let data = tempfile::tempdir().unwrap();
        let mut bytes = vec![b'a'; 64];
        bytes.extend(std::iter::repeat_n(b' ', 65));
        assert_eq!(bytes.len(), 129);
        let path = plant_key_bytes(data.path(), &bytes);
        let mut wide = std::fs::metadata(&path).unwrap().permissions();
        wide.set_mode(0o644);
        std::fs::set_permissions(&path, wide).unwrap();
        let before = std::fs::read(&path).unwrap();
        let mode = mode_of(&path);
        let error = open_publisher_key(data.path()).unwrap_err();
        assert!(error.to_string().contains("corrupt"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(mode_of(&path), mode);
        let again = open_publisher_key(data.path()).unwrap_err();
        assert!(again.to_string().contains("corrupt"), "{again}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(mode_of(&path), mode);
    }

    #[test]
    fn a_truncated_publisher_key_is_refused_and_left_in_place() {
        let data = tempfile::tempdir().unwrap();
        let empty = plant_key_bytes(data.path(), b"");
        let error = open_publisher_key(data.path()).unwrap_err();
        assert!(error.to_string().contains("truncated"), "{error}");
        assert_eq!(std::fs::read(&empty).unwrap(), b"");

        let short = plant_key_bytes(data.path(), b"abcd\n");
        let error = open_publisher_key(data.path()).unwrap_err();
        assert!(error.to_string().contains("truncated"), "{error}");
        assert_eq!(std::fs::read(&short).unwrap(), b"abcd\n");
    }

    #[test]
    fn a_publisher_key_of_the_wrong_type_is_refused_and_left_in_place() {
        let data = tempfile::tempdir().unwrap();
        let path = publisher_key_path(data.path());
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("keep.txt"), b"keep").unwrap();
        let error = open_publisher_key(data.path()).unwrap_err();
        assert!(error.to_string().contains("not a regular file"), "{error}");
        assert!(path.is_dir());
        assert_eq!(std::fs::read(path.join("keep.txt")).unwrap(), b"keep");
    }

    #[test]
    fn sign_bundle_refuses_a_resolved_signature_inside_the_bundle() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let bundle = work.path().join("MyApp");
        copy_tree(&web_app(), &bundle);

        let direct = work.path().join("direct.sig.json");
        std::os::unix::fs::symlink(bundle.join("direct-inside.sig.json"), &direct).unwrap();
        let linked = sign_bundle(data.path(), &bundle, Some(&direct)).unwrap_err();
        assert!(
            matches!(linked, SignBundleError::SignatureInsideBundle),
            "{linked}"
        );
        assert!(!bundle.join("direct-inside.sig.json").exists());

        let link2 = work.path().join("link2");
        let link1 = work.path().join("link1");
        std::os::unix::fs::symlink(&bundle, &link2).unwrap();
        std::os::unix::fs::symlink(&link2, &link1).unwrap();
        let hopped = sign_bundle(data.path(), &bundle, Some(&link1.join("sig.json"))).unwrap_err();
        assert!(
            matches!(hopped, SignBundleError::SignatureInsideBundle),
            "{hopped}"
        );
        assert!(!bundle.join("sig.json").exists());

        let sub = bundle.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let sublink = work.path().join("sublink");
        std::os::unix::fs::symlink(&sub, &sublink).unwrap();
        let dotted = sign_bundle(
            data.path(),
            &bundle,
            Some(&sublink.join("..").join("sig.json")),
        )
        .unwrap_err();
        assert!(
            matches!(dotted, SignBundleError::SignatureInsideBundle),
            "{dotted}"
        );
        assert!(!bundle.join("sig.json").exists());

        let file_link2 = work.path().join("file-link2");
        let file_link1 = work.path().join("file-link1");
        std::os::unix::fs::symlink(bundle.join("inside.sig.json"), &file_link2).unwrap();
        std::os::unix::fs::symlink(&file_link2, &file_link1).unwrap();
        let file_hop = sign_bundle(data.path(), &bundle, Some(&file_link1)).unwrap_err();
        assert!(
            matches!(file_hop, SignBundleError::SignatureInsideBundle),
            "{file_hop}"
        );
        assert!(!bundle.join("inside.sig.json").exists());

        let beside = work.path().join("MyApp.sig.json");
        let signed = sign_bundle(data.path(), &bundle, Some(&beside)).unwrap();
        assert_eq!(signed.signature_file, beside);
        assert!(beside.is_file());
        assert!(!beside.starts_with(&bundle));

        #[cfg(target_os = "macos")]
        refuse_macos_temp_alias_and_case(data.path());
    }

    /// `/tmp` and `/private/tmp` are one directory on macOS, and the default
    /// volume folds case. Both are checked from the directory actually opened.
    #[cfg(target_os = "macos")]
    fn refuse_macos_temp_alias_and_case(data: &Path) {
        let work = tempfile::tempdir_in("/tmp").unwrap();
        let slug = std::fs::canonicalize(work.path())
            .unwrap()
            .file_name()
            .unwrap()
            .to_os_string();
        let via_tmp = PathBuf::from("/tmp").join(&slug);
        let via_private = PathBuf::from("/private/tmp").join(&slug);
        assert_eq!(
            std::fs::canonicalize(&via_tmp).unwrap(),
            std::fs::canonicalize(&via_private).unwrap(),
            "this Mac has no /tmp alias for /private/tmp"
        );
        let bundle = via_private.join("MyApp");
        copy_tree(&web_app(), &bundle);

        let inside_private = via_private.join("MyApp").join("sig.json");
        let crossed = sign_bundle(data, &via_tmp.join("MyApp"), Some(&inside_private)).unwrap_err();
        assert!(
            matches!(crossed, SignBundleError::SignatureInsideBundle),
            "{crossed}"
        );
        assert!(!bundle.join("sig.json").exists());

        let lower = via_tmp.join("myapp").join("sig.json");
        if directory_is_case_insensitive(&via_tmp) {
            let folded = sign_bundle(data, &bundle, Some(&lower)).unwrap_err();
            assert!(
                matches!(folded, SignBundleError::SignatureInsideBundle),
                "{folded}"
            );
            assert!(!bundle.join("sig.json").exists());
        } else {
            let signed = sign_bundle(data, &bundle, Some(&lower)).unwrap();
            assert_eq!(signed.signature_file, lower);
            assert!(lower.is_file());
            assert_ne!(
                std::fs::canonicalize(lower.parent().unwrap()).unwrap(),
                std::fs::canonicalize(&bundle).unwrap()
            );
        }

        let beside = via_private.join("MyApp.sig.json");
        let signed = sign_bundle(data, &via_tmp.join("MyApp"), Some(&beside)).unwrap();
        assert_eq!(signed.signature_file, beside);
        assert!(beside.is_file());
        assert!(!beside.starts_with(&bundle));
    }

    #[cfg(target_os = "macos")]
    fn directory_is_case_insensitive(dir: &Path) -> bool {
        let probe = dir.join("CaseFoldProbe");
        std::fs::write(&probe, b"probe").unwrap();
        let same = std::fs::read(dir.join("casefoldprobe")).ok().as_deref() == Some(b"probe");
        std::fs::remove_file(&probe).unwrap();
        same
    }

    #[test]
    fn creating_a_publisher_key_names_it_on_stderr() {
        let notice = generated_publisher_key_notice(Path::new("/data/publisher/signing.key"));
        assert_eq!(
            notice,
            "Generated publisher key: /data/publisher/signing.key"
        );
        assert!(!notice.contains("share signing key"));
        let body = function_source("store_new_publisher_key");
        assert!(body.contains("generated_publisher_key_notice"), "{body}");
        assert!(!body.contains("share signing key"), "{body}");
    }

    #[test]
    fn sign_bundle_refuses_a_signature_parent_swapped_before_the_write() {
        let _guard = SignatureParentGuard;
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let bundle = work.path().join("MyApp");
        copy_tree(&web_app(), &bundle);
        let parent = work.path().join("sigs");
        std::fs::create_dir(&parent).unwrap();
        let out = parent.join("app.sig.json");
        let saved = work.path().join("sigs-kept");
        let swap_parent = parent.clone();
        let swap_bundle = bundle.clone();
        let swap_saved = saved.clone();
        set_before_signature_parent_swap(Some(Box::new(move || {
            std::fs::rename(&swap_parent, &swap_saved).unwrap();
            std::os::unix::fs::symlink(&swap_bundle, &swap_parent).unwrap();
        })));
        let error = sign_bundle(data.path(), &bundle, Some(&out)).unwrap_err();
        assert!(
            matches!(error, SignBundleError::SignatureInsideBundle),
            "{error}"
        );
        assert!(parent.symlink_metadata().unwrap().file_type().is_symlink());
        assert!(!bundle.join("app.sig.json").exists());
        assert!(!saved.join("app.sig.json").exists());
        assert!(std::fs::read_dir(&saved).unwrap().next().is_none());
        let body = function_source("write_signature_file");
        let checked = body
            .find("opened_parent_is_inside")
            .expect("the held directory is not checked");
        let swapped = body
            .find("run_before_signature_parent_swap")
            .expect("missing the swap point");
        let still = body
            .find("signature_parent_is_still")
            .expect("a swapped parent is not compared");
        let write = body
            .find("write_signature_file_unix")
            .expect("missing the write");
        assert!(
            checked < swapped && swapped < still && still < write,
            "the swap sits outside the check and the write: {body}"
        );
        let unix = function_source("write_signature_file_unix");
        assert!(
            !unix.contains("open_directory"),
            "the write opens its directory by path: {unix}"
        );
        assert!(unix.contains("renameat"), "{unix}");
    }

    #[test]
    fn sign_bundle_keeps_the_previous_signature_when_the_write_stops() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let folder = work.path().join("web-app");
        copy_tree(&web_app(), &folder);
        let out = work.path().join("explicit.sig.json");
        std::fs::write(&out, b"previous signature").unwrap();
        let _fault = FaultGuard::set(PublisherKeyFault::BeforeSignatureRename);
        let error = sign_bundle(data.path(), &folder, Some(&out)).unwrap_err();
        assert!(
            !matches!(error, SignBundleError::SignatureInsideBundle),
            "{error}"
        );
        assert_eq!(std::fs::read(&out).unwrap(), b"previous signature");
        let body = function_source("write_signature_file_unix");
        assert!(body.contains("renameat"), "{body}");
        assert!(body.contains("sync_all"), "{body}");
        assert!(!body.contains("fs::write"), "{body}");
    }

    #[test]
    fn concurrent_sign_bundle_writes_keep_a_whole_signature() {
        let first = signature_temp_name(std::ffi::OsStr::new("shared.sig.json")).unwrap();
        let second = signature_temp_name(std::ffi::OsStr::new("shared.sig.json")).unwrap();
        assert_ne!(first, second);
        let pid = std::process::id().to_string();
        assert!(
            first
                .as_bytes()
                .windows(pid.len())
                .any(|window| window == pid.as_bytes()),
            "the temp name has no process id: {first:?}"
        );
        let body = function_source("write_signature_file_unix");
        let open_at = body.find("open_at(").expect("missing open_at");
        let unlink = body.find("unlinkat").expect("missing unlinkat");
        assert!(
            unlink > open_at,
            "the temp name is removed before it is created: {body}"
        );
        assert!(body.contains("signature_temp_name"), "{body}");

        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let folder_a = work.path().join("web-app-a");
        let folder_b = work.path().join("web-app-b");
        copy_tree(&web_app(), &folder_a);
        copy_tree(&web_app(), &folder_b);
        let index = folder_b.join("browser").join("index.html");
        let mut text = std::fs::read_to_string(&index).unwrap();
        text.push_str("\n<!-- other bundle -->\n");
        std::fs::write(&index, text).unwrap();
        let out = work.path().join("shared.sig.json");
        let arrived = Arc::new(AtomicUsize::new(0));
        let scanned = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(std::sync::Mutex::new(Vec::<Vec<Vec<u8>>>::new()));
        let mut handles = Vec::new();
        for folder in [folder_a, folder_b] {
            let data = data.path().to_path_buf();
            let out = out.clone();
            let parent = work.path().to_path_buf();
            let arrived = Arc::clone(&arrived);
            let scanned = Arc::clone(&scanned);
            let seen = Arc::clone(&seen);
            handles.push(std::thread::spawn(move || {
                set_before_signature_rename(Some(Box::new(move || {
                    arrived.fetch_add(1, Ordering::SeqCst);
                    wait_for_count(&arrived, 2);
                    let mut bodies = Vec::new();
                    for entry in std::fs::read_dir(&parent).unwrap() {
                        let entry = entry.unwrap();
                        let name = entry.file_name();
                        let text = name.to_string_lossy();
                        if text.starts_with(".shared.sig.json.") && text.ends_with(".tmp") {
                            bodies.push(std::fs::read(entry.path()).unwrap());
                        }
                    }
                    assert_eq!(
                        bodies.len(),
                        2,
                        "concurrent signature writes shared one temp name"
                    );
                    assert!(bodies.iter().all(|body| !body.is_empty()));
                    assert_ne!(bodies[0], bodies[1]);
                    seen.lock().unwrap().push(bodies);
                    scanned.fetch_add(1, Ordering::SeqCst);
                    wait_for_count(&scanned, 2);
                })));
                let signed = sign_bundle(&data, &folder, Some(&out));
                set_before_signature_rename(None);
                signed
            }));
        }
        let signed: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap().unwrap())
            .collect();
        let raw = std::fs::read(&out).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 4);
        assert_eq!(value["signature"].as_str().unwrap().len(), 128);
        assert!(signed.iter().any(|item| item.cid == value["cid"]));
        assert!(seen
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .any(|body| body == &raw));
        assert_eq!(mode_of(&out), 0o644);
        let leftovers: Vec<_> = std::fs::read_dir(work.path())
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .map(|entry| entry.file_name())
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let cid: elastos_bundle_identity::LabCid = value["cid"].as_str().unwrap().parse().unwrap();
        crate::bundle_admission::check_bundle_signature(&out, &cid, &trust_publisher(data.path()))
            .expect("one whole signature remains after the concurrent writes");
    }

    fn wait_for_count(count: &AtomicUsize, goal: usize) {
        let started = Instant::now();
        while count.load(Ordering::SeqCst) < goal {
            if started.elapsed() >= Duration::from_secs(10) {
                panic!("the other signature write did not reach its temp file");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn keys_publisher_is_dispatched_once() {
        let main =
            std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/main.rs"))
                .unwrap();
        let start = main
            .find("Commands::Keys(keys_cmd)")
            .expect("missing keys dispatch");
        let rest = &main[start..];
        let end = rest
            .find("\n        Commands::")
            .expect("missing the command after keys");
        let arm = &rest[..end];
        assert!(arm.contains("trust_cmd::run_keys(keys_cmd)"), "{arm}");
        assert!(
            !arm.contains("KeysCommand::Publisher"),
            "keys publisher is dispatched twice: {arm}"
        );
        assert!(
            !arm.contains("print_publisher_key"),
            "keys publisher is dispatched twice: {arm}"
        );
    }
}
