//! Which of the two systems starts next.
//!
//! The words stand in one small file on the start part of the disk, in the form
//! that the start program (GRUB) reads and writes itself: 1024 bytes, one word
//! on each line, filled up with `#`. The file always keeps its place and its
//! length, and all words fit into its first sector, so a power cut leaves
//! either the old words or the new ones.

const SIZE: usize = 1024;
const SECTOR: usize = 512;
const TITLE: &str = "# GRUB Environment Block\n";

/// One of the two parts of the disk that hold a system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    A,
    B,
}

impl Slot {
    pub const fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }

    pub const fn word(self) -> &'static str {
        match self {
            Self::A => "a",
            Self::B => "b",
        }
    }

    pub fn read(word: &str) -> Option<Self> {
        match word {
            "a" => Some(Self::A),
            "b" => Some(Self::B),
            _ => None,
        }
    }
}

/// What the slot that does not run holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Other {
    /// Nothing, or a copy that was not finished.
    Empty,
    /// A checked system that has not run yet.
    New,
    /// A system that has run well before.
    Good,
    /// A system that was tried and did not come up.
    Failed,
}

impl Other {
    const WORDS: [(Self, &'static str); 4] = [
        (Self::Empty, "empty"),
        (Self::New, "new"),
        (Self::Good, "good"),
        (Self::Failed, "failed"),
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// The system that starts when nobody says otherwise.
    pub good: Slot,
    /// The system that starts next time only. The start program clears this
    /// word before it starts that system, so a system that hangs or breaks is
    /// never tried twice.
    pub try_once: Option<Slot>,
    pub other: Other,
}

impl State {
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).unwrap_or_default();
        let lines = text
            .strip_prefix(TITLE)
            .filter(|_| bytes.len() == SIZE)
            .ok_or("the start words of this computer cannot be read")?;
        let word = |name: &str| {
            lines
                .lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
        };
        Ok(Self {
            good: word("good")
                .and_then(Slot::read)
                .ok_or("the start words of this computer name no system")?,
            try_once: word("try").and_then(Slot::read),
            other: word("other")
                .and_then(|word| Other::WORDS.iter().find(|(_, name)| *name == word))
                .map_or(Other::Empty, |(other, _)| *other),
        })
    }

    pub fn write(&self) -> Vec<u8> {
        let other = Other::WORDS
            .iter()
            .find(|(other, _)| *other == self.other)
            .map_or("empty", |(_, word)| word);
        let mut bytes = format!(
            "{TITLE}good={}\ntry={}\nother={other}\n",
            self.good.word(),
            self.try_once.map_or("", Slot::word),
        )
        .into_bytes();
        debug_assert!(bytes.len() < SECTOR);
        bytes.resize(SIZE, b'#');
        bytes
    }

    /// Before the other slot is overwritten: nothing may start it any more.
    pub fn emptied(self) -> Self {
        Self {
            try_once: None,
            other: Other::Empty,
            ..self
        }
    }

    /// The other slot holds `other` and starts next time, once.
    pub fn trying(self, other: Other) -> Self {
        Self {
            try_once: Some(self.good.other()),
            other,
            ..self
        }
    }

    /// Home came up in `running`: from now on this is the good one.
    pub fn came_up(self, running: Slot) -> Self {
        if running == self.good {
            return self;
        }
        Self {
            good: running,
            try_once: None,
            other: Other::Good,
        }
    }

    /// The computer runs the good system. When it had something new to try, that
    /// did not come up.
    pub fn after_a_failed_try(self) -> Option<Self> {
        (self.other == Other::New && self.try_once.is_none()).then_some(Self {
            other: Other::Failed,
            ..self
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: State = State {
        good: Slot::A,
        try_once: None,
        other: Other::Empty,
    };

    /// What GRUB does at the start: it takes the word once and clears it.
    fn start(state: State) -> (Slot, State) {
        let running = state.try_once.unwrap_or(state.good);
        (
            running,
            State {
                try_once: None,
                ..state
            },
        )
    }

    #[test]
    fn the_words_keep_their_place_and_their_length() {
        for state in [FIRST, FIRST.trying(Other::New), FIRST.came_up(Slot::B)] {
            let bytes = state.write();
            assert_eq!(bytes.len(), SIZE);
            assert!(bytes[SECTOR..].iter().all(|byte| *byte == b'#'));
            assert_eq!(State::read(&bytes), Ok(state));
        }
        for bad in [
            &b""[..],
            &[b'#'; 1024],
            b"# GRUB Environment Block\ngood=a\n",
        ] {
            assert!(State::read(bad).is_err());
        }
        let mut odd = FIRST.write();
        odd[30] = b'c';
        assert!(State::read(&odd).is_err(), "no third system exists");
    }

    #[test]
    fn an_update_that_comes_up_stays_and_the_earlier_one_is_kept() {
        let (running, state) = start(FIRST.emptied().trying(Other::New));
        assert_eq!(running, Slot::B);
        let state = state.came_up(running);
        assert_eq!((state.good, state.other), (Slot::B, Other::Good));
        assert_eq!(start(state).0, Slot::B, "it starts again the next time");
        // The way back, and forward again.
        let (running, state) = start(state.trying(Other::Good));
        assert_eq!(running, Slot::A);
        assert_eq!(state.came_up(running).good, Slot::A);
    }

    #[test]
    fn an_update_that_does_not_come_up_is_tried_once_only() {
        let (running, state) = start(FIRST.trying(Other::New));
        assert_eq!(running, Slot::B);
        // Nobody says that it came up: a hang, a crash or a power cut.
        let (running, state) = start(state);
        assert_eq!(running, Slot::A);
        let told = state.after_a_failed_try().unwrap();
        assert_eq!(told.other, Other::Failed);
        assert_eq!(told.after_a_failed_try(), None, "it is told once");
        assert_eq!(start(told).0, Slot::A);
    }

    #[test]
    fn a_power_cut_while_an_update_is_copied_changes_nothing() {
        let good = FIRST.came_up(Slot::B);
        let (running, state) = start(good.emptied());
        assert_eq!((running, state.other), (Slot::B, Other::Empty));
        assert_eq!(state.after_a_failed_try(), None);
    }
}
