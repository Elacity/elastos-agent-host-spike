//! WebP: with loss and without, still pictures and the first one of a moving
//! picture.

use crate::shrink::Shrink;
use crate::{exif, held, png, small16, small32, Fit, Head, Picture, Unshown};

mod lossless;
mod lossy;
mod tables;

/// Whole points: red, green, blue, and how solid.
type Points = Vec<[u8; 4]>;

/// The parts of the file, one after the other: name and content.
fn parts(bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let name = bytes.get(at..at + 4)?;
        let length = small32(bytes, at + 4)? as usize;
        let end = (at + 8).checked_add(length)?;
        // The last part of a file that was cut off still holds something.
        let body = bytes.get(at + 8..end.min(bytes.len()))?;
        at = end.checked_add(length % 2)?;
        Some((name, body))
    })
}

struct Still<'a> {
    width: u32,
    height: u32,
    lossless: bool,
    body: &'a [u8],
    solid: Option<&'a [u8]>,
}

fn still(bytes: &[u8]) -> Result<Still<'_>, Unshown> {
    let mut solid = None;
    for (name, body) in parts(bytes) {
        match name {
            b"ALPH" => solid = Some(body),
            b"ANMF" => return still(body.get(16..).ok_or(Unshown::Damaged)?),
            b"VP8 " => {
                let side = |at| small16(body, at).map(|side| u32::from(side & 0x3FFF));
                let (Some(width), Some(height)) = (side(6), side(8)) else {
                    return Err(Unshown::Damaged);
                };
                if body.get(3..6) != Some(b"\x9D\x01\x2A") || body[0] & 1 != 0 {
                    return Err(Unshown::Damaged);
                }
                return Ok(Still {
                    width,
                    height,
                    lossless: false,
                    body,
                    solid,
                });
            }
            b"VP8L" => {
                let packed = small32(body, 1).ok_or(Unshown::Damaged)?;
                if body[0] != 0x2F || packed >> 29 != 0 {
                    return Err(Unshown::Damaged);
                }
                return Ok(Still {
                    width: (packed & 0x3FFF) + 1,
                    height: ((packed >> 14) & 0x3FFF) + 1,
                    lossless: true,
                    body: &body[5..],
                    solid: None,
                });
            }
            _ => {}
        }
    }
    Err(Unshown::Damaged)
}

pub(crate) fn head(bytes: &[u8]) -> Result<Head, Unshown> {
    let parts_of_all = bytes.get(12..).ok_or(Unshown::Damaged)?;
    let still = still(parts_of_all)?;
    let note = parts(parts_of_all)
        .find(|part| part.0 == b"EXIF")
        .map(|part| exif::read(part.1.strip_prefix(b"Exif\0\0").unwrap_or(part.1)))
        .unwrap_or_default();
    Ok(Head {
        width: still.width,
        height: still.height,
        turn: note.turn.unwrap_or(1),
        taken: note.taken,
        can_turn: false,
    })
}

pub(crate) fn picture(bytes: &[u8], fit: Fit) -> Result<Picture, Unshown> {
    let still = still(bytes.get(12..).ok_or(Unshown::Damaged)?)?;
    let (width, height) = held(still.width, still.height)?;
    let mut small = Shrink::new((width, height), fit);
    let mut line = vec![0; width * 3];
    let whole = if still.lossless {
        let (points, whole) =
            lossless::unpack(still.body, width, height).ok_or(Unshown::Damaged)?;
        for row in points.chunks_exact(width) {
            for (to, [red, green, blue, solid]) in line.chunks_exact_mut(3).zip(row) {
                let on = |colour: &u8| png::on_white(*colour, *solid);
                to.copy_from_slice(&[on(red), on(green), on(blue)]);
            }
            small.row(&line);
        }
        whole
    } else {
        let frame = lossy::unpack(still.body, width, height).ok_or(Unshown::Damaged)?;
        let solid = still
            .solid
            .and_then(|solid| see_through(solid, width, height));
        for y in 0..height {
            for (x, to) in line.chunks_exact_mut(3).enumerate() {
                let mut rgb = frame.point(x, y);
                if let Some(solid) = &solid {
                    rgb = rgb.map(|colour| png::on_white(colour, solid[y * width + x]));
                }
                to.copy_from_slice(&rgb);
            }
            small.row(&line);
        }
        frame.whole
    };
    let mut picture = small.finish();
    picture.whole = whole;
    Ok(picture)
}

/// How solid each point of a picture with loss is.
fn see_through(body: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let (&head, body) = body.split_first()?;
    let mut solid = match head & 3 {
        0 => body.get(..width * height)?.to_vec(),
        1 => {
            let (points, whole) = lossless::unpack(body, width, height)?;
            whole.then(|| points.iter().map(|point| point[1]).collect())?
        }
        _ => return None,
    };
    let filter = (head >> 2) & 3;
    if filter == 0 {
        return Some(solid);
    }
    for y in 0..height {
        for x in 0..width {
            let at = y * width + x;
            let guess = match (x, y) {
                (0, 0) => 0,
                (_, 0) => solid[at - 1],
                (0, _) => solid[at - width],
                _ => {
                    let (left, above) = (solid[at - 1], solid[at - width]);
                    let corner = i16::from(solid[at - width - 1]);
                    let both = i16::from(left) + i16::from(above) - corner;
                    match filter {
                        1 => left,
                        2 => above,
                        _ => both.clamp(0, 255) as u8,
                    }
                }
            };
            solid[at] = solid[at].wrapping_add(guess);
        }
    }
    Some(solid)
}
