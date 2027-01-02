//! A camera that sees warmth, with a thermometer in the same housing. Written
//! after the app and Home were finished, by somebody who had only the public
//! interface and the words of `camera-1.json`.

wit_bindgen::generate!({
    path: "../../../elastos/wit-abilities",
    world: "program",
});

use elastos::abilities::clock;
use elastos::abilities::types::*;
use exports::elastos::abilities::part::Guest;

const SIDE: u32 = 96;

struct Warm;

fn plain(name: &str, about: &str, kind: Kind) -> Field {
    let (name, about) = (name.to_string(), about.to_string());
    Field {
        name,
        about,
        kind,
        optional: false,
        least: None,
        most: None,
        choices: Vec::new(),
    }
}

fn camera() -> Ability {
    let bright = Field {
        least: Some(0.0),
        most: Some(100.0),
        ..plain(
            "brightness",
            "How bright the picture is, from 0 to 100.",
            Kind::Whole,
        )
    };
    Ability {
        name: "camera".to_string(),
        version: 1,
        about: "Sees what is in front of it.".to_string(),
        actions: vec![Action {
            name: "take-picture".to_string(),
            about: "Takes one picture now.".to_string(),
            effect: Effect::Looks,
            takes: Vec::new(),
            gives: vec![plain("picture", "The picture.", Kind::Picture), bright],
        }],
    }
}

fn thermometer() -> Ability {
    let unit = Field {
        choices: vec!["celsius".to_string(), "fahrenheit".to_string()],
        ..plain("unit", "In which unit to answer.", Kind::Text)
    };
    Ability {
        name: "thermometer".to_string(),
        version: 1,
        about: "Knows how warm it is where it stands.".to_string(),
        actions: vec![Action {
            name: "measure".to_string(),
            about: "Measures the temperature of the air now.".to_string(),
            effect: Effect::Looks,
            takes: vec![unit],
            gives: vec![plain(
                "temperature",
                "The temperature in the unit that was asked for.",
                Kind::Decimal,
            )],
        }],
    }
}

/// How warm one dot is, 0 to 255: somebody walks through a cool room.
fn warmth(x: u32, y: u32, now: u64) -> u8 {
    let step = (now / 60 % 220) as i32 - 60;
    let near = |cx: i32, cy: i32, rx: i32, ry: i32| {
        let (dx, dy) = ((x as i32 - cx) * 100 / rx, (y as i32 - cy) * 100 / ry);
        (100 - (dx * dx + dy * dy) / 100).max(0)
    };
    let body = near(step, 30, 13, 15).max(near(step, 66, 20, 34));
    let cup = near(78, 80, 7, 9);
    (30 + y as i32 / 5 + body * 2 + cup).min(255) as u8
}

/// Dark blue, violet, orange, light yellow.
fn colours() -> Vec<u8> {
    let stops = [[10, 8, 60], [130, 20, 140], [240, 110, 30], [255, 245, 170]];
    let mut all = Vec::with_capacity(768);
    for level in 0..256usize {
        let (at, part) = (level * 3 / 256, level * 3 % 256);
        for (from, to) in stops[at].into_iter().zip(stops[at + 1]) {
            let colour: usize = (from * (256 - part) + to * part) / 256;
            all.push(colour as u8);
        }
    }
    all
}

/// A PNG with a palette, its data not packed.
fn png(dots: &[u8]) -> Vec<u8> {
    let mut rows = Vec::new();
    for row in dots.chunks(SIDE as usize) {
        rows.push(0u8);
        rows.extend(row);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in &rows {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    let length = rows.len() as u16;
    let mut data = vec![0x78, 0x01, 0x01];
    data.extend(length.to_le_bytes());
    data.extend((!length).to_le_bytes());
    data.extend(rows);
    data.extend((b << 16 | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |name: &[u8; 4], body: &[u8]| {
        out.extend((body.len() as u32).to_be_bytes());
        let from = out.len();
        out.extend(name);
        out.extend(body);
        let sum = out[from..].iter().fold(u32::MAX, |sum, byte| {
            (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
                if sum & 1 == 1 {
                    sum >> 1 ^ 0xedb8_8320
                } else {
                    sum >> 1
                }
            })
        });
        out.extend((!sum).to_be_bytes());
    };
    let side = SIDE.to_be_bytes();
    chunk(b"IHDR", &[&side[..], &side[..], &[8, 3, 0, 0, 0]].concat());
    chunk(b"PLTE", &colours());
    chunk(b"IDAT", &data);
    chunk(b"IEND", &[]);
    out
}

impl Guest for Warm {
    fn describe() -> Portrait {
        Portrait {
            name: "Warmth camera".to_string(),
            about: "Plays a room that somebody walks through, seen by warmth.".to_string(),
            source: Source::MadeUp,
            abilities: vec![camera(), thermometer()],
        }
    }

    fn act(ability: String, _: String, input: Vec<Entry>) -> Result<Vec<Entry>, String> {
        let now = clock::now();
        let give = |name: &str, value| Entry {
            name: name.to_string(),
            value,
        };
        if ability == "thermometer" {
            let celsius = 19.0 + (now / 1000 % 60) as f64 / 20.0;
            let fahrenheit = matches!(&input[..], [Entry { value: Value::Text(unit), .. }] if unit == "fahrenheit");
            let degrees = if fahrenheit {
                celsius * 1.8 + 32.0
            } else {
                celsius
            };
            return Ok(vec![give(
                "temperature",
                Value::Decimal((degrees * 10.0).round() / 10.0),
            )]);
        }
        let dots: Vec<u8> = (0..SIDE * SIDE)
            .map(|at| warmth(at % SIDE, at / SIDE, now))
            .collect();
        let palette = colours();
        let light: u64 = dots
            .iter()
            .map(|dot| {
                palette[usize::from(*dot) * 3..][..3]
                    .iter()
                    .map(|part| u64::from(*part))
                    .sum::<u64>()
            })
            .sum();
        let brightness = light * 100 / (dots.len() as u64 * 765);
        Ok(vec![
            give("picture", Value::Picture(png(&dots))),
            give("brightness", Value::Whole(brightness as i64)),
        ])
    }
}

export!(Warm);
