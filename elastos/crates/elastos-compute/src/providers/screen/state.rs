//! What Home keeps of one app's screen, and how each call changes it.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use elastos_common::worker_load::app::serde::Serialize;
use serde_json::json;

use super::*;

/// The rows Home holds of one list.
#[derive(Default)]
pub(super) struct KeptRows {
    pub version: u64,
    /// By place: the revision that brought the row, and the row.
    pub rows: BTreeMap<u32, (u64, Row)>,
    /// By key: the revision since which the row says what it says now, and a
    /// digest of that. A new version of the list keeps this, so a list that
    /// counts on costs nobody a press.
    pub meant: HashMap<String, (u64, u64)>,
    /// The middle of what the page asked for last. The rows farthest from it
    /// make room first.
    pub center: u32,
    /// The rows of the version before. They stand on the person's screen until
    /// the first ones of this version are here.
    pub before: Vec<Row>,
}

/// Done to rows that stand on the screen while the list has a new version whose
/// rows are not here yet.
pub(super) struct Held {
    pub what: Happening,
    /// The revision that they had in front of them.
    pub seen: u64,
    /// Each list, and its row as the person read it.
    pub saw: Vec<(String, Row)>,
    /// The sign-in in whose page they did it.
    pub page: Option<String>,
}

/// The text of an editor. The person and the app write to the same one.
#[derive(Default)]
pub(super) struct TextBuffer {
    /// Moves with every change of the text, whoever made it.
    pub revision: u64,
    pub text: String,
    pub marks: Vec<Mark>,
    /// The screen revision of the last write or mark, for every page.
    pub since: u64,
    pub select: Option<(u64, u32, u32)>,
    /// The latest changes, so that a person's words find their place in a text
    /// that the app changed at the same time.
    pub recent: VecDeque<Splice>,
    /// Ids of edits already applied, each with the revision it produced.
    pub edits: VecDeque<(String, u64)>,
    /// Where the count of the pages begins. An editor can have the name of one
    /// that is gone, and late words for that one belong nowhere in this one.
    pub begins: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Splice {
    pub revision: u64,
    pub from: u32,
    pub to: u32,
    pub len: u32,
}

const RECENT: usize = 64;

impl Splice {
    /// Where a place of the text before this change is after it.
    fn moved(self, place: u32) -> u32 {
        if place <= self.from {
            place
        } else if place >= self.to {
            // A place that is in no text stays outside every text.
            (place - (self.to - self.from)).saturating_add(self.len)
        } else {
            self.from + self.len
        }
    }
}

impl TextBuffer {
    /// Replaces the text between two places that were checked.
    pub fn splice(&mut self, from: u32, to: u32, text: &str) {
        self.text.replace_range(from as usize..to as usize, text);
        self.revision += 1;
        let splice = Splice {
            revision: self.revision,
            from,
            to,
            len: text.len() as u32,
        };
        if self.recent.len() == RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(splice);
        self.marks.retain_mut(|mark| {
            // A mark that the change cut into goes; the app marks it again.
            let clear = mark.to <= from || mark.from >= to;
            mark.from = splice.moved(mark.from);
            mark.to = splice.moved(mark.to);
            clear && mark.from < mark.to
        });
    }

    /// The revision by the count of the pages.
    pub fn for_pages(&self) -> u64 {
        self.begins + self.revision
    }

    /// Records an idempotent edit id after [`Self::splice`] succeeds.
    pub fn record_edit(&mut self, edit: String) {
        if self.edits.len() == RECENT {
            self.edits.pop_front();
        }
        self.edits.push_back((edit, self.revision));
    }

    /// The revision that an earlier edit with this id produced, if still known.
    pub fn applied_edit(&self, edit: &str) -> Option<u64> {
        self.edits
            .iter()
            .rev()
            .find(|(id, _)| id == edit)
            .map(|(_, revision)| *revision)
    }

    /// A place of the text at revision `seen`, in the text of now. `None` when
    /// that is too long ago.
    pub fn place_now(&self, seen: u64, mut place: u32) -> Option<u32> {
        if seen == self.revision {
            return Some(place);
        }
        let first = self.recent.front()?.revision;
        if seen > self.revision || seen + 1 < first {
            return None;
        }
        for splice in self.recent.iter().filter(|splice| splice.revision > seen) {
            place = splice.moved(place);
        }
        Some(place)
    }
}

pub(super) struct Window {
    pub spec: WindowSpec,
    pub elements: Vec<Element>,
    /// The base for app edits while the page shows input the app has yet to hear.
    pub before_input: Option<Vec<Element>>,
    /// The revision that brought each element as it is.
    pub since: HashMap<String, u64>,
    /// The revision since which each one says what it says now. An input that
    /// was made before that was made for something else.
    pub meant: Meant,
    /// The revision that last changed which elements there are, or the title.
    pub order: u64,
    pub rows: HashMap<String, KeptRows>,
    pub texts: HashMap<String, TextBuffer>,
    /// Behind all that the pages counted in editors that are gone.
    texts_end: u64,
    /// Which element gets the keyboard since when, and on which page: the one
    /// where the person did something last. Their other page keeps its own.
    pub focus: Option<(u64, String, Option<String>)>,
    /// How wide the person has it in front of them.
    pub shown: Option<WindowWidth>,
    /// The latest of what waits for the new rows of a list.
    pub held: Option<Held>,
}

impl Window {
    fn new(spec: WindowSpec, order: u64) -> Self {
        Self {
            spec,
            elements: Vec::new(),
            before_input: None,
            since: HashMap::new(),
            meant: Meant::default(),
            order,
            rows: HashMap::new(),
            texts: HashMap::new(),
            texts_end: 0,
            focus: None,
            shown: None,
            held: None,
        }
    }

    pub fn element(&self, id: &str) -> Option<&Element> {
        self.elements.iter().find(|element| element.id == id)
    }

    /// The app hears an input also when it has switched the control off since, and
    /// its own copy follows it. So a waiting input is asked about on this one.
    fn for_earlier_input(&self, elements: &[Element]) -> Self {
        let mut open = Self::new(self.spec.clone(), self.order);
        open.meant = self.meant.clone();
        open.elements = elements.iter().map(switched_on).collect();
        open
    }

    fn still_fits(&self, what: &Happening, seen: u64) -> bool {
        self.meant.fits(&self.elements, what, seen) && input::fits(self, what).is_ok()
    }

    pub fn list(&self, id: &str) -> Answered<&Rows> {
        match self.element(id).map(|element| &element.body) {
            Some(Body::Rows(rows)) => Ok(rows),
            _ => Err(Refused::not_found(format!("there is no list {id}"))),
        }
    }

    fn text(&mut self, id: &str) -> Answered<&mut TextBuffer> {
        let text = self.texts.get_mut(id);
        text.ok_or_else(|| Refused::not_found(format!("there is no editor {id}")))
    }
}

pub(super) struct OwnPicture {
    pub media_type: String,
    pub bytes: Vec<u8>,
    pub total: usize,
    pub since: u64,
}

impl OwnPicture {
    pub fn is_whole(&self) -> bool {
        self.bytes.len() == self.total
    }
}

/// A file of the person's Library that this app was handed.
pub(super) struct HeldFile {
    pub file: FileRef,
    pub resource: String,
    pub revision: Option<String>,
    /// The app opened it itself, with its right to Library. It ends with that.
    pub by_library: bool,
}

pub(super) struct Save {
    /// Where the person pressed for it.
    pub place: Pressed,
    pub file: NewFile,
    pub received: u64,
    pub moved: Instant,
    pub destination: Option<Destination>,
    /// Away while Home keeps the file.
    pub spool: Option<Box<dyn Spool>>,
}

#[derive(Default)]
pub(super) struct Task {
    pub result: Vec<u8>,
    pub ended: bool,
    /// Why it ended before its result was whole.
    pub failed: Option<Refused>,
    pub moved: Option<Instant>,
    pub running: Option<Running>,
}

/// The work of a task ends with its entry here.
pub(super) struct Running(pub tokio::task::AbortHandle);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) struct OpenedQuestion {
    pub shown: serde_json::Value,
    pub answer: tokio::sync::oneshot::Sender<Option<serde_json::Value>>,
    pub sign_in: Option<String>,
}

impl OpenedQuestion {
    /// Whether Home asked in the window of another sign-in than this one.
    pub fn is_elsewhere(&self, sign_in: &str) -> bool {
        self.sign_in.as_deref() != Some(sign_in)
    }
}

struct Press {
    number: u64,
    at: Instant,
    place: Pressed,
}

/// Where a person pressed: the window, and the sign-in in whose page.
#[derive(Clone, Default)]
pub(super) struct Pressed {
    pub window: u32,
    pub page: Option<String>,
}

/// Something the page does once: a copy, a question of place, an app to open.
struct Notice {
    window: u32,
    since: u64,
    what: serde_json::Value,
    /// The sign-in in whose page it is done, and in no other one: an app that
    /// the person opens on the phone does not open at the desk too. `None` is
    /// for every page.
    page: Option<String>,
    /// The sign-ins whose page has done one that is for every page.
    done: Vec<String>,
}

impl Notice {
    /// Whether the page of this window, in this sign-in, still has to do it. A
    /// page that comes only after another one did it has nothing to do.
    fn is_for(&self, window: u32, sign_in: Option<&str>, after: u64) -> bool {
        self.window == window
            && self.since > after
            && match (&self.page, sign_in) {
                (Some(page), Some(sign_in)) => page == sign_in,
                (None, Some(sign_in)) => {
                    let mut done = self.done.iter();
                    !done.any(|it| it == sign_in) && (after > 0 || self.done.is_empty())
                }
                (_, None) => true,
            }
    }

    /// The page has seen everything up to `after`. `false`: nobody else needs it.
    fn stays(&mut self, window: u32, sign_in: Option<&str>, after: u64) -> bool {
        if self.window != window || self.since > after {
            return true;
        }
        match (&self.page, sign_in) {
            (Some(page), Some(sign_in)) => page != sign_in,
            (None, Some(sign_in)) => {
                if !self.done.iter().any(|it| it == sign_in) {
                    self.done.push(sign_in.to_owned());
                }
                true
            }
            (_, None) => false,
        }
    }
}

pub(super) struct Inner {
    pub closed: bool,
    pub revision: u64,
    pub windows: BTreeMap<u32, Window>,
    next_window: u32,
    /// Each with the screen on which it was made.
    pub events: VecDeque<(u64, Event)>,
    presses: VecDeque<Press>,
    last_press: u64,
    numbers: u64,
    pub pictures: HashMap<String, OwnPicture>,
    pub uploads: HashMap<String, input::Uploaded>,
    pub files: HashMap<String, HeldFile>,
    pub saves: BTreeMap<u64, Save>,
    pub tasks: BTreeMap<u64, Task>,
    pub questions: BTreeMap<u64, OpenedQuestion>,
    questions_since: u64,
    notices: VecDeque<Notice>,
    /// The sign-in whose page says something at this moment.
    pub page: Option<String>,
    /// The one in whose page the person did something last.
    pub last_page: Option<String>,
    /// Tells Home that, once for all that a page says together.
    used_in: Box<dyn Fn(&str) + Send>,
    pub told: bool,
    badge: (u64, u32),
    calls: VecDeque<Instant>,
    pub open_calls: usize,
    pub lookers: usize,
    pub looked: Option<Instant>,
    /// The app has every event and asks for the next one.
    pub asks: bool,
    /// The person closed the first window.
    pub left: bool,
    /// The app received the close event and can now confirm it.
    pub close_confirmed: Option<bool>,
}

/// Parts come one after the other, and the last one ends at the whole.
pub(super) fn in_order(received: u64, whole: u64, from: u64, part: &[u8]) -> Answered {
    if from != received {
        return Err(Refused::invalid(format!(
            "Home expects the part from {received} on"
        )));
    }
    let len = part.len() as u64;
    if len == 0 || len > MAX_PART as u64 || received + len > whole {
        return Err(Refused::invalid(format!(
            "a part has 1 to {MAX_PART} bytes and stays inside the {whole} of the whole"
        )));
    }
    Ok(())
}

fn switched_on(element: &Element) -> Element {
    let mut it = element.clone();
    match &mut it.body {
        Body::Field(field) => field.enabled = true,
        Body::Toggle(toggle) => toggle.enabled = true,
        Body::Choice(choice) => choice.enabled = true,
        Body::Slider(slider) => slider.enabled = true,
        Body::Form(form) => form.enabled = true,
        _ => {}
    }
    it
}

fn digest_of(row: &Row) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    format!("{row:?}").hash(&mut hasher);
    hasher.finish()
}

fn file_of(element: &Element) -> Option<&str> {
    match &element.body {
        Body::Image(Image {
            source: Picture::File(grant),
            ..
        }) => Some(grant.as_str()),
        _ => None,
    }
}

/// The grants of files in the pictures of these elements.
pub(super) fn file_pictures(elements: &[Element]) -> impl Iterator<Item = &str> {
    elements.iter().filter_map(file_of)
}

pub(super) fn file_of_edit(edit: &Edit) -> Option<&str> {
    match edit {
        Edit::Put(element) | Edit::PutBefore(element, _) => file_of(element),
        Edit::Remove(_) => None,
    }
}

pub(super) fn files_of_rows(part: &RowsPart) -> impl Iterator<Item = &str> {
    part.rows.iter().filter_map(|row| match &row.picture {
        Some(Picture::File(grant)) => Some(grant.as_str()),
        _ => None,
    })
}

impl Inner {
    pub fn new(used_in: Box<dyn Fn(&str) + Send>) -> Self {
        let main = WindowSpec {
            title: String::new(),
            width: WindowWidth::Medium,
        };
        Self {
            closed: false,
            revision: 0,
            windows: BTreeMap::from([(0, Window::new(main, 0))]),
            next_window: 1,
            events: VecDeque::new(),
            presses: VecDeque::new(),
            last_press: 0,
            numbers: 0,
            pictures: HashMap::new(),
            uploads: HashMap::new(),
            files: HashMap::new(),
            saves: BTreeMap::new(),
            tasks: BTreeMap::new(),
            questions: BTreeMap::new(),
            questions_since: 0,
            notices: VecDeque::new(),
            page: None,
            last_page: None,
            used_in,
            told: false,
            badge: (0, 0),
            calls: VecDeque::new(),
            open_calls: 0,
            lookers: 0,
            looked: None,
            asks: false,
            left: false,
            close_confirmed: None,
        }
    }

    pub fn close(&mut self) {
        let (revision, lookers) = (self.revision, self.lookers);
        let used_in = std::mem::replace(&mut self.used_in, Box::new(|_| {}));
        *self = Self::new(used_in);
        self.closed = true;
        self.revision = revision + 1;
        // Each page that waits now hears that it is over, and goes by itself.
        self.lookers = lookers;
        self.windows.clear();
    }

    pub fn newer(&mut self) -> u64 {
        self.revision += 1;
        self.revision
    }

    pub fn next_number(&mut self) -> u64 {
        self.numbers += 1;
        self.numbers
    }

    pub fn window(&mut self, id: u32) -> Answered<&mut Window> {
        let window = self.windows.get_mut(&id);
        window.ok_or_else(|| Refused::not_found(format!("there is no window {id}")))
    }

    /// A picture of a file this app may read, or one Home holds for it.
    fn may_show<'a>(
        &self,
        mut grants: impl Iterator<Item = &'a str>,
        may: &HashSet<String>,
    ) -> Answered {
        match grants.find(|grant| !may.contains(*grant)) {
            Some(_) => Err(Refused::denied(
                "a picture names a file this app may not read",
            )),
            None => Ok(()),
        }
    }

    /// The whole screen of a window. What did not change keeps its revision,
    /// so the page hears only of what did.
    pub fn present(
        &mut self,
        id: u32,
        elements: Vec<Element>,
        may: &HashSet<String>,
    ) -> Answered<u64> {
        self.may_show(file_pictures(&elements), may)?;
        let mut elements = arranged(elements);
        let mut before_input = None;
        let newer = self.revision + 1;
        // A draw can answer an earlier input. Keep the values still waiting
        // for the app, only where the controls still mean the same thing.
        // Once delivered, an input may be corrected or cleared by the app.
        let mut waiting = self
            .events
            .iter()
            .filter(|(_, event)| event.window == id && changes_controls(&event.what))
            .peekable();
        if waiting.peek().is_some() {
            let window = self
                .windows
                .get(&id)
                .ok_or_else(|| Refused::not_found(format!("there is no window {id}")))?;
            let mut next = window.for_earlier_input(&elements);
            next.meant.renew(&window.elements, &elements, newer);
            let mut kept = elements.clone();
            for (seen, event) in waiting {
                let seen = (*seen).min(self.revision);
                if next.still_fits(&event.what, seen) {
                    follow_if_fits(&mut next.elements, &event.what);
                    follow_if_fits(&mut kept, &event.what);
                }
            }
            if kept != elements && check_screen(&kept).is_ok() {
                before_input = Some(std::mem::replace(&mut elements, kept));
            }
        }
        let window = self.window(id)?;
        window.before_input = before_input;
        let mut changed = false;
        let mut since = HashMap::with_capacity(elements.len());
        let known: HashMap<&str, &Element> = window
            .elements
            .iter()
            .map(|element| (element.id.as_str(), element))
            .collect();
        for element in &elements {
            let same = known.get(element.id.as_str()) == Some(&element);
            changed |= !same;
            let at = match same {
                true => window.since[&element.id],
                false => newer,
            };
            since.insert(element.id.clone(), at);
        }
        let ids = |list: &[Element]| -> Vec<(String, Option<String>)> {
            let each = list.iter();
            each.map(|it| (it.id.clone(), it.parent.clone())).collect()
        };
        let other_order = ids(&window.elements) != ids(&elements);
        let mut rows = std::mem::take(&mut window.rows);
        let mut texts = std::mem::take(&mut window.texts);
        for element in &elements {
            match &element.body {
                Body::Rows(list) => {
                    let mut kept = rows.remove(&element.id).unwrap_or_default();
                    if kept.version != list.version {
                        let before = match kept.rows.is_empty() {
                            true => kept.before,
                            false => kept.rows.into_values().map(|(_, row)| row).collect(),
                        };
                        kept = KeptRows {
                            version: list.version,
                            meant: kept.meant,
                            before,
                            ..KeptRows::default()
                        };
                    }
                    drop(kept.rows.split_off(&list.total));
                    if list.total == 0 {
                        kept.before.clear();
                    }
                    window.rows.insert(element.id.clone(), kept);
                }
                Body::Editor(_) => {
                    let begins = window.texts_end;
                    let text = texts.remove(&element.id);
                    let text = text.unwrap_or_else(|| TextBuffer {
                        begins,
                        // The pages hear where it begins.
                        since: if begins == 0 { 0 } else { newer },
                        ..TextBuffer::default()
                    });
                    window.texts.insert(element.id.clone(), text);
                }
                _ => {}
            }
        }
        for gone in texts.into_values() {
            window.texts_end = window.texts_end.max(gone.for_pages() + 1);
        }
        window.meant.renew(&window.elements, &elements, newer);
        window.elements = elements;
        window.since = since;
        if window
            .focus
            .as_ref()
            .is_some_and(|(_, id, _)| !window.elements.iter().any(|it| it.id == *id))
        {
            window.focus = None;
        }
        if other_order {
            window.order = newer;
        }
        if changed || other_order {
            self.revision = newer;
        }
        self.rows_are_gone(id);
        Ok(self.revision)
    }

    pub fn put_rows(&mut self, window: u32, part: RowsPart, may: &HashSet<String>) -> Answered {
        self.may_show(files_of_rows(&part), may)?;
        let newer = self.revision + 1;
        let number = window;
        let window = self.window(window)?;
        let list = window.list(&part.id)?;
        // The list has moved on; these rows belong to one that is gone.
        if list.version != part.version {
            return Ok(());
        }
        let end = u64::from(part.first) + part.rows.len() as u64;
        if end > u64::from(list.total) {
            return Err(Refused::invalid(format!(
                "the list {} has {} rows",
                part.id, list.total
            )));
        }
        if matches!(list.look, RowsLook::Table) {
            let columns = list.columns.len();
            if part.rows.iter().any(|row| row.cells.len() != columns) {
                return Err(Refused::invalid(
                    "a row of a table has one cell for each column",
                ));
            }
        }
        let kept = window.rows.get_mut(&part.id).expect("the rows of a list");
        // The same row at another place is the newer one.
        let keys: HashSet<&str> = part.rows.iter().map(|row| row.key.as_str()).collect();
        kept.rows
            .retain(|_, (_, row)| !keys.contains(row.key.as_str()));
        for (place, row) in (part.first..).zip(part.rows) {
            let says = digest_of(&row);
            let known = kept.meant.get(&row.key);
            if known.is_none_or(|(_, before)| *before != says) {
                kept.meant.insert(row.key.clone(), (newer, says));
            }
            kept.rows.insert(place, (newer, row));
        }
        while kept.rows.len() > MAX_KEPT_ROWS {
            let first = *kept.rows.keys().next().expect("a row");
            let last = *kept.rows.keys().next_back().expect("a row");
            let far = kept.center.abs_diff(first) > kept.center.abs_diff(last);
            kept.rows.remove(if far { &first } else { &last });
        }
        if kept.meant.len() > 2 * MAX_KEPT_ROWS {
            let here: HashSet<_> = kept.rows.values().map(|(_, row)| &row.key).collect();
            kept.meant.retain(|key, _| here.contains(key));
        }
        if !kept.rows.is_empty() {
            kept.before.clear();
        }
        self.revision = newer;
        self.new_rows_are_here(number);
        Ok(())
    }

    pub fn open_window(&mut self, spec: WindowSpec) -> Answered<u32> {
        if self.windows.len() >= MAX_WINDOWS {
            let why = format!("an app has at most {MAX_WINDOWS} windows");
            return Err(Refused::invalid(why));
        }
        let id = self.next_window;
        self.next_window += 1;
        let order = self.newer();
        self.windows.insert(id, Window::new(spec, order));
        Ok(id)
    }

    pub fn name_window(&mut self, id: u32, title: String) -> Answered {
        let newer = self.revision + 1;
        let window = self.window(id)?;
        if window.spec.title != title {
            window.spec.title = title;
            window.order = newer;
            self.revision = newer;
        }
        Ok(())
    }

    pub fn close_window(&mut self, id: u32) -> Answered {
        self.window(id)?;
        if id == 0 {
            // A reply to the desktop's close request must not ask it to close twice.
            if let Some(confirmed) = &mut self.close_confirmed {
                *confirmed = true;
                return Ok(());
            }
            // It is the desktop's, which closes it as on a press of the person.
            // The app hears `window-closed` then, and ends.
            // Every page that shows this window closes it.
            self.notice(&Pressed::default(), json!({ "close": true }));
            return Ok(());
        }
        self.windows.remove(&id);
        self.notices.retain(|notice| notice.window != id);
        self.newer();
        let mut again = Vec::new();
        // The chooser may already have been drawn in the closed window.
        // Reopen only saves that still need the person's page.
        for (number, save) in &mut self.saves {
            if save.place.window != id {
                continue;
            }
            save.place.window = 0;
            let file = &save.file;
            let kind = match file.target {
                Target::Library if save.destination.is_none() => "place",
                Target::Device if save.received == file.size => "download",
                _ => continue,
            };
            let what = json!({ (kind): {
                "save": number, "name": file.name, "media_type": file.media_type, "size": file.size,
            }});
            again.push((save.place.clone(), what));
        }
        for (place, what) in again {
            self.notice(&place, what);
        }
        Ok(())
    }

    pub fn focus(&mut self, window: u32, id: String) -> Answered {
        let newer = self.revision + 1;
        if self.window(window)?.element(&id).is_none() {
            return Err(Refused::not_found(format!("there is no element {id}")));
        }
        for it in self.windows.values_mut() {
            it.focus = None;
        }
        let page = self.last_page.clone();
        self.window(window)?.focus = Some((newer, id, page));
        self.revision = newer;
        Ok(())
    }

    pub fn read_text(&mut self, window: u32, id: &str, from: u32, max: u32) -> Answered<TextPart> {
        if max < 4 || max as usize > MAX_TEXT_PART {
            let why = format!("a part of a text has 4 to {MAX_TEXT_PART} bytes");
            return Err(Refused::invalid(why));
        }
        let buffer = self.window(window)?.text(id)?;
        let total = buffer.text.len();
        let start = (from as usize).min(total);
        if !buffer.text.is_char_boundary(start) {
            return Err(Refused::invalid("this place splits a character"));
        }
        let mut end = (start + max as usize).min(total);
        while !buffer.text.is_char_boundary(end) {
            end -= 1;
        }
        Ok(TextPart {
            revision: buffer.revision,
            total: total as u32,
            text: buffer.text[start..end].to_owned(),
        })
    }

    pub fn write_text(
        &mut self,
        window: u32,
        id: &str,
        seen: u64,
        from: u32,
        to: u32,
        text: &str,
    ) -> Answered<u64> {
        limits(check_words(text, MAX_TEXT_PART, "a part of a text"))?;
        let newer = self.revision + 1;
        let buffer = self.window(window)?.text(id)?;
        if seen != buffer.revision {
            return Err(Refused::conflict("the text has changed since you read it"));
        }
        limits(check_places(&buffer.text, from, to))?;
        room_for_text(buffer, from, to, text)?;
        buffer.splice(from, to, text);
        buffer.since = newer;
        let revision = buffer.revision;
        self.revision = newer;
        Ok(revision)
    }

    pub fn select_text(&mut self, window: u32, id: &str, from: u32, to: u32) -> Answered {
        let newer = self.revision + 1;
        let buffer = self.window(window)?.text(id)?;
        limits(check_places(&buffer.text, from, to))?;
        buffer.select = Some((newer, from, to));
        self.revision = newer;
        Ok(())
    }

    pub fn mark_text(&mut self, window: u32, id: &str, seen: u64, marks: Vec<Mark>) -> Answered {
        let newer = self.revision + 1;
        let buffer = self.window(window)?.text(id)?;
        if seen != buffer.revision {
            return Err(Refused::conflict("the text has changed since you read it"));
        }
        limits(check_marks(&marks, &buffer.text))?;
        buffer.marks = marks;
        buffer.since = newer;
        self.revision = newer;
        Ok(())
    }

    pub fn put_picture(
        &mut self,
        name: String,
        media_type: String,
        total: u32,
        from: u32,
        part: &[u8],
    ) -> Answered {
        limits(check_key(&name))?;
        if !PICTURE_TYPES.contains(&media_type.as_str()) {
            return Err(Refused::invalid(
                "a picture is a PNG, JPEG, WebP or GIF file",
            ));
        }
        let total = total as usize;
        if total == 0 || total > MAX_PICTURE {
            let why = format!("a picture has 1 to {MAX_PICTURE} bytes");
            return Err(Refused::invalid(why));
        }
        if from == 0 {
            let others = self.pictures.iter().filter(|(known, _)| **known != name);
            let (count, bytes) = others.fold((0, 0), |(count, bytes), (_, picture)| {
                (count + 1, bytes + picture.total)
            });
            if count >= MAX_PICTURES || bytes + total > MAX_PICTURES_BYTES {
                return Err(Refused::unavailable(format!(
                    "Home holds at most {MAX_PICTURES} pictures and {MAX_PICTURES_BYTES} bytes \
                     of them for an app; forget one"
                )));
            }
            let picture = OwnPicture {
                media_type: media_type.clone(),
                bytes: Vec::with_capacity(total),
                total,
                since: 0,
            };
            self.pictures.insert(name.clone(), picture);
        }
        let picture = self.pictures.get_mut(&name);
        let picture = picture
            .filter(|picture| picture.total == total && picture.media_type == media_type)
            .ok_or_else(|| Refused::invalid("Home expects this picture from its start"))?;
        in_order(
            picture.bytes.len() as u64,
            total as u64,
            u64::from(from),
            part,
        )?;
        picture.bytes.extend_from_slice(part);
        if picture.is_whole() {
            if let Err(why) = check_picture_bytes(&media_type, &picture.bytes) {
                self.pictures.remove(&name);
                return Err(Refused::invalid(why));
            }
            let newer = self.newer();
            self.pictures.get_mut(&name).expect("a picture").since = newer;
        }
        Ok(())
    }

    pub fn forget_picture(&mut self, name: &str) -> Answered {
        let known = self.pictures.remove(name);
        known
            .map(drop)
            .ok_or_else(|| Refused::not_found("there is no picture of this name"))
    }

    fn pictures_shown(&self) -> impl Iterator<Item = &Picture> {
        self.windows.values().flat_map(|window| {
            let images = window.elements.iter().filter_map(|it| match &it.body {
                Body::Image(image) => Some(&image.source),
                _ => None,
            });
            let rows = window.rows.values().flat_map(|kept| kept.rows.values());
            images.chain(rows.filter_map(|(_, row)| row.picture.as_ref()))
        })
    }

    pub fn shows_picture(&self, picture: &Picture) -> bool {
        self.pictures_shown().any(|shown| shown == picture)
    }

    /// Whether the app has this file by its right to Library: it opened it, or
    /// Home brought it here.
    pub fn is_of_library(&self, grant: &str) -> bool {
        self.files.get(grant).is_some_and(|it| it.by_library)
            || (self.uploads.get(grant)).is_some_and(|it| it.brought.is_some())
    }

    pub fn drop_library_pictures(&mut self) {
        let files = self.files.keys().chain(self.uploads.keys());
        let files = files.filter(|grant| self.is_of_library(grant));
        for grant in files.cloned().collect::<Vec<_>>() {
            self.drop_file_pictures(Some(&grant));
        }
    }

    /// Pictures of a file whose grant ended leave the screen: the page draws
    /// their place with their words and asks for no bytes.
    pub fn drop_file_pictures(&mut self, grant: Option<&str>) {
        let newer = self.revision + 1;
        let ends = |picture: &Picture| match picture {
            Picture::File(shown) => grant.is_none_or(|grant| grant == shown),
            _ => false,
        };
        let mut any = false;
        for window in self.windows.values_mut() {
            let base = window.before_input.iter_mut().flatten();
            for element in window.elements.iter_mut().chain(base) {
                if let Body::Image(image) = &mut element.body {
                    if ends(&image.source) {
                        image.source = Picture::Own(String::new());
                        window.since.insert(element.id.clone(), newer);
                        any = true;
                    }
                }
            }
            for kept in window.rows.values_mut() {
                for (since, row) in kept.rows.values_mut() {
                    if row.picture.as_ref().is_some_and(ends) {
                        row.picture = Some(Picture::Own(String::new()));
                        *since = newer;
                        any = true;
                    }
                }
            }
        }
        if any {
            self.revision = newer;
        }
    }

    pub fn surface(&self, window: u32, id: &str) -> Answered<Surface> {
        let window = self.windows.get(&window);
        match window.and_then(|it| it.element(id)).map(|it| &it.body) {
            Some(Body::Surface(surface)) => Ok(surface.clone()),
            _ => Err(Refused::not_found(format!("there is no surface {id}"))),
        }
    }

    pub fn surfaces(&self) -> HashSet<(u32, String)> {
        let windows = self.windows.iter();
        windows
            .flat_map(|(id, window)| {
                let surfaces = window
                    .elements
                    .iter()
                    .filter(|it| matches!(it.body, Body::Surface(_)));
                surfaces.map(|it| (*id, it.id.clone()))
            })
            .collect()
    }

    pub fn hold_file(&mut self, file: FileRef, resource: String, by_library: bool) {
        let held = HeldFile {
            file: file.clone(),
            resource,
            revision: None,
            by_library,
        };
        self.files.insert(file.grant, held);
    }

    /// Whether one more file of this size fits beside all that wait here. What
    /// Home brought has room of its own, and a packed folder that is larger
    /// than all of this goes alone.
    pub fn has_room_for(&self, size: u64) -> Answered {
        let uploads = self.uploads.values().filter(|it| it.brought.is_none());
        let uploads = uploads.map(|upload| upload.size);
        let saves = self.saves.values().map(|save| save.file.size);
        let held: u64 = uploads.chain(saves).sum();
        if held > 0 && held + size > MAX_HELD_FILES {
            return Err(Refused::unavailable(
                "this app holds 1 GiB of files already; close it and open it again",
            ));
        }
        Ok(())
    }

    pub fn read_task(&mut self, number: u64, from: u64, max: u32) -> Answered<Vec<u8>> {
        if max == 0 || max as usize > MAX_PART {
            let why = format!("a part of a result has 1 to {MAX_PART} bytes");
            return Err(Refused::invalid(why));
        }
        let gone = || Refused::not_found("this task has ended, and its result was read");
        let task = self.tasks.get(&number).ok_or_else(gone)?;
        let start = usize::try_from(from)
            .unwrap_or(usize::MAX)
            .min(task.result.len());
        let end = (start + max as usize).min(task.result.len());
        let part = task.result[start..end].to_vec();
        if part.is_empty() && task.ended {
            let task = self.tasks.remove(&number).unwrap_or_default();
            if let Some(why) = task.failed.filter(|_| task.result.is_empty()) {
                return Err(why);
            }
        }
        Ok(part)
    }

    /// The app can still read what came before, or why nothing came. Of what Home
    /// or the person said no to, it hears no more.
    pub fn task_failed(&mut self, number: u64, why: &Refused) {
        let Some(task) = self.tasks.get_mut(&number) else {
            return;
        };
        if why.why == Why::Denied {
            task.result.clear();
        }
        (task.ended, task.failed) = (true, Some(why.clone()));
    }

    /// An app that does not read the rest of a failed task gets its place back:
    /// the oldest one goes. Whether there was one.
    pub fn let_go_of_a_failed_task(&mut self) -> bool {
        let oldest = self.tasks.iter().find(|(_, task)| task.failed.is_some());
        let oldest = oldest.map(|(number, _)| *number);
        oldest.is_some_and(|number| self.tasks.remove(&number).is_some())
    }

    pub fn cancel_task(&mut self, number: u64) -> Answered {
        let running = self.tasks.get(&number).filter(|task| !task.ended);
        if running.is_none() {
            return Err(Refused::not_found("this task has ended"));
        }
        self.tasks.remove(&number);
        Ok(())
    }

    /// A call to a service, inside its limits.
    pub fn count_call(&mut self) -> Answered {
        let minute = Duration::from_secs(60);
        while self.calls.front().is_some_and(|at| at.elapsed() >= minute) {
            self.calls.pop_front();
        }
        if self.open_calls >= MAX_OPEN_CALLS {
            let why = format!("{MAX_OPEN_CALLS} calls are open already; wait for one");
            return Err(Refused::unavailable(why));
        }
        if self.calls.len() >= CALLS_PER_MINUTE {
            let first = self.calls.front().expect("a call").elapsed();
            let wait = minute.saturating_sub(first).as_secs() + 1;
            return Err(Refused::unavailable(format!(
                "at most {CALLS_PER_MINUTE} calls in a minute; ask again in {wait} seconds"
            )));
        }
        self.calls.push_back(Instant::now());
        self.open_calls += 1;
        Ok(())
    }

    pub fn put_question(
        &mut self,
        question: &Question,
        answer: tokio::sync::oneshot::Sender<Option<serde_json::Value>>,
    ) -> u64 {
        let number = self.next_number();
        let mut shown = json!(question);
        shown["number"] = number.into();
        let sign_in = question.sign_in.clone();
        let opened = OpenedQuestion {
            shown,
            answer,
            sign_in,
        };
        self.questions.insert(number, opened);
        self.questions_since = self.newer();
        number
    }

    pub fn end_question(&mut self, number: u64) {
        self.questions.remove(&number);
        self.questions_since = self.newer();
    }

    pub fn notice(&mut self, place: &Pressed, what: serde_json::Value) {
        let since = self.newer();
        // Each notice has a press or a save behind it, so these are few. A
        // page that is gone for long gets the latest.
        if self.notices.len() == 32 {
            self.notices.pop_front();
        }
        let window = if self.windows.contains_key(&place.window) {
            place.window
        } else {
            0
        };
        self.notices.push_back(Notice {
            window,
            since,
            what,
            page: place.page.clone(),
            done: Vec::new(),
        });
    }

    /// The person did this for something that says another thing now. Home does
    /// nothing with it, and says so in their page.
    pub fn came_late(&mut self, window: u32, page: Option<String>, what: &Happening) {
        if input::is_an_act(what) {
            self.notice(&Pressed { window, page }, json!({ "late": true }));
        }
    }

    pub fn set_badge(&mut self, count: u32) {
        if self.badge.1 != count {
            let newer = self.newer();
            self.badge = (newer, count);
        }
    }

    /// A press of the person, good for one thing.
    pub fn use_press(&mut self, number: u64) -> Answered<Pressed> {
        let limit = Duration::from_secs(PRESS_SECONDS);
        self.presses.retain(|press| press.at.elapsed() < limit);
        let found = self.presses.iter().position(|it| it.number == number);
        found
            .and_then(|at| self.presses.remove(at))
            .map(|press| press.place)
            .ok_or_else(|| Refused::denied(NEEDS_PRESS))
    }

    pub fn use_newest_press(&mut self) -> Answered<Pressed> {
        let newest = self.presses.back().map_or(0, |press| press.number);
        self.use_press(newest)
    }

    /// Whether Home's page asks for this screen, now or a moment ago.
    pub fn is_watched(&self) -> bool {
        !self.closed
            && (self.lookers > 0 || self.looked.is_some_and(|at| at.elapsed() < LOOKS_AGAIN))
    }

    /// A page draws this run from the start. When there was one before and none
    /// looks now, that one has gone, perhaps without a word, and what is new in
    /// Home did not reach the app since. So the app hears again that somebody
    /// looks.
    pub fn page_begins(&mut self) {
        if self.lookers == 0 && self.looked.is_some() {
            for window in self.windows.values_mut() {
                window.shown = None;
            }
        }
    }

    /// Whether one more thing a person does finds room.
    pub fn has_room_for_an_event(&self) -> bool {
        self.events.len() < MAX_WAITING_EVENTS
    }

    /// The newest event of a kind stands for the earlier ones.
    /// `seen` is the screen on which a person did it. What Home itself tells
    /// is about the present one.
    pub fn push(&mut self, window: u32, seen: Option<u64>, pressed: bool, what: Happening) {
        // Only what the app hears of counts: a press on an old screen does not.
        // Home knows it first, for the app can ask for something at once.
        if let Some(page) = &self.page {
            if !std::mem::replace(&mut self.told, true) {
                (self.used_in)(page);
            }
            self.last_page = Some(page.clone());
        }
        let press = pressed.then(|| {
            self.last_press += 1;
            let at = Instant::now();
            let number = self.last_press;
            let page = self.page.clone();
            let place = Pressed { window, page };
            self.presses.push_back(Press { number, at, place });
            number
        });
        let same =
            |(_, event): &(u64, Event)| event.window == window && replaces(&what, &event.what);
        let earlier = match &what {
            // Moves stand for each other only while nothing else came between.
            Happening::Pointer(..) | Happening::Pad(..) => self
                .events
                .back()
                .is_some_and(same)
                .then(|| self.events.len() - 1),
            _ => self.events.iter().position(same),
        };
        if let Some(earlier) = earlier {
            self.events.remove(earlier);
        }
        let event = Event {
            window,
            press,
            what,
        };
        self.events
            .push_back((seen.unwrap_or(self.revision), event));
    }

    /// How many events the app gets now. A press comes first or waits: only when the
    /// app has shown what came of those before it, Home knows whether it still means
    /// the same. The app has that rule too, and does nothing with one that came too
    /// late. So Home says it. Of a row that changed the app would not know, so
    /// that press ends here, and with it what it was good for.
    fn count_of_next(&mut self) -> usize {
        while let Some((seen, event)) = self.events.front() {
            let window = self.windows.get(&event.window);
            let row = window.is_none_or(|it| input::row_as_seen(it, *seen, &event.what));
            let fits = |it: &Window| it.meant.fits(&it.elements, &event.what, *seen);
            if !input::is_an_act(&event.what) || row && window.is_none_or(fits) {
                break;
            }
            let (window, number, what) = (event.window, event.press, event.what.clone());
            let press = self.presses.iter().position(|it| Some(it.number) == number);
            let page = press.map_or(&self.last_page, |at| &self.presses[at].place.page);
            self.came_late(window, page.clone(), &what);
            if row {
                break;
            }
            self.events.pop_front();
            press.and_then(|at| self.presses.remove(at));
        }
        let rest = self.events.iter().take(MAX_EVENTS).skip(1);
        let more = rest.take_while(|(_, event)| !input::is_an_act(&event.what));
        self.events.len().min(1 + more.count())
    }

    pub fn take_events(&mut self) -> Vec<(u64, Event)> {
        let count = self.count_of_next();
        // A press counts from when the app hears of it.
        let events: Vec<_> = self.events.drain(..count).collect();
        // The app follows delivered controls before computing its next edits.
        // A batch can leave later input for the same window waiting.
        for (&id, window) in &mut self.windows {
            let Some(mut delivered) = window.before_input.take() else {
                continue;
            };
            let control = |event: &Event| event.window == id && changes_controls(&event.what);
            if !self.events.iter().any(|(_, event)| control(event)) {
                continue;
            }
            let open = window.for_earlier_input(&window.elements);
            for (seen, event) in &events {
                if control(event) && open.still_fits(&event.what, *seen) {
                    follow_if_fits(&mut delivered, &event.what);
                }
            }
            window.before_input = Some(delivered);
        }
        // A close and a reopen can arrive in the same batch. Consume the
        // reply to that close even when the window is already visible again.
        if events
            .iter()
            .any(|(_, event)| event.window == 0 && matches!(event.what, Happening::WindowClosed))
        {
            self.close_confirmed = Some(false);
        } else if !self.left {
            self.close_confirmed = None;
        }
        for press in &mut self.presses {
            if events
                .iter()
                .any(|(_, event)| event.press == Some(press.number))
            {
                press.at = Instant::now();
            }
        }
        events
    }

    /// The app has dealt with everything it was told.
    pub fn is_settled(&self) -> bool {
        self.asks && self.events.is_empty()
    }

    /// What changed since `after`, as Home's page reads it.
    pub fn view(&mut self, window: u32, after: u64, sign_in: Option<&str>) -> serde_json::Value {
        // Only this page has handled its notices through `after`.
        self.notices
            .retain_mut(|notice| notice.stays(window, sign_in, after));
        let windows: Vec<_> = self
            .windows
            .iter()
            .map(|(id, window)| view_window(*id, window, after, sign_in))
            .collect();
        let notices: Vec<_> = self
            .notices
            .iter()
            .filter(|notice| notice.is_for(window, sign_in, after))
            .map(|notice| &notice.what)
            .collect();
        let pictures: Vec<_> = self
            .pictures
            .iter()
            .filter(|(_, picture)| picture.is_whole() && picture.since > after)
            .map(|(name, _)| name)
            .collect();
        let mut view = json!({
            "revision": self.revision,
            "windows": windows,
            "notices": notices,
            "pictures": pictures,
        });
        if self.questions_since > after {
            let shown: Vec<_> = self.questions.values().map(|it| &it.shown).collect();
            view["questions"] = json!(shown);
        }
        if self.badge.0 > after {
            view["badge"] = self.badge.1.into();
        }
        view
    }
}

/// A text has room for this change, whoever makes it.
pub(super) fn room_for_text(buffer: &TextBuffer, from: u32, to: u32, text: &str) -> Answered {
    if buffer.text.len() - (to - from) as usize + text.len() > MAX_TEXT {
        let why = format!("a text has at most {MAX_TEXT} bytes");
        return Err(Refused::invalid(why));
    }
    Ok(())
}

fn replaces(new: &Happening, old: &Happening) -> bool {
    use Happening as H;
    match (new, old) {
        (H::Pointer(a, new), H::Pointer(b, old)) => {
            let moves = |it: &Pointer| matches!(it.kind, PointerKind::Move);
            a == b && moves(new) && moves(old) && new.buttons == old.buttons
        }
        (H::Pad(a, new), H::Pad(b, old)) => a == b && new.buttons == old.buttons,
        (H::RowsWanted(a, ..), H::RowsWanted(b, ..))
        | (H::Edited(a, _), H::Edited(b, _))
        | (H::Slid(a, _), H::Slid(b, _))
        | (H::Selected(a, ..), H::Selected(b, ..)) => a == b,
        (H::Moved(a, ..), H::Moved(b, ..)) => a == b,
        (H::ServiceChanged(a), H::ServiceChanged(b)) => a == b,
        _ => false,
    }
}

fn view_window(id: u32, window: &Window, after: u64, sign_in: Option<&str>) -> serde_json::Value {
    #[derive(Serialize)]
    #[serde(crate = "elastos_common::worker_load::app::serde")]
    struct Text<'a> {
        id: &'a str,
        /// Another number: another editor, also when the name is the same.
        begins: u64,
        revision: u64,
        text: &'a str,
        marks: &'a [Mark],
        #[serde(skip_serializing_if = "Option::is_none")]
        select: Option<(u32, u32)>,
    }
    let mut view = json!({ "id": id, "shown": window.shown.is_some() });
    if window.order > after || after == 0 {
        view["title"] = json!(window.spec.title);
        view["width"] = json!(window.spec.width);
        let order: Vec<_> = window.elements.iter().map(|it| &it.id).collect();
        view["order"] = json!(order);
    }
    let changed: Vec<_> = window
        .elements
        .iter()
        .filter(|element| window.since[&element.id] > after)
        .collect();
    view["elements"] = json!(changed);
    let mut lists = serde_json::Map::new();
    for (id, kept) in &window.rows {
        let rows = kept.rows.iter().filter(|(_, (since, _))| *since > after);
        let rows: Vec<_> = rows.map(|(place, (_, row))| (place, row)).collect();
        if !rows.is_empty() {
            let list = json!({ "version": kept.version, "rows": rows });
            lists.insert(id.clone(), list);
        }
    }
    view["rows"] = lists.into();
    let texts: Vec<_> = window
        .texts
        .iter()
        .filter_map(|(id, buffer)| {
            let select = buffer.select.filter(|(since, ..)| *since > after);
            (buffer.since > after || select.is_some() || after == 0).then(|| Text {
                id,
                begins: buffer.begins,
                revision: buffer.for_pages(),
                text: &buffer.text,
                marks: &buffer.marks,
                select: select.map(|(_, from, to)| (from, to)),
            })
        })
        .collect();
    view["texts"] = json!(texts);
    if let Some((since, id, page)) = &window.focus {
        let here = page.is_none() || sign_in.is_none() || page.as_deref() == sign_in;
        if *since > after && here {
            view["focus"] = json!(id);
        }
    }
    view
}

/// A call of the app that has no answer yet.
pub(super) struct OpenCall<'a>(pub &'a AppScreen);

impl Drop for OpenCall<'_> {
    fn drop(&mut self) {
        let mut inner = self.0.inner();
        inner.open_calls = inner.open_calls.saturating_sub(1);
    }
}

/// A question that nobody waits for any more leaves the page.
pub(super) struct OpenQuestion<'a>(pub &'a AppScreen, pub u64);

impl Drop for OpenQuestion<'_> {
    fn drop(&mut self) {
        let _ = self.0.show(|inner| {
            inner.end_question(self.1);
            Ok(())
        });
    }
}
