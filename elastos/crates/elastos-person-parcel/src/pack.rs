//! The side of the old Home: write the list, and read a piece when it is asked for.

use std::fs::{File, Metadata, OpenOptions};
use std::io::{ErrorKind, Read as _, Seek as _, SeekFrom};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{bail, Context as _, Result};
use sha2::{Digest as _, Sha256};

use crate::list::{FileEntry, Folder, List, Place, PIECE_BYTES};
use crate::{digest, ParcelId, PlaceOf};

/// This file is being written, so what was read is not a file that ever was.
#[derive(Debug)]
pub struct Changing(pub String);

impl std::fmt::Display for Changing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} is being written right now", self.0)
    }
}

impl std::error::Error for Changing {}

/// Writes a [`List`] from folders on this computer.
pub struct Packer {
    list: List,
    /// While the person still uses the old Home, a file that is being written is
    /// left for the next round. In the last round it stops the packing.
    last: bool,
}

impl Packer {
    pub fn new(parcel: ParcelId, round: u32, last: bool) -> Self {
        Self {
            list: List::new(parcel, round),
            last,
        }
    }

    /// Adds everything in `folder`, under `prefix` in the list. A folder that is
    /// not there is empty. `stays` names what does not travel, by its path in the
    /// list. A link never travels: it would lead somewhere else on the new Home.
    pub fn add(
        &mut self,
        place: Place,
        prefix: &str,
        folder: &Path,
        stays: &dyn Fn(&str) -> bool,
    ) -> Result<()> {
        match std::fs::symlink_metadata(folder) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error).with_context(|| folder.display().to_string()),
            Ok(found) if !found.is_dir() => bail!("{} is not a folder", folder.display()),
            Ok(_) => {}
        }
        let mut left = vec![(folder.to_path_buf(), prefix.to_string())];
        while let Some((folder, path)) = left.pop() {
            let mut names = std::fs::read_dir(&folder)
                .and_then(|entries| entries.collect::<std::io::Result<Vec<_>>>())
                .with_context(|| folder.display().to_string())?;
            names.sort_by_key(std::fs::DirEntry::file_name);
            for entry in names {
                let name = entry.file_name();
                let Some(name) = name.to_str() else {
                    bail!("a name in {} is not text", folder.display());
                };
                let path = match path.as_str() {
                    "" => name.to_string(),
                    path => format!("{path}/{name}"),
                };
                if stays(&path) {
                    continue;
                }
                let kind = match entry.file_type() {
                    Err(error) if error.kind() == ErrorKind::NotFound => continue,
                    kind => kind?,
                };
                if kind.is_dir() {
                    self.list.folders.push(Folder {
                        place,
                        path: path.clone(),
                    });
                    left.push((entry.path(), path));
                } else if kind.is_file() {
                    self.add_file(place, path, &entry.path())?;
                } else {
                    self.list.stays.push(crate::Stays {
                        what: path,
                        why: "It is a link or a connection, not a file.".into(),
                    });
                }
            }
        }
        Ok(())
    }

    fn add_file(&mut self, place: Place, path: String, file: &Path) -> Result<()> {
        match entry(place, path, file) {
            Ok(Some(entry)) => self.list.files.push(entry),
            // It was removed since the folder was read.
            Ok(None) => {}
            Err(error) if error.is::<Changing>() && !self.last => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }

    /// The list, in one order whatever order the folders had.
    pub fn finish(mut self) -> List {
        self.list.folders.sort();
        self.list
            .files
            .sort_by(|a, b| (a.place, &a.path).cmp(&(b.place, &b.path)));
        self.list
    }

    pub fn list_mut(&mut self) -> &mut List {
        &mut self.list
    }
}

/// How often a file is read again when it changed under the reader.
const READS: usize = 3;

fn entry(place: Place, path: String, file: &Path) -> Result<Option<FileEntry>> {
    for _ in 0..READS {
        let Some(mut open) = open(file)? else {
            return Ok(None);
        };
        let before = open.metadata()?;
        let (whole, pieces, bytes) = read_digests(&mut open).with_context(|| path.clone())?;
        // The name can lead to a new file by now, so it is asked again.
        let Ok(after) = std::fs::symlink_metadata(file) else {
            continue;
        };
        if bytes == before.len()
            && same_file(&before, &after)
            && same_file(&before, &open.metadata()?)
        {
            return Ok(Some(FileEntry {
                place,
                path,
                bytes,
                modified: seconds(&before),
                digest: whole,
                pieces: if pieces.len() > 1 { pieces } else { Vec::new() },
            }));
        }
    }
    Err(Changing(path).into())
}

fn read_digests(file: &mut File) -> Result<(String, Vec<String>, u64)> {
    let mut whole = Sha256::new();
    let mut pieces = Vec::new();
    let mut bytes = 0u64;
    let mut buffer = vec![0u8; PIECE_BYTES];
    loop {
        let length = fill(file, &mut buffer)?;
        if length == 0 {
            break;
        }
        whole.update(&buffer[..length]);
        pieces.push(digest(&buffer[..length]));
        bytes += length as u64;
        if length < buffer.len() {
            break;
        }
    }
    Ok((hex::encode(whole.finalize()), pieces, bytes))
}

/// Reads until the buffer is full or the file ends.
pub(crate) fn fill(file: &mut File, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut length = 0;
    while length < buffer.len() {
        match file.read(&mut buffer[length..]) {
            Ok(0) => break,
            Ok(read) => length += read,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(length)
}

/// `None` when nothing is there. A link is never followed.
pub(crate) fn open(path: &Path) -> Result<Option<File>> {
    let mut options = OpenOptions::new();
    options.read(true);
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = match options.open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| path.display().to_string()),
    };
    if !file.metadata()?.is_file() {
        bail!("{} is not a file", path.display());
    }
    Ok(Some(file))
}

fn same_file(a: &Metadata, b: &Metadata) -> bool {
    (
        a.dev(),
        a.ino(),
        a.len(),
        a.mtime(),
        a.mtime_nsec(),
        a.ctime(),
        a.ctime_nsec(),
    ) == (
        b.dev(),
        b.ino(),
        b.len(),
        b.mtime(),
        b.mtime_nsec(),
        b.ctime(),
        b.ctime_nsec(),
    )
}

fn seconds(metadata: &Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |time| time.as_secs())
}

/// Piece `index` of `file`, as the list has it. `None` when the file is another
/// one by now: the next round of the move has the new one.
pub fn piece_of(file: &FileEntry, index: u64, at: PlaceOf<'_>) -> Result<Option<Vec<u8>>> {
    let expected = file
        .piece_digest(index)
        .context("this file has no such piece")?;
    let Some(mut open) = open(&at(file.place, &file.path)?)? else {
        return Ok(None);
    };
    open.seek(SeekFrom::Start(index * PIECE_BYTES as u64))?;
    let mut piece = vec![0u8; file.piece_bytes(index)];
    let length = fill(&mut open, &mut piece)?;
    Ok((length == piece.len() && digest(&piece) == expected).then_some(piece))
}

/// What is different on this computer from what `list` says, by place and path:
/// files that changed, are new, or are gone. Every file is read in full.
/// `folders` are the ones that the list was made from.
pub fn changed_since(
    list: &List,
    folders: &[(Place, String, PathBuf)],
    stays: &dyn Fn(Place, &str) -> bool,
) -> Result<Vec<(Place, String)>> {
    let mut now = Packer::new(list.parcel.clone(), list.round, true);
    for (place, prefix, folder) in folders {
        now.add(*place, prefix, folder, &|path| stays(*place, path))?;
    }
    let now = now.finish();
    let named = |list: &List| {
        list.files
            .iter()
            .filter(|file| folders.iter().any(|(place, ..)| *place == file.place))
            .map(|file| ((file.place, file.path.clone()), file.digest.clone()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let (then, now) = (named(list), named(&now));
    let mut changed: Vec<_> = then
        .iter()
        .filter(|(name, digest)| now.get(*name) != Some(*digest))
        .chain(now.iter().filter(|(name, _)| !then.contains_key(*name)))
        .map(|(name, _)| name.clone())
        .collect();
    changed.sort();
    Ok(changed)
}
