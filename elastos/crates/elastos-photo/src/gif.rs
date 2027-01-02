//! GIF: the first picture of the file. It does not move here.

use crate::shrink::Shrink;
use crate::{held, small16, Fit, Head, Picture, Unshown};

pub(crate) fn head(bytes: &[u8]) -> Result<Head, Unshown> {
    let (Some(width), Some(height)) = (small16(bytes, 6), small16(bytes, 8)) else {
        return Err(Unshown::Damaged);
    };
    Ok(Head {
        width: width.into(),
        height: height.into(),
        turn: 1,
        taken: None,
        can_turn: false,
    })
}

fn colours(bytes: &[u8], at: usize, flags: u8) -> Option<(&[u8], usize)> {
    if flags & 0x80 == 0 {
        return Some((&[], at));
    }
    let end = at + 3 * (2 << (flags & 7));
    Some((bytes.get(at..end)?, end))
}

pub(crate) fn picture(bytes: &[u8], fit: Fit) -> Result<Picture, Unshown> {
    let size = head(bytes)?;
    let (width, height) = held(size.width, size.height)?;
    let flags = *bytes.get(10).ok_or(Unshown::Damaged)?;
    let (shared, mut at) = colours(bytes, 13, flags).ok_or(Unshown::Damaged)?;
    let mut clear = None;
    loop {
        match *bytes.get(at).ok_or(Unshown::Damaged)? {
            0x21 => {
                if bytes.get(at + 1) == Some(&0xF9) {
                    if let Some([4, flags, _, _, place]) = bytes.get(at + 2..at + 7) {
                        clear = (flags & 1 == 1).then_some(*place);
                    }
                }
                at += 2;
                while let Some(&length) = bytes.get(at) {
                    at += 1 + usize::from(length);
                    if length == 0 {
                        break;
                    }
                }
            }
            0x2C => break,
            _ => return Err(Unshown::Damaged),
        }
    }
    let side = |nth: usize| {
        small16(bytes, at + 1 + nth * 2)
            .map(usize::from)
            .ok_or(Unshown::Damaged)
    };
    let (left, top, across, down) = (side(0)?, side(1)?, side(2)?, side(3)?);
    held(across as u32, down as u32)?;
    let flags = *bytes.get(at + 9).ok_or(Unshown::Damaged)?;
    let (own, start) = colours(bytes, at + 10, flags).ok_or(Unshown::Damaged)?;
    let table = if own.is_empty() { shared } else { own };
    let places = unpack(bytes, start, across * down).ok_or(Unshown::Damaged)?;
    if places.is_empty() {
        return Err(Unshown::Damaged);
    }

    let mut whole = vec![0xFF; width * height * 3];
    // In steps: every eighth row, the ones between, and so on.
    let rows: Vec<usize> = match flags & 0x40 {
        0 => (0..down).collect(),
        _ => [(0, 8), (4, 8), (2, 4), (1, 2)]
            .into_iter()
            .flat_map(|(from, step)| (from..down).step_by(step))
            .collect(),
    };
    for (line, y) in places.chunks(across).zip(rows) {
        for (x, place) in line.iter().enumerate() {
            let (x, y) = (left + x, top + y);
            let colour = table
                .get(usize::from(*place) * 3..)
                .and_then(|rest| rest.get(..3));
            if let (Some(colour), true) = (colour, x < width && y < height && Some(*place) != clear)
            {
                whole[(y * width + x) * 3..][..3].copy_from_slice(colour);
            }
        }
    }
    let mut small = Shrink::new((width, height), fit);
    whole
        .chunks_exact(width * 3)
        .for_each(|line| small.row(line));
    let mut picture = small.finish();
    picture.whole = places.len() == across * down;
    Ok(picture)
}

/// The points as places in the table of colours, as many as there are.
fn unpack(bytes: &[u8], start: usize, count: usize) -> Option<Vec<u8>> {
    let least = u32::from(*bytes.get(start)?);
    if !(1..=8).contains(&least) {
        return None;
    }
    let (clear, end) = (1u16 << least, (1u16 << least) + 1);
    let mut before = [0u16; 4096];
    let mut last = [0u8; 4096];
    let mut length = [0u16; 4096];
    for place in 0..clear {
        last[usize::from(place)] = place as u8;
        length[usize::from(place)] = 1;
    }
    let mut points: Vec<u8> = Vec::with_capacity(count);
    let (mut size, mut next, mut previous) = (least + 1, end + 1, None::<u16>);
    let (mut bits, mut have) = (0u32, 0u32);
    let mut at = start + 1;
    'blocks: while let Some(&many) = bytes.get(at) {
        let block_end = at + 1 + usize::from(many);
        let block = bytes.get(at + 1..block_end.min(bytes.len()))?;
        at = block_end;
        if many == 0 {
            break;
        }
        for byte in block {
            bits |= u32::from(*byte) << have;
            have += 8;
            while have >= size {
                let code = (bits & ((1 << size) - 1)) as u16;
                bits >>= size;
                have -= size;
                if code == clear {
                    (size, next, previous) = (least + 1, end + 1, None);
                    continue;
                }
                if code == end || points.len() >= count {
                    break 'blocks;
                }
                // A code may name the word that it completes itself.
                let known = if code < next {
                    code
                } else {
                    previous.filter(|_| code == next)?
                };
                let long = usize::from(length[usize::from(known)]);
                let from = points.len();
                points.resize(from + long, 0);
                let mut word = known;
                for point in points[from..].iter_mut().rev() {
                    *point = last[usize::from(word)];
                    word = before[usize::from(word)];
                }
                let first = points[from];
                if code == next {
                    points.push(first);
                }
                if let (Some(previous), true) = (previous, next < 4096) {
                    let new = usize::from(next);
                    before[new] = previous;
                    last[new] = first;
                    length[new] = length[usize::from(previous)].saturating_add(1);
                    next += 1;
                    if next == 1 << size && size < 12 {
                        size += 1;
                    }
                }
                previous = Some(code);
            }
        }
    }
    points.truncate(count);
    Some(points)
}
