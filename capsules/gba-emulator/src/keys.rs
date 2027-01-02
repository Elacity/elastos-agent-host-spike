//! The keys of the console, from a keyboard, a game pad, and the buttons that
//! Home draws below the picture.

use elastos_capsule_os::v3::Pad;

/// The console's keys in the order of the engine's bits: the keyboard key that
/// presses each, and its place on a common game pad.
const KEYS: [(&str, u32); 10] = [
    ("KeyX", 0),        // A
    ("KeyZ", 1),        // B
    ("Backspace", 8),   // Select
    ("Enter", 9),       // Start
    ("ArrowRight", 15), // Right
    ("ArrowLeft", 14),  // Left
    ("ArrowUp", 12),    // Up
    ("ArrowDown", 13),  // Down
    ("KeyS", 5),        // R
    ("KeyA", 4),        // L
];

const RIGHT: u16 = 1 << 4;
const LEFT: u16 = 1 << 5;
const UP: u16 = 1 << 6;
const DOWN: u16 = 1 << 7;

/// How far a stick is moved before it counts: two fifths of its way.
const STICK: i16 = (i16::MAX as i32 * 2 / 5) as i16;

/// What a key does that belongs to this app and not to the console.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    Save(usize),
    Load(usize),
}

/// F6 leaves the picture, in every app, so the second slot loads with F8.
pub fn shortcut(code: &str) -> Option<Shortcut> {
    Some(match code {
        "F1" => Shortcut::Save(1),
        "F2" => Shortcut::Save(2),
        "F3" => Shortcut::Save(3),
        "F5" => Shortcut::Load(1),
        "F8" => Shortcut::Load(2),
        "F7" => Shortcut::Load(3),
        _ => return None,
    })
}

/// What is held down now.
#[derive(Default)]
pub struct Held {
    keyboard: u16,
    pad: u16,
}

impl Held {
    /// A key of the keyboard. `false`: this console has no such key.
    pub fn press(&mut self, code: &str, down: bool) -> bool {
        let Some(bit) = KEYS.iter().position(|(own, _)| *own == code) else {
            return false;
        };
        match down {
            true => self.keyboard |= 1 << bit,
            false => self.keyboard &= !(1 << bit),
        }
        true
    }

    /// Everything that a game pad holds down.
    pub fn pad(&mut self, pad: &Pad) {
        self.pad = 0;
        for (bit, (_, button)) in KEYS.iter().enumerate() {
            if pad.buttons & 1 << button != 0 {
                self.pad |= 1 << bit;
            }
        }
        let stick = |value: i16, less: u16, more: u16| match value {
            value if value < -STICK => less,
            value if value > STICK => more,
            _ => 0,
        };
        self.pad |= stick(pad.left_x, LEFT, RIGHT) | stick(pad.left_y, UP, DOWN);
    }

    /// The keyboard went somewhere else, and what it held is let go.
    pub fn let_go(&mut self) {
        *self = Self::default();
    }

    /// The keys for the next picture of the game.
    pub fn next(&self) -> u16 {
        self.keyboard | self.pad
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(buttons: u32, left_x: i16, left_y: i16) -> Pad {
        Pad {
            buttons,
            left_x,
            left_y,
            right_x: 0,
            right_y: 0,
        }
    }

    #[test]
    fn the_keyboard_has_the_keys_of_the_page() {
        let mut held = Held::default();
        for (code, bit) in [
            ("KeyX", 0),
            ("KeyZ", 1),
            ("Backspace", 2),
            ("Enter", 3),
            ("ArrowRight", 4),
            ("ArrowLeft", 5),
            ("ArrowUp", 6),
            ("ArrowDown", 7),
            ("KeyS", 8),
            ("KeyA", 9),
        ] {
            assert!(held.press(code, true));
            assert_eq!(held.next(), 1 << bit, "{code}");
            assert_eq!(held.next(), 1 << bit, "{code} stays down");
            assert!(held.press(code, false));
            assert_eq!(held.next(), 0, "{code}");
        }
        assert!(!held.press("KeyQ", true));
        assert_eq!(held.next(), 0);
    }

    #[test]
    fn a_game_pad_and_its_stick_press_the_same_keys() {
        let mut held = Held::default();
        // The common order of a game pad, as the page read it.
        for (button, bit) in [(0, 0), (1, 1), (8, 2), (9, 3), (15, 4), (14, 5)] {
            held.pad(&pad(1 << button, 0, 0));
            assert_eq!(held.next(), 1 << bit, "button {button}");
        }
        for (button, bit) in [(12, 6), (13, 7), (5, 8), (4, 9)] {
            held.pad(&pad(1 << button, 0, 0));
            assert_eq!(held.next(), 1 << bit, "button {button}");
        }
        held.pad(&pad(1 << 2 | 1 << 16, 0, 0));
        assert_eq!(held.next(), 0, "buttons the console does not have");
        held.pad(&pad(0, i16::MIN, i16::MAX));
        assert_eq!(held.next(), LEFT | DOWN);
        held.pad(&pad(0, STICK, -STICK));
        assert_eq!(
            held.next(),
            0,
            "a stick at rest is never quite in the middle"
        );
        held.pad(&pad(0, STICK + 1, -STICK - 1));
        assert_eq!(held.next(), RIGHT | UP);
    }

    #[test]
    fn a_keyboard_that_went_away_holds_nothing() {
        let mut held = Held::default();
        held.press("KeyZ", true);
        held.pad(&pad(1 << 9, 0, 0));
        assert_eq!(held.next(), 1 << 1 | 1 << 3, "both at once");
        held.let_go();
        assert_eq!(held.next(), 0);
    }

    #[test]
    fn every_slot_has_a_key_to_save_and_one_to_load_and_f6_stays_with_home() {
        let codes = ["F1", "F2", "F3", "F5", "F8", "F7"];
        let found: Vec<_> = codes.iter().map(|code| shortcut(code)).collect();
        for slot in 1..=3 {
            assert_eq!(found[slot - 1], Some(Shortcut::Save(slot)));
            assert_eq!(found[slot + 2], Some(Shortcut::Load(slot)));
        }
        assert_eq!(shortcut("F6"), None);
        assert!(codes.iter().all(|code| !Held::default().press(code, true)));
    }
}
