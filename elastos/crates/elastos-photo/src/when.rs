//! When a photo was taken, for photos without a camera's note, and which month
//! that is.

use crate::exif::day_number;

const DAY: i64 = 86_400;

/// The time that a file's own name tells, as phones, messengers and screen
/// pictures write it: `IMG-20240812-WA0001.jpg`, `PXL_20230704_101530.jpg`,
/// `Screenshot 2026-12-24 at 11.10.05.png`. Seconds since 1970 of the clock on
/// the wall; the middle of the day when the name has no hour.
pub fn time_in_name(name: &str) -> Option<i64> {
    // Runs of digits, with the place of each.
    let bytes = name.as_bytes();
    let mut runs: Vec<(usize, &[u8])> = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let length = bytes[at..]
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if length > 0 {
            runs.push((at, &bytes[at..at + length]));
        }
        at += length + 1;
    }
    let number = |digits: &[u8]| {
        digits
            .iter()
            .fold(0i64, |sum, digit| sum * 10 + i64::from(digit - b'0'))
    };
    let day = |year: &[u8], month: &[u8], day: &[u8]| {
        let year = number(year);
        let known = (1990..2100).contains(&year);
        known.then(|| day_number(year, number(month), number(day)))?
    };
    let hour = |digits: &[u8]| {
        let (hour, minute, second) = (
            number(&digits[..2]),
            number(&digits[2..4]),
            number(&digits[4..6]),
        );
        (hour < 24 && minute < 60 && second < 60).then_some(hour * 3600 + minute * 60 + second)
    };
    // `next` follows the end of `before` after one sign.
    let after_a_sign =
        |before: &(usize, &[u8]), next: &(usize, &[u8])| next.0 == before.0 + before.1.len() + 1;
    for (nth, run) in runs.iter().enumerate() {
        let (found, end) = match run.1.len() {
            8 | 14 => (day(&run.1[..4], &run.1[4..6], &run.1[6..8]), nth),
            4 => {
                let [month, date] = runs.get(nth + 1..nth + 3)? else {
                    return None;
                };
                let two = month.1.len() == 2 && date.1.len() == 2;
                let near = after_a_sign(run, month) && after_a_sign(month, date);
                match two && near {
                    true => (day(run.1, month.1, date.1), nth + 2),
                    false => (None, nth),
                }
            }
            _ => (None, nth),
        };
        let Some(found) = found else {
            continue;
        };
        let end_of_day = runs[end].0 + runs[end].1.len();
        let time = if run.1.len() == 14 {
            hour(&run.1[8..14])
        } else {
            match runs.get(end + 1..) {
                // Up to four signs between the day and the hour, as in " at ".
                Some([time, ..]) if time.0 <= end_of_day + 4 && (6..10).contains(&time.1.len()) => {
                    hour(time.1)
                }
                Some([one, two, three, ..])
                    if one.0 <= end_of_day + 4
                        && [one, two, three].iter().all(|run| run.1.len() == 2)
                        && after_a_sign(one, two)
                        && after_a_sign(two, three) =>
                {
                    hour(&[one.1, two.1, three.1].concat())
                }
                _ => None,
            }
        };
        return Some(found * DAY + time.unwrap_or(DAY / 2));
    }
    None
}

/// The year and the month (1 to 12) of a time on the clock on the wall.
pub fn month_of(time: i64) -> (i64, u8) {
    // Years that begin in March, so that a leap day is the last of its year.
    let days = time.div_euclid(DAY) + 719_468;
    let era = days.div_euclid(146_097);
    let day = days.rem_euclid(146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let rest = day - (365 * year + year / 4 - year / 100);
    let month = (5 * rest + 2) / 153;
    let month = if month < 10 { month + 3 } else { month - 9 };
    (era * 400 + year + i64::from(month <= 2), month as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_tells_the_day() {
        let day = |year, month, date| day_number(year, month, date).unwrap() * DAY;
        let clock = |hour: i64, minute: i64, second: i64| hour * 3600 + minute * 60 + second;
        for (name, time) in [
            ("IMG-20240812-WA0001.jpg", day(2024, 8, 12) + DAY / 2),
            (
                "PXL_20230704_101530123.jpg",
                day(2023, 7, 4) + clock(10, 15, 30),
            ),
            ("20230704_101530.jpg", day(2023, 7, 4) + clock(10, 15, 30)),
            (
                "Screenshot 2026-12-24 at 11.10.05.png",
                day(2026, 12, 24) + clock(11, 10, 5),
            ),
            (
                "signal-2024-02-29-08-01-02-003.jpg",
                day(2024, 2, 29) + clock(8, 1, 2),
            ),
            ("20191231235959.jpg", day(2019, 12, 31) + clock(23, 59, 59)),
        ] {
            assert_eq!(time_in_name(name), Some(time), "{name}");
        }
        for name in [
            "IMG_4210.HEIC",
            "photo.jpg",
            "99999999.jpg",
            "20231301.jpg",
            "1920x1080.png",
            "2023-04.jpg",
            "",
        ] {
            assert_eq!(time_in_name(name), None, "{name}");
        }
    }

    #[test]
    fn a_time_has_its_month() {
        for (year, month, date) in [
            (1970, 1, 1),
            (1999, 12, 31),
            (2000, 2, 29),
            (2026, 12, 24),
            (1900, 3, 1),
        ] {
            let day = day_number(year, month, date).unwrap() * DAY;
            for time in [day, day + DAY - 1] {
                assert_eq!(month_of(time), (year, month as u8));
            }
        }
    }
}
