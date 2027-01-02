//! A Home for an app's own tests: it checks what the app shows as the real one
//! does, answers what the test says, and keeps what the app did.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;

use super::words::{check_screen, Element, Rows, RowsPart};
use super::*;

pub use crate::fake::drive;

#[derive(Default)]
struct Kept {
    windows: BTreeMap<u32, (String, Vec<Element>)>,
    rows: BTreeMap<(u32, String), BTreeMap<u32, Row>>,
    texts: BTreeMap<(u32, String), (u64, String)>,
    pictures: BTreeMap<String, Vec<u8>>,
    files: BTreeMap<String, Vec<u8>>,
    answers: BTreeMap<(Service, String), Answer<String>>,
    asked: Vec<(Service, String, String)>,
    saves: BTreeMap<u64, (NewFile, Vec<u8>)>,
    tasks: BTreeMap<u64, Vec<u8>>,
    copied: Vec<String>,
    opened: Vec<(String, String)>,
    frames: usize,
    badge: u32,
    numbers: u64,
    denied: bool,
    shown: usize,
    now: u64,
}

#[derive(Default)]
pub struct FakeHome(RefCell<Kept>);

impl FakeHome {
    pub fn new() -> Self {
        Self::default()
    }

    /// What a service answers from now on.
    pub fn answer(&self, service: Service, operation: &str, answer: Answer<&str>) {
        let answer = answer.map(str::to_owned);
        let name = (service, operation.to_owned());
        self.0.borrow_mut().answers.insert(name, answer);
    }

    /// The app's clock says this from now on.
    pub fn set_clock(&self, now: u64) {
        self.0.borrow_mut().now = now;
    }

    /// Every right is refused from now on.
    pub fn deny(&self) {
        self.0.borrow_mut().denied = true;
    }

    /// A file for the app. The answer goes into an event of the test.
    pub fn hand_over(&self, name: &str, media_type: &str, bytes: &[u8]) -> FileRef {
        let mut kept = self.0.borrow_mut();
        let grant = format!("own-file:{}", kept.files.len());
        kept.files.insert(grant.clone(), bytes.to_vec());
        FileRef {
            grant,
            name: name.into(),
            size: bytes.len() as u64,
            media_type: media_type.into(),
            may_change: false,
        }
    }

    /// What the window shows now.
    pub fn elements(&self, window: u32) -> Vec<Element> {
        let kept = self.0.borrow();
        let shown = kept.windows.get(&window);
        shown.map_or(Vec::new(), |(_, elements)| elements.clone())
    }

    pub fn element(&self, window: u32, id: &str) -> Option<Element> {
        let shown = self.elements(window);
        shown.into_iter().find(|element| element.id == id)
    }

    pub fn title(&self, window: u32) -> String {
        let kept = self.0.borrow();
        let shown = kept.windows.get(&window);
        shown.map_or(String::new(), |(title, _)| title.clone())
    }

    /// The rows the app brought for a list, by their place.
    pub fn rows(&self, window: u32, list: &str) -> BTreeMap<u32, Row> {
        let name = (window, list.to_owned());
        self.0.borrow().rows.get(&name).cloned().unwrap_or_default()
    }

    /// The event with which Home asks for rows.
    pub fn wants(&self, window: u32, list: &str, first: u32, count: u32) -> Event {
        let version = self.list(window, list).map_or(0, |rows| rows.version);
        Event::Did(words::Event {
            window,
            press: None,
            what: Happening::RowsWanted(list.into(), version, first, count),
        })
    }

    fn list(&self, window: u32, list: &str) -> Option<Rows> {
        match self.element(window, list)?.body {
            words::Body::Rows(rows) => Some(rows),
            _ => None,
        }
    }

    /// The person wrote in an editor. The answer is the event.
    pub fn write(&self, window: u32, id: &str, text: &str) -> Event {
        let mut kept = self.0.borrow_mut();
        let held = kept.texts.entry((window, id.to_owned())).or_default();
        *held = (held.0 + 1, text.to_owned());
        Event::of(Happening::Edited(id.into(), held.0))
    }

    pub fn text(&self, window: u32, id: &str) -> String {
        let name = (window, id.to_owned());
        let kept = self.0.borrow();
        kept.texts
            .get(&name)
            .map_or(String::new(), |(_, text)| text.clone())
    }

    pub fn asked(&self) -> Vec<(Service, String, String)> {
        self.0.borrow().asked.clone()
    }

    /// The saves that are whole, with their bytes.
    pub fn saved(&self) -> Vec<(NewFile, Vec<u8>)> {
        let kept = self.0.borrow();
        let whole = kept
            .saves
            .values()
            .filter(|(file, bytes)| file.size == bytes.len() as u64);
        whole.cloned().collect()
    }

    /// What a started task brings. The test sends the `ended` event.
    pub fn finish_task(&self, task: u64, result: &[u8]) -> Event {
        self.0.borrow_mut().tasks.insert(task, result.to_vec());
        Event::of(Happening::Ended(task, Ending::Done(result.len() as u64)))
    }

    pub fn copied(&self) -> Vec<String> {
        self.0.borrow().copied.clone()
    }

    pub fn opened(&self) -> Vec<(String, String)> {
        self.0.borrow().opened.clone()
    }

    pub fn frames(&self) -> usize {
        self.0.borrow().frames
    }

    pub fn picture(&self, name: &str) -> Option<Vec<u8>> {
        self.0.borrow().pictures.get(name).cloned()
    }

    /// The number beside the app's icon.
    pub fn badge_now(&self) -> u32 {
        self.0.borrow().badge
    }

    /// How often the app sent something new for its screens.
    pub fn times_shown(&self) -> usize {
        self.0.borrow().shown
    }

    fn does(&self, call: Call, bytes: Vec<u8>) -> Answer<(Reply, Vec<u8>)> {
        let mut kept = self.0.borrow_mut();
        let nothing = Ok((Reply::Nothing, Vec::new()));
        let gone = |what: &str| Refused::not_found(format!("there is no {what}"));
        match call {
            Call::Present { window, elements } => {
                check_screen(&elements).map_err(Refused::invalid)?;
                kept.windows.entry(window).or_default().1 = elements;
                kept.shown += 1;
                Ok((Reply::Number(kept.shown as u64), Vec::new()))
            }
            Call::Change { window, edits } => {
                let shown = kept
                    .windows
                    .get_mut(&window)
                    .ok_or_else(|| gone("window"))?;
                shown.1 = after(&shown.1, edits)?;
                kept.shown += 1;
                Ok((Reply::Number(kept.shown as u64), Vec::new()))
            }
            Call::PutRows { window, part } => {
                words::check_part(&part).map_err(Refused::invalid)?;
                let RowsPart {
                    id, first, rows, ..
                } = part;
                let held = kept.rows.entry((window, id)).or_default();
                held.extend((first..).zip(rows));
                nothing
            }
            Call::NextEvents { .. } => Ok((Reply::Seen(Vec::new()), Vec::new())),
            Call::OpenWindow { window } => {
                let id = kept.windows.keys().next_back().map_or(1, |last| last + 1);
                kept.windows.insert(id, (window.title, Vec::new()));
                Ok((Reply::Number(u64::from(id)), Vec::new()))
            }
            Call::NameWindow { window, title } => {
                kept.windows.entry(window).or_default().0 = title;
                nothing
            }
            Call::CloseWindow { window } => {
                kept.windows.remove(&window).ok_or_else(|| gone("window"))?;
                nothing
            }
            Call::Focus { .. } | Call::SelectText { .. } | Call::MarkText { .. } => nothing,
            Call::ReadText {
                window,
                id,
                from,
                max,
            } => {
                let held = kept.texts.entry((window, id)).or_default();
                let rest = held
                    .1
                    .get(from as usize..)
                    .ok_or_else(|| gone("such place"))?;
                let mut end = rest.len().min(max as usize);
                while !rest.is_char_boundary(end) {
                    end -= 1;
                }
                let part = TextPart {
                    revision: held.0,
                    total: held.1.len() as u32,
                    text: rest[..end].to_owned(),
                };
                Ok((Reply::Text(part), Vec::new()))
            }
            Call::WriteText {
                window,
                id,
                seen,
                from,
                to,
            } => {
                let held = kept.texts.entry((window, id)).or_default();
                if held.0 != seen {
                    return Err(Refused::conflict("the text has changed since you read it"));
                }
                words::check_places(&held.1, from, to).map_err(Refused::invalid)?;
                held.1
                    .replace_range(from as usize..to as usize, &text(bytes)?);
                held.0 += 1;
                Ok((Reply::Number(held.0), Vec::new()))
            }
            Call::PutPicture { name, .. } => {
                kept.pictures.entry(name).or_default().extend(bytes);
                nothing
            }
            Call::ForgetPicture { name } => {
                kept.pictures.remove(&name).ok_or_else(|| gone("picture"))?;
                nothing
            }
            Call::ReadFile { file, from, max } => {
                let whole = kept.files.get(&file).ok_or_else(|| gone("file"))?;
                let start = (from as usize).min(whole.len());
                let end = (start + max as usize).min(whole.len());
                Ok((Reply::Bytes, whole[start..end].to_vec()))
            }
            Call::StartSave { press, file } => {
                if press.is_none() && !matches!(file.target, Target::Over(_)) {
                    return Err(needs_press());
                }
                kept.numbers += 1;
                let number = kept.numbers;
                kept.saves.insert(number, (file, Vec::new()));
                Ok((Reply::Number(number), Vec::new()))
            }
            Call::PutSave { save, from } => {
                let held = kept.saves.get_mut(&save).ok_or_else(|| gone("save"))?;
                if held.1.len() as u64 != from {
                    return Err(Refused::invalid("the parts of a file come in order"));
                }
                held.1.extend(bytes);
                nothing
            }
            Call::CancelSave { save } => {
                kept.saves.remove(&save).ok_or_else(|| gone("save"))?;
                nothing
            }
            Call::StartTask { work } => {
                if let Work::Service { service, operation } = &work {
                    words::operation(*service, operation)?;
                    let asked = (*service, operation.clone(), text(bytes)?);
                    kept.asked.push(asked);
                }
                kept.numbers += 1;
                Ok((Reply::Number(kept.numbers), Vec::new()))
            }
            Call::ReadTask { task, from, .. } => {
                let whole = kept.tasks.get(&task).ok_or_else(|| gone("task"))?;
                let start = (from as usize).min(whole.len());
                Ok((Reply::Bytes, whole[start..].to_vec()))
            }
            Call::CancelTask { .. } => nothing,
            Call::Ask { service, operation } => {
                words::operation(service, &operation)?;
                let params = text(bytes)?;
                kept.asked.push((service, operation.clone(), params));
                let answer = kept.answers.get(&(service, operation.clone())).cloned();
                let silent =
                    || Refused::unavailable(format!("the test has no answer for {operation}"));
                let answer = answer.unwrap_or_else(|| Err(silent()))?;
                Ok((Reply::Bytes, answer.into_bytes()))
            }
            Call::Copy { .. } => {
                kept.copied.push(text(bytes)?);
                nothing
            }
            Call::OpenApp { app, .. } => {
                kept.opened.push((app, text(bytes)?));
                nothing
            }
            Call::Badge { count } => {
                kept.badge = count;
                nothing
            }
            Call::Show { .. } => {
                kept.frames += 1;
                Ok((Reply::Yes(true), Vec::new()))
            }
            Call::Play { .. } => Ok((Reply::Number(0), Vec::new())),
        }
    }
}

impl Home for FakeHome {
    fn call(&self, call: Call, bytes: Vec<u8>) -> impl Future<Output = Answer<(Reply, Vec<u8>)>> {
        std::future::ready(self.does(call, bytes))
    }

    fn allow(
        &self,
        resource: &str,
        action: &str,
        _reason: &str,
    ) -> impl Future<Output = Answer<Grant>> {
        let denied = self.0.borrow().denied;
        let given = resource.strip_prefix(words::GIVEN);
        let grant = Grant {
            id: given.map_or_else(|| format!("grant:{action}:{resource}"), str::to_owned),
            resource: resource.to_owned(),
        };
        std::future::ready(match denied {
            true => Err(Refused::denied("the person said no")),
            false => Ok(grant),
        })
    }

    fn invoke(
        &self,
        _resource: &str,
        _operation: &str,
        _grant: &str,
        params: Vec<u8>,
    ) -> impl Future<Output = Answer<Vec<u8>>> {
        std::future::ready(Ok(params))
    }

    fn run_part(&self, name: &str, _input: Vec<u8>) -> impl Future<Output = Answer<Vec<u8>>> {
        let why = format!("the app has no part named {name}");
        std::future::ready(Err(Refused::not_found(why)))
    }

    fn sleep(&self, _milliseconds: u64) -> impl Future<Output = ()> {
        std::future::ready(())
    }

    fn now(&self) -> u64 {
        self.0.borrow().now
    }

    fn random(&self, bytes: u32) -> Vec<u8> {
        vec![4; bytes as usize]
    }

    fn identity(&self) -> crate::IdentityContext {
        crate::IdentityContext::default()
    }

    fn info(&self) -> crate::RuntimeInfo {
        crate::RuntimeInfo::default()
    }
}

/// Events of a test, one batch after the other.
pub struct Script(Vec<Vec<Event>>);

impl Script {
    pub fn new(events: Vec<Event>) -> Self {
        Self(events.into_iter().map(|event| vec![event]).collect())
    }
}

impl Events for Script {
    fn next(&mut self, _wait: bool) -> impl Future<Output = Option<Vec<Event>>> {
        std::future::ready((!self.0.is_empty()).then(|| self.0.remove(0)))
    }
}

/// Runs the app through these events, from its first screen to its end.
pub fn play(app: &mut impl App, home: &mut FakeHome, events: Vec<Event>) -> Answer {
    drive(run(app, home, &mut Script::new(events)))
}
