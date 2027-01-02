//! WebP without loss.

use super::Points;

/// The nearest points, by the short numbers that name them: how many rows up,
/// times 16, and 8 less the columns to the left.
const NEAR: [u8; 120] = [
    24, 7, 23, 25, 40, 6, 39, 41, 22, 26, 38, 42, 56, 5, 55, 57, 21, 27, 54, 58, 37, 43, 72, 4, 71,
    73, 20, 28, 53, 59, 70, 74, 36, 44, 88, 69, 75, 52, 60, 3, 87, 89, 19, 29, 86, 90, 35, 45, 68,
    76, 85, 91, 51, 61, 104, 2, 103, 105, 18, 30, 102, 106, 34, 46, 84, 92, 67, 77, 101, 107, 50,
    62, 120, 1, 119, 121, 83, 93, 17, 31, 100, 108, 66, 78, 118, 122, 33, 47, 117, 123, 49, 63, 99,
    109, 82, 94, 0, 116, 124, 65, 79, 16, 32, 98, 110, 48, 115, 125, 81, 95, 64, 114, 126, 97, 111,
    80, 113, 127, 96, 112,
];

/// In which order the lengths of the lengths come.
const ORDER: [u8; 19] = [
    17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
];

/// Bits from the lowest up. After the end only zeros come.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
    bits: u64,
    have: u32,
    invented: u32,
}

impl Bits<'_> {
    fn look(&mut self, count: u32) -> u32 {
        while self.have < count {
            let byte = self.bytes.get(self.at).copied();
            self.invented += if byte.is_none() { 8 } else { 0 };
            self.bits |= u64::from(byte.unwrap_or(0)) << self.have;
            self.at += 1;
            self.have += 8;
        }
        (self.bits & ((1 << count) - 1)) as u32
    }

    fn skip(&mut self, count: u32) {
        self.bits >>= count;
        self.have -= count;
    }

    fn take(&mut self, count: u32) -> u32 {
        let bits = self.look(count);
        self.skip(count);
        bits
    }

    fn ended(&self) -> bool {
        self.invented > self.have
    }
}

/// A table of codes. Short ones are found at once, longer ones bit by bit.
struct Codes {
    /// By the next eight bits: the symbol and how long its code is.
    short: Vec<(u16, u8)>,
    count: [u32; 16],
    symbols: Vec<u16>,
    /// The only symbol, which takes no bit.
    only: Option<u16>,
}

const SHORT: u32 = 8;

impl Codes {
    fn new(lengths: &[u8]) -> Option<Self> {
        let mut count = [0u32; 16];
        for length in lengths {
            count[usize::from(*length)] += 1;
        }
        count[0] = 0;
        let mut symbols: Vec<u16> = (0..lengths.len() as u16)
            .filter(|symbol| lengths[usize::from(*symbol)] > 0)
            .collect();
        symbols.sort_by_key(|symbol| lengths[usize::from(*symbol)]);
        let only = match symbols[..] {
            [] => return None,
            [only] => Some(only),
            _ => None,
        };
        let mut short = vec![(0, 0); 1 << SHORT];
        let (mut code, mut nth) = (0u32, 0);
        for length in 1..16u32 {
            for _ in 0..count[length as usize] {
                if only.is_none() && code >= 1 << length {
                    return None;
                }
                if length <= SHORT {
                    let turned = code.reverse_bits() >> (32 - length);
                    for rest in 0..1u32 << (SHORT - length) {
                        short[(turned | rest << length) as usize] = (symbols[nth], length as u8);
                    }
                }
                code += 1;
                nth += 1;
            }
            code <<= 1;
        }
        // Each row of bits must mean something.
        if only.is_none() && code != 1 << 16 {
            return None;
        }
        Some(Self {
            short,
            count,
            symbols,
            only,
        })
    }

    fn read(&self, bits: &mut Bits<'_>) -> Option<u16> {
        if let Some(only) = self.only {
            return Some(only);
        }
        let next = bits.look(15);
        let (symbol, length) = self.short[(next & ((1 << SHORT) - 1)) as usize];
        if length > 0 {
            bits.skip(u32::from(length));
            return Some(symbol);
        }
        let (mut code, mut first, mut start) = (0u32, 0u32, 0u32);
        for length in 1..16u32 {
            code = code << 1 | (next >> (length - 1)) & 1;
            let count = self.count[length as usize];
            if code.wrapping_sub(first) < count {
                bits.skip(length);
                return self.symbols.get((start + code - first) as usize).copied();
            }
            start += count;
            first = (first + count) << 1;
        }
        None
    }
}

fn read_codes(bits: &mut Bits<'_>, many: usize) -> Option<Codes> {
    let mut lengths = vec![0u8; many];
    if bits.take(1) == 1 {
        let two = bits.take(1) == 1;
        let wide = if bits.take(1) == 1 { 8 } else { 1 };
        *lengths.get_mut(bits.take(wide) as usize)? = 1;
        if two {
            *lengths.get_mut(bits.take(8) as usize)? = 1;
        }
        return Codes::new(&lengths);
    }
    let mut of_lengths = [0u8; 19];
    let count = 4 + bits.take(4) as usize;
    for place in ORDER.iter().take(count) {
        of_lengths[usize::from(*place)] = bits.take(3) as u8;
    }
    let mut left = many;
    if bits.take(1) == 1 {
        let wide = 2 + 2 * bits.take(3);
        left = 2 + bits.take(wide) as usize;
    }
    let of_lengths = Codes::new(&of_lengths)?;
    let (mut at, mut before) = (0, 8u8);
    while at < many && left > 0 {
        left -= 1;
        let (value, times) = match of_lengths.read(bits)? {
            16 => (before, 3 + bits.take(2)),
            17 => (0, 3 + bits.take(3)),
            18 => (0, 11 + bits.take(7)),
            length => {
                if length > 0 {
                    before = length as u8;
                }
                (length as u8, 1)
            }
        };
        let end = at + times as usize;
        lengths.get_mut(at..end)?.fill(value);
        at = end;
    }
    if bits.ended() {
        return None;
    }
    Codes::new(&lengths)
}

/// The five tables that one part of the picture is packed with: green and
/// lengths, red, blue, how solid, and distances.
type Group = [Codes; 5];

/// No photo is packed with more of them.
const MOST_GROUPS: usize = 10_000;

/// Reads points of one picture. The picture itself names its groups in a
/// smaller picture; every other one has a single group.
fn read_points(
    bits: &mut Bits<'_>,
    width: usize,
    height: usize,
    main: bool,
) -> Option<(Points, bool)> {
    let cache_bits = if bits.take(1) == 1 { bits.take(4) } else { 0 };
    if cache_bits > 11 {
        return None;
    }
    let mut groups_at = None;
    if main && bits.take(1) == 1 {
        let wide = 2 + bits.take(3);
        let across = width.div_ceil(1 << wide);
        let (map, whole) = read_points(bits, across, height.div_ceil(1 << wide), false)?;
        let map: Vec<usize> = map
            .iter()
            .map(|point| usize::from(point[0]) << 8 | usize::from(point[1]))
            .collect();
        groups_at = whole.then_some((map, wide, across));
        groups_at.as_ref()?;
    }
    let many = groups_at
        .as_ref()
        .map_or(1, |map| map.0.iter().max().map_or(1, |most| most + 1));
    let cache_size = if cache_bits > 0 {
        1usize << cache_bits
    } else {
        0
    };
    if many > MOST_GROUPS {
        return None;
    }
    let mut groups: Vec<Group> = Vec::new();
    for _ in 0..many {
        groups.push([
            read_codes(bits, 256 + 24 + cache_size)?,
            read_codes(bits, 256)?,
            read_codes(bits, 256)?,
            read_codes(bits, 256)?,
            read_codes(bits, 40)?,
        ]);
    }

    let total = width * height;
    let mut points: Points = Vec::with_capacity(total);
    let mut cache = vec![[0u8; 4]; cache_size];
    let slot = |[red, green, blue, solid]: [u8; 4]| {
        let packed = u32::from_be_bytes([solid, red, green, blue]);
        (packed.wrapping_mul(0x1E35_A7BD) >> (32 - cache_bits)) as usize
    };
    while points.len() < total {
        let (x, y) = (points.len() % width, points.len() / width);
        let group = match &groups_at {
            Some((map, wide, across)) => &groups[map[(y >> wide) * across + (x >> wide)]],
            None => &groups[0],
        };
        let Some(green) = group[0].read(bits) else {
            break;
        };
        if green < 256 {
            let mut other = |nth: usize| group[nth].read(bits).map(|value| value as u8);
            let (Some(red), Some(blue), Some(solid)) = (other(1), other(2), other(3)) else {
                break;
            };
            let point = [red, green as u8, blue, solid];
            if bits.ended() {
                break;
            }
            points.push(point);
            if cache_size > 0 {
                cache[slot(point)] = point;
            }
        } else if green < 256 + 24 {
            let length = stretch(bits, u32::from(green - 256));
            let Some(code) = group[4].read(bits) else {
                break;
            };
            let far = stretch(bits, u32::from(code));
            let far = match NEAR.get(far - 1) {
                Some(near) => {
                    let (up, left) = (usize::from(near >> 4), 8 - isize::from(near & 15));
                    ((up * width) as isize + left).max(1) as usize
                }
                None => far - NEAR.len(),
            };
            if bits.ended() || far > points.len() {
                break;
            }
            for _ in 0..length.min(total - points.len()) {
                let point = points[points.len() - far];
                points.push(point);
                if cache_size > 0 {
                    cache[slot(point)] = point;
                }
            }
        } else {
            let Some(point) = cache.get(usize::from(green) - 256 - 24).copied() else {
                break;
            };
            if bits.ended() {
                break;
            }
            points.push(point);
            cache[slot(point)] = point;
        }
    }
    // Less than one point in sixteen is no picture.
    if points.len() * 16 < total {
        return None;
    }
    let whole = points.len() == total;
    points.resize(total, [0x80, 0x80, 0x80, 0xFF]);
    Some((points, whole))
}

/// A length or a distance: its class, and the bits that make it exact.
fn stretch(bits: &mut Bits<'_>, code: u32) -> usize {
    if code < 4 {
        return code as usize + 1;
    }
    let more = (code - 2) >> 1;
    let start = (2 + (code & 1)) << more;
    (start + bits.take(more) + 1) as usize
}

/// What was done to the points before they were packed.
enum Change {
    Guess {
        wide: u32,
        map: Points,
    },
    Mix {
        wide: u32,
        map: Points,
    },
    LessGreen,
    Table {
        wide: u32,
        colours: Points,
        width: usize,
    },
}

/// The points, and whether all of them came.
pub(super) fn unpack(body: &[u8], width: usize, height: usize) -> Option<(Points, bool)> {
    let bits = &mut Bits {
        bytes: body,
        at: 0,
        bits: 0,
        have: 0,
        invented: 0,
    };
    let mut changes = Vec::new();
    let mut packed_width = width;
    while bits.take(1) == 1 {
        let kind = bits.take(2);
        if changes.len() == 4 {
            return None;
        }
        changes.push(match kind {
            0 | 1 => {
                let wide = 2 + bits.take(3);
                let size = (packed_width.div_ceil(1 << wide), height.div_ceil(1 << wide));
                let (map, whole) = read_points(bits, size.0, size.1, false)?;
                whole.then_some(())?;
                match kind {
                    0 => Change::Guess { wide, map },
                    _ => Change::Mix { wide, map },
                }
            }
            2 => Change::LessGreen,
            _ => {
                let many = bits.take(8) as usize + 1;
                let (mut colours, whole) = read_points(bits, many, 1, false)?;
                whole.then_some(())?;
                for at in 1..many {
                    colours[at] = add(colours[at], colours[at - 1]);
                }
                let wide = match many {
                    0..=2 => 3,
                    3..=4 => 2,
                    5..=16 => 1,
                    _ => 0,
                };
                let before = packed_width;
                packed_width = before.div_ceil(1 << wide);
                Change::Table {
                    wide,
                    colours,
                    width: before,
                }
            }
        });
    }
    let (mut points, whole) = read_points(bits, packed_width, height, true)?;
    for change in changes.iter().rev() {
        match change {
            Change::LessGreen => {
                for [red, green, blue, _] in &mut points {
                    *red = red.wrapping_add(*green);
                    *blue = blue.wrapping_add(*green);
                }
            }
            Change::Mix { wide, map } => unmix(&mut points, packed_width, *wide, map),
            Change::Guess { wide, map } => unguess(&mut points, packed_width, *wide, map),
            Change::Table {
                wide,
                colours,
                width,
            } => {
                points = look_up(&points, packed_width, *wide, colours, *width);
                packed_width = *width;
            }
        }
    }
    Some((points, whole))
}

fn add(one: [u8; 4], other: [u8; 4]) -> [u8; 4] {
    std::array::from_fn(|nth| one[nth].wrapping_add(other[nth]))
}

fn unmix(points: &mut Points, width: usize, wide: u32, map: &Points) {
    let across = width.div_ceil(1 << wide);
    let share = |by: u8, colour: u8| ((i32::from(by as i8) * i32::from(colour as i8)) >> 5) as u8;
    for (nth, [red, green, blue, _]) in points.iter_mut().enumerate() {
        let (x, y) = (nth % width, nth / width);
        let [red_blue, green_blue, green_red, _] = map[(y >> wide) * across + (x >> wide)];
        *red = red.wrapping_add(share(green_red, *green));
        *blue = blue
            .wrapping_add(share(green_blue, *green))
            .wrapping_add(share(red_blue, *red));
    }
}

fn unguess(points: &mut Points, width: usize, wide: u32, map: &Points) {
    let across = width.div_ceil(1 << wide);
    for nth in 0..points.len() {
        let (x, y) = (nth % width, nth / width);
        let guess = match (x, y) {
            (0, 0) => [0, 0, 0, 0xFF],
            (_, 0) => points[nth - 1],
            (0, _) => points[nth - width],
            _ => {
                let (left, above) = (points[nth - 1], points[nth - width]);
                let corner = points[nth - width - 1];
                // On the last column this is the first point of the same row.
                let ahead = points[nth - width + 1];
                let kind = map[(y >> wide) * across + (x >> wide)][1] & 15;
                guess(kind, left, above, ahead, corner)
            }
        };
        points[nth] = add(points[nth], guess);
    }
}

type Point = [u8; 4];

fn mean(one: Point, other: Point) -> Point {
    std::array::from_fn(|nth| ((u16::from(one[nth]) + u16::from(other[nth])) / 2) as u8)
}

fn guess(kind: u8, left: Point, above: Point, ahead: Point, corner: Point) -> Point {
    match kind {
        1 => left,
        2 => above,
        3 => ahead,
        4 => corner,
        5 => mean(mean(left, ahead), above),
        6 => mean(left, corner),
        7 => mean(left, above),
        8 => mean(corner, above),
        9 => mean(above, ahead),
        10 => mean(mean(left, corner), mean(above, ahead)),
        11 => {
            let far = |from: Point| -> i32 {
                (0..4)
                    .map(|nth| {
                        let both = i32::from(left[nth]) + i32::from(above[nth]);
                        (both - i32::from(corner[nth]) - i32::from(from[nth])).abs()
                    })
                    .sum()
            };
            if far(left) < far(above) {
                left
            } else {
                above
            }
        }
        12 => std::array::from_fn(|nth| {
            let sum = i32::from(left[nth]) + i32::from(above[nth]) - i32::from(corner[nth]);
            sum.clamp(0, 255) as u8
        }),
        13 => {
            let middle = mean(left, above);
            std::array::from_fn(|nth| {
                let (middle, corner) = (i32::from(middle[nth]), i32::from(corner[nth]));
                (middle + (middle - corner) / 2).clamp(0, 255) as u8
            })
        }
        _ => [0, 0, 0, 0xFF],
    }
}

fn look_up(points: &Points, packed: usize, wide: u32, colours: &Points, width: usize) -> Points {
    let depth = 8 >> wide;
    let mut new = Vec::with_capacity(points.len() / packed.max(1) * width);
    for row in points.chunks_exact(packed) {
        for x in 0..width {
            let green = u32::from(row[x >> wide][1]);
            let place = (green >> ((x & ((1 << wide) - 1)) as u32 * depth)) & ((1 << depth) - 1);
            new.push(colours.get(place as usize).copied().unwrap_or_default());
        }
    }
    new
}
