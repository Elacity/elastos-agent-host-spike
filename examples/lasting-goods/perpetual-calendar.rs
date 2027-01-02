//! A calendar for every month from 1583 to 9999. It needs no clock, no file and
//! nobody's help, so it is a good that can last.
//!
//! To build it as its maker did, run `elastos capsule init perpetual-calendar`
//! and copy this file over `perpetual-calendar/src/lib.rs`.
//!
//! The signed app itself, as it was sold, is in
//! `elastos/goods/3.0/perpetual-calendar`. It is never built again.

use elastos_capsule_os::ui::{Card, Confirmation, Control, StatusBadge, Tab, Table};
use elastos_capsule_os::{
    export_app, App, Block, Bus, Choice, Document, Event, HostError, Item, Span,
};

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
/// The month this app was made in. An app is not told the date of today.
const MADE: (i64, usize) = (2026, 12);

struct Calendar {
    year: i64,
    /// 1 to 12.
    month: usize,
    sunday_first: bool,
    week_numbers: bool,
    about_the_year: bool,
    /// The answer to the last question, or what was wrong with it.
    said: String,
}

impl Default for Calendar {
    fn default() -> Self {
        Self {
            year: MADE.0,
            month: MADE.1,
            sunday_first: false,
            week_numbers: false,
            about_the_year: false,
            said: String::new(),
        }
    }
}

fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn length(year: i64, month: usize) -> i64 {
    match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since Monday, 1 January of the year 1, in the calendar of today.
fn day_number(year: i64, month: usize, day: i64) -> i64 {
    let before = year - 1;
    let months: i64 = (1..month).map(|month| length(year, month)).sum();
    before * 365 + before / 4 - before / 100 + before / 400 + months + day - 1
}

/// 0 is Monday.
fn weekday(year: i64, month: usize, day: i64) -> usize {
    (day_number(year, month, day) % 7) as usize
}

/// The number of the week that holds this day. Week 1 holds the first Thursday.
fn week(year: i64, month: usize, day: i64) -> i64 {
    let thursday = day_number(year, month, day) - weekday(year, month, day) as i64 + 3;
    let mut of_year = year;
    if thursday < day_number(year, 1, 1) {
        of_year -= 1;
    } else if thursday >= day_number(year + 1, 1, 1) {
        of_year += 1;
    }
    (thursday - day_number(of_year, 1, 1)) / 7 + 1
}

/// Month and day of Easter Sunday.
fn easter(year: i64) -> (usize, i64) {
    let (golden, century, rest) = (year % 19, year / 100, year % 100);
    let moon = (19 * golden + century - century / 4 - (century - (century + 8) / 25 + 1) / 3 + 15) % 30;
    let sunday = (32 + 2 * (century % 4) + 2 * (rest / 4) - moon - rest % 4) % 7;
    let late = (golden + 11 * moon + 22 * sunday) / 451;
    let days = moon + sunday - 7 * late + 114;
    ((days / 31) as usize, days % 31 + 1)
}

/// `2046-12` or `1969-07-20`: the year, the month and perhaps the day.
fn read_date(text: &str) -> Option<(i64, usize, Option<i64>)> {
    let mut parts = text.trim().split('-').map(|part| part.parse::<i64>().ok());
    let (year, month) = (parts.next()??, parts.next()??);
    let day = match parts.next() {
        Some(day) => Some(day?),
        None => None,
    };
    let fits = parts.next().is_none()
        && (1583..=9999).contains(&year)
        && (1..=12).contains(&month)
        && day.is_none_or(|day| (1..=length(year, month as usize)).contains(&day));
    fits.then_some((year, month as usize, day))
}

fn plain(text: impl Into<String>) -> Vec<Span> {
    vec![Span::Plain(text.into())]
}

impl Calendar {
    fn turn(&mut self, months: i64) {
        let all = self.year * 12 + self.month as i64 - 1 + months;
        let all = all.clamp(1583 * 12, 9999 * 12 + 11);
        self.year = all / 12;
        self.month = (all % 12) as usize + 1;
    }

    fn sheet(&self) -> Table {
        let shift = usize::from(self.sunday_first);
        let mut headers: Vec<String> = (0..7)
            .map(|column| DAYS[(column + 7 - shift) % 7][..3].to_string())
            .collect();
        let first = (weekday(self.year, self.month, 1) + shift) % 7;
        let last = length(self.year, self.month);
        let mut rows = Vec::new();
        let mut day = 1 - first as i64;
        while day <= last {
            let mut row: Vec<String> = (day..day + 7)
                .map(|day| match (1..=last).contains(&day) {
                    true => day.to_string(),
                    false => String::new(),
                })
                .collect();
            if self.week_numbers {
                // The Monday of this row says which week it is.
                let named = (day + shift as i64).clamp(1, last);
                row.insert(0, week(self.year, self.month, named).to_string());
            }
            rows.push(row);
            day += 7;
        }
        if self.week_numbers {
            headers.insert(0, "Week".into());
        }
        Table(headers, rows)
    }

    fn month_page(&self, page: &mut Document) -> Result<(), String> {
        page.heading(2, &format!("{} {}", MONTHS[self.month - 1], self.year))?;
        page.push(Block::Table(self.sheet()))?;
        page.button("previous", "Previous month")?;
        page.button("next", "Next month")?;
        page.text_field("go", "Go to a month, for example 2046-12")?;
        page.push(Block::Choice {
            control: Control::new("first-day", "First day of the week"),
            state: Choice::Select {
                options: vec!["monday".into(), "sunday".into()],
                selected: if self.sunday_first { "sunday" } else { "monday" }.into(),
            },
        })?;
        page.push(Block::Choice {
            control: Control::new("week-numbers", "Show week numbers"),
            state: Choice::Toggle(self.week_numbers),
        })
    }

    fn year_page(&self, page: &mut Document) -> Result<(), String> {
        let year = self.year;
        page.heading(2, &format!("The year {year}"))?;
        let (month, day) = easter(year);
        let alike = (year + 1..).find(|next| {
            is_leap(*next) == is_leap(year) && weekday(*next, 1, 1) == weekday(year, 1, 1)
        });
        let facts = [
            format!("It has {} days.", if is_leap(year) { 366 } else { 365 }),
            format!("It begins on a {}.", DAYS[weekday(year, 1, 1)]),
            format!("Easter Sunday is {day} {}.", MONTHS[month - 1]),
            format!(
                "Its calendar fits again in {}.",
                alike.unwrap_or(year)
            ),
        ];
        page.push(Block::List {
            ordered: false,
            items: facts.map(|fact| Item::Spans(plain(fact))).into(),
        })?;
        page.text_field("weekday", "Which weekday was it? For example 1969-07-20")?;
        page.push(Block::ModalConfirm(Confirmation(
            Control::new("start-over", "Start over"),
            plain("Go back to the month this calendar was made in?"),
        )))
    }
}

impl App for Calendar {
    fn screen(&self) -> Result<Document, String> {
        let mut page = Document::new();
        page.heading(1, "Perpetual calendar")?;
        let tab = |label: &str, action: &str, shown: bool| {
            let content = if shown { "Shown below" } else { "" };
            Tab(plain(label), plain(content), Some(action.into()), None)
        };
        page.push(Block::Tabs {
            tabs: vec![
                tab("Month", "tab.month", !self.about_the_year),
                tab("Year", "tab.year", self.about_the_year),
            ],
        })?;
        match self.about_the_year {
            true => self.year_page(&mut page)?,
            false => self.month_page(&mut page)?,
        }
        if !self.said.is_empty() {
            page.push(Block::Card(Card("Your question".into(), self.said.clone())))?;
        }
        page.push(Block::Rule)?;
        page.push(Block::StatusBadge(StatusBadge(
            "Needs nobody".into(),
            "1583 to 9999".into(),
        )))?;
        page.push(Block::Paragraph {
            spans: vec![
                Span::Emphasis("Made in December 2026. ".into()),
                Span::Plain("It is not told the date of today, so ".into()),
                Span::Strong("you".into()),
                Span::Plain(" choose the month.".into()),
            ],
        })?;
        Ok(page)
    }

    async fn on_event<B: Bus>(&mut self, event: Event, _home: &mut B) -> Result<(), HostError> {
        match event {
            Event::Pressed(action) if action == "previous" => self.turn(-1),
            Event::Pressed(action) if action == "next" => self.turn(1),
            Event::TabSelected(action) => self.about_the_year = action == "tab.year",
            Event::ToggleChanged { on, .. } => self.week_numbers = on,
            Event::SelectChanged { option, .. } => self.sunday_first = option == "sunday",
            Event::Confirmed(_) => *self = Self::default(),
            Event::TextSubmitted { action, text } => {
                self.said = match (read_date(&text), action.as_str()) {
                    (Some((year, month, _)), "go") => {
                        (self.year, self.month) = (year, month);
                        String::new()
                    }
                    (Some((year, month, Some(day))), _) => {
                        self.year = year;
                        self.month = month;
                        let name = DAYS[weekday(year, month, day)];
                        format!("{day} {} {year} is a {name}.", MONTHS[month - 1])
                    }
                    _ => "Write the year first, for example 2046-12-24.".into(),
                };
            }
            _ => {}
        }
        Ok(())
    }
}

export_app!(Calendar);

#[cfg(test)]
mod tests {
    use super::*;

    // `cargo test` runs this on your computer, without Home.
    #[test]
    fn known_days_fall_on_their_weekday() {
        for (year, month, day, name) in [
            (1583, 1, 1, "Saturday"),
            (1969, 7, 20, "Sunday"),
            (2000, 2, 29, "Tuesday"),
            (2026, 12, 24, "Thursday"),
            (2046, 12, 24, "Monday"),
        ] {
            assert_eq!(DAYS[weekday(year, month, day)], name, "{year}-{month}-{day}");
        }
    }

    #[test]
    fn weeks_and_easter_are_right() {
        assert_eq!(week(2027, 1, 1), 53);
        assert_eq!(week(2026, 12, 31), 53);
        assert_eq!(week(2025, 12, 29), 1);
        assert_eq!(week(2046, 12, 24), 52);
        assert_eq!(easter(2026), (4, 5));
        assert_eq!(easter(2046), (3, 25));
        assert_eq!(easter(2038), (4, 25));
    }

    #[test]
    fn odd_dates_are_refused() {
        for text in ["", "2046", "2046-13", "2045-02-29", "1582-12", "10000-01", "a-b", "2046-1-1-1"] {
            assert_eq!(read_date(text), None, "{text}");
        }
        assert_eq!(read_date(" 2044-02-29 "), Some((2044, 2, Some(29))));
    }

    #[test]
    fn every_month_has_a_screen() {
        let mut calendar = Calendar {
            week_numbers: true,
            ..Calendar::default()
        };
        for month in 0..480 {
            calendar.turn(1);
            calendar.about_the_year = month % 5 == 0;
            calendar.screen().unwrap();
        }
    }
}
