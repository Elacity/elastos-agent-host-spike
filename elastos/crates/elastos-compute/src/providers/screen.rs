//! Home's side of an app's larger screen, `elastos:ui@0.3`. There is one
//! [`AppScreen`] for each running app that names this interface.
//!
//! The app speaks through its worker ([`AppScreen::call`]), the person through
//! Home's page ([`AppScreen::hear`]). Neither is trusted: every call and every
//! input is checked here against what is on the screen now. What only Home can
//! do, such as asking a service or keeping a file, goes through [`ScreenHome`],
//! and what the app may read or call through [`Rights`].

mod activity;
mod input;
mod library;
mod media;
mod state;

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use elastos_common::worker_load::app::serde::{Deserialize, Serialize};
use elastos_frame_rules::v3::{self, *};
use tokio::sync::{watch, Notify};
use tokio::time::Instant;

pub use elastos_frame_rules::v3 as words;
pub use input::{PageSays, Upload};
use state::{Inner, OpenCall, OpenQuestion, Save, Task};

pub type Answered<T = ()> = Result<T, Refused>;
pub type Later<'a, T> = Pin<Box<dyn Future<Output = Answered<T>> + Send + 'a>>;

/// Whose app this is and which run of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Who {
    pub person: Option<String>,
    pub run: String,
    /// The sign-in of the window that a question of Home belongs to. A person
    /// can have the app open in several. The question, their answer and what
    /// Home does then are all under this one.
    pub sign_in: Option<String>,
}

/// Bytes that wait in Home for one run of an app: a file on its way in or out.
pub trait Spool: Send {
    /// Parts come in order, so `from` is where the last one ended.
    fn write(&mut self, from: u64, part: &[u8]) -> Answered;
    fn read(&mut self, from: u64, max: usize) -> Answered<Vec<u8>>;
}

/// Where a person wants a file to be kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "elastos_common::worker_load::app::serde", deny_unknown_fields)]
pub struct Place {
    /// Home's name for a folder of their Library.
    pub folder: String,
    pub name: String,
    /// They saw that the name is taken and want the file to be replaced.
    pub replace: bool,
}

/// What a save writes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Destination {
    New(Place),
    /// A file they chose with the right to change it, and the revision that
    /// this app has seen.
    Over {
        resource: String,
        revision: Option<String>,
    },
}

/// What Home puts in front of the person before it does what an app asked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(crate = "elastos_common::worker_load::app::serde")]
pub struct Question {
    pub title: String,
    pub text: String,
    pub yes: String,
    pub danger: bool,
    /// Home's page does this step with the person's passkey first and sends
    /// what it got with the yes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passkey: Option<serde_json::Value>,
    /// The whole request that the question is about. Home's page shows it in
    /// place of `text`, each part as what it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<serde_json::Value>,
    /// What Home noted when it made the question, such as the state of the
    /// folder that it is about. It goes along with the yes, over anything that
    /// the app says under the same name. The page does not get it.
    #[serde(skip)]
    pub noted: Option<serde_json::Map<String, serde_json::Value>>,
    /// The sign-in that Home asks. Its windows answer, and no page gets it.
    #[serde(skip)]
    pub sign_in: Option<String>,
}

fn with_noted(
    params: &[u8],
    noted: serde_json::Map<String, serde_json::Value>,
) -> Answered<Vec<u8>> {
    let mut all = match params {
        [] => serde_json::Map::new(),
        _ => serde_json::from_slice(params)
            .map_err(|_| Refused::invalid("this is no JSON object"))?,
    };
    all.extend(noted);
    Ok(serde_json::Value::Object(all).to_string().into_bytes())
}

/// Takes the next bytes of a long answer. `false` ends the work.
pub type Said = Arc<dyn Fn(&[u8]) -> bool + Send + Sync>;

/// What only Home itself can do for a screen. The Runtime sets it.
pub trait ScreenHome: Send + Sync {
    fn spool<'a>(&'a self, who: &'a Who, size: u64) -> Later<'a, Box<dyn Spool>>;
    /// What to ask the person before this operation.
    fn question<'a>(
        &'a self,
        who: &'a Who,
        service: Service,
        operation: &'a str,
        params: &'a [u8],
    ) -> Later<'a, Question>;
    /// The person did something in the page of this sign-in, and the app is about
    /// to hear of it.
    fn used_in(&self, who: &Who, sign_in: &str);
    /// Whether this sign-in, in whose window Home asks, is over. An error says
    /// that nobody knows.
    fn sign_in_ended<'a>(&'a self, sign_in: &'a str) -> Later<'a, bool>;
    /// One operation of a service, which the person allowed. `consent` is what
    /// came with their yes, for an operation that Home asks about.
    fn ask<'a>(
        &'a self,
        who: &'a Who,
        service: Service,
        operation: &'a str,
        params: Vec<u8>,
        consent: Option<serde_json::Value>,
        said: Said,
    ) -> Later<'a, Vec<u8>>;
    /// Keeps a whole file. The answer is its new revision.
    fn keep<'a>(
        &'a self,
        who: &'a Who,
        file: &'a NewFile,
        destination: &'a Destination,
        spool: &'a mut dyn Spool,
    ) -> Later<'a, Option<String>>;
    /// A part of the file that `pack` of Library made, which its answer named.
    fn packed<'a>(&'a self, who: &'a Who, pack: &'a str, from: u64) -> Later<'a, Vec<u8>>;
}

/// A part of a file the app may read.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FilePart {
    pub bytes: Vec<u8>,
    pub revision: Option<String>,
}

/// What this run of the app may do now. Its grant book decides.
pub trait Rights: Send + Sync {
    /// The person allowed this and did not take it back.
    fn allows(&self, resource: &str, action: &str) -> bool;
    /// This grant lets the app read one file.
    fn reads(&self, grant: &str) -> bool;
    fn read<'a>(&'a self, grant: &'a str, from: u64, max: u32) -> Later<'a, FilePart>;
    /// A call to a provider, as in `elastos:core/providers`, that may go on
    /// for `limit`.
    fn invoke<'a>(
        &'a self,
        resource: String,
        operation: String,
        grant: Option<String>,
        body: Vec<u8>,
        limit: Duration,
    ) -> Later<'a, Vec<u8>>;
}

/// How much an app may work, by who looks at it. The worker is told each time
/// it changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Work {
    #[default]
    Hidden,
    Shown,
    Moving,
}

impl Work {
    pub fn per_second(self) -> u64 {
        match self {
            Self::Hidden => WORK_HIDDEN,
            Self::Shown => WORK_SHOWN,
            Self::Moving => WORK_MOVING,
        }
    }
}

/// Grants one app of the larger screen may hold. Files a person hands over are
/// grants, and there may be 100 at once.
pub const MAX_GRANTS: usize = 256;

/// How often `moved` comes for one task or save, and how often at least.
const MOVED_EVERY: Duration = Duration::from_millis(250);
const STILL_THERE: Duration = Duration::from_secs(5);
/// A page asks again within this time, or nobody looks.
const LOOKS_AGAIN: Duration = Duration::from_secs(5);
/// How long one question of Home's page may wait here for something new.
pub const LONGEST_LOOK: Duration = Duration::from_secs(25);

pub struct AppScreen {
    me: Weak<Self>,
    who: Who,
    home: Arc<dyn ScreenHome>,
    inner: Mutex<Inner>,
    /// Held while one page of the person says something.
    one_page: Mutex<()>,
    heard: Notify,
    /// The app asks for what comes next.
    asks: Notify,
    /// The newest revision, for the page.
    revision: watch::Sender<u64>,
    work: watch::Sender<Work>,
    media: media::Surfaces,
    /// What the app may do, while it runs. Home's page reads a picture of a
    /// file with it, so a grant that ended shows no picture.
    rights: Mutex<Option<Arc<dyn Rights>>>,
}

fn closed() -> Refused {
    Refused::denied("the app has stopped")
}

fn text_of(bytes: Vec<u8>) -> Answered<String> {
    String::from_utf8(bytes).map_err(|_| Refused::invalid("this is not text"))
}

fn limits(checked: Result<(), String>) -> Answered {
    checked.map_err(Refused::invalid)
}

impl AppScreen {
    pub fn new(who: Who, home: Arc<dyn ScreenHome>) -> Arc<Self> {
        let (home_too, person) = (home.clone(), who.clone());
        let used_in = move |sign_in: &str| home_too.used_in(&person, sign_in);
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            who,
            home,
            inner: Mutex::new(Inner::new(Box::new(used_in))),
            one_page: Mutex::default(),
            heard: Notify::new(),
            asks: Notify::new(),
            revision: watch::channel(0).0,
            work: watch::channel(Work::default()).0,
            media: media::Surfaces::default(),
            rights: Mutex::default(),
        })
    }

    pub fn who(&self) -> &Who {
        &self.who
    }

    pub(crate) fn work(&self) -> watch::Receiver<Work> {
        self.work.subscribe()
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Changes what the page shows, and tells the page.
    fn show<T>(&self, change: impl FnOnce(&mut Inner) -> Answered<T>) -> Answered<T> {
        let (answer, revision) = {
            let mut inner = self.inner();
            if inner.closed {
                return Err(closed());
            }
            (change(&mut inner), inner.revision)
        };
        self.revision.send_if_modified(|known| {
            let newer = *known != revision;
            *known = revision;
            newer
        });
        answer
    }

    /// Tells the app, whatever waits already. These are Home's own words, also
    /// when a page of the person says something at the same moment.
    fn tell(&self, window: u32, what: Happening) {
        let mut inner = self.inner();
        if !inner.closed {
            let page = inner.page.take();
            inner.push(window, None, false, what);
            inner.page = page;
        }
        drop(inner);
        self.heard.notify_waiters();
    }

    /// The app ended, or Home was locked. Nothing of it is left here.
    pub fn close(&self) {
        let mut inner = self.inner();
        inner.close();
        drop(inner);
        self.rights.lock().expect("rights").take();
        self.media.close();
        self.work.send_replace(Work::Hidden);
        self.revision.send_modify(|revision| *revision += 1);
        self.heard.notify_waiters();
        self.asks.notify_waiters();
    }

    /// A grant ended. The pictures of its file go, and no save goes over it.
    /// When the app may not read Library any more (`reads_library`), the
    /// pictures of the files that it has from there go too.
    pub fn grant_ended(&self, grant: &str, reads_library: bool) {
        let _ = self.show(|inner| {
            inner.files.remove(grant);
            inner.drop_file_pictures(Some(grant));
            if !reads_library {
                inner.drop_library_pictures();
            }
            Ok(())
        });
    }

    /// Whether the app may save over this file.
    pub fn changes(&self, resource: &str) -> bool {
        let grants: Vec<String> = {
            let inner = self.inner();
            let files = inner.files.iter();
            let files = files.filter(|(_, held)| held.file.may_change && held.resource == resource);
            files.map(|(grant, _)| grant.clone()).collect()
        };
        let Some(rights) = self.rights.lock().expect("rights").clone() else {
            return false;
        };
        let mut grants = grants.iter();
        grants.any(|grant| self.still_opened(&rights, grant, "write").is_ok())
    }

    /// Every grant ended together, at a lock or a sign-out. What lies here for
    /// the app is no grant, so it goes here. What the person still sends is not
    /// the app's yet.
    pub fn grants_ended(&self) {
        let _ = self.show(|inner| {
            inner.files.clear();
            inner.uploads.retain(|_, upload| !upload.given);
            inner.drop_file_pictures(None);
            Ok(())
        });
    }

    /// One call of the app. `rights` is what it may do now.
    pub async fn call(
        self: &Arc<Self>,
        rights: &Arc<dyn Rights>,
        call: Call,
        bytes: Vec<u8>,
    ) -> Answered<(Reply, Vec<u8>)> {
        if self.is_closed() {
            return Err(closed());
        }
        let known = rights.clone();
        self.rights.lock().expect("rights").get_or_insert(known);
        let number = |number| Ok((Reply::Number(number), Vec::new()));
        let nothing = Ok((Reply::Nothing, Vec::new()));
        match call {
            Call::Present { window, elements } => {
                limits(check_screen(&elements))?;
                let may = self.readable(rights, state::file_pictures(&elements));
                let revision = self.show(|inner| inner.present(window, elements, &may))?;
                self.media.keep(&self.inner().surfaces());
                self.settle_work();
                number(revision)
            }
            Call::Change { window, edits } => {
                let new: Vec<_> = edits.iter().filter_map(state::file_of_edit).collect();
                let mut may = self.readable(rights, new.into_iter());
                let revision = self.show(|inner| {
                    let screen = inner.window(window)?;
                    let old = screen.before_input.as_ref().unwrap_or(&screen.elements);
                    // What is shown already was allowed, and leaves the screen
                    // when its grant ends.
                    may.extend(state::file_pictures(old).map(str::to_owned));
                    let elements = edited(old.clone(), edits).map_err(Refused::invalid)?;
                    limits(check_screen(&elements))?;
                    inner.present(window, elements, &may)
                })?;
                self.media.keep(&self.inner().surfaces());
                self.settle_work();
                number(revision)
            }
            Call::PutRows { window, part } => {
                limits(check_part(&part))?;
                let may = self.readable(rights, state::files_of_rows(&part));
                self.show(|inner| inner.put_rows(window, part, &may))?;
                nothing
            }
            Call::NextEvents { wait_ms } => {
                let events = self.next_events(wait_ms.min(MAX_WAIT_MS)).await?;
                Ok((Reply::Seen(events), Vec::new()))
            }
            Call::OpenWindow { window } => {
                limits(check_label(&window.title, "the title"))?;
                number(u64::from(self.show(|inner| inner.open_window(window))?))
            }
            Call::NameWindow { window, title } => {
                limits(check_label(&title, "the title"))?;
                self.show(|inner| inner.name_window(window, title))?;
                nothing
            }
            Call::CloseWindow { window } => {
                self.show(|inner| inner.close_window(window))?;
                self.media.keep(&self.inner().surfaces());
                self.settle_work();
                nothing
            }
            Call::Focus { window, id } => {
                self.show(|inner| inner.focus(window, id))?;
                nothing
            }
            Call::ReadText {
                window,
                id,
                from,
                max,
            } => {
                let part = self.show(|inner| inner.read_text(window, &id, from, max))?;
                Ok((Reply::Text(part), Vec::new()))
            }
            Call::WriteText {
                window,
                id,
                seen,
                from,
                to,
            } => {
                let text = text_of(bytes)?;
                number(self.show(|inner| inner.write_text(window, &id, seen, from, to, &text))?)
            }
            Call::SelectText {
                window,
                id,
                from,
                to,
            } => {
                self.show(|inner| inner.select_text(window, &id, from, to))?;
                nothing
            }
            Call::MarkText {
                window,
                id,
                seen,
                marks,
            } => {
                self.show(|inner| inner.mark_text(window, &id, seen, marks))?;
                nothing
            }
            Call::PutPicture {
                name,
                media_type,
                total,
                from,
            } => {
                self.show(|inner| inner.put_picture(name, media_type, total, from, &bytes))?;
                nothing
            }
            Call::ForgetPicture { name } => {
                self.show(|inner| inner.forget_picture(&name))?;
                nothing
            }
            Call::ReadFile { file, from, max } => {
                let bytes = self.read_file(rights, &file, from, max).await?;
                Ok((Reply::Bytes, bytes))
            }
            Call::StartSave { press, file } => number(self.start_save(rights, press, file).await?),
            Call::PutSave { save, from } => {
                self.put_save(save, from, &bytes)?;
                nothing
            }
            Call::CancelSave { save } => {
                self.show(|inner| {
                    let save = inner.saves.remove(&save);
                    save.map(drop)
                        .ok_or_else(|| Refused::not_found("this save has ended"))
                })?;
                self.tell(0, Happening::Ended(save, Ending::Cancelled));
                nothing
            }
            Call::StartTask { work } => number(self.start_task(rights, work, bytes)?),
            Call::ReadTask { task, from, max } => {
                let bytes = self.show(|inner| inner.read_task(task, from, max))?;
                Ok((Reply::Bytes, bytes))
            }
            Call::CancelTask { task } => {
                self.show(|inner| inner.cancel_task(task))?;
                self.tell(0, Happening::Ended(task, Ending::Cancelled));
                nothing
            }
            Call::Ask { service, operation } => {
                let said: Said = Arc::new(|_| true);
                let bytes = self
                    .ask(rights, service, operation, bytes, said, false)
                    .await?;
                Ok((Reply::Bytes, bytes))
            }
            Call::Copy { press } => {
                let text = text_of(bytes)?;
                limits(check_words(&text, MAX_COPY, "the text to copy"))?;
                self.show(|inner| {
                    let place = inner.use_press(press)?;
                    inner.notice(&place, serde_json::json!({ "copy": text }));
                    Ok(())
                })?;
                nothing
            }
            Call::OpenApp { press, app } => {
                let start = input::start_value(&bytes)?;
                limits(check_words(&app, MAX_KEY, "the name of an app"))?;
                self.show(|inner| {
                    let place = inner.use_press(press)?;
                    let open = serde_json::json!({ "app": app, "start": start });
                    inner.notice(&place, serde_json::json!({ "open_app": open }));
                    Ok(())
                })?;
                nothing
            }
            Call::Badge { count } => {
                if count > MAX_BADGE {
                    let why = format!("the badge goes from 0 to {MAX_BADGE}");
                    return Err(Refused::invalid(why));
                }
                self.show(|inner| {
                    inner.set_badge(count);
                    Ok(())
                })?;
                nothing
            }
            Call::Show {
                window,
                id,
                pixels,
                area,
            } => {
                let surface = self.inner().surface(window, &id)?;
                limits(check_frame(&surface, pixels, area, &bytes))?;
                let looked_at = self.is_looked_at(window);
                let shown = self
                    .media
                    .show((window, id), &surface, pixels, area, bytes, looked_at)
                    .await?;
                self.settle_work();
                Ok((Reply::Yes(shown), Vec::new()))
            }
            Call::Play {
                window,
                id,
                rate,
                channels,
            } => {
                let surface = self.inner().surface(window, &id)?;
                limits(check_own(&surface))?;
                if !surface.sound {
                    return Err(Refused::invalid("this surface has no sound"));
                }
                limits(check_sound(rate, channels, bytes.len()))?;
                let waits = self.media.play((window, id), rate, channels, bytes)?;
                number(u64::from(waits))
            }
        }
    }

    async fn read_file(
        &self,
        rights: &Arc<dyn Rights>,
        file: &str,
        from: u64,
        max: u32,
    ) -> Answered<Vec<u8>> {
        if max == 0 || max as usize > MAX_PART {
            let why = format!("a part of a file has 1 to {MAX_PART} bytes");
            return Err(Refused::invalid(why));
        }
        self.still_opened(rights, file, "read")?;
        if let Some(upload) = self.inner().uploads.get_mut(file) {
            if !upload.given {
                return Err(Refused::not_found("this file is not there"));
            }
            let left = upload.size.saturating_sub(from).min(u64::from(max));
            if let Some(brought) = &mut upload.brought {
                brought.whole |= from + left >= upload.size;
                brought.read_at = Instant::now();
            }
            let keeps = || Refused::unavailable("Home is keeping this file in Library");
            let spool = upload.spool.as_mut().ok_or_else(keeps)?;
            return match left {
                0 => Ok(Vec::new()),
                left => spool.read(from, left as usize),
            };
        }
        let part = rights.read(file, from, max).await?;
        // A save over this file asks whether it is still the one read here.
        self.show(|inner| {
            if let (Some(held), Some(revision)) = (inner.files.get_mut(file), part.revision) {
                held.revision.get_or_insert(revision);
            }
            Ok(())
        })?;
        Ok(part.bytes)
    }

    /// Whether the app still has the right to Library with which it opened this
    /// file. One that the person chose needs none. All that shows a file, reads
    /// it or copies it asks this first. The grant book is asked here, so nobody
    /// calls this while they hold the screen.
    fn still_opened(&self, rights: &Arc<dyn Rights>, grant: &str, action: &str) -> Answered {
        let by_library = self.inner().is_of_library(grant);
        if by_library && !rights.allows(&Service::Library.resource(), action) {
            return Err(Refused::denied(
                "the person took back this app's right to Library",
            ));
        }
        Ok(())
    }

    /// Why a save over a file ends here: the right to that file is gone, though
    /// it was there when the save began.
    fn over_ended(&self, number: u64) -> Option<Refused> {
        let grant = {
            let inner = self.inner();
            let Target::Over(grant) = &inner.saves.get(&number)?.file.target else {
                return None;
            };
            if !inner.files.contains_key(grant) {
                return Some(Refused::denied("the right to change that file has ended"));
            }
            grant.clone()
        };
        let rights = self.rights.lock().expect("rights").clone()?;
        self.still_opened(&rights, &grant, "write").err()
    }

    async fn start_save(
        &self,
        rights: &Arc<dyn Rights>,
        press: Option<u64>,
        file: NewFile,
    ) -> Answered<u64> {
        limits(check_file_name(&file.name))?;
        limits(check_media_type(&file.media_type))?;
        let most = match file.target {
            Target::Device => MAX_DEVICE_FILE,
            Target::Library | Target::Over(_) => MAX_FILE,
        };
        if file.size > most {
            let why = format!("a file has at most {most} bytes");
            return Err(Refused::invalid(why));
        }
        if let Target::Over(grant) = &file.target {
            self.still_opened(rights, grant, "write")?;
        }
        let size = file.size;
        let room = |inner: &Inner| {
            if inner.saves.len() >= MAX_SAVES {
                let why = format!("{MAX_SAVES} saves are under way already");
                return Err(Refused::unavailable(why));
            }
            inner.has_room_for(size)
        };
        let (place, over) = self.show(|inner| {
            room(inner)?;
            Ok(match &file.target {
                Target::Over(grant) => {
                    let held = inner.files.get(grant).filter(|held| held.file.may_change);
                    let held = held.ok_or_else(|| {
                        Refused::denied("the person did not let this app change that file")
                    })?;
                    if held.revision.is_none() {
                        return Err(Refused::conflict(
                            "read this file before you save over it, so Home can say whether it changed",
                        ));
                    }
                    (
                        state::Pressed::default(),
                        Some(Destination::Over {
                            resource: held.resource.clone(),
                            revision: held.revision.clone(),
                        }),
                    )
                }
                _ => {
                    let place =
                        inner.use_press(press.ok_or_else(|| Refused::denied(NEEDS_PRESS))?)?;
                    (place, None)
                }
            })
        })?;
        let spool = self.home.spool(&self.who, file.size).await?;
        let (number, empty) = self.show(|inner| {
            room(inner)?;
            let number = inner.next_number();
            if matches!(file.target, Target::Library) {
                inner.notice(
                    &place,
                    serde_json::json!({ "place": {
                        "save": number, "name": file.name,
                        "media_type": file.media_type, "size": file.size,
                    }}),
                );
            }
            let empty = file.size == 0;
            let save = Save {
                place,
                file,
                received: 0,
                moved: Instant::now(),
                destination: over,
                spool: Some(spool),
            };
            inner.saves.insert(number, save);
            Ok((number, empty))
        })?;
        if empty {
            self.settle_save(number);
        }
        Ok(number)
    }

    fn put_save(&self, number: u64, from: u64, part: &[u8]) -> Answered {
        let (moved, whole) = self.show(|inner| {
            let gone = || Refused::not_found("this save has ended");
            let save = inner.saves.get_mut(&number).ok_or_else(gone)?;
            state::in_order(save.received, save.file.size, from, part)?;
            let spool = save.spool.as_mut().ok_or_else(gone)?;
            spool.write(from, part)?;
            save.received += part.len() as u64;
            let whole = save.received == save.file.size;
            let due = whole || save.moved.elapsed() >= MOVED_EVERY;
            if due {
                save.moved = Instant::now();
            }
            let moved = Happening::Moved(number, save.received, Some(save.file.size));
            Ok((due.then_some(moved), whole))
        })?;
        if let Some(moved) = moved {
            self.tell(0, moved);
        }
        if whole {
            self.settle_save(number);
        }
        Ok(())
    }

    /// Keeps a save that is whole and has its place. One for the device waits
    /// until the page has fetched it.
    fn settle_save(&self, number: u64) {
        if let Some(why) = self.over_ended(number) {
            let gone = self.show(|inner| Ok(inner.saves.remove(&number)));
            if matches!(gone, Ok(Some(_))) {
                self.tell(0, Happening::Ended(number, Ending::Failed(why)));
            }
            return;
        }
        let ready = self.show(|inner| {
            let Some(save) = inner.saves.get_mut(&number) else {
                return Ok(None);
            };
            if save.received != save.file.size {
                return Ok(None);
            }
            if matches!(save.file.target, Target::Device) {
                let file = &save.file;
                let notice = serde_json::json!({ "download": {
                    "save": number, "name": file.name,
                    "media_type": file.media_type, "size": file.size,
                }});
                let place = save.place.clone();
                inner.notice(&place, notice);
                return Ok(None);
            }
            let Some(destination) = save.destination.clone() else {
                return Ok(None);
            };
            let spool = save.spool.take();
            Ok(spool.map(|spool| (save.file.clone(), destination, spool)))
        });
        let Ok(Some((file, destination, mut spool))) = ready else {
            return;
        };
        let (home, who) = (self.home.clone(), self.who.clone());
        let screen = self.me.clone();
        tokio::spawn(async move {
            let kept = home.keep(&who, &file, &destination, spool.as_mut()).await;
            if let Some(screen) = screen.upgrade() {
                screen.kept(number, kept, spool);
            }
        });
    }

    fn kept(&self, number: u64, kept: Answered<Option<String>>, spool: Box<dyn Spool>) {
        let ending = self.show(|inner| {
            let Some(save) = inner.saves.get_mut(&number) else {
                return Ok(None);
            };
            let size = save.file.size;
            Ok(Some(match kept {
                Ok(revision) => {
                    let save = inner.saves.remove(&number).expect("a save");
                    if let Target::Over(grant) = &save.file.target {
                        if let Some(held) = inner.files.get_mut(grant) {
                            held.revision = revision;
                        }
                    }
                    Ending::Done(size)
                }
                // The name is taken. The person sees that and decides again.
                Err(why)
                    if why.why == Why::Conflict && matches!(save.file.target, Target::Library) =>
                {
                    save.spool = Some(spool);
                    save.destination = None;
                    let notice = serde_json::json!({ "place": {
                        "save": number, "name": save.file.name,
                        "media_type": save.file.media_type, "size": size, "problem": why.said,
                    }});
                    let place = save.place.clone();
                    inner.notice(&place, notice);
                    return Ok(None);
                }
                Err(why) => {
                    inner.saves.remove(&number);
                    Ending::Failed(why)
                }
            }))
        });
        if let Ok(Some(ending)) = ending {
            self.tell(0, Happening::Ended(number, ending));
        }
    }

    /// The person chose a place for a save, or none.
    pub fn place(&self, number: u64, place: Option<Place>) -> Answered {
        let chosen = self.show(|inner| {
            let save = inner.saves.get_mut(&number);
            let save = save.filter(|save| {
                matches!(save.file.target, Target::Library) && save.destination.is_none()
            });
            let save = save.ok_or_else(|| Refused::not_found("this save has ended"))?;
            let Some(place) = place else {
                inner.saves.remove(&number);
                return Ok(false);
            };
            limits(check_file_name(&place.name))?;
            save.destination = Some(Destination::New(place));
            Ok(true)
        })?;
        match chosen {
            true => self.settle_save(number),
            false => self.tell(0, Happening::Ended(number, Ending::Cancelled)),
        }
        Ok(())
    }

    /// A part of a save for the person's device. The page can ask for it again
    /// until it asks for what comes after the end: then the file is theirs, and
    /// the save ends.
    pub fn download(&self, number: u64, from: u64) -> Answered<Vec<u8>> {
        let (part, done) = self.show(|inner| {
            let save = inner.saves.get_mut(&number);
            let save = save.filter(|save| {
                matches!(save.file.target, Target::Device) && save.received == save.file.size
            });
            let save = save.ok_or_else(|| Refused::not_found("this file is not there"))?;
            let size = save.file.size;
            let left = size.saturating_sub(from).min(MAX_PART as u64) as usize;
            let spool = save.spool.as_mut().ok_or_else(closed)?;
            let part = match left {
                0 => Vec::new(),
                left => spool.read(from, left)?,
            };
            let done = from >= size;
            if done {
                inner.saves.remove(&number);
            }
            Ok((part, done.then_some(size)))
        })?;
        if let Some(size) = done {
            self.tell(0, Happening::Ended(number, Ending::Done(size)));
        }
        Ok(part)
    }

    fn start_task(
        self: &Arc<Self>,
        rights: &Arc<dyn Rights>,
        work: v3::Work,
        params: Vec<u8>,
    ) -> Answered<u64> {
        if params.len() > MAX_PARAMS {
            let why = format!("a task takes at most {MAX_PARAMS} bytes");
            return Err(Refused::invalid(why));
        }
        if let v3::Work::Service { service, operation } = &work {
            let kind = v3::operation(*service, operation)?;
            self.allowed(rights, *service, kind)?;
        }
        let number = self.show(|inner| {
            if inner.tasks.len() >= MAX_TASKS && !inner.let_go_of_a_failed_task() {
                let why = format!("{MAX_TASKS} tasks are open already; read or cancel one");
                return Err(Refused::unavailable(why));
            }
            let number = inner.next_number();
            inner.tasks.insert(number, Task::default());
            Ok(number)
        })?;
        let (screen, rights) = (Arc::downgrade(self), rights.clone());
        let sink = screen.clone();
        let said: Said = Arc::new(move |bytes| {
            sink.upgrade()
                .is_some_and(|screen| screen.task_said(number, bytes))
        });
        let running = tokio::spawn(async move {
            let Some(own) = screen.upgrade() else { return };
            let limit = Duration::from_secs(TASK_SECONDS);
            let work = async {
                match work {
                    v3::Work::Provider {
                        resource,
                        operation,
                        grant,
                    } => {
                        let answer = rights.invoke(resource, operation, grant, params, limit);
                        said(&answer.await?);
                    }
                    v3::Work::Service { service, operation } => {
                        let answer =
                            own.ask(&rights, service, operation, params, said.clone(), true);
                        said(&answer.await?);
                    }
                }
                Ok(())
            };
            let late = || Refused::new(Why::Timeout, "the task took longer than 30 minutes");
            let mut work = std::pin::pin!(tokio::time::timeout(limit, work));
            let ended = loop {
                tokio::select! {
                    ended = &mut work => break ended.unwrap_or_else(|_| Err(late())),
                    () = tokio::time::sleep(STILL_THERE) => own.still_there(number),
                }
            };
            own.task_ended(number, ended);
        });
        self.show(|inner| {
            if let Some(task) = inner.tasks.get_mut(&number) {
                task.running = Some(state::Running(running.abort_handle()));
            }
            Ok(())
        })?;
        Ok(number)
    }

    fn task_said(&self, number: u64, bytes: &[u8]) -> bool {
        let moved = self.show(|inner| {
            let gone = || Refused::not_found("this task has ended");
            let task = inner.tasks.get_mut(&number).filter(|task| !task.ended);
            let task = task.ok_or_else(gone)?;
            if task.result.len() + bytes.len() > MAX_RESULT {
                return Err(Refused::invalid("the task brought more than 16 MiB"));
            }
            task.result.extend_from_slice(bytes);
            let due = !bytes.is_empty() && task.moved.is_none_or(|at| at.elapsed() >= MOVED_EVERY);
            if due {
                task.moved = Some(Instant::now());
            }
            Ok(due.then_some(task.result.len() as u64))
        });
        match moved {
            Ok(Some(done)) => self.tell(0, Happening::Moved(number, done, None)),
            Ok(None) => {}
            Err(why) => {
                self.task_ended(number, Err(why));
                return false;
            }
        }
        true
    }

    fn still_there(&self, number: u64) {
        let inner = self.inner();
        let running = inner.tasks.get(&number).filter(|task| !task.ended);
        let done = running.map(|task| task.result.len());
        drop(inner);
        if let Some(done) = done {
            self.tell(0, Happening::Moved(number, done as u64, None));
        }
    }

    fn task_ended(&self, number: u64, ended: Answered) {
        let ending = self.show(|inner| {
            let Some(task) = inner.tasks.get_mut(&number).filter(|task| !task.ended) else {
                return Ok(None);
            };
            Ok(Some(match ended {
                Ok(()) => {
                    task.ended = true;
                    Ending::Done(task.result.len() as u64)
                }
                Err(why) => {
                    inner.task_failed(number, &why);
                    Ending::Failed(why)
                }
            }))
        });
        if let Ok(Some(ending)) = ending {
            self.tell(0, Happening::Ended(number, ending));
        }
    }

    fn allowed(&self, rights: &Arc<dyn Rights>, service: Service, kind: Kind) -> Answered {
        match !service.needs_a_right() || rights.allows(&service.resource(), kind.action()) {
            true => Ok(()),
            false => Err(Refused::denied(format!(
                "the person did not allow this app to {} {}",
                if kind == Kind::Read { "read" } else { "change" },
                service.name()
            ))),
        }
    }

    /// The same once Home may have done what the person said yes to. An app that
    /// lost its right hears nothing of the answer, and not that nothing was done.
    fn still_allowed(&self, rights: &Arc<dyn Rights>, service: Service, kind: Kind) -> Answered {
        let said = self.allowed(rights, service, kind);
        said.map_err(|why| match kind {
            Kind::HomeAsks => {
                let said = format!("{}, and Home may have done it before", why.said);
                Refused::new(Why::Internal, said)
            }
            Kind::Read | Kind::Change => why,
        })
    }

    /// One operation of a service: is it on the list, did the person allow it,
    /// is there room, and does Home have to ask first?
    async fn ask(
        &self,
        rights: &Arc<dyn Rights>,
        service: Service,
        operation: String,
        mut params: Vec<u8>,
        said: Said,
        long: bool,
    ) -> Answered<Vec<u8>> {
        let kind = v3::operation(service, &operation)?;
        self.allowed(rights, service, kind)?;
        input::check_params(&params)?;
        self.show(|inner| inner.count_call())?;
        let _open = OpenCall(self);
        let (mut who, mut consent) = (self.who.clone(), None);
        if kind == Kind::HomeAsks {
            let mut question = self
                .home
                .question(&who, service, &operation, &params)
                .await?;
            who.sign_in = question.sign_in.clone();
            if let Some(noted) = question.noted.take() {
                params = with_noted(&params, noted)?;
            }
            consent = Some(self.put_question(question).await?);
            // The person may have taken the right back while they decided. What
            // they allow in Wallet is done with their yes, before it comes here.
            match service {
                Service::Wallet => self.still_allowed(rights, service, kind)?,
                _ => self.allowed(rights, service, kind)?,
            }
        }
        let place =
            if service == Service::Library && matches!(operation.as_str(), "show" | "share-with") {
                self.show(|inner| inner.use_newest_press())?
            } else {
                // Settings opens a page of Home without a press of its own, and in
                // no window at all when nobody did anything yet.
                let page = self.inner().last_page.clone();
                if page.is_none() && (service, operation.as_str()) == (Service::Settings, "open") {
                    return Err(Refused::denied(NEEDS_PRESS));
                }
                state::Pressed { window: 0, page }
            };
        let named = (service, operation.as_str());
        let answer = async {
            if named == (Service::Library, "keep") {
                return self.keep_given(rights, &params).await;
            }
            let answer = self
                .home
                .ask(&who, service, &operation, params, consent, said);
            let answer = answer.await?;
            match named {
                (Service::Library, "open" | "pack") => self.hold(answer).await,
                _ => Ok(answer),
            }
        };
        let answer = match long {
            true => answer.await,
            false => {
                let late = || Refused::new(Why::Timeout, "Home gave no answer in 30 seconds");
                let limit = Duration::from_secs(SERVICE_SECONDS);
                let answer = tokio::time::timeout(limit, answer).await;
                answer.unwrap_or_else(|_| Err(late()))
            }
        }?;
        if !long && answer.len() > MAX_ANSWER {
            return Err(Refused::invalid("the answer is over its size limit"));
        }
        self.still_allowed(rights, service, kind)?;
        match named {
            (Service::Library, "show" | "share-with") | (Service::Settings, "open") => {
                self.home_shows(&place, &answer)?;
                Ok(b"{}".to_vec())
            }
            _ => Ok(answer),
        }
    }

    /// Something that Home's page opens itself, such as a file in its app.
    fn home_shows(&self, place: &state::Pressed, answer: &[u8]) -> Answered {
        let unusable = |_| Refused::new(Why::Internal, "Home gave no usable answer");
        let target: serde_json::Value = serde_json::from_slice(answer).map_err(unusable)?;
        self.show(|inner| {
            inner.notice(place, serde_json::json!({ "home_opens": target }));
            Ok(())
        })
    }

    /// Notes the file that Home handed over, and takes its place out of the
    /// answer: the app gets the grant alone.
    fn opened(&self, answer: Vec<u8>) -> Answered<Vec<u8>> {
        #[derive(Deserialize)]
        #[serde(crate = "elastos_common::worker_load::app::serde")]
        struct Opened {
            file: FileRef,
            resource: String,
        }
        let unusable = |_| Refused::new(Why::Internal, "Home gave no usable answer");
        let opened: Opened = serde_json::from_slice(&answer).map_err(unusable)?;
        let told = library::told(&opened.file);
        self.show(|inner| {
            inner.hold_file(opened.file, opened.resource, true);
            Ok(())
        })?;
        Ok(told)
    }

    /// Whether this run got the file of this name from Home or from the person,
    /// and may still read it.
    pub fn has_given(&self, rights: &Arc<dyn Rights>, name: &str) -> bool {
        let (lies_here, held) = {
            let inner = self.inner();
            let lies_here = inner.uploads.get(name).is_some_and(|it| it.given);
            (lies_here, inner.files.contains_key(name))
        };
        (lies_here || held && rights.reads(name)) && self.still_opened(rights, name, "read").is_ok()
    }

    /// The files among these that the app may read now. Asked before the
    /// screen is locked: the grant book is locked while a grant ends, and then
    /// waits for the screen.
    fn readable<'a>(
        &self,
        rights: &Arc<dyn Rights>,
        grants: impl Iterator<Item = &'a str>,
    ) -> HashSet<String> {
        let lies_here = |grant: &str| self.inner().uploads.get(grant).is_some_and(|it| it.given);
        let may = grants.filter(|grant| {
            (lies_here(grant) || rights.reads(grant))
                && self.still_opened(rights, grant, "read").is_ok()
        });
        may.map(str::to_owned).collect()
    }

    /// Puts Home's question in front of the person and waits for their answer.
    async fn put_question(&self, question: Question) -> Answered<serde_json::Value> {
        let (answer, answered) = tokio::sync::oneshot::channel();
        let number = self.show(|inner| Ok(inner.put_question(&question, answer)))?;
        let _open = OpenQuestion(self, number);
        let limit = Duration::from_secs(QUESTION_SECONDS);
        // Only the window of that sign-in can answer. When the person signed
        // out there, the others get their app back and do not wait for it.
        let nobody_left = async {
            let Some(sign_in) = &question.sign_in else {
                return std::future::pending().await;
            };
            // One look can meet a record that is being written, so it takes two
            // in a row.
            let mut before = false;
            loop {
                let ended = matches!(self.home.sign_in_ended(sign_in).await, Ok(true));
                if ended && before {
                    return;
                }
                before = ended;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        let said = tokio::select! {
            biased;
            said = tokio::time::timeout(limit, answered) => said,
            () = nobody_left => {
                let why = "the person signed out of the window in which Home asked";
                return Err(Refused::new(Why::Timeout, why));
            }
        };
        match said {
            Ok(Ok(Some(consent))) => Ok(consent),
            Ok(Ok(None)) => Err(Refused::denied("the person said no")),
            Ok(Err(_)) => Err(closed()),
            Err(_) => Err(Refused::new(Why::Timeout, "the person did not answer")),
        }
    }

    /// What the person said to Home's question in a window of this sign-in:
    /// `None` is no. Only the sign-in that Home asked can answer it. The other
    /// one can neither allow it nor end it: Home may be doing it already.
    pub fn answer(
        &self,
        number: u64,
        consent: Option<serde_json::Value>,
        sign_in: &str,
    ) -> Answered {
        let answer = self.show(|inner| {
            let asked = inner.questions.get(&number);
            if asked.is_some_and(|asked| asked.is_elsewhere(sign_in)) {
                let why = "Home asks this in another window of this app";
                return Err(Refused::denied(why));
            }
            let question = inner.questions.remove(&number);
            question.ok_or_else(|| Refused::not_found("this question has ended"))
        })?;
        let _ = answer.answer.send(consent);
        Ok(())
    }

    /// Whether Home asked this in the window of another sign-in.
    pub fn is_asked_elsewhere(&self, number: u64, sign_in: &str) -> bool {
        let inner = self.inner();
        let asked = inner.questions.get(&number);
        asked.is_some_and(|asked| asked.is_elsewhere(sign_in))
    }

    /// One of Home's services has something new for this person, and this app
    /// may read it.
    pub fn service_changed(&self, service: Service) {
        let rights = self.rights.lock().expect("rights").clone();
        let reads = |rights: Arc<dyn Rights>| {
            !service.needs_a_right() || rights.allows(&service.resource(), "read")
        };
        if rights.is_some_and(reads) {
            self.tell(0, Happening::ServiceChanged(service.name().into()));
        }
    }

    /// A background page still asks for news when all windows are put away.
    pub fn has_visible_window(&self) -> bool {
        self.inner().windows.values().any(|it| it.shown.is_some())
    }

    /// What changed on the screen since `after`, for Home's page. Waits up to
    /// `wait` when nothing did. `None` once the app has stopped.
    pub async fn look(&self, after: u64, wait: Duration) -> Option<serde_json::Value> {
        self.look_window(0, after, wait, None).await
    }

    /// All pages see the window list. Each handles its own notices, and those of
    /// another `sign_in` of the person are not among them.
    pub async fn look_window(
        &self,
        window: u32,
        after: u64,
        wait: Duration,
        sign_in: Option<&str>,
    ) -> Option<serde_json::Value> {
        if after == 0 {
            self.inner().page_begins();
        }
        let _look = Looking::begin(self)?;
        let mut revision = self.revision.subscribe();
        let until = Instant::now() + wait.min(LONGEST_LOOK);
        loop {
            revision.mark_unchanged();
            {
                let mut inner = self.inner();
                if inner.closed {
                    return None;
                }
                if inner.revision > after || Instant::now() >= until {
                    return Some(inner.view(window, after, sign_in));
                }
            }
            let _ = tokio::time::timeout_at(until, revision.changed()).await;
        }
    }

    /// The bytes of a picture the app gave.
    pub fn picture(&self, name: &str) -> Option<(String, Vec<u8>)> {
        let inner = self.inner();
        let picture = inner.pictures.get(name).filter(|it| it.is_whole())?;
        Some((picture.media_type.clone(), picture.bytes.clone()))
    }

    /// A picture in an uploaded file, whole. `None`: it is no upload.
    fn uploaded_picture(&self, grant: &str) -> Option<Answered<Vec<u8>>> {
        let mut inner = self.inner();
        let upload = inner.uploads.get_mut(grant).filter(|it| it.given)?;
        if upload.size > MAX_FILE_PICTURE as u64 {
            return Some(Err(Refused::invalid("this picture is over 32 MiB")));
        }
        let Some(spool) = upload.spool.as_mut() else {
            let why = "Home is keeping this picture in Library";
            return Some(Err(Refused::unavailable(why)));
        };
        if let Some(brought) = &mut upload.brought {
            brought.read_at = Instant::now();
        }
        let mut whole = Vec::with_capacity(upload.size as usize);
        while (whole.len() as u64) < upload.size {
            let left = (upload.size as usize - whole.len()).min(MAX_PART);
            match spool.read(whole.len() as u64, left) {
                Ok(part) if !part.is_empty() => whole.extend(part),
                Ok(_) => return Some(Err(Refused::unavailable("the file is not whole"))),
                Err(why) => return Some(Err(why)),
            }
        }
        if let Some(brought) = &mut upload.brought {
            brought.whole = true;
        }
        Some(Ok(whole))
    }

    /// The picture in a file the app was handed, whole.
    pub async fn file_picture(&self, grant: &str) -> Answered<Vec<u8>> {
        let rights = self.rights.lock().expect("rights").clone();
        let rights = rights.ok_or_else(closed)?;
        self.still_opened(&rights, grant, "read")?;
        if let Some(uploaded) = self.uploaded_picture(grant) {
            return uploaded;
        }
        let mut whole = Vec::new();
        loop {
            let part = rights
                .read(grant, whole.len() as u64, MAX_PART as u32)
                .await?;
            if part.bytes.is_empty() {
                return Ok(whole);
            }
            if whole.len() + part.bytes.len() > MAX_FILE_PICTURE {
                return Err(Refused::invalid("this picture is over 32 MiB"));
            }
            whole.extend(part.bytes);
        }
    }

    /// Whether the screen shows this picture now. A page gets no other.
    pub fn shows_picture(&self, picture: &Picture) -> bool {
        self.inner().shows_picture(picture)
    }

    /// The next picture or sound of a surface, for the page that shows it.
    /// `first` begins anew: what this page missed cannot be put together.
    pub async fn next_media(&self, window: u32, id: &str, first: bool) -> Option<Vec<u8>> {
        self.inner().surface(window, id).ok()?;
        let name = (window, id.to_owned());
        if first {
            self.media.begin(&name);
        }
        self.media.next(name).await
    }
}

/// A Home that keeps nothing and has no services: the preview of an app on
/// its maker's computer. Files wait in memory.
pub struct BareHome;

const BARE: &str = "this Home has no services";

/// A file in memory.
#[derive(Default)]
pub struct InMemory(Vec<u8>);

impl Spool for InMemory {
    fn write(&mut self, from: u64, part: &[u8]) -> Answered {
        if from != self.0.len() as u64 {
            return Err(Refused::invalid("the parts of a file come in order"));
        }
        self.0.extend_from_slice(part);
        Ok(())
    }

    fn read(&mut self, from: u64, max: usize) -> Answered<Vec<u8>> {
        let start = usize::try_from(from)
            .unwrap_or(usize::MAX)
            .min(self.0.len());
        let end = start.saturating_add(max).min(self.0.len());
        Ok(self.0[start..end].to_vec())
    }
}

impl ScreenHome for BareHome {
    fn spool<'a>(&'a self, _: &'a Who, _: u64) -> Later<'a, Box<dyn Spool>> {
        Box::pin(async { Ok(Box::new(InMemory::default()) as Box<dyn Spool>) })
    }

    fn question<'a>(
        &'a self,
        _: &'a Who,
        _: Service,
        _: &'a str,
        _: &'a [u8],
    ) -> Later<'a, Question> {
        Box::pin(async { Err(Refused::unavailable(BARE)) })
    }

    fn used_in(&self, _: &Who, _: &str) {}

    fn sign_in_ended<'a>(&'a self, _: &'a str) -> Later<'a, bool> {
        Box::pin(async { Err(Refused::unavailable(BARE)) })
    }

    fn ask<'a>(
        &'a self,
        _: &'a Who,
        _: Service,
        _: &'a str,
        _: Vec<u8>,
        _: Option<serde_json::Value>,
        _: Said,
    ) -> Later<'a, Vec<u8>> {
        Box::pin(async { Err(Refused::unavailable(BARE)) })
    }

    fn keep<'a>(
        &'a self,
        _: &'a Who,
        _: &'a NewFile,
        _: &'a Destination,
        _: &'a mut dyn Spool,
    ) -> Later<'a, Option<String>> {
        Box::pin(async { Err(Refused::unavailable("this Home has no Library")) })
    }

    fn packed<'a>(&'a self, _: &'a Who, _: &'a str, _: u64) -> Later<'a, Vec<u8>> {
        Box::pin(async { Err(Refused::unavailable(BARE)) })
    }
}

/// A page that waits for news is a person who looks.
struct Looking<'a>(&'a AppScreen);

impl<'a> Looking<'a> {
    fn begin(screen: &'a AppScreen) -> Option<Self> {
        {
            let mut inner = screen.inner();
            if inner.closed {
                return None;
            }
            inner.lookers += 1;
        }
        let look = Self(screen);
        screen.settle_work();
        Some(look)
    }
}

impl Drop for Looking<'_> {
    fn drop(&mut self) {
        let itself = self.0.me.clone();
        {
            let mut inner = self.0.inner();
            // A stop forgets who looked, and an app that closed has no lookers left.
            inner.lookers = inner.lookers.saturating_sub(1);
            inner.looked = Some(Instant::now());
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                tokio::time::sleep(LOOKS_AGAIN).await;
                if let Some(screen) = itself.upgrade() {
                    screen.settle_work();
                }
            });
        }
    }
}

#[cfg(test)]
mod tests;
