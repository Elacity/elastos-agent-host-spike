//! The disk with a person's sign-ins to websites, under the lock of Home.
//!
//! Linux inside Browser's machine reads and writes the disk with dm-crypt. Home
//! gives it the key at each start and never writes that key down. Here Home
//! makes a new disk, and exchanges one from before for a sealed copy, in the
//! format that dm-crypt has: AES-256-XTS, sector by sector, after a first MiB
//! that holds a mark, a random salt and a check value.
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use aes_gcm::aes::cipher::{BlockEncrypt, KeyInit};
use aes_gcm::aes::{Aes256, Block};
use anyhow::{ensure, Context, Result};
use elastos_common::browser_protocol::BrowserLaunchRefusal;
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroizing;

use super::{open_at, ProfileResetError, ProfileResetGuard, DISK_LEAF};
use crate::auth_state_files::{home_key, home_mutex, HomeMutexes};
use crate::home_key_custody::{HomeKeyVault, HomeLockedError, Key};
use crate::home_secrets::{self as secrets, BROWSER_DISK, BROWSER_WAITS};
use crate::key_keeper::Keeper;

const SECTOR: usize = 512;
/// Where the disk of the machine begins in the file.
const FRONT: u64 = 1 << 20;
/// The machine reads the mark here too (stage-browser-vm-target.sh).
const MARK_AT: u64 = 4096;
const MARK: &[u8] = b"ELASTOS_BROWSER_PROFILE_SEALED_V1";
const SALT: usize = 32;
const HEADER: usize = MARK.len() + 2 * SALT;
/// The one-time mark of a disk that has no file system yet.
const NEW: &str = "ELASTOS_BROWSER_PROFILE_NEW_V1:";
const COPY_LEAF: &std::ffi::CStr = c"profile.ext4.sealing";
/// What stays free beside a second copy of a disk.
const SPARE: u64 = 64 << 20;
const CHUNK: usize = 4 << 20;
const EMPTY: usize = 64 << 10;

/// The person can act on these. Everything else is a fault of the disk.
pub(crate) const NEEDS_UPDATE: &str = say!("server.browsers_engine_is_older_than_this_home_and");
pub(crate) const OTHER_LOCK: &str = say!("server.the_website_sign_ins_of_this_browser_are");
pub(crate) const STILL_OPEN: &str = say!("server.browser_is_still_open_close_all_its_windows");

/// One disk of a Home is exchanged at a time, and an opening Browser waits.
static WORK: HomeMutexes = OnceLock::new();

/// The key as dm-crypt takes it: 64 bytes in hex.
pub(crate) type DiskKey = Zeroizing<String>;

struct Keys {
    disk: Zeroizing<[u8; 64]>,
    check: [u8; SALT],
}

/// Who makes the keys of a disk from its salt: this program, or the one that keeps
/// the keys of this Home. That one gives the key of one disk and never the root of all.
enum Root {
    Here(Key),
    /// With the headers and keys that it gave ahead, for disks that are still to be
    /// sealed. After a lock it gives none, and a disk may not stay readable then.
    Kept(Arc<Keeper>, Mutex<Vec<NewDisk>>),
}

type NewDisk = ([u8; HEADER], Zeroizing<[u8; 64]>);

impl Root {
    /// None while this Home has no passphrase. A closed Home is an error.
    fn of(data_dir: &Path) -> Result<Option<Self>> {
        match secrets::keeper_of(data_dir) {
            Some(keeper) => {
                Ok(secrets::covers(data_dir)?.then(|| Self::Kept(keeper, Mutex::default())))
            }
            None => Ok(secrets::own_key(data_dir, BROWSER_DISK)?.map(Self::Here)),
        }
    }

    fn keys(&self, salt: &[u8; SALT]) -> Result<Keys> {
        match self {
            Self::Here(home) => Ok(keys(home, salt)),
            Self::Kept(keeper, _) => {
                let bytes = keeper.disk_key(*salt)?;
                ensure!(bytes.len() == 64 + SALT, "the disk key has another length");
                let (mut disk, mut check) = (Zeroizing::new([0; 64]), [0; SALT]);
                disk.copy_from_slice(&bytes[..64]);
                check.copy_from_slice(&bytes[64..]);
                Ok(Keys { disk, check })
            }
        }
    }
}

impl Root {
    /// As many new headers as disks wait here. Home is open, so the keeper gives them.
    fn ahead(&self, disks: usize) -> Result<()> {
        let Self::Kept(_, ready) = self else {
            return Ok(());
        };
        while ready
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len()
            < disks
        {
            let one = made_header(self)?;
            ready
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(one);
        }
        Ok(())
    }
}

/// The same as bytes, for the program that asks the one with the keys.
pub(crate) fn key_bytes(home: &Key, salt: &[u8; SALT]) -> Zeroizing<Vec<u8>> {
    let keys = keys(home, salt);
    Zeroizing::new([&keys.disk[..], &keys.check[..]].concat())
}

fn keys(home: &Key, salt: &[u8; SALT]) -> Keys {
    let from = Hkdf::<Sha256>::new(Some(salt), &home[..]);
    let (mut disk, mut check) = (Zeroizing::new([0; 64]), [0; SALT]);
    from.expand(b"dm-crypt aes-xts-plain64", &mut disk[..])
        .expect("64 bytes");
    from.expand(b"check", &mut check).expect("32 bytes");
    Keys { disk, check }
}

enum Disk {
    /// Nothing is on it that a person saved.
    New,
    Readable,
    Sealed([u8; HEADER]),
}

fn look(file: &File) -> Result<Disk> {
    let mut header = [0; HEADER];
    let length = file.metadata()?.len();
    if length >= FRONT {
        file.read_exact_at(&mut header, MARK_AT)?;
        if header.starts_with(MARK) {
            return Ok(Disk::Sealed(header));
        }
    }
    let mut begin = vec![0; NEW.len().min(length as usize)];
    file.read_exact_at(&mut begin, 0)?;
    // The machine clears this mark before it makes the file system.
    Ok(match begin == NEW.as_bytes() {
        true => Disk::New,
        false => Disk::Readable,
    })
}

fn key_of(home: &Root, header: &[u8; HEADER]) -> Result<DiskKey> {
    let (salt, check) = header[MARK.len()..].split_at(SALT);
    let keys = home.keys(salt.try_into().expect("32 bytes"))?;
    let same: bool = subtle::ConstantTimeEq::ct_eq(&keys.check[..], check).into();
    ensure!(same, OTHER_LOCK);
    Ok(Zeroizing::new(hex::encode(&keys.disk[..])))
}

fn new_header(home: &Root) -> Result<NewDisk> {
    if let Root::Kept(_, ready) = home {
        let given = ready
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .pop();
        if let Some(given) = given {
            return Ok(given);
        }
    }
    made_header(home)
}

/// A header with a salt of its own, and the key that belongs to it.
fn made_header(home: &Root) -> Result<NewDisk> {
    let salt: [u8; SALT] = rand::random();
    let keys = home.keys(&salt)?;
    let mut header = [0; HEADER];
    header[..MARK.len()].copy_from_slice(MARK);
    header[MARK.len()..][..SALT].copy_from_slice(&salt);
    header[MARK.len() + SALT..].copy_from_slice(&keys.check);
    Ok((header, keys.disk))
}

/// AES-256-XTS as dm-crypt's `aes-xts-plain64` does it.
struct Xts {
    data: Aes256,
    tweak: Aes256,
}

impl Xts {
    fn new(key: &[u8; 64]) -> Self {
        Self {
            data: Aes256::new_from_slice(&key[..32]).expect("32 bytes"),
            tweak: Aes256::new_from_slice(&key[32..]).expect("32 bytes"),
        }
    }

    /// `bytes` are whole sectors, the first of them with this number.
    fn seal(&self, first: u64, bytes: &mut [u8]) {
        let mut blocks = [Block::default(); SECTOR / 16];
        let mut tweaks = [0u128; SECTOR / 16];
        for (sector, bytes) in (first..).zip(bytes.chunks_exact_mut(SECTOR)) {
            let mut begin = Block::from(u128::from(sector).to_le_bytes());
            self.tweak.encrypt_block(&mut begin);
            let mut tweak = u128::from_le_bytes(begin.into());
            for next in &mut tweaks {
                *next = tweak;
                // Twice as much in the field of XTS.
                tweak = (tweak << 1) ^ if tweak >> 127 == 1 { 0x87 } else { 0 };
            }
            let mix = |part: &[u8], tweak: u128| {
                let part = u128::from_le_bytes(part.try_into().expect("16 bytes"));
                (part ^ tweak).to_le_bytes()
            };
            for ((block, part), tweak) in blocks.iter_mut().zip(bytes.chunks(16)).zip(tweaks) {
                *block = mix(part, tweak).into();
            }
            self.data.encrypt_blocks(&mut blocks);
            for ((block, part), tweak) in blocks.iter().zip(bytes.chunks_mut(16)).zip(tweaks) {
                part.copy_from_slice(&mix(block, tweak));
            }
        }
    }
}

/// Reads `length` bytes from the start of `old`, and hands each piece on with
/// its place, several at once on a computer that has the processors.
fn in_pieces(
    old: &File,
    length: u64,
    work: impl Fn(u64, &mut [u8]) -> std::io::Result<()> + Sync,
) -> Result<()> {
    let hands = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let mut buffers = vec![Zeroizing::new(vec![0u8; CHUNK]); hands];
    let mut at = 0;
    while at < length {
        std::thread::scope(|scope| {
            let mut running = Vec::new();
            for buffer in &mut buffers {
                let part = length.saturating_sub(at).min(CHUNK as u64) as usize;
                let (from, work) = (at, &work);
                running.push(scope.spawn(move || {
                    old.read_exact_at(&mut buffer[..part], from)?;
                    work(from, &mut buffer[..part])
                }));
                at += part as u64;
            }
            running.into_iter().try_for_each(|done| {
                done.join()
                    .unwrap_or_else(|_| Err(std::io::Error::other("a thread ended early")))
            })
        })?;
    }
    Ok(())
}

impl ProfileResetGuard {
    fn new_file(&self) -> Result<File> {
        self.drop_copy()?;
        let flags = libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW;
        let flags = flags | libc::O_CLOEXEC;
        Ok(open_at(&self.profile_directory, COPY_LEAF, flags, 0o600)?)
    }

    /// A copy that a stop left half done.
    pub(super) fn drop_copy(&self) -> Result<()> {
        use std::os::fd::AsRawFd;
        // SAFETY: the folder is open and the name is a NUL-terminated literal.
        if unsafe { libc::unlinkat(self.profile_directory.as_raw_fd(), COPY_LEAF.as_ptr(), 0) } != 0
        {
            let error = std::io::Error::last_os_error();
            ensure!(error.kind() == std::io::ErrorKind::NotFound, error);
        }
        Ok(())
    }

    /// The finished copy gets the disk's name. This is the moment it counts.
    fn publish(&self, copy: &File) -> Result<()> {
        use std::os::fd::AsRawFd;
        copy.sync_all()?;
        self.validate_directory_binding()?;
        #[cfg(test)]
        crate::auth::archive_custody::stop::here("disk copied");
        let folder = self.profile_directory.as_raw_fd();
        // SAFETY: both names are NUL-terminated literals inside the open folder.
        let renamed =
            unsafe { libc::renameat(folder, COPY_LEAF.as_ptr(), folder, DISK_LEAF.as_ptr()) };
        ensure!(renamed == 0, std::io::Error::last_os_error());
        self.profile_directory.sync_all()?;
        #[cfg(test)]
        crate::auth::archive_custody::stop::here("disk exchanged");
        Ok(())
    }

    /// A disk of `size` bytes that the machine gives its file system. The mark
    /// in front is what lets it, once.
    fn make(&self, home: &Root, profile_key: &str, size: u64) -> Result<DiskKey> {
        let (header, key) = new_header(home)?;
        let file = self.new_file()?;
        file.set_len(FRONT + size)?;
        file.write_all_at(format!("{NEW}{profile_key}").as_bytes(), 0)?;
        file.write_all_at(&header, MARK_AT)?;
        self.publish(&file)?;
        Ok(Zeroizing::new(hex::encode(&key[..])))
    }

    /// The same disk, sealed, in the place of the readable one. A lock of Home
    /// does not end this: the disk would stay readable then.
    fn exchange(&self, home: &Root, old: &File) -> Result<DiskKey> {
        let length = old.metadata()?.len();
        ensure!(
            length % SECTOR as u64 == 0,
            "the Browser disk has no whole number of sectors"
        );
        let needed = length + FRONT + SPARE;
        // Known to be too little: nothing is begun. Unknown: the copy will tell.
        if let Ok((_, free)) = crate::install_transaction::volume_space(&self.data_dir) {
            let available_bytes = u64::try_from(free).unwrap_or(u64::MAX);
            if available_bytes < needed {
                let refusal = BrowserLaunchRefusal::InsufficientFreeSpace {
                    required_bytes: needed,
                    available_bytes,
                };
                return Err(NoRoom(refusal).into());
            }
        }
        let (header, key) = new_header(home)?;
        let copied = (|| {
            let copy = self.new_file()?;
            copy.set_len(FRONT + length)?;
            copy.write_all_at(&header, MARK_AT)?;
            let xts = Xts::new(&key);
            in_pieces(old, length, |at, bytes| {
                xts.seal(at / SECTOR as u64, bytes);
                copy.write_all_at(bytes, FRONT + at)
            })?;
            copy.sync_all()?;
            // Only a copy that is right takes the place of the only disk.
            in_pieces(old, length, |at, bytes| {
                xts.seal(at / SECTOR as u64, bytes);
                let mut written = Zeroizing::new(vec![0; bytes.len()]);
                copy.read_exact_at(&mut written, FRONT + at)?;
                match *written == *bytes {
                    true => Ok(()),
                    false => Err(std::io::Error::other("the sealed copy differs")),
                }
            })?;
            self.publish(&copy)
        })();
        if let Err(error) = copied {
            let _ = self.drop_copy();
            return Err(error);
        }
        wipe(old, length);
        Ok(Zeroizing::new(hex::encode(&key[..])))
    }
}

/// Overwrites what the old disk held. It has no name any more, so it goes with
/// this program in any case.
fn wipe(old: &File, length: u64) {
    let wiped = in_pieces(old, length, |at, bytes| {
        // An empty part may use no room, and there is nothing in it.
        let parts = (at..).step_by(EMPTY).zip(bytes.chunks_mut(EMPTY));
        for (at, part) in parts.filter(|(_, part)| part.iter().any(|byte| *byte != 0)) {
            part.fill(0);
            old.write_all_at(part, at)?;
        }
        Ok(())
    });
    if let Err(error) = wiped.and_then(|()| Ok(old.sync_all()?)) {
        tracing::warn!(%error, "the bytes of a Browser disk that is sealed now were not overwritten");
    }
}

#[derive(Debug)]
pub(crate) struct NoRoom(pub(crate) BrowserLaunchRefusal);

impl std::fmt::Display for NoRoom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("there is too little free space to seal the Browser disk")
    }
}
impl std::error::Error for NoRoom {}

/// The size that Browser's engine gives a disk, by the same setting.
fn new_size() -> Result<u64> {
    const NAME: &str = "ELASTOS_BROWSER_VM_PROFILE_DISK_MIB";
    let set = std::env::var(NAME).ok().filter(|value| !value.is_empty());
    let mib = set.map_or(Ok(2048), |value| value.parse::<u64>())?;
    ensure!((128..=65536).contains(&mib), "{NAME} must be 128..65536");
    Ok(mib << 20)
}

fn open_disk(guard: &ProfileResetGuard) -> Result<Option<File>> {
    if guard.disk_identity.is_none() {
        return Ok(None);
    }
    let flags = libc::O_RDWR | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
    let disk = open_at(&guard.profile_directory, DISK_LEAF, flags, 0)?;
    let found = super::validate_opened_identity(&disk, &guard.profile_directory, DISK_LEAF)?;
    ensure!(
        Some(found) == guard.disk_identity,
        "the Browser disk changed"
    );
    Ok(Some(disk))
}

/// The key for this person's disk when Browser opens. None while Home has no
/// passphrase. A disk from before is exchanged first, and a missing one is made,
/// so in a Home with a passphrase no website sign-in is ever written readable.
pub(crate) fn key_for_launch(
    data_dir: &Path,
    disk_path: &Path,
    profile_key: &str,
) -> Result<Option<DiskKey>> {
    let Some(home) = Root::of(data_dir)? else {
        let sealed = match File::open(disk_path) {
            Ok(disk) => matches!(look(&disk)?, Disk::Sealed(_)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        ensure!(!sealed, OTHER_LOCK);
        return Ok(None);
    };
    ensure!(engine_opens_sealed_disks(data_dir)?, NEEDS_UPDATE);
    let _work = home_mutex(&WORK, data_dir)
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let guard = match ProfileResetGuard::acquire(data_dir.to_owned(), disk_path.to_owned()) {
        Ok(guard) => guard,
        // A machine of this person runs, so the disk is as this Home left it.
        Err(ProfileResetError::Busy) => {
            return match look(&File::open(disk_path)?)? {
                Disk::Sealed(header) => key_of(&home, &header).map(Some),
                Disk::New | Disk::Readable => anyhow::bail!(STILL_OPEN),
            };
        }
        Err(error) => return Err(error.into()),
    };
    let disk = open_disk(&guard)?;
    let key = match disk.as_ref().map(look).transpose()? {
        Some(Disk::Sealed(header)) => key_of(&home, &header)?,
        Some(Disk::Readable) => {
            let old = disk.as_ref().context("the Browser disk is missing")?;
            let key = guard.exchange(&home, old)?;
            if !any_readable(data_dir) {
                secrets::note(data_dir, BROWSER_WAITS, false);
            }
            key
        }
        Some(Disk::New) | None => guard.make(&home, profile_key, new_size()?)?,
    };
    // Home can have been locked meanwhile. Then the disk is sealed, and Browser stays closed.
    ensure!(still_open(data_dir), HomeLockedError);
    Ok(Some(key))
}

fn still_open(data_dir: &Path) -> bool {
    HomeKeyVault::is_unlocked(&crate::api::gateway::home_launch_auth_data_dir(data_dir))
}

/// What the installed image of Browser's machine says about itself. A Home that
/// has no image does not open these disks, or gets the image of its own version.
fn engine_opens_sealed_disks(data_dir: &Path) -> Result<bool> {
    let receipt = data_dir.join("browser-vm/browser-vm-rootfs-manifest.json");
    let receipt: serde_json::Value = match fs::read(receipt) {
        Ok(bytes) => serde_json::from_slice(&bytes).context("the Browser image receipt")?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error).context("the Browser image receipt"),
    };
    Ok(receipt["preflight"]["manifest"]["sealed_profile_disk"] == "dm-crypt/v1")
}

/// Every person's disk in this Home. Links are not followed. A folder that cannot
/// be read is an error: nobody knows then what is in it.
fn disks(data_dir: &Path) -> Result<Vec<PathBuf>> {
    let there = |path: &Path| match fs::symlink_metadata(path) {
        Ok(found) => Ok(Some(found)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };
    let mut places = vec![data_dir.join("Users")];
    let beside = elastos_runtime::provider::browser_disks(data_dir);
    if !places.contains(&beside) {
        places.push(beside);
    }
    let mut found = Vec::new();
    for place in places {
        if there(&place)?.is_none() {
            continue;
        }
        for person in fs::read_dir(place)? {
            let person = person?;
            if !person.file_type()?.is_dir() {
                continue;
            }
            let folder = person.path().join("BrowserProfiles");
            let disk = folder.join("default/profile.ext4");
            if there(&folder)?.is_some_and(|folder| folder.is_dir()) && there(&disk)?.is_some() {
                found.push(disk);
            }
        }
    }
    Ok(found)
}

/// `false` when the disk is in use and has to wait.
fn seal(data_dir: &Path, disk_path: &Path, home: &Root) -> Result<bool> {
    let _work = home_mutex(&WORK, data_dir)
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    // Without the lease, so that nobody who opens Browser finds it taken.
    if !matches!(look(&File::open(disk_path)?)?, Disk::Readable) {
        return Ok(true);
    }
    ensure!(engine_opens_sealed_disks(data_dir)?, NEEDS_UPDATE);
    let guard = match ProfileResetGuard::acquire(data_dir.to_owned(), disk_path.to_owned()) {
        Ok(guard) => guard,
        Err(ProfileResetError::Busy) => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    let Some(disk) = open_disk(&guard)? else {
        return Ok(true);
    };
    if matches!(look(&disk)?, Disk::Readable) {
        guard.exchange(home, &disk)?;
    }
    Ok(true)
}

/// One look at all disks. `false` while one of them is in use.
fn seal_disks(data_dir: &Path, home: &Root) -> Result<bool> {
    let (mut done, mut failed) = (true, None);
    for disk in disks(data_dir)? {
        match seal(data_dir, &disk, home) {
            Ok(sealed) => done &= sealed,
            Err(error) => failed = Some(error),
        }
    }
    match failed {
        Some(error) => Err(error),
        None => Ok(done),
    }
}

/// How many disks are not sealed. `None`: that cannot be told.
fn readable_disks(data_dir: &Path) -> Option<usize> {
    let readable = |disk: &&PathBuf| {
        let looked = File::open(disk).map_err(anyhow::Error::from);
        // What cannot be read is not known to be sealed.
        !matches!(
            looked.and_then(|file| look(&file)),
            Ok(Disk::Sealed(_) | Disk::New)
        )
    };
    let disks = disks(data_dir).ok()?;
    Some(disks.iter().filter(readable).count())
}

fn any_readable(data_dir: &Path) -> bool {
    readable_disks(data_dir) != Some(0)
}

/// Homes with a thread that puts their disks under the lock.
static SEALING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn sealing() -> std::sync::MutexGuard<'static, Vec<PathBuf>> {
    SEALING.lock().unwrap_or_else(|error| error.into_inner())
}

/// True while disks of this Home go under the lock, also after Home was locked.
pub(crate) fn goes_on(data_dir: &Path) -> bool {
    sealing().contains(&home_key(data_dir))
}

/// Seconds between two looks of an open Home: while a disk is in use, and after
/// a failure. A person may have made room by then.
const IN_USE: u32 = 5;
const FAILED: u32 = 600;
/// So many seconds a locked Home waits for Browser to let go of a disk.
const LET_GO: u32 = 120;

/// Home was opened. Disks from before go under its lock beside everything else
/// that happens; one that is in use waits until Browser closes. A lock closes
/// Browser and ends the waiting, but not the work: what was readable then is
/// sealed first. Until that this thread keeps the key of these disks and no
/// other key. Home says what is readable for as long as it is.
pub(crate) fn seal_disks_while_open(data_dir: &Path) {
    let readable = any_readable(data_dir);
    secrets::note(data_dir, BROWSER_WAITS, readable);
    if !readable {
        return;
    }
    let warn = |error: anyhow::Error| {
        tracing::warn!("a Browser disk is not under the lock yet: {error:#}");
    };
    let home = match Root::of(data_dir) {
        Ok(Some(home)) => home,
        Ok(None) => return,
        Err(error) => return warn(error),
    };
    // The thread of an earlier unlock sees that Home is open again and goes on.
    if goes_on(data_dir) {
        return;
    }
    let dir = data_dir.to_owned();
    let prepare = move |home: &Root, dir: &Path| {
        if let Err(error) = home.ahead(readable_disks(dir).unwrap_or(1)) {
            warn(error);
        }
    };
    // The keeper answers in its own time. Nobody who asks for this list waits for that.
    prepare(&home, &dir);
    let work = move || {
        let (mut pause, mut locked) = (0, 0);
        loop {
            match still_open(&dir) {
                true => locked = 0,
                false => locked += 1,
            }
            if locked == 0 && pause > 0 {
                pause -= 1;
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
            let (over, next) = match seal_disks(&dir, &home) {
                Ok(true) => (true, IN_USE),
                Ok(false) => (locked > LET_GO, IN_USE),
                Err(error) => {
                    warn(error);
                    (locked > 0, FAILED)
                }
            };
            pause = next;
            if over && leaves(&dir) {
                return;
            }
            // What was given ahead can be used up by a disk that was not sealed.
            if locked == 0 {
                prepare(&home, &dir);
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    };
    let mut homes = sealing();
    // Another unlock may have started the thread meanwhile.
    if homes.contains(&home_key(data_dir)) {
        return;
    }
    let started = std::thread::Builder::new().name("browser-disk-lock".into());
    match started.spawn(work) {
        Ok(_) => homes.push(home_key(data_dir)),
        Err(error) => warn(error.into()),
    }
}

/// The thread has nothing more to do. One step with the look at the lock, so an
/// unlock at this moment finds the thread at work, or starts another one.
fn leaves(data_dir: &Path) -> bool {
    let mut homes = sealing();
    let readable = any_readable(data_dir);
    if readable && still_open(data_dir) {
        return false;
    }
    secrets::note(data_dir, BROWSER_WAITS, readable);
    homes.retain(|home| *home != home_key(data_dir));
    true
}

#[cfg(all(test, feature = "passphrase-unlock"))]
mod tests;
