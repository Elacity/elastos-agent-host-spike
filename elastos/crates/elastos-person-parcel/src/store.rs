//! The side of the new Home: keep what arrived, and know what is missing.
//!
//! `files/<digest>` is a whole file that was compared with its digest.
//! `files/<digest>.part` is the beginning of one, in whole pieces, each compared
//! when it came. So the next start goes on where the last one stopped, and a
//! file that two rounds of a move share is fetched once.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context as _, Result};
use elastos_common::owned_removal::remove_owned;
use sha2::{Digest as _, Sha256};

use crate::list::{FileEntry, List, PIECE_BYTES};
use crate::pack::{fill, open};
use crate::{digest, is_digest};

const FILES: &str = "files";

/// These bytes are not the piece that the list names.
#[derive(Debug)]
pub struct NotThePiece;

impl std::fmt::Display for NotThePiece {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a piece is not the one that the list names")
    }
}

impl std::error::Error for NotThePiece {}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// `dir` belongs to this move alone.
    pub fn open(dir: &Path) -> Result<Self> {
        make_folder(&dir.join(FILES))?;
        Ok(Self {
            dir: dir.to_path_buf(),
        })
    }

    /// Where a whole file lies.
    pub fn whole(&self, digest: &str) -> PathBuf {
        self.dir.join(FILES).join(digest)
    }

    fn part(&self, digest: &str) -> PathBuf {
        self.dir.join(FILES).join(format!("{digest}.part"))
    }

    pub fn has(&self, file: &FileEntry) -> bool {
        std::fs::symlink_metadata(self.whole(&file.digest))
            .is_ok_and(|found| found.is_file() && found.len() == file.bytes)
    }

    /// The files that are not here yet, each content once.
    pub fn missing<'a>(&self, list: &'a List) -> Vec<&'a FileEntry> {
        let mut seen = BTreeSet::new();
        list.files
            .iter()
            .filter(|file| seen.insert(&file.digest) && !self.has(file))
            .collect()
    }

    /// Whether every file of this list is here, and stays here after a power
    /// cut. A stop between the name of a file and its folder leaves a file that
    /// looks whole, and nobody puts it a second time.
    pub fn all_here(&self, list: &List) -> Result<bool> {
        if !self.missing(list).is_empty() {
            return Ok(false);
        }
        elastos_common::durable_file::confirm(&self.dir, &self.whole("any"))?;
        Ok(true)
    }

    /// How many bytes of this list are here, and how many it has. A content that
    /// is in the list twice travels once and counts once.
    pub fn progress(&self, list: &List) -> (u64, u64) {
        let mut seen = BTreeSet::new();
        let mut here = 0;
        let mut all = 0;
        for file in list.files.iter().filter(|file| seen.insert(&file.digest)) {
            all += file.bytes;
            here += if self.has(file) {
                file.bytes
            } else {
                self.next_piece(file) * PIECE_BYTES as u64
            };
        }
        (here, all)
    }

    /// Retry a partial piece. Even a full last piece still needs the whole
    /// file check and rename if a stop left it in the part file.
    pub fn next_piece(&self, file: &FileEntry) -> u64 {
        std::fs::symlink_metadata(self.part(&file.digest)).map_or(0, |part| {
            (part.len() / PIECE_BYTES as u64).min(file.piece_count().saturating_sub(1))
        })
    }

    /// Adds the next piece. After the last one the whole file is compared with
    /// its digest, saved to the disk and given its name. `true` means that the
    /// file is complete.
    pub fn put(&self, file: &FileEntry, index: u64, piece: &[u8]) -> Result<bool> {
        ensure!(is_digest(&file.digest), "a file has no digest");
        ensure!(index == self.next_piece(file), "a piece came out of order");
        if piece.len() != file.piece_bytes(index)
            || file.piece_digest(index) != Some(digest(piece).as_str())
        {
            return Err(NotThePiece.into());
        }
        let path = self.part(&file.digest);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        let mut part = options
            .open(&path)
            .with_context(|| path.display().to_string())?;
        let from = index * PIECE_BYTES as u64;
        part.set_len(from)?;
        part.seek(SeekFrom::Start(from))?;
        part.write_all(piece)?;
        if index + 1 < file.piece_count() {
            return Ok(false);
        }
        self.complete(file, part)?;
        Ok(true)
    }

    /// An empty file has no piece to wait for.
    pub fn put_empty(&self, file: &FileEntry) -> Result<()> {
        ensure!(
            file.bytes == 0 && file.digest == digest(b""),
            "this file is not empty"
        );
        elastos_common::durable_file::replace(&self.whole(&file.digest), b"", Some(0o600))?;
        Ok(())
    }

    fn complete(&self, file: &FileEntry, mut part: File) -> Result<()> {
        part.seek(SeekFrom::Start(0))?;
        let (found, bytes) = whole_digest(&mut part)?;
        if found != file.digest || bytes != file.bytes {
            // A disk gave other bytes than it was given. Nothing of it is kept.
            drop(part);
            self.remove(&format!("{}.part", file.digest))?;
            return Err(NotThePiece.into());
        }
        part.sync_all()?;
        drop(part);
        let whole = self.whole(&file.digest);
        std::fs::rename(self.part(&file.digest), &whole)?;
        elastos_common::durable_file::confirm(&self.dir, &whole)?;
        Ok(())
    }

    /// Takes from an earlier version of the same file what did not change, so
    /// that a large file with a small change is not fetched twice. Only pieces
    /// up to the first difference count, because pieces come in order.
    pub fn take_from_earlier(&self, file: &FileEntry, earlier: &List) -> Result<()> {
        if self.has(file) || self.next_piece(file) > 0 {
            return Ok(());
        }
        let Some(old) = earlier
            .files
            .iter()
            .find(|old| old.place == file.place && old.path == file.path && self.has(old))
        else {
            return Ok(());
        };
        let Some(mut whole) = open(&self.whole(&old.digest))? else {
            return Ok(());
        };
        let mut buffer = vec![0u8; PIECE_BYTES];
        for index in 0..file.piece_count() {
            if old.piece_digest(index) != file.piece_digest(index) {
                break;
            }
            let length = fill(&mut whole, &mut buffer)?;
            self.put(file, index, &buffer[..length])?;
        }
        Ok(())
    }

    /// Lets go of every file that is in none of `lists`.
    pub fn keep_only(&self, lists: &[&List]) -> Result<()> {
        let wanted: BTreeSet<&str> = lists
            .iter()
            .flat_map(|list| &list.files)
            .map(|file| file.digest.as_str())
            .collect();
        for entry in std::fs::read_dir(self.dir.join(FILES))? {
            let name = entry?.file_name();
            let Some(name) = name.to_str() else { continue };
            let digest = name.split('.').next().unwrap_or(name);
            if name.ends_with(".copy") || !wanted.contains(digest) {
                self.remove(name)?;
            }
        }
        Ok(())
    }

    pub(crate) fn remove(&self, name: &str) -> Result<()> {
        remove_owned(&self.dir, &Path::new(FILES).join(name), None)?;
        Ok(())
    }
}

pub(crate) fn whole_digest(file: &mut File) -> Result<(String, u64)> {
    let mut hash = Sha256::new();
    let mut bytes = 0;
    let mut buffer = vec![0u8; PIECE_BYTES];
    loop {
        let length = fill(file, &mut buffer)?;
        if length == 0 {
            return Ok((hex::encode(hash.finalize()), bytes));
        }
        hash.update(&buffer[..length]);
        bytes += length as u64;
    }
}

/// Makes a folder and those above it, for this account only.
pub(crate) fn make_folder(path: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    builder.mode(0o700);
    match builder.create(path) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => {
            Err(error).with_context(|| path.display().to_string())
        }
        _ => {
            let found = std::fs::symlink_metadata(path)?;
            ensure!(found.is_dir(), "{} is not a folder", path.display());
            Ok(())
        }
    }
}
