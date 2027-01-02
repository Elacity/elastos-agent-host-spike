//! PNG: every colour kind and depth, in one go or in seven steps.

use crate::shrink::Shrink;
use crate::{big32, exif, held, Fit, Head, Picture, Unshown};
use flate2::read::ZlibDecoder;
use std::io::Read;

pub(crate) const SIGN: &[u8] = b"\x89PNG\r\n\x1a\n";
/// A line of more points than this is no photo, and neither is one of more
/// lines. A few bytes can claim them, and each takes memory before it is read.
const LONGEST_SIDE: u32 = 200_000;

struct Lines {
    width: u32,
    height: u32,
    depth: u8,
    kind: u8,
    in_steps: bool,
}

/// The parts of the file, one after the other: name and content.
fn parts(bytes: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut at = SIGN.len();
    std::iter::from_fn(move || {
        let length = big32(bytes, at)? as usize;
        let name = bytes.get(at + 4..at + 8)?;
        let end = (at + 8).checked_add(length)?;
        // The last part of a file that was cut off still holds something.
        let body = bytes.get(at + 8..end.min(bytes.len()))?;
        at = end.checked_add(4)?;
        Some((name, body))
    })
}

fn lines(bytes: &[u8]) -> Result<Lines, Unshown> {
    let (name, body) = parts(bytes).next().ok_or(Unshown::Damaged)?;
    let (Some(width), Some(height)) = (big32(body, 0), big32(body, 4)) else {
        return Err(Unshown::Damaged);
    };
    let &[depth, kind, 0, 0, steps] = body.get(8..13).ok_or(Unshown::Damaged)? else {
        return Err(Unshown::Damaged);
    };
    let fits = match kind {
        0 => matches!(depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(depth, 1 | 2 | 4 | 8),
        2 | 4 | 6 => matches!(depth, 8 | 16),
        _ => false,
    };
    if name != b"IHDR" || !fits || steps > 1 || width.max(height) > LONGEST_SIDE {
        return Err(Unshown::Damaged);
    }
    Ok(Lines {
        width,
        height,
        depth,
        kind,
        in_steps: steps == 1,
    })
}

pub(crate) fn head(bytes: &[u8]) -> Result<Head, Unshown> {
    let lines = lines(bytes)?;
    let note = parts(bytes)
        .find(|part| part.0 == b"eXIf")
        .map(|part| exif::read(part.1))
        .unwrap_or_default();
    Ok(Head {
        width: lines.width,
        height: lines.height,
        turn: note.turn.unwrap_or(1),
        taken: note.taken,
        can_turn: false,
    })
}

/// The packed points, which may stand in many parts.
struct Packed<'a> {
    parts: Vec<&'a [u8]>,
}

impl Read for Packed<'_> {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        while let Some(part) = self.parts.last_mut() {
            let count = part.read(to)?;
            if count > 0 || to.is_empty() {
                return Ok(count);
            }
            self.parts.pop();
        }
        Ok(0)
    }
}

pub(crate) fn picture(bytes: &[u8], fit: Fit) -> Result<Picture, Unshown> {
    let lines = lines(bytes)?;
    let mut colours = Vec::new();
    let mut clear: &[u8] = &[];
    let mut packed = Vec::new();
    for (name, body) in parts(bytes) {
        match name {
            b"PLTE" => colours = body.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
            b"tRNS" => clear = body,
            b"IDAT" => packed.push(body),
            _ => {}
        }
    }
    packed.reverse();
    let mut points = Points {
        packed: ZlibDecoder::new(Packed { parts: packed }),
        colours,
        clear,
        lines: &lines,
    };
    let (width, height) = (lines.width as usize, lines.height as usize);
    if !lines.in_steps {
        let mut small = Shrink::new((width, height), fit);
        let mut line = vec![0; width * 3];
        let mut row = Row::new(&lines, width);
        for nth in 0..height {
            if points.row(&mut row, width, &mut line).is_none() {
                if nth == 0 {
                    return Err(Unshown::Damaged);
                }
                break;
            }
            small.row(&line);
        }
        return Ok(small.finish());
    }

    let (width, height) = held(lines.width, lines.height)?;
    let mut whole = vec![0x80; width * height * 3];
    let mut complete = true;
    // Where each step begins and how far apart its points stand.
    let steps = [
        (0, 0, 8, 8),
        (4, 0, 8, 8),
        (0, 4, 4, 8),
        (2, 0, 4, 4),
        (0, 2, 2, 4),
        (1, 0, 2, 2),
        (0, 1, 1, 2),
    ];
    'steps: for (nth, (left, top, across, down)) in steps.into_iter().enumerate() {
        let count = width.saturating_sub(left).div_ceil(across);
        if count == 0 {
            continue;
        }
        let mut line = vec![0; count * 3];
        let mut row = Row::new(&lines, count);
        for y in (top..height).step_by(down) {
            if points.row(&mut row, count, &mut line).is_none() {
                if (nth, y) == (0, top) {
                    return Err(Unshown::Damaged);
                }
                complete = false;
                break 'steps;
            }
            for (point, x) in line.chunks_exact(3).zip((left..width).step_by(across)) {
                whole[(y * width + x) * 3..][..3].copy_from_slice(point);
            }
        }
    }
    let mut small = Shrink::new((width, height), fit);
    whole
        .chunks_exact(width * 3)
        .for_each(|line| small.row(line));
    let mut picture = small.finish();
    picture.whole = complete;
    Ok(picture)
}

struct Row {
    now: Vec<u8>,
    before: Vec<u8>,
    /// Bytes from one point to the next.
    point: usize,
}

impl Row {
    fn new(lines: &Lines, width: usize) -> Self {
        let bits = usize::from(lines.depth) * values(lines.kind);
        let length = (width * bits).div_ceil(8);
        Self {
            now: vec![0; length],
            before: vec![0; length],
            point: (bits / 8).max(1),
        }
    }
}

fn values(kind: u8) -> usize {
    match kind {
        2 => 3,
        4 => 2,
        6 => 4,
        _ => 1,
    }
}

struct Points<'a> {
    packed: ZlibDecoder<Packed<'a>>,
    colours: Vec<[u8; 3]>,
    clear: &'a [u8],
    lines: &'a Lines,
}

impl Points<'_> {
    /// The next row as red, green and blue. See-through points stand on white.
    fn row(&mut self, row: &mut Row, width: usize, to: &mut [u8]) -> Option<()> {
        let mut filter = [0];
        self.packed.read_exact(&mut filter).ok()?;
        std::mem::swap(&mut row.now, &mut row.before);
        self.packed.read_exact(&mut row.now).ok()?;
        let point = row.point;
        for at in 0..row.now.len() {
            let left = if at >= point { row.now[at - point] } else { 0 };
            let above = row.before[at];
            let corner = if at >= point {
                row.before[at - point]
            } else {
                0
            };
            let guess = match filter[0] {
                0 => 0,
                1 => left,
                2 => above,
                3 => ((u16::from(left) + u16::from(above)) / 2) as u8,
                4 => nearest(left, above, corner),
                _ => return None,
            };
            row.now[at] = row.now[at].wrapping_add(guess);
        }

        let depth = usize::from(self.lines.depth);
        let many = values(self.lines.kind);
        // One value of 0 to 255, or a place in the table of colours.
        let raw = |nth: usize| -> u8 {
            match depth {
                8 => row.now[nth],
                16 => row.now[nth * 2],
                _ => {
                    let bit = nth * depth;
                    let shift = 8 - depth - bit % 8;
                    (row.now[bit / 8] >> shift) & ((1 << depth) - 1)
                }
            }
        };
        let wide = |nth: usize| -> u16 {
            match depth {
                16 => u16::from_be_bytes([row.now[nth * 2], row.now[nth * 2 + 1]]),
                _ => u16::from(raw(nth)),
            }
        };
        let clear_value = |nth: usize| crate::big16(self.clear, nth * 2);
        for (x, to) in to.chunks_exact_mut(3).enumerate().take(width) {
            let first = x * many;
            let (rgb, solid) = match self.lines.kind {
                0 => {
                    let most = if depth < 8 { (1u16 << depth) - 1 } else { 255 };
                    let grey = (u16::from(raw(first)) * 255 / most) as u8;
                    let clear = !self.clear.is_empty() && clear_value(0) == Some(wide(first));
                    ([grey; 3], if clear { 0 } else { 255 })
                }
                2 => {
                    let clear = !self.clear.is_empty()
                        && (0..3).all(|nth| clear_value(nth) == Some(wide(first + nth)));
                    let rgb = [raw(first), raw(first + 1), raw(first + 2)];
                    (rgb, if clear { 0 } else { 255 })
                }
                3 => {
                    let nth = usize::from(raw(first));
                    let rgb = self.colours.get(nth).copied().unwrap_or_default();
                    (rgb, self.clear.get(nth).copied().unwrap_or(255))
                }
                4 => ([raw(first); 3], raw(first + 1)),
                _ => ([raw(first), raw(first + 1), raw(first + 2)], raw(first + 3)),
            };
            for (to, colour) in to.iter_mut().zip(rgb) {
                *to = on_white(colour, solid);
            }
        }
        Some(())
    }
}

pub(crate) fn on_white(colour: u8, solid: u8) -> u8 {
    let solid = u32::from(solid);
    ((u32::from(colour) * solid + 255 * (255 - solid) + 127) / 255) as u8
}

fn nearest(left: u8, above: u8, corner: u8) -> u8 {
    let guess = i16::from(left) + i16::from(above) - i16::from(corner);
    let far = |from: u8| (guess - i16::from(from)).abs();
    if far(left) <= far(above) && far(left) <= far(corner) {
        left
    } else if far(above) <= far(corner) {
        above
    } else {
        corner
    }
}
