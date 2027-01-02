//! The person's own clock for games that have one, such as those where berries
//! grow and shops close.

/// The parts of a day in the order of C's `struct tm`: second, minute, hour,
/// day, month from 0, year from 1900, day of the week, day of the year,
/// summer time, and the seconds ahead of Greenwich.
pub(crate) fn local_parts(unix_seconds: i64, minutes_east: i32) -> [i32; 10] {
    let east = i64::from(minutes_east) * 60;
    let seconds = unix_seconds.saturating_add(east);
    let (day, second) = (
        seconds.div_euclid(86_400),
        seconds.rem_euclid(86_400) as i32,
    );
    let date = date(day);
    [
        second % 60,
        second / 60 % 60,
        second / 3600,
        date.day,
        date.month,
        date.year - 1900,
        (day + 4).rem_euclid(7) as i32,
        date.day_of_year,
        0,
        east as i32,
    ]
}

struct Date {
    year: i32,
    month: i32,
    day: i32,
    day_of_year: i32,
}

/// Days since 1970 as a date of the calendar in use. Months count from 0.
fn date(days: i64) -> Date {
    let from_march = days + 719_468;
    let era = from_march.div_euclid(146_097);
    let of_era = from_march.rem_euclid(146_097);
    let year_of_era = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = (shifted + 2) % 12;
    let year = year_of_era + era * 400 + i64::from(month < 2);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let before = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334][month as usize];
    Date {
        year: year as i32,
        month: month as i32,
        day: day as i32,
        day_of_year: (before + day - 1 + i64::from(leap && month > 1)) as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_in_time_has_its_date_in_the_persons_own_clock() {
        // 24 December 2026, 21:05:07 in Greenwich, a Thursday.
        let at = 1_798_146_307;
        let greenwich = [7, 5, 21, 24, 11, 126, 4, 357, 0, 0];
        assert_eq!(local_parts(at, 0), greenwich);
        // Seven hours ahead it is Friday already, and five behind it is not.
        assert_eq!(
            local_parts(at, 420),
            [7, 5, 4, 25, 11, 126, 5, 358, 0, 25_200]
        );
        assert_eq!(
            local_parts(at, -300),
            [7, 5, 16, 24, 11, 126, 4, 357, 0, -18_000]
        );
        assert_eq!(local_parts(0, 0), [0, 0, 0, 1, 0, 70, 4, 0, 0, 0]);
        assert_eq!(local_parts(-1, 0), [59, 59, 23, 31, 11, 69, 3, 364, 0, 0]);
    }

    #[test]
    fn a_leap_day_counts_in_the_year_that_has_one() {
        let start = 1_704_067_200; // 1 January 2024
        for (day, expected) in [(0, (1, 0)), (59, (29, 1)), (60, (1, 2)), (365, (31, 11))] {
            let parts = local_parts(start + day * 86_400, 0);
            assert_eq!((parts[3], parts[4]), expected, "day {day}");
            assert_eq!(parts[7], day as i32);
        }
        assert_eq!(local_parts(start + 366 * 86_400, 0)[5], 125);
        // 1900 and 2100 have none, 2000 has one.
        for (year, days) in [(1900, 365), (2000, 366), (2100, 365)] {
            let from = (0..)
                .map(|day| day - 80_000)
                .find(|day| date(*day).year == year);
            let from = from.unwrap();
            let count = (from..).take_while(|day| date(*day).year == year).count();
            assert_eq!(count, days, "{year}");
        }
    }
}
