//! Search: open windows, apps, files, people and settings, the best first.
//!
//! Files come from Home's own list, asked for by a wish. Everything else is
//! known here already. Messages are not searched: the last rows open Chat and
//! the Assistant with the words, and only Chat looks into chats.
use crate::desk::{Desk, Open, SEARCH};
use crate::letters::{fit, in_order, plain};
use crate::places::{desktop_things, startable, ASSISTANT};
use crate::scene::{button, rows, short, text, theirs};
use crate::windows::app_icon;
use elastos_home_desk::{
    AppFact, Asked, Cell, Field, Found, Icon, IconName, Panel, PanelKind, PlaceFact, PlaceKind,
    SettingsPage, Start, ThingKind, ThingUse, Want,
};

/// What a person wrote, as far as a search goes with it.
const MOST_WORDS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Group {
    Windows,
    Apps,
    Files,
    People,
    Settings,
    Chat,
    Ask,
}

impl Group {
    fn name(self) -> &'static str {
        match self {
            Self::Windows => say!("home-desk.open_now"),
            Self::Apps => say!("home-desk.apps"),
            Self::Files => say!("home-desk.files"),
            Self::People => say!("home-desk.people"),
            Self::Settings => say!("home-desk.settings"),
            Self::Chat => say!("home-desk.chat"),
            Self::Ask => say!("home-desk.ask"),
        }
    }

    fn most(self) -> usize {
        match self {
            Self::Files => 6,
            Self::Windows | Self::Settings => 4,
            _ => 5,
        }
    }

    /// These rows lead to a place that looks for itself.
    fn leads_away(self) -> bool {
        matches!(self, Self::Chat | Self::Ask)
    }
}

/// Something that a search found.
#[derive(Clone, Debug)]
pub(crate) struct Row {
    /// Its name in the scene. It stays the same when more is found.
    key: String,
    group: Group,
    title: String,
    detail: String,
    icon: Icon,
    fits: u8,
    opens: Opens,
}

#[derive(Clone, Debug)]
enum Opens {
    Window(String),
    App(String),
    Thing(String),
    Start(String, Start),
}

/// What the search knows beside the words.
#[derive(Default)]
pub(crate) struct Search {
    /// The last answer about the files, and the words it was for.
    files: Found,
    answered: bool,
    /// The row that the person chose. Later results leave it chosen.
    pub picked: Option<String>,
    /// Enter was pressed before there was anything to open.
    open_first: bool,
}

impl Desk {
    fn wanted(&self) -> &str {
        self.typed.trim()
    }

    /// Search was opened: Home looks at the folders now, before the first letter.
    pub(crate) fn begin_search(&mut self) {
        self.search = Search::default();
        self.ask_for_files();
    }

    /// The words are other ones. What was chosen belongs to the ones before.
    pub(crate) fn search_changed(&mut self) {
        self.search.picked = None;
        self.search.open_first = false;
        self.ask_for_files();
    }

    fn ask_for_files(&mut self) {
        if self.facts.as_ref().is_some_and(|facts| facts.finds) {
            let words = short(self.wanted(), MOST_WORDS);
            self.want(Want::Find(words));
        }
    }

    /// Home's answer. One for other words than those on the screen is late.
    pub(crate) fn on_found(&mut self, found: Found) {
        if self.open != Open::Search || found.text != short(self.wanted(), MOST_WORDS) {
            return;
        }
        self.search.files = found;
        self.search.answered = true;
        if self.search.open_first {
            self.press_chosen();
        }
    }

    /// Enter: the chosen row, or the first one when it is there.
    pub(crate) fn enter_in_search(&mut self) {
        if self.chosen_id().is_some() {
            self.press_chosen();
        } else {
            self.search.open_first = !self.wanted().is_empty();
        }
    }

    pub(crate) fn chosen_row(&self, rows: &[Row]) -> Option<usize> {
        let picked = self.search.picked.as_ref();
        let at = picked.and_then(|key| rows.iter().position(|row| row.key == *key));
        // Enter opens what was found. It leads to Chat or the Assistant only
        // when the person chose that row.
        at.or_else(|| {
            let first = rows.first()?;
            (!first.group.leads_away()).then_some(0)
        })
    }

    pub(crate) fn row_id(row: &Row) -> String {
        format!("found.{}", row.key)
    }

    /// Everything on this Home that a person may mean.
    pub(crate) fn found(&self) -> Vec<Row> {
        let Some(facts) = &self.facts else {
            return Vec::new();
        };
        let wanted = self.wanted();
        let recent = |id: &str| {
            let at = self.recent.iter().position(|other| other == id);
            at.unwrap_or(usize::MAX)
        };
        let app_row = |app: &AppFact| Row {
            key: format!("app:{}", app.id),
            group: if app.item { Group::Files } else { Group::Apps },
            title: theirs(&app.title),
            detail: if app.item {
                say!("home-desk.library_item")
            } else {
                say!("home-desk.app")
            }
            .into(),
            icon: app_icon(&app.id),
            fits: fit(&app.title, wanted, &app.about),
            opens: Opens::App(app.id.clone()),
        };
        let mut apps: Vec<_> = facts.apps.iter().filter(|app| startable(&app.id)).collect();
        apps.sort_by_cached_key(|app| (recent(&app.id), in_order(&app.title)));
        if wanted.is_empty() {
            let used = apps.into_iter().filter(|app| !app.item);
            let used = used.filter(|app| recent(&app.id) < usize::MAX);
            return used.take(5).map(app_row).collect();
        }

        let mut rows: Vec<Row> = Vec::new();
        let name = self.windows.home_name();
        let home_fit = fit(name, wanted, "").max(fit(say!("home-desk.this_home"), wanted, ""));
        let mut home_open = false;
        for window in self.windows.all().iter().rev() {
            home_open |= window.system_page;
            let title = self.windows.title(window);
            rows.push(Row {
                key: format!("window:{}", window.id),
                group: Group::Windows,
                fits: if window.system_page {
                    home_fit
                } else {
                    fit(&title, wanted, "")
                },
                title: theirs(&title),
                detail: say!("home-desk.switch_to_window").into(),
                icon: app_icon(&window.app),
                opens: Opens::Window(window.id.clone()),
            });
        }
        if !home_open && self.app_here("system") {
            rows.push(Row {
                key: "this-home".into(),
                group: Group::Settings,
                title: theirs(name),
                detail: say!("home-desk.about").into(),
                icon: app_icon("system"),
                fits: home_fit,
                opens: Opens::Start("system".into(), Start::Settings(SettingsPage::Home)),
            });
        }
        // An app that is open already has its row among the windows.
        let open: Vec<_> = self
            .windows
            .all()
            .iter()
            .filter(|w| !w.system_page)
            .map(|w| (&w.app, &w.title))
            .collect();
        let apps = apps
            .into_iter()
            .filter(|app| !open.contains(&(&app.id, &app.title)));
        rows.extend(apps.map(app_row));
        rows.extend(self.file_rows());
        for place in &facts.places {
            rows.extend(self.place_row(place, fit(&place.title, wanted, &place.words)));
        }
        rows.retain(|row| row.fits > 0);
        let mut rows = arranged(rows);
        self.add_ways_on(&mut rows);
        rows
    }

    fn place_row(&self, place: &PlaceFact, fits: u8) -> Option<Row> {
        self.app_here(&place.app).then(|| Row {
            key: place.id.clone(),
            group: match place.kind {
                PlaceKind::File | PlaceKind::Text => Group::Files,
                PlaceKind::Person => Group::People,
                PlaceKind::Setting | PlaceKind::HomeSetting => Group::Settings,
            },
            title: theirs(&place.title),
            detail: theirs(&place.detail),
            icon: place.icon.clone(),
            fits,
            opens: match place.start {
                0 => Opens::App(place.app.clone()),
                ticket if place.kind == PlaceKind::HomeSetting && place.app == "system" => {
                    Opens::Start(place.app.clone(), Start::Settings(SettingsPage::Page(ticket)))
                }
                ticket => Opens::Start(place.app.clone(), Start::Ticket(ticket)),
            },
        })
    }

    /// What Home found, and what lies on the desktop beside it.
    fn file_rows(&self) -> Vec<Row> {
        let wanted = self.wanted();
        let files = &self.search.files;
        // While the next answer is on its way, what still fits by name stays.
        let here = self.files_are_here();
        let mut rows: Vec<Row> = Vec::new();
        for file in &files.files {
            let by_name = fit(&file.title, wanted, &file.words);
            if by_name == 0 && !here {
                continue;
            }
            let least = if file.kind == PlaceKind::Text { 1 } else { 2 };
            rows.extend(self.place_row(file, by_name.max(least)));
        }
        let facts = self.facts.iter();
        for thing in facts.flat_map(desktop_things) {
            let key = format!("file:{}", thing.id);
            if rows.iter().any(|row| row.key == key) {
                continue;
            }
            let folder = thing.kind == ThingKind::Folder;
            rows.push(Row {
                key,
                group: Group::Files,
                fits: fit(&thing.name, wanted, &thing.about),
                title: theirs(&thing.name),
                detail: if folder {
                    say!("home-desk.folder_on_the_desktop")
                } else {
                    say!("home-desk.file_on_the_desktop")
                }
                .into(),
                icon: Icon::Named(if folder {
                    IconName::Folder
                } else {
                    IconName::File
                }),
                opens: Opens::Thing(thing.id.clone()),
            });
        }
        rows
    }

    /// The answer on the screen is the one for these words.
    fn files_are_here(&self) -> bool {
        self.search.answered && self.search.files.text == short(self.wanted(), MOST_WORDS)
    }

    /// The rows that look further: all files in Library, Chat, the Assistant.
    fn add_ways_on(&self, rows: &mut Vec<Row>) {
        let words = short(self.wanted(), MOST_WORDS);
        let (files, here) = (&self.search.files, self.files_are_here());
        let shown = files.files.len().min(Group::Files.most());
        let way = |key: &str, group, title: String, detail: &str, app: &str| Row {
            key: key.into(),
            group,
            title,
            detail: detail.into(),
            icon: app_icon(app),
            fits: 1,
            opens: Opens::Start(app.into(), Start::Words(words.clone())),
        };
        let words = theirs(&words);
        let more = here && (files.failed || files.total as usize > shown);
        if more && self.app_here("library") {
            let (title, detail) = if files.failed {
                (
                    format!(say!("home-desk.look_for_words_in_library"), words = words),
                    say!("home-desk.search_could_not_ask_for_your_files"),
                )
            } else {
                (
                    format!(
                        say!("home-desk.show_all_total_in_library"),
                        total = files.total
                    ),
                    "",
                )
            };
            let last = rows.iter().rposition(|row| row.group == Group::Files);
            let at = last.map_or(rows.len(), |at| at + 1);
            let row = way("more:files", Group::Files, title, detail, "library");
            rows.insert(at, row);
        }
        if self.app_here("chat-room") {
            let title = format!(
                say!("home-desk.look_for_words_in_your_messages"),
                words = words
            );
            let detail = say!("home-desk.opens_chat_only_chat_reads_your_chats");
            rows.push(way("ask:chat", Group::Chat, title, detail, "chat-room"));
        }
        if self.app_here(ASSISTANT) {
            let title = format!(
                say!("home-desk.ask_the_assistant_about_words"),
                words = words
            );
            let detail = say!("home-desk.puts_your_words_into_its_message_box");
            rows.push(way("ask:assistant", Group::Ask, title, detail, ASSISTANT));
        }
    }

    pub(crate) fn use_found(&mut self, key: &str) {
        let found = self.found().into_iter().find(|row| row.key == key);
        let Some(found) = found else { return };
        self.shut();
        match found.opens {
            Opens::Window(id) => self.show_window(&id),
            Opens::App(id) => self.open_app(&id, false),
            Opens::Thing(id) => self.use_thing(&id, ThingUse::Open, false),
            Opens::Start(app, start) => self.on_asked(Asked {
                app,
                title: String::new(),
                start,
                own_window: false,
            }),
        }
    }

    /// Something may still come: it says so, and never "No results" too early.
    fn search_note(&self, rows: &[Row]) -> Option<String> {
        if self.wanted().is_empty() {
            return None;
        }
        let finds = self.facts.as_ref().is_some_and(|facts| facts.finds);
        let waits = finds && !self.files_are_here();
        let reads = self.files_are_here() && self.search.files.reading;
        if rows.iter().all(|row| row.group.leads_away()) {
            return Some(if waits || reads {
                say!("home-desk.looking_in_your_files").into()
            } else {
                format!(
                    say!("home-desk.no_results_for_wanted"),
                    wanted = theirs(&short(self.wanted(), 80))
                )
            });
        }
        reads.then(|| say!("home-desk.home_is_still_reading_your_files_more_may").into())
    }

    pub(crate) fn search_panel(&self) -> Panel {
        let found = self.found();
        let chosen = self.chosen_row(&found);
        let note = self.search_note(&found);
        let nothing = found.iter().all(|row| row.group.leads_away());
        let mut parts = Vec::new();
        let words =
            |note: &Option<String>| note.as_ref().map(|note| rows("", vec![text(note, "")]));
        if nothing {
            parts.extend(words(&note));
        }
        let mut last = None;
        for (at, row) in found.into_iter().enumerate() {
            if last != Some(row.group) {
                last = Some(row.group);
                let name = if self.wanted().is_empty() {
                    say!("home-desk.used_last")
                } else {
                    row.group.name()
                };
                parts.push(rows(name, Vec::new()));
            }
            let cell = Cell {
                on: Some(at) == chosen,
                ..button(&Self::row_id(&row), &short(&row.title, 280))
            };
            if let Some(part) = parts.last_mut() {
                part.cells.push(Cell {
                    icon: Some(row.icon),
                    detail: row.detail,
                    ..cell
                });
            }
        }
        if !nothing {
            parts.extend(words(&note));
        }
        Panel {
            field: Some(Field {
                id: SEARCH.into(),
                label: say!("home-desk.search_files_people_and_settings").into(),
                text: self.typed.clone(),
            }),
            parts,
            chosen: self.chosen_id(),
            ..crate::panels::panel(
                PanelKind::Search,
                "search",
                say!("home-desk.search"),
                Some("bar.search"),
            )
        }
    }

    /// Whether an app of the list fits the words above it.
    pub(crate) fn fits_app(&self, app: &AppFact) -> bool {
        let more = format!("{} {}", app.about, app.id);
        let wanted = plain(self.wanted());
        fit(&app.title, &wanted, &more) > 0 || plain(&more).contains(wanted.trim())
    }
}

/// Groups by their best row, rows by how well they fit. Among equals the order
/// in which they came stays.
fn arranged(rows: Vec<Row>) -> Vec<Row> {
    let mut groups: Vec<(Group, Vec<Row>)> = Vec::new();
    for row in rows {
        match groups.iter_mut().find(|(group, _)| *group == row.group) {
            Some((_, rows)) => rows.push(row),
            None => groups.push((row.group, vec![row])),
        }
    }
    let better = |row: &Row| std::cmp::Reverse(row.fits);
    for (_, rows) in &mut groups {
        rows.sort_by_key(better);
    }
    groups.sort_by_key(|(group, rows)| (rows.first().map(better), *group as u8));
    let most = |(group, rows): (Group, Vec<Row>)| rows.into_iter().take(group.most());
    groups.into_iter().flat_map(most).collect()
}
