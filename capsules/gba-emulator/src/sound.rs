//! The sound of the console for Home: its own rate becomes Home's, and it runs
//! a little faster or slower so that neither side waits for the other.
//!
//! The console makes 59.73 pictures a second and Home shows 60. Without this
//! the sound would run ahead by a quarter of a second every minute.

use std::f32::consts::PI;

/// What a page plays at without changing it once more.
pub const RATE: u32 = 48_000;
/// How much sound waits at Home when all goes well: enough for a page that is
/// late once, too little to be heard as a delay.
const WAITING_MS: f32 = 60.0;
/// The most by which the sound is stretched. Nobody hears one part in a hundred.
const STRETCH: f32 = 0.01;

/// Samples on each side that make one new one.
const REACH: usize = 12;
const TAPS: usize = 2 * REACH;
const STEPS: usize = 64;

pub struct Sound {
    /// The last samples of before, left and right.
    before: Vec<[f32; 2]>,
    /// Where the next new sample stands behind the first of `before`.
    at: f64,
    /// How much of its neighbours a sample takes, for each place between two,
    /// with the step it was made for. A game has one rate or two, and four
    /// speeds.
    weights: Vec<(f32, Vec<[f32; TAPS]>)>,
    waiting: u32,
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            // One short of a sample, so that nothing comes out before something came in.
            before: vec![[0.0; 2]; TAPS - 1],
            at: 0.0,
            weights: Vec::new(),
            waiting: WAITING_MS as u32,
        }
    }
}

impl Sound {
    /// What Home said still waits to be heard, in milliseconds.
    pub fn waits(&mut self, milliseconds: u32) {
        self.waiting = milliseconds;
    }

    /// Turns pairs of the console's rate into bytes for Home. `faster` is how
    /// many pictures of the game one of Home's holds, `volume` 0 to 100.
    pub fn next(&mut self, heard: &[i16], rate: u32, faster: u32, volume: u8) -> Vec<u8> {
        if rate == 0 || faster == 0 {
            return Vec::new();
        }
        let off = (self.waiting as f32 - WAITING_MS) / WAITING_MS;
        let stretch = 1.0 + (off * STRETCH).clamp(-STRETCH, STRETCH);
        let step = rate as f32 * faster as f32 / RATE as f32;
        let made = self.weights.iter().position(|(own, _)| *own == step);
        let made = made.unwrap_or_else(|| {
            self.weights.truncate(8);
            self.weights.insert(0, (step, weights(step)));
            0
        });
        let weights = &self.weights[made].1;
        let step = f64::from(step * stretch);
        let pairs = heard.chunks_exact(2);
        self.before
            .extend(pairs.map(|pair| [f32::from(pair[0]), f32::from(pair[1])]));
        let gain = f32::from(volume.min(100)) / 100.0;
        let mut bytes = Vec::new();
        while self.at as usize + TAPS <= self.before.len() {
            let first = self.at as usize;
            let place = ((self.at - first as f64) * STEPS as f64) as usize;
            let mut sums = [0.0; 2];
            let near = &self.before[first..first + TAPS];
            for (sample, weight) in near.iter().zip(&weights[place]) {
                sums[0] += sample[0] * weight;
                sums[1] += sample[1] * weight;
            }
            for sum in sums {
                // Out of range becomes the loudest there is.
                bytes.extend(((sum * gain).round() as i16).to_le_bytes());
            }
            self.at += step;
        }
        let done = (self.at as usize).min(self.before.len());
        self.before.drain(..done);
        self.at -= done as f64;
        bytes
    }
}

/// Weights that let through what both rates can carry, and little else.
fn weights(step: f32) -> Vec<[f32; TAPS]> {
    let pass = 0.94 / step.max(1.0);
    let made = (0..STEPS).map(|place| {
        let between = place as f32 / STEPS as f32;
        let mut row = [0.0; TAPS];
        for (at, weight) in row.iter_mut().enumerate() {
            let far = at as f32 - (REACH as f32 - 1.0) - between;
            let wave = match far.abs() < 1e-6 {
                true => 1.0,
                false => (PI * far * pass).sin() / (PI * far * pass),
            };
            let edge = (0.5 + 0.5 * (PI * far / REACH as f32).cos()).max(0.0);
            *weight = wave * edge;
        }
        let sum: f32 = row.iter().sum();
        row.map(|weight| weight / sum)
    });
    made.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hertz: f32, pairs: usize) -> Vec<i16> {
        let sample = |at: usize| (2.0 * PI * hertz * at as f32 / rate as f32).sin() * 10_000.0;
        let pair = |at| [sample(at) as i16, (-sample(at)) as i16];
        (0..pairs).flat_map(pair).collect()
    }

    fn samples(bytes: &[u8]) -> Vec<i16> {
        let pairs = bytes.chunks_exact(2);
        pairs.map(|it| i16::from_le_bytes([it[0], it[1]])).collect()
    }

    /// How often the left side comes from deep below the middle to high above it.
    /// The faint ripple before the first wave is none.
    fn waves(sound: &[i16]) -> usize {
        let mut below = true;
        let mut waves = 0;
        for sample in sound.iter().step_by(2) {
            if below && *sample > 5_000 {
                (below, waves) = (false, waves + 1);
            } else if *sample < -5_000 {
                below = true;
            }
        }
        waves
    }

    #[test]
    fn a_tone_of_any_rate_of_the_console_is_the_same_tone_for_home() {
        for rate in [32_768, 65_536, 131_072] {
            let mut sound = Sound::default();
            let mut all = Vec::new();
            // One second, a picture at a time.
            for part in tone(rate, 440.0, rate as usize).chunks(rate as usize / 60 * 2) {
                all.extend(samples(&sound.next(part, rate, 1, 100)));
            }
            let pairs = all.len() / 2;
            assert!(pairs.abs_diff(48_000) < 60, "{rate} gives {pairs} pairs");
            assert!(waves(&all).abs_diff(440) <= 1, "{rate}: {}", waves(&all));
            let loudest = all.iter().map(|it| it.unsigned_abs()).max().unwrap();
            assert!((9_700..10_300).contains(&loudest), "{rate}: {loudest}");
            for pair in all.chunks_exact(2) {
                assert!((i32::from(pair[0]) + i32::from(pair[1])).abs() <= 2);
            }
        }
    }

    #[test]
    fn what_home_cannot_play_is_left_out_and_not_folded_back() {
        let mut sound = Sound::default();
        let high = tone(131_072, 40_000.0, 13_107);
        let out = samples(&sound.next(&high, 131_072, 1, 100));
        let loudest = out[200..].iter().map(|it| it.unsigned_abs()).max().unwrap();
        assert!(loudest < 400, "{loudest}");
    }

    #[test]
    fn the_volume_goes_from_nothing_to_all() {
        for (volume, expected) in [(0, 0), (50, 5_000), (100, 10_000), (200, 10_000)] {
            let mut sound = Sound::default();
            let out = samples(&sound.next(&tone(32_768, 300.0, 3_000), 32_768, 1, volume));
            let loudest = out.iter().map(|it| it.unsigned_abs()).max().unwrap();
            assert!(loudest.abs_diff(expected) < 200, "{volume}: {loudest}");
        }
        // The loudest sound stays the loudest and does not turn over.
        let mut sound = Sound::default();
        let loud: Vec<_> = (0..2_000)
            .map(|at| if at / 40 % 2 == 0 { i16::MAX } else { i16::MIN })
            .collect();
        let out = samples(&sound.next(&loud, 32_768, 1, 100));
        assert!(out.contains(&i16::MAX) && out.contains(&i16::MIN));
    }

    #[test]
    fn four_times_as_fast_is_a_quarter_as_long() {
        let mut sound = Sound::default();
        let out = sound.next(&tone(32_768, 300.0, 32_768), 32_768, 4, 100);
        assert!((out.len() / 4).abs_diff(12_000) < 60, "{}", out.len() / 4);
    }

    /// A page takes what it plays; the console makes a little more than that.
    #[test]
    fn the_sound_that_waits_stays_between_the_bounds_for_an_hour() {
        let mut sound = Sound::default();
        let quiet = vec![0; 549 * 2];
        let (mut waiting, mut most, mut least) = (0.0, 0.0f64, f64::MAX);
        for picture in 0..60 * 60 * 60 {
            // 32,768 pairs for 59.7275 pictures.
            let pairs = if picture % 1000 < 632 { 549 } else { 548 };
            let out = sound.next(&quiet[..pairs * 2], 32_768, 1, 100);
            waiting += out.len() as f64 / 4.0 / 48.0;
            sound.waits(waiting as u32);
            waiting = (waiting - 1000.0 / 60.0).max(0.0);
            if picture > 3_600 {
                (most, least) = (most.max(waiting), least.min(waiting));
            }
        }
        assert!(
            most < 150.0 && least > 20.0,
            "between {least} and {most} ms"
        );
    }

    #[test]
    fn nothing_comes_from_nothing() {
        let mut sound = Sound::default();
        assert!(sound.next(&[], 32_768, 1, 100).is_empty());
        assert!(sound.next(&[1, 2], 0, 1, 100).is_empty());
        assert!(sound.next(&[1, 2], 32_768, 0, 100).is_empty());
    }
}
