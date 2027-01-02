//! One closed file with everything a person has at their place. They take it
//! along when they leave, and open it on another computer with their passphrase
//! or the code on their paper.
//!
//! ```text
//! elastos-space/1\n
//! <the card, one line of JSON>\n
//! <salt, 32 bytes>
//! then blocks: <length, 4 bytes> <closed bytes>
//! ```
//!
//! Inside the blocks is a tar archive. Each block has its number and says
//! whether it is the last one, so a missing or moved block is found.

use crate::card::{Card, Open};
use crate::closed::{cipher, random};
use crate::{say, Said};
use aes_gcm::aead::{Aead as _, Payload};
use aes_gcm::Aes256Gcm;
use anyhow::{bail, ensure, Context as _, Result};
use std::fs::File;
use std::io::{BufRead as _, BufReader, BufWriter, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

const FIRST_LINE: &str = "elastos-space/1\n";
const BLOCK: usize = 1024 * 1024;
const MAX_CARD: u64 = 64 * 1024;
const DAMAGED: &str =
    "This file is damaged or not complete. Take the file from its first place again.";

struct Blocks {
    cipher: Aes256Gcm,
    number: u64,
}

impl Blocks {
    fn new(open: &Open, salt: &[u8]) -> Result<Self> {
        Ok(Self {
            cipher: cipher(&open.file_key(salt)?)?,
            number: 0,
        })
    }

    /// The nonce is the number of the block. The key is for this file alone.
    fn next(&mut self) -> [u8; 12] {
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&self.number.to_be_bytes());
        self.number += 1;
        nonce
    }
}

/// Closes what the archive writes into it.
struct Closing<W: Write> {
    to: W,
    blocks: Blocks,
    waiting: Zeroizing<Vec<u8>>,
}

impl<W: Write> Closing<W> {
    fn block(&mut self, last: bool) -> std::io::Result<()> {
        let nonce = self.blocks.next();
        let what = Payload {
            msg: &self.waiting,
            aad: &[u8::from(last)],
        };
        let closed = self
            .blocks
            .cipher
            .encrypt(&nonce.into(), what)
            .map_err(|_| std::io::Error::other("cannot close a block"))?;
        self.to.write_all(&(closed.len() as u32).to_be_bytes())?;
        self.to.write_all(&closed)?;
        self.waiting.clear();
        Ok(())
    }
}

impl<W: Write> Write for Closing<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.waiting.len() == BLOCK {
            self.block(false)?;
        }
        let part = bytes.len().min(BLOCK - self.waiting.len());
        self.waiting.extend_from_slice(&bytes[..part]);
        Ok(part)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Opens the blocks again and refuses the first one that does not fit.
struct Opening<R: Read> {
    from: R,
    blocks: Blocks,
    ready: Zeroizing<Vec<u8>>,
    at: usize,
    ended: bool,
}

impl<R: Read> Opening<R> {
    fn block(&mut self) -> std::io::Result<()> {
        let damaged = || std::io::Error::new(ErrorKind::InvalidData, DAMAGED);
        let mut length = [0; 4];
        self.from.read_exact(&mut length).map_err(|_| damaged())?;
        let length = u32::from_be_bytes(length) as usize;
        if !(16..=BLOCK + 16).contains(&length) {
            return Err(damaged());
        }
        let mut closed = vec![0; length];
        self.from.read_exact(&mut closed).map_err(|_| damaged())?;
        let nonce = self.blocks.next();
        let open = |last: u8| {
            let what = Payload {
                msg: &closed,
                aad: &[last],
            };
            self.blocks.cipher.decrypt(&nonce.into(), what).ok()
        };
        let (block, last) = open(0)
            .map(|block| (block, false))
            .or_else(|| open(1).map(|block| (block, true)))
            .ok_or_else(damaged)?;
        self.ready = Zeroizing::new(block);
        self.at = 0;
        self.ended = last;
        if last && self.from.read(&mut [0])? != 0 {
            return Err(damaged());
        }
        Ok(())
    }
}

impl<R: Read> Read for Opening<R> {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.ready.len() {
            if self.ended {
                return Ok(0);
            }
            self.block()?;
        }
        let part = to.len().min(self.ready.len() - self.at);
        to[..part].copy_from_slice(&self.ready[self.at..self.at + part]);
        self.at += part;
        Ok(part)
    }
}

/// Writes `home` into one closed file and reads all of it back. `leave_out` are
/// parts of the program, relative to `home`.
pub fn close(
    card: &Card,
    open: &Open,
    home: &Path,
    leave_out: &[PathBuf],
    to: &Path,
) -> Result<u64> {
    let written = write(card, open, home, leave_out, to).and_then(|()| {
        let (_, archive) = opened(to, open.passphrase())?;
        // Reading to the end checks every block.
        for entry in tar::Archive::new(archive).entries()? {
            std::io::copy(&mut entry?, &mut std::io::sink())?;
        }
        Ok(())
    });
    if let Err(error) = written {
        let _ = std::fs::remove_file(to);
        return Err(error);
    }
    Ok(std::fs::metadata(to)?.len())
}

fn write(card: &Card, open: &Open, home: &Path, leave_out: &[PathBuf], to: &Path) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let file = options.open(to)?;
    let mut file = BufWriter::new(file);
    let salt: [u8; 32] = random();
    let mut card = card.clone();
    card.leaving = None;
    file.write_all(FIRST_LINE.as_bytes())?;
    file.write_all(&serde_json::to_vec(&card)?)?;
    file.write_all(b"\n")?;
    file.write_all(&salt)?;
    let mut archive = tar::Builder::new(Closing {
        to: file,
        blocks: Blocks::new(open, &salt)?,
        waiting: Zeroizing::new(Vec::with_capacity(BLOCK)),
    });
    archive.follow_symlinks(false);
    add(&mut archive, home, Path::new(""), leave_out)?;
    let mut closing = archive.into_inner()?;
    closing.block(true)?;
    let file = closing.to.into_inner().map_err(|e| e.into_error())?;
    file.sync_all()?;
    Ok(())
}

fn add<W: Write>(
    archive: &mut tar::Builder<W>,
    home: &Path,
    inside: &Path,
    leave_out: &[PathBuf],
) -> Result<()> {
    let mut entries = std::fs::read_dir(home.join(inside))?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let name = inside.join(entry.file_name());
        if leave_out.contains(&name) {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            archive.append_dir(&name, entry.path())?;
            add(archive, home, &name, leave_out)?;
        } else if kind.is_file() || kind.is_symlink() {
            archive
                .append_path_with_name(entry.path(), &name)
                .with_context(|| format!("cannot take {} along", name.display()))?;
        }
        // Sockets and pipes belong to a running program.
    }
    Ok(())
}

type Archive = Opening<BufReader<File>>;

/// The card at the head of such a file.
fn head(file: &Path) -> Result<(Card, BufReader<File>)> {
    let mut from = BufReader::new(File::open(file)?);
    let mut first = String::new();
    let foreign = || Said("This file does not hold a space of a household.".into());
    (&mut from)
        .take(FIRST_LINE.len() as u64)
        .read_to_string(&mut first)
        .map_err(|_| foreign())?;
    if first != FIRST_LINE {
        return Err(foreign().into());
    }
    let mut card = Vec::new();
    (&mut from).take(MAX_CARD).read_until(b'\n', &mut card)?;
    let card: Card = serde_json::from_slice(&card).map_err(|_| Said(DAMAGED.into()))?;
    Ok((card.check()?, from))
}

/// The name of the person whose space is in this file. It is not closed.
pub fn whose(file: &Path) -> Result<String> {
    Ok(head(file)?.0.name)
}

fn opened(file: &Path, secret: &str) -> Result<(Card, Archive)> {
    let (card, mut from) = head(file)?;
    let open = match crate::code::Code::read(secret) {
        // A passphrase can look like a code.
        Ok(paper) => card
            .open_with_paper(&paper)
            .or_else(|error| card.open(secret).map_err(|_| error)),
        Err(_) => card.open(secret),
    }?;
    let mut salt = [0; 32];
    from.read_exact(&mut salt)
        .map_err(|_| Said(DAMAGED.into()))?;
    let blocks = Blocks::new(&open, &salt)?;
    let archive = Opening {
        from,
        blocks,
        ready: Zeroizing::default(),
        at: 0,
        ended: false,
    };
    Ok((card, archive))
}

/// Opens such a file into a new folder. `secret` is the person's passphrase or
/// the code on their paper.
pub fn open_into(file: &Path, folder: &Path, secret: &str) -> Result<()> {
    let (_, mut archive) = opened(file, secret)?;
    match std::fs::DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            return say(format!(
                "{} is there already. Name a new folder.",
                folder.display()
            ));
        }
        made => made?,
    }
    let unpacked = unpack(&mut archive, folder);
    if unpacked.is_err() {
        // Half a space is no space. The folder was made by this call.
        let _ = std::fs::remove_dir_all(folder);
    }
    unpacked
}

fn unpack(archive: &mut Archive, folder: &Path) -> Result<()> {
    let mut entries = tar::Archive::new(&mut *archive);
    entries.set_preserve_permissions(true);
    entries.set_preserve_mtime(true);
    entries.set_overwrite(false);
    for entry in entries.entries().map_err(damaged)? {
        let mut entry = entry.map_err(damaged)?;
        let inside = entry.unpack_in(folder).map_err(damaged)?;
        ensure!(inside, "this file wants to write outside its folder");
    }
    std::io::copy(archive, &mut std::io::sink()).map_err(damaged)?;
    if !archive.ended {
        bail!(Said(DAMAGED.into()));
    }
    Ok(())
}

/// A block that does not fit, or an end that comes too early. The archive
/// keeps the kind of the error and changes its words.
fn damaged(error: std::io::Error) -> anyhow::Error {
    match error.kind() {
        ErrorKind::InvalidData | ErrorKind::UnexpectedEof => Said(DAMAGED.into()).into(),
        _ => error.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    const BEN: &str = "the passphrase of Ben!";

    struct Packed {
        base: tempfile::TempDir,
        file: PathBuf,
        paper: crate::code::Code,
    }

    /// More than two blocks, a folder, a link, and a part of the program.
    fn packed() -> Packed {
        let base = tempfile::tempdir().unwrap();
        let home = base.path().join("home");
        std::fs::create_dir_all(home.join("letters")).unwrap();
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::write(home.join("letters/to-anna.txt"), "Dear Anna").unwrap();
        std::fs::write(home.join("photo"), vec![7; 2 * BLOCK + 5]).unwrap();
        std::fs::write(home.join("bin/program"), "the program").unwrap();
        let closed = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(home.join("photo"), closed).unwrap();
        std::os::unix::fs::symlink("letters", home.join("post")).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(home.join("s")).unwrap();
        let (card, paper) = Card::new("Ben", BEN, 1).unwrap();
        let file = base.path().join("ben.elastos-space");
        let open = card.open(BEN).unwrap();
        let size = close(&card, &open, &home, &["bin".into()], &file).unwrap();
        assert_eq!(size, std::fs::metadata(&file).unwrap().len());
        Packed { base, file, paper }
    }

    #[test]
    fn a_space_comes_back_whole_with_the_passphrase_or_the_paper() {
        let packed = packed();
        assert_eq!(whose(&packed.file).unwrap(), "Ben");
        for (name, secret) in [
            ("a", BEN.to_owned()),
            ("b", packed.paper.shown().to_string()),
        ] {
            let to = packed.base.path().join(name);
            open_into(&packed.file, &to, &secret).unwrap();
            let read = |name: &str| std::fs::read(to.join(name)).unwrap();
            assert_eq!(read("letters/to-anna.txt"), b"Dear Anna");
            assert_eq!(read("post/to-anna.txt"), b"Dear Anna");
            assert_eq!(read("photo"), vec![7; 2 * BLOCK + 5]);
            let mode = std::fs::metadata(to.join("photo"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
            assert!(!to.join("bin").exists(), "the program stays behind");
            let again = open_into(&packed.file, &to, &secret).err().unwrap();
            assert!(again.to_string().contains("there already"), "{again}");
        }
    }

    #[test]
    fn nobody_else_opens_the_file_or_reads_it() {
        let packed = packed();
        let to = packed.base.path().join("a");
        let other = crate::code::Code::random().shown().to_string();
        for secret in ["the passphrase of Anna", &other] {
            assert!(open_into(&packed.file, &to, secret).is_err());
            assert!(!to.exists());
        }
        let bytes = std::fs::read(&packed.file).unwrap();
        for word in ["Dear Anna", "to-anna", "letters", BEN] {
            let found = bytes
                .windows(word.len())
                .any(|part| part == word.as_bytes());
            assert!(!found, "{word} can be read in the closed file");
        }
    }

    #[test]
    fn a_cut_or_changed_file_is_refused_and_leaves_nothing() {
        let packed = packed();
        let bytes = std::fs::read(&packed.file).unwrap();
        let to = packed.base.path().join("a");
        let start = bytes.len() - 2 * BLOCK;
        let mut swapped = bytes.clone();
        swapped[start] ^= 1;
        let mut longer = bytes.clone();
        longer.push(0);
        // The last block is missing, as after a download that stopped.
        let header = bytes
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .nth(1)
            .unwrap()
            .0
            + 33;
        let first = u32::from_be_bytes(bytes[header..header + 4].try_into().unwrap()) as usize;
        let one_block = bytes[..header + 4 + first].to_vec();
        for changed in [
            swapped,
            longer,
            one_block,
            bytes[..bytes.len() - 1].to_vec(),
        ] {
            std::fs::write(&packed.file, changed).unwrap();
            let error = open_into(&packed.file, &to, BEN).err().unwrap();
            assert!(error.to_string().contains("damaged"), "{error:#}");
            assert!(!to.exists());
        }
        std::fs::write(&packed.file, "something else").unwrap();
        let error = open_into(&packed.file, &to, BEN).err().unwrap();
        assert!(
            error.to_string().contains("does not hold a space"),
            "{error}"
        );
    }
}
