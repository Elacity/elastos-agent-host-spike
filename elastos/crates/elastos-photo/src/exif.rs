//! The camera's note: which way up the photo stands, and when it was taken.
//! Where it was taken is not read.

/// The parts of the note that Home uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Note {
    pub(crate) turn: Option<u8>,
    pub(crate) taken: Option<i64>,
}

const TURN: u16 = 0x0112;
const CHANGED: u16 = 0x0132;
const MORE: u16 = 0x8769;
const TAKEN: u16 = 0x9003;
const SCANNED: u16 = 0x9004;
/// No camera writes more lines into one list.
const MOST_LINES: usize = 1024;

struct Tiff<'a> {
    bytes: &'a [u8],
    little: bool,
}

impl<'a> Tiff<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        let little = match bytes.get(..4)? {
            b"II\x2A\x00" => true,
            b"MM\x00\x2A" => false,
            _ => return None,
        };
        Some(Self { bytes, little })
    }

    fn two(&self, at: usize) -> Option<u16> {
        match self.little {
            true => crate::small16(self.bytes, at),
            false => crate::big16(self.bytes, at),
        }
    }

    fn four(&self, at: usize) -> Option<u32> {
        match self.little {
            true => crate::small32(self.bytes, at),
            false => crate::big32(self.bytes, at),
        }
    }

    /// Where each line of the list at `list` stands, with its number.
    fn lines(&self, list: usize) -> impl Iterator<Item = (u16, usize)> + '_ {
        let count = usize::from(self.two(list).unwrap_or(0)).min(MOST_LINES);
        (0..count).map_while(move |line| {
            let at = list.checked_add(2 + line * 12)?;
            self.bytes.get(at..at.checked_add(12)?)?;
            Some((self.two(at)?, at))
        })
    }

    fn line(&self, list: usize, tag: u16) -> Option<usize> {
        self.lines(list)
            .find(|line| line.0 == tag)
            .map(|line| line.1)
    }

    fn time(&self, list: usize, tag: u16) -> Option<i64> {
        let at = self.line(list, tag)?;
        if self.two(at + 2)? != 2 || self.four(at + 4)? < 19 {
            return None;
        }
        let text = self.four(at + 8)? as usize;
        clock(self.bytes.get(text..text.checked_add(19)?)?)
    }
}

/// "2026:12:24 11:10:05" as seconds since 1970 of that same clock.
fn clock(text: &[u8]) -> Option<i64> {
    let number = |from: usize, to: usize| -> Option<i64> {
        let digits = text.get(from..to)?;
        let all = digits.iter().all(u8::is_ascii_digit);
        all.then(|| {
            digits
                .iter()
                .fold(0, |sum, digit| sum * 10 + i64::from(digit - b'0'))
        })
    };
    let between = |at: usize, sign: &[u8]| text.get(at).is_some_and(|byte| sign.contains(byte));
    if !(between(4, b":-/") && between(7, b":-/") && between(10, b" T") && between(13, b":")) {
        return None;
    }
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let day = day_number(number(0, 4)?, number(5, 7)?, number(8, 10)?)?;
    Some(day * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Days since 1 January 1970. `None` for a day that no photo was taken on.
pub(crate) fn day_number(year: i64, month: i64, day: i64) -> Option<i64> {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + i64::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => return None,
    };
    if !(1826..=2200).contains(&year) || !(1..=days).contains(&day) {
        return None;
    }
    // March is the first month here, so a leap day is the last of its year.
    let (year, month) = match month {
        1 | 2 => (year - 1, month + 9),
        _ => (year, month - 3),
    };
    let day_of_year = (153 * month + 2) / 5 + day - 1;
    Some(
        year * 365 + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400) + day_of_year
            - 719_468,
    )
}

/// Reads the note. A part that cannot be followed is left out.
pub(crate) fn read(tiff: &[u8]) -> Note {
    let Some(tiff) = Tiff::new(tiff) else {
        return Note::default();
    };
    let first = tiff.four(4).unwrap_or(0) as usize;
    let turn = tiff
        .line(first, TURN)
        .and_then(|at| tiff.two(at + 8))
        .and_then(|turn| u8::try_from(turn).ok())
        .filter(|turn| (1..=8).contains(turn));
    let more = tiff.line(first, MORE).and_then(|at| tiff.four(at + 8));
    let taken = more
        .and_then(|more| {
            let more = more as usize;
            tiff.time(more, TAKEN).or_else(|| tiff.time(more, SCANNED))
        })
        .or_else(|| tiff.time(first, CHANGED));
    Note { turn, taken }
}

/// The note with another turn in it. Everything else in it stays.
pub(crate) fn with_turn(tiff: &[u8], turn: u8) -> Option<Vec<u8>> {
    let read = Tiff::new(tiff)?;
    let mut new = tiff.to_vec();
    let two = |value: u16| match read.little {
        true => value.to_le_bytes(),
        false => value.to_be_bytes(),
    };
    let four = |value: u32| match read.little {
        true => value.to_le_bytes(),
        false => value.to_be_bytes(),
    };
    let first = read.four(4)? as usize;
    if let Some(at) = read.line(first, TURN) {
        // One short number, which stands in the line itself.
        if read.two(at + 2)? != 3 || read.four(at + 4)? != 1 {
            return None;
        }
        new.get_mut(at + 8..at + 10)?
            .copy_from_slice(&two(u16::from(turn)));
        return Some(new);
    }
    // The list moves to the end with one line more. What its lines point at
    // stays where it is, so every one of them still finds it.
    let count = usize::from(read.two(first)?);
    let end = first.checked_add(2 + count * 12)?;
    let lines = tiff.get(first + 2..end)?;
    let following = tiff.get(end..end.checked_add(4)?)?;
    let before = lines
        .chunks_exact(12)
        .take_while(|line| read.two_of(line) < TURN)
        .count();
    if new.len() % 2 == 1 {
        new.push(0);
    }
    let list = u32::try_from(new.len()).ok()?;
    new.get_mut(4..8)?.copy_from_slice(&four(list));
    new.extend(two(u16::try_from(count + 1).ok()?));
    new.extend(&lines[..before * 12]);
    new.extend(two(TURN).into_iter().chain(two(3)).chain(four(1)));
    new.extend(two(u16::from(turn)).into_iter().chain([0, 0]));
    new.extend(&lines[before * 12..]);
    new.extend(following);
    Some(new)
}

impl Tiff<'_> {
    fn two_of(&self, line: &[u8]) -> u16 {
        let bytes = [line[0], line[1]];
        match self.little {
            true => u16::from_le_bytes(bytes),
            false => u16::from_be_bytes(bytes),
        }
    }
}

/// A note that says nothing but the turn.
pub(crate) fn only_turn(turn: u8) -> Vec<u8> {
    let mut note = b"MM\x00\x2A\x00\x00\x00\x08\x00\x01".to_vec();
    note.extend(TURN.to_be_bytes());
    note.extend([0, 3, 0, 0, 0, 1, 0, turn, 0, 0, 0, 0, 0, 0]);
    note
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_has_its_number() {
        assert_eq!(day_number(1970, 1, 1), Some(0));
        assert_eq!(day_number(2000, 2, 29), Some(11_016));
        assert_eq!(day_number(2026, 12, 24), Some(20_811));
        assert_eq!(day_number(2026, 2, 29), None);
        assert_eq!(day_number(0, 0, 0), None);
    }

    #[test]
    fn the_camera_says_when() {
        assert_eq!(clock(b"1970:01:02 00:00:01"), Some(86_401));
        for wrong in [
            &b"0000:00:00 00:00:00"[..],
            b"2026:12:24 25:00:00",
            b"          ",
            b"2026",
        ] {
            assert_eq!(clock(wrong), None);
        }
    }

    #[test]
    fn a_note_without_a_turn_gets_one_and_keeps_the_rest() {
        // Little end first: one list with the time of the last change.
        let mut note = b"II\x2A\x00\x08\x00\x00\x00\x01\x00".to_vec();
        note.extend([0x32, 0x01, 2, 0, 20, 0, 0, 0, 26, 0, 0, 0, 0, 0, 0, 0]);
        note.extend(b"2026:12:24 11:10:05\0");
        let before = read(&note);
        assert_eq!(before.turn, None);
        assert!(before.taken.is_some());
        let after = read(&with_turn(&note, 6).unwrap());
        assert_eq!((after.turn, after.taken), (Some(6), before.taken));
        // And a second time in the same line.
        let again = with_turn(&with_turn(&note, 6).unwrap(), 3).unwrap();
        assert_eq!(read(&again).turn, Some(3));
        assert_eq!(read(&only_turn(8)).turn, Some(8));
    }

    #[test]
    fn a_note_that_points_nowhere_says_nothing() {
        let mut note = b"MM\x00\x2A\xFF\xFF\xFF\xF0".to_vec();
        assert_eq!(read(&note), Note::default());
        note[4..8].copy_from_slice(&[0, 0, 0, 4]);
        assert_eq!(read(&note), Note::default());
        for end in 0..note.len() {
            read(&note[..end]);
        }
    }
}
