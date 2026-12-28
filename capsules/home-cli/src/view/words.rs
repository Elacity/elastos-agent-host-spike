//! What Home tells this view: `home_view` of a start message. Home keeps the
//! same limits (elastos-server, home_view.rs). They are kept here again,
//! because a screen that Home refuses would end the view.
use serde::Deserialize;

#[derive(Deserialize)]
pub struct Told {
    pub home_view: Home,
}

#[derive(Deserialize)]
pub struct Home {
    pub version: String,
    pub person: String,
    pub unread: usize,
    pub apps: Vec<Entry>,
    pub news: Vec<News>,
    pub people: Vec<String>,
}

#[derive(Clone, Deserialize)]
pub struct Entry {
    pub id: String,
    pub title: String,
    pub about: String,
}

#[derive(Deserialize)]
pub struct News {
    pub title: String,
    pub text: String,
    pub unread: bool,
}

/// One line without control characters, cut at whole characters.
pub fn plain(text: &str, most: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean: String = line.chars().filter(|ch| !ch.is_control()).collect();
    if clean.chars().count() <= most {
        return clean;
    }
    clean.chars().take(most - 1).chain(['…']).collect()
}

impl Home {
    pub fn plain(mut self) -> Self {
        self.version = plain(&self.version, 40);
        self.person = plain(&self.person, 80);
        // Two buttons of one screen cannot have the same name.
        let mut known = std::collections::HashSet::new();
        self.apps.retain(|app| known.insert(app.id.clone()));
        for app in &mut self.apps {
            app.title = plain(&app.title, 60);
            app.about = plain(&app.about, 160);
        }
        for news in &mut self.news {
            news.title = plain(&news.title, 100);
            news.text = plain(&news.text, 200);
        }
        for name in &mut self.people {
            *name = plain(name, 80);
        }
        self
    }

    /// A Home whose release has no People has no contacts either.
    pub fn has_people(&self) -> bool {
        !self.people.is_empty() || self.apps.iter().any(|app| app.id == "people")
    }

    /// The app with this number in the list, this name, or the only one whose
    /// name has these letters.
    pub fn find(&self, name: &str) -> Option<String> {
        let place = name.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        if let Some(app) = place.and_then(|place| self.apps.get(place)) {
            return Some(app.id.clone());
        }
        let named = |app: &&Entry| app.id == name || app.title.to_lowercase() == name;
        if let Some(app) = self.apps.iter().find(named) {
            return Some(app.id.clone());
        }
        let mut near = self
            .apps
            .iter()
            .filter(|app| app.title.to_lowercase().contains(name));
        match (near.next(), near.next()) {
            (Some(app), None) => Some(app.id.clone()),
            _ => None,
        }
    }
}
