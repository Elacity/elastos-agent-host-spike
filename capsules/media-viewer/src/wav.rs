//! A sound file without compression. Home takes 16 bit samples in one or two
//! channels, so the other ways to write a sample become that here. Everything
//! compressed is played by Home itself, which has the browser's players.

const NOT_A_SOUND: &str = "This file is not a sound this viewer can play.";
const COMPRESSED: &str = "This sound is compressed in a way this viewer cannot play.";
const MOST_CHANNELS: usize = 8;
/// Home's own bounds for a second of sound.
const LEAST_RATE: u32 = 8_000;
const MOST_RATE: u32 = 48_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Whole,
    Broken,
}

/// Where the sound is in the file, and how it is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wav {
    kind: Kind,
    /// Bytes of one sample of one channel.
    width: usize,
    channels: usize,
    /// Moments a second in the file.
    pub rate: u32,
    /// So many moments become one, when the file has more than Home takes.
    pub together: u32,
    start: u64,
    /// How many moments the file has.
    pub length: u64,
}

fn number(bytes: &[u8], at: usize, width: usize) -> Option<u32> {
    let bytes = bytes.get(at..at.checked_add(width)?)?;
    let digits = bytes.iter().rev();
    Some(digits.fold(0, |all, byte| all << 8 | u32::from(*byte)))
}

impl Wav {
    /// Reads the front of a file that has `size` bytes in all.
    pub fn open(front: &[u8], size: u64) -> Result<Self, &'static str> {
        Self::read(front, size).ok_or(NOT_A_SOUND)?
    }

    fn read(front: &[u8], size: u64) -> Option<Result<Self, &'static str>> {
        if front.get(..4)? != b"RIFF" || front.get(8..12)? != b"WAVE" {
            return None;
        }
        let mut at = 12;
        let mut form = None;
        loop {
            let name = front.get(at..at + 4)?;
            let long = number(front, at + 4, 4)?;
            let inner = at + 8;
            if name == b"fmt " {
                form = Some(front.get(inner..inner.checked_add(long as usize)?)?);
            }
            if name == b"data" {
                return Self::of(form?, inner as u64, u64::from(long), size);
            }
            // A piece of odd length has one more byte behind it.
            at = inner
                .checked_add(long as usize)?
                .checked_add(long as usize % 2)?;
        }
    }

    fn of(form: &[u8], start: u64, long: u64, size: u64) -> Option<Result<Self, &'static str>> {
        let mut tag = number(form, 0, 2)?;
        let channels = number(form, 2, 2)? as usize;
        let rate = number(form, 4, 4)?;
        let block = number(form, 12, 2)? as usize;
        let bits = number(form, 14, 2)? as usize;
        if tag == 0xfffe {
            // The real way of writing stands at the end.
            tag = number(form, 24, 2)?;
        }
        let kind = match (tag, bits) {
            (1, 8 | 16 | 24 | 32) => Kind::Whole,
            (3, 32 | 64) => Kind::Broken,
            _ => return Some(Err(COMPRESSED)),
        };
        let width = bits / 8;
        let right = (1..=MOST_CHANNELS).contains(&channels)
            && block == channels * width
            && (LEAST_RATE..=MOST_RATE * 8).contains(&rate);
        // A recorder that was stopped leaves a length that is not true.
        let long = long.min(size.checked_sub(start)?);
        let length = long / block.max(1) as u64;
        (right && length > 0).then_some(Ok(Self {
            kind,
            width,
            channels,
            rate,
            together: rate.div_ceil(MOST_RATE),
            start,
            length,
        }))
    }

    /// What Home plays: moments a second, and channels.
    pub fn plays_at(&self) -> (u32, u8) {
        (self.rate / self.together, self.channels.min(2) as u8)
    }

    fn block(&self) -> usize {
        self.width * self.channels
    }

    /// Where in the file `count` moments from `from` on are, and how many bytes.
    pub fn place(&self, from: u64, count: u32) -> (u64, u32) {
        let count = u64::from(count).min(self.length.saturating_sub(from));
        let block = self.block() as u64;
        (self.start + from * block, (count * block) as u32)
    }

    pub fn moments(&self, bytes: usize) -> u64 {
        (bytes / self.block()) as u64
    }

    /// The samples of Home, from bytes of the file, `volume` 0 to 100. The first
    /// two channels are the left and the right one.
    pub fn samples(&self, bytes: &[u8], volume: u8) -> Vec<u8> {
        let heard = self.channels.min(2);
        let gain = f64::from(volume.min(100)) / 100.0 * f64::from(i16::MAX);
        let mut out = Vec::with_capacity(bytes.len() / self.block() * heard * 2);
        for near in bytes.chunks_exact(self.block() * self.together as usize) {
            for channel in 0..heard {
                let moments = near.chunks_exact(self.block());
                let sum: f64 = moments
                    .map(|moment| self.sample(&moment[channel * self.width..]))
                    .sum();
                // Out of range becomes the loudest there is.
                let sample = (sum / f64::from(self.together) * gain).round() as i16;
                out.extend(sample.to_le_bytes());
            }
        }
        out
    }

    /// From -1 to 1.
    fn sample(&self, at: &[u8]) -> f64 {
        match (self.kind, at) {
            (Kind::Whole, _) if self.width == 1 => (f64::from(at[0]) - 128.0) / 128.0,
            (Kind::Whole, _) => {
                let bytes = at[..self.width].iter().rev();
                let whole = bytes.fold(0u32, |all, byte| all << 8 | u32::from(*byte));
                // The sign stands in the topmost bit of the four bytes then.
                let whole = whole << (32 - 8 * self.width);
                f64::from(whole as i32) / f64::from(1u32 << 31)
            }
            (Kind::Broken, [a, b, c, d, ..]) if self.width == 4 => {
                sound(f64::from(f32::from_le_bytes([*a, *b, *c, *d])))
            }
            (Kind::Broken, [a, b, c, d, e, f, g, h, ..]) => {
                sound(f64::from_le_bytes([*a, *b, *c, *d, *e, *f, *g, *h]))
            }
            _ => 0.0,
        }
    }
}

/// A number that is none is silence.
fn sound(value: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

#[cfg(test)]
pub mod fixture {
    /// A file with these samples as its bytes.
    pub fn wav(tag: u16, channels: u16, rate: u32, bits: u16, sound: &[u8]) -> Vec<u8> {
        let mut form = Vec::new();
        form.extend(tag.to_le_bytes());
        form.extend(channels.to_le_bytes());
        form.extend(rate.to_le_bytes());
        form.extend((rate * u32::from(channels * bits / 8)).to_le_bytes());
        form.extend((channels * bits / 8).to_le_bytes());
        form.extend(bits.to_le_bytes());
        let mut all = b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0".to_vec();
        all.extend(form);
        all.extend(b"data");
        all.extend((sound.len() as u32).to_le_bytes());
        all.extend(sound);
        all
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::wav;
    use super::*;

    fn open(file: &[u8]) -> Result<Wav, &'static str> {
        Wav::open(file, file.len() as u64)
    }

    fn heard(file: &[u8], volume: u8) -> Vec<i16> {
        let wav = open(file).unwrap();
        let (at, long) = wav.place(0, u32::MAX);
        let out = wav.samples(&file[at as usize..][..long as usize], volume);
        let pairs = out.chunks_exact(2);
        pairs.map(|it| i16::from_le_bytes([it[0], it[1]])).collect()
    }

    #[test]
    fn every_way_to_write_a_sample_is_the_same_sound() {
        let half = i16::MAX / 2 + 1;
        let near = |samples: Vec<i16>, what: &str| {
            assert_eq!(samples.len(), 3, "{what}");
            let expected = [0, half, -half];
            for (sample, expected) in samples.iter().zip(expected) {
                assert!(sample.abs_diff(expected) <= 1, "{what}: {samples:?}");
            }
        };
        near(heard(&wav(1, 1, 8_000, 8, &[128, 192, 64]), 100), "8 bits");
        near(
            heard(&wav(1, 1, 8_000, 16, &[0, 0, 0, 0x40, 0, 0xc0]), 100),
            "16 bits",
        );
        let bytes = [0, 0, 0, 0, 0, 0x40, 0, 0, 0xc0];
        near(heard(&wav(1, 1, 8_000, 24, &bytes), 100), "24 bits");
        let bytes: Vec<u8> = [0, 1 << 30, -(1 << 30)]
            .iter()
            .flat_map(|it: &i32| it.to_le_bytes())
            .collect();
        near(heard(&wav(1, 1, 8_000, 32, &bytes), 100), "32 bits");
        let bytes: Vec<u8> = [0.0f32, 0.5, -0.5]
            .iter()
            .flat_map(|it| it.to_le_bytes())
            .collect();
        near(
            heard(&wav(3, 1, 8_000, 32, &bytes), 100),
            "numbers of 32 bits",
        );
        let bytes: Vec<u8> = [f64::NAN, 0.5, -0.5]
            .iter()
            .flat_map(|it| it.to_le_bytes())
            .collect();
        near(
            heard(&wav(3, 1, 8_000, 64, &bytes), 100),
            "numbers of 64 bits",
        );
    }

    #[test]
    fn loud_stays_loud_and_the_volume_holds() {
        let bytes: Vec<u8> = [9.0f32, -9.0]
            .iter()
            .flat_map(|it| it.to_le_bytes())
            .collect();
        assert_eq!(
            heard(&wav(3, 1, 8_000, 32, &bytes), 100),
            [i16::MAX, i16::MIN]
        );
        let file = wav(1, 1, 8_000, 16, &10_000i16.to_le_bytes());
        assert_eq!((heard(&file, 0), heard(&file, 50)), (vec![0], vec![5_000]));
    }

    #[test]
    fn many_channels_and_moments_become_what_home_takes() {
        // Four channels: only the first two are heard.
        let file = wav(1, 4, 44_100, 16, &[1, 0, 2, 0, 3, 0, 4, 0]);
        assert_eq!(open(&file).unwrap().plays_at(), (44_100, 2));
        assert_eq!(heard(&file, 100), [1, 2]);
        let file = wav(1, 1, 96_000, 16, &[2, 0, 4, 0, 6, 0, 8, 0]);
        assert_eq!(open(&file).unwrap().plays_at(), (48_000, 1));
        assert_eq!(heard(&file, 100), [3, 7]);
    }

    #[test]
    fn a_place_stays_within_the_sound() {
        let file = wav(1, 2, 8_000, 16, &[7; 40]);
        let sound = open(&file).unwrap();
        assert_eq!(sound.length, 10);
        let start = file.len() as u64 - 40;
        assert_eq!(sound.place(0, 4), (start, 16));
        assert_eq!(sound.place(8, 4), (start + 32, 8));
        assert_eq!(sound.place(99, 4).1, 0);
        assert_eq!(sound.moments(16), 4);
        // The length in the file says more than there is.
        let short = &file[..file.len() - 10];
        assert_eq!(open(short).unwrap().length, 7);
    }

    #[test]
    fn what_is_no_sound_is_said_so() {
        let good = wav(1, 1, 8_000, 16, &[0; 8]);
        assert!(open(&good).is_ok());
        for end in 0..good.len() - 7 {
            assert_eq!(open(&good[..end]), Err(NOT_A_SOUND), "cut at {end}");
        }
        assert_eq!(open(&wav(0x55, 1, 8_000, 16, &[0; 8])), Err(COMPRESSED));
        assert_eq!(open(&wav(1, 1, 8_000, 12, &[0; 8])), Err(COMPRESSED));
        for (channels, rate) in [(0, 8_000), (9, 8_000), (1, 100), (1, 4_000_000)] {
            let bad = wav(1, channels, rate, 16, &[0; 36]);
            assert_eq!(open(&bad), Err(NOT_A_SOUND), "{channels} channels, {rate}");
        }
        let mut endless = good.clone();
        // The first piece says it is longer than any file.
        endless[16..20].fill(0xff);
        assert_eq!(open(&endless), Err(NOT_A_SOUND));
    }
}
