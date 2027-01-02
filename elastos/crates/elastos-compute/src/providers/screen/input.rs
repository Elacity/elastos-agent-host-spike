//! What a person does on the screen, as Home's page reports it. Each input is
//! held against what the screen says now: a page may be a moment behind.

use std::collections::HashSet;

use elastos_common::worker_load::app::serde::Deserialize;

use super::state::room_for_text;
use super::*;

/// One thing Home's page says.
#[derive(Clone, Debug, Deserialize)]
#[serde(
    crate = "elastos_common::worker_load::app::serde",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum PageSays {
    /// Something of the list in the contract. `seen` is the revision that the
    /// page had drawn when the person did it. A page that does not say so had
    /// nothing in front of them.
    Did {
        window: u32,
        #[serde(default)]
        seen: u64,
        what: Happening,
    },
    /// An unanswered typing report, with the original screen revision.
    Repeat {
        window: u32,
        seen: u64,
        what: Happening,
    },
    /// The person wrote in an editor: this text between two places of the
    /// revision that their page had.
    Wrote {
        window: u32,
        id: String,
        seen: u64,
        from: u32,
        to: u32,
        text: String,
        #[serde(default)]
        edit: Option<String>,
    },
    /// One of Home's services has something new. The page heard it from Home.
    Changed { service: Service },
}

impl PageSays {
    /// The person closed the first window: they are done with this run.
    pub fn leaves(&self) -> bool {
        let what = Happening::WindowClosed;
        matches!(self, Self::Did { window: 0, what: said, .. } if *said == what)
    }

    /// The person did this on purpose, so they are in this window. A window
    /// tells more than that: which rows it needs, where a pointer passes by, and
    /// what is selected after a text has changed.
    pub fn is_by_the_person(&self) -> bool {
        use Happening::*;
        match self {
            Self::Wrote { .. } | Self::Repeat { .. } => true,
            Self::Changed { .. } => false,
            Self::Did { what, .. } => {
                matches!(
                    what,
                    Pressed(..)
                        | RowPressed(..)
                        | RowOpened(..)
                        | RowsChosen(..)
                        | RowUnfolded(..)
                        | Sorted(..)
                        | Toggled(..)
                        | Chosen(..)
                        | Typed(..)
                        | Slid(..)
                        | FormSent(..)
                        | PageShown(..)
                        | Confirmed(..)
                        | Left(..)
                        | DroppedOn(..)
                        | Key(..)
                ) || matches!(what, Pointer(_, it) if it.kind == PointerKind::Down)
            }
        }
    }
}

/// A file on its way from the person's device.
#[derive(Clone, Debug, Deserialize)]
#[serde(crate = "elastos_common::worker_load::app::serde", deny_unknown_fields)]
pub struct Upload {
    pub window: u32,
    /// The file button, or what the file was dropped on.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub media_type: String,
    pub size: u64,
}

pub(super) struct Uploaded {
    pub file: FileRef,
    pub size: u64,
    pub received: u64,
    /// Away while Home keeps the file in Library.
    pub spool: Option<Box<dyn Spool>>,
    /// The app was told of it.
    pub given: bool,
    /// Home brought it here for the app: it is in no folder, or too large to
    /// be read there in parts.
    pub brought: Option<Brought>,
}

pub(super) struct Brought {
    /// The app has read it to its end.
    pub whole: bool,
    pub read_at: Instant,
}

const GONE: &str = "this is no longer on the screen";
const OFF: &str = "this cannot be used now";
const CHANGED: &str = "this has changed since you saw it";

fn gone() -> Refused {
    Refused::conflict(GONE)
}

fn off() -> Refused {
    Refused::conflict(OFF)
}

fn changed() -> Refused {
    Refused::conflict(CHANGED)
}

/// Whether this row still says what the person saw. An app is not told when it
/// says something else, so a press on such a row never goes to it.
pub(super) fn row_as_seen(window: &state::Window, seen: u64, what: &Happening) -> bool {
    let row = match what {
        Happening::RowPressed(id, key, _) | Happening::RowOpened(id, key) => {
            window.rows.get(id).and_then(|rows| rows.meant.get(key))
        }
        _ => None,
    };
    row.is_none_or(|(since, _)| *since <= seen)
}

/// Whether the person had in front of them what stands there now.
fn as_seen(window: &state::Window, seen: u64, what: &Happening) -> Answered {
    let fits = row_as_seen(window, seen, what) && window.meant.fits(&window.elements, what, seen);
    fits.then_some(()).ok_or_else(changed)
}

/// What a person presses, sends or switches. When it came too late they hear it
/// from Home. What they write, choose in a list or move past is not one of these.
pub(super) fn is_an_act(what: &Happening) -> bool {
    use Happening::*;
    matches!(
        what,
        Pressed(..)
            | RowPressed(..)
            | RowOpened(..)
            | FormSent(..)
            | Toggled(..)
            | Chosen(..)
            | DroppedOn(..)
            | Confirmed(..)
    )
}

/// Not something a page may say.
fn not_said() -> Refused {
    Refused::invalid("Home does not take this from its page")
}

/// A start value for another app: one JSON object of at most 4 KiB.
pub(super) fn start_value(bytes: &[u8]) -> Answered<serde_json::Value> {
    if bytes.len() > MAX_START {
        let why = format!("a start value has at most {MAX_START} bytes");
        return Err(Refused::invalid(why));
    }
    json_object(bytes)
}

pub(super) fn check_params(bytes: &[u8]) -> Answered {
    if bytes.len() > MAX_PARAMS {
        let why = format!("a call takes at most {MAX_PARAMS} bytes");
        return Err(Refused::invalid(why));
    }
    json_object(bytes).map(drop)
}

fn json_object(bytes: &[u8]) -> Answered<serde_json::Value> {
    if bytes.is_empty() {
        return Ok(serde_json::json!({}));
    }
    let deep = crate::providers::bus2_stream::PROVIDER_JSON_DEPTH;
    crate::providers::bus2_stream::reject_guest_json_with(bytes, deep, true)
        .map_err(|why| Refused::invalid(format!("this is no JSON object: {why}")))?;
    serde_json::from_slice(bytes)
        .ok()
        .filter(serde_json::Value::is_object)
        .ok_or_else(|| Refused::invalid("this is no JSON object"))
}

/// An item of this menu or of the ones below it, if it can be chosen.
fn menu_item<'a>(window: &'a state::Window, menu: &str, id: &str) -> Option<&'a MenuItem> {
    let items = |menu: &str| match window.element(menu).map(|it| &it.body) {
        Some(Body::Menu(menu)) => menu.items.as_slice(),
        _ => &[],
    };
    items(menu)
        .iter()
        .flat_map(|item| {
            let below = item.menu.as_deref().filter(|_| item.enabled);
            std::iter::once(item).chain(below.map_or(&[][..], items))
        })
        .find(|item| item.id == id && item.enabled && item.menu.is_none())
}

fn kept_row<'a>(window: &'a state::Window, id: &str, key: &str) -> Answered<(&'a Rows, &'a Row)> {
    let list = window.element(id).ok_or_else(gone)?;
    let Body::Rows(list) = &list.body else {
        return Err(gone());
    };
    let rows = window.rows.get(id).ok_or_else(gone)?;
    let row = rows.rows.values().find(|(_, row)| row.key == key);
    let (_, row) = row.ok_or_else(gone)?;
    row.enabled.then_some((list, row)).ok_or_else(off)
}

/// The rows that this is done to, when they stand on the person's screen and
/// the new version of their list has not brought its rows yet.
fn waits_for_rows(window: &state::Window, what: &Happening) -> Option<Vec<(String, Row)>> {
    let done_to: Vec<(&String, &String)> = match what {
        Happening::RowPressed(id, key, _)
        | Happening::RowOpened(id, key)
        | Happening::RowUnfolded(id, key, _) => vec![(id, key)],
        Happening::DroppedOn(id, row, Dropped::Rows(from, keys)) => {
            let onto = row.iter().map(|row| (id, row));
            keys.iter().map(|key| (from, key)).chain(onto).collect()
        }
        _ => return None,
    };
    let mut saw = Vec::new();
    for (id, key) in done_to {
        if kept_row(window, id, key).is_ok() {
            continue;
        }
        let mut before = window.rows.get(id)?.before.iter();
        let row = before.find(|row| row.key == *key && row.enabled)?;
        saw.push((id.clone(), row.clone()));
    }
    (!saw.is_empty()).then_some(saw)
}

fn value_fits(body: &Body, value: &Value) -> Answered {
    let on = || control_enabled(body).then_some(()).ok_or_else(off);
    match (body, value) {
        (Body::Field(field), Value::Text(text)) => {
            on()?;
            limits(check_field_value(field, text))
        }
        (Body::Toggle(_), Value::On(_)) => on(),
        (Body::Choice(choice), Value::Chosen(keys)) => {
            on()?;
            let one = choice.many || keys.len() == 1;
            let known = |key: &String| choice.options.iter().any(|option| option.key == *key);
            let once: HashSet<_> = keys.iter().collect();
            (one && once.len() == keys.len() && keys.iter().all(known))
                .then_some(())
                .ok_or_else(gone)
        }
        (Body::Slider(slider), Value::Number(number)) => {
            on()?;
            let inside = (slider.least..=slider.most).contains(number);
            let step = (number - slider.least) % slider.step == 0 || *number == slider.most;
            (inside && step)
                .then_some(())
                .ok_or_else(|| Refused::invalid("the slider has no such value"))
        }
        _ => Err(gone()),
    }
}

/// Whether the screen has a place for this, and whether it counts as a press.
pub(super) fn fits(window: &state::Window, what: &Happening) -> Answered<bool> {
    let body = |id: &str| window.element(id).map(|it| &it.body).ok_or_else(gone);
    let yes = |yes: bool, press: bool| yes.then_some(press).ok_or_else(off);
    let input = |id: &str, wanted: Inputs| match body(id)? {
        Body::Surface(surface) if surface.inputs.0 & wanted.0 != 0 => Ok(surface),
        _ => Err(gone()),
    };
    match what {
        Happening::Pressed(id) => match window.element(id).map(|it| &it.body) {
            Some(Body::Button(button)) => yes(button.enabled && button.menu.is_none(), true),
            Some(_) => Err(gone()),
            None => {
                let mut menus = window.elements.iter().filter_map(|it| match &it.body {
                    Body::Button(button) if button.enabled => button.menu.as_deref(),
                    _ => None,
                });
                let found = menus.any(|menu| menu_item(window, menu, id).is_some());
                found.then_some(true).ok_or_else(gone)
            }
        },
        Happening::RowPressed(id, key, item) => {
            let (list, row) = kept_row(window, id, key)?;
            let button = row.buttons.iter().any(|button| button.id == *item);
            let menu = list.menu.as_deref();
            let chosen = menu.is_some_and(|menu| menu_item(window, menu, item).is_some());
            (button || chosen).then_some(true).ok_or_else(gone)
        }
        Happening::RowOpened(id, key) => yes(kept_row(window, id, key)?.0.opens, true),
        Happening::RowUnfolded(id, key, _) => {
            yes(kept_row(window, id, key)?.1.unfolded.is_some(), false)
        }
        Happening::RowsChosen(id, keys) => {
            let list = window.list(id).map_err(|_| gone())?;
            let most = match list.choose {
                Choose::None => return Err(gone()),
                Choose::One => 1,
                Choose::Many => MAX_CHOSEN,
            };
            if keys.len() > most {
                let why = format!("this list has at most {most} chosen rows");
                return Err(Refused::invalid(why));
            }
            keys.iter().try_for_each(|key| limits(check_key(key)))?;
            let once: HashSet<_> = keys.iter().collect();
            yes(once.len() == keys.len(), false)
        }
        Happening::Sorted(id, column, _) => {
            let list = window.list(id).map_err(|_| gone())?;
            let sorts = |known: &Column| known.key == *column && known.sorts;
            yes(list.columns.iter().any(sorts), false)
        }
        Happening::Toggled(id, on) => value_fits(body(id)?, &Value::On(*on)).map(|()| false),
        Happening::Chosen(id, keys) => {
            value_fits(body(id)?, &Value::Chosen(keys.clone())).map(|()| false)
        }
        Happening::Typed(id, text) => {
            value_fits(body(id)?, &Value::Text(text.clone())).map(|()| false)
        }
        Happening::Slid(id, number) => {
            value_fits(body(id)?, &Value::Number(*number)).map(|()| false)
        }
        Happening::FormSent(id, values) => form_fits(window, id, values).map(|()| true),
        Happening::PageShown(id, page) => {
            let Body::Tabs(_) = body(id)? else {
                return Err(gone());
            };
            let page = window.element(page).ok_or_else(gone)?;
            (page.parent.as_ref() == Some(id))
                .then_some(false)
                .ok_or_else(gone)
        }
        Happening::Confirmed(id) => match body(id)? {
            Body::Dialog(dialog) => yes(dialog.enabled && !dialog.confirm.is_empty(), true),
            _ => Err(gone()),
        },
        Happening::Left(id) => match body(id)? {
            Body::Dialog(_) | Body::Split(_) => Ok(false),
            Body::Progress(progress) => yes(progress.cancel, false),
            _ => Err(gone()),
        },
        Happening::Selected(id, from, to) => {
            let text = window.texts.get(id).ok_or_else(gone)?;
            check_places(&text.text, *from, *to).map_err(|_| gone())?;
            Ok(false)
        }
        Happening::DroppedOn(id, row, Dropped::Rows(from, keys)) => {
            accepts(window, id, row.as_deref(), Drops::ROWS)?;
            for key in keys {
                if !kept_row(window, from, key)?.0.drags {
                    return Err(off());
                }
            }
            yes(!keys.is_empty() && keys.len() <= MAX_CHOSEN, true)
        }
        Happening::Key(id, key) => {
            input(id, Inputs::KEYS | Inputs::TEXT)?;
            limits(check_words(&key.code, MAX_ID, "a key"))?;
            limits(check_words(&key.text, MAX_NOTE, "the text of a key"))?;
            Ok(false)
        }
        Happening::Pointer(id, pointer) => {
            let surface = input(id, Inputs::POINTER)?;
            yes(
                pointer.x < surface.width && pointer.y < surface.height,
                false,
            )
        }
        Happening::Pad(id, _) => input(id, Inputs::PAD).map(|_| false),
        Happening::SurfaceActive(id, _) => match body(id)? {
            Body::Surface(_) => Ok(false),
            _ => Err(gone()),
        },
        Happening::WindowShown(_) | Happening::WindowHidden | Happening::WindowClosed => Ok(false),
        // Handled where they arise, or Home's own words.
        Happening::RowsWanted(..)
        | Happening::DroppedOn(..)
        | Happening::Edited(..)
        | Happening::FilesChosen(..)
        | Happening::FilesRefused(..)
        | Happening::Moved(..)
        | Happening::Ended(..)
        | Happening::ServiceChanged(_) => Err(not_said()),
    }
}

/// Whether something may be dropped here: on an element, or on one of its rows.
fn accepts(window: &state::Window, id: &str, row: Option<&str>, what: Drops) -> Answered {
    let takes = match window.element(id).map(|it| &it.body) {
        Some(Body::Group(group)) if row.is_none() => group.accepts,
        Some(Body::Rows(list)) => {
            if let Some(row) = row {
                kept_row(window, id, row)?;
            }
            list.accepts
        }
        _ => return Err(gone()),
    };
    takes.has(what).then_some(()).ok_or_else(off)
}

fn form_fits(window: &state::Window, id: &str, values: &[FormValue]) -> Answered {
    let Some(body @ Body::Form(_)) = window.element(id).map(|it| &it.body) else {
        return Err(gone());
    };
    if !control_enabled(body) {
        return Err(off());
    }
    let mut seen = HashSet::new();
    for sent in values {
        let mut at = window.element(&sent.id).ok_or_else(gone)?;
        value_fits(&at.body, &sent.value)?;
        if let (Body::Field(field), Value::Text(text)) = (&at.body, &sent.value) {
            if field.required && text.trim().is_empty() {
                let why = format!("{} is empty", field.label);
                return Err(Refused::invalid(why));
            }
        }
        while at.id != *id {
            let parent = at.parent.as_deref().ok_or_else(gone)?;
            at = window.element(parent).ok_or_else(gone)?;
        }
        if !seen.insert(&sent.id) {
            return Err(gone());
        }
    }
    Ok(())
}

/// `image/*`, `image/png` or `.png`.
fn is_accepted(kinds: &[String], file: &FileRef) -> bool {
    let name = file.name.to_lowercase();
    kinds.is_empty()
        || kinds.iter().any(|kind| {
            let kind = kind.to_lowercase();
            if kind.starts_with('.') {
                return name.ends_with(&kind);
            }
            match kind.strip_suffix('*') {
                Some(group) => file.media_type.starts_with(group),
                None => file.media_type == kind,
            }
        })
}

impl AppScreen {
    /// The same as `hear`, from the page of this sign-in. What the app does for a
    /// press in it is done there.
    pub fn hear_in(&self, sign_in: &str, says: Vec<PageSays>) -> Vec<Answered<serde_json::Value>> {
        let _one_page = self.one_page.lock().expect("one page at a time");
        self.inner().told = false;
        let answers = says.into_iter().map(|said| {
            // What the window tells by itself, between two acts, is not theirs.
            let page = said.is_by_the_person().then(|| sign_in.to_owned());
            self.inner().page = page;
            let answer = self.hear_one(said);
            self.inner().page = None;
            answer
        });
        let answers = answers.collect();
        self.was_heard();
        answers
    }

    /// A press is of one page, also when the person's other one says something at
    /// the same moment.
    pub fn in_page<T>(&self, sign_in: &str, does: impl FnOnce() -> T) -> T {
        let _one_page = self.one_page.lock().expect("one page at a time");
        {
            let mut inner = self.inner();
            inner.page = Some(sign_in.to_owned());
            inner.told = false;
        }
        let done = does();
        self.inner().page = None;
        done
    }

    /// What a person did, in order. Each has its own answer: one that came too
    /// late does not hold up the next.
    pub fn hear(&self, says: Vec<PageSays>) -> Vec<Answered<serde_json::Value>> {
        let answers = says.into_iter().map(|said| self.hear_one(said)).collect();
        self.was_heard();
        answers
    }

    fn was_heard(&self) {
        self.heard.notify_waiters();
        self.settle_work();
    }

    fn hear_one(&self, said: PageSays) -> Answered<serde_json::Value> {
        let nothing = || Ok(serde_json::json!({}));
        let repeat = matches!(said, PageSays::Repeat { .. });
        match said {
            PageSays::Wrote {
                window,
                id,
                seen,
                from,
                to,
                text,
                edit,
            } => self.wrote(window, id, seen, (from, to), &text, edit),
            PageSays::Changed { service } => {
                self.service_changed(service);
                nothing()
            }
            PageSays::Did {
                window,
                what: Happening::RowsWanted(id, version, first, count),
                ..
            } => {
                self.show(|inner| inner.rows_wanted(window, id, version, first, count))?;
                nothing()
            }
            PageSays::Did { window, seen, what } | PageSays::Repeat { window, seen, what } => {
                let answer = self.show(|inner| {
                    let screen = inner.windows.get(&window).ok_or_else(gone)?;
                    if repeat && !matches!(what, Happening::Typed(..)) {
                        return Err(not_said());
                    }
                    let fitting = fits(screen, &what);
                    let waits = fitting.is_err().then(|| waits_for_rows(screen, &what));
                    let waits = waits.flatten();
                    let changed_since = as_seen(screen, seen, &what);
                    if changed_since.is_err() && (fitting.is_ok() || waits.is_some()) {
                        inner.came_late(window, inner.page.clone(), &what);
                    }
                    let screen = &inner.windows[&window];
                    if fitting.is_err() {
                        if let Some(saw) = waits {
                            changed_since?;
                            let screen = inner.windows.get_mut(&window).expect("a window");
                            screen.held = Some(state::Held {
                                what,
                                seen,
                                saw,
                                page: inner.page.clone(),
                            });
                            return nothing();
                        }
                    }
                    let press = fitting?;
                    changed_since?;
                    if let Happening::Typed(id, text) = &what {
                        if repeat && screen.since[id] > seen {
                            let body = screen.element(id).map(|it| &it.body);
                            if matches!(body, Some(Body::Field(field)) if field.value == *text) {
                                return Ok(serde_json::json!({ "revision": inner.revision }));
                            }
                            return Err(changed());
                        }
                    }
                    let own = matches!(
                        what,
                        Happening::WindowShown(_)
                            | Happening::WindowHidden
                            | Happening::WindowClosed
                    );
                    if !own && !inner.has_room_for_an_event() {
                        return Err(Refused::unavailable(BUSY));
                    }
                    if window == 0 && own {
                        inner.left = matches!(what, Happening::WindowClosed);
                    }
                    let screen = inner.windows.get_mut(&window).expect("a window");
                    // What they did last counts.
                    if press {
                        screen.held = None;
                    }
                    // Each page has its own cursor. Publish the whole event at
                    // once without changing what the controls mean (as_seen).
                    if changes_controls(&what) {
                        let mut elements = screen.elements.clone();
                        let mut changed = Vec::new();
                        follow_changes(&mut elements, &what, |id| changed.push(id.to_owned()));
                        // The app still hears the event if the page has no room for it.
                        if !changed.is_empty() && check_screen_bytes(&elements).is_ok() {
                            let old = std::mem::replace(&mut screen.elements, elements);
                            screen.before_input.get_or_insert(old);
                            inner.revision += 1;
                            for id in changed {
                                screen.since.insert(id, inner.revision);
                            }
                        }
                    }
                    match &what {
                        Happening::WindowShown(_) | Happening::WindowHidden => {
                            let shown = match &what {
                                Happening::WindowShown(width) => Some(*width),
                                _ => None,
                            };
                            let before = std::mem::replace(&mut screen.shown, shown);
                            // The page says it again whenever it asks anew.
                            if before == shown {
                                return nothing();
                            }
                            // Another page of this run can still show it, and
                            // says so when it hears this.
                            if shown.is_none() {
                                inner.newer();
                            }
                        }
                        Happening::WindowClosed if window == 0 => screen.shown = None,
                        Happening::WindowClosed => inner.close_window(window)?,
                        _ => {}
                    }
                    // A view may reach the sender before this turn's reply.
                    let answer = match what {
                        Happening::Typed(..)
                        | Happening::Toggled(..)
                        | Happening::Chosen(..)
                        | Happening::Slid(..)
                        | Happening::PageShown(..)
                        | Happening::RowsChosen(..)
                        | Happening::FormSent(..) => {
                            Ok(serde_json::json!({ "revision": inner.revision }))
                        }
                        _ => nothing(),
                    };
                    inner.push(window, Some(seen), press, what);
                    answer
                })?;
                self.media.keep(&self.inner().surfaces());
                Ok(answer)
            }
        }
    }

    /// The person's words go in where they wrote them, also when the app
    /// changed another part of the text meanwhile. Then the page gets the
    /// whole text back.
    fn wrote(
        &self,
        window: u32,
        id: String,
        seen: u64,
        (from, to): (u32, u32),
        text: &str,
        edit: Option<String>,
    ) -> Answered<serde_json::Value> {
        limits(check_words(text, MAX_TEXT, "the text"))?;
        if let Some(edit) = edit.as_deref() {
            limits(check_key(edit))?;
        }
        self.show(|inner| {
            let screen = inner.windows.get_mut(&window).ok_or_else(gone)?;
            match screen.element(&id).map(|it| &it.body) {
                Some(Body::Editor(editor)) if !editor.read_only => {}
                Some(_) => return Err(off()),
                None => return Err(gone()),
            }
            let buffer = screen.texts.get_mut(&id).ok_or_else(gone)?;
            let seen = seen.checked_sub(buffer.begins).ok_or_else(gone)?;
            if let Some(applied) = edit.as_deref().and_then(|edit| buffer.applied_edit(edit)) {
                let mut answer = serde_json::json!({ "revision": buffer.for_pages() });
                if buffer.revision != applied || seen.saturating_add(1) != applied {
                    answer["text"] = buffer.text.clone().into();
                }
                return Ok(answer);
            }
            let place = |place| buffer.place_now(seen, place);
            let (Some(from), Some(to)) = (place(from), place(to)) else {
                let now =
                    serde_json::json!({ "revision": buffer.for_pages(), "text": buffer.text });
                return Ok(serde_json::json!({ "again": now }));
            };
            limits(check_places(&buffer.text, from, to))?;
            room_for_text(buffer, from, to, text)?;
            let behind = seen != buffer.revision;
            buffer.splice(from, to, text);
            inner.revision += 1;
            buffer.since = inner.revision;
            if let Some(edit) = edit {
                buffer.record_edit(edit);
            }
            let mut answer = serde_json::json!({ "revision": buffer.for_pages() });
            if behind {
                answer["text"] = buffer.text.clone().into();
            }
            let edited = Happening::Edited(id, buffer.revision);
            inner.push(window, None, false, edited);
            Ok(answer)
        })
    }

    /// Begins a file from the person's device. The answer names it.
    pub async fn begin_upload(&self, upload: Upload) -> Answered<String> {
        let mut name = upload.name;
        // A device may name a file in ways Home does not keep.
        name.retain(|ch| !ch.is_control() && !matches!(ch, '/' | '\\'));
        limits(check_file_name(&name))?;
        if upload.size > MAX_FILE {
            let why = format!("{name} is over {} MiB", MAX_FILE / 1024 / 1024);
            return Err(Refused::invalid(why));
        }
        let kind = match check_media_type(&upload.media_type) {
            Ok(()) => upload.media_type.to_lowercase(),
            Err(_) => "application/octet-stream".into(),
        };
        let grant = format!("own-file:{}", uuid::Uuid::new_v4());
        let file = FileRef {
            grant: grant.clone(),
            name,
            size: upload.size,
            media_type: kind,
            may_change: false,
        };
        let room = |inner: &mut Inner| {
            let screen = inner.windows.get(&upload.window).ok_or_else(gone)?;
            takes_file(screen, &upload.id, &file)?;
            if inner.uploads.values().filter(|it| !it.given).count() >= MAX_FILES {
                let why = format!("at most {MAX_FILES} files at once");
                return Err(Refused::invalid(why));
            }
            inner.has_room_for(file.size)
        };
        self.show(room)?;
        let spool = self.home.spool(&self.who, file.size).await?;
        self.show(|inner| {
            room(inner)?;
            let uploaded = Uploaded {
                size: file.size,
                file: file.clone(),
                received: 0,
                spool: Some(spool),
                given: false,
                brought: None,
            };
            inner.uploads.insert(grant.clone(), uploaded);
            Ok(grant)
        })
    }

    pub fn put_upload(&self, grant: &str, from: u64, part: &[u8]) -> Answered {
        self.show(|inner| {
            let upload = inner.uploads.get_mut(grant).filter(|it| !it.given);
            let upload = upload.ok_or_else(gone)?;
            state::in_order(upload.received, upload.size, from, part)?;
            upload.spool.as_mut().ok_or_else(gone)?.write(from, part)?;
            upload.received += part.len() as u64;
            Ok(())
        })
    }

    pub fn drop_upload(&self, grant: &str) {
        let _ = self.show(|inner| {
            if inner.uploads.get(grant).is_some_and(|it| !it.given) {
                inner.uploads.remove(grant);
            }
            Ok(())
        });
    }

    /// The files are all here: the app hears of them. `held` are files of the
    /// person's Library that Home handed over for this choice. `seen` is what
    /// stood on the screen when the person began to choose.
    pub fn give_files(
        &self,
        (window, seen): (u32, u64),
        id: &str,
        row: Option<String>,
        uploads: &[String],
        held: Vec<(FileRef, String)>,
    ) -> Answered {
        self.show(|inner| {
            if uploads.len() + held.len() > MAX_FILES || uploads.len() + held.len() == 0 {
                return Err(Refused::invalid(format!("1 to {MAX_FILES} files at once")));
            }
            if !inner.has_room_for_an_event() {
                return Err(Refused::unavailable(BUSY));
            }
            let screen = inner.windows.get(&window).ok_or_else(gone)?;
            let button = matches!(
                screen.element(id).map(|it| &it.body),
                Some(Body::FileButton(_))
            );
            if !button {
                accepts(screen, id, row.as_deref(), Drops::FILES)?;
            }
            let mut files = Vec::new();
            for grant in uploads {
                let upload = inner.uploads.get(grant).filter(|it| !it.given);
                let upload = upload.filter(|it| it.received == it.size);
                files.push(upload.ok_or_else(gone)?.file.clone());
            }
            files.extend(held.iter().map(|(file, _)| file.clone()));
            for file in &files {
                takes_file(screen, id, file)?;
            }
            // Before anything is handed over: the files stay where they are.
            let what = match button {
                true => Happening::FilesChosen(id.into(), files),
                false => Happening::DroppedOn(id.into(), row, Dropped::Files(files)),
            };
            as_seen(screen, seen, &what)?;
            for grant in uploads {
                inner.uploads.get_mut(grant).expect("an upload").given = true;
            }
            for (file, resource) in held {
                inner.hold_file(file, resource, false);
            }
            inner.push(window, Some(seen), true, what);
            Ok(())
        })?;
        self.heard.notify_waiters();
        Ok(())
    }

    /// Whether a file of this name may go to this element now.
    pub fn may_give(&self, window: u32, id: &str, file: &FileRef) -> Answered<bool> {
        let inner = self.inner();
        let screen = inner.windows.get(&window).ok_or_else(gone)?;
        takes_file(screen, id, file)?;
        Ok(match screen.element(id).map(|it| &it.body) {
            Some(Body::FileButton(button)) => button.may_change,
            _ => false,
        })
    }

    /// Why the person got no file through, for the app.
    pub fn files_refused(&self, window: u32, id: &str, why: &str) {
        let why: String = why.chars().take(MAX_NOTE / 4).collect();
        let known = self
            .inner()
            .windows
            .get(&window)
            .is_some_and(|it| it.element(id).is_some());
        if known {
            self.tell(window, Happening::FilesRefused(id.into(), why));
        }
    }
}

fn takes_file(window: &state::Window, id: &str, file: &FileRef) -> Answered {
    match window.element(id).map(|it| &it.body) {
        Some(Body::FileButton(button)) => {
            if !button.enabled {
                return Err(off());
            }
            is_accepted(&button.accepts, file)
                .then_some(())
                .ok_or_else(|| Refused::invalid(format!("this app does not take {}", file.name)))
        }
        _ => accepts(window, id, None, Drops::FILES),
    }
}

impl Inner {
    /// What waited for these rows goes to the app now, if each row is still the
    /// one that the person read. A key alone does not say so: an app may count
    /// its rows.
    pub(super) fn new_rows_are_here(&mut self, window: u32) {
        let Some(screen) = self.windows.get_mut(&window) else {
            return;
        };
        let waits = |id: &String| (screen.rows.get(id)).is_some_and(|kept| !kept.before.is_empty());
        let held = &screen.held;
        if (held.as_ref()).is_none_or(|held| held.saw.iter().any(|(id, _)| waits(id))) {
            return;
        }
        let state::Held {
            what,
            seen,
            saw,
            page,
        } = screen.held.take().expect("what waits");
        let same = saw.iter().all(|(id, row)| {
            kept_row(screen, id, &row.key).is_ok_and(|(_, now)| now.cells == row.cells)
        }) && as_seen(screen, seen, &what).is_ok();
        let press = fits(screen, &what);
        if let (true, true, Ok(press)) = (same, self.has_room_for_an_event(), press) {
            let now = std::mem::replace(&mut self.page, page);
            self.told = false;
            self.push(window, Some(seen), press, what);
            self.page = now;
            self.told = false;
        }
    }

    /// The app has put up another screen. What waits for a row that this one
    /// has no more is over: it does not come back with the row, later.
    pub(super) fn rows_are_gone(&mut self, window: u32) {
        let Some(screen) = self.windows.get_mut(&window) else {
            return;
        };
        let gone = |(id, row): &(String, Row)| {
            let waits = (screen.rows.get(id)).is_some_and(|kept| !kept.before.is_empty());
            !waits && kept_row(screen, id, &row.key).is_err()
        };
        if (screen.held.as_ref()).is_some_and(|held| held.saw.iter().any(gone)) {
            screen.held = None;
        }
    }

    /// Home's page needs these rows. What Home has goes out again; the app is
    /// asked for the rest.
    fn rows_wanted(
        &mut self,
        window: u32,
        id: String,
        version: u64,
        first: u32,
        count: u32,
    ) -> Answered {
        let newer = self.revision + 1;
        let screen = self.windows.get_mut(&window).ok_or_else(gone)?;
        let list = screen.list(&id).map_err(|_| gone())?;
        if list.version != version || first >= list.total || count == 0 {
            return Err(gone());
        }
        let end = first
            .saturating_add(count.min(MAX_PART_ROWS as u32))
            .min(list.total);
        let kept = screen.rows.get_mut(&id).expect("the rows of a list");
        kept.center = first + (end - first) / 2;
        let mut again = false;
        for (_, (since, _)) in kept.rows.range_mut(first..end) {
            *since = newer;
            again = true;
        }
        let missing = |place: &u32| !kept.rows.contains_key(place);
        let from = (first..end).find(missing);
        let to = (first..end).rev().find(missing);
        if again {
            self.revision = newer;
        }
        if let (Some(from), Some(to)) = (from, to) {
            let wanted = Happening::RowsWanted(id, version, from, to - from + 1);
            self.push(window, None, false, wanted);
        }
        Ok(())
    }
}
