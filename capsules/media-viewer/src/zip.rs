//! Comics and books are plain zip files. Somebody else made them, so every
//! field is checked before it is used, and every item against its own size and
//! checksum before anybody sees it.

use std::io::Read;

pub const NOT_AN_ARCHIVE: &str = "This file is not a readable archive.";
pub const DAMAGED: &str = "This archive is damaged.";
const ENCRYPTED: &str = "This archive is password protected.";
const LAYOUT: &str = "This archive uses a layout this reader cannot open.";
const METHOD: &str = "This archive uses a compression method this reader cannot open.";
const UNSAFE_PATH: &str = "This archive contains an unsafe file path.";
const UNREADABLE_NAME: &str = "This archive uses file names this reader cannot read.";
pub const TOO_LARGE: &str = "This archive contains an item that is too large to open.";

const LOCAL: u32 = 0x0403_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const END: u32 = 0x0605_4b50;
const ZIP64_LOCATOR: u32 = 0x0706_4b50;
const END_SIZE: usize = 22;
const CENTRAL_SIZE: usize = 46;
const LOCAL_SIZE: usize = 30;
const ZIP64_EXTRA: u16 = 1;
/// Encrypted, strongly encrypted, or with a hidden directory.
const LOCKED: u16 = 0x0001 | 0x0040 | 0x2000;
const STORED: u16 = 0;
const DEFLATED: u16 = 8;

pub type Answer<T> = Result<T, &'static str>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub name: String,
    pub size: usize,
    method: u16,
    checksum: u32,
    packed: usize,
    header: usize,
}

impl Item {
    pub fn is_folder(&self) -> bool {
        self.name.ends_with('/')
    }
}

fn part(bytes: &[u8], at: usize, len: usize) -> Answer<&[u8]> {
    let end = at.checked_add(len);
    end.and_then(|end| bytes.get(at..end)).ok_or(DAMAGED)
}

fn u16_at(bytes: &[u8], at: usize) -> Answer<u16> {
    part(bytes, at, 2).map(|it| u16::from_le_bytes([it[0], it[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> Answer<u32> {
    part(bytes, at, 4).map(|it| u32::from_le_bytes([it[0], it[1], it[2], it[3]]))
}

fn name_of(bytes: &[u8]) -> Answer<&str> {
    if bytes.is_empty() || bytes.len() > 1024 {
        return Err(UNSAFE_PATH);
    }
    std::str::from_utf8(bytes).map_err(|_| UNREADABLE_NAME)
}

/// A name only picks an item out of the archive, but links of a book are
/// resolved against it. One that could point outside is refused.
fn is_safe(name: &str) -> bool {
    let drive = name.as_bytes().get(1) == Some(&b':') && name.as_bytes()[0].is_ascii_alphabetic();
    let parts: Vec<_> = name.split('/').collect();
    let inner = &parts[..parts.len() - 1];
    !name.contains(['\0', '\\'])
        && !name.starts_with('/')
        && !drive
        && !parts.iter().any(|it| matches!(*it, "." | ".."))
        && !inner.contains(&"")
        && name != "/"
}

/// An archive with sizes in this extra field has placeholders everywhere else.
fn check_extra(extra: &[u8]) -> Answer<()> {
    let mut at = 0;
    while at + 4 <= extra.len() {
        if u16_at(extra, at)? == ZIP64_EXTRA {
            return Err(LAYOUT);
        }
        at += 4 + usize::from(u16_at(extra, at + 2)?);
    }
    (at == extra.len()).then_some(()).ok_or(DAMAGED)
}

/// Everything the archive has, in its own order.
pub fn items(bytes: &[u8]) -> Answer<Vec<Item>> {
    let last = bytes.len().checked_sub(END_SIZE).ok_or(NOT_AN_ARCHIVE)?;
    let first = last.saturating_sub(usize::from(u16::MAX));
    let is_end = |at: &usize| {
        u32_at(bytes, *at) == Ok(END)
            && u16_at(bytes, at + 20)
                .is_ok_and(|note| at + END_SIZE + usize::from(note) == bytes.len())
    };
    let end = (first..=last).rev().find(is_end).ok_or(NOT_AN_ARCHIVE)?;
    if end >= 20 && u32_at(bytes, end - 20)? == ZIP64_LOCATOR {
        return Err(LAYOUT);
    }
    // One that is split over several files holds only a part of itself.
    let count = u16_at(bytes, end + 10)?;
    if u32_at(bytes, end + 4)? != 0 || u16_at(bytes, end + 8)? != count {
        return Err(LAYOUT);
    }
    let (size, start) = (u32_at(bytes, end + 12)?, u32_at(bytes, end + 16)?);
    if count == u16::MAX || size == u32::MAX || start == u32::MAX {
        return Err(LAYOUT);
    }
    let start = start as usize;
    let stop = start.checked_add(size as usize).ok_or(DAMAGED)?;
    if stop > end {
        return Err(DAMAGED);
    }
    let directory = part(bytes, 0, stop)?;
    let mut items = Vec::new();
    let mut at = start;
    for _ in 0..count {
        if u32_at(directory, at)? != CENTRAL {
            return Err(DAMAGED);
        }
        check_openable(u16_at(directory, at + 8)?, u16_at(directory, at + 10)?)?;
        let [checksum, packed, size, header] =
            [16, 20, 24, 42].map(|it| u32_at(directory, at + it));
        let (checksum, packed, size, header) = (checksum?, packed?, size?, header? as usize);
        if packed == u32::MAX || size == u32::MAX || u16_at(directory, at + 34)? != 0 {
            return Err(LAYOUT);
        }
        let [name, extra, note] =
            [28, 30, 32].map(|it| u16_at(directory, at + it).map(usize::from));
        let (name, extra, note) = (name?, extra?, note?);
        let name_at = at + CENTRAL_SIZE;
        check_extra(part(directory, name_at + name, extra)?)?;
        let name_of = name_of(part(directory, name_at, name)?)?;
        if !is_safe(name_of) {
            return Err(UNSAFE_PATH);
        }
        if header >= start {
            return Err(DAMAGED);
        }
        items.push(Item {
            name: name_of.into(),
            size: size as usize,
            method: u16_at(directory, at + 10)?,
            checksum,
            packed: packed as usize,
            header,
        });
        at = name_at + name + extra + note;
    }
    (at == stop).then_some(items).ok_or(DAMAGED)
}

fn check_openable(flags: u16, method: u16) -> Answer<()> {
    if flags & LOCKED != 0 {
        return Err(ENCRYPTED);
    }
    match method {
        STORED | DEFLATED => Ok(()),
        _ => Err(METHOD),
    }
}

/// One item, when it has at most `most` bytes. Its own header has to say what
/// the directory says.
pub fn read(bytes: &[u8], item: &Item, most: usize) -> Answer<Vec<u8>> {
    if item.size > most {
        return Err(TOO_LARGE);
    }
    let at = item.header;
    if u32_at(bytes, at)? != LOCAL {
        return Err(DAMAGED);
    }
    let method = u16_at(bytes, at + 8)?;
    check_openable(u16_at(bytes, at + 6)?, method)?;
    let name = usize::from(u16_at(bytes, at + 26)?);
    let extra = usize::from(u16_at(bytes, at + 28)?);
    let name_at = at + LOCAL_SIZE;
    if method != item.method || part(bytes, name_at, name)? != item.name.as_bytes() {
        return Err(DAMAGED);
    }
    check_extra(part(bytes, name_at + name, extra)?)?;
    let packed = part(bytes, name_at + name + extra, item.packed)?;
    let plain = match method {
        STORED => packed.to_vec(),
        _ => {
            let mut plain = Vec::with_capacity(item.size);
            let unpacked = flate2::read::DeflateDecoder::new(packed);
            // One byte more than it says is enough to know that it lies.
            let mut unpacked = unpacked.take(item.size as u64 + 1);
            unpacked.read_to_end(&mut plain).map_err(|_| DAMAGED)?;
            plain
        }
    };
    let mut checksum = flate2::Crc::new();
    checksum.update(&plain);
    let whole = plain.len() == item.size && checksum.sum() == item.checksum;
    whole.then_some(plain).ok_or(DAMAGED)
}

pub fn find<'a>(items: &'a [Item], name: &str) -> Option<&'a Item> {
    items
        .iter()
        .find(|item| item.name == name && !item.is_folder())
}

#[cfg(test)]
pub mod fixture {
    use std::io::Write;

    /// A small zip writer for the tests: names and contents, packed or not.
    pub fn zip(files: &[(&str, &[u8])], pack: bool) -> Vec<u8> {
        let mut all = Vec::new();
        let mut directory = Vec::new();
        for (name, content) in files {
            let packed = match pack {
                false => content.to_vec(),
                true => {
                    let level = flate2::Compression::default();
                    let mut packer = flate2::write::DeflateEncoder::new(Vec::new(), level);
                    packer.write_all(content).unwrap();
                    packer.finish().unwrap()
                }
            };
            let mut sum = flate2::Crc::new();
            sum.update(content);
            let header = all.len() as u32;
            let mut both = Vec::new();
            both.extend((if pack { 8u16 } else { 0 }).to_le_bytes());
            both.extend([0; 4]);
            both.extend(sum.sum().to_le_bytes());
            both.extend((packed.len() as u32).to_le_bytes());
            both.extend((content.len() as u32).to_le_bytes());
            both.extend((name.len() as u16).to_le_bytes());
            both.extend([0; 2]);
            all.extend(b"PK\x03\x04\x14\0\0\0");
            all.extend(&both);
            all.extend(name.as_bytes());
            all.extend(&packed);
            directory.extend(b"PK\x01\x02\x14\0\x14\0\0\0");
            directory.extend(&both);
            directory.extend([0; 10]);
            directory.extend(header.to_le_bytes());
            directory.extend(name.as_bytes());
        }
        let start = all.len() as u32;
        all.extend(&directory);
        all.extend(b"PK\x05\x06\0\0\0\0");
        let count = (files.len() as u16).to_le_bytes();
        all.extend(count);
        all.extend(count);
        all.extend((directory.len() as u32).to_le_bytes());
        all.extend(start.to_le_bytes());
        all.extend([0; 2]);
        all
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::zip;
    use super::*;

    const MOST: usize = 1 << 20;

    #[test]
    fn what_was_packed_comes_out_again() {
        let long = b"all work and no play ".repeat(4_000);
        let files: [(&str, &[u8]); 4] = [
            ("a.txt", b"one"),
            ("b/", b""),
            ("b/ü.txt", &long),
            ("empty", b""),
        ];
        for pack in [false, true] {
            let all = zip(&files, pack);
            let items = items(&all).unwrap();
            assert_eq!(items.len(), 4);
            assert!(items[1].is_folder());
            for (item, (name, content)) in items.iter().zip(&files) {
                assert_eq!(&item.name, name);
                assert_eq!(read(&all, item, MOST).unwrap(), *content);
            }
            assert!(find(&items, "b/ü.txt").is_some());
            assert!(find(&items, "b/").is_none() && find(&items, "c").is_none());
            assert_eq!(read(&all, &items[2], 100), Err(TOO_LARGE));
        }
    }

    #[test]
    fn no_changed_byte_gives_other_content() {
        let content = b"the same words again and again and again";
        let all = zip(&[("page.png", content)], true);
        for at in 0..all.len() {
            for change in [0x01, 0x80] {
                let mut other = all.clone();
                other[at] ^= change;
                let Ok(items) = items(&other) else { continue };
                for item in &items {
                    if let Ok(read) = read(&other, item, MOST) {
                        assert_eq!(read, content, "at {at}");
                    }
                }
            }
        }
        for end in 0..all.len() {
            assert!(items(&all[..end]).is_err(), "cut at {end}");
        }
    }

    #[test]
    fn names_that_lead_out_are_refused() {
        for name in ["../a", "a/../b", "/a", "a\\b", "C:/a", "a//b", "./a", "/"] {
            assert_eq!(
                items(&zip(&[(name, b"x")], false)),
                Err(UNSAFE_PATH),
                "{name}"
            );
        }
        for name in ["a", "a/b/c.png", "a..b", "...", "ü/ü"] {
            assert!(items(&zip(&[(name, b"x")], false)).is_ok(), "{name}");
        }
    }

    #[test]
    fn what_this_reader_cannot_open_is_said_so() {
        let all = zip(&[("a", b"x")], false);
        let central = all.windows(4).position(|it| it == b"PK\x01\x02").unwrap();
        let end = all.len() - END_SIZE;
        let change = |at: usize, value: u8| {
            let mut other = all.clone();
            other[at] = value;
            items(&other).unwrap_err()
        };
        assert_eq!(change(central + 8, 1), ENCRYPTED);
        assert_eq!(change(central + 10, 12), METHOD);
        assert_eq!(change(end + 4, 1), LAYOUT);
        assert_eq!(change(end + 8, 2), LAYOUT);
        assert_eq!(items(b""), Err(NOT_AN_ARCHIVE));
        assert_eq!(items(&[0; 400]), Err(NOT_AN_ARCHIVE));
    }
}
