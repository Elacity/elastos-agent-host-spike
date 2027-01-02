//! The last step on the new Home: everything goes to its place.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::ErrorKind;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{ensure, Context as _, Result};

use crate::list::{FileEntry, List, Place};
use crate::pack::open;
use crate::store::{make_folder, whole_digest, Store};

/// Where a Home keeps `path` of a place.
pub type PlaceOf<'a> = &'a dyn Fn(Place, &str) -> Result<PathBuf>;

/// This computer takes the names of two different files for one.
#[derive(Debug)]
pub struct SameName(pub String);

impl std::fmt::Display for SameName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "This computer cannot keep {:?} beside another file with nearly the same name. Rename it on your old Home.",
            self.0
        )
    }
}

impl std::error::Error for SameName {}

/// Puts every file of `list` into its place, with the time it had. A run that
/// was stopped is run again: what lies in its place already is compared and
/// stays. A file that is there and is another one is never written over.
/// A list with one place outside `home` changes nothing on this computer.
/// At the end every file was read back from its place, and is on the disk with
/// each folder above it inside `home`. Only then the store lets go of its files.
pub fn place(store: &Store, list: &List, home: &Path, at: PlaceOf<'_>) -> Result<()> {
    let mut left: BTreeMap<&str, usize> = BTreeMap::new();
    for file in &list.files {
        *left.entry(&file.digest).or_default() += 1;
    }
    let mut folders = BTreeSet::new();
    for folder in &list.folders {
        folders.insert(at(folder.place, &folder.path)?);
    }
    let mut targets = Vec::new();
    for file in &list.files {
        let target = at(file.place, &file.path)?;
        let folder = target.file_name().and(target.parent());
        folders.insert(folder.context("a file has no folder")?.to_path_buf());
        targets.push((file, target));
    }
    let names = inside(home, &folders)?;
    for folder in &folders {
        make_folder(folder)?;
    }
    for (file, target) in &targets {
        let more = left.get_mut(file.digest.as_str()).expect("counted above");
        *more -= 1;
        if is_there(file, target)? {
            continue;
        }
        let whole = store.whole(&file.digest);
        // What a stop left can be the file in the place before this one.
        let second = format!("{}.copy", file.digest);
        store.remove(&second)?;
        let ready = if *more == 0 { Ok(whole) } else { copy(&whole) };
        ready
            .and_then(|ready| name_new(&ready, target))
            .with_context(|| format!("{} did not get its place", file.path))?;
        store.remove(&second)?;
        let time = UNIX_EPOCH + Duration::from_secs(file.modified);
        if let Some(placed) = open(target)? {
            // The time is a comfort and not a part of the file.
            let _ = placed.set_modified(time);
        }
    }
    // The name of a new folder is in the one above it.
    for folder in names {
        File::open(folder)
            .and_then(|folder| folder.sync_all())
            .with_context(|| folder.display().to_string())?;
    }
    for (file, target) in &targets {
        if !is_there(file, target)? {
            anyhow::bail!("{} is not in its place", file.path);
        }
    }
    // Only now: a power cut before this could take the new name and leave none.
    for digest in left.keys() {
        store.remove(&format!("{digest}.copy"))?;
        store.remove(digest)?;
    }
    Ok(())
}

/// These folders and each one above them as far as `home`. It is an error when
/// one lies outside `home`, or when a link on the way could lead there.
fn inside<'a>(home: &Path, folders: &'a BTreeSet<PathBuf>) -> Result<BTreeSet<&'a Path>> {
    let mut names = BTreeSet::new();
    for folder in folders {
        let plain = |below: &Path| {
            let mut names = below.components();
            names.all(|name| matches!(name, Component::Normal(_)))
        };
        ensure!(
            folder.strip_prefix(home).is_ok_and(plain),
            "{} is outside this Home",
            folder.display()
        );
        names.extend(
            folder
                .ancestors()
                .take_while(|above| above.starts_with(home)),
        );
    }
    for name in names.iter().filter(|name| **name != home) {
        match std::fs::symlink_metadata(name) {
            Ok(found) => ensure!(found.is_dir(), "{} is not a folder", name.display()),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| name.display().to_string()),
        }
    }
    Ok(names)
}

/// Whether `target` is this file already. Another file there is an error.
fn is_there(file: &FileEntry, target: &Path) -> Result<bool> {
    let Some(mut open) = open(target)? else {
        return Ok(false);
    };
    let (digest, bytes) = whole_digest(&mut open)?;
    if digest == file.digest && bytes == file.bytes {
        return Ok(true);
    }
    Err(SameName(file.path.clone()).into())
}

/// Gives a file its name unless something has that name. It keeps the first one.
fn name_new(from: &Path, to: &Path) -> Result<()> {
    match std::fs::hard_link(from, to) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Err(error.into()),
        // A disk without second names. `is_there` found nothing a moment ago, and
        // the folder belongs to this move alone.
        Err(_) => Ok(std::fs::rename(from, to)?),
    }
}

/// A second file with the same content, beside the first. It gets its place
/// only when it is whole, so a stop leaves no half file there.
fn copy(whole: &Path) -> Result<PathBuf> {
    let mut source = open(whole)?.context("a file of the move is gone")?;
    let second = whole.with_extension("copy");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    let mut target = options.open(&second)?;
    std::io::copy(&mut source, &mut target)?;
    target.sync_all()?;
    Ok(second)
}
