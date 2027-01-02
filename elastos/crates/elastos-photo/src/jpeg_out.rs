//! Writes a small picture as a JPEG file: in one go, colours at half the size,
//! with the code tables that the standard prints as an example.

use crate::Picture;

/// By place in the zigzag order.
const BRIGHT: [u8; 64] = [
    16, 11, 12, 14, 12, 10, 16, 14, 13, 14, 18, 17, 16, 19, 24, 40, 26, 24, 22, 22, 24, 49, 35, 37,
    29, 40, 58, 51, 61, 60, 57, 51, 56, 55, 64, 72, 92, 78, 64, 68, 87, 69, 55, 56, 80, 109, 81,
    87, 95, 98, 103, 104, 103, 62, 77, 113, 121, 112, 100, 120, 92, 101, 103, 99,
];
const COLOUR: [u8; 64] = [
    17, 18, 18, 24, 21, 24, 47, 26, 26, 47, 99, 66, 56, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];
const PLACE: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

type Table = ([u8; 16], &'static [u8]);

const FIRST_BRIGHT: Table = (
    [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0],
    &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
);
const FIRST_COLOUR: Table = (
    [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0],
    &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
);
const OTHER_BRIGHT: Table = (
    [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125],
    b"\x01\x02\x03\x00\x04\x11\x05\x12\x21\x31\x41\x06\x13\x51\x61\x07\x22\x71\x14\x32\x81\x91\xa1\
\x08\x23\x42\xb1\xc1\x15\x52\xd1\xf0\x24\x33\x62\x72\x82\x09\x0a\x16\x17\x18\x19\x1a\x25\x26\x27\
\x28\x29\x2a\x34\x35\x36\x37\x38\x39\x3a\x43\x44\x45\x46\x47\x48\x49\x4a\x53\x54\x55\x56\x57\x58\
\x59\x5a\x63\x64\x65\x66\x67\x68\x69\x6a\x73\x74\x75\x76\x77\x78\x79\x7a\x83\x84\x85\x86\x87\x88\
\x89\x8a\x92\x93\x94\x95\x96\x97\x98\x99\x9a\xa2\xa3\xa4\xa5\xa6\xa7\xa8\xa9\xaa\xb2\xb3\xb4\xb5\
\xb6\xb7\xb8\xb9\xba\xc2\xc3\xc4\xc5\xc6\xc7\xc8\xc9\xca\xd2\xd3\xd4\xd5\xd6\xd7\xd8\xd9\xda\xe1\
\xe2\xe3\xe4\xe5\xe6\xe7\xe8\xe9\xea\xf1\xf2\xf3\xf4\xf5\xf6\xf7\xf8\xf9\xfa",
);
const OTHER_COLOUR: Table = (
    [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 119],
    b"\x00\x01\x02\x03\x11\x04\x05\x21\x31\x06\x12\x41\x51\x07\x61\x71\x13\x22\x32\x81\x08\x14\x42\
\x91\xa1\xb1\xc1\x09\x23\x33\x52\xf0\x15\x62\x72\xd1\x0a\x16\x24\x34\xe1\x25\xf1\x17\x18\x19\x1a\
\x26\x27\x28\x29\x2a\x35\x36\x37\x38\x39\x3a\x43\x44\x45\x46\x47\x48\x49\x4a\x53\x54\x55\x56\x57\
\x58\x59\x5a\x63\x64\x65\x66\x67\x68\x69\x6a\x73\x74\x75\x76\x77\x78\x79\x7a\x82\x83\x84\x85\x86\
\x87\x88\x89\x8a\x92\x93\x94\x95\x96\x97\x98\x99\x9a\xa2\xa3\xa4\xa5\xa6\xa7\xa8\xa9\xaa\xb2\xb3\
\xb4\xb5\xb6\xb7\xb8\xb9\xba\xc2\xc3\xc4\xc5\xc6\xc7\xc8\xc9\xca\xd2\xd3\xd4\xd5\xd6\xd7\xd8\xd9\
\xda\xe2\xe3\xe4\xe5\xe6\xe7\xe8\xe9\xea\xf2\xf3\xf4\xf5\xf6\xf7\xf8\xf9\xfa",
);

/// By symbol: the code and how long it is.
fn codes(table: &Table) -> [(u32, u32); 256] {
    let mut codes = [(0, 0); 256];
    let mut symbols = table.1.iter();
    let mut code = 0;
    for (length, count) in table.0.iter().enumerate() {
        for symbol in symbols.by_ref().take(usize::from(*count)) {
            codes[usize::from(*symbol)] = (code, length as u32 + 1);
            code += 1;
        }
        code <<= 1;
    }
    codes
}

struct Bits {
    out: Vec<u8>,
    bits: u32,
    count: u32,
}

impl Bits {
    fn put(&mut self, (value, length): (u32, u32)) {
        self.bits = (self.bits << length) | value;
        self.count += length;
        while self.count >= 8 {
            self.count -= 8;
            let byte = (self.bits >> self.count) as u8;
            self.out.push(byte);
            if byte == 0xFF {
                self.out.push(0);
            }
        }
        self.bits &= (1 << self.count) - 1;
    }
}

fn steps(table: &[u8; 64], quality: u8) -> [u8; 64] {
    let quality = u32::from(quality.clamp(1, 100));
    let scale = if quality < 50 {
        5000 / quality
    } else {
        200 - quality * 2
    };
    table.map(|step| ((u32::from(step) * scale + 50) / 100).clamp(1, 255) as u8)
}

fn part(out: &mut Vec<u8>, mark: u8, body: &[u8]) {
    out.extend([0xFF, mark]);
    out.extend(((body.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(body);
}

/// One wave by point: half the cosine, and less for the first.
fn waves() -> [[f32; 8]; 8] {
    std::array::from_fn(|wave| {
        std::array::from_fn(|point| {
            let angle = (2 * point + 1) as f64 * wave as f64 * std::f64::consts::PI / 16.0;
            let height = if wave == 0 { 0.5f64.sqrt() } else { 1.0 };
            (0.5 * height * angle.cos()) as f32
        })
    })
}

struct Ink {
    steps: [u8; 64],
    first: [(u32, u32); 256],
    other: [(u32, u32); 256],
    before: i32,
}

impl Ink {
    fn block(&mut self, bits: &mut Bits, points: &[f32; 64], waves: &[[f32; 8]; 8]) {
        let mut lines = [0.0f32; 64];
        for (line, row) in lines.chunks_exact_mut(8).zip(points.chunks_exact(8)) {
            for (sum, wave) in line.iter_mut().zip(waves) {
                *sum = row
                    .iter()
                    .zip(wave)
                    .map(|(point, share)| point * share)
                    .sum();
            }
        }
        let mut numbers = [0i32; 64];
        for (nth, place) in PLACE.iter().enumerate() {
            let (down, across) = (usize::from(place / 8), usize::from(place % 8));
            let sum: f32 = (0..8)
                .map(|row| lines[row * 8 + across] * waves[down][row])
                .sum();
            let number = (sum / f32::from(self.steps[nth])).round() as i32;
            numbers[nth] = number.clamp(-1023, 1023);
        }
        let number = |value: i32| {
            let size = 32 - value.unsigned_abs().leading_zeros();
            let bits = if value < 0 {
                value + (1 << size) - 1
            } else {
                value
            };
            (bits as u32, size)
        };
        let (value, size) = number(numbers[0] - self.before);
        self.before = numbers[0];
        bits.put(self.first[size as usize]);
        bits.put((value, size));
        let mut zeros = 0;
        for value in &numbers[1..] {
            if *value == 0 {
                zeros += 1;
                continue;
            }
            while zeros > 15 {
                bits.put(self.other[0xF0]);
                zeros -= 16;
            }
            let (value, size) = number(*value);
            bits.put(self.other[zeros << 4 | size as usize]);
            bits.put((value, size));
            zeros = 0;
        }
        if zeros > 0 {
            bits.put(self.other[0]);
        }
    }
}

pub(crate) fn write(picture: &Picture, quality: u8) -> Vec<u8> {
    let (width, height) = (picture.width, picture.height);
    let bright = steps(&BRIGHT, quality);
    let colour = steps(&COLOUR, quality);
    let mut out = vec![0xFF, 0xD8];
    part(&mut out, 0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
    if let Some(table) = &picture.colours {
        part(
            &mut out,
            0xE2,
            &[b"ICC_PROFILE\0\x01\x01", &table[..]].concat(),
        );
    }
    part(&mut out, 0xDB, &[&[0][..], &bright, &[1], &colour].concat());
    let (high, wide) = ((height as u16).to_be_bytes(), (width as u16).to_be_bytes());
    let frame = [
        8, high[0], high[1], wide[0], wide[1], 3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1,
    ];
    part(&mut out, 0xC0, &frame);
    let tables = [
        (0x00, &FIRST_BRIGHT),
        (0x10, &OTHER_BRIGHT),
        (0x01, &FIRST_COLOUR),
        (0x11, &OTHER_COLOUR),
    ];
    for (place, table) in tables {
        part(&mut out, 0xC4, &[&[place][..], &table.0, table.1].concat());
    }
    part(&mut out, 0xDA, &[3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0]);

    let mut bits = Bits {
        out,
        bits: 0,
        count: 0,
    };
    let ink = |steps, first, other| Ink {
        steps,
        first: codes(first),
        other: codes(other),
        before: 0,
    };
    let mut inks = [
        ink(bright, &FIRST_BRIGHT, &OTHER_BRIGHT),
        ink(colour, &FIRST_COLOUR, &OTHER_COLOUR),
        ink(colour, &FIRST_COLOUR, &OTHER_COLOUR),
    ];
    let waves = waves();
    // Past the edge the last point goes on.
    let point = |x: usize, y: usize| {
        let at = (y.min(height - 1) * width + x.min(width - 1)) * 3;
        [0, 1, 2].map(|colour| f32::from(picture.rgb[at + colour]))
    };
    for top in (0..height).step_by(16) {
        for left in (0..width).step_by(16) {
            let mut unit = [[0.0f32; 256]; 3];
            for (nth, at) in (0..256).map(|nth| (nth, (left + nth % 16, top + nth / 16))) {
                let [red, green, blue] = point(at.0, at.1);
                unit[0][nth] = 0.299 * red + 0.587 * green + 0.114 * blue - 128.0;
                unit[1][nth] = -0.168_736 * red - 0.331_264 * green + 0.5 * blue;
                unit[2][nth] = 0.5 * red - 0.418_688 * green - 0.081_312 * blue;
            }
            for block in 0..4 {
                let from = (block / 2) * 128 + (block % 2) * 8;
                let points = std::array::from_fn(|nth| unit[0][from + (nth / 8) * 16 + nth % 8]);
                inks[0].block(&mut bits, &points, &waves);
            }
            for part in 1..3 {
                let points = std::array::from_fn(|nth| {
                    let at = (nth / 8) * 32 + (nth % 8) * 2;
                    (unit[part][at]
                        + unit[part][at + 1]
                        + unit[part][at + 16]
                        + unit[part][at + 17])
                        / 4.0
                });
                inks[part].block(&mut bits, &points, &waves);
            }
        }
    }
    if bits.count > 0 {
        let rest = 8 - bits.count;
        bits.put(((1 << rest) - 1, rest));
    }
    let mut out = bits.out;
    out.extend([0xFF, 0xD9]);
    out
}
