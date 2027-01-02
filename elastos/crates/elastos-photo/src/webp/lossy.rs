//! WebP with loss: one key frame of VP8 (RFC 6386).
//!
//! The last step of the format, which smooths the edges of the blocks, is left
//! out: the small picture made from this one is too small to show them.

use super::tables::{BLOCK_KIND, CHANCE, FIRST_STEP, NEW_CHANCE, OTHER_STEP};

const PLACE: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
const BAND: [usize; 17] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7, 0];

/// Reads one yes or no at a time, each with its own chance of 256.
struct Bools<'a> {
    bytes: &'a [u8],
    at: usize,
    value: u32,
    range: u32,
    /// How many of the low bits of `value` are used up.
    spent: u32,
    invented: u32,
}

impl<'a> Bools<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        let mut new = Self {
            bytes,
            at: 0,
            value: 0,
            range: 255,
            spent: 0,
            invented: 0,
        };
        new.value = u32::from(new.byte()) << 8;
        new.value |= u32::from(new.byte());
        new
    }

    fn byte(&mut self) -> u8 {
        let byte = self.bytes.get(self.at).copied();
        self.invented += u32::from(byte.is_none());
        self.at += 1;
        byte.unwrap_or(0)
    }

    fn read(&mut self, chance: u8) -> bool {
        let split = 1 + (((self.range - 1) * u32::from(chance)) >> 8);
        let big = split << 8;
        let yes = self.value >= big;
        if yes {
            self.range -= split;
            self.value -= big;
        } else {
            self.range = split;
        }
        while self.range < 128 {
            self.value <<= 1;
            self.range <<= 1;
            self.spent += 1;
            if self.spent == 8 {
                self.spent = 0;
                self.value |= u32::from(self.byte());
            }
        }
        yes
    }

    fn number(&mut self, bits: u32) -> u32 {
        (0..bits).fold(0, |sum, _| sum << 1 | u32::from(self.read(128)))
    }

    /// A number with its sign, or nothing.
    fn maybe(&mut self, bits: u32) -> Option<i32> {
        self.read(128).then(|| self.signed(bits))
    }

    fn signed(&mut self, bits: u32) -> i32 {
        let value = self.number(bits) as i32;
        match self.read(128) {
            true => -value,
            false => value,
        }
    }

    /// The last bytes of a part may be cut off without loss.
    fn ended(&self) -> bool {
        self.invented > 3
    }
}

/// The finished frame: brightness, and two colours at half the size.
pub(super) struct Frame {
    bright: Plane,
    blue: Plane,
    red: Plane,
    pub(super) whole: bool,
}

impl Frame {
    pub(super) fn point(&self, x: usize, y: usize) -> [u8; 3] {
        let bright = 1.164_383 * (f32::from(self.bright.at(x, y)) - 16.0);
        let blue = f32::from(self.blue.at(x / 2, y / 2)) - 128.0;
        let red = f32::from(self.red.at(x / 2, y / 2)) - 128.0;
        let colour = |value: f32| (value + 0.5).clamp(0.0, 255.0) as u8;
        [
            colour(bright + 1.596_027 * red),
            colour(bright - 0.391_762 * blue - 0.812_968 * red),
            colour(bright + 2.017_232 * blue),
        ]
    }
}

/// One colour, with a row above and a column to the left that the format
/// makes up, and four points to the right of the last block.
struct Plane {
    wide: usize,
    points: Vec<u8>,
}

impl Plane {
    fn new(width: usize, height: usize) -> Self {
        let wide = width + 5;
        let mut points = vec![0x80; wide * (height + 1)];
        points[..wide].fill(127);
        for row in points.chunks_exact_mut(wide).skip(1) {
            row[0] = 129;
        }
        Self { wide, points }
    }

    fn place(&self, x: usize, y: usize) -> usize {
        (y + 1) * self.wide + x + 1
    }

    fn at(&self, x: usize, y: usize) -> u8 {
        self.points[self.place(x, y)]
    }

    /// Fills a square with what its neighbours suggest.
    fn guess(&mut self, kind: u8, (x, y): (usize, usize), side: usize) {
        let place = self.place(x, y);
        let wide = self.wide;
        let left = |points: &[u8], row: usize| u32::from(points[place + row * wide - 1]);
        match kind {
            0 => {
                let above = &self.points[place - wide..][..side];
                let above: u32 = above.iter().map(|point| u32::from(*point)).sum();
                let beside: u32 = (0..side).map(|row| left(&self.points, row)).sum();
                let side32 = side as u32;
                let mean = match (x, y) {
                    (0, 0) => 128,
                    (0, _) => (above + side32 / 2) / side32,
                    (_, 0) => (beside + side32 / 2) / side32,
                    _ => (above + beside + side32) / (2 * side32),
                };
                for row in 0..side {
                    self.points[place + row * wide..][..side].fill(mean as u8);
                }
            }
            1 => {
                for row in 0..side {
                    self.points
                        .copy_within(place - wide..place - wide + side, place + row * wide);
                }
            }
            2 => {
                for row in 0..side {
                    let point = self.points[place + row * wide - 1];
                    self.points[place + row * wide..][..side].fill(point);
                }
            }
            _ => self.follow(place, side),
        }
    }

    /// Goes on as the row above and the column beside it change.
    fn follow(&mut self, place: usize, side: usize) {
        let wide = self.wide;
        let corner = i32::from(self.points[place - wide - 1]);
        for row in 0..side {
            let left = i32::from(self.points[place + row * wide - 1]);
            for column in 0..side {
                let above = i32::from(self.points[place - wide + column]);
                let point = (left + above - corner).clamp(0, 255) as u8;
                self.points[place + row * wide + column] = point;
            }
        }
    }

    /// One block of 4 by 4 points. `ahead` are the four above and to the right.
    fn guess_small(&mut self, kind: u8, place: usize, ahead: [u8; 4]) {
        let wide = self.wide;
        if kind == 1 {
            return self.follow(place, 4);
        }
        // From the lowest point on the left, over the corner, to the right.
        let mut edge = [0u32; 13];
        for nth in 0..4 {
            edge[nth] = self.points[place + (3 - nth) * wide - 1].into();
            edge[5 + nth] = self.points[place - wide + nth].into();
            edge[9 + nth] = ahead[nth].into();
        }
        edge[4] = self.points[place - wide - 1].into();
        let two = |at: usize| (edge[at] + edge[at + 1]).div_ceil(2);
        let three = |at: usize| (edge[at - 1] + 2 * edge[at] + edge[at + 1] + 2) / 4;
        let lowest = (edge[1] + 3 * edge[0] + 2) / 4;
        for row in 0..4 {
            for column in 0..4 {
                let point = match kind {
                    0 => (edge[..4].iter().chain(&edge[5..9]).sum::<u32>() + 4) / 8,
                    2 => three(5 + column),
                    3 if row == 3 => lowest,
                    3 => three(3 - row),
                    4 if row + column == 6 => (edge[11] + 3 * edge[12] + 2) / 4,
                    4 => three(6 + row + column),
                    5 => three(4 + column - row),
                    6 => match (2 * column + 1).checked_sub(row) {
                        Some(0) => three(4),
                        Some(half) if half % 2 == 1 => two(4 + half / 2),
                        Some(half) => three(4 + half / 2),
                        None => three(column + 5 - row),
                    },
                    7 => match (row, column) {
                        (3, 3) => three(11),
                        (2, 3) => three(10),
                        _ if row % 2 == 0 => two(5 + column + row / 2),
                        _ => three(6 + column + row / 2),
                    },
                    8 => match (2 * row + 1).checked_sub(column) {
                        Some(0) => three(4),
                        Some(half) if half % 2 == 1 => two(3 - half / 2),
                        Some(half) => three(4 - half / 2),
                        None => three(3 + column - row),
                    },
                    _ => match 2 * row + column {
                        step @ (0 | 2 | 4) => two(2 - step / 2),
                        step @ (1 | 3) => three(2 - step / 2),
                        5 => lowest,
                        _ => edge[0],
                    },
                };
                self.points[place + row * wide + column] = point as u8;
            }
        }
    }

    /// Adds the difference that the file holds for one block.
    fn add(&mut self, place: usize, numbers: &[i32; 16]) {
        if numbers.iter().all(|number| *number == 0) {
            return;
        }
        let more = |value: i32| value + ((value * 20_091) >> 16);
        let less = |value: i32| (value * 35_468) >> 16;
        let turn = |a: i32, b: i32, c: i32, d: i32| {
            let (one, two) = (a + c, a - c);
            let (three, four) = (less(b) - more(d), more(b) + less(d));
            [one + four, two + three, two - three, one - four]
        };
        let mut half = [0i32; 16];
        for at in 0..4 {
            let turned = turn(
                numbers[at],
                numbers[4 + at],
                numbers[8 + at],
                numbers[12 + at],
            );
            for (row, value) in turned.into_iter().enumerate() {
                half[row * 4 + at] = short(value);
            }
        }
        for (row, line) in half.chunks_exact(4).enumerate() {
            let turned = turn(line[0], line[1], line[2], line[3]);
            let points = &mut self.points[place + row * self.wide..][..4];
            for (point, value) in points.iter_mut().zip(turned) {
                *point = (i32::from(*point) + ((value + 4) >> 3)).clamp(0, 255) as u8;
            }
        }
    }
}

/// Steps for the first number of a block and the others: of brightness, of the
/// block of means, and of the colours.
#[derive(Clone, Copy, Default)]
struct Steps {
    bright: [i32; 2],
    means: [i32; 2],
    colour: [i32; 2],
}

/// Whether the blocks above or beside held anything: four of brightness, two
/// of each colour, and the block of means.
type Held = [bool; 9];

type Chances = [[[[u8; 11]; 3]; 8]; 4];

/// The format counts with 16 bits.
fn short(value: i32) -> i32 {
    i32::from(value as i16)
}

/// Reads one block. Answers whether it held anything.
fn block(
    bools: &mut Bools<'_>,
    chances: &[[[u8; 11]; 3]; 8],
    from: usize,
    around: usize,
    steps: [i32; 2],
    to: &mut [i32; 16],
) -> bool {
    let mut at = from;
    let mut chance = &chances[BAND[at]][around];
    while at < 16 {
        if !bools.read(chance[0]) {
            break;
        }
        while !bools.read(chance[1]) {
            at += 1;
            chance = &chances[BAND[at.min(16)]][0];
            if at == 16 {
                return true;
            }
        }
        let value = large(bools, chance);
        let step = steps[usize::from(at > 0)];
        let value_here = if bools.read(128) { -value } else { value } * step;
        to[PLACE[at]] = short(value_here);
        at += 1;
        chance = &chances[BAND[at]][if value == 1 { 1 } else { 2 }];
    }
    at > from
}

fn large(bools: &mut Bools<'_>, chance: &[u8; 11]) -> i32 {
    if !bools.read(chance[2]) {
        return 1;
    }
    let (start, bits): (i32, &[u8]) = if !bools.read(chance[3]) {
        if !bools.read(chance[4]) {
            return 2;
        }
        return 3 + i32::from(bools.read(chance[5]));
    } else if !bools.read(chance[6]) {
        match bools.read(chance[7]) {
            false => (5, &[159]),
            true => (7, &[165, 145]),
        }
    } else if !bools.read(chance[8]) {
        match bools.read(chance[9]) {
            false => (11, &[173, 148, 140]),
            true => (19, &[176, 155, 140, 135]),
        }
    } else {
        match bools.read(chance[10]) {
            false => (35, &[180, 157, 141, 134, 130]),
            true => (67, &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129]),
        }
    };
    start
        + bits
            .iter()
            .fold(0, |sum, chance| sum << 1 | i32::from(bools.read(*chance)))
}

/// Sixteen means out of the block that holds them.
fn means(numbers: &[i32; 16]) -> [i32; 16] {
    let turn = |a: i32, b: i32, c: i32, d: i32| {
        let (one, two, three, four) = (a + d, b + c, b - c, a - d);
        [one + two, three + four, one - two, four - three]
    };
    let mut half = [0; 16];
    for at in 0..4 {
        let turned = turn(
            numbers[at],
            numbers[4 + at],
            numbers[8 + at],
            numbers[12 + at],
        );
        for (row, value) in turned.into_iter().enumerate() {
            half[row * 4 + at] = short(value);
        }
    }
    let mut all = [0; 16];
    for (to, line) in all.chunks_exact_mut(4).zip(half.chunks_exact(4)) {
        for (to, value) in to.iter_mut().zip(turn(line[0], line[1], line[2], line[3])) {
            *to = (value + 3) >> 3;
        }
    }
    all
}

fn small_kind(bools: &mut Bools<'_>, chance: &[u8; 9]) -> u8 {
    if !bools.read(chance[0]) {
        0
    } else if !bools.read(chance[1]) {
        1
    } else if !bools.read(chance[2]) {
        2
    } else if !bools.read(chance[3]) {
        if !bools.read(chance[4]) {
            3
        } else {
            5 + u8::from(bools.read(chance[5]))
        }
    } else if !bools.read(chance[6]) {
        4
    } else if !bools.read(chance[7]) {
        7
    } else {
        8 + u8::from(bools.read(chance[8]))
    }
}

pub(super) fn unpack(body: &[u8], width: usize, height: usize) -> Option<Frame> {
    let size = u32::from_le_bytes([body[0], body[1], body[2], 0]) >> 5;
    let rest = body.get(10..)?;
    let head = &mut Bools::new(rest.get(..rest.len().min(size as usize))?);
    head.number(2);

    // Up to four parts of the photo with steps of their own.
    let mut own = [None::<i32>; 4];
    let (mut add_to_common, mut chances_of_part) = (true, None);
    if head.read(128) {
        let new_map = head.read(128);
        if head.read(128) {
            add_to_common = !head.read(128);
            for own in &mut own {
                *own = Some(head.maybe(7).unwrap_or(0));
            }
            (0..4).for_each(|_| _ = head.maybe(6));
        }
        if new_map {
            let mut chance = || match head.read(128) {
                true => head.number(8) as u8,
                false => 255,
            };
            chances_of_part = Some([chance(), chance(), chance()]);
        }
    }
    // The smoothing of edges.
    head.number(10);
    if head.read(128) && head.read(128) {
        (0..8).for_each(|_| _ = head.maybe(6));
    }
    let many = 1usize << head.number(2);
    let common = head.number(7) as i32;
    let mut other = || head.maybe(4).unwrap_or(0);
    let others = [other(), other(), other(), other(), other()];
    let steps = own.map(|own| {
        let step = match (own, add_to_common) {
            (Some(own), true) => common + own,
            (Some(own), false) => own,
            (None, _) => common,
        };
        let pick = |table: &[i32; 128], more: i32| table[(step + more).clamp(0, 127) as usize];
        Steps {
            bright: [pick(&FIRST_STEP, others[0]), pick(&OTHER_STEP, 0)],
            means: [
                pick(&FIRST_STEP, others[1]) * 2,
                (pick(&OTHER_STEP, others[2]) * 155 / 100).max(8),
            ],
            colour: [
                pick(&FIRST_STEP, others[3]).min(132),
                pick(&OTHER_STEP, others[4]),
            ],
        }
    });
    head.read(128);
    let mut chances: Chances = CHANCE;
    for (chances, new) in chances
        .iter_mut()
        .flatten()
        .flatten()
        .zip(NEW_CHANCE.iter().flatten().flatten())
    {
        for (chance, new) in chances.iter_mut().zip(new) {
            if head.read(*new) {
                *chance = head.number(8) as u8;
            }
        }
    }
    let chance_of_empty = head.read(128).then(|| head.number(8) as u8);

    let mut at = size as usize + 3 * (many - 1);
    let sizes = rest.get(size as usize..at)?;
    let mut packed: Vec<Bools<'_>> = Vec::with_capacity(many);
    for nth in 0..many {
        let end = match sizes.chunks_exact(3).nth(nth) {
            Some(size) => at + u32::from_le_bytes([size[0], size[1], size[2], 0]) as usize,
            None => rest.len(),
        };
        packed.push(Bools::new(
            rest.get(at.min(rest.len())..end.min(rest.len()))?,
        ));
        at = end;
    }

    let (across, down) = (width.div_ceil(16), height.div_ceil(16));
    let mut frame = Frame {
        bright: Plane::new(across * 16, down * 16),
        blue: Plane::new(across * 8, down * 8),
        red: Plane::new(across * 8, down * 8),
        whole: true,
    };
    let mut kinds_above = vec![[0u8; 4]; across];
    let mut held_above: Vec<Held> = vec![[false; 9]; across];
    for y in 0..down {
        let mut kinds_left = [0u8; 4];
        let mut held_left: Held = [false; 9];
        for x in 0..across {
            let part = chances_of_part.map_or(0, |[root, low, high]| match head.read(root) {
                false => usize::from(head.read(low)),
                true => 2 + usize::from(head.read(high)),
            });
            let empty = chance_of_empty.is_some_and(|chance| head.read(chance));
            // Brightness in one square, or in sixteen small ones.
            let kind = head.read(145).then(|| match head.read(156) {
                false => u8::from(head.read(163)),
                true => 2 + u8::from(head.read(128)),
            });
            let mut kinds = [0u8; 16];
            match kind {
                Some(kind) => {
                    let small = [0, 2, 3, 1][usize::from(kind)];
                    (kinds_left, kinds_above[x]) = ([small; 4], [small; 4]);
                }
                None => {
                    for (nth, kind) in kinds.iter_mut().enumerate() {
                        let (column, row) = (nth % 4, nth / 4);
                        let above = usize::from(kinds_above[x][column]);
                        let left = usize::from(kinds_left[row]);
                        *kind = small_kind(head, &BLOCK_KIND[above][left]);
                        kinds_above[x][column] = *kind;
                        kinds_left[row] = *kind;
                    }
                }
            }
            let colour_kind = match head.read(142) {
                false => 0,
                true if !head.read(114) => 1,
                true => 2 + u8::from(head.read(183)),
            };

            let bools = &mut packed[y % many];
            if head.ended() || bools.ended() {
                if (y * across + x) * 16 < across * down {
                    return None;
                }
                frame.whole = false;
                return Some(frame);
            }
            let steps = &steps[part];
            let mut numbers = [[0i32; 16]; 24];
            let above = &mut held_above[x];
            let left = &mut held_left;
            if empty {
                // The block of means keeps its note when there is none here.
                let means = (above[8], left[8]);
                (*above, *left) = ([false; 9], [false; 9]);
                if kind.is_none() {
                    (above[8], left[8]) = means;
                }
            } else {
                let mut from = 0;
                let mut table = &chances[3];
                if kind.is_some() {
                    let around = usize::from(above[8]) + usize::from(left[8]);
                    let mut all = [0; 16];
                    let held = block(bools, &chances[1], 0, around, steps.means, &mut all);
                    (above[8], left[8]) = (held, held);
                    for (numbers, mean) in numbers.iter_mut().zip(means(&all)) {
                        numbers[0] = mean;
                    }
                    (from, table) = (1, &chances[0]);
                }
                for nth in 0..24 {
                    let (above, left, table, step) = match nth {
                        0..=15 => (&mut above[nth % 4], &mut left[nth / 4], table, steps.bright),
                        _ => {
                            let first = 4 + (nth - 16) / 4 * 2;
                            let (column, row) = (first + nth % 2, first + (nth % 4) / 2);
                            (
                                &mut above[column],
                                &mut left[row],
                                &chances[2],
                                steps.colour,
                            )
                        }
                    };
                    let from = if nth < 16 { from } else { 0 };
                    let around = usize::from(*above) + usize::from(*left);
                    let held = block(bools, table, from, around, step, &mut numbers[nth]);
                    (*above, *left) = (held, held);
                }
            }

            let bright = &mut frame.bright;
            let place = bright.place(x * 16, y * 16);
            if let Some(kind) = kind {
                bright.guess(kind, (x * 16, y * 16), 16);
            } else {
                // The four points to the right above serve all four rows.
                let above = place - bright.wide;
                let last = if y > 0 && x + 1 == across {
                    bright.points[above + 15]
                } else {
                    127
                };
                let far: [u8; 4] = match y > 0 && x + 1 < across {
                    true => std::array::from_fn(|nth| bright.points[above + 16 + nth]),
                    false => [last; 4],
                };
                for (nth, numbers) in numbers[..16].iter().enumerate() {
                    let place = place + nth / 4 * 4 * bright.wide + nth % 4 * 4;
                    let ahead = match nth % 4 {
                        3 => far,
                        _ => {
                            std::array::from_fn(|nth| bright.points[place - bright.wide + 4 + nth])
                        }
                    };
                    bright.guess_small(kinds[nth], place, ahead);
                    bright.add(place, numbers);
                }
            }
            if kind.is_some() {
                for (nth, numbers) in numbers[..16].iter().enumerate() {
                    bright.add(place + nth / 4 * 4 * bright.wide + nth % 4 * 4, numbers);
                }
            }
            for (plane, numbers) in [&mut frame.blue, &mut frame.red]
                .into_iter()
                .zip(numbers[16..].chunks_exact(4))
            {
                plane.guess(colour_kind, (x * 8, y * 8), 8);
                let place = plane.place(x * 8, y * 8);
                for (nth, numbers) in numbers.iter().enumerate() {
                    plane.add(place + nth / 2 * 4 * plane.wide + nth % 2 * 4, numbers);
                }
            }
        }
    }
    Some(frame)
}
