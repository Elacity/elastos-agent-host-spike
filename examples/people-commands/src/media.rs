//! Sound and pictures that this app computes in place of a microphone and a
//! camera, and what it makes of the ones that come in.

/// Samples a second, 16 bits each.
const RATE: u32 = 8000;
const SAMPLES: usize = 160;

/// A tone that goes on where its last piece ended.
pub struct Tone {
    hertz: u32,
    at: u32,
}

impl Tone {
    pub fn new(hertz: u32) -> Self {
        Self { hertz, at: 0 }
    }

    pub fn next_20_ms(&mut self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(2 * SAMPLES);
        for _ in 0..SAMPLES {
            // Up for half of each swing, down for the other half.
            let swing = (self.at as u64 * 65536 / RATE as u64 % 65536) as i32;
            let height = if swing < 32768 { swing } else { 65536 - swing };
            let sample = (height - 16384) as i16;
            bytes.extend(sample.to_le_bytes());
            self.at = (self.at + self.hertz) % RATE;
        }
        bytes
    }
}

pub fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// What came in, of one call or one stream. Each track counts its own pieces:
/// `position` and what was lost are about the sound of a call, or about the
/// numbers of a stream.
#[derive(Default)]
pub struct Hearing {
    pub position: u64,
    pub text: String,
    pub picture: String,
    pub screen: String,
    pieces: u64,
    lost: u64,
    rises: u64,
    below: bool,
    samples: u64,
}

impl Hearing {
    fn arrived(&mut self, position: u64) {
        if self.pieces > 0 {
            self.lost += position.saturating_sub(self.position + 1);
        }
        self.pieces += 1;
        self.position = position;
    }

    /// Whether another two seconds have come in.
    pub fn sound(&mut self, position: u64, bytes: &[u8]) -> bool {
        self.arrived(position);
        for sample in bytes.chunks_exact(2) {
            let below = i16::from_le_bytes([sample[0], sample[1]]) < 0;
            self.rises += u64::from(self.below && !below);
            self.below = below;
            self.samples += 1;
        }
        self.pieces % 100 == 1
    }

    pub fn piece(&mut self, position: u64, bytes: &[u8]) {
        self.arrived(position);
        self.text = text(bytes);
    }

    pub fn hertz(&self) -> u64 {
        let rate = u64::from(RATE);
        (self.rises * rate + self.samples / 2) / self.samples.max(1)
    }

    pub fn in_words(&self) -> String {
        if self.samples == 0 {
            return "nothing yet.".into();
        }
        let tenths = self.samples * 10 / u64::from(RATE);
        format!(
            "a tone of about {} Hz for {}.{} seconds. {} pieces came, {} were lost.",
            (self.hertz() + 5) / 10 * 10,
            tenths / 10,
            tenths % 10,
            self.pieces,
            self.lost
        )
    }
}

const WIDE: u64 = 24;
const HIGH: u64 = 8;

/// A bright spot that wanders: one byte for each point.
pub fn picture(position: u64) -> Vec<u8> {
    let bounce = |at: u64, size: u64| {
        let at = at % (2 * (size - 1));
        at.min(2 * (size - 1) - at)
    };
    let (x, y) = (bounce(position, WIDE), bounce(position, HIGH));
    let point = |at: u64| {
        let far = x.abs_diff(at % WIDE) + 2 * y.abs_diff(at / WIDE);
        255u64.saturating_sub(48 * far) as u8
    };
    (0..WIDE * HIGH).map(point).collect()
}

/// The same with letters, for a screen that shows text.
pub fn in_letters(points: &[u8]) -> String {
    if points.len() as u64 != WIDE * HIGH {
        return String::new();
    }
    let letter = |point: &u8| ['.', ':', 'o', '@'][usize::from(point / 64)];
    let lines = points.chunks(WIDE as usize);
    let lines: Vec<String> = lines
        .map(|line| line.iter().map(letter).collect())
        .collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_goes_out_is_heard_with_its_pitch_and_its_gaps() {
        for hertz in [440, 660] {
            let mut tone = Tone::new(hertz);
            let mut hears = Hearing::default();
            for position in 0..100 {
                let piece = tone.next_20_ms();
                assert_eq!(piece.len(), 320);
                if !(50..53).contains(&position) {
                    hears.sound(position, &piece);
                }
            }
            assert!(
                hears.hertz().abs_diff(u64::from(hertz)) <= 5,
                "{}",
                hears.hertz()
            );
            let words =
                format!("a tone of about {hertz} Hz for 1.9 seconds. 97 pieces came, 3 were lost.");
            assert_eq!(hears.in_words(), words);
        }
    }

    #[test]
    fn a_picture_moves_and_reads_as_letters() {
        let (one, other) = (picture(3), picture(4));
        assert_ne!(one, other);
        assert_eq!(in_letters(&one).lines().count(), HIGH as usize);
        assert!(in_letters(&one).contains('@'));
        assert_eq!(in_letters(&[1, 2, 3]), "");
    }
}
