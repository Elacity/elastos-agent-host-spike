//! How large a picture says it is, read without unpacking it.
//!
//! A browser unpacks a whole picture before it draws it, and a tiny file can
//! claim an enormous one. So the claim is read first, from the file's own
//! framing. A file that cannot be followed from its start to its picture data,
//! that names two sizes, or that moves has no size here and is not shown.

/// The most pixels a picture may claim.
pub const MAX_PICTURE_PIXELS: u64 = 2048 * 2048;

type Size = (u32, u32);

/// Whether a browser may be asked to unpack this picture.
pub fn picture_measures_ok(bytes: &[u8]) -> bool {
    picture_size(bytes).is_some_and(|(width, height)| {
        (1..=MAX_PICTURE_PIXELS).contains(&(u64::from(width) * u64::from(height)))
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
        let data = at + 8;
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
    let end = little(bytes, 4, 4)? as usize + 8;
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

#[cfg(test)]
mod tests {
    use super::*;

    // Real files of 24 by 30 pixels, drawn by Chromium 147.
    const PNG: &[u8] = include_bytes!("../tests/pictures/small.png");
    const JPEG: &[u8] = include_bytes!("../tests/pictures/small.jpg");
    const WEBP: &[u8] = include_bytes!("../tests/pictures/small.webp");
    const LOSSLESS: &[u8] = include_bytes!("../tests/pictures/lossless.webp");

    /// The file with `new` in place of the one `old` it holds.
    fn with(file: &[u8], old: &[u8], new: &[u8]) -> Vec<u8> {
        let found: Vec<usize> = (0..file.len())
            .filter(|at| file[*at..].starts_with(old))
            .collect();
        assert_eq!(found.len(), 1, "{old:?}");
        [&file[..found[0]], new, &file[found[0] + old.len()..]].concat()
    }

    fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
        [kind, &(data.len() as u32).to_le_bytes(), data].concat()
    }

    fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
        let body = [&b"WEBP"[..], &chunks.concat()].concat();
        [&b"RIFF"[..], &(body.len() as u32).to_le_bytes(), &body].concat()
    }

    fn lossy(width: u16, height: u16) -> Vec<u8> {
        let size = [width.to_le_bytes(), height.to_le_bytes()].concat();
        chunk(b"VP8 ", &[&[0, 0, 0, 0x9D, 1, 0x2A], &size[..]].concat())
    }

    #[test]
    fn a_real_file_of_each_format_is_measured_and_never_past_its_end() {
        for file in [PNG, JPEG, WEBP, LOSSLESS] {
            assert_eq!(picture_size(file), Some((24, 30)));
            assert!(picture_measures_ok(file));
            for end in 0..file.len() {
                // Cut off, it has the true size or none.
                assert!(picture_size(&file[..end]).is_none_or(|size| size == (24, 30)));
            }
            for at in 0..file.len() {
                let mut broken = file.to_vec();
                broken[at] ^= 0xFF;
                let _ = picture_size(&broken);
            }
        }
        for cut in [&PNG[..30], &JPEG[..200], &WEBP[..200], &LOSSLESS[..200]] {
            assert!(!picture_measures_ok(cut), "a header that is cut off");
        }
        assert_eq!(picture_size(&riff(&[lossy(24, 30)])), Some((24, 30)));
        for other in [&b"<svg/>"[..], b"GIF89a\x18\0\x1e\0", b""] {
            assert!(!picture_measures_ok(other));
        }
    }

    #[test]
    fn a_picture_that_claims_too_much_is_refused() {
        let png = |width: u32, height: u32| {
            let size = [width.to_be_bytes(), height.to_be_bytes()].concat();
            with(PNG, &[0, 0, 0, 24, 0, 0, 0, 30], &size)
        };
        assert!(picture_measures_ok(&png(2048, 2048)));
        assert!(!picture_measures_ok(&png(2049, 2048)));
        assert!(!picture_measures_ok(&png(u32::MAX, u32::MAX)));
        assert!(!picture_measures_ok(&png(0, 30)));
        let jpeg = with(JPEG, &[0, 30, 0, 24], &[0xFF; 4]);
        assert_eq!(picture_size(&jpeg), Some((65535, 65535)));
        assert!(!picture_measures_ok(&jpeg));
        assert!(!picture_measures_ok(&riff(&[lossy(16383, 16383)])));
    }

    #[test]
    fn a_picture_that_names_two_sizes_or_moves_is_refused() {
        // PNG: the first chunk once more, and the mark of a moving picture.
        let first = &PNG[8..33];
        for extra in [first, b"\0\0\0\0acTL\0\0\0\0"] {
            let two = [&PNG[..33], extra, &PNG[33..]].concat();
            assert_eq!(picture_size(&two), None);
        }
        // JPEG: its size once more, before the data and after it.
        let at = (0..JPEG.len())
            .find(|at| JPEG[*at..].starts_with(&[0xFF, 0xC0]))
            .unwrap();
        let frame = &JPEG[at..at + 19];
        let last = JPEG.len() - 2;
        assert_eq!(JPEG[last..], [0xFF, 0xD9]);
        for place in [at, last] {
            let two = [&JPEG[..place], frame, &JPEG[place..]].concat();
            assert_eq!(picture_size(&two), None);
        }
        // WebP: another canvas than its picture, two pictures, and a moving one.
        let canvas = chunk(b"VP8X", &[0, 0, 0, 0, 23, 0, 0, 29, 0, 0]);
        assert!(picture_size(&riff(&[canvas.clone(), lossy(24, 30)])).is_some());
        for bad in [
            vec![canvas.clone(), lossy(2000, 30)],
            vec![canvas.clone(), lossy(24, 30), lossy(24, 30)],
            vec![canvas.clone(), canvas.clone(), lossy(24, 30)],
            vec![canvas.clone(), chunk(b"ANIM", &[0; 6]), lossy(24, 30)],
            vec![canvas],
        ] {
            assert_eq!(picture_size(&riff(&bad)), None);
        }
    }
}
