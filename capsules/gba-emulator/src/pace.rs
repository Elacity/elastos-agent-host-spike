//! How many pictures of the game one of Home's holds.
//!
//! Home gives an app that moves 1,500 million steps of work a second, and one
//! that takes more waits. The app cannot see that account, but it knows
//! what a game costs: a part for each picture and a part for each instruction
//! that the game ran. It keeps its own account below Home's. So a game that
//! asks for too much runs a little slower and does not stop and go.

/// Work for one picture: drawing, sound, and what goes to Home. Two minutes of
/// the two games that ship take 4.6 and 6.7 million steps for a picture, of
/// 17,000 and 33,000 instructions. This says 6.5 and 8.
const PICTURE: f64 = 5_000_000.0;
/// Work for one instruction of the game.
const INSTRUCTION: f64 = 90.0;
/// What comes in for each picture of Home: a sixtieth of 1,500 million, less a
/// seventh for everything else and for a game that costs more than others.
const INCOME: f64 = 1_500_000_000.0 / 60.0 * 6.0 / 7.0;
/// What a game may take from before, when it needs more for a moment. Home's
/// own account holds more than twice this.
const MOST: f64 = 1_200_000_000.0;
/// Fast forward is four times as fast, as it was on the page.
pub const FAST: u32 = 4;

pub struct Pace {
    account: f64,
    /// What a picture of this game costs, as seen of late.
    cost: f64,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            account: MOST / 2.0,
            cost: PICTURE + INSTRUCTION * 100_000.0,
        }
    }
}

impl Pace {
    /// How many pictures of the game to run now: 1, up to 4 when fast, and 0
    /// when the account has to fill first.
    pub fn pictures(&mut self, fast: bool) -> u32 {
        self.account = (self.account + INCOME).min(MOST);
        let wanted = if fast { FAST } else { 1 };
        // Fast forward takes only what comes in. The rest is for the game.
        let have = match fast {
            true => (self.account - MOST / 4.0).max(self.cost),
            false => self.account,
        };
        let fits = (have / self.cost) as u32;
        match self.account > self.cost {
            true => fits.clamp(1, wanted),
            false => 0,
        }
    }

    /// One picture ran this many instructions of the game.
    pub fn ran(&mut self, instructions: u32) {
        let cost = PICTURE + INSTRUCTION * f64::from(instructions);
        self.account -= cost;
        self.cost += (cost - self.cost) / 8.0;
    }

    /// Work beside the pictures, such as reading a game in.
    pub fn worked(&mut self, steps: f64) {
        self.account -= steps;
    }

    /// Whether the account is empty, and the app should wait for a moment.
    pub fn is_out(&self) -> bool {
        self.account <= 0.0
    }

    /// Time went by without a picture.
    pub fn waited(&mut self, milliseconds: u64) {
        let pictures = milliseconds as f64 * 60.0 / 1000.0;
        self.account = (self.account + INCOME * pictures).min(MOST);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The most instructions of the console in one picture: one each cycle.
    const HARDEST: u32 = 280_896;

    /// Plays for a while and says how many pictures ran and what is the most
    /// that was taken beyond Home's income.
    fn play(seconds: u32, fast: bool, instructions: u32) -> (u32, f64) {
        let mut pace = Pace::default();
        let (mut pictures, mut home, mut deepest) = (0, 0.0f64, 0.0f64);
        for _ in 0..seconds * 60 {
            home = (home + 1_500_000_000.0 / 60.0).min(0.0);
            for _ in 0..pace.pictures(fast) {
                pace.ran(instructions);
                home -= PICTURE + INSTRUCTION * f64::from(instructions);
                pictures += 1;
            }
            deepest = deepest.min(home);
        }
        (pictures, -deepest)
    }

    #[test]
    fn an_ordinary_game_runs_at_full_speed_for_as_long_as_it_likes() {
        for instructions in [0, 20_000, 80_000, 150_000] {
            let (pictures, _) = play(600, false, instructions);
            assert_eq!(pictures, 600 * 60, "{instructions}");
        }
    }

    #[test]
    fn no_game_takes_more_than_home_gives() {
        for fast in [false, true] {
            for instructions in [0, 80_000, 200_000, HARDEST] {
                let (_, deepest) = play(600, fast, instructions);
                assert!(
                    deepest < 3_800_000_000.0 / 2.0,
                    "{fast} {instructions}: {deepest}"
                );
            }
        }
    }

    #[test]
    fn fast_forward_is_as_fast_as_the_work_allows() {
        let speed = |instructions| {
            let (pictures, _) = play(60, true, instructions);
            f64::from(pictures) / f64::from(60 * 60)
        };
        assert!(speed(20_000) > 2.2, "{}", speed(20_000));
        assert!(speed(80_000) > 1.4, "{}", speed(80_000));
        assert!(speed(HARDEST) > 0.6, "{}", speed(HARDEST));
        assert!(speed(0) > 3.0);
    }

    #[test]
    fn reading_a_large_game_empties_the_account_and_waiting_fills_it() {
        let mut pace = Pace::default();
        pace.worked(1_000_000_000.0);
        assert!(pace.is_out());
        assert_eq!(pace.pictures(false), 0);
        pace.waited(1_000);
        assert!(!pace.is_out());
        assert_eq!(pace.pictures(false), 1);
    }
}
