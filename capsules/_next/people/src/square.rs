//! A short text as a square code (ISO/IEC 18004), for a camera to read, and as
//! a PNG picture. Written for an ID: bytes only, the middle strength of repair
//! (level M, 15 of 100 marks may be lost), and up to 213 bytes.

/// Repair bytes of one block, and how many blocks there are, for sizes 1 to 10.
const REPAIR: [(usize, usize); 10] = [
    (10, 1),
    (16, 1),
    (26, 1),
    (18, 2),
    (24, 2),
    (16, 4),
    (18, 4),
    (22, 4),
    (22, 5),
    (26, 5),
];
/// All bytes of a code of each size, with the repair bytes.
const BYTES: [usize; 10] = [26, 44, 70, 100, 134, 172, 196, 242, 292, 346];
/// Where the small squares that hold the grid straight have their middles.
const MIDDLES: [&[usize]; 10] = [
    &[],
    &[6, 18],
    &[6, 22],
    &[6, 26],
    &[6, 30],
    &[6, 34],
    &[6, 22, 38],
    &[6, 24, 42],
    &[6, 26, 46],
    &[6, 28, 50],
];
/// Four light marks belong around every code.
const MARGIN: usize = 4;

/// The marks of a code, line by line. `true` is dark.
pub struct Square {
    side: usize,
    dark: Vec<bool>,
    /// Marks that hold no text: the corners, the rulers, what the code says of itself.
    fixed: Vec<bool>,
}

/// Multiplication in the field of 256 elements that the repair bytes live in.
fn times(a: u8, b: u8) -> u8 {
    let mut product = 0_u8;
    for bit in (0..8).rev() {
        let carry = product >> 7;
        product = (product << 1) ^ (carry * 0x1d);
        if b >> bit & 1 == 1 {
            product ^= a;
        }
    }
    product
}

/// The repair bytes of one block.
fn repair(data: &[u8], count: usize) -> Vec<u8> {
    let mut divisor = vec![0_u8; count];
    divisor[count - 1] = 1;
    let mut root = 1;
    for _ in 0..count {
        for at in 0..count {
            divisor[at] = times(divisor[at], root);
            if at + 1 < count {
                divisor[at] ^= divisor[at + 1];
            }
        }
        root = times(root, 2);
    }
    let mut rest = vec![0_u8; count];
    for byte in data {
        let factor = byte ^ rest.remove(0);
        rest.push(0);
        for (at, value) in divisor.iter().enumerate() {
            rest[at] ^= times(*value, factor);
        }
    }
    rest
}

/// The bytes of a code: length and text, filled up, with the repair bytes, in
/// the order in which they are drawn. With them, the size from 1 to 10.
fn bytes(text: &[u8]) -> Option<(usize, Vec<u8>)> {
    let size = (1..=10).find(|size| {
        let (count, blocks) = REPAIR[size - 1];
        let room = BYTES[size - 1] - count * blocks;
        let length = if *size < 10 { 1 } else { 2 };
        // Four bits say "bytes", and four at the end stay empty.
        text.len() + length < room
    })?;
    let (count, blocks) = REPAIR[size - 1];
    let room = BYTES[size - 1] - count * blocks;
    let mut bits = Bits::default();
    bits.push(0b0100, 4);
    bits.push(text.len() as u32, if size < 10 { 8 } else { 16 });
    text.iter().for_each(|byte| bits.push(u32::from(*byte), 8));
    bits.push(0, 4);
    let mut data = bits.0;
    let fill = [0xec, 0x11].into_iter().cycle();
    data.extend(fill.take(room - data.len()));

    // The last blocks are one byte longer when the bytes do not come out even.
    let short = room / blocks;
    let long = room % blocks;
    let mut parts = Vec::new();
    let mut rest = data.as_slice();
    for block in 0..blocks {
        let (part, after) = rest.split_at(short + usize::from(block >= blocks - long));
        parts.push((part, repair(part, count)));
        rest = after;
    }
    let mut out = Vec::with_capacity(BYTES[size - 1]);
    for at in 0..=short {
        out.extend(parts.iter().filter_map(|(part, _)| part.get(at)));
    }
    for at in 0..count {
        out.extend(parts.iter().map(|(_, repair)| repair[at]));
    }
    Some((size, out))
}

#[derive(Default)]
struct Bits(Vec<u8>, usize);

impl Bits {
    fn push(&mut self, value: u32, count: usize) {
        for at in (0..count).rev() {
            if self.1.is_multiple_of(8) {
                self.0.push(0);
            }
            if let Some(last) = self.0.last_mut() {
                *last |= ((value >> at & 1) as u8) << (7 - self.1 % 8);
            }
            self.1 += 1;
        }
    }
}

/// `value` with the check bits that this divisor gives it.
fn checked(value: u32, divisor: u32, bits: u32) -> u32 {
    let mut rest = value;
    for _ in 0..bits {
        rest = (rest << 1) ^ ((rest >> (bits - 1)) * divisor);
    }
    value << bits | rest
}

/// Which marks each of the eight patterns turns, so that no code looks like
/// one of its own corners.
fn turns(pattern: u32, x: usize, y: usize) -> bool {
    let both = x * y;
    0 == match pattern {
        0 => (x + y) % 2,
        1 => y % 2,
        2 => x % 3,
        3 => (x + y) % 3,
        4 => (x / 3 + y / 2) % 2,
        5 => both % 2 + both % 3,
        6 => (both % 2 + both % 3) % 2,
        _ => ((x + y) % 2 + both % 3) % 2,
    }
}

impl Square {
    /// `None`: the text is longer than a code of size 10 holds.
    pub fn of(text: &str) -> Option<Self> {
        let code = Self::unturned(text)?;
        (0..8)
            .map(|pattern| code.turned(pattern))
            .min_by_key(Self::unrest)
    }

    /// With one of the eight patterns, which the code names in itself.
    fn turned(&self, pattern: u32) -> Self {
        let mut code = Self {
            side: self.side,
            dark: self.dark.clone(),
            fixed: self.fixed.clone(),
        };
        code.turn(pattern);
        code.draw_pattern_name(pattern);
        code
    }

    fn unturned(text: &str) -> Option<Self> {
        let (size, bytes) = bytes(text.as_bytes())?;
        let side = 17 + 4 * size;
        let mut code = Self {
            side,
            dark: vec![false; side * side],
            fixed: vec![false; side * side],
        };
        code.draw_frame(size);
        code.draw_bytes(&bytes);
        Some(code)
    }

    pub fn dark(&self, x: usize, y: usize) -> bool {
        self.dark[y * self.side + x]
    }

    fn fix(&mut self, x: usize, y: usize, dark: bool) {
        self.dark[y * self.side + x] = dark;
        self.fixed[y * self.side + x] = true;
    }

    fn draw_frame(&mut self, size: usize) {
        let end = self.side - 1;
        for at in 0..self.side {
            self.fix(6, at, at % 2 == 0);
            self.fix(at, 6, at % 2 == 0);
        }
        // Three corners, each with a light line around it.
        for (mid_x, mid_y) in [(3, 3), (end - 3, 3), (3, end - 3)] {
            for dy in -4_i32..=4 {
                for dx in -4_i32..=4 {
                    let (x, y) = (mid_x as i32 + dx, mid_y as i32 + dy);
                    if x < 0 || y < 0 || x > end as i32 || y > end as i32 {
                        continue;
                    }
                    let ring = dx.abs().max(dy.abs());
                    self.fix(x as usize, y as usize, ring != 2 && ring != 4);
                }
            }
        }
        let middles = MIDDLES[size - 1];
        let last = middles.last().copied().unwrap_or_default();
        for &mid_y in middles {
            for &mid_x in middles {
                // The three that would stand in a corner are left out.
                if [(6, 6), (6, last), (last, 6)].contains(&(mid_x, mid_y)) {
                    continue;
                }
                for y in 0..5_usize {
                    for x in 0..5_usize {
                        let ring = x.abs_diff(2).max(y.abs_diff(2));
                        self.fix(mid_x + x - 2, mid_y + y - 2, ring != 1);
                    }
                }
            }
        }
        // Its place is taken now. What stands there follows the pattern.
        self.draw_pattern_name(0);
        if size >= 7 {
            let name = checked(size as u32, 0x1f25, 12);
            for bit in 0..18 {
                let (near, far) = (bit / 3, self.side - 11 + bit % 3);
                let dark = name >> bit & 1 == 1;
                self.fix(near, far, dark);
                self.fix(far, near, dark);
            }
        }
    }

    /// Twice: which pattern was turned, and the strength of repair (M is 0).
    fn draw_pattern_name(&mut self, pattern: u32) {
        let name = checked(pattern, 0x537, 10) ^ 0x5412;
        let bit = |at: usize| name >> at & 1 == 1;
        let end = self.side - 1;
        for at in 0..6 {
            self.fix(8, at, bit(at));
            self.fix(5 - at, 8, bit(at + 9));
        }
        self.fix(8, 7, bit(6));
        self.fix(8, 8, bit(7));
        self.fix(7, 8, bit(8));
        for at in 0..8 {
            self.fix(end - at, 8, bit(at));
        }
        for at in 8..15 {
            self.fix(8, end - 14 + at, bit(at));
        }
        self.fix(8, end - 7, true);
    }

    /// The bytes go up and down in columns two marks wide, from the right.
    fn draw_bytes(&mut self, bytes: &[u8]) {
        let mut bits = bytes
            .iter()
            .flat_map(|byte| (0..8).rev().map(move |at| byte >> at & 1 == 1));
        let mut up = true;
        let mut right = self.side - 1;
        while right >= 1 {
            // The ruler that goes down has a column of its own.
            if right == 6 {
                right = 5;
            }
            for step in 0..self.side {
                let y = if up { self.side - 1 - step } else { step };
                for x in [right, right - 1] {
                    if !self.fixed[y * self.side + x] {
                        self.dark[y * self.side + x] = bits.next().unwrap_or(false);
                    }
                }
            }
            up = !up;
            right = right.saturating_sub(2);
        }
    }

    fn turn(&mut self, pattern: u32) {
        for y in 0..self.side {
            for x in 0..self.side {
                let at = y * self.side + x;
                self.dark[at] ^= !self.fixed[at] && turns(pattern, x, y);
            }
        }
    }

    /// How hard the marks are to read: long runs, blocks, things that look like
    /// a corner, and more dark than light.
    fn unrest(&self) -> usize {
        let side = self.side;
        let mut sum = 0;
        for across in [true, false] {
            for line in 0..side {
                let marks: Vec<bool> = (0..side)
                    .map(|at| match across {
                        true => self.dark(at, line),
                        false => self.dark(line, at),
                    })
                    .collect();
                let mut run = 1;
                for at in 1..=side {
                    if at < side && marks[at] == marks[at - 1] {
                        run += 1;
                        continue;
                    }
                    if run >= 5 {
                        sum += run - 2;
                    }
                    run = 1;
                }
                // Dark 1:1:3:1:1 with four light marks before or after it.
                const CORNER: [bool; 7] = [true, false, true, true, true, false, true];
                for at in 0..=side - 7 {
                    if marks[at..at + 7] != CORNER {
                        continue;
                    }
                    let light = |from: usize, to: usize| marks[from..to].iter().all(|dark| !dark);
                    let before = light(at.saturating_sub(4), at);
                    let after = light(at + 7, (at + 11).min(side));
                    sum += 40 * (usize::from(before) + usize::from(after));
                }
            }
        }
        for y in 1..side {
            for x in 1..side {
                let dark = self.dark(x, y);
                let same = [(x - 1, y), (x, y - 1), (x - 1, y - 1)];
                if same.iter().all(|(x, y)| self.dark(*x, *y) == dark) {
                    sum += 3;
                }
            }
        }
        let dark = self.dark.iter().filter(|dark| **dark).count();
        let all = side * side;
        // Ten for every full five of a hundred away from the half.
        let away = (dark * 20).abs_diff(all * 10).div_ceil(all);
        sum + away.saturating_sub(1) * 10
    }

    /// The code as a PNG picture, dark on light, `scale` points for a mark.
    pub fn png(&self, scale: usize) -> Vec<u8> {
        let width = (self.side + 2 * MARGIN) * scale;
        let mut lines = Vec::with_capacity((width / 8 + 2) * width);
        for y in 0..width {
            lines.push(0); // this line is kept as it is
            let mut bits = Bits::default();
            for x in 0..width {
                let inside = |at: usize| {
                    (at / scale)
                        .checked_sub(MARGIN)
                        .filter(|at| *at < self.side)
                };
                let dark = match (inside(x), inside(y)) {
                    (Some(x), Some(y)) => self.dark(x, y),
                    _ => false,
                };
                bits.push(u32::from(!dark), 1);
            }
            lines.extend(bits.0);
        }
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut head = Vec::new();
        head.extend((width as u32).to_be_bytes());
        head.extend((width as u32).to_be_bytes());
        head.extend([1, 0, 0, 0, 0]); // one bit for a point, black and white
        chunk(&mut png, b"IHDR", &head);
        chunk(&mut png, b"IDAT", &stored(&lines));
        chunk(&mut png, b"IEND", &[]);
        png
    }
}

fn chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    png.extend((data.len() as u32).to_be_bytes());
    let from = png.len();
    png.extend(kind);
    png.extend(data);
    let mut sum = u32::MAX;
    for byte in &png[from..] {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            sum = (sum >> 1) ^ ((sum & 1) * 0xedb8_8320);
        }
    }
    png.extend((!sum).to_be_bytes());
}

/// A zlib stream that keeps the bytes as they are. The picture has a few KB.
fn stored(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut blocks = bytes.chunks(0xffff).peekable();
    while let Some(block) = blocks.next() {
        out.push(u8::from(blocks.peek().is_none()));
        out.extend((block.len() as u16).to_le_bytes());
        out.extend((!(block.len() as u16)).to_le_bytes());
        out.extend(block);
    }
    let (mut low, mut high) = (1_u32, 0_u32);
    for byte in bytes {
        low = (low + u32::from(*byte)) % 65_521;
        high = (high + low) % 65_521;
    }
    out.extend((high << 16 | low).to_be_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// tests/squares.txt holds codes that another program wrote, the one of
    /// People's page, each with the pattern that it took.
    #[test]
    fn the_codes_are_the_ones_that_others_write() {
        let known = include_str!("../tests/squares.txt");
        let mut seen = 0;
        for known in known.split("text ").skip(1) {
            let mut lines = known.lines();
            let text = lines.next().unwrap();
            let pattern = lines.next().unwrap().strip_prefix("pattern ").unwrap();
            let rows: Vec<&str> = lines.collect();
            let code = Square::unturned(text).unwrap();
            let code = code.turned(pattern.parse().unwrap());
            assert_eq!(code.side, rows.len(), "{text}");
            let line = |y: usize| -> String {
                let mark = |x: usize| if code.dark(x, y) { '#' } else { '.' };
                (0..code.side).map(mark).collect()
            };
            let written: Vec<String> = (0..code.side).map(line).collect();
            assert_eq!(written, rows, "{text}\n{}", written.join("\n"));
            seen += 1;
        }
        assert_eq!(seen, 4);
    }

    /// Every pattern can be read. The one with the least unrest is taken.
    #[test]
    fn the_calmest_pattern_is_taken() {
        let all = Square::unturned("did:key:z6MkMe").unwrap();
        let least = (0..8).map(|pattern| all.turned(pattern).unrest()).min();
        let taken = Square::of("did:key:z6MkMe").unwrap();
        assert_eq!(Some(taken.unrest()), least);
    }

    #[test]
    fn a_text_that_is_too_long_has_no_code() {
        assert!(Square::of(&"x".repeat(213)).is_some());
        assert!(Square::of(&"x".repeat(214)).is_none());
        assert_eq!(Square::of("").unwrap().side, 21);
    }

    /// The picture holds the code with its light margin, point for point.
    #[test]
    fn the_picture_is_the_code() {
        let code = Square::of("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap();
        let png = code.png(8);
        let width = (33 + 8) * 8;
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(png[16..24], [0, 0, 1, 72, 0, 0, 1, 72]);
        assert!(png.ends_with(b"\0\0\0\0IEND\xae\x42\x60\x82"));
        // 8 of the file, 25 of the head, 8 of the data, 2 and 5 of the stream.
        let line = width / 8 + 1;
        let lines = &png[48..48 + line * width];
        for y in 0..width {
            let row = &lines[y * line..(y + 1) * line];
            assert_eq!(row[0], 0);
            for x in 0..width {
                let light = row[1 + x / 8] >> (7 - x % 8) & 1 == 1;
                let (at_x, at_y) = ((x / 8).wrapping_sub(4), (y / 8).wrapping_sub(4));
                let dark = at_x < 33 && at_y < 33 && code.dark(at_x, at_y);
                assert_eq!(light, !dark, "{x} {y}");
            }
        }
        assert!(png.len() < 20_000, "{}", png.len());
        // The layout test shows this very file in a real browser.
        let kept = include_bytes!("../tests/my-id.png");
        if png != kept {
            let hex: String = png.iter().map(|byte| format!("{byte:02x}")).collect();
            println!("PICTURE {hex}");
            panic!("the kept picture is older than the app");
        }
    }
}
