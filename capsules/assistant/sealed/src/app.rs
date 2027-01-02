//! What the app knows, and how an event changes it.
//!
//! `hear` changes the state at once, so the person sees it. What takes time is
//! a [`Step`]: the loop shows the screen first and then does one step after the
//! other. Only what needs the person's press goes out inside `hear`.

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet, VecDeque};

use serde_json::{json, Value};

use crate::agents::Agents;
use crate::compose::{Composer, PutIn};
use crate::data::{self, words, Fields, Now};
use crate::home::{
    passes, Answer, Event, FileRef, Happening, Home, Refused, Service, Tone, Why, WindowWidth,
    WINDOW,
};
use crate::lines::Lines;
use crate::list::List;
use crate::models::Models;
use crate::rows::Versions;
use crate::turn::{Live, Next};
use crate::waiting::Waiting;
use crate::workspace::{self, Choice, Joined, Workspace};

pub const RECORD: &str = "localhost://assistant/workspace-v2";
const KEEPS: &str = "Assistant keeps your conversations here.";
/// How long a change waits for the next one before Home keeps it.
const SOON: u64 = 700;
const DRAFT_SOON: u64 = 2_000;
const TRIES: [u64; 4] = [3_000, 10_000, 30_000, 60_000];
/// The same while the window closes. Home waits 20 seconds for the app.
const LAST_TRIES: [u64; 3] = [500, 2_000, 5_000];
/// After this long no further try begins, however slow Home is.
const LAST_TRY_MS: u64 = 12_000;
/// How often to check a model download or a pending stop.
const LOOK_AGAIN: u64 = 3_000;
const LONGEST_WAIT: u64 = 30_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Starting,
    /// The conversations are not here, and why. Nothing is saved over them.
    Closed {
        said: String,
        may_go_on: bool,
    },
    Ready,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Chat,
    /// One message on a page of its own.
    Reading(u32),
    Settings(Page),
    Pictures,
    Waiting,
    Agents,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Models,
    Words,
}

/// What a dialog asks about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    DeleteMessage(u32),
    /// An answer is written anew, and later messages go with the old one.
    Again(u32),
    DeleteChat(String),
    RenameChat(String),
    MoveChat(String),
    /// With the conversation that goes into it.
    NewProject(Option<String>),
    RenameProject(String),
    RemoveProject(String),
    /// A long text in an editor.
    Text(Writing),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Writing {
    NewPart,
    Part(u32),
    Question(u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Load,
    Save,
    Models,
    Keep(String),
    Ask(String),
    /// A question that stood in line begins anew.
    AskInTurn(String),
    Paint(String),
    Follow(String),
    Read(u64),
    End(String),
    /// Whether this answer waits for its turn.
    Line(String),
    CheckAnswer,
    Attach(Vec<FileRef>),
    /// Puts a text into an editor that stands on the screen.
    Fill(&'static str, String),
    Focus(&'static str),
    Inbox,
    Agents,
}

/// The conversation on the screen, taken apart.
#[derive(Debug, Default)]
pub struct Open {
    pub id: String,
    pub fields: Fields,
    /// A name for each message that stays while others come and go.
    pub serials: Vec<u32>,
    pub changed: bool,
}

impl Open {
    fn studio(&self) -> bool {
        self.fields.get("mode") == Some(&json!("studio"))
    }

    /// The name of each message on the screen, by its name in the record.
    fn names(&self) -> BTreeMap<String, u32> {
        let mut names = BTreeMap::new();
        for (message, serial) in std::iter::zip(workspace::messages(&self.fields), &self.serials) {
            if let Some(id) = message.get("id").and_then(Value::as_str) {
                names.entry(id.to_string()).or_insert(*serial);
            }
        }
        names
    }

    fn chat_draft(&self) -> Option<&Value> {
        let draft = |key: &str| self.fields.get(key).filter(|value| value.is_object());
        draft("chatComposerDraft").or_else(|| {
            // In older picture conversations this field holds the picture words.
            draft("composerDraft").filter(|_| !self.studio())
        })
    }
}

/// A sentence that goes by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub text: String,
    pub tone: Tone,
    until: u64,
}

#[derive(Debug, Default)]
pub struct Saving {
    due: Option<u64>,
    tries: usize,
    /// Why the last save did not work, for the person.
    pub failed: Option<String>,
    /// Why the words in the open editor are not in the record yet. The rest is.
    pub unread: Option<String>,
    /// Two windows wrote in the same place; the person looks through it.
    pub both_kept: bool,
    /// How much room the record takes at Home, when it was saved last.
    pub size: usize,
}

/// A file that is on its way out.
#[derive(Debug, PartialEq, Eq)]
pub struct GoingOut {
    pub save: u64,
    pub name: String,
    /// It goes into Library, and not to the device.
    pub library: bool,
}

pub struct Assistant {
    pub width: WindowWidth,
    pub reading: Option<crate::turn::Reading>,
    pub shown: bool,
    pub phase: Phase,
    /// `false` for a guest: Home keeps nothing of them.
    pub keeps: bool,
    pub work: Workspace,
    pub open: Option<Open>,
    pub models: Models,
    pub view: View,
    pub asked: Option<Asked>,
    /// The name in a dialog, and what is wrong with it.
    pub name: String,
    pub problem: String,
    /// How many later messages the dialog said that go.
    pub counted: usize,
    /// The message whose question is being changed.
    pub changing: Option<String>,
    /// What stands in the editor of a long text, as the app read it last.
    pub writing: Option<String>,
    /// More was written there since.
    pub written: bool,
    /// Words that the app put into the field itself, the first ones first, until
    /// it is known that the page has them.
    pub put_in: Vec<PutIn>,
    /// A phone shows the list or the conversation.
    pub main_shown: bool,
    /// The person put the list away, for more room at a desk.
    pub list_away: bool,
    pub list: List,
    pub lines: Lines,
    pub composer: Composer,
    pub lives: Vec<Live>,
    pub queue: Vec<Next>,
    pub note: Option<Note>,
    pub saving: Saving,
    pub waiting: Waiting,
    pub agents: Agents,
    pub going_out: Vec<GoingOut>,
    pub versions: Versions,
    /// Names of the questions this run of the app has sent.
    pub sent: HashSet<String>,
    /// The rights that the person gave in this run: what for, and to do what.
    rights: BTreeMap<(String, &'static str), String>,
    steps: VecDeque<Step>,
    now: u64,
    /// The time of day at one point of the app's own clock.
    clock: Option<(u64, u64)>,
    looked: u64,
    serial: u32,
    /// What other apps opened Assistant with, and it has not looked at yet.
    starts: VecDeque<Value>,
    /// The window closed, so there is no later for what is not kept now.
    ending: bool,
    /// The screen of now went to Home.
    pub drawn: Cell<bool>,
}

fn said_by(refused: &Refused) -> String {
    data::cut_bytes(refused.said.trim(), 600).to_string()
}

impl Default for Assistant {
    fn default() -> Self {
        Self {
            width: WindowWidth::Wide,
            reading: None,
            shown: true,
            phase: Phase::Starting,
            keeps: true,
            work: Workspace::default(),
            open: None,
            models: Models::default(),
            view: View::default(),
            asked: None,
            name: String::new(),
            problem: String::new(),
            counted: 0,
            changing: None,
            writing: None,
            written: false,
            put_in: Vec::new(),
            main_shown: true,
            list_away: false,
            list: List::default(),
            lines: Lines::default(),
            composer: Composer::default(),
            lives: Vec::new(),
            queue: Vec::new(),
            note: None,
            saving: Saving::default(),
            waiting: Waiting::default(),
            agents: Agents::default(),
            going_out: Vec::new(),
            versions: Versions::default(),
            sent: HashSet::new(),
            rights: BTreeMap::new(),
            steps: VecDeque::from([Step::Load]),
            now: 0,
            clock: None,
            looked: 0,
            serial: 0,
            starts: VecDeque::new(),
            ending: false,
            drawn: Cell::new(false),
        }
    }
}

/// Whether an operation of one of Home's services changes something.
fn action(operation: &str) -> &'static str {
    let changes = [
        "begin",
        "end",
        "keep",
        "stop-agent",
        "answer",
        "refuse",
        "open",
    ];
    if changes.contains(&operation) {
        "write"
    } else {
        "read"
    }
}

impl Assistant {
    // ---- time, names, steps ----

    pub fn time(&self) -> Now {
        Now(self
            .clock
            .map(|(at, own)| at + self.now.saturating_sub(own)))
    }

    /// Home tells the time with its answers.
    pub fn hear_time(&mut self, answer: &Value) {
        let at = data::number(answer.get("at"));
        if at > 0 {
            self.clock = Some((at, self.now));
        }
    }

    pub fn own_now(&self) -> u64 {
        self.now
    }

    pub fn next_serial(&mut self) -> u32 {
        self.serial += 1;
        self.serial
    }

    pub fn new_id(&self, home: &impl Home, before: &str) -> String {
        let bytes = home.random(12);
        let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        format!("{before}-{hex}")
    }

    pub fn later(&mut self, step: Step) {
        if !self.steps.contains(&step) {
            self.steps.push_back(step);
        }
    }

    /// The next step is for an element of a screen that Home does not have yet.
    pub fn waits_for_screen(&self) -> bool {
        let next = self.steps.front();
        !self.drawn.get() && matches!(next, Some(Step::Fill(..) | Step::Focus(_)))
    }

    pub fn has_steps(&self) -> bool {
        !self.steps.is_empty()
    }

    /// The next thing the app waits for by itself.
    pub fn wait(&self) -> u64 {
        let note = self.note.as_ref().map(|note| note.until);
        let looks = (self.shown && (self.looks_again() || self.agent_busy()))
            .then_some(self.looked + LOOK_AGAIN);
        let next = [
            self.saving.due,
            note,
            looks,
            self.next_in_line(),
            self.next_partial(),
            self.reading_due(),
        ];
        let next = next.into_iter().flatten().min();
        let wait = next.map_or(LONGEST_WAIT, |at| at.saturating_sub(self.now));
        wait.min(LONGEST_WAIT)
    }

    fn looks_again(&self) -> bool {
        let chosen = self.models.chosen(&self.choice());
        let ready = chosen.is_some_and(|model| model.ready);
        !ready && (self.models.getting().is_some() || self.models.is_looking())
    }

    fn agent_busy(&self) -> bool {
        self.view == View::Agents
            && self
                .agents
                .all
                .iter()
                .any(|agent| matches!(agent.state.as_str(), "running" | "stopping"))
    }

    /// What is due by now.
    pub fn tick(&mut self, now: u64) {
        self.now = self.now.max(now);
        if self.saving.due.is_some_and(|due| due <= self.now) {
            self.saving.due = None;
            self.later(Step::Save);
        }
        if self.next_partial().is_some_and(|due| due <= self.now) {
            self.later(Step::Save);
        }
        if self
            .note
            .as_ref()
            .is_some_and(|note| note.until <= self.now)
        {
            self.note = None;
        }
        if self.shown && self.looked + LOOK_AGAIN <= self.now {
            if self.looks_again() {
                self.looked = self.now;
                self.later(Step::Models);
            }
            if self.agent_busy() {
                self.looked = self.now;
                self.later(Step::Agents);
                self.later(Step::Inbox);
            }
        }
        for chat in self.out_of_line() {
            self.later(Step::AskInTurn(chat));
        }
        if self.reading_due().is_some_and(|at| at <= self.now) {
            self.later(Step::CheckAnswer);
        }
        for run in self.lines_due() {
            self.later(Step::Line(run));
        }
    }

    pub fn say(&mut self, text: impl Into<String>, tone: Tone) {
        let stays = if tone == Tone::Bad { 12_000 } else { 5_000 };
        self.note = Some(Note {
            text: data::cut_bytes(&data::plain(&text.into()), 1_000).to_string(),
            tone,
            until: self.now + stays,
        });
    }

    pub fn refused(&mut self, refused: &Refused) {
        let said = match refused.said.trim() {
            "" => "Home could not do this. Try again.",
            said => said,
        };
        self.say(said, Tone::Bad);
    }

    // ---- rights ----

    /// A right, asked for once in a run. After a no the person can press again,
    /// and is asked again.
    async fn allowed(
        &mut self,
        home: &impl Home,
        resource: &str,
        action: &'static str,
        why: &str,
    ) -> Answer<String> {
        let name = (resource.to_string(), action);
        if let Some(grant) = self.rights.get(&name) {
            return Ok(grant.clone());
        }
        let grant = home.allow(resource, action, why).await?.id;
        self.rights.insert(name, grant.clone());
        Ok(grant)
    }

    /// Home took a right back. The next use asks for it again.
    pub fn right_ended(&mut self, grant: &str) {
        self.rights.retain(|_, own| own != grant);
    }

    pub async fn right(
        &mut self,
        home: &impl Home,
        service: Service,
        operation: &str,
    ) -> Answer<()> {
        let why = match service {
            Service::Assistant => "Assistant asks the models you choose.",
            Service::Inbox => "Assistant shows what your agents and models wait for.",
            _ => "Assistant opens Home's own page for models and agents.",
        };
        self.allowed(home, &service.resource(), action(operation), why)
            .await?;
        Ok(())
    }

    pub async fn ask(
        &mut self,
        home: &impl Home,
        service: Service,
        operation: &str,
        params: Value,
    ) -> Answer<Value> {
        self.right(home, service, operation).await?;
        let answer = home.ask(service, operation, &params.to_string()).await?;
        self.now = self.now.max(home.now());
        let answer = data::parse(&answer).map_err(|_| {
            Refused::new(
                Why::Internal,
                "Home answered with something this app does not know.",
            )
        })?;
        self.hear_time(&answer);
        Ok(answer)
    }

    // ---- the record ----

    /// Something changed that is worth keeping.
    pub fn touched(&mut self) {
        self.save_in(SOON);
    }

    pub fn draft_touched(&mut self) {
        self.save_in(DRAFT_SOON);
    }

    fn save_in(&mut self, wait: u64) {
        let due = self.now + wait;
        self.saving.due = Some(self.saving.due.map_or(due, |old| old.min(due)));
    }

    /// Puts what is open and what is written into the record.
    pub fn capture(&mut self) {
        if self.open.is_none() {
            return;
        }
        let draft = self.draft();
        self.capture_chat(&draft);
        let id = self.open.as_ref().map(|open| open.id.clone());
        self.work.now.set("activeSessionId", id.into());
        self.work.now.set("composerDraft", draft);
    }

    fn capture_chat(&mut self, draft: &Value) {
        let written = !self.composer.is_empty() || !self.queue.is_empty() || self.writing.is_some();
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let had = open.chat_draft();
        if had != Some(draft) && (written || had.is_some()) {
            if !open.studio() {
                open.fields.insert("composerDraft".into(), draft.clone());
            }
            open.fields
                .insert("chatComposerDraft".into(), draft.clone());
            open.changed = true;
        }
        if open.changed {
            open.changed = false;
            let fields = &open.fields;
            let put = |kept: &mut Fields| *kept = fields.clone();
            if let Err(why) = self.work.now.change(&open.id, put) {
                self.say(why, Tone::Bad);
            }
        }
    }

    async fn load(&mut self, home: &impl Home) {
        self.phase = Phase::Starting;
        match self.read_record(home).await.and_then(|answer| {
            Workspace::load(&answer).map_err(|why| {
                let said = format!("Your conversations are there, but this app cannot read them: {why}. Nothing was changed.");
                Refused { why: Why::Invalid, said }
            })
        }) {
            Ok(work) => self.begin(home, work),
            Err(refused) => {
                let may_go_on = refused.why == Why::Denied;
                self.phase = Phase::Closed { said: refused.said, may_go_on };
            }
        }
        // The models do not need the conversations.
        self.later(Step::Models);
    }

    async fn read_record(&mut self, home: &impl Home) -> Answer<Vec<u8>> {
        let grant = self.allowed(home, RECORD, "read", KEEPS).await?;
        home.invoke(RECORD, "get", &grant, b"{}".to_vec()).await
    }

    fn begin(&mut self, home: &impl Home, work: Workspace) {
        self.phase = Phase::Ready;
        self.work = work;
        if self.work.changed {
            // What older versions left was taken over just now.
            self.touched();
        }
        let wanted = self.work.now.get("activeSessionId");
        let wanted = wanted.as_ref().and_then(Value::as_str).unwrap_or_default();
        let there = self.work.now.chat(wanted).map(|chat| chat.id.clone());
        let first = || {
            let chats = &self.work.now.chats;
            chats
                .iter()
                .find(|chat| !chat.head.archived)
                .map(|chat| chat.id.clone())
        };
        let id = there.or_else(first);
        self.list.changed();
        match id {
            Some(id) => self.show_chat(&id),
            None => {
                let draft = self.work.now.get("composerDraft");
                let id = self.new_id(home, "s");
                self.blank_chat(id);
                if self.work.now.get("sessionMode") != Some(json!("studio")) {
                    self.take_draft(draft.as_ref());
                }
                if self.composer.is_empty() {
                    self.saving.due = None;
                }
            }
        }
        self.follow_start();
    }

    /// Goes on for somebody whose conversations Home does not keep.
    fn go_on_without(&mut self, home: &impl Home) {
        self.keeps = false;
        self.begin(home, Workspace::default());
    }

    async fn save(&mut self, home: &impl Home) {
        if self.phase != Phase::Ready || !self.keeps {
            return;
        }
        self.keep_partials(false);
        self.saving.due = None;
        let tries = self.saving.tries;
        let unread = self.read_editor(home).await.err();
        self.capture();
        self.put_record(home).await;
        self.saving.unread = unread.as_ref().map(said_by);
        // An editor that is gone comes with no later try.
        if unread.is_some_and(|refused| passes(&refused)) {
            self.saving.tries = self.saving.tries.max(tries + 1);
            self.save_in(TRIES[tries.min(TRIES.len() - 1)]);
        }
    }

    /// Saves, and while the window closes tries again at once.
    async fn save_now(&mut self, home: &impl Home) {
        let until = home.now() + LAST_TRY_MS;
        self.save(home).await;
        for wait in LAST_TRIES {
            let late = home.now() + wait > until;
            if late || !self.ending || self.saving.due.is_none() {
                return;
            }
            home.sleep(wait).await;
            self.save(home).await;
        }
    }

    async fn put_record(&mut self, home: &impl Home) {
        // Three times are enough for two windows that write at the same time.
        for _ in 0..3 {
            let sent = self.work.now.clone();
            if sent.equals(&Default::default()) {
                return;
            }
            let answer = match self.allowed(home, RECORD, "write", KEEPS).await {
                Ok(grant) => home.invoke(RECORD, "put", &grant, self.work.body()).await,
                Err(refused) => Err(refused),
            };
            self.now = self.now.max(home.now());
            let refused = match answer {
                Ok(answer) => match self.work.stored(&answer, sent) {
                    Ok(()) => {
                        self.saving = Saving {
                            both_kept: self.saving.both_kept,
                            size: self.work.now.size_at_home(),
                            ..Saving::default()
                        };
                        if self.work.changed {
                            self.touched();
                        }
                        return;
                    }
                    Err(said) => Refused {
                        why: Why::Internal,
                        said,
                    },
                },
                Err(refused) => refused,
            };
            if refused.why != Why::Conflict {
                self.save_failed(&refused);
                return;
            }
            // Another window wrote.
            let joined = match self.read_record(home).await {
                Ok(answer) => self.work.join(&answer).map_err(|said| Refused {
                    why: Why::Invalid,
                    said,
                }),
                Err(refused) => Err(refused),
            };
            match joined {
                Ok(joined) => self.joined(joined.unwrap_or_default()),
                Err(refused) => {
                    self.save_failed(&refused);
                    return;
                }
            }
            if !self.work.changed {
                self.saving.failed = None;
                return;
            }
        }
        let said = "Another window is writing as well.".to_string();
        self.save_failed(&Refused {
            why: Why::Conflict,
            said,
        });
    }

    fn save_failed(&mut self, refused: &Refused) {
        let said = match self.work.too_large() {
            true => format!(
                "Your conversations fill all the room Home has for them. {}",
                self.how_to_make_room()
            ),
            false => said_by(refused),
        };
        self.saving.failed = Some(said);
        let wait = TRIES[self.saving.tries.min(TRIES.len() - 1)];
        self.saving.tries += 1;
        if passes(refused) || refused.why == Why::Conflict {
            self.save_in(wait);
        }
    }

    /// What frees room, with the largest conversations by name.
    pub fn how_to_make_room(&self) -> String {
        let mut chats: Vec<(usize, &str)> = self
            .work
            .now
            .chats
            .iter()
            .map(|chat| (chat.raw.len(), chat.head.title.as_str()))
            .collect();
        chats.sort_by_key(|(size, _)| std::cmp::Reverse(*size));
        let largest: Vec<String> = chats
            .iter()
            .take(3)
            .map(|(size, title)| {
                let title = data::cut(title, 40);
                format!("\u{201c}{title}\u{201d} ({})", data::size(*size as u64))
            })
            .collect();
        format!(
            "Delete one that you no longer need; save it as a file first if you may want it back. Putting it away frees no room. The largest: {}.",
            largest.join(", ")
        )
    }

    /// The record has the changes of another window. What is open is read anew.
    fn joined(&mut self, joined: Joined) {
        self.list.changed();
        self.saving.both_kept |= joined.both_kept;
        // Only a recovered copy moves work in progress. The other window's
        // selection is a fallback if this conversation was deleted.
        // An answer that both windows follow stays with the first conversation.
        let shared = |copy: &String| {
            let copy = self.work.now.chat(copy).and_then(|it| it.fields().ok());
            let turn = copy.as_ref().and_then(crate::turn::turn);
            turn.is_some_and(|turn| turn.get("attachmentAllowed") == Some(&json!(false)))
        };
        let of_lives = self
            .lives
            .iter_mut()
            .filter(|live| !joined.copies.get(&live.chat).is_some_and(shared))
            .map(|live| &mut live.chat);
        let of_steps = self.steps.iter_mut().filter_map(|step| match step {
            Step::Ask(chat) | Step::AskInTurn(chat) | Step::Paint(chat) | Step::Follow(chat) => {
                Some(chat)
            }
            _ => None,
        });
        for chat in of_lives.chain(of_steps) {
            if let Some(copy) = joined.copies.get(chat) {
                chat.clone_from(copy);
            }
        }
        // A second follower can still report partial words or an ending after
        // the other window has saved the final words. Retire only that run.
        let was_busy = self.busy();
        self.lives.retain(|live| {
            let Some(run) = live.run.as_deref().filter(|_| live.words) else {
                return true;
            };
            let fields = self.work.now.chat(&live.chat).and_then(|c| c.fields().ok());
            !fields.is_some_and(|fields| {
                workspace::messages(&fields).iter().any(|message| {
                    message["role"] == "agent"
                        && message["turn"]["providerRunId"] == run
                        && matches!(
                            message["turn"]["state"].as_str(),
                            Some("completed" | "failed" | "stopped" | "interrupted")
                        )
                        && message["partial"] != true
                })
            })
        });
        if was_busy && !self.busy() {
            self.leave_queue();
        }
        let own = self.open_id();
        let own = joined.copies.get(own).map_or(own, String::as_str);
        let wanted = self.work.now.get("activeSessionId");
        let id = [Some(own), wanted.as_ref().and_then(Value::as_str)]
            .into_iter()
            .flatten()
            .find(|id| self.work.now.chat(id).is_some())
            .map(str::to_string)
            .or_else(|| self.work.now.chats.first().map(|chat| chat.id.clone()));
        if let Some(id) = id {
            self.take_apart(&id);
            // Both join paths captured local edits before the merge. A live
            // queue is already part of the saved draft, so do not add it twice.
            // What stands in an open editor is in the saved draft as well.
            let writes = matches!(self.asked, Some(Asked::Text(_)));
            if self.queue.is_empty() && !writes {
                let draft = self.open.as_ref().and_then(Open::chat_draft).cloned();
                if draft.as_ref() != Some(&self.draft()) {
                    self.take_draft(draft.as_ref());
                }
            }
            if !writes {
                self.return_lost_changes();
            }
        }
    }

    /// Another window of this person saved. Look at it when nothing of this
    /// window waits; a save finds it out by itself.
    async fn look_at_record(&mut self, home: &impl Home) {
        if self.phase != Phase::Ready || self.saving.due.is_some() || !self.keeps {
            return;
        }
        // A passive refresh keeps this chat's edits without choosing a new
        // starting conversation for the next window.
        self.capture_chat(&self.draft());
        if let Ok(answer) = self.read_record(home).await {
            match self.work.join(&answer) {
                Ok(Some(joined)) => {
                    self.joined(joined);
                    if self.work.changed {
                        self.touched();
                    }
                }
                Ok(None) => {}
                Err(why) => self.say(why, Tone::Bad),
            }
        }
    }

    // ---- the open conversation ----

    /// Takes a conversation apart and leaves what is written alone.
    pub fn take_apart(&mut self, id: &str) {
        let Some(chat) = self.work.now.chat(id) else {
            return;
        };
        let fields = match chat.fields() {
            Ok(fields) => fields,
            Err(why) => return self.say(why, Tone::Bad),
        };
        // A message keeps its name when the conversation is read anew. So what
        // a person has open or presses is still about the same one.
        let old = self.open.take().filter(|open| open.id == id);
        if old.is_none() {
            self.reading = None;
        }
        if let Some(same) = old.as_ref().filter(|open| open.fields == fields) {
            let (fields, serials) = (fields, same.serials.clone());
            self.open = Some(Open {
                id: id.to_string(),
                fields,
                serials,
                changed: false,
            });
            return;
        }
        let known = old.as_ref().map(Open::names).unwrap_or_default();
        let mut used = HashSet::new();
        let mut serials = Vec::new();
        for message in workspace::messages(&fields) {
            let id = message.get("id").and_then(Value::as_str);
            let known = id.and_then(|id| known.get(id).copied());
            serials.push(match known.filter(|serial| used.insert(*serial)) {
                Some(serial) => serial,
                None => self.next_serial(),
            });
        }
        let id = id.to_string();
        self.open = Some(Open {
            id,
            fields,
            serials,
            changed: false,
        });
        match old {
            Some(_) => self.lines.read_anew(),
            None => self.lines.begin_at_end(),
        }
    }

    /// Shows a conversation with everything that belongs to it.
    pub fn show_chat(&mut self, id: &str) {
        let opening = self.open.is_none();
        self.leave_queue();
        self.capture();
        self.take_apart(id);
        let Some(open) = &self.open else { return };
        let studio = open.studio();
        // Older workspaces kept the active draft only on the document.
        let draft = open.chat_draft().cloned().or_else(|| {
            if !opening || studio {
                return None;
            }
            let active = self.work.now.get("activeSessionId");
            if matches!(active, Some(Value::String(old)) if old != id) {
                return None;
            }
            self.work.now.get("composerDraft")
        });
        self.take_draft(draft.as_ref());
        self.return_lost_changes();
        self.field_rests();
        self.view = if studio { View::Pictures } else { View::Chat };
        self.asked = None;
        self.main_shown = true;
        self.take_up_answer();
        self.touched();
    }

    pub fn blank_chat(&mut self, id: String) {
        self.leave_queue();
        self.capture();
        // Nobody knows how the last question there ended, so what is written
        // cannot go out there. It goes along.
        let stuck = self.turn_is_open() && !self.composer.is_empty();
        let along = stuck.then(|| self.draft());
        let blank = self.work.now.chats.iter().position(|chat| {
            chat.head.blank && !chat.head.archived && chat.head.title == workspace::NEW_CHAT
        });
        let id = match blank {
            Some(place) => {
                let chat = self.work.now.chats.remove(place);
                let id = chat.id.clone();
                self.work.now.chats.insert(0, chat);
                id
            }
            None => {
                let fields = workspace::new_chat(id.clone(), self.time());
                match workspace::Chat::from_fields(&fields) {
                    Ok(chat) => self.work.now.chats.insert(0, chat),
                    Err(why) => return self.say(why, Tone::Bad),
                }
                id
            }
        };
        self.take_apart(&id);
        self.take_draft(along.as_ref());
        self.view = View::Chat;
        self.asked = None;
        self.main_shown = true;
        self.list.changed();
        self.touched();
        self.later(Step::Focus("question"));
    }

    /// Changes a conversation, open or not.
    pub fn change_chat(&mut self, id: &str, change: impl FnOnce(&mut Fields)) {
        match self.open.as_mut().filter(|open| open.id == id) {
            Some(open) => {
                change(&mut open.fields);
                open.changed = true;
                self.capture();
            }
            None => {
                if let Err(why) = self.work.now.change(id, change) {
                    self.say(why, Tone::Bad);
                }
            }
        }
        self.list.changed();
        self.touched();
    }

    pub fn open_id(&self) -> &str {
        self.open
            .as_ref()
            .map(|open| open.id.as_str())
            .unwrap_or_default()
    }

    /// The model of the open conversation: its own choice, or the one that
    /// holds for all.
    pub fn choice(&self) -> Choice {
        let own = self
            .open
            .as_ref()
            .and_then(|open| open.fields.get("modelSelection"));
        if let Some(own) = own.and_then(|own| serde_json::from_value(own.clone()).ok()) {
            return own;
        }
        let word = |key: &str| {
            let value = self.work.now.get(key)?;
            Some(value.as_str()?.to_string())
        };
        Choice {
            live_offer_id: word("liveOfferId"),
            selected_model_cid: word("selectedModelCid"),
        }
    }

    pub fn choose_model(&mut self, id: &str) {
        let Some(model) = self.models.get(id) else {
            return self.say("This model is not offered any more.", Tone::Bad);
        };
        let choice = model.choice();
        let keep = model.place == crate::models::Place::Here && model.ready;
        let offer = choice.live_offer_id.clone();
        let cid = choice.selected_model_cid.clone();
        let kept = json!({ "liveOfferId": offer, "selectedModelCid": cid });
        if let Some(open) = &self.open {
            let open = open.id.clone();
            self.change_chat(&open, |fields| {
                fields.insert("modelSelection".into(), kept);
            });
        }
        self.work.now.set("liveOfferId", offer.into());
        self.work.now.set("selectedModelCid", cid.into());
        if keep {
            self.later(Step::Keep(id.to_string()));
        }
        self.touched();
    }

    pub fn setting(&self, key: &str) -> Value {
        self.work.now.get(key).unwrap_or(Value::Null)
    }

    pub fn shows_thoughts(&self) -> bool {
        self.setting("reasoningVisible") != Value::Bool(false)
    }

    // ---- the start value ----

    /// Another app opened Assistant with something in hand.
    pub fn hear_start(&mut self, start: Value) {
        if start.is_object() {
            self.starts.push_back(start);
            self.follow_start();
        }
    }

    pub(crate) fn follow_start(&mut self) {
        // What a person writes in a dialog stays until they are done with it.
        while self.phase == Phase::Ready && self.asked.is_none() {
            let Some(start) = self.starts.pop_front() else {
                return;
            };
            if let Some(start) = start.as_object() {
                self.start_with(start);
            }
        }
    }

    fn start_with(&mut self, start: &Fields) {
        let first = |keys: &[&str]| {
            let found = keys
                .iter()
                .map(|key| words(start, key))
                .find(|word| !word.is_empty());
            found.map(str::to_string)
        };
        if let Some(id) = first(&["chat", "session_id"]) {
            if self.work.now.chat(&id).is_some() {
                self.show_chat(&id);
            }
        }
        let (offer, cid) = (first(&["model", "offer_id"]), first(&["model_cid"]));
        if offer.is_some() || cid.is_some() {
            self.go(View::Chat);
            // It stays the choice also while the model is not there yet.
            let offer = offer.or_else(|| cid.clone()).unwrap_or_default();
            let kept = json!({ "liveOfferId": offer, "selectedModelCid": cid });
            let open = self.open_id().to_string();
            self.change_chat(&open, |fields| {
                fields.insert("modelSelection".into(), kept);
            });
            self.work.now.set("liveOfferId", offer.into());
            self.work.now.set("selectedModelCid", cid.into());
            self.later(Step::Models);
        }
        match first(&["mode"]).as_deref() {
            Some("studio" | "pictures") => self.go(View::Pictures),
            Some("agents") => self.go(View::Agents),
            Some("waiting") => self.go(View::Waiting),
            Some("chat") => self.view = View::Chat,
            _ => {}
        }
        if let Some(ask) = first(&["ask"]) {
            self.go(View::Chat);
            let ask = data::plain(ask.trim());
            // The same words that come twice stand there once.
            if !self.composer.text.trim_end().ends_with(&ask) {
                self.add_words(&ask);
            }
            self.later(Step::Focus("question"));
        }
    }

    pub fn go(&mut self, view: View) {
        if !matches!(view, View::Chat | View::Reading(_)) {
            self.reading = None;
        }
        self.view = view;
        self.asked = None;
        self.main_shown = true;
        match view {
            View::Waiting => self.later(Step::Inbox),
            View::Agents => {
                self.later(Step::Agents);
                self.later(Step::Inbox);
            }
            View::Settings(Page::Models) | View::Pictures => self.later(Step::Models),
            _ => {}
        }
    }

    // ---- steps ----

    /// Does the next thing. `false` when there is none.
    pub async fn work(&mut self, home: &impl Home) -> bool {
        self.now = self.now.max(home.now());
        let Some(step) = self.steps.pop_front() else {
            return false;
        };
        match step {
            Step::Load => self.load(home).await,
            Step::Save => self.save_now(home).await,
            Step::Models => self.read_models(home).await,
            Step::Keep(model) => {
                // It works without, so a refusal is only worth a sentence.
                let kept = self.ask(home, Service::Assistant, "keep", json!({ "model": model }));
                if let Err(refused) = kept.await {
                    // What was chosen since then is another matter.
                    let still = self.models.chosen(&self.choice());
                    let still = still.is_some_and(|chosen| chosen.id == model);
                    if refused.why != Why::NotFound && still {
                        self.say("Home could not keep this model on this Home. Choose it again to try once more.", Tone::Warning);
                    }
                }
            }
            Step::Ask(chat) => self.send_question(home, &chat).await,
            Step::AskInTurn(chat) => self.ask_in_turn(home, &chat),
            Step::Paint(chat) => self.send_picture(home, &chat).await,
            Step::Follow(chat) => self.follow(home, &chat).await,
            Step::Read(task) => self.read_answer(home, task).await,
            Step::End(run) => {
                let ended = self.ask(home, Service::Assistant, "end", json!({ "run": run }));
                if let Err(refused) = ended.await {
                    self.not_stopped(&run);
                    self.refused(&refused);
                }
            }
            Step::CheckAnswer => self.check_answer(home).await,
            Step::Line(run) => self.look_at_line(home, &run).await,
            Step::Attach(files) => self.attach(home, files).await,
            Step::Fill(editor, text) => {
                if let Err(refused) = home.set_text(WINDOW, editor, 0, 0, &text).await {
                    self.refused(&refused);
                    if editor == "long-text" && matches!(self.asked, Some(Asked::Text(_))) {
                        self.steps.retain(|step| *step != Step::Focus("long-text"));
                        self.not_filled(home, &text, &refused).await;
                    }
                }
            }
            Step::Focus(id) => {
                // The element may be gone by now, and that is fine.
                let _ = home.focus(WINDOW, id).await;
            }
            Step::Inbox => self.read_inbox(home).await,
            Step::Agents => self.read_agents(home).await,
        }
        self.now = self.now.max(home.now());
        true
    }

    async fn read_models(&mut self, home: &impl Home) {
        self.models.asking = true;
        let answer = self
            .ask(home, Service::Assistant, "models", json!({}))
            .await;
        self.models.asking = false;
        self.looked = self.now;
        match answer {
            Ok(answer) => self.models.take(&answer),
            Err(refused) => {
                // The saved choice belongs to the workspace. The offers only
                // describe the last successful reply.
                self.models.all.clear();
                self.models.error = Some(data::cut_bytes(&refused.said, 600).to_string());
            }
        }
    }

    // ---- events ----

    pub async fn hear(&mut self, event: Event, home: &impl Home) {
        self.now = self.now.max(home.now());
        let press = event.press;
        match event.what {
            Happening::WindowShown(width) => {
                self.ending = false;
                if std::mem::replace(&mut self.width, width) != width {
                    // A table is written in another way on a phone.
                    self.lines.all_new();
                }
                if !std::mem::replace(&mut self.shown, true) {
                    self.later(Step::Models);
                    if self.view == View::Agents {
                        self.later(Step::Agents);
                    }
                    if matches!(self.view, View::Agents | View::Waiting) {
                        self.later(Step::Inbox);
                    }
                }
            }
            Happening::WindowHidden => {
                self.shown = false;
                self.capture();
                if self.work.changed || self.saving.due.is_some() {
                    self.later(Step::Save);
                }
            }
            Happening::WindowClosed => self.closing(),
            Happening::ServiceChanged(service) => match service.as_str() {
                "assistant" => {
                    self.look_at_record(home).await;
                    self.later(Step::Models);
                }
                "inbox" if self.waiting.known => {
                    self.later(Step::Inbox);
                    self.later(Step::Models);
                }
                _ => {}
            },
            Happening::Moved(task, done, _) => self.answer_moved(task, done),
            Happening::Ended(task, ending) => {
                let other =
                    self.file_kept(task, &ending) || self.waiting_ended(home, task, &ending).await;
                if !other {
                    self.answer_ended(home, task, ending).await;
                }
            }
            what => match self.phase {
                Phase::Ready => self.person(home, press, what).await,
                Phase::Closed { .. } => match what {
                    Happening::Pressed(id) if id == "load-again" => self.later(Step::Load),
                    Happening::Pressed(id) if id == "go-on-without" => {
                        self.go_on_without(home);
                    }
                    _ => {}
                },
                Phase::Starting => {}
            },
        }
    }

    /// The app ends: nothing that was written gets lost.
    pub fn closing(&mut self) {
        self.reading = None;
        self.ending = true;
        if self.phase == Phase::Ready {
            self.keep_partials(true);
            self.leave_queue();
            self.steps.retain(|step| *step != Step::Save);
            self.steps.push_front(Step::Save);
        }
    }
}
