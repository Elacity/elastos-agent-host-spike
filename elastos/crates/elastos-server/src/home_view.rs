//! What Home tells a Home view that is a sealed app, such as Terminal.
//!
//! The view holds no right and cannot read Home. Home sends it these words when
//! it opens and again when they changed. What a person presses in the view is
//! done by Home's own page.
use serde::{Deserialize, Serialize};

const LINE: usize = 100;
const TEXT: usize = 300;
const APPS: usize = 200;
const NEWS: usize = 10;
const PEOPLE: usize = 200;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HomeView {
    pub(crate) version: String,
    /// The name this person chose, or nothing.
    pub(crate) person: String,
    pub(crate) unread: usize,
    pub(crate) apps: Vec<HomeViewApp>,
    pub(crate) news: Vec<HomeViewNews>,
    pub(crate) people: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HomeViewApp {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) about: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HomeViewNews {
    pub(crate) title: String,
    pub(crate) text: String,
    pub(crate) unread: bool,
}

/// One line without control characters, cut at whole characters.
fn cut(text: &mut String, most: usize) {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = words.chars().filter(|ch| !ch.is_control());
    *text = clean.take(most).collect();
}

impl HomeView {
    /// The same words within the limits that [`fits`](Self::fits) checks.
    pub(crate) fn cut(mut self) -> Self {
        for line in [&mut self.version, &mut self.person] {
            cut(line, LINE);
        }
        self.apps.truncate(APPS);
        for app in &mut self.apps {
            cut(&mut app.id, LINE);
            cut(&mut app.title, LINE);
            cut(&mut app.about, TEXT);
        }
        self.news.truncate(NEWS);
        for news in &mut self.news {
            cut(&mut news.title, LINE);
            cut(&mut news.text, TEXT);
        }
        self.people.truncate(PEOPLE);
        for name in &mut self.people {
            cut(name, LINE);
        }
        self
    }

    /// The Runtime asks this again: it takes the words from another process.
    pub(crate) fn fits(&self) -> bool {
        let line =
            |text: &str, most| text.chars().count() <= most && !text.chars().any(char::is_control);
        self.apps.len() <= APPS
            && self.news.len() <= NEWS
            && self.people.len() <= PEOPLE
            && line(&self.version, LINE)
            && line(&self.person, LINE)
            && self.people.iter().all(|name| line(name, LINE))
            && self
                .apps
                .iter()
                .all(|app| line(&app.id, LINE) && line(&app.title, LINE) && line(&app.about, TEXT))
            && self
                .news
                .iter()
                .all(|news| line(&news.title, LINE) && line(&news.text, TEXT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_of_any_length_are_cut_to_what_the_runtime_takes() {
        let long = "\u{1F600} a\u{7}\n".repeat(400);
        let app = || HomeViewApp {
            id: long.clone(),
            title: long.clone(),
            about: long.clone(),
        };
        let news = || HomeViewNews {
            title: long.clone(),
            text: long.clone(),
            unread: true,
        };
        let view = HomeView {
            version: long.clone(),
            person: long.clone(),
            unread: usize::MAX,
            apps: (0..APPS + 1).map(|_| app()).collect(),
            news: (0..NEWS + 1).map(|_| news()).collect(),
            people: vec![long.clone(); PEOPLE + 1],
        };
        assert!(!view.fits());
        let view = view.cut();
        assert!(view.fits());
        assert_eq!((view.apps.len(), view.news.len()), (APPS, NEWS));
        assert!(!HomeView {
            person: "a\nb".into(),
            ..HomeView::default()
        }
        .fits());
        assert!(!HomeView {
            people: vec!["a".repeat(LINE + 1)],
            ..HomeView::default()
        }
        .fits());
    }
}
