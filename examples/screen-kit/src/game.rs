//! A ball that jumps: a picture that moves, with keys, a pointer, a game pad
//! and sound.

use elastos_capsule_os::v3::{
    words::Area, Answer, Event, Happening, Home, Inputs, Pixels, PointerKind, Screen,
};

const WIDE: i32 = 160;
const HIGH: i32 = 90;
const BALL: i32 = 6;
const RATE: u32 = 22_050;
/// Buttons of a game pad, by their number in a browser.
const PAD_A: u32 = 1;
const PAD_LEFT: u32 = 1 << 14;
const PAD_RIGHT: u32 = 1 << 15;

pub struct Game {
    plays: bool,
    ball: (i32, i32),
    /// Points for each step, in tenths.
    speed: (i32, i32),
    beep: bool,
    jumps: u32,
}

impl Default for Game {
    fn default() -> Self {
        Self {
            plays: false,
            ball: (WIDE * 5, HIGH * 5),
            speed: (13, 0),
            beep: false,
            jumps: 0,
        }
    }
}

impl Game {
    pub fn plays(&self) -> bool {
        self.plays
    }

    #[cfg(test)]
    pub fn jumps(&self) -> u32 {
        self.jumps
    }

    pub fn screen(&self, page: &mut Screen) {
        page.row("game-row", |page| {
            let label = if self.plays { "Pause" } else { "Play" };
            page.button("play", label)
                .icon(if self.plays { "pause" } else { "play" })
                .primary();
            page.caption("jumps", &format!("{} jumps", self.jumps));
        });
        let size = (WIDE as u32, HIGH as u32);
        page.surface("game-picture", "A jumping ball", size)
            .hears(Inputs::KEYS | Inputs::POINTER | Inputs::PAD)
            .sound();
        page.caption("game-keys", "Space or a press jumps. The arrows push it.");
    }

    fn jump(&mut self) {
        self.speed.1 = -45;
        self.jumps += 1;
        self.beep = true;
    }

    pub fn on_event(&mut self, event: &Event) {
        if event.pressed() == Some("play") {
            self.plays = !self.plays;
        }
        match event.what() {
            Some(Happening::Key(_, key)) if key.down => match key.code.as_str() {
                "Space" => self.jump(),
                "ArrowLeft" => self.speed.0 = -20,
                "ArrowRight" => self.speed.0 = 20,
                _ => {}
            },
            Some(Happening::Pointer(_, pointer)) if pointer.kind == PointerKind::Down => {
                self.jump()
            }
            Some(Happening::Pad(_, pad)) => {
                if pad.buttons & PAD_A != 0 {
                    self.jump();
                }
                if pad.buttons & PAD_LEFT != 0 || pad.left_x < -8_000 {
                    self.speed.0 = -20;
                }
                if pad.buttons & PAD_RIGHT != 0 || pad.left_x > 8_000 {
                    self.speed.0 = 20;
                }
            }
            _ => {}
        }
    }

    /// One step, and its picture. Home says when the next one is due.
    pub async fn beat<H: Home>(&mut self, home: &mut H) -> Answer {
        self.step();
        if std::mem::take(&mut self.beep) {
            home.play(0, "game-picture", RATE, 1, tone(440)).await?;
        }
        let whole = Area {
            x: 0,
            y: 0,
            width: WIDE as u32,
            height: HIGH as u32,
        };
        home.show(0, "game-picture", Pixels::Rgb565, whole, self.picture())
            .await?;
        Ok(())
    }

    fn step(&mut self) {
        self.speed.1 += 2;
        for (place, speed, end) in [
            (&mut self.ball.0, &mut self.speed.0, WIDE),
            (&mut self.ball.1, &mut self.speed.1, HIGH),
        ] {
            *place += *speed;
            let (first, last) = (BALL * 10, (end - BALL) * 10);
            if *place <= first || *place >= last {
                *place = (*place).clamp(first, last);
                *speed = -*speed * 9 / 10;
            }
        }
    }

    /// Two bytes for each point.
    fn picture(&self) -> Vec<u8> {
        let (x, y) = (self.ball.0 / 10, self.ball.1 / 10);
        let mut points = Vec::with_capacity((WIDE * HIGH * 2) as usize);
        for row in 0..HIGH {
            for column in 0..WIDE {
                let (dx, dy) = (column - x, row - y);
                let colour: u16 = match dx * dx + dy * dy < BALL * BALL {
                    true => 0xfca0,
                    false => 0x0841 + (row as u16 / 12) * 0x0020,
                };
                points.extend(colour.to_le_bytes());
            }
        }
        points
    }
}

/// A short tone that grows quiet.
fn tone(pitch: u32) -> Vec<u8> {
    let samples = RATE / 12;
    let wave = (0..samples).map(|at| {
        let high = (at * pitch * 2 / RATE).is_multiple_of(2);
        let loud = 6_000 * (samples - at) as i32 / samples as i32;
        (if high { loud } else { -loud }) as i16
    });
    wave.flat_map(i16::to_le_bytes).collect()
}
