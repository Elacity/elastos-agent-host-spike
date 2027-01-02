//! Home gives an app so much work a second. A page with a large picture costs
//! a good part of one, so somebody who leafs through a comic waits a moment
//! before the app would run out.

/// What Home gives a shown app in a millisecond, and one with a picture that
/// moves. Some of both is kept back.
const SHOWN: f64 = 350_000.0;
const MOVING: f64 = 1_200_000.0;
/// The most the app uses ahead of that. Home would allow a little more.
const AHEAD: f64 = 2.5e9;
/// Steps to unpack and check one byte, measured generously.
const EACH_BYTE: f64 = 60.0;

pub struct Pace {
    each_ms: f64,
    used: f64,
    at: i64,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            each_ms: SHOWN,
            used: 0.0,
            at: 0,
        }
    }
}

impl Pace {
    /// For a while that begins now.
    pub fn moves(&mut self, moves: bool) {
        self.each_ms = if moves { MOVING } else { SHOWN };
    }

    /// `now` in milliseconds: how long to wait before `bytes` more.
    pub fn wait(&mut self, now: i64, bytes: usize) -> u64 {
        let gone = now.saturating_sub(self.at).max(0) as f64;
        self.at = now;
        self.used = (self.used - gone * self.each_ms).max(0.0);
        let over = self.used + bytes as f64 * EACH_BYTE - AHEAD;
        // One very large thing goes when nothing else was done for a while.
        let over = over.min(self.used);
        (over.max(0.0) / self.each_ms).ceil() as u64
    }

    pub fn worked(&mut self, bytes: usize) {
        self.used += bytes as f64 * EACH_BYTE;
    }

    /// So many bytes are as much work as `steps`.
    pub fn as_bytes(steps: usize) -> usize {
        (steps as f64 / EACH_BYTE) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn somebody_who_leafs_quickly_waits_and_somebody_who_reads_does_not() {
        const PAGE: usize = 8 << 20;
        let (mut pace, mut now) = (Pace::default(), 0);
        let mut waits = Vec::new();
        for _ in 0..20 {
            let wait = pace.wait(now, PAGE);
            now += wait as i64;
            assert_eq!(pace.wait(now, PAGE), 0);
            pace.worked(PAGE);
            waits.push(wait);
        }
        assert_eq!(waits[..4], [0; 4]);
        assert!(waits[10] > 1_000 && waits[19] <= waits[10] + 1);
        now += 60_000;
        assert_eq!(pace.wait(now, PAGE), 0);
        // A chapter that alone costs more than all of it still opens.
        let mut pace = Pace::default();
        assert_eq!(pace.wait(0, 100 << 20), 0);
        pace.worked(100 << 20);
        assert!(pace.wait(0, 1) > 0);
    }

    #[test]
    fn a_picture_that_moves_gives_more() {
        let after = |moves| {
            let mut pace = Pace::default();
            pace.moves(moves);
            pace.worked(100 << 20);
            pace.wait(0, 1)
        };
        assert!(after(false) > 3 * after(true));
        assert_eq!(Pace::as_bytes(600), 10);
    }
}
