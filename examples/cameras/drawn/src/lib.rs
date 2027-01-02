//! A camera that does not exist. It draws a bay by day and by night. It asks
//! for nothing but the time.

use cameras_kit::png::Image;
use cameras_kit::{camera, clock, picture, Entry, Part, Portrait, Source};

const WIDTH: usize = 160;
const HEIGHT: usize = 120;

struct Drawn;

fn mix(from: [u8; 3], to: [u8; 3], part: f32) -> [u8; 3] {
    let one =
        |at: usize| (f32::from(from[at]) + (f32::from(to[at]) - f32::from(from[at])) * part) as u8;
    [one(0), one(1), one(2)]
}

/// One day of the bay takes a minute.
fn bay(now: u64) -> Image {
    let day = (now % 60_000) as f32 / 60_000.0;
    let light = 0.5 - 0.5 * (day * core::f32::consts::TAU).cos();
    let mut image = Image::new(WIDTH, HEIGHT, [0; 3]);
    let sun = (day * WIDTH as f32, 74.0 - 52.0 * light);
    let boat = (now / 90 % (WIDTH as u64 + 40)) as f32 - 20.0;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let (fx, fy) = (x as f32, y as f32);
            let hill = 62.0 + 9.0 * (fx / 19.0).sin() + 6.0 * (fx / 7.3 + 1.0).sin();
            let far = ((fx - sun.0).powi(2) + (fy - sun.1).powi(2)).sqrt();
            let wave = (fx / 5.0 + fy * 1.7 + now as f32 / 400.0).sin();
            let sail = fx - boat;
            let colour = if (68.0..86.0).contains(&fy) && sail >= 0.0 && sail <= (fy - 68.0) * 0.6 {
                mix([120, 120, 140], [250, 250, 245], light)
            } else if (86.0..91.0).contains(&fy) && (sail - 4.0).abs() < 13.0 - (fy - 86.0) * 1.4 {
                mix([50, 25, 25], [150, 60, 45], light)
            } else if fy > 80.0 {
                let water = mix([10, 20, 45], [35, 110, 150], light);
                mix(water, [255, 255, 255], (wave - 0.6).max(0.0) * 0.5)
            } else if fy > hill {
                mix([12, 28, 30], [70, 130, 80], light)
            } else if far < 8.0 {
                [255, 225, 130]
            } else {
                mix(
                    mix([14, 18, 48], [120, 180, 235], light),
                    [255, 200, 150],
                    fy / 160.0,
                )
            };
            image.dot(x, y, colour);
        }
    }
    image
}

impl Part for Drawn {
    fn describe() -> Portrait {
        Portrait {
            name: "Drawn camera".into(),
            about: "Draws a bay with a boat. There is no camera and no bay.".into(),
            source: Source::MadeUp,
            abilities: vec![camera()],
        }
    }

    fn act(_: String, _: String, _: Vec<Entry>) -> Result<Vec<Entry>, String> {
        Ok(picture(&bay(clock::now())))
    }
}

cameras_kit::export_program!(Drawn);
