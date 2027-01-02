//! HEIC, the photos of an iPhone: what the file says about its photo. The
//! points themselves are packed as a film picture, which the computer's own
//! reader unpacks.

use crate::{big16, big32, exif, Head, Unshown};
use std::ops::Range;

/// Boxes that one box may hold here. A photo in 48 squares has about 60.
const MOST_BOXES: usize = 20_000;

pub(crate) fn is_heic(bytes: &[u8]) -> bool {
    let Some(kinds) = boxes(bytes, 0..bytes.len())
        .next()
        .filter(|first| &first.0 == b"ftyp")
    else {
        return false;
    };
    let kinds = &bytes[kinds.1];
    let names = |names: &[&[u8; 4]]| {
        // The second word is a version.
        let mut words = kinds.chunks_exact(4).enumerate().filter(|word| word.0 != 1);
        words.any(|word| names.iter().any(|name| name[..] == *word.1))
    };
    names(&[b"heic", b"heix", b"heim", b"heis", b"hevc", b"hevx"]) && !names(&[b"avif", b"avis"])
}

type Name = [u8; 4];

/// The boxes in `within`, with the place of what they hold.
fn boxes(bytes: &[u8], within: Range<usize>) -> impl Iterator<Item = (Name, Range<usize>)> + '_ {
    let Range { start: mut at, end } = within;
    std::iter::from_fn(move || {
        let name: Name = bytes.get(at + 4..at + 8)?.try_into().ok()?;
        let (from, length) = match big32(bytes, at)? {
            0 => (at + 8, end - at),
            1 if big32(bytes, at + 8)? == 0 => (at + 16, big32(bytes, at + 12)? as usize),
            length => (at + 8, length as usize),
        };
        let until = at.checked_add(length)?.min(end);
        at = until;
        (from <= until).then_some((name, from..until))
    })
    .take(MOST_BOXES)
}

fn find(bytes: &[u8], within: Range<usize>, name: &Name) -> Option<Range<usize>> {
    boxes(bytes, within)
        .find(|one| one.0 == *name)
        .map(|one| one.1)
}

/// Reads numbers of 2, 4 or 8 bytes one after the other.
struct Walk<'a> {
    bytes: &'a [u8],
    at: usize,
    end: usize,
}

impl Walk<'_> {
    fn number(&mut self, size: usize) -> Option<usize> {
        let end = self.at + size;
        if end > self.end {
            return None;
        }
        let number = self.bytes.get(self.at..end)?;
        self.at = end;
        let sum = |sum: u64, byte: &u8| sum << 8 | u64::from(*byte);
        usize::try_from(number.iter().fold(0, sum)).ok()
    }
}

struct Photo {
    width: u32,
    height: u32,
    /// Quarters to the left, as the file has them, and their places in it.
    quarters: u8,
    turns: Vec<usize>,
    mirrored: bool,
    note: exif::Note,
}

fn photo(bytes: &[u8]) -> Option<Photo> {
    let meta = find(bytes, 0..bytes.len(), b"meta")?;
    let meta = meta.start + 4..meta.end;
    let main = {
        let place = find(bytes, meta.clone(), b"pitm")?;
        let size = if bytes.get(place.start)? == &0 { 2 } else { 4 };
        Walk {
            bytes,
            at: place.start + 4,
            end: place.end,
        }
        .number(size)?
    };
    let about = find(bytes, meta.clone(), b"iprp")?;
    let list = find(bytes, about.clone(), b"ipco")?;
    let list: Vec<_> = boxes(bytes, list).collect();
    let mut photo = Photo {
        width: 0,
        height: 0,
        quarters: 0,
        turns: Vec::new(),
        mirrored: false,
        note: exif::Note::default(),
    };
    for nth in belongs(bytes, find(bytes, about, b"ipma")?, main)? {
        let Some((name, place)) = nth.checked_sub(1).and_then(|nth| list.get(nth)) else {
            continue;
        };
        match name {
            b"ispe" => {
                photo.width = big32(bytes, place.start + 4)?;
                photo.height = big32(bytes, place.start + 8)?;
            }
            b"irot" => {
                photo.quarters = bytes.get(place.start)? & 3;
                photo.turns = vec![place.start];
            }
            b"imir" => photo.mirrored = true,
            _ => {}
        }
    }
    // The file's own small picture stands the same way, by a turn of its own.
    let same =
        |place: &Range<usize>| bytes.get(place.start).map(|byte| byte & 3) == Some(photo.quarters);
    if !photo.turns.is_empty() {
        let turns = list
            .iter()
            .filter(|one| &one.0 == b"irot")
            .map(|one| &one.1);
        photo.turns = match turns.clone().all(same) {
            true => turns.map(|place| place.start).collect(),
            false => Vec::new(),
        };
    }
    photo.note = note(bytes, meta).unwrap_or_default();
    Some(photo)
}

/// The numbers of what is said about one item.
fn belongs(bytes: &[u8], place: Range<usize>, item: usize) -> Option<Vec<usize>> {
    let version = *bytes.get(place.start)?;
    let wide = bytes.get(place.start + 3)? & 1 == 1;
    let mut walk = Walk {
        bytes,
        at: place.start + 4,
        end: place.end,
    };
    for _ in 0..walk.number(4)?.min(MOST_BOXES) {
        let id = walk.number(if version == 0 { 2 } else { 4 })?;
        let count = walk.number(1)?;
        let mut numbers = Vec::with_capacity(count);
        for _ in 0..count {
            numbers.push(match wide {
                true => walk.number(2)? & 0x7FFF,
                false => walk.number(1)? & 0x7F,
            });
        }
        if id == item {
            return Some(numbers);
        }
    }
    None
}

/// The camera's note, which stands in the file as an item of its own.
fn note(bytes: &[u8], meta: Range<usize>) -> Option<exif::Note> {
    let list = find(bytes, meta.clone(), b"iinf")?;
    let many = if *bytes.get(list.start)? == 0 { 2 } else { 4 };
    let item = boxes(bytes, list.start + 4 + many..list.end).find_map(|(name, place)| {
        let version = *bytes.get(place.start)?;
        let id_size = match version {
            2 => 2,
            3 => 4,
            _ => return None,
        };
        let id = match id_size {
            2 => usize::from(big16(bytes, place.start + 4)?),
            _ => big32(bytes, place.start + 4)? as usize,
        };
        let kind = place.start + 4 + id_size + 2;
        (&name == b"infe" && bytes.get(kind..kind + 4)? == b"Exif").then_some(id)
    })?;

    let place = find(bytes, meta.clone(), b"iloc")?;
    let version = *bytes.get(place.start)?;
    let mut walk = Walk {
        bytes,
        at: place.start + 4,
        end: place.end,
    };
    let sizes = walk.number(2)?;
    let (from_size, length_size) = (sizes >> 12, sizes >> 8 & 15);
    let (base_size, index_size) = (sizes >> 4 & 15, if version > 0 { sizes & 15 } else { 0 });
    if [from_size, length_size, base_size, index_size]
        .iter()
        .any(|size| !matches!(size, 0 | 4 | 8))
    {
        return None;
    }
    let id_size = if version < 2 { 2 } else { 4 };
    for _ in 0..walk.number(id_size)?.min(MOST_BOXES) {
        let id = walk.number(id_size)?;
        let inside = if version > 0 { walk.number(2)? & 15 } else { 0 };
        walk.number(2)?;
        let base = walk.number(base_size)?;
        let count = walk.number(2)?;
        for nth in 0..count {
            walk.number(index_size)?;
            let from = walk.number(from_size)?;
            let length = walk.number(length_size)?;
            if id != item || nth > 0 {
                continue;
            }
            let start = match inside {
                0 => 0,
                1 => find(bytes, meta.clone(), b"idat")?.start,
                _ => return None,
            };
            let start = start.checked_add(base)?.checked_add(from)?;
            let body = bytes.get(start..start.checked_add(length)?)?;
            // How far the note itself is from here.
            let skip = big32(body, 0)? as usize;
            return Some(exif::read(body.get(4usize.checked_add(skip)?..)?));
        }
    }
    None
}

pub(crate) fn head(bytes: &[u8]) -> Result<Head, Unshown> {
    let photo = photo(bytes).ok_or(Unshown::Damaged)?;
    // The camera's note says the turn once more. It does not count here.
    Ok(Head {
        width: photo.width,
        height: photo.height,
        turn: crate::turn_on(1, (4 - photo.quarters) % 4),
        taken: photo.note.taken,
        can_turn: !photo.turns.is_empty() && !photo.mirrored,
    })
}

pub(crate) fn turned(bytes: &[u8], quarters: u8) -> Option<Vec<u8>> {
    let photo = photo(bytes)?;
    if photo.turns.is_empty() || photo.mirrored {
        return None;
    }
    let mut new = bytes.to_vec();
    for place in photo.turns {
        let byte = new.get_mut(place)?;
        *byte = *byte & !3 | (photo.quarters + 4 - quarters % 4) & 3;
    }
    Some(new)
}
