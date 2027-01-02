//! The library for an app with the larger screen, `elastos:ui@0.3`.
//!
//! An app is a type with [`App`] and one line, `export_screen_app!(MyApp);`.
//! It says what its screen is now; the library sends Home only what differs,
//! brings the rows of long lists when Home asks for them, and hands the app
//! what the person did. `docs/UI_V03.md` is the contract with every limit.

mod build;
mod export;
#[cfg(any(test, feature = "fake"))]
pub mod fake;

use std::collections::BTreeMap;
use std::future::Future;

pub use build::{Made, Screen};
pub use elastos_frame_rules::v3 as words;
pub use elastos_frame_rules::v3::{
    Arrangement, Badge, Call, ChoiceLook, Column, ColumnWidth, Dropped, Drops, Ending, FileRef,
    FormValue, Happening, Inputs, KeyPress, Mark, MenuItem, MomentLook, NewFile, OptionRow, Pad,
    Picture, Pixels, Pointer, PointerKind, Refused, Reply, Row, Service, Size, Span, Style, Target,
    TextPart, TextRole, Tone, Value, Why, WindowSpec, WindowWidth, Work,
};

use words::{arranged, check_screen, difference, follow_if_fits, Element, RowsPart};
#[cfg(any(test, feature = "fake"))]
use words::{edited, Edit};

pub type Answer<T = ()> = Result<T, Refused>;

/// What Home tells the app, or the person did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Home opened the app, or opened it again while it runs, with this start
    /// value: a JSON object.
    Started(Vec<u8>),
    /// Home took a permission back. Its id is good for nothing any more.
    GrantEnded(String),
    /// Something of the list in the contract.
    Did(words::Event),
}

impl Event {
    /// An event of the first window, for tests.
    pub fn of(what: Happening) -> Self {
        Self::Did(words::Event {
            window: 0,
            press: None,
            what,
        })
    }

    pub fn window(&self) -> u32 {
        match self {
            Self::Did(event) => event.window,
            _ => 0,
        }
    }

    /// The press behind this event. It is good once, for 10 seconds, for a
    /// copy, a save or another app.
    pub fn press(&self) -> Option<u64> {
        match self {
            Self::Did(event) => event.press,
            _ => None,
        }
    }

    pub fn what(&self) -> Option<&Happening> {
        match self {
            Self::Did(event) => Some(&event.what),
            _ => None,
        }
    }

    /// The button or menu item that was pressed.
    pub fn pressed(&self) -> Option<&str> {
        match self.what()? {
            Happening::Pressed(id) => Some(id),
            _ => None,
        }
    }

    /// What was written in this field.
    pub fn typed(&self, id: &str) -> Option<&str> {
        match self.what()? {
            Happening::Typed(own, text) if own == id => Some(text),
            _ => None,
        }
    }

    pub fn toggled(&self, id: &str) -> Option<bool> {
        match self.what()? {
            Happening::Toggled(own, on) if own == id => Some(*on),
            _ => None,
        }
    }

    pub fn chosen(&self, id: &str) -> Option<&[String]> {
        match self.what()? {
            Happening::Chosen(own, keys) if own == id => Some(keys),
            _ => None,
        }
    }

    pub fn slid(&self, id: &str) -> Option<i64> {
        match self.what()? {
            Happening::Slid(own, value) if own == id => Some(*value),
            _ => None,
        }
    }

    /// The values of a form that was sent.
    pub fn sent(&self, id: &str) -> Option<&[FormValue]> {
        match self.what()? {
            Happening::FormSent(own, values) if own == id => Some(values),
            _ => None,
        }
    }

    pub fn row_opened(&self, id: &str) -> Option<&str> {
        match self.what()? {
            Happening::RowOpened(own, key) if own == id => Some(key),
            _ => None,
        }
    }

    /// The button or menu item of a row, and the row.
    pub fn row_pressed(&self, id: &str) -> Option<(&str, &str)> {
        match self.what()? {
            Happening::RowPressed(own, key, item) if own == id => Some((item, key)),
            _ => None,
        }
    }

    pub fn rows_chosen(&self, id: &str) -> Option<&[String]> {
        match self.what()? {
            Happening::RowsChosen(own, keys) if own == id => Some(keys),
            _ => None,
        }
    }

    /// The files a person chose with this button or dropped on this element.
    pub fn files(&self, id: &str) -> Option<&[FileRef]> {
        match self.what()? {
            Happening::FilesChosen(own, files) if own == id => Some(files),
            Happening::DroppedOn(own, _, Dropped::Files(files)) if own == id => Some(files),
            _ => None,
        }
    }

    pub fn confirmed(&self, id: &str) -> bool {
        matches!(self.what(), Some(Happening::Confirmed(own)) if own == id)
    }

    /// The way out of a dialog, back in a split, or the stop of a progress.
    pub fn left(&self, id: &str) -> bool {
        matches!(self.what(), Some(Happening::Left(own)) if own == id)
    }

    /// How far a task or a save is: done, and of how much.
    pub fn moved(&self, number: u64) -> Option<(u64, Option<u64>)> {
        match self.what()? {
            Happening::Moved(own, done, of) if *own == number => Some((*done, *of)),
            _ => None,
        }
    }

    pub fn ended(&self, number: u64) -> Option<&Ending> {
        match self.what()? {
            Happening::Ended(own, ending) if *own == number => Some(ending),
            _ => None,
        }
    }
}

/// The text of a sent form's field.
pub fn text_in<'a>(values: &'a [FormValue], id: &str) -> Option<&'a str> {
    values.iter().find_map(|sent| match &sent.value {
        Value::Text(text) if sent.id == id => Some(text.as_str()),
        _ => None,
    })
}

/// An app: its state, what its screen is, and how an event changes it.
pub trait App {
    /// The whole screen of this window for the state of now. It is asked for
    /// at the start and after events; say it anew each time.
    fn screen(&self, window: u32, page: &mut Screen);

    /// Change the state. An error ends the app, and Home shows its text.
    /// Write it as `async fn on_event<H: Home>(..)`.
    fn on_event<H: Home>(&mut self, event: Event, home: &mut H)
        -> impl Future<Output = Answer<()>>;

    /// What the person did on a screen that the app has replaced since: they
    /// pressed "Yes" to one question, and another one stands there by now. The
    /// app must not take it for an answer to that. It comes here instead, so
    /// that an app can keep what somebody wrote. Without this function nothing
    /// is done.
    fn late(&mut self, event: words::Event) {
        let _ = event;
    }

    /// The rows of a list from `first` on. Home asks for those a person comes
    /// to see. Fewer than `count` is fine: Home asks for the rest. When some of
    /// them are not here, `rows-wanted` also comes to [`App::on_event`], for a
    /// list that lives in Home: the app asks for that part and gives it with
    /// [`Home::put_rows`].
    fn rows(&self, window: u32, list: &str, first: u32, count: u32) -> Vec<Row> {
        let _ = (window, list, first, count);
        Vec::new()
    }

    /// The windows that are open: 0, and what [`Home::open_window`] answered,
    /// until `window-closed` comes for it.
    fn windows(&self) -> Vec<u32> {
        vec![0]
    }

    /// Whether [`App::beat`] is called again and again, as a game wants it.
    fn is_live(&self) -> bool {
        false
    }

    /// How many milliseconds this app can wait for the person before it wants
    /// [`App::beat`]: for something it looks at now and then. None waits until
    /// something happens.
    fn wakes_in(&self) -> Option<u64> {
        None
    }

    /// One step of an app that moves by itself. It should wait in
    /// [`Home::show`], which keeps the time.
    fn beat<H: Home>(&mut self, home: &mut H) -> impl Future<Output = Answer<()>> {
        let _ = home;
        async { Ok(()) }
    }
}

/// A permission the person gave.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grant {
    pub id: String,
    pub resource: String,
}

/// Everything an app asks of Home. A program has the real one, a test
/// [`fake::FakeHome`].
pub trait Home {
    /// One call of the interface. The functions below are easier.
    fn call(&self, call: Call, bytes: Vec<u8>) -> impl Future<Output = Answer<(Reply, Vec<u8>)>>;

    /// Asks the person for a right, such as `elastos://home/contacts` to
    /// `read`. The manifest has to list it in `asks`.
    fn allow(
        &self,
        resource: &str,
        action: &str,
        reason: &str,
    ) -> impl Future<Output = Answer<Grant>>;

    /// A call to a provider that answers within 2 seconds. A longer one is a
    /// task.
    fn invoke(
        &self,
        resource: &str,
        operation: &str,
        grant: &str,
        params: Vec<u8>,
    ) -> impl Future<Output = Answer<Vec<u8>>>;

    /// Runs one of the app's own parts, as its signed record names it. The app
    /// checks all of them itself before the first one, see
    /// [`parts`](crate::parts), and Home checks them too.
    fn run_part(&self, name: &str, input: Vec<u8>) -> impl Future<Output = Answer<Vec<u8>>>;

    /// The name of a file that this app holds, for the params of a call that is
    /// about the file. It is good in this run alone. The file in an answer has
    /// such a name too, as its `resource`: [`Home::allow`] with it gives the
    /// right to `read` that file, and nobody is asked again.
    fn name_of(&self, file: &str) -> Answer<String> {
        Ok(format!("{}{file}", words::GIVEN))
    }

    fn sleep(&self, milliseconds: u64) -> impl Future<Output = ()>;
    /// Milliseconds since the app started.
    fn now(&self) -> u64;
    fn random(&self, bytes: u32) -> Vec<u8>;
    fn identity(&self) -> crate::IdentityContext;
    fn info(&self) -> crate::RuntimeInfo;

    // -- services ------------------------------------------------------------

    /// One operation of one of Home's services. `params` and the answer are
    /// JSON objects.
    fn ask(
        &self,
        service: Service,
        operation: &str,
        params: &str,
    ) -> impl Future<Output = Answer<String>> {
        let operation = operation.to_owned();
        let call = Call::Ask { service, operation };
        async { text(self.call(call, params.into()).await?.1) }
    }

    /// Begins a call that may go on for minutes. The answer is its number;
    /// `moved` and `ended` events follow.
    fn start(&self, work: Work, params: Vec<u8>) -> impl Future<Output = Answer<u64>> {
        self.number(Call::StartTask { work }, params)
    }

    /// Everything a task has brought by now.
    fn task_result(&self, task: u64) -> impl Future<Output = Answer<Vec<u8>>> {
        async move {
            let mut whole = Vec::new();
            loop {
                let call = Call::ReadTask {
                    task,
                    from: whole.len() as u64,
                    max: words::MAX_PART as u32,
                };
                let part = self.call(call, Vec::new()).await?.1;
                if part.is_empty() {
                    return Ok(whole);
                }
                whole.extend(part);
            }
        }
    }

    fn cancel_task(&self, task: u64) -> impl Future<Output = Answer> {
        self.done(Call::CancelTask { task }, Vec::new())
    }

    // -- the desk ------------------------------------------------------------

    fn copy(&self, press: Option<u64>, text: &str) -> impl Future<Output = Answer> {
        let text = text.as_bytes().to_vec();
        async move {
            let press = press.ok_or_else(needs_press)?;
            self.done(Call::Copy { press }, text).await
        }
    }

    /// Opens another app. `start` is a JSON object of at most 4 KiB.
    fn open_app(&self, press: Option<u64>, app: &str, start: &str) -> impl Future<Output = Answer> {
        let (app, start) = (app.to_owned(), start.as_bytes().to_vec());
        async move {
            let press = press.ok_or_else(needs_press)?;
            self.done(Call::OpenApp { press, app }, start).await
        }
    }

    fn badge(&self, count: u32) -> impl Future<Output = Answer> {
        self.done(Call::Badge { count }, Vec::new())
    }

    fn open_window(&self, title: &str, width: WindowWidth) -> impl Future<Output = Answer<u32>> {
        let title = title.to_owned();
        let window = WindowSpec { title, width };
        async { Ok(self.number(Call::OpenWindow { window }, Vec::new()).await? as u32) }
    }

    fn close_window(&self, window: u32) -> impl Future<Output = Answer> {
        self.done(Call::CloseWindow { window }, Vec::new())
    }

    /// The keyboard goes to this element.
    fn focus(&self, window: u32, id: &str) -> impl Future<Output = Answer> {
        let id = id.to_owned();
        self.done(Call::Focus { window, id }, Vec::new())
    }

    // -- text ----------------------------------------------------------------

    /// The whole text of an editor, with its revision.
    fn read_text(&self, window: u32, id: &str) -> impl Future<Output = Answer<(u64, String)>> {
        async move {
            // The person may write while the parts come. Then it begins anew.
            'whole: loop {
                let mut whole = String::new();
                let mut revision = None;
                loop {
                    let call = Call::ReadText {
                        window,
                        id: id.to_owned(),
                        from: whole.len() as u32,
                        max: words::MAX_TEXT_PART as u32,
                    };
                    let (Reply::Text(part), _) = self.call(call, Vec::new()).await? else {
                        return Err(unexpected());
                    };
                    if *revision.get_or_insert(part.revision) != part.revision {
                        continue 'whole;
                    }
                    whole.push_str(&part.text);
                    if whole.len() >= part.total as usize {
                        return Ok((part.revision, whole));
                    }
                }
            }
        }
    }

    /// Replaces the text between two places of revision `seen`. `Conflict`:
    /// the person wrote meanwhile.
    fn write_text(
        &self,
        window: u32,
        id: &str,
        seen: u64,
        (from, to): (u32, u32),
        text: &str,
    ) -> impl Future<Output = Answer<u64>> {
        let id = id.to_owned();
        let call = Call::WriteText {
            window,
            id,
            seen,
            from,
            to,
        };
        self.number(call, text.as_bytes().to_vec())
    }

    /// Fills an editor with a text of any allowed length.
    fn set_text(
        &self,
        window: u32,
        id: &str,
        seen: u64,
        old_length: u32,
        text: &str,
    ) -> impl Future<Output = Answer<u64>> {
        async move {
            let (mut seen, mut at, mut rest, mut old) = (seen, 0, text, old_length);
            loop {
                let mut cut = rest.len().min(words::MAX_TEXT_PART);
                while !rest.is_char_boundary(cut) {
                    cut -= 1;
                }
                let (part, more) = rest.split_at(cut);
                let place = (at, at + old);
                seen = self.write_text(window, id, seen, place, part).await?;
                (at, rest, old) = (at + part.len() as u32, more, 0);
                if rest.is_empty() {
                    return Ok(seen);
                }
            }
        }
    }

    fn mark_text(
        &self,
        window: u32,
        id: &str,
        seen: u64,
        marks: Vec<Mark>,
    ) -> impl Future<Output = Answer> {
        let id = id.to_owned();
        let call = Call::MarkText {
            window,
            id,
            seen,
            marks,
        };
        self.done(call, Vec::new())
    }

    fn select_text(
        &self,
        window: u32,
        id: &str,
        (from, to): (u32, u32),
    ) -> impl Future<Output = Answer> {
        let id = id.to_owned();
        let call = Call::SelectText {
            window,
            id,
            from,
            to,
        };
        self.done(call, Vec::new())
    }

    // -- rows, pictures and files --------------------------------------------

    /// Rows that changed, without being asked for. `version` is the one of the
    /// list on the screen.
    fn put_rows(
        &self,
        window: u32,
        list: &str,
        version: u64,
        first: u32,
        rows: Vec<Row>,
    ) -> impl Future<Output = Answer> {
        let part = RowsPart {
            id: list.to_owned(),
            version,
            first,
            rows,
        };
        self.done(Call::PutRows { window, part }, Vec::new())
    }

    /// Gives Home a picture. Show it as `Picture::Own(name)`.
    fn put_picture(
        &self,
        name: &str,
        media_type: &str,
        bytes: &[u8],
    ) -> impl Future<Output = Answer> {
        async move {
            let mut from = 0;
            for part in bytes.chunks(words::MAX_PART) {
                let call = Call::PutPicture {
                    name: name.to_owned(),
                    media_type: media_type.to_owned(),
                    total: bytes.len() as u32,
                    from,
                };
                self.done(call, part.to_vec()).await?;
                from += part.len() as u32;
            }
            Ok(())
        }
    }

    fn forget_picture(&self, name: &str) -> impl Future<Output = Answer> {
        let name = name.to_owned();
        self.done(Call::ForgetPicture { name }, Vec::new())
    }

    /// A part of a file the person handed over; empty at its end.
    fn read_part(&self, grant: &str, from: u64, max: u32) -> impl Future<Output = Answer<Vec<u8>>> {
        let file = grant.to_owned();
        let call = Call::ReadFile { file, from, max };
        async { Ok(self.call(call, Vec::new()).await?.1) }
    }

    /// A whole file, if it has at most `most` bytes.
    fn read_file(&self, grant: &str, most: usize) -> impl Future<Output = Answer<Vec<u8>>> {
        async move {
            let mut whole = Vec::new();
            loop {
                let max = words::MAX_PART as u32;
                let part = self.read_part(grant, whole.len() as u64, max).await?;
                if part.is_empty() {
                    return Ok(whole);
                }
                if whole.len() + part.len() > most {
                    let why = format!("this file is over {most} bytes");
                    return Err(Refused::invalid(why));
                }
                whole.extend(part);
            }
        }
    }

    /// Begins a save. Parts go in with [`Home::put_part`], and an `ended`
    /// event says that the file is kept.
    fn start_save(&self, press: Option<u64>, file: NewFile) -> impl Future<Output = Answer<u64>> {
        self.number(Call::StartSave { press, file }, Vec::new())
    }

    fn put_part(&self, save: u64, from: u64, part: Vec<u8>) -> impl Future<Output = Answer> {
        self.done(Call::PutSave { save, from }, part)
    }

    fn cancel_save(&self, save: u64) -> impl Future<Output = Answer> {
        self.done(Call::CancelSave { save }, Vec::new())
    }

    /// Saves bytes the app has at hand. The answer is the number of the save.
    fn save(
        &self,
        press: Option<u64>,
        name: &str,
        media_type: &str,
        target: Target,
        bytes: &[u8],
    ) -> impl Future<Output = Answer<u64>> {
        let file = NewFile {
            name: name.to_owned(),
            media_type: media_type.to_owned(),
            size: bytes.len() as u64,
            target,
        };
        async move {
            let save = self.start_save(press, file).await?;
            let mut from = 0;
            for part in bytes.chunks(words::MAX_PART) {
                self.put_part(save, from, part.to_vec()).await?;
                from += part.len() as u64;
            }
            Ok(save)
        }
    }

    // -- moving pictures -----------------------------------------------------

    /// Shows the next picture of a surface and waits for its turn: 60 in a
    /// second at most. `false`: nobody sees it; make the next one whole.
    fn show(
        &self,
        window: u32,
        id: &str,
        pixels: Pixels,
        area: words::Area,
        data: Vec<u8>,
    ) -> impl Future<Output = Answer<bool>> {
        let id = id.to_owned();
        let call = Call::Show {
            window,
            id,
            pixels,
            area,
        };
        async {
            match self.call(call, data).await?.0 {
                Reply::Yes(seen) => Ok(seen),
                _ => Err(unexpected()),
            }
        }
    }

    /// Plays signed 16 bit samples. The answer is how many milliseconds wait.
    fn play(
        &self,
        window: u32,
        id: &str,
        rate: u32,
        channels: u8,
        samples: Vec<u8>,
    ) -> impl Future<Output = Answer<u32>> {
        let id = id.to_owned();
        let call = Call::Play {
            window,
            id,
            rate,
            channels,
        };
        async { Ok(self.number(call, samples).await? as u32) }
    }

    // -- the two kinds of answer ---------------------------------------------

    fn done(&self, call: Call, bytes: Vec<u8>) -> impl Future<Output = Answer> {
        async { self.call(call, bytes).await.map(drop) }
    }

    fn number(&self, call: Call, bytes: Vec<u8>) -> impl Future<Output = Answer<u64>> {
        async {
            match self.call(call, bytes).await?.0 {
                Reply::Number(number) => Ok(number),
                _ => Err(unexpected()),
            }
        }
    }
}

impl From<crate::HostError> for Refused {
    fn from(error: crate::HostError) -> Self {
        use crate::HostError;
        let (why, said) = match error {
            HostError::Denied(said) => (Why::Denied, said),
            HostError::NotFound(said) => (Why::NotFound, said),
            HostError::Invalid(said) => (Why::Invalid, said),
            HostError::Unavailable(said) => (Why::Unavailable, said),
            HostError::Timeout(said) => (Why::Timeout, said),
            HostError::Conflict(said) => (Why::Conflict, said),
            HostError::Internal(said) => (Why::Internal, said),
        };
        Self::new(why, said)
    }
}

fn needs_press() -> Refused {
    Refused::denied(words::NEEDS_PRESS)
}

fn unexpected() -> Refused {
    Refused::new(Why::Internal, "Home gave an unexpected answer")
}

fn text(bytes: Vec<u8>) -> Answer<String> {
    String::from_utf8(bytes).map_err(|_| unexpected())
}

/// The events of one run. `None` ends it: the person closed the app, or Home
/// did. With `wait` it waits for the first one; without, it may answer none.
pub trait Events {
    fn next(&mut self, wait: bool) -> impl Future<Output = Option<Vec<Event>>>;

    /// Whether a whole screen replaced this window's input since Home sent it.
    fn replaced(&self, _window: u32) -> bool {
        false
    }

    /// Update the controls Home still shows for this input. A source that
    /// splits one poll across draws has to account for those draws.
    fn follow(&self, event: &words::Event, elements: &mut Vec<Element>) {
        follow_if_fits(elements, &event.what);
    }

    /// What the person did on a screen that this app has replaced since, once.
    /// The loop brings it to [`App::late`].
    fn late(&mut self) -> Vec<words::Event> {
        Vec::new()
    }
}

/// What Home has of one window.
#[derive(Default)]
struct Shown {
    title: String,
    elements: Vec<Element>,
}

impl Shown {
    /// How many rows this list says it has.
    fn rows_of(&self, list: &str) -> u32 {
        let list = self.elements.iter().find(|element| element.id == list);
        match list.map(|element| &element.body) {
            Some(words::Body::Rows(rows)) => rows.total,
            _ => 0,
        }
    }
}

/// Show the app's screens, then bring it each event until there are no more.
pub async fn run<A: App, H: Home>(app: &mut A, home: &mut H, events: &mut impl Events) -> Answer {
    let mut shown = BTreeMap::new();
    // A right can end just before the app shows its picture. Home then refuses
    // the screen, and the app hears why with the next events. So the refusal
    // waits for the end of a file in the refused update.
    let mut owed = draw(app, home, &mut shown).await?;
    loop {
        let live = app.is_live();
        let wakes = if live { None } else { app.wakes_in() };
        let batch = match wakes {
            Some(0) => events.next(false).await,
            Some(wait) => next_within(events, home.sleep(wait)).await,
            None => events.next(!live).await,
        };
        let Some(batch) = batch else {
            return owed.map_or(Ok(()), |(why, _)| Err(why));
        };
        for event in events.late() {
            // Home may still show this input even if the app declines it.
            if !events.replaced(event.window) {
                if let Some(window) = shown.get_mut(&event.window) {
                    events.follow(&event, &mut window.elements);
                }
            }
            app.late(event);
        }
        // An empty poll or a timer tick says nothing about the refusal.
        if let Some((why, files)) = owed.take_if(|_| !batch.is_empty()) {
            let ended =
                |event: &Event| matches!(event, Event::GrantEnded(id) if files.contains(id));
            if !batch.iter().any(ended) {
                return Err(why);
            }
        }
        for event in batch {
            if let Event::Did(did) = &event {
                match &did.what {
                    Happening::RowsWanted(list, version, first, count) => {
                        let wanted = (list.as_str(), *version, *first, *count);
                        let brought = bring_rows(app, home, did.window, wanted).await?;
                        let total = shown.get(&did.window).map_or(0, |it| it.rows_of(list));
                        if brought >= (*count).min(total.saturating_sub(*first)) {
                            continue;
                        }
                    }
                    Happening::WindowClosed => {
                        shown.remove(&did.window);
                    }
                    _ if !events.replaced(did.window) => {
                        if let Some(window) = shown.get_mut(&did.window) {
                            events.follow(did, &mut window.elements);
                        }
                    }
                    _ => {}
                }
            }
            app.on_event(event, home).await?;
        }
        if live || wakes.is_some() {
            app.beat(home).await?;
        }
        if owed.is_none() {
            owed = draw(app, home, &mut shown).await?;
        }
    }
}

/// The next events, or none of them once `time` is over. What Home sends
/// afterwards comes with the next question.
async fn next_within(
    events: &mut impl Events,
    time: impl Future<Output = ()>,
) -> Option<Vec<Event>> {
    let mut next = std::pin::pin!(events.next(true));
    let mut time = std::pin::pin!(time);
    std::future::poll_fn(|context| match next.as_mut().poll(context) {
        std::task::Poll::Ready(batch) => std::task::Poll::Ready(batch),
        std::task::Poll::Pending => time.as_mut().poll(context).map(|()| Some(Vec::new())),
    })
    .await
}

/// Gives Home the rows that the app has at hand. The answer is how many.
async fn bring_rows<A: App, H: Home>(
    app: &A,
    home: &H,
    window: u32,
    (list, version, first, count): (&str, u64, u32, u32),
) -> Answer<u32> {
    let mut rows = app.rows(window, list, first, count);
    rows.truncate(count as usize);
    let brought = rows.len() as u32;
    let mut first = first;
    // Rows with long texts go in several parts.
    while !rows.is_empty() {
        let mut size = 0;
        let fits = |row: &&Row| {
            let words: usize = row
                .cells
                .iter()
                .flatten()
                .map(|span| span.text.len() + 64)
                .sum();
            size += words + words::ROW_WEIGHT;
            size <= words::MAX_PART_BYTES
        };
        let count = rows.iter().take_while(fits).count();
        let rest = rows.split_off(count.clamp(1, words::MAX_PART_ROWS).min(rows.len()));
        let part = std::mem::replace(&mut rows, rest);
        let next = first + part.len() as u32;
        match home.put_rows(window, list, version, first, part).await {
            // The list left the screen while the app looked for its rows.
            Err(why) if why.why == Why::NotFound => return Ok(brought),
            answer => answer?,
        }
        first = next;
    }
    Ok(brought)
}

/// Sends what differs. The answer is a refusal that the next events explain.
async fn draw<A: App, H: Home>(
    app: &A,
    home: &H,
    shown: &mut BTreeMap<u32, Shown>,
) -> Answer<Option<(Refused, Vec<String>)>> {
    let file = |element: &Element| match &element.body {
        words::Body::Image(words::Image {
            source: Picture::File(id),
            ..
        }) => Some(id.clone()),
        _ => None,
    };
    for window in app.windows() {
        let mut page = Screen::default();
        app.screen(window, &mut page);
        let (title, elements) = page.finished();
        check_screen(&elements).map_err(Refused::invalid)?;
        let elements = arranged(elements);
        let known = shown.get(&window);
        let old_title = known.map_or("", |known| known.title.as_str());
        let mut answer = Ok(());
        let mut files = Vec::new();
        if !title.is_empty() && title != old_title {
            let title = title.clone();
            answer = home
                .done(Call::NameWindow { window, title }, Vec::new())
                .await;
        }
        if answer.is_ok() {
            let present = match known.and_then(|known| difference(&known.elements, &elements)) {
                Some(edits) if edits.is_empty() => false,
                Some(edits) => {
                    files.extend(edits.iter().filter_map(|edit| match edit {
                        words::Edit::Put(it) | words::Edit::PutBefore(it, _) => file(it),
                        words::Edit::Remove(_) => None,
                    }));
                    let call = Call::Change { window, edits };
                    answer = home.done(call, Vec::new()).await;
                    // Home may already show later input from the same poll.
                    // Send the checked screen once if the edits no longer fit.
                    answer.as_ref().is_err_and(|why| why.why == Why::Invalid)
                }
                None => true,
            };
            if present {
                files = elements.iter().filter_map(file).collect();
                let elements = elements.clone();
                let call = Call::Present { window, elements };
                answer = home.done(call, Vec::new()).await;
            }
        }
        match answer {
            Ok(()) => {
                shown.insert(window, Shown { title, elements });
            }
            Err(why) if why.why == Why::Denied && !files.is_empty() => {
                return Ok(Some((why, files)));
            }
            // The person closed it just now; the event is on its way.
            Err(why) if why.why == Why::NotFound && window != 0 => {}
            Err(why) => return Err(why),
        }
    }
    Ok(None)
}

/// `elements` after `edits`, for a fake Home.
#[cfg(any(test, feature = "fake"))]
fn after(elements: &[Element], edits: Vec<Edit>) -> Answer<Vec<Element>> {
    let elements = edited(elements.to_vec(), edits).map_err(Refused::invalid)?;
    check_screen(&elements).map_err(Refused::invalid)?;
    Ok(elements)
}

#[cfg(test)]
mod tests;
