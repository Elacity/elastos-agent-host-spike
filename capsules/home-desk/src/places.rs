//! What the person put where: icons on the desktop, apps in the Dock, the
//! pages of a phone. It is the [`Layout`] that Home keeps.
//!
//! An app or a file that is not there now keeps its place. It comes back to it
//! when it is there again.
use crate::letters::in_order;
use crate::rules::{overlaps, Area};
use elastos_home_desk::{AppFact, Facts, Layout, Spot, ThingFact, ThingKind};
use std::collections::BTreeSet;

/// The Dock of a new Home: the apps of every day, in this order. Assistant and
/// Apps stand in front of these. On a phone the first four are the Dock.
const FIRST_PINS: [&str; 7] = [
    "chat-room",
    "people",
    "browser",
    "library",
    "wallet",
    "marketplace",
    "system",
];
/// They open one file and nothing by themselves, so they have no icon to start
/// them from. An open document stands in the Dock as every open window does.
const OPENS_A_FILE: [&str; 3] = ["documents", "archive-manager", "file-viewer"];
pub const PHONE_DOCK: usize = 4;
pub const ASSISTANT: &str = "assistant";
const LABEL: usize = 48;

/// Whether an app has an icon to start it from.
pub fn startable(id: &str) -> bool {
    !OPENS_A_FILE.contains(&id)
}

/// The apps of Home's list that a person starts.
pub fn startable_apps(facts: &Facts) -> impl Iterator<Item = &AppFact> {
    facts.apps.iter().filter(|app| startable(&app.id))
}

/// The place of a file is kept under this name and its id.
pub fn thing_entry(id: &str) -> String {
    format!("object:{id}")
}

pub fn is_bin(thing: &ThingFact) -> bool {
    matches!(thing.kind, ThingKind::Bin | ThingKind::FullBin)
}

/// The files that lie on the desktop. The Bin stands in the Dock.
pub fn desktop_things(facts: &Facts) -> impl Iterator<Item = &ThingFact> {
    facts.things.iter().filter(|thing| !is_bin(thing))
}

pub fn app<'a>(facts: &'a Facts, id: &str) -> Option<&'a AppFact> {
    facts.apps.iter().find(|app| app.id == id)
}

#[derive(Default)]
pub struct Places {
    pub kept: Layout,
    /// It differs from what Home has written down.
    pub changed: bool,
}

impl Places {
    /// Takes what Home kept, or makes the first desktop: no icons, and the
    /// first apps in the Dock.
    pub fn take(&mut self, kept: Option<Layout>, facts: &Facts, area: Area, phone: bool) {
        self.changed = kept.is_none();
        self.kept = kept.unwrap_or_else(|| Layout {
            taskbar: FIRST_PINS
                .iter()
                .filter(|id| app(facts, id).is_some())
                .map(|id| id.to_string())
                .collect(),
            desktop_hidden: facts.apps.iter().map(|app| app.id.clone()).collect(),
            first_wish_due: true,
            ..Layout::default()
        });
        // Two that were kept in one place find a place each.
        let mut taken: Vec<Spot> = Vec::new();
        for entry in self.shown_entries(facts) {
            let Some(spot) = self.kept.desktop.get(&entry).copied() else {
                continue;
            };
            if overlaps(spot, &taken) {
                self.kept.desktop.remove(&entry);
            } else {
                taken.push(spot);
            }
        }
        self.follow(facts, area, phone);
    }

    /// New apps stay off the desktop. New files get a place on it, though not
    /// from a phone, which shows none of them.
    pub fn follow(&mut self, facts: &Facts, area: Area, phone: bool) {
        for app in &facts.apps {
            let placed = self.kept.desktop.contains_key(&app.id);
            if !placed && !self.kept.desktop_hidden.contains(&app.id) {
                self.kept.desktop_hidden.push(app.id.clone());
                self.changed = true;
            }
        }
        if phone {
            return;
        }
        for entry in self.shown_entries(facts) {
            if !self.kept.desktop.contains_key(&entry) {
                let taken: Vec<_> = self
                    .drawn(facts, area)
                    .into_iter()
                    .map(|(_, at)| at)
                    .collect();
                let spot = area.free_icon_place(&taken, taken.len());
                self.kept.desktop.insert(entry, spot);
                self.changed = true;
            }
        }
    }

    /// Where this screen shows each icon. A place that a person gave it is
    /// theirs on every screen: one that lies outside of this one is drawn
    /// inside, in a free spot, and nothing is written down.
    pub fn drawn(&self, facts: &Facts, area: Area) -> Vec<(String, Spot)> {
        let entries = self.shown_entries(facts).into_iter();
        let kept =
            entries.filter_map(|entry| Some((self.kept.desktop.get(&entry).copied()?, entry)));
        let (inside, outside): (Vec<_>, Vec<_>) =
            kept.partition(|(spot, _)| area.icon(*spot) == *spot);
        let mut taken: Vec<Spot> = inside.iter().map(|(spot, _)| *spot).collect();
        let mut drawn: Vec<_> = inside
            .into_iter()
            .map(|(spot, entry)| (entry, spot))
            .collect();
        for (spot, entry) in outside {
            let near = area.icon(spot);
            let spot = if overlaps(near, &taken) {
                area.free_icon_place(&taken, taken.len())
            } else {
                near
            };
            taken.push(spot);
            drawn.push((entry, spot));
        }
        drawn
    }

    /// The names of all icons that a person sees, apps first.
    pub fn shown_entries(&self, facts: &Facts) -> Vec<String> {
        let apps = facts.apps.iter().map(|app| app.id.clone());
        let apps = apps.filter(|id| self.on_desktop(id));
        let things = desktop_things(facts).map(|thing| thing_entry(&thing.id));
        apps.chain(things).collect()
    }

    /// Where an icon is on this screen.
    pub fn spot(&self, entry: &str, facts: &Facts, area: Area) -> Spot {
        let drawn = self.drawn(facts, area).into_iter();
        let mut here = drawn.filter(|(other, _)| other == entry);
        here.next().map(|(_, spot)| spot).unwrap_or_default()
    }

    pub fn put_icon(&mut self, entry: &str, to: Spot) {
        self.changed |= self.kept.desktop.insert(entry.into(), to) != Some(to);
    }

    pub fn put_back(&mut self, entry: &str, before: Option<Spot>) {
        let now = match before {
            Some(spot) => self.kept.desktop.insert(entry.into(), spot),
            None => self.kept.desktop.remove(entry),
        };
        self.changed |= now != before;
    }

    pub fn label(&self, app: &AppFact) -> String {
        let own = self.kept.desktop_labels.get(&app.id);
        own.unwrap_or(&app.title).clone()
    }

    /// An empty name, or the app's own, is no name of the person's.
    pub fn rename(&mut self, app: &AppFact, name: &str) {
        let name: String = name.split_whitespace().collect::<Vec<_>>().join(" ");
        let name: String = name.chars().take(LABEL).collect();
        let before = self.kept.desktop_labels.get(&app.id).cloned();
        if name.is_empty() || name == app.title {
            self.kept.desktop_labels.remove(&app.id);
        } else {
            self.kept.desktop_labels.insert(app.id.clone(), name);
        }
        self.changed |= before.as_ref() != self.kept.desktop_labels.get(&app.id);
    }

    /// Moves all of these by as much as the first one was moved.
    pub fn drop_icons(&mut self, entries: &[String], to: Spot, facts: &Facts, area: Area) {
        let Some(first) = entries.first() else { return };
        let (moved, others): (Vec<_>, Vec<_>) = self
            .drawn(facts, area)
            .into_iter()
            .partition(|(entry, _)| entries.contains(entry));
        let before = |entry: &String| {
            let known = moved.iter().find(|(other, _)| other == entry);
            known.map(|(_, spot)| *spot).unwrap_or_default()
        };
        let from = before(first);
        let mut taken: Vec<_> = others.into_iter().map(|(_, spot)| spot).collect();
        let first_to = area.on_grid(to, &taken);
        for entry in entries {
            let spot = before(entry);
            let spot = if entry == first {
                first_to
            } else {
                area.on_grid(
                    Spot {
                        x: spot.x + first_to.x - from.x,
                        y: spot.y + first_to.y - from.y,
                    },
                    &taken,
                )
            };
            taken.push(spot);
            self.put_icon(entry, spot);
        }
    }

    pub fn show_icon(&mut self, id: &str, at: Option<Spot>, facts: &Facts, area: Area) {
        if app(facts, id).is_none() {
            return;
        }
        let hidden = self.kept.desktop_hidden.len();
        self.kept.desktop_hidden.retain(|other| other != id);
        if hidden != self.kept.desktop_hidden.len() {
            self.changed = true;
            // Its old place may be taken by now.
            let drawn = self.drawn(facts, area).into_iter();
            let others = drawn.filter(|(other, _)| other != id);
            let taken: Vec<_> = others.map(|(_, spot)| spot).collect();
            let old = self.kept.desktop.get(id).copied();
            let spot = old
                .filter(|spot| !overlaps(*spot, &taken))
                .unwrap_or_else(|| area.free_icon_place(&taken, taken.len()));
            self.kept.desktop.insert(id.into(), spot);
        }
        if let Some(at) = at {
            self.drop_icons(&[id.to_string()], at, facts, area);
        }
        self.show_icons(true);
    }

    pub fn hide_icon(&mut self, id: &str) {
        if !self.kept.desktop_hidden.iter().any(|other| other == id) {
            self.kept.desktop_hidden.push(id.into());
            self.changed = true;
        }
    }

    pub fn on_desktop(&self, id: &str) -> bool {
        startable(id) && !self.kept.desktop_hidden.iter().any(|other| other == id)
    }

    pub fn show_icons(&mut self, shown: bool) {
        self.changed |= self.kept.desktop_icons_visible != shown;
        self.kept.desktop_icons_visible = shown;
    }

    /// Apps by name and then the files as Home lists them, from the upper left
    /// corner.
    pub fn arrange(&mut self, facts: &Facts, area: Area) {
        let apps = facts.apps.iter().filter(|app| self.on_desktop(&app.id));
        let mut apps: Vec<_> = apps.collect();
        apps.sort_by_cached_key(|app| in_order(&app.title));
        let apps = apps.into_iter().map(|app| app.id.clone());
        let things = desktop_things(facts).map(|thing| thing_entry(&thing.id));
        let entries: Vec<_> = apps.chain(things).collect();
        let mut taken = Vec::new();
        for (index, entry) in entries.into_iter().enumerate() {
            let spot = area.free_icon_place(&taken, index);
            taken.push(spot);
            self.put_icon(&entry, spot);
        }
    }

    // -- the Dock ------------------------------------------------------------

    pub fn pins<'a>(&'a self, facts: &'a Facts) -> Vec<&'a AppFact> {
        let mut known = BTreeSet::new();
        let pins = self.kept.taskbar.iter();
        pins.filter(|id| known.insert(id.as_str()))
            .filter_map(|id| app(facts, id).filter(|_| startable(id)))
            .collect()
    }

    pub fn pinned(&self, id: &str) -> bool {
        self.kept.taskbar.iter().any(|other| other == id)
    }

    /// Before the pin with this place among the ones that are shown.
    pub fn pin(&mut self, id: &str, at: usize, facts: &Facts) {
        if app(facts, id).is_none() || !startable(id) {
            return;
        }
        let shown: Vec<_> = self.pins(facts).iter().map(|app| app.id.clone()).collect();
        let next = shown.iter().filter(|other| *other != id).nth(at).cloned();
        let mut pins = self.kept.taskbar.clone();
        pins.retain(|other| other != id);
        let at = next.and_then(|next| pins.iter().position(|other| *other == next));
        pins.insert(at.unwrap_or(pins.len()), id.into());
        self.changed |= pins != self.kept.taskbar;
        self.kept.taskbar = pins;
    }

    pub fn unpin(&mut self, id: &str) {
        let before = self.kept.taskbar.len();
        self.kept.taskbar.retain(|other| other != id);
        self.changed |= before != self.kept.taskbar.len();
    }

    // -- the phone -----------------------------------------------------------

    pub fn phone_dock(&self, facts: &Facts) -> Vec<String> {
        let own = self.kept.home_dock.clone();
        let pins = || self.pins(facts).iter().map(|app| app.id.clone()).collect();
        let mut dock: Vec<String> = Vec::new();
        for id in own.unwrap_or_else(pins) {
            let here = app(facts, &id).is_some() && startable(&id);
            if id != ASSISTANT && here && !dock.contains(&id) {
                dock.push(id);
            }
        }
        dock.truncate(PHONE_DOCK);
        dock
    }

    /// The pages as the person made them. What no page has comes at the end of
    /// the last one, apps before things of the Library.
    pub fn phone_pages(&self, facts: &Facts, per_page: usize) -> Vec<Vec<String>> {
        let dock = self.phone_dock(facts);
        let mut left: Vec<&AppFact> = startable_apps(facts)
            .filter(|app| app.id != ASSISTANT && !dock.contains(&app.id))
            .collect();
        left.sort_by_key(|app| app.item);
        let mut left: Vec<String> = left.into_iter().map(|app| app.id.clone()).collect();
        let mut pages: Vec<Vec<String>> = Vec::new();
        for page in self.kept.home_pages.iter().flatten() {
            let mut found = Vec::new();
            for id in page {
                if let Some(at) = left.iter().position(|other| other == id) {
                    found.push(left.remove(at));
                }
            }
            if !found.is_empty() {
                pages.push(found);
            }
        }
        match pages.last_mut() {
            Some(last) => last.append(&mut left),
            None => pages.push(left),
        }
        // A page that is longer than this screen goes on on the next one.
        let size = per_page.max(1);
        let mut fitted: Vec<Vec<String>> = Vec::new();
        for page in pages {
            fitted.extend(page.chunks(size).map(<[String]>::to_vec));
        }
        if fitted.is_empty() {
            fitted.push(Vec::new());
        }
        fitted
    }

    /// Moves a tile. One page past the last one is a new page.
    pub fn move_tile(&mut self, id: &str, page: usize, at: usize, per_page: usize, facts: &Facts) {
        let size = per_page.max(1);
        let mut pages = self.phone_pages(facts, size);
        for page in &mut pages {
            page.retain(|other| other != id);
        }
        let to = page.min(pages.len());
        if to == pages.len() {
            pages.push(Vec::new());
        }
        let place = at.min(pages[to].len());
        pages[to].insert(place, id.into());
        let mut at = to;
        while at < pages.len() {
            while pages[at].len() > size {
                if at + 1 == pages.len() {
                    pages.push(Vec::new());
                }
                let last = pages[at].pop().expect("a page that is too long");
                pages[at + 1].insert(0, last);
            }
            at += 1;
        }
        pages.retain(|page| !page.is_empty());
        let mut dock = self.phone_dock(facts);
        dock.retain(|other| other != id);
        self.kept.home_dock = Some(dock);
        self.kept.home_pages = Some(pages);
        self.changed = true;
    }

    /// False when the Dock is full.
    pub fn move_to_phone_dock(
        &mut self,
        id: &str,
        at: usize,
        per_page: usize,
        facts: &Facts,
    ) -> bool {
        let mut dock = self.phone_dock(facts);
        dock.retain(|other| other != id);
        if dock.len() >= PHONE_DOCK {
            return false;
        }
        let mut pages = self.phone_pages(facts, per_page);
        for page in &mut pages {
            page.retain(|other| other != id);
        }
        pages.retain(|page| !page.is_empty());
        dock.insert(at.min(dock.len()), id.into());
        self.kept.home_dock = Some(dock);
        self.kept.home_pages = Some(pages);
        self.changed = true;
        true
    }
}
