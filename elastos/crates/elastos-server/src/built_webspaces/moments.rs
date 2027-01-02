//! Moments in names. A message is a file, and its name starts with the moment it
//! came in, so an app that sorts names shows a talk in its order.

use crate::protected_content_elacity_metadata::rfc3339_utc;

const STAMP: &str = "0000-00-00 00-00-00-000";

/// `2026-12-24 20-15-03-123`, in universal time.
pub(super) fn stamp(ms: u64) -> String {
    let whole = rfc3339_utc(ms / 1000);
    let whole = whole.trim_end_matches('Z').replace('T', " ");
    format!("{}-{:03}", whole.replace(':', "-"), ms % 1000)
}

/// `2026-12-24 20:15 UTC`, for a person to read. Members may be in different
/// parts of the world, so it says which clock it is.
pub(super) fn shown(ms: u64) -> String {
    format!("{} UTC", rfc3339_utc(ms / 1000)[..16].replace('T', " "))
}

/// The moment that `name` starts with.
pub(super) fn stamped(name: &str) -> Option<u64> {
    let text = name.get(..STAMP.len())?;
    let shaped = text.bytes().zip(STAMP.bytes()).all(|(byte, form)| {
        if form == b'0' {
            byte.is_ascii_digit()
        } else {
            byte == form
        }
    });
    if !shaped {
        return None;
    }
    let number = |from: usize, to: usize| text[from..to].parse::<u64>().ok();
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    if year < 1970 || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // The other way of `rfc3339_utc`: a year starts in March here.
    let (year, month) = match month {
        1 | 2 => (year - 1, month + 9),
        _ => (year, month - 3),
    };
    let days = 365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 1;
    let days = days.checked_sub(719_468)?;
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    let ms = (((days * 24 + hour) * 60 + minute) * 60 + second) * 1000 + number(20, 23)?;
    // A day or an hour that does not exist is no moment.
    (stamp(ms) == text).then_some(ms)
}

#[cfg(test)]
#[test]
fn a_moment_goes_into_a_name_and_comes_out() {
    let ms = 1_798_143_303_123;
    assert_eq!(stamp(ms), "2026-12-24 20-15-03-123");
    assert_eq!(shown(ms), "2026-12-24 20:15 UTC");
    for ms in [0, 951_782_400_000, 1_709_251_199_999, ms, 4_102_444_800_000] {
        assert_eq!(stamped(&format!("{} Ana.txt", stamp(ms))), Some(ms));
    }
    for bad in [
        "",
        "2026-12-24",
        "2026-02-30 00-00-00-000",
        "2026-12-24 25-00-00-000",
    ] {
        assert_eq!(stamped(bad), None, "{bad}");
    }
}
