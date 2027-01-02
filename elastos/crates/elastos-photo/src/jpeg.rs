//! JPEG: every kind a camera or a website writes (in one go or in steps, with
//! or without restarts, grey, colour or print colours).
//!
//! A photo of 12 megapixels is unpacked straight to an eighth, a quarter or a
//! half of its size where that is enough. The first number of each block of
//! 8 by 8 points is the block's mean, so at an eighth nothing else is needed.

use crate::shrink::Shrink;
use crate::{big16, exif, Fit, Head, Picture, Unshown};

const EXIF: &[u8] = b"Exif\0\0";
const COLOURS: &[u8] = b"ICC_PROFILE\0\x01\x01";
/// A longer table of colours is left out: it would outweigh the small picture.
const LONGEST_COLOURS: usize = 4 * 1024;
/// Numbers kept of a photo that comes in steps, two bytes each.
const MOST_KEPT: usize = 128 * 1024 * 1024;
/// Less than this part of a photo (one in sixteen) is no picture of it.
const LEAST_PART: usize = 16;
/// A photo in steps has about ten.
const MOST_SCANS: usize = 100;

const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// One part of the file: its mark and what stands in it.
struct Part<'a> {
    mark: u8,
    at: usize,
    body: &'a [u8],
}

/// The next part from `at` on. Fill bytes and packed points are passed over.
fn next_part(bytes: &[u8], mut at: usize) -> Option<Part<'_>> {
    loop {
        at += bytes.get(at..)?.iter().position(|byte| *byte == 0xFF)?;
        match *bytes.get(at + 1)? {
            0xFF => at += 1,
            0x00 | 0x01 | 0xD0..=0xD8 => at += 2,
            0xD9 => {
                return Some(Part {
                    mark: 0xD9,
                    at,
                    body: &[],
                })
            }
            mark => {
                let length = usize::from(big16(bytes, at + 2)?);
                let end = (at + 2).checked_add(length)?;
                let body = bytes.get(at + 4..end)?;
                return Some(Part { mark, at, body });
            }
        }
    }
}

fn is_frame(mark: u8) -> bool {
    matches!(mark, 0xC0..=0xCF) && !matches!(mark, 0xC4 | 0xC8 | 0xCC)
}

pub(crate) fn head(bytes: &[u8]) -> Result<Head, Unshown> {
    let mut at = 2;
    let mut note = exif::Note::default();
    let mut has_note = false;
    while let Some(part) = next_part(bytes, at) {
        at = part.at + 4 + part.body.len();
        if part.mark == 0xE1 && !has_note {
            if let Some(tiff) = part.body.strip_prefix(EXIF) {
                (has_note, note) = (true, exif::read(tiff));
            }
        }
        if is_frame(part.mark) {
            let side = |at| big16(part.body, at).map(u32::from);
            let (Some(height), Some(width)) = (side(1), side(3)) else {
                break;
            };
            if height == 0 {
                // The height comes at the end. No camera does this.
                return Err(Unshown::OtherKind);
            }
            return Ok(Head {
                width,
                height,
                turn: note.turn.unwrap_or(1),
                taken: note.taken,
                can_turn: true,
            });
        }
        if matches!(part.mark, 0xD9 | 0xDA) {
            break;
        }
    }
    Err(Unshown::Damaged)
}

pub(crate) fn turned(bytes: &[u8], quarters: u8) -> Option<Vec<u8>> {
    let now = head(bytes).ok()?.turn;
    let turn = crate::turn_on(now, quarters);
    // After the part that says "JFIF", where every reader looks for it.
    let mut place = 2;
    let mut at = 2;
    loop {
        let part = next_part(bytes, at)?;
        let end = part.at + 4 + part.body.len();
        if let (0xE1, Some(tiff)) = (part.mark, part.body.strip_prefix(EXIF)) {
            let note = exif::with_turn(tiff, turn)?;
            return replace(bytes, part.at..end, &note);
        }
        if part.mark == 0xE0 && part.at == place {
            place = end;
        }
        if is_frame(part.mark) || matches!(part.mark, 0xD9 | 0xDA) {
            return replace(bytes, place..place, &exif::only_turn(turn));
        }
        at = end;
    }
}

fn replace(bytes: &[u8], place: std::ops::Range<usize>, note: &[u8]) -> Option<Vec<u8>> {
    let length = u16::try_from(2 + EXIF.len() + note.len()).ok()?;
    let mut new = Vec::with_capacity(bytes.len() + note.len() + 10);
    new.extend_from_slice(bytes.get(..place.start)?);
    new.extend([0xFF, 0xE1]);
    new.extend(length.to_be_bytes());
    new.extend_from_slice(EXIF);
    new.extend_from_slice(note);
    new.extend_from_slice(bytes.get(place.end..)?);
    Some(new)
}

/// A table of codes of different lengths.
struct Codes {
    /// By the next nine bits: the symbol and how long its code is, 0 when longer.
    short: Vec<(u8, u8)>,
    /// By length: the first code, how many there are, and where they stand.
    first: [u32; 17],
    count: [u32; 17],
    start: [u32; 17],
    symbols: Vec<u8>,
}

const SHORT: u32 = 9;

impl Codes {
    fn new(counts: &[u8], symbols: &[u8]) -> Option<Self> {
        let mut codes = Self {
            short: vec![(0, 0); 1 << SHORT],
            first: [0; 17],
            count: [0; 17],
            start: [0; 17],
            symbols: symbols.to_vec(),
        };
        let (mut code, mut start) = (0u32, 0u32);
        for length in 1..=16usize {
            let count = u32::from(counts[length - 1]);
            codes.first[length] = code;
            codes.count[length] = count;
            codes.start[length] = start;
            if code + count > 1 << length {
                return None;
            }
            if length as u32 <= SHORT {
                let shift = SHORT - length as u32;
                for one in 0..count {
                    let from = ((code + one) << shift) as usize;
                    let symbol = *symbols.get((start + one) as usize)?;
                    codes.short[from..from + (1 << shift)].fill((symbol, length as u8));
                }
            }
            code = (code + count) << 1;
            start += count;
        }
        Some(codes)
    }
}

/// The packed points, bit by bit. After their end only zeros come, and
/// [`Bits::ended`] says so.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
    bits: u64,
    left: u32,
    invented: u32,
}

impl<'a> Bits<'a> {
    fn new(bytes: &'a [u8], at: usize) -> Self {
        Self {
            bytes,
            at,
            bits: 0,
            left: 0,
            invented: 0,
        }
    }

    fn fill(&mut self) {
        while self.left <= 48 {
            let byte = match (self.bytes.get(self.at), self.bytes.get(self.at + 1)) {
                (Some(0xFF), Some(0x00)) => {
                    self.at += 2;
                    0xFF
                }
                (Some(0xFF), _) | (None, _) => {
                    self.invented += 8;
                    0
                }
                (Some(byte), _) => {
                    self.at += 1;
                    *byte
                }
            };
            self.bits = (self.bits << 8) | u64::from(byte);
            self.left += 8;
        }
    }

    fn ended(&self) -> bool {
        self.invented > self.left
    }

    fn look(&mut self, count: u32) -> u32 {
        if self.left < count {
            self.fill();
        }
        ((self.bits >> (self.left - count)) & ((1 << count) - 1)) as u32
    }

    fn take(&mut self, count: u32) -> u32 {
        if count == 0 {
            return 0;
        }
        let bits = self.look(count);
        self.left -= count;
        bits
    }

    fn symbol(&mut self, codes: &Codes) -> Option<u8> {
        let next = self.look(16);
        let (symbol, length) = codes.short[(next >> (16 - SHORT)) as usize];
        if length > 0 {
            self.left -= u32::from(length);
            return Some(symbol);
        }
        for length in SHORT + 1..=16 {
            let code = next >> (16 - length);
            let at = length as usize;
            let nth = code.wrapping_sub(codes.first[at]);
            if nth < codes.count[at] {
                self.left -= length;
                return codes.symbols.get((codes.start[at] + nth) as usize).copied();
            }
        }
        None
    }

    /// A number of `size` bits, whose first bit says its sign.
    fn number(&mut self, size: u32) -> i32 {
        if size == 0 {
            return 0;
        }
        let bits = self.take(size) as i32;
        match bits < 1 << (size - 1) {
            true => bits - (1 << size) + 1,
            false => bits,
        }
    }
}

struct Part8 {
    id: u8,
    /// How many blocks of it one unit holds, across and down.
    across: usize,
    down: usize,
    steps: usize,
    /// Blocks that the photo needs, and blocks that whole units fill.
    needs: (usize, usize),
    fills: (usize, usize),
    /// How many points across and down one block gives.
    out: (usize, usize),
    points: Vec<u8>,
    kept: Vec<i16>,
    /// The table of steps as it stood at the first scan.
    step: Option<[f32; 64]>,
    before: i32,
    first_codes: usize,
    other_codes: usize,
}

struct Frame {
    width: usize,
    height: usize,
    in_steps: bool,
    most: (usize, usize),
    units: (usize, usize),
    parts: Vec<Part8>,
}

/// One pass over the photo: which numbers of each block it brings.
struct Pass {
    from: usize,
    to: usize,
    high: u32,
    low: u32,
}

pub(crate) fn picture(bytes: &[u8], fit: Fit) -> Result<Picture, Unshown> {
    let mut reader = Reader {
        steps: [None; 4],
        first: [None, None, None, None],
        other: [None, None, None, None],
        restart: 0,
        frame: None,
        adobe: None,
        colours: None,
        whole: true,
        waves: waves(),
    };
    reader.read(bytes, fit)?;
    reader.draw(fit)
}

struct Reader {
    steps: [Option<[f32; 64]>; 4],
    first: [Option<Codes>; 4],
    other: [Option<Codes>; 4],
    restart: usize,
    frame: Option<Frame>,
    adobe: Option<u8>,
    colours: Option<Vec<u8>>,
    whole: bool,
    waves: [[[f32; 8]; 8]; 4],
}

/// For 1, 2, 4 and 8 points: how much each wave adds to each point.
fn waves() -> [[[f32; 8]; 8]; 4] {
    std::array::from_fn(|size| {
        let points = 1usize << size;
        std::array::from_fn(|wave| {
            std::array::from_fn(|point| {
                if wave >= points || point >= points {
                    return 0.0;
                }
                let angle = (2 * point + 1) as f64 * wave as f64 * std::f64::consts::PI
                    / (2 * points) as f64;
                let height = if wave == 0 { 0.5f64.sqrt() } else { 1.0 };
                (0.5 * height * angle.cos()) as f32
            })
        })
    })
}

impl Reader {
    fn read(&mut self, bytes: &[u8], fit: Fit) -> Result<(), Unshown> {
        let mut at = 2;
        let mut scans = 0;
        while let Some(part) = next_part(bytes, at) {
            let end = part.at + 4 + part.body.len();
            at = end;
            match part.mark {
                0xD9 => {
                    return match scans {
                        0 => Err(Unshown::Damaged),
                        _ => Ok(()),
                    }
                }
                0xDB => self.read_steps(part.body).ok_or(Unshown::Damaged)?,
                0xC4 => self.read_codes(part.body).ok_or(Unshown::Damaged)?,
                0xDD => {
                    self.restart = usize::from(big16(part.body, 0).ok_or(Unshown::Damaged)?);
                }
                0xEE if part.body.starts_with(b"Adobe") => {
                    self.adobe = part.body.get(11).copied();
                }
                0xE2 => {
                    if let Some(table) = part.body.strip_prefix(COLOURS) {
                        if table.len() <= LONGEST_COLOURS {
                            self.colours = Some(table.to_vec());
                        }
                    }
                }
                mark if is_frame(mark) => {
                    if self.frame.is_some() {
                        return Err(Unshown::OtherKind);
                    }
                    self.frame = Some(read_frame(mark, part.body, fit)?);
                }
                0xDA => {
                    scans += 1;
                    if scans > MOST_SCANS {
                        return Err(Unshown::Damaged);
                    }
                    let (reached, good) = self.scan(bytes, part.body, end)?;
                    at = reached;
                    if !good {
                        self.whole = false;
                        // One scan holds the rest of a photo in one go.
                        if !self.frame.as_ref().is_some_and(|frame| frame.in_steps) {
                            return Ok(());
                        }
                    }
                }
                _ => {}
            }
        }
        // The end is missing.
        if scans == 0 {
            return Err(Unshown::Damaged);
        }
        Ok(())
    }

    fn read_steps(&mut self, mut body: &[u8]) -> Option<()> {
        while let Some((&head, rest)) = body.split_first() {
            let wide = head >> 4 != 0;
            let table = self.steps.get_mut(usize::from(head & 15))?;
            let mut steps = [0.0; 64];
            for (nth, place) in ZIGZAG.iter().enumerate() {
                steps[usize::from(*place)] = match wide {
                    true => f32::from(big16(rest, nth * 2)?),
                    false => f32::from(*rest.get(nth)?),
                };
            }
            *table = Some(steps);
            body = rest.get(if wide { 128 } else { 64 }..)?;
        }
        Some(())
    }

    fn read_codes(&mut self, mut body: &[u8]) -> Option<()> {
        while let Some((&head, rest)) = body.split_first() {
            let counts = rest.get(..16)?;
            let many = counts
                .iter()
                .map(|count| usize::from(*count))
                .sum::<usize>();
            let codes = Codes::new(counts, rest.get(16..16 + many)?)?;
            let table = match head >> 4 {
                0 => &mut self.first,
                1 => &mut self.other,
                _ => return None,
            };
            *table.get_mut(usize::from(head & 15))? = Some(codes);
            body = &rest[16 + many..];
        }
        Some(())
    }

    /// Reads one scan. Answers where the next part may begin, and whether
    /// every block of the scan came.
    fn scan(&mut self, bytes: &[u8], body: &[u8], from: usize) -> Result<(usize, bool), Unshown> {
        let frame = self.frame.as_mut().ok_or(Unshown::Damaged)?;
        let count = usize::from(*body.first().ok_or(Unshown::Damaged)?);
        let rest = body.get(1 + count * 2..).ok_or(Unshown::Damaged)?;
        let mut chosen = Vec::with_capacity(count);
        for pair in body[1..1 + count * 2].chunks_exact(2) {
            let index = frame
                .parts
                .iter()
                .position(|part| part.id == pair[0])
                .ok_or(Unshown::Damaged)?;
            if chosen.contains(&index) || pair[1] >> 4 > 3 || pair[1] & 15 > 3 {
                return Err(Unshown::Damaged);
            }
            let part = &mut frame.parts[index];
            part.first_codes = usize::from(pair[1] >> 4);
            part.other_codes = usize::from(pair[1] & 15);
            if part.step.is_none() {
                part.step = Some(self.steps[part.steps].ok_or(Unshown::Damaged)?);
            }
            chosen.push(index);
        }
        let &[spectral, spectral_end, bits] = rest.get(..3).ok_or(Unshown::Damaged)? else {
            return Err(Unshown::Damaged);
        };
        let pass = match frame.in_steps {
            true => Pass {
                from: usize::from(spectral),
                to: usize::from(spectral_end),
                high: u32::from(bits >> 4),
                low: u32::from(bits & 15),
            },
            false => Pass {
                from: 0,
                to: 63,
                high: 0,
                low: 0,
            },
        };
        let first_only = pass.from == 0 && pass.to == 0;
        if chosen.is_empty()
            || pass.to > 63
            || pass.from > pass.to
            || pass.low > 13
            || (frame.in_steps && !first_only && (pass.from == 0 || chosen.len() != 1))
        {
            return Err(Unshown::Damaged);
        }
        // Where the first number of a block is enough, the others are not read.
        if frame.in_steps && !first_only && frame.parts[chosen[0]].out == (1, 1) {
            return Ok((from, true));
        }

        let single = chosen.len() == 1;
        let (across, down) = match single {
            true => frame.parts[chosen[0]].needs,
            false => frame.units,
        };
        let total = across * down;
        let mut bits = Bits::new(bytes, from);
        let mut skip = 0u32;
        let mut good = true;
        let mut unit = 0;
        while unit < total {
            if self.restart > 0 && unit > 0 && unit % self.restart == 0 {
                match next_restart(bytes, bits.at, unit / self.restart - 1) {
                    Some((at, passed)) => {
                        good &= passed == 0;
                        unit += passed * self.restart;
                        bits = Bits::new(bytes, at);
                    }
                    None => return Ok((bits.at, false)),
                }
                skip = 0;
                for part in &mut frame.parts {
                    part.before = 0;
                }
                if unit >= total {
                    break;
                }
            }
            let (x, y) = (unit % across, unit / across);
            let mut read = true;
            for &index in &chosen {
                let part = &mut frame.parts[index];
                let first = self.first[part.first_codes].as_ref();
                let other = self.other[part.other_codes].as_ref();
                let blocks = if single {
                    (1, 1)
                } else {
                    (part.across, part.down)
                };
                for block in 0..blocks.0 * blocks.1 {
                    let column = x * blocks.0 + block % blocks.0;
                    let row = y * blocks.1 + block / blocks.0;
                    let done = match frame.in_steps {
                        false => one_go(&mut bits, part, (column, row), first, other, &self.waves),
                        true if first_only => {
                            first_number(&mut bits, part, (column, row), first, &pass)
                        }
                        true => {
                            other_numbers(&mut bits, part, (column, row), other, &pass, &mut skip)
                        }
                    };
                    read &= done.is_some();
                }
            }
            if !read || bits.ended() {
                good = false;
                // The next restart begins afresh; without one the rest is lost.
                if self.restart == 0 {
                    if unit * LEAST_PART < total {
                        return Err(Unshown::Damaged);
                    }
                    break;
                }
                unit += self.restart - unit % self.restart;
                continue;
            }
            unit += 1;
        }
        for part in &mut frame.parts {
            part.before = 0;
        }
        Ok((bits.at, good))
    }

    fn draw(self, fit: Fit) -> Result<Picture, Unshown> {
        let Self {
            frame,
            adobe,
            colours,
            whole,
            waves,
            ..
        } = self;
        let mut frame = frame.ok_or(Unshown::Damaged)?;
        if frame.in_steps {
            for part in &mut frame.parts {
                unpack_kept(part, &waves);
            }
        }
        // The first part has the size of the picture at the scale of its blocks.
        let scale = frame.parts.iter().fold((1, 1), |most, part| {
            let across = part.out.0 * part.across;
            let down = part.out.1 * part.down;
            (most.0.max(across), most.1.max(down))
        });
        let size = (
            (frame.width * scale.0).div_ceil(frame.most.0 * 8),
            (frame.height * scale.1).div_ceil(frame.most.1 * 8),
        );
        let mix = Mix::of(&frame.parts, adobe);
        let mut small = Shrink::new(size, fit);
        let mut line = vec![0u8; size.0 * 3];
        for y in 0..size.1 {
            let rows: Vec<(&[u8], usize)> = frame
                .parts
                .iter()
                .map(|part| {
                    let wide = part.fills.0 * part.out.0;
                    let row = y * part.out.1 * part.down / scale.1;
                    (
                        &part.points[row * wide..(row + 1) * wide],
                        part.out.0 * part.across,
                    )
                })
                .collect();
            for (x, point) in line.chunks_exact_mut(3).enumerate() {
                let value = |part: usize| {
                    rows.get(part)
                        .map_or(0x80, |(row, across)| row[x * across / scale.0])
                };
                point.copy_from_slice(&mix.point([value(0), value(1), value(2), value(3)]));
            }
            small.row(&line);
        }
        let mut picture = small.finish();
        picture.whole &= whole;
        picture.colours = colours.filter(|_| matches!(mix, Mix::Ycc | Mix::Rgb));
        Ok(picture)
    }
}

fn read_frame(mark: u8, body: &[u8], fit: Fit) -> Result<Frame, Unshown> {
    // 12 bits a colour, packed without loss, or packed by arithmetic: medicine
    // and archives, no camera.
    if !matches!(mark, 0xC0..=0xC2) || body.first() != Some(&8) {
        return Err(Unshown::OtherKind);
    }
    let side = |at| big16(body, at).map(usize::from).ok_or(Unshown::Damaged);
    let (height, width) = (side(1)?, side(3)?);
    let count = usize::from(*body.get(5).ok_or(Unshown::Damaged)?);
    if width == 0 || height == 0 || !matches!(count, 1 | 3 | 4) {
        return Err(Unshown::OtherKind);
    }
    let in_steps = mark == 0xC2;
    let parts = body.get(6..6 + count * 3).ok_or(Unshown::Damaged)?;
    let sides = |part: &[u8]| (usize::from(part[1] >> 4), usize::from(part[1] & 15));
    let mut most = (1, 1);
    for part in parts.chunks_exact(3) {
        let (across, down) = sides(part);
        if !(1..=4).contains(&across) || !(1..=4).contains(&down) || part[2] > 3 {
            return Err(Unshown::Damaged);
        }
        most = (most.0.max(across), most.1.max(down));
    }
    let units = (width.div_ceil(8 * most.0), height.div_ceil(8 * most.1));
    // The smallest scale that still has enough points for the new picture.
    let want = fit.size(width, height);
    let mut scale = [1usize, 2, 4, 8]
        .into_iter()
        .find(|scale| {
            (width * scale).div_ceil(8) >= want.0 && (height * scale).div_ceil(8) >= want.1
        })
        .unwrap_or(8);
    let blocks = |scale: usize| -> usize {
        parts
            .chunks_exact(3)
            .filter(|part| in_steps && out_of(scale, most, sides(part)) != (1, 1))
            .map(|part| units.0 * units.1 * sides(part).0 * sides(part).1 * 64)
            .sum()
    };
    let held = |scale: usize| (width * scale / 8) as u64 * (height * scale / 8) as u64;
    while scale > 1 && (blocks(scale) > MOST_KEPT / 2 || held(scale) > crate::MOST_HELD_POINTS) {
        scale /= 2;
    }
    let parts = parts
        .chunks_exact(3)
        .map(|part| {
            let (across, down) = sides(part);
            let fills = (units.0 * across, units.1 * down);
            let out = out_of(scale, most, (across, down));
            let numbers = if out == (1, 1) { 1 } else { 64 };
            Part8 {
                id: part[0],
                across,
                down,
                steps: usize::from(part[2]),
                needs: (
                    (width * across).div_ceil(8 * most.0),
                    (height * down).div_ceil(8 * most.1),
                ),
                fills,
                out,
                points: vec![0x80; fills.0 * out.0 * fills.1 * out.1],
                kept: vec![
                    0;
                    if in_steps {
                        fills.0 * fills.1 * numbers
                    } else {
                        0
                    }
                ],
                step: None,
                before: 0,
                first_codes: 0,
                other_codes: 0,
            }
        })
        .collect();
    Ok(Frame {
        width,
        height,
        in_steps,
        most,
        units,
        parts,
    })
}

/// Colours are often kept at half the size. Their blocks give more points then,
/// so that nothing has to be stretched.
fn out_of(scale: usize, most: (usize, usize), part: (usize, usize)) -> (usize, usize) {
    let points = |most: usize, part: usize| match most % part {
        0 if (most / part).is_power_of_two() => (scale * most / part).min(8),
        _ => scale,
    };
    (points(most.0, part.0), points(most.1, part.1))
}

/// The restart after the `last` one. Answers where its points begin and how
/// many restarts are missing before it.
fn next_restart(bytes: &[u8], mut at: usize, last: usize) -> Option<(usize, usize)> {
    loop {
        at += bytes.get(at..)?.iter().position(|byte| *byte == 0xFF)?;
        match *bytes.get(at + 1)? {
            mark @ 0xD0..=0xD7 => {
                let missing = (usize::from(mark - 0xD0) + 8 - last % 8) % 8;
                return Some((at + 2, missing));
            }
            0x00 => at += 2,
            0xFF => at += 1,
            _ => return None,
        }
    }
}

/// A whole block of a photo in one go, straight to its points.
fn one_go(
    bits: &mut Bits<'_>,
    part: &mut Part8,
    (column, row): (usize, usize),
    first: Option<&Codes>,
    other: Option<&Codes>,
    waves: &[[[f32; 8]; 8]; 4],
) -> Option<()> {
    let steps = part.step.as_ref()?;
    let mut block = [0.0f32; 64];
    let size = u32::from(bits.symbol(first?)?);
    if size > 11 {
        return None;
    }
    part.before = part.before.wrapping_add(bits.number(size));
    block[0] = part.before as f32 * steps[0];
    let other = other?;
    let mut flat = true;
    let mut at = 1;
    while at < 64 {
        let symbol = bits.symbol(other)?;
        let (zeros, size) = (usize::from(symbol >> 4), u32::from(symbol & 15));
        if size == 0 {
            if zeros < 15 {
                break;
            }
            at += 16;
            continue;
        }
        at += zeros;
        let place = usize::from(*ZIGZAG.get(at)?);
        block[place] = bits.number(size) as f32 * steps[place];
        flat = false;
        at += 1;
    }
    put(part, (column, row), &block, flat, waves);
    Some(())
}

fn place_kept(part: &Part8, (column, row): (usize, usize)) -> usize {
    let numbers = if part.out == (1, 1) { 1 } else { 64 };
    (row * part.fills.0 + column) * numbers
}

fn first_number(
    bits: &mut Bits<'_>,
    part: &mut Part8,
    place: (usize, usize),
    codes: Option<&Codes>,
    pass: &Pass,
) -> Option<()> {
    let at = place_kept(part, place);
    if pass.high == 0 {
        let size = u32::from(bits.symbol(codes?)?);
        if size > 11 {
            return None;
        }
        part.before = part.before.wrapping_add(bits.number(size));
        part.kept[at] = (part.before << pass.low) as i16;
    } else if bits.take(1) == 1 {
        part.kept[at] |= 1 << pass.low;
    }
    Some(())
}

fn other_numbers(
    bits: &mut Bits<'_>,
    part: &mut Part8,
    place: (usize, usize),
    codes: Option<&Codes>,
    pass: &Pass,
    skip: &mut u32,
) -> Option<()> {
    let from = place_kept(part, place);
    let block = &mut part.kept[from..from + 64];
    let codes = codes?;
    let one = 1i16 << pass.low;
    if pass.high == 0 {
        if *skip > 0 {
            *skip -= 1;
            return Some(());
        }
        let mut at = pass.from;
        while at <= pass.to {
            let symbol = bits.symbol(codes)?;
            let (zeros, size) = (u32::from(symbol >> 4), u32::from(symbol & 15));
            if size == 0 {
                if zeros < 15 {
                    *skip = (1 << zeros) - 1 + bits.take(zeros);
                    break;
                }
                at += 16;
                continue;
            }
            at += zeros as usize;
            let place = usize::from(*ZIGZAG.get(at)?);
            block[place] = (bits.number(size) << pass.low) as i16;
            at += 1;
        }
        return Some(());
    }

    // A pass that makes numbers finer which are there already.
    let finer = |bits: &mut Bits<'_>, number: &mut i16| {
        if bits.take(1) == 1 && *number & one == 0 {
            *number = number.wrapping_add(if *number < 0 { -one } else { one });
        }
    };
    let mut at = pass.from;
    if *skip == 0 {
        while at <= pass.to {
            let symbol = bits.symbol(codes)?;
            let (mut zeros, size) = (u32::from(symbol >> 4), symbol & 15);
            let mut new = 0;
            match size {
                0 if zeros < 15 => {
                    *skip = (1 << zeros) + bits.take(zeros);
                    break;
                }
                0 => {}
                1 => new = if bits.take(1) == 1 { one } else { -one },
                _ => return None,
            }
            while at <= pass.to {
                let number = &mut block[usize::from(ZIGZAG[at])];
                at += 1;
                if *number != 0 {
                    finer(bits, number);
                } else if zeros == 0 {
                    *number = new;
                    break;
                } else {
                    zeros -= 1;
                }
            }
        }
    }
    if *skip > 0 {
        for place in &ZIGZAG[at..=pass.to] {
            let number = &mut block[usize::from(*place)];
            if *number != 0 {
                finer(bits, number);
            }
        }
        *skip -= 1;
    }
    Some(())
}

/// Turns the kept numbers of a photo that came in steps into points.
fn unpack_kept(part: &mut Part8, waves: &[[[f32; 8]; 8]; 4]) {
    let Some(steps) = part.step else {
        return;
    };
    let kept = std::mem::take(&mut part.kept);
    for row in 0..part.fills.1 {
        for column in 0..part.fills.0 {
            let at = place_kept(part, (column, row));
            let mut block = [0.0f32; 64];
            let flat = if part.out == (1, 1) {
                block[0] = f32::from(kept[at]) * steps[0];
                true
            } else {
                let numbers = &kept[at..at + 64];
                for ((value, number), step) in block.iter_mut().zip(numbers).zip(&steps) {
                    *value = f32::from(*number) * step;
                }
                numbers[1..].iter().all(|number| *number == 0)
            };
            put(part, (column, row), &block, flat, waves);
        }
    }
}

/// Adds the waves of one block up to its points.
fn put(
    part: &mut Part8,
    (column, row): (usize, usize),
    block: &[f32; 64],
    flat: bool,
    waves: &[[[f32; 8]; 8]; 4],
) {
    let (across, down) = part.out;
    let wide = part.fills.0 * across;
    let start = row * down * wide + column * across;
    let point = |value: f32| (value + 128.5).clamp(0.0, 255.0) as u8;
    if flat {
        let mean = point(block[0] / 8.0);
        for y in 0..down {
            part.points[start + y * wide..][..across].fill(mean);
        }
        return;
    }
    let level = &waves[across.trailing_zeros() as usize];
    let upright = &waves[down.trailing_zeros() as usize];
    let mut lines = [[0.0f32; 8]; 8];
    for (line, numbers) in lines.iter_mut().zip(block.chunks_exact(8)).take(down) {
        for (number, wave) in numbers.iter().zip(level).take(across) {
            if *number != 0.0 {
                for (sum, share) in line.iter_mut().zip(wave) {
                    *sum += number * share;
                }
            }
        }
    }
    for y in 0..down {
        let mut sums = [0.0f32; 8];
        for (line, wave) in lines.iter().zip(upright).take(down) {
            for (sum, value) in sums.iter_mut().zip(line) {
                *sum += value * wave[y];
            }
        }
        let to = &mut part.points[start + y * wide..][..across];
        for (to, sum) in to.iter_mut().zip(sums) {
            *to = point(sum);
        }
    }
}

/// What the parts of a point mean.
#[derive(Clone, Copy, Debug)]
enum Mix {
    Grey,
    Ycc,
    Rgb,
    /// Print colours, as they are or as Adobe writes them: the other way round.
    Cmyk {
        inverted: bool,
    },
    Ycck,
}

impl Mix {
    fn of(parts: &[Part8], adobe: Option<u8>) -> Self {
        let ids: Vec<u8> = parts.iter().map(|part| part.id).collect();
        match (parts.len(), adobe) {
            (1, _) => Self::Grey,
            (3, Some(0)) => Self::Rgb,
            (3, None) if ids == *b"RGB" => Self::Rgb,
            (3, _) => Self::Ycc,
            (_, Some(2)) => Self::Ycck,
            (_, adobe) => Self::Cmyk {
                inverted: adobe.is_some(),
            },
        }
    }

    fn point(self, [a, b, c, d]: [u8; 4]) -> [u8; 3] {
        let ycc = || {
            let (y, blue, red) = (f32::from(a), f32::from(b) - 128.0, f32::from(c) - 128.0);
            let colour = |value: f32| (value + 0.5).clamp(0.0, 255.0) as u8;
            [
                colour(y + 1.402 * red),
                colour(y - 0.344_136 * blue - 0.714_136 * red),
                colour(y + 1.772 * blue),
            ]
        };
        let ink = |light: u8, black: u8| (u16::from(light) * u16::from(black) / 255) as u8;
        match self {
            Self::Grey => [a; 3],
            Self::Rgb => [a, b, c],
            Self::Ycc => ycc(),
            Self::Cmyk { inverted: true } => [ink(a, d), ink(b, d), ink(c, d)],
            Self::Cmyk { inverted: false } => [
                ink(255 - a, 255 - d),
                ink(255 - b, 255 - d),
                ink(255 - c, 255 - d),
            ],
            Self::Ycck => ycc().map(|light| ink(255 - light, d)),
        }
    }
}
