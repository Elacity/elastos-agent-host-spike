//! Chat as an app of the library: its screens, its rows, and the way from what
//! [`Chat`] decides to the calls of Home.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

use elastos_capsule_os::v3::words::{Body, Event as Did};
use elastos_capsule_os::v3::{
    Answer, App, Ending, Event, Happening, Home, Refused, Row, Screen, Why, WindowWidth, Work,
};
use serde_json::Value;

use crate::chat::{Act, Chat, What};
use crate::facts::No;

/// Home's own Chat app, and nobody else, gets this right without a question.
const EVERYTHING: &str = "localhost://chat/app/*";
/// Questions that can take long, at once. Home allows eight tasks.
const AT_ONCE: usize = 6;
/// A pause goes by in such steps, and between them the app hears the person.
const STEP_MS: u64 = 250;
/// The pauses in which Chat still asks when its first window has closed. Home
/// waits 20 seconds for it.
const LAST_TRIES: [u64; 3] = [500, 2_000, 5_000];

/// Rows that the screen wants: which window and list, the first one, how many.
type Wanted = (u32, String, u32, u32);

pub struct Program {
    pub chat: Chat,
    opened: bool,
    read: String,
    write: String,
    wanted: RefCell<Vec<Wanted>>,
    /// Rows for the screen. They go out after the screen that has their list.
    rows: Vec<Act>,
    /// The lists as they were drawn last: their version, and how long they are.
    drawn: RefCell<BTreeMap<(u32, String), (u64, u32)>>,
    tasks: BTreeMap<u64, What>,
    /// Questions that wait until another one has its answer.
    waiting: VecDeque<(What, &'static str, Value)>,
    /// A field that gets the keyboard once it is on the screen.
    focus: Option<(u32, &'static str)>,
    last_tries: std::slice::Iter<'static, u64>,
}

impl Default for Program {
    fn default() -> Self {
        Self {
            chat: Chat::new(),
            opened: false,
            read: String::new(),
            write: String::new(),
            wanted: RefCell::default(),
            rows: Vec::new(),
            drawn: RefCell::default(),
            tasks: BTreeMap::new(),
            waiting: VecDeque::new(),
            focus: None,
            last_tries: LAST_TRIES.iter(),
        }
    }
}

/// The params of a call. A file that the person chose goes by the name that it
/// has in this run.
fn named(home: &impl Home, mut params: Value) -> Answer<Vec<u8>> {
    if let Some(Value::String(file)) = params.pointer_mut("/file/object") {
        *file = home.name_of(file)?;
    }
    Ok(params.to_string().into_bytes())
}

impl App for Program {
    fn screen(&self, window: u32, page: &mut Screen) {
        page.title(&self.chat.window_title(window));
        let mut drawn = self.drawn.borrow_mut();
        drawn.retain(|(of, _), _| *of != window);
        for element in self.chat.screen(window) {
            if let Body::Rows(list) = &element.body {
                let name = (window, element.id.clone());
                drawn.insert(name, (list.version, list.total));
            }
            let made = page.put(&element.id, element.body);
            made.parent = element.parent;
            made.shown_on = element.shown_on;
        }
    }

    fn windows(&self) -> Vec<u32> {
        self.chat.windows.keys().copied().collect()
    }

    /// The rows come from Home, so they follow with [`App::beat`].
    fn rows(&self, window: u32, list: &str, first: u32, count: u32) -> Vec<Row> {
        let wanted = (window, list.to_string(), first, count);
        self.wanted.borrow_mut().push(wanted);
        Vec::new()
    }

    fn is_live(&self) -> bool {
        !self.opened
            || self.chat.pauses()
            || self.chat.has_acts()
            || self.focus.is_some()
            || !self.rows.is_empty()
            || !self.wanted.borrow().is_empty()
    }

    async fn beat<H: Home>(&mut self, home: &mut H) -> Answer {
        if !self.opened {
            self.open(home).await;
        }
        let wanted = std::mem::take(&mut *self.wanted.borrow_mut());
        for (window, list, first, count) in &wanted {
            self.chat.wanted(*window, list, *first, *count);
        }
        if let Some((window, id)) = self.focus.take() {
            let _ = home.focus(window, id).await;
        }
        let rows = std::mem::take(&mut self.rows);
        if wanted.is_empty() && rows.is_empty() && self.chat.pauses() {
            home.sleep(STEP_MS).await;
            self.chat.waited(STEP_MS);
        }
        for act in rows {
            if let Act::Tell {
                window,
                which,
                block,
            } = act
            {
                self.tell(home, window, which, block).await;
            }
        }
        self.work(home).await
    }

    /// What there is to do for it follows with [`App::beat`].
    fn late(&mut self, event: Did) {
        self.chat.late(event);
    }

    async fn on_event<H: Home>(&mut self, event: Event, home: &mut H) -> Answer {
        // What Chat was opened for can come first. It asks for its rights before
        // it asks Home for anything else.
        if !self.opened {
            self.open(home).await;
        }
        match event {
            Event::Started(start) => {
                let start = serde_json::from_slice(&start).unwrap_or(Value::Null);
                self.chat.started(&start);
            }
            Event::GrantEnded(right) if right == self.read => {
                self.chat.not_opened(crate::chat::OVER);
            }
            Event::GrantEnded(right) if right == self.write => self.chat.may_write = false,
            Event::GrantEnded(_) => {}
            Event::Did(did) => {
                let ended = match &did.what {
                    Happening::Ended(task, ending) => {
                        let what = self.tasks.remove(task);
                        what.map(|what| (*task, what, ending.clone()))
                    }
                    _ => None,
                };
                match ended {
                    Some((task, what, ending)) => {
                        let answer = match ending {
                            Ending::Done(_) => home.task_result(task).await,
                            Ending::Failed(refused) => Err(refused),
                            Ending::Cancelled => Err(Refused::unavailable("")),
                        };
                        self.answered(what, answer);
                        if let Some((what, operation, params)) = self.waiting.pop_front() {
                            self.start(home, what, operation, params).await;
                        }
                    }
                    None => {
                        let closes = matches!(did.what, Happening::WindowClosed);
                        if closes && self.chat.closes_too_early(did.window) {
                            let left = self
                                .ask_to_the_end(home, "unsent", serde_json::json!({}))
                                .await;
                            self.chat.answered(What::Unsent, left);
                        }
                        self.chat.hear(did);
                    }
                }
            }
        }
        self.work(home).await
    }
}

impl Program {
    async fn open(&mut self, home: &impl Home) {
        self.opened = true;
        let names = home.random(12);
        self.chat.names = names.iter().map(|byte| format!("{byte:02x}")).collect();
        let read = home.allow(EVERYTHING, "read", "show your conversations");
        self.read = match read.await {
            Ok(right) => right.id,
            Err(_) => {
                let words = "Home did not let Chat show your conversations. Close Chat and open \
                    it again.";
                return self.chat.not_opened(words);
            }
        };
        // A visitor of this Home may not write.
        let write = home.allow(EVERYTHING, "write", "send your messages").await;
        self.write = write.map(|right| right.id).unwrap_or_default();
        self.chat.opened(!self.write.is_empty());
    }

    /// Does everything there is to do.
    async fn work(&mut self, home: &impl Home) -> Answer {
        loop {
            self.chat.load_a_picture();
            let acts = self.chat.take_acts();
            if acts.is_empty() {
                return Ok(());
            }
            for act in acts {
                self.act(home, act).await?;
            }
        }
    }

    fn answered(&mut self, what: What, answer: Answer<Vec<u8>>) {
        self.chat.answered(what, read(answer));
    }

    async fn invoke(&self, home: &impl Home, operation: &str, params: Value) -> Answer<Vec<u8>> {
        let (grant, resource) = self.call(operation);
        let bytes = named(home, params)?;
        home.invoke(&resource, operation, &grant, bytes).await
    }

    /// Asks until Home has answered, or until there is no time left.
    async fn ask_to_the_end(
        &mut self,
        home: &impl Home,
        operation: &str,
        params: Value,
    ) -> Result<Value, No> {
        loop {
            let answer = read(self.invoke(home, operation, params.clone()).await);
            if !matches!(&answer, Err(no) if no.passes()) {
                return answer;
            }
            let Some(wait) = self.last_tries.next() else {
                return answer;
            };
            home.sleep(*wait).await;
        }
    }

    /// The right for a call, and the name of it.
    fn call(&self, operation: &str) -> (String, String) {
        const READS: [&str; 10] = [
            "news",
            "rows",
            "person_id",
            "file_look",
            "file_read",
            "shared_look",
            "access",
            "unsent",
            "find",
            "place",
        ];
        let grant = match READS.contains(&operation) {
            true => &self.read,
            false => &self.write,
        };
        let resource = format!("{}{operation}", EVERYTHING.trim_end_matches('*'));
        (grant.clone(), resource)
    }

    async fn start(
        &mut self,
        home: &impl Home,
        what: What,
        operation: &'static str,
        params: Value,
    ) {
        let (grant, resource) = self.call(operation);
        let work = Work::Provider {
            resource,
            operation: operation.into(),
            grant: Some(grant),
        };
        let started = match named(home, params) {
            Ok(bytes) => home.start(work, bytes).await,
            Err(refused) => Err(refused),
        };
        match started {
            Ok(task) => {
                self.tasks.insert(task, what);
            }
            Err(refused) => self.answered(what, Err(refused)),
        }
    }

    /// Gives Home's screen the rows of a block. What Home has there is the list
    /// as it was drawn last, and that can be behind what Chat knows now.
    async fn tell(&mut self, home: &impl Home, window: u32, which: crate::chat::Which, block: u32) {
        let Some(part) = self.chat.part(window, which, block) else {
            return;
        };
        let name = (window, part.id.clone());
        let drawn = self.drawn.borrow().get(&name).copied();
        // A list that is not there, or not in this version, asks for its rows
        // itself once it is drawn.
        let Some((_, total)) = drawn.filter(|(version, _)| *version == part.version) else {
            return;
        };
        if part.first + part.rows.len() as u32 > total {
            // The longer list goes first. The rows follow in the next turn.
            self.rows.push(Act::Tell {
                window,
                which,
                block,
            });
            return;
        }
        // A window that closed just now needs none. Anything else that Home
        // does not take leaves its rows open, and Chat goes on.
        let put = home.put_rows(window, &part.id, part.version, part.first, part.rows);
        let _ = put.await;
    }

    async fn act(&mut self, home: &impl Home, act: Act) -> Answer {
        let mut words_for = 0;
        let done = match act {
            Act::Tell { .. } => {
                if !self.rows.contains(&act) {
                    self.rows.push(act);
                }
                Ok(())
            }
            Act::Ask {
                what,
                operation,
                params,
                long: true,
            } => {
                match self.tasks.len() < AT_ONCE {
                    true => self.start(home, what, operation, params).await,
                    false => self.waiting.push_back((what, operation, params)),
                }
                Ok(())
            }
            Act::Ask {
                what,
                operation,
                params,
                ..
            } => {
                let last = matches!(what, What::KeepText(_)) && self.chat.is_over();
                let answer = match last {
                    true => self.ask_to_the_end(home, operation, params).await,
                    false => read(self.invoke(home, operation, params).await),
                };
                self.chat.answered(what, answer);
                Ok(())
            }
            Act::StopNews => {
                let news = |what: &What| matches!(what, What::News(_));
                self.waiting.retain(|(what, ..)| !news(what));
                let asked = self.tasks.iter().filter(|(_, what)| news(what));
                let asked: Vec<u64> = asked.map(|(task, _)| *task).collect();
                for task in asked {
                    self.tasks.insert(task, What::Nothing);
                    // It may have ended just now, and then its end is on the way.
                    let _ = home.cancel_task(task).await;
                }
                Ok(())
            }
            Act::Stop(what) => {
                self.waiting
                    .retain(|(waits, ..)| !waits.is_the_same_as(&what));
                let mut asked = self.tasks.iter();
                let asked = asked.find(|(_, it)| it.is_the_same_as(&what));
                if let Some(task) = asked.map(|(task, _)| *task) {
                    // It may have ended just now, and then its end is on the way.
                    let _ = home.cancel_task(task).await;
                }
                Ok(())
            }
            Act::OpenWindow { window, talk } => {
                words_for = window;
                match home.open_window("Chat", WindowWidth::Medium).await {
                    Ok(window) => {
                        self.chat.window_opened(window, talk);
                        Ok(())
                    }
                    Err(refused) => Err(refused),
                }
            }
            // Both may be gone from the screen by now. Then nothing is lost.
            Act::Write(window) => {
                let _ = home.focus(window, "text").await;
                Ok(())
            }
            Act::Focus(window, id) => {
                self.focus = Some((window, id));
                Ok(())
            }
            Act::Copy {
                window,
                press,
                text,
            } => {
                words_for = window;
                home.copy(Some(press), &text).await
            }
            Act::OpenApp {
                window,
                press,
                app,
                start,
                otherwise,
            } => {
                let opened = home.open_app(Some(press), app, &start.to_string()).await;
                let refused = opened.err().map(|refused| refused.said);
                self.chat.app_opened(window, refused, otherwise);
                Ok(())
            }
            Act::Badge(count) => home.badge(count).await,
            Act::ReadFile {
                number,
                grant,
                from,
                max,
            } => {
                let part = home.read_part(&grant, from, max).await;
                let part = part.map_err(|refused| refused.said);
                self.chat.file_read(number, part);
                Ok(())
            }
            Act::PutPicture {
                name,
                media_type,
                bytes,
            } => {
                if home.put_picture(&name, &media_type, &bytes).await.is_err() {
                    self.chat.picture_refused(&name);
                }
                Ok(())
            }
            Act::ForgetPicture(name) => home.forget_picture(&name).await,
            Act::StartSave { press, file } => {
                let save = home.start_save(Some(press), file).await;
                self.chat.save_started(save.map_err(|refused| refused.said));
                Ok(())
            }
            Act::PutSave { save, from, part } => {
                let bytes = part.len() as u64;
                let taken = home.put_part(save, from, part).await;
                self.chat
                    .part_saved(bytes, taken.map_err(|refused| refused.said));
                Ok(())
            }
            Act::CancelSave(save) => home.cancel_save(save).await,
        };
        // The person hears why something did not happen, and Chat goes on.
        if let Err(refused) = done {
            self.chat.did_not_work(words_for, refused.said);
        }
        Ok(())
    }
}

fn read(answer: Answer<Vec<u8>>) -> Result<Value, No> {
    crate::facts::read(&answer.map_err(no)?)
}

fn no(refused: Refused) -> No {
    let code = match refused.why {
        Why::Denied => "denied",
        Why::Timeout => "timeout",
        _ => return No::silent(),
    };
    No {
        code: code.into(),
        ..No::silent()
    }
}
