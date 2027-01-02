//! The app. It knows one thing: what a camera is. It asks Home for cameras each
//! time, so one that is added later is on the wall without a new version of the
//! app. It is not told what stands behind a camera, and it has no way to ask.

use cameras_kit::png::Image;
use cameras_kit::{camera, entry, others, wall, Entry, Part, Portrait, Source, Trouble, Value};

const WIDTH: usize = 160;
const HEIGHT: usize = 120;
const GAP: usize = 6;
const MOST: usize = 16;
const DARK: [u8; 3] = [24, 26, 32];

/// The numbers 0 to 9, three dots wide and five dots high.
const DIGITS: [u16; 10] = [
    0b111_101_101_101_111,
    0b010_110_010_010_111,
    0b111_001_111_100_111,
    0b111_001_111_001_111,
    0b101_101_111_001_001,
    0b111_100_111_001_111,
    0b111_100_111_101_111,
    0b111_001_010_010_010,
    0b111_101_111_101_111,
    0b111_101_111_001_111,
];

fn number(image: &mut Image, left: usize, top: usize, number: usize) {
    let digits = number.to_string();
    for y in 0..14 {
        for x in 0..digits.len() * 8 + 2 {
            image.dot(left + x, top + y, DARK);
        }
    }
    for (place, digit) in digits.bytes().enumerate() {
        let shape = DIGITS[usize::from(digit - b'0')];
        for dot in 0..15 {
            if shape >> (14 - dot) & 1 == 1 {
                for corner in 0..4 {
                    let x = left + 2 + place * 8 + dot % 3 * 2 + corner % 2;
                    image.dot(x, top + 2 + dot / 3 * 2 + corner / 2, [255, 255, 255]);
                }
            }
        }
    }
}

struct Wall;

impl Part for Wall {
    fn describe() -> Portrait {
        Portrait {
            name: "Camera wall".into(),
            about: "Puts the pictures of all cameras beside each other.".into(),
            source: Source::OtherParts,
            abilities: vec![wall()],
        }
    }

    fn act(_: String, _: String, input: Vec<Entry>) -> Result<Vec<Entry>, String> {
        let mut cameras = others::find(&camera());
        cameras.truncate(MOST);
        let wide = if cameras.len() > 4 { 3 } else { 2 };
        let columns = input.iter().find_map(|entry| match entry.value {
            Value::Whole(columns) => Some(columns as usize),
            _ => None,
        });
        let columns = columns.unwrap_or(wide).min(cameras.len().max(1));
        let rows = cameras.len().max(1).div_ceil(columns);
        let size = (columns * (WIDTH + GAP) + GAP, rows * (HEIGHT + GAP) + GAP);
        let mut all = Image::new(size.0, size.1, DARK);
        let mut words = Vec::new();
        for (at, camera) in cameras.iter().enumerate() {
            let left = GAP + at % columns * (WIDTH + GAP);
            let top = GAP + at / columns * (HEIGHT + GAP);
            let taken = others::act(&camera.handle, "take-picture", &[]);
            let image = taken.and_then(|entries| {
                let picture = entries.iter().find_map(|entry| match &entry.value {
                    Value::Picture(bytes) => Image::read(bytes),
                    _ => None,
                });
                picture.ok_or(Trouble::NoAnswer)
            });
            let how = match &image {
                Ok(_) => "a picture",
                Err(Trouble::NotAllowed) => "not allowed any more",
                Err(_) => "no picture",
            };
            words.push(format!("{}: {}, {how}", at + 1, camera.label));
            let image = image.map_or_else(|_| cross(), |image| image.sized(WIDTH, HEIGHT));
            for y in 0..HEIGHT {
                for x in 0..WIDTH {
                    all.dot(left + x, top + y, image.at(x, y));
                }
            }
            number(&mut all, left, top, at + 1);
        }
        if cameras.is_empty() {
            words.push("There is no camera to use. The owner of this Home can allow one.".into());
        }
        Ok(vec![
            entry("picture", Value::Picture(all.write())),
            entry("summary", Value::Text(words.join("; "))),
        ])
    }
}

/// What stands on the wall for a camera that gave no picture.
fn cross() -> Image {
    let mut image = Image::new(WIDTH, HEIGHT, [52, 56, 66]);
    for step in 0..HEIGHT {
        for wide in 0..3 {
            let x = (WIDTH - HEIGHT) / 2 + step + wide;
            image.dot(x, step, [90, 95, 108]);
            image.dot(WIDTH - 1 - x, step, [90, 95, 108]);
        }
    }
    image
}

cameras_kit::export_program!(Wall);
