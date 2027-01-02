//! How large a picture says it is, read without unpacking it.
//!
//! A browser unpacks a whole picture before it draws it, and a tiny file can
//! claim an enormous one. So the claim is read first, from the file's own
//! framing. A file that cannot be followed from its start to its picture data,
//! that names two sizes, or that moves has no size here and is not shown.

/// The most pixels a picture may claim on each side.
pub const MAX_PICTURE_SIDE: u32 = 2048;

type Size = (u32, u32);

/// Whether a browser may be asked to unpack this picture.
pub fn picture_measures_ok(bytes: &[u8]) -> bool {
    picture_size(bytes).is_some_and(|(width, height)| {
        let fits = |side| (1..=MAX_PICTURE_SIDE).contains(&side);
        fits(width) && fits(height)
    })
}

/// The width and height of one still PNG, JPEG or WebP picture.
pub fn picture_size(bytes: &[u8]) -> Option<Size> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(bytes)
    } else if bytes.starts_with(b"\xFF\xD8\xFF") {
        jpeg(bytes)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12)? == b"WEBP" {
        webp(bytes)
    } else {
        None
    }
}

fn big(bytes: &[u8], at: usize, len: usize) -> Option<u32> {
    let field = bytes.get(at..at.checked_add(len)?)?;
    Some(
        field
            .iter()
            .fold(0, |sum, byte| (sum << 8) | u32::from(*byte)),
    )
}

fn little(bytes: &[u8], at: usize, len: usize) -> Option<u32> {
    let field = bytes.get(at..at.checked_add(len)?)?;
    let add = |sum, byte: &u8| (sum << 8) | u32::from(*byte);
    Some(field.iter().rev().fold(0, add))
}

fn png(bytes: &[u8]) -> Option<Size> {
    let (mut at, mut size) = (8usize, None);
    loop {
        let data = usize::checked_add(at, 8)?;
        let end = data.checked_add(big(bytes, at, 4)? as usize)?;
        match (bytes.get(at + 4..data)?, size) {
            (b"IHDR", None) => size = Some((big(bytes, data, 4)?, big(bytes, data + 4, 4)?)),
            (b"IEND", _) => return size,
            // A second size, a moving picture, or data before any size.
            (b"IHDR" | b"acTL", _) | (_, None) => return None,
            _ => {}
        }
        at = end.checked_add(4)?;
    }
}

fn jpeg(bytes: &[u8]) -> Option<Size> {
    let (mut at, mut size) = (2usize, None);
    loop {
        if *bytes.get(at)? != 0xFF {
            return None;
        }
        let kind = *bytes.get(at + 1)?;
        match kind {
            0xFF => {
                at += 1;
                continue;
            }
            0xD0..=0xD7 | 0x01 => {
                at += 2;
                continue;
            }
            0xD9 => return size,
            // A second start, a height that comes later, or a reserved mark.
            0xD8 | 0xDC | 0xC8 | 0x00..=0xBF => return None,
            0xC0..=0xCF if !matches!(kind, 0xC4 | 0xCC) => {
                let named = (big(bytes, at + 7, 2)?, big(bytes, at + 5, 2)?);
                if size.replace(named).is_some() {
                    return None;
                }
            }
            _ => {}
        }
        let length = big(bytes, at + 2, 2)? as usize;
        if length < 2 {
            return None;
        }
        at += 2 + length;
        if kind == 0xDA {
            size?;
            // The picture's data runs to the next mark that is not part of it.
            loop {
                let Some(next) = bytes.get(at..)?.iter().position(|byte| *byte == 0xFF) else {
                    return size;
                };
                at += next;
                match bytes.get(at + 1) {
                    None => return size,
                    Some(0x00 | 0xD0..=0xD7) => at += 2,
                    Some(0xFF) => at += 1,
                    Some(_) => break,
                }
            }
        }
    }
}

fn webp(bytes: &[u8]) -> Option<Size> {
    let end = (little(bytes, 4, 4)? as usize).checked_add(8)?;
    let (mut at, mut canvas, mut still) = (12usize, None, None);
    while at < end {
        let length = little(bytes, at + 4, 4)? as usize;
        let data = bytes.get(at + 8..(at + 8).checked_add(length)?)?;
        let found = match bytes.get(at..at + 4)? {
            b"VP8X" if at == 12 => {
                canvas = Some((little(data, 4, 3)? + 1, little(data, 7, 3)? + 1));
                None
            }
            b"VP8L" => {
                let packed = little(data, 1, 4)?;
                let size = ((packed & 0x3FFF) + 1, ((packed >> 14) & 0x3FFF) + 1);
                Some((data[0] == 0x2F).then_some(size)?)
            }
            b"VP8 " => {
                let size = (little(data, 6, 2)? & 0x3FFF, little(data, 8, 2)? & 0x3FFF);
                Some((data[3..6] == [0x9D, 0x01, 0x2A]).then_some(size)?)
            }
            // A second canvas, or a moving picture.
            b"VP8X" | b"ANIM" | b"ANMF" => return None,
            _ => None,
        };
        if found.is_some() && std::mem::replace(&mut still, found).is_some() {
            return None;
        }
        at += 8 + length + length % 2;
    }
    still.filter(|size| canvas.is_none_or(|canvas| canvas == *size))
}
/// The size of a GIF file. It may move; each of its pictures has to stay
/// inside the size at its start, because a browser makes room for the largest.
pub fn gif_size(bytes: &[u8]) -> Option<Size> {
    if !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return None;
    }
    let table = |packed: u8| {
        if packed & 0x80 == 0 {
            0
        } else {
            3 << ((packed & 7) + 1)
        }
    };
    let blocks = |mut at: usize| loop {
        let len = usize::from(*bytes.get(at)?);
        at += 1 + len;
        if len == 0 {
            return Some(at);
        }
    };
    let size = (little(bytes, 6, 2)?, little(bytes, 8, 2)?);
    let mut at = 13 + table(*bytes.get(10)?);
    let mut pictures = 0;
    loop {
        match *bytes.get(at)? {
            0x21 => at = blocks(at + 2)?,
            0x2C => {
                let side = |place: usize| little(bytes, at + place, 2);
                if side(1)? + side(5)? > size.0 || side(3)? + side(7)? > size.1 {
                    return None;
                }
                at = blocks(at + 11 + table(*bytes.get(at + 9)?))?;
                pictures += 1;
            }
            0x3B => return (pictures > 0).then_some(size),
            _ => return None,
        }
    }
}
