//! A whole program, read in full by several threads at once.
//!
//! Home is one large program. One start reads it from front to back again and
//! again: the running one, the installed one, the private copies, each against
//! its signed digest. And every opening of an app reads the running one. SHA-256
//! can only go through a file from front to back, on one processor.
//!
//! So the first full read also notes the digest of each part of the file. A
//! later check reads all of the file again, each part by whichever thread is
//! free, and compares every part with that note. Nothing is skipped and nothing
//! is taken on trust from a name, a date or a size: if every part has the same
//! bytes, the whole has them, and so it has the digest that the full read
//! found. If one part differs, the whole is read from front to back again.

use std::fs::File;
use std::io::{Read as _, Seek as _};
use std::os::unix::fs::FileExt as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::Sha256Stream;

const PART: usize = 1024 * 1024;
/// What a thread holds of the file at one time.
const PIECE: usize = 64 * 1024;
const MOST_THREADS: usize = 8;
/// A shorter file is read faster than threads are started for it.
const LEAST_PARTS: u64 = 4;
/// The running, the installed, the kept and the coming program, and a helper's.
const MOST_KNOWN: usize = 6;

/// What one full read found. The newest stands first.
pub(super) struct Contents {
    length: u64,
    sha256: String,
    parts: Vec<[u8; 32]>,
}

pub(super) type Known = Mutex<Vec<Arc<Contents>>>;

/// The digest of all bytes that the file has now.
pub(super) fn sha256_of_file(known: &Known, mut file: &File) -> anyhow::Result<String> {
    let length = file.metadata()?.len();
    file.rewind()?;
    if length < LEAST_PARTS * PART as u64 {
        return super::sha256_of_all(&mut file);
    }
    let notes = known.lock().unwrap_or_else(|err| err.into_inner()).clone();
    for note in notes.iter().filter(|note| note.length == length) {
        if all_parts_match(file, note)? && file.metadata()?.len() == length {
            return Ok(note.sha256.clone());
        }
    }
    let read = read_in_order(file)?;
    let sha256 = read.sha256.clone();
    // Not of a file that grew or shrank under the read.
    if read.length == length {
        let mut known = known.lock().unwrap_or_else(|err| err.into_inner());
        known.retain(|note| (note.length, &note.sha256) != (length, &sha256));
        known.truncate(MOST_KNOWN - 1);
        known.insert(0, Arc::new(read));
    }
    Ok(sha256)
}

/// The digest of the whole and that of each part, from the very same bytes. One
/// thread takes both from each small piece while it is at hand. Two threads that
/// pass the pieces round wait for each other at every one on a busy computer.
fn read_in_order(mut file: &File) -> std::io::Result<Contents> {
    let (mut whole, mut parts, mut length) = (Sha256Stream::new(), Vec::new(), 0);
    let mut piece = [0; PIECE];
    loop {
        let (mut part, mut size) = (Sha256Stream::new(), 0);
        while size < PART {
            let most = PIECE.min(PART - size);
            match file.read(&mut piece[..most]) {
                Ok(0) => break,
                Ok(count) => {
                    whole.update(&piece[..count]);
                    part.update(&piece[..count]);
                    size += count;
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        length += size as u64;
        if size != 0 {
            parts.push(part.finish());
        }
        if size < PART {
            break;
        }
    }
    Ok(Contents {
        length,
        sha256: hex::encode(whole.finish()),
        parts,
    })
}

fn stopped() -> std::io::Error {
    std::io::Error::other("a thread that reads the program stopped")
}

fn all_parts_match(file: &File, note: &Contents) -> std::io::Result<bool> {
    let (next, differs) = (AtomicUsize::new(0), AtomicBool::new(false));
    let check = || -> std::io::Result<()> {
        let mut piece = [0; PIECE];
        while !differs.load(Ordering::Relaxed) {
            let number = next.fetch_add(1, Ordering::Relaxed);
            let Some(expected) = note.parts.get(number) else {
                break;
            };
            let mut at = (number * PART) as u64;
            let end = note.length.min(at + PART as u64);
            let mut part = Sha256Stream::new();
            while at < end {
                let size = (end - at).min(PIECE as u64) as usize;
                match file.read_exact_at(&mut piece[..size], at) {
                    Ok(()) => part.update(&piece[..size]),
                    // Fewer bytes than a moment ago.
                    Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
                    Err(error) => return Err(error),
                }
                at += size as u64;
            }
            if at != end || part.finish() != *expected {
                differs.store(true, Ordering::Relaxed);
            }
        }
        Ok(())
    };
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let threads = threads.min(MOST_THREADS).min(note.parts.len());
    std::thread::scope(|scope| {
        // This thread takes part. Without a second one it does the whole work.
        let others: Vec<_> = (1..threads)
            .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, check).ok())
            .collect();
        let mut read = check();
        for other in others {
            let ended = other.join().unwrap_or_else(|_| Err(stopped()));
            read = read.and(ended);
        }
        read
    })?;
    Ok(!differs.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest as _;

    fn sha(bytes: &[u8]) -> String {
        hex::encode(sha2::Sha256::digest(bytes))
    }

    fn large(length: usize) -> Vec<u8> {
        (0..length).map(|n| ((n * 31) >> 3) as u8).collect()
    }

    #[test]
    fn every_check_finds_the_digest_of_the_bytes_that_are_there_now() {
        let folder = tempfile::tempdir().unwrap();
        for length in [
            0,
            1,
            4 * PART - 1,
            4 * PART,
            4 * PART + 1,
            4 * PART + 3 * PIECE,
            5 * PART + 7,
        ] {
            let path = folder.path().join(format!("program-{length}"));
            let mut bytes = large(length);
            std::fs::write(&path, &bytes).unwrap();
            let file = File::options().read(true).write(true).open(&path).unwrap();
            let known = Known::default();
            for _ in 0..3 {
                assert_eq!(sha256_of_file(&known, &file).unwrap(), sha(&bytes));
            }
            let noted: usize = known.lock().unwrap().iter().map(|n| n.parts.len()).sum();
            let expected = if length < 4 * PART {
                0
            } else {
                length.div_ceil(PART)
            };
            assert_eq!(expected, noted, "{length} bytes");
            // One changed byte in the first, a middle and the last part, with
            // the same size and with the old date.
            let date = file.metadata().unwrap().modified().unwrap();
            for place in [0, length / 2, length.saturating_sub(1)] {
                if length == 0 {
                    continue;
                }
                bytes[place] ^= 1;
                file.write_all_at(&bytes[place..=place], place as u64)
                    .unwrap();
                file.set_modified(date).unwrap();
                assert_eq!(sha256_of_file(&known, &file).unwrap(), sha(&bytes));
                assert_eq!(sha256_of_file(&known, &file).unwrap(), sha(&bytes));
            }
            // More and fewer bytes.
            bytes.push(9);
            std::fs::write(&path, &bytes).unwrap();
            assert_eq!(sha256_of_file(&known, &file).unwrap(), sha(&bytes));
            bytes.truncate(length / 3);
            std::fs::write(&path, &bytes).unwrap();
            assert_eq!(sha256_of_file(&known, &file).unwrap(), sha(&bytes));
        }
    }

    #[test]
    fn a_copy_has_its_digest_from_its_own_bytes() {
        let folder = tempfile::tempdir().unwrap();
        let known = Known::default();
        let file = |name: &str, bytes: &[u8]| {
            std::fs::write(folder.path().join(name), bytes).unwrap();
            File::open(folder.path().join(name)).unwrap()
        };
        let bytes = large(4 * PART + 5);
        let mut others = bytes.clone();
        *others.last_mut().unwrap() ^= 0x80;
        let program = file("program", &bytes);
        assert_eq!(sha256_of_file(&known, &program).unwrap(), sha(&bytes));
        for _ in 0..2 {
            let (copy, other) = (file("copy", &bytes), file("other", &others));
            assert_eq!(sha256_of_file(&known, &copy).unwrap(), sha(&bytes));
            assert_eq!(sha256_of_file(&known, &other).unwrap(), sha(&others));
        }
        // The copy did not need a note of its own.
        assert_eq!(known.lock().unwrap().len(), 2);
        for more in 0..2 * MOST_KNOWN {
            let bytes = large(4 * PART + 6 + more);
            let one = file("more", &bytes);
            assert_eq!(sha256_of_file(&known, &one).unwrap(), sha(&bytes));
        }
        assert_eq!(known.lock().unwrap().len(), MOST_KNOWN);
    }
}
