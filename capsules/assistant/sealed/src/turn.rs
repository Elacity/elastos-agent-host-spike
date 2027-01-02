//! A question on its way and the answer that comes back.
//!
//! The record says at every point how far a turn is, before the next thing
//! happens: that a question goes out, which run answers it, how it ended. So
//! an answer that is still being written goes on after the app was closed, and
//! none is ever asked for twice without the person.

use serde_json::{json, Value};

use crate::app::{Asked, Assistant, Step, View};
use crate::context::{self, Ask, Packed};
use crate::data::{self, words, Fields, Now};
use crate::home::{end_of, let_go, Call, Ending, Home, Refused, Service, Tone, Why, Work};
use crate::markdown;
use crate::models::{Model, Place};
use crate::workspace::{self, messages, messages_mut};

const READ: u32 = 256 * 1024;
pub const OPEN_TURN: &str =
    "First say what becomes of the last answer: look again, or leave it at that.";
pub const WRITING: &str = "Wait until the answer is there.";
/// What is written so far is kept this often.
const KEEP: u64 = 15_000;
/// Answers that this app follows at the same time.
const MOST: usize = 4;
/// A model of this Home answers one question after the other. One that it had
/// no time for goes out again by itself after these waits, for so long.
const PAUSES: [u64; 5] = [3_000, 5_000, 8_000, 12_000, 20_000];
const PATIENCE: u64 = 5 * 60_000;
const IN_LINE: &str = "Another answer is running. Yours starts when it ends.";
/// When Home is asked for the first time whether a question waits for its turn, and how often.
const LINE_FIRST: u64 = 600;
const LINE_AGAIN: u64 = 2_000;

/// An answer under way.
#[derive(Debug)]
pub struct Live {
    pub chat: String,
    pub run: Option<String>,
    pub task: Option<u64>,
    pub text: String,
    /// The start of a letter whose end is not here yet.
    half: Vec<u8>,
    pub read: u64,
    done: u64,
    pub stopping: bool,
    /// The person pressed Stop, and Home could not do it.
    not_stopped: bool,
    /// The name of its line, now and when it is a message.
    pub serial: u32,
    /// Words, and not a picture.
    pub words: bool,
    pub model: String,
    /// The name Home knows the model by, for a model of this Home.
    here: Option<String>,
    pub since: u64,
    kept: u64,
    unsaved: bool,
    /// The model had no time. The question goes out again then.
    pub asks_at: Option<u64>,
    tries: usize,
    /// How many questions Home answers before this one, as it said last.
    before: u64,
    /// When Home is asked that again.
    line_at: u64,
}

/// What asking a question anew takes away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Again {
    /// The place of the question.
    asked: usize,
    /// Messages after it that belong to other questions.
    pub later: usize,
    /// The answer that was pressed names this question as its own.
    pub own: bool,
}

const READING_INTERVAL: u64 = 20_000;

pub struct Reading {
    run: String,
    next: u64,
    until: u64,
    retry: bool,
}

/// What a person asks while the last answer is still being written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Next {
    pub serial: u32,
    pub text: String,
    pub parts: Vec<Fields>,
}

/// What a person reads about the last turn, and what they can do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Told {
    pub text: String,
    pub bad: bool,
    pub again: bool,
    pub look: bool,
    pub leave: bool,
    /// The yes that a model waits for.
    pub review: bool,
    pub go_on: bool,
}

pub fn turn(fields: &Fields) -> Option<&Fields> {
    fields.get("lastTurn").and_then(Value::as_object)
}

fn turn_mut(fields: &mut Fields) -> &mut Fields {
    let turn = fields.entry("lastTurn").or_insert_with(|| json!({}));
    if !turn.is_object() {
        *turn = json!({});
    }
    turn.as_object_mut().expect("an object stands here now")
}

fn is_question(message: &Value) -> bool {
    message.get("role") == Some(&json!("user"))
}

/// An answer that is asked for anew stays until the new one has words.
pub fn is_replaced(message: &Value) -> bool {
    message.get("replaced") == Some(&Value::Bool(true))
}

/// Without a new answer the old ones stand as before.
fn keep_replaced(fields: &mut Fields) {
    let all = messages_mut(fields);
    for message in all.iter_mut().filter_map(Value::as_object_mut) {
        message.remove("replaced");
    }
}

fn last_question(fields: &Fields) -> Option<&Fields> {
    let mut asked = messages(fields).iter().rev();
    asked
        .find(|message| is_question(message) && !is_replaced(message))
        .and_then(Value::as_object)
}

/// How many messages go when the question at this place is asked anew. Its own
/// answer is not counted, and only one that names it is its own.
fn later_than(messages: &[Value], asked: usize) -> usize {
    let word = |message: &Value, key: &str| {
        let word = message.get(key).and_then(Value::as_str);
        word.unwrap_or_default().to_string()
    };
    let own = messages.get(asked + 1).is_some_and(|answer| {
        let parent = word(answer, "parentId");
        word(answer, "role") == "agent"
            && !parent.is_empty()
            && parent == word(&messages[asked], "id")
    });
    messages.len() - asked - 1 - usize::from(own)
}

/// The question that a yes was asked for. Another one needs its own.
fn question_mark(message: &Fields) -> String {
    let parts = message.get("parts").cloned().unwrap_or(Value::Null);
    data::content_mark(
        &json!([words(message, "text"), words(message, "modelText"), parts]).to_string(),
    )
}

/// Puts an answer at the end. One that was kept half way becomes the whole.
fn put_answer(
    fields: &mut Fields,
    (id, time): (String, Now),
    (answer, thought): (&str, &str),
    partial: bool,
) {
    let branch = words(fields, "id").to_string();
    let turn = turn(fields).cloned();
    let all = messages_mut(fields);
    while all.last().is_some_and(is_replaced) {
        all.pop();
    }
    let before = all
        .last()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let replaces = data::yes(&before, "partial") && words(&before, "role") == "agent";
    // Following a run again starts at byte zero. A second interruption
    // before we catch up must leave the longer copy intact.
    let (saved, kept) = (words(&before, "text"), words(&before, "thinking"));
    let (answer, thought) = if replaces && markdown::further((saved, kept), (answer, thought)) {
        (saved, kept)
    } else {
        (answer, thought)
    };
    let mut message = if replaces {
        before.clone()
    } else {
        Fields::new()
    };
    if !replaces {
        message.insert("id".into(), id.into());
        message.insert("role".into(), "agent".into());
        let parent = before.get("id").cloned().unwrap_or(Value::Null);
        message.insert("parentId".into(), parent);
        let own = before.get("branchId").cloned();
        message.insert("branchId".into(), own.unwrap_or_else(|| branch.into()));
        time.stamp(&mut message, "createdAt");
    }
    message.insert("text".into(), answer.into());
    message.insert("contentHash".into(), data::content_mark(answer).into());
    match thought.is_empty() {
        true => message.remove("thinking"),
        false => message.insert("thinking".into(), thought.into()),
    };
    match partial {
        true => message.insert("partial".into(), true.into()),
        false => message.remove("partial"),
    };
    if let Some(turn) = turn {
        message.insert("turn".into(), Value::Object(turn));
    }
    if replaces {
        all.pop();
    }
    all.push(Value::Object(message));
}

impl Assistant {
    fn live_of(&mut self, chat: &str) -> Option<&mut Live> {
        self.lives.iter_mut().find(|live| live.chat == chat)
    }

    /// Something is being written or asked in the open conversation.
    pub fn busy(&self) -> bool {
        let open = self.open_id();
        self.lives.iter().any(|live| live.chat == open)
    }

    fn set_turn(&mut self, chat: &str, change: impl FnOnce(&mut Fields)) {
        self.change_chat(chat, |fields| change(turn_mut(fields)));
    }

    pub fn last_turn(&self) -> Option<&Fields> {
        turn(&self.open.as_ref()?.fields)
    }

    // ---- asking ----

    /// The person sent what stands in the composer.
    pub fn send(&mut self, home: &impl Home) {
        if self.composer.is_empty() {
            return self.say("Write a question first.", Tone::Neutral);
        }
        if self.busy() {
            // The answer goes on, and this comes after it.
            let serial = self.next_serial();
            let text = std::mem::take(&mut self.composer.text);
            let parts = std::mem::take(&mut self.composer.parts);
            let parts = parts.into_iter().map(|part| part.fields).collect();
            self.queue.push(Next {
                serial,
                text,
                parts,
            });
            return self.draft_touched();
        }
        if self.not_now().is_some() || self.turn_is_open() {
            // Send can carry the final edit before a typing event reaches us.
            self.draft_touched();
            let choice = self.choice();
            if self.models.is_empty(choice.selected_model_cid.is_some()) {
                self.say(
                    "Your question is still here. Get a model, then press Send.",
                    Tone::Neutral,
                );
            } else if match self.models.chosen(&choice) {
                Some(model) => !model.ready && model.getting.is_some(),
                None => choice.is_none() && self.models.getting().is_some(),
            } {
                self.say(
                    "Your question is still here. Press Send when the model is ready.",
                    Tone::Neutral,
                );
            }
            return;
        }
        let text = std::mem::take(&mut self.composer.text);
        let parts = std::mem::take(&mut self.composer.parts);
        let parts: Vec<Fields> = parts.into_iter().map(|part| part.fields).collect();
        self.ask_with(home, &text, parts);
    }

    /// Check before changing the conversation for a new question.
    pub fn not_now(&self) -> Option<String> {
        let full = !self.busy() && self.lives.len() >= MOST;
        let said = || format!("{MOST} answers are being written. Wait for one of them.");
        self.model_problem().or_else(|| full.then(said))
    }

    /// Why the model cannot be asked now, in the words for the person.
    pub fn model_problem(&self) -> Option<String> {
        let (models, choice) = (&self.models, self.choice());
        let chosen = models.chosen(&choice);
        if chosen.is_some_and(|model| model.ready) {
            return None;
        }
        if let Some(said) = &models.error {
            return Some(said.clone());
        }
        if !models.known {
            return Some("Looking for the models of this Home…".into());
        }
        if let Some(model) = chosen {
            return Some(match model.why.as_str() {
                _ if model.getting.is_some() => model.on_its_way(),
                "" => format!(
                    "{} is not ready. Choose another model, or look again.",
                    model.name
                ),
                why => why.to_string(),
            });
        }
        // A model of this Home was chosen, or nobody chose and one would do.
        let of_home = choice.is_none() || choice.selected_model_cid.is_some();
        if let Some(gap) = models
            .gap(choice.selected_model_cid.is_some())
            .filter(|_| of_home)
        {
            return Some(gap.into());
        }
        if choice.is_none() {
            if let Some(model) = models.getting() {
                return Some(model.on_its_way());
            }
        }
        let offer = choice.live_offer_id.as_deref().unwrap_or_default();
        let of_other = offer.starts_with("remote:");
        if models.other_away && (of_other || models.writers().next().is_none()) {
            return Some("Another Home did not answer. Look again.".into());
        }
        if models.writers().next().is_none() {
            let said = match models.only_outside {
                true => "Get a model to start. Online models work with a key of your own.",
                false => "Get a model to start. Models run on this Home.",
            };
            return Some(said.into());
        }
        match choice.is_none() {
            true => Some("Choose a model to send this.".into()),
            false => Some("The model you chose is not offered now. Choose another one.".into()),
        }
    }

    /// Nobody knows how the last question ended, so the next one waits for
    /// what the person says about it.
    pub fn turn_is_open(&self) -> bool {
        !self.busy() && self.last_turn().is_some_and(workspace::open_turn)
    }

    fn ask_with(&mut self, home: &impl Home, typed: &str, parts: Vec<Fields>) {
        let model_text = context::model_text(&parts, typed);
        if model_text.trim().is_empty() {
            return;
        }
        let id = self.new_id(home, "m");
        let serial = self.next_serial();
        let time = self.time();
        let Some(open) = self.open.as_mut() else {
            return;
        };
        keep_replaced(&mut open.fields);
        let chat = open.id.clone();
        let own = words(&open.fields, "title").to_string();
        // A name that the person gave stays.
        if own.is_empty() || own == workspace::NEW_CHAT {
            let title = markdown::title(if typed.trim().is_empty() {
                &model_text
            } else {
                typed
            });
            open.fields.insert("title".into(), title.into());
        }
        let typed = data::plain(typed.trim());
        let before = messages(&open.fields)
            .last()
            .and_then(Value::as_object)
            .cloned();
        let before = before.unwrap_or_default();
        let branch = before
            .get("branchId")
            .cloned()
            .unwrap_or_else(|| chat.clone().into());
        let mut message = Fields::new();
        message.insert("id".into(), id.into());
        message.insert("role".into(), "user".into());
        message.insert("text".into(), typed.clone().into());
        message.insert("modelText".into(), model_text.clone().into());
        message.insert(
            "parentId".into(),
            before.get("id").cloned().unwrap_or(Value::Null),
        );
        message.insert("branchId".into(), branch);
        message.insert("contentHash".into(), data::content_mark(&model_text).into());
        if !parts.is_empty() {
            message.insert("parts".into(), json!(parts));
        }
        time.stamp(&mut message, "createdAt");
        messages_mut(&mut open.fields).push(Value::Object(message));
        open.serials.push(serial);
        open.fields.insert("mode".into(), "chat".into());
        time.stamp(&mut open.fields, "updatedAt");
        open.changed = true;
        self.lines.begin_at_end();
        self.ask_last(home, &chat);
    }

    /// Starts a turn for the last question of the conversation.
    pub fn ask_last(&mut self, home: &impl Home, chat: &str) {
        if self.live_of(chat).is_some() {
            return;
        }
        self.reading = None;
        let (request, turn_id) = (self.new_id(home, "ask"), self.new_id(home, "turn"));
        let time = self.time();
        let model = self.models.chosen(&self.choice());
        let model = model.map(|model| (model.id.clone(), model.name.clone(), model.is_here()));
        let here = model.as_ref().map(|model| model.2);
        let (model, name, _) = model.unwrap_or_default();
        self.change_chat(chat, |fields| {
            let mut turn = Fields::new();
            turn.insert("turnId".into(), turn_id.into());
            turn.insert("state".into(), "submitted".into());
            turn.insert("createRequestId".into(), request.into());
            turn.insert("providerRunId".into(), Value::Null);
            turn.insert("actorCapsule".into(), "assistant".into());
            turn.insert("model".into(), model.into());
            // After a new start the list of models may come later than the end
            // of the answer, so the turn itself says whose it is.
            turn.insert("modelName".into(), name.into());
            if let Some(here) = here {
                turn.insert("onThisHome".into(), here.into());
            }
            time.stamp(&mut turn, "startedAt");
            fields.insert("lastTurn".into(), Value::Object(turn));
        });
        let live = self.new_live(chat, true);
        self.lives.push(live);
        self.view = View::Chat;
        // The record knows of the question before it goes out.
        self.later(Step::Save);
        self.later(Step::Ask(chat.to_string()));
    }

    pub fn new_live(&mut self, chat: &str, words: bool) -> Live {
        let serial = self.next_serial();
        let choice = self.choice();
        let model = self.models.chosen(&choice);
        let here = model
            .filter(|model| model.is_here())
            .map(|model| model.id.clone());
        let model = model.map(|model| model.name.clone());
        Live {
            chat: chat.into(),
            run: None,
            task: None,
            text: String::new(),
            half: Vec::new(),
            read: 0,
            done: 0,
            stopping: false,
            not_stopped: false,
            serial,
            words,
            model: model.unwrap_or_default(),
            here,
            since: self.own_now(),
            kept: self.own_now(),
            unsaved: false,
            asks_at: None,
            tries: 0,
            before: 0,
            line_at: 0,
        }
    }

    fn packed(&self, chat: &str, model: &Model) -> Result<Packed, String> {
        let chat = self
            .work
            .now
            .chat(chat)
            .ok_or("this conversation is not there any more")?;
        let fields = chat.fields()?;
        let text = |key: &str| self.setting(key).as_str().unwrap_or_default().to_string();
        let tokens = match data::number(Some(&self.setting("maxTokens"))) {
            0 => context::MOST_TOKENS,
            tokens => tokens,
        };
        context::pack(&Ask {
            messages: messages(&fields),
            instruction: &text("systemPrompt"),
            notes: &text("agentNotes"),
            tokens,
            window: model.window,
            here: model.place == Place::Here,
        })
    }

    /// Sends the question. The same name never starts a second run.
    pub async fn send_question(&mut self, home: &impl Home, chat: &str) {
        self.capture();
        let current = self.work.now.chat(chat);
        let turn = current.and_then(|chat| turn(&chat.fields().ok()?).cloned());
        let Some(turn) = turn else {
            return self.lives.retain(|live| live.chat != chat);
        };
        let request = words(&turn, "createRequestId").to_string();
        if self.live_of(chat).is_some_and(|live| live.stopping) {
            return self.ended_with(home, chat, "stopped", None);
        }
        let unsent = self.keeps && !self.sent.contains(&request);
        if let Some(why) = self.saving.failed.clone().filter(|_| unsent) {
            return self.ended_with(home, chat, "failed", Some(("save_failed", why)));
        }
        let model = self
            .models
            .get(words(&turn, "model"))
            .filter(|model| model.ready)
            .cloned();
        let Some(model) = model else {
            let said = self.model_problem().unwrap_or_default();
            return self.ended_with(home, chat, "failed", Some(("selection_unavailable", said)));
        };
        let packed = match self.packed(chat, &model) {
            Ok(packed) => packed,
            Err(why) => {
                return self.ended_with(home, chat, "failed", Some(("context_overflow", why)));
            }
        };
        let told: Vec<Value> = packed
            .told
            .iter()
            .map(|told| json!({ "who": told.who.name(), "text": told.text }))
            .collect();
        let params = json!({
            "request": request, "model": model.id, "messages": told, "max_tokens": packed.answer,
        });
        self.begin_run(home, chat, params, &model).await;
        if self.live_of(chat).is_some_and(|live| live.run.is_some()) {
            self.say_how_much(chat, packed.told_how_much());
        }
    }

    /// Below the question stands how much of a long text the model got.
    fn say_how_much(&mut self, chat: &str, got: Option<Value>) {
        let asked = |message: &&mut Value| is_question(message) && !is_replaced(message);
        let known = self.work.now.chat(chat).and_then(|chat| chat.fields().ok());
        let known = known.as_ref().and_then(last_question);
        if known.is_none_or(|known| known.get("modelGot") == got.as_ref()) {
            return;
        }
        self.change_chat(chat, |fields| {
            let mut all = messages_mut(fields).iter_mut().rev();
            let asked = all.find(asked).and_then(Value::as_object_mut);
            match (asked, got) {
                (Some(asked), Some(got)) => asked.insert("modelGot".into(), got),
                (Some(asked), None) => asked.remove("modelGot"),
                (None, _) => None,
            };
        });
        let open = self.open.as_ref().filter(|open| open.id == chat);
        if let Some(last) = open.and_then(|open| {
            let asked = |message: &Value| is_question(message) && !is_replaced(message);
            let place = messages(&open.fields).iter().rposition(asked)?;
            open.serials.get(place).copied()
        }) {
            self.lines.changed(last);
        }
    }

    pub async fn begin_run(&mut self, home: &impl Home, chat: &str, params: Value, model: &Model) {
        let request = params["request"].as_str().unwrap_or_default().to_string();
        self.sent.insert(request);
        let answer = self.ask(home, Service::Assistant, "begin", params).await;
        let refused = match answer {
            Ok(answer) => {
                let field = |key: &str| {
                    let text = answer.get(key).and_then(Value::as_str).unwrap_or_default();
                    (!text.is_empty()).then(|| text.to_string())
                };
                if let Some(run) = field("run") {
                    return self.run_began(chat, run);
                }
                let said = field("said").unwrap_or_default();
                if field("waits_for").is_some() {
                    self.later(Step::Models);
                    self.later(Step::Inbox);
                    return self.waits_for_yes(home, chat, said, model);
                }
                Refused {
                    why: Why::Unavailable,
                    said,
                }
            }
            Err(refused) => refused,
        };
        if refused.why == Why::Conflict && self.stands_in_line(chat, model, &refused.said) {
            return;
        }
        if refused.why == Why::Timeout {
            // It may have started all the same. Only a look can say.
            if self.paints(chat) {
                return self.picture_over(chat, "settlement_unknown", refused.said, None);
            }
            self.lives.retain(|live| live.chat != chat);
            self.set_turn(chat, |turn| {
                turn.insert("state".into(), "settlement_unknown".into());
            });
            return;
        }
        let code = match refused.why {
            Why::Denied => "denied",
            Why::NotFound => "selection_unavailable",
            Why::Conflict => "model_busy",
            _ => "run_failed",
        };
        self.later(Step::Models);
        self.ended_with(home, chat, "failed", Some((code, refused.said)));
    }

    /// A model of this Home that answers somebody else is asked again by
    /// itself. The record says meanwhile what is true if the app ends here: the
    /// question did not begin.
    fn stands_in_line(&mut self, chat: &str, model: &Model, said: &str) -> bool {
        let now = self.own_now();
        let Some(live) = self.live_of(chat) else {
            return false;
        };
        let pause = PAUSES[live.tries.min(PAUSES.len() - 1)];
        let over = now + pause > live.since + PATIENCE;
        if !live.words || live.stopping || over || !model.is_here() {
            return false;
        }
        live.tries += 1;
        live.asks_at = Some(now + pause);
        let at = self.time().0.unwrap_or(1);
        self.set_turn(chat, |turn| {
            turn.insert("state".into(), "failed".into());
            turn.insert("error".into(), "model_busy".into());
            turn.insert("said".into(), data::cut_bytes(said, 600).into());
            turn.insert("completedAt".into(), at.into());
        });
        true
    }

    pub fn reading_due(&self) -> Option<u64> {
        let reading = self.reading.as_ref()?;
        let visible = self.shown && matches!(self.view, View::Chat | View::Reading(_));
        let turn = self.last_turn()?;
        (visible
            && self.own_now() < reading.until
            && words(turn, "providerRunId") == reading.run
            && words(turn, "state") == "completed")
            .then_some(reading.next)
    }

    pub async fn check_answer(&mut self, home: &impl Home) {
        let now = self.own_now();
        if self.reading_due().is_none_or(|at| at > now) {
            return;
        }
        let Some(mut reading) = self.reading.take() else {
            return;
        };
        let params = json!({ "run": reading.run, "reading": true });
        match self.ask(home, Service::Assistant, "line", params).await {
            Ok(_) => {
                reading.retry = false;
                reading.next = now + READING_INTERVAL;
            }
            // The provider stops counting a look after 35 seconds.
            Err(why) if !reading.retry && crate::home::passes(&why) => {
                reading.retry = true;
                reading.next = now + 5_000;
            }
            Err(_) => return,
        }
        self.reading = Some(reading);
    }

    /// The next time that a question in line goes out.
    pub fn next_in_line(&self) -> Option<u64> {
        let look = |live: &Live| live.waits_for_words().then_some(live.line_at);
        self.lives
            .iter()
            .filter_map(|live| live.asks_at.or_else(|| look(live)))
            .min()
    }

    /// The answers of this Home without a word yet, of which it is time to ask whether they wait for their turn. The
    /// other answer can be somebody else's, or belong to another window.
    pub fn lines_due(&mut self) -> Vec<String> {
        let now = self.own_now();
        let due = |live: &&mut Live| live.waits_for_words() && live.line_at <= now;
        let due = self.lives.iter_mut().filter(due);
        due.filter_map(|live| {
            live.line_at = now + LINE_AGAIN;
            live.run.clone()
        })
        .collect()
    }

    pub async fn look_at_line(&mut self, home: &impl Home, run: &str) {
        let asked = self.ask(home, Service::Assistant, "line", json!({ "run": run }));
        // What is not known stays as it was. The answer itself says what is wrong with it.
        let Ok(place) = asked.await else { return };
        let Some(waits) = place.get("waits").and_then(Value::as_bool) else {
            return;
        };
        let before = data::number(place.get("ahead")).max(1);
        let own = |live: &&mut Live| live.run.as_deref() == Some(run);
        if let Some(live) = self.lives.iter_mut().find(own) {
            live.before = if waits { before } else { 0 };
        }
    }

    /// Whose turn it is by now.
    pub fn out_of_line(&mut self) -> Vec<String> {
        let now = self.own_now();
        let due = |live: &&mut Live| live.asks_at.is_some_and(|at| at <= now);
        let due = self.lives.iter_mut().filter(due);
        due.map(|live| {
            live.asks_at = None;
            live.chat.clone()
        })
        .collect()
    }

    /// The question begins anew, under a name of its own: the old name stands
    /// for the refusal.
    pub fn ask_in_turn(&mut self, home: &impl Home, chat: &str) {
        if self.live_of(chat).is_none() {
            return;
        }
        let request = self.new_id(home, "ask");
        let time = self.time();
        self.set_turn(chat, |turn| {
            turn.insert("state".into(), "submitted".into());
            turn.insert("createRequestId".into(), request.into());
            for old in ["error", "said", "completedAt"] {
                turn.remove(old);
            }
            time.stamp(turn, "startedAt");
        });
        self.later(Step::Save);
        self.later(Step::Ask(chat.to_string()));
    }

    /// The answer under way in this conversation is a picture.
    pub fn paints(&self, chat: &str) -> bool {
        self.lives
            .iter()
            .any(|live| live.chat == chat && !live.words)
    }

    fn run_began(&mut self, chat: &str, run: String) {
        if self.paints(chat) {
            self.picture_began(chat, &run);
        } else {
            self.words_began(chat, &run);
        }
        let now = self.own_now();
        let Some(live) = self.live_of(chat) else {
            return;
        };
        live.run = Some(run.clone());
        live.line_at = now + LINE_FIRST;
        if live.stopping {
            // The person pressed Stop before the run had a name.
            self.later(Step::End(run));
        }
        self.later(Step::Save);
        self.later(Step::Follow(chat.to_string()));
    }

    fn words_began(&mut self, chat: &str, run: &str) {
        self.set_turn(chat, |turn| {
            turn.insert("providerRunId".into(), run.into());
            turn.insert("state".into(), "streaming".into());
        });
    }

    fn waits_for_yes(&mut self, home: &impl Home, chat: &str, said: String, model: &Model) {
        let said = match said.is_empty() {
            true => format!(
                "{} needs your yes first. Your question is kept here.",
                model.name
            ),
            false => said,
        };
        if self.paints(chat) {
            return self.picture_over(chat, "not_sent", said, None);
        }
        let asked = self
            .work
            .now
            .chat(chat)
            .and_then(|chat| Some(question_mark(last_question(&chat.fields().ok()?)?)));
        let id = model.id.clone();
        self.ended_with(home, chat, "failed", Some(("approval_required", said)));
        self.set_turn(chat, |turn| {
            turn.insert("approvalOfferId".into(), id.into());
            turn.insert("questionMark".into(), asked.into());
        });
    }

    // ---- the answer ----

    /// The answer of the open conversation goes on where it is.
    pub fn take_up_answer(&mut self) {
        let chat = self.open_id().to_string();
        if self.busy() {
            return;
        }
        let Some(turn) = self.last_turn().filter(|turn| workspace::open_turn(turn)) else {
            return;
        };
        let run = words(turn, "providerRunId").to_string();
        if run.is_empty() {
            return;
        }
        // The choice may be another one by now. The turn names its own model.
        let name = words(turn, "modelName").to_string();
        let here = data::yes(turn, "onThisHome").then(|| words(turn, "model").to_string());
        let mut live = self.new_live(&chat, true);
        live.run = Some(run);
        live.model = name;
        live.here = here;
        live.line_at = self.own_now() + LINE_FIRST;
        self.lives.push(live);
        self.later(Step::Follow(chat));
    }

    pub async fn follow(&mut self, home: &impl Home, chat: &str) {
        let Some(run) = self.live_of(chat).and_then(|live| live.run.clone()) else {
            return;
        };
        let service = Service::Assistant;
        if let Err(refused) = self.right(home, service, "follow").await {
            // The answer goes on; the person can look again.
            self.refused(&refused);
            return self.ended_with(home, chat, "settlement_unknown", None);
        }
        let work = Work::Service {
            service,
            operation: "follow".into(),
        };
        match home
            .start(work, json!({ "run": run }).to_string().into_bytes())
            .await
        {
            Ok(task) => {
                if let Some(live) = self.live_of(chat) {
                    live.task = Some(task);
                }
            }
            Err(refused) => self.lost(home, chat, refused),
        }
    }

    /// Home cannot say more about this answer now.
    fn lost(&mut self, home: &impl Home, chat: &str, refused: Refused) {
        if refused.why == Why::NotFound {
            let said = "This Home does not have this answer any more.".to_string();
            return self.ended_with(home, chat, "interrupted", Some(("run_not_found", said)));
        }
        let live = self.live_of(chat);
        if live.is_some_and(|live| live.stopping || live.not_stopped) {
            // Nobody knows whether the model stopped, and the person reads that.
            let unconfirmed = |fields: &mut Fields| {
                fields.insert("unconfirmed".into(), true.into());
            };
            match self.paints(chat) {
                true => self.change_run(chat, unconfirmed),
                false => self.set_turn(chat, unconfirmed),
            }
            return self.ended_with(home, chat, "stopped", None);
        }
        if refused.why == Why::Timeout {
            return self.ended_with(home, chat, "settlement_unknown", None);
        }
        // Home itself said no: it is locked, or the model may not be asked. The
        // next question would meet the same.
        let code = match refused.why {
            Why::Denied => "denied",
            _ => "run_failed",
        };
        self.ended_with(home, chat, "failed", Some((code, refused.said)));
    }

    pub fn answer_moved(&mut self, task: u64, done: u64) {
        let live = self.lives.iter_mut().find(|live| live.task == Some(task));
        if let Some(live) = live.filter(|live| done > live.read) {
            live.done = live.done.max(done);
            self.later(Step::Read(task));
        }
    }

    pub async fn read_answer(&mut self, home: &impl Home, task: u64) {
        let Some(live) = self.lives.iter_mut().find(|live| live.task == Some(task)) else {
            return;
        };
        let before = live.text.len();
        while live.read < live.done {
            let room = (live.done - live.read).min(u64::from(READ)) as u32;
            let call = Call::ReadTask {
                task,
                from: live.read,
                max: room,
            };
            match home.call(call, Vec::new()).await {
                Ok((_, part)) if part.is_empty() => break,
                Ok((_, part)) => live.take(&part),
                // The end of the task says what is wrong.
                Err(_) => break,
            }
        }
        if live.text.len() != before {
            live.unsaved = live.words;
            let serial = live.serial;
            self.lines.stale.insert(serial);
        }
    }

    pub async fn answer_ended(&mut self, home: &impl Home, task: u64, ending: Ending) {
        let Some(live) = self.lives.iter_mut().find(|live| live.task == Some(task)) else {
            return let_go(home, task, &ending).await;
        };
        let (chat, words) = (live.chat.clone(), live.words);
        live.done = live.done.max(end_of(&ending).unwrap_or_default());
        self.read_answer(home, task).await;
        let_go(home, task, &ending).await;
        if let (false, Ending::Done(_)) = (words, &ending) {
            return self.picture_done(&chat);
        }
        match ending {
            Ending::Done(size) => {
                let live = self.live_of(&chat).map(|live| (live.read, live.stopping));
                let (read, stopping) = live.unwrap_or_default();
                if read < size {
                    let said = "Home did not hand over the whole answer.".to_string();
                    let refused = Refused {
                        why: Why::Timeout,
                        said,
                    };
                    return self.lost(home, &chat, refused);
                }
                let state = if stopping { "stopped" } else { "completed" };
                self.ended_with(home, &chat, state, None);
            }
            Ending::Failed(refused) if refused.why == Why::Conflict => {
                // Stopped, here or in another window.
                self.ended_with(home, &chat, "stopped", None);
            }
            Ending::Failed(refused) => self.lost(home, &chat, refused),
            Ending::Cancelled => self.lives.retain(|live| live.chat != chat),
        }
    }

    /// Keeps the answer and how the turn ended.
    fn ended_with(
        &mut self,
        home: &impl Home,
        chat: &str,
        state: &str,
        why: Option<(&str, String)>,
    ) {
        if self.paints(chat) {
            let said = why.map(|(_, said)| said).unwrap_or_default();
            return self.picture_over(chat, state, said, None);
        }
        let Some(place) = self.lives.iter().position(|live| live.chat == chat) else {
            return;
        };
        let live = self.lives.remove(place);
        let (thought, mut answer) = markdown::thoughts(&live.text);
        let mut thought = thought;
        if answer.is_empty() && !thought.is_empty() {
            // The model spent all its words on thinking; that is what it said.
            answer = std::mem::take(&mut thought);
        }
        let id = self.new_id(home, "m");
        let time = self.time();
        let unknown = state == "settlement_unknown";
        let empty = answer.is_empty() && state == "completed";
        let answered = !answer.is_empty();
        self.change_chat(chat, |fields| {
            let turn = turn_mut(fields);
            turn.insert("state".into(), if empty { "failed" } else { state }.into());
            if !unknown {
                // Without the time it is still known that it ended.
                turn.insert("completedAt".into(), time.0.unwrap_or(1).into());
            }
            if let Some((code, said)) = &why {
                turn.insert("error".into(), (*code).into());
                turn.insert("said".into(), data::cut_bytes(said, 600).into());
            } else if empty {
                turn.insert("error".into(), "empty_reply".into());
            }
            // A yes may still bring the new answer.
            let waits = why
                .as_ref()
                .is_some_and(|(code, _)| *code == "approval_required");
            if answered {
                put_answer(fields, (id, time), (&answer, &thought), unknown);
            } else if !unknown && !waits {
                keep_replaced(fields);
            }
            time.stamp(fields, "updatedAt");
        });
        if answered {
            self.after_messages_changed(chat, live.serial);
        }
        self.later(Step::Save);
        let own = self.open_id() == chat;
        if own
            && answered
            && state == "completed"
            && live.here.is_some()
            && matches!(self.view, View::Chat | View::Reading(_))
        {
            let now = self.own_now();
            self.reading = live.run.map(|run| Reading {
                run,
                next: now + READING_INTERVAL,
                until: now + 600_000,
                retry: false,
            });
        }
        if !own && state == "completed" {
            let title = self.work.now.chat(chat).map(|chat| chat.head.title.clone());
            let title = title.unwrap_or_default();
            if empty {
                self.say(
                    format!("The model answered with nothing in “{title}”."),
                    Tone::Bad,
                );
            } else {
                self.say(format!("The answer in “{title}” is there."), Tone::Good);
            }
        }
        if !own || self.queue.is_empty() {
            return;
        }
        match (state, why.map(|(code, _)| code)) {
            ("completed", _) | ("failed", Some("run_failed" | "context_overflow")) => {
                self.next_question(home);
            }
            // What waits for a yes, or for a look how it ended, waits with it.
            ("settlement_unknown", _) | (_, Some("approval_required")) => {}
            // Who stops an answer, or whose Home says no, sends nothing by it.
            _ => self.leave_queue(),
        }
    }

    /// Gives the new last message its serial, so its line stays the same one.
    fn after_messages_changed(&mut self, chat: &str, serial: u32) {
        let Some(open) = self.open.as_mut().filter(|open| open.id == chat) else {
            return;
        };
        let count = messages(&open.fields).len();
        // The answer stands last. It took the place of its first half, or of
        // the answers that it replaces.
        open.serials.truncate(count.saturating_sub(1));
        while open.serials.len() < count {
            open.serials.push(serial);
        }
        self.lines.changed(serial);
    }

    pub fn next_partial(&self) -> Option<u64> {
        self.lives
            .iter()
            .filter(|live| self.keeps && live.unsaved)
            .map(|live| live.kept + KEEP)
            .min()
    }

    /// What is written so far goes into the record now and then.
    pub fn keep_partials(&mut self, closing: bool) {
        let now = self.own_now();
        let mut parts = Vec::new();
        for live in &mut self.lives {
            if live.unsaved && (closing || now >= live.kept + KEEP) {
                live.unsaved = false;
                live.kept = now;
                let (thought, answer) = markdown::thoughts(&live.text);
                if thought.is_empty() && answer.is_empty() {
                    continue;
                }
                parts.push((live.chat.clone(), live.serial, thought, answer));
            }
        }
        let time = self.time();
        for (chat, serial, thought, answer) in parts {
            let answer = if answer.is_empty() { &thought } else { &answer };
            let id = format!("m-{chat}-{serial}");
            self.change_chat(&chat, |fields| {
                put_answer(fields, (id, time), (answer, &thought), true)
            });
            self.after_messages_changed(&chat, serial);
        }
    }

    // ---- the person ----

    pub fn stop(&mut self, home: &impl Home) {
        let chat = self.open_id().to_string();
        let Some(live) = self.live_of(&chat) else {
            return;
        };
        if std::mem::replace(&mut live.stopping, true) {
            return;
        }
        let (run, in_line) = (live.run.clone(), live.asks_at.take().is_some());
        if let Some(run) = run {
            self.later(Step::End(run));
        }
        // From the press on nothing more goes out by itself.
        self.leave_queue();
        self.field_rests();
        if in_line {
            self.ended_with(home, &chat, "stopped", None);
        }
    }

    /// Home could not stop this run: it goes on, and Stop can be pressed again.
    pub fn not_stopped(&mut self, run: &str) {
        let own = |live: &&mut Live| live.run.as_deref() == Some(run);
        if let Some(live) = self.lives.iter_mut().find(own) {
            live.stopping = false;
            live.not_stopped = true;
        }
    }

    fn next_question(&mut self, home: &impl Home) {
        if self.queue.is_empty() {
            return;
        }
        if self.not_now().is_some() {
            // It would stand above an idle field for good.
            return self.leave_queue();
        }
        let next = self.queue.remove(0);
        self.ask_with(home, &next.text, next.parts);
    }

    /// The question of this answer, and what goes when it is asked anew.
    pub fn again(&self, answer: u32) -> Option<Again> {
        let open = self.open.as_ref()?;
        let all = messages(&open.fields);
        let place = open.serials.iter().position(|own| *own == answer)?;
        let asked = all[..place.min(all.len())].iter().rposition(is_question)?;
        let (later, whole) = (later_than(all, asked), all.len() - asked - 1);
        let own = place == asked + 1 && later < whole;
        let later = if own { later } else { whole };
        Some(Again { asked, later, own })
    }

    /// The person wants this answer written anew. When other messages go with
    /// it, Assistant says so first.
    pub fn answer_again(&mut self, home: &impl Home, answer: u32) {
        if self.busy() {
            return self.say(WRITING, Tone::Neutral);
        }
        if self.not_now().is_some() {
            return;
        }
        if self.turn_is_open() {
            return self.say(OPEN_TURN, Tone::Warning);
        }
        let Some(again) = self.again(answer) else {
            let said = "The question of this answer is gone. Ask it again below.";
            return self.say(said, Tone::Neutral);
        };
        if again.later == 0 {
            return self.ask_from(home, again.asked);
        }
        self.counted = again.later;
        self.asked = Some(Asked::Again(answer));
    }

    /// The person said yes to what goes. `false`: something changed since then.
    pub fn answer_again_now(&mut self, home: &impl Home, answer: u32) -> bool {
        if self.busy() {
            self.problem = WRITING.into();
            return false;
        }
        if let Some(said) = self.not_now() {
            self.problem = said;
            return false;
        }
        let Some(again) = self.again(answer) else {
            self.say("This answer is not there any more.", Tone::Neutral);
            return true;
        };
        if self.counts_anew(again.later) {
            return false;
        }
        self.ask_from(home, again.asked);
        true
    }

    /// Whether more messages would go now than the person read.
    pub fn counts_anew(&mut self, later: usize) -> bool {
        if later == self.counted {
            return false;
        }
        self.counted = later;
        self.problem = "The conversation changed just now. Look at the number once more.".into();
        true
    }

    /// Asks the last question once more.
    pub fn ask_again(&mut self, home: &impl Home) {
        if self.busy() || self.not_now().is_some() {
            return;
        }
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let asked = |message: &Value| is_question(message) && !is_replaced(message);
        if let Some(last) = messages(&open.fields).iter().rposition(asked) {
            self.ask_from(home, last);
        }
    }

    /// Asks the question at this place. What came after it stays in the record
    /// until the new answer has words.
    fn ask_from(&mut self, home: &impl Home, asked: usize) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        keep_replaced(&mut open.fields);
        for message in &mut messages_mut(&mut open.fields)[asked + 1..] {
            if let Some(message) = message.as_object_mut() {
                message.insert("replaced".into(), true.into());
            }
        }
        open.changed = true;
        let chat = open.id.clone();
        self.lines.begin_at_end();
        self.ask_last(home, &chat);
    }

    /// How many messages of other questions go with a changed question.
    pub fn later_than(&self, question: u32) -> usize {
        let Some(open) = &self.open else { return 0 };
        let all = messages(&open.fields);
        let place = open.serials.iter().position(|own| *own == question);
        place
            .filter(|place| *place < all.len())
            .map_or(0, |place| later_than(all, place))
    }

    /// Asks a changed question; everything after it goes.
    pub fn ask_anew(&mut self, home: &impl Home, serial: u32, text: &str) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let Some(place) = open.serials.iter().position(|own| *own == serial) else {
            return;
        };
        let all = messages(&open.fields);
        let first = all.first().and_then(Value::as_object);
        let named = first.map(|first| markdown::title(workspace::message_text(first)));
        if place == 0 && named.as_deref() == Some(words(&open.fields, "title")) {
            // It was named after the question that changes now.
            open.fields.insert("title".into(), "".into());
        }
        messages_mut(&mut open.fields).truncate(place);
        open.serials.truncate(place);
        open.fields.remove("lastTurn");
        self.ask_with(home, text, Vec::new());
    }

    /// Asks first. While an answer is written nothing around it goes.
    pub fn delete_asked(&mut self, serial: u32) {
        match self.busy() {
            true => self.say(WRITING, Tone::Neutral),
            false => self.asked = Some(Asked::DeleteMessage(serial)),
        }
    }

    pub fn delete_message(&mut self, serial: u32) {
        if self.busy() {
            return self.say(WRITING, Tone::Neutral);
        }
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let Some(place) = open.serials.iter().position(|own| *own == serial) else {
            return;
        };
        let all = messages(&open.fields);
        let asked = |message: &Value| is_question(message) && !is_replaced(message);
        if all.iter().rposition(asked) == Some(place) {
            if turn(&open.fields).is_some_and(workspace::open_turn) {
                return self.say(OPEN_TURN, Tone::Neutral);
            }
            open.fields.remove("lastTurn");
        }
        messages_mut(&mut open.fields).remove(place);
        open.serials.remove(place);
        let chat = open.id.clone();
        let time = self.time();
        self.change_chat(&chat, |fields| time.stamp(fields, "updatedAt"));
        self.lines.all_new();
    }

    /// Looks once more how a turn ended.
    pub fn look_again(&mut self) {
        let chat = self.open_id().to_string();
        let Some(turn) = self.last_turn() else { return };
        let (run, request) = (words(turn, "providerRunId"), words(turn, "createRequestId"));
        if run.is_empty() && self.sent.contains(request) {
            // The same name, so Home answers with the run it has.
            let live = self.new_live(&chat, true);
            self.lives.push(live);
            return self.later(Step::Ask(chat));
        }
        self.take_up_answer();
    }

    /// The person leaves it at that, and the next question goes out.
    pub fn leave_turn(&mut self, home: &impl Home) {
        let chat = self.open_id().to_string();
        let time = self.time();
        self.change_chat(&chat, |fields| {
            let turn = turn_mut(fields);
            turn.insert("state".into(), "interrupted".into());
            turn.insert("completedAt".into(), time.0.unwrap_or(1).into());
            turn.insert("left".into(), true.into());
            keep_replaced(fields);
        });
        self.next_question(home);
    }

    /// Whether the yes for the last question is there.
    pub fn yes_is_there(&self) -> bool {
        let Some(open) = &self.open else { return false };
        let Some(turn) = turn(&open.fields) else {
            return false;
        };
        let same = match last_question(&open.fields) {
            Some(asked) => {
                let mark = words(turn, "questionMark");
                mark.is_empty() || mark == question_mark(asked)
            }
            None => false,
        };
        let model = self.models.chosen(&self.choice());
        same && model.is_some_and(|model| model.ready && model.id == words(turn, "approvalOfferId"))
    }

    /// What there is to say about the last turn of the open conversation.
    pub fn told(&self) -> Option<Told> {
        let live = self
            .lives
            .iter()
            .find(|live| live.chat == self.open_id() && live.words);
        if let Some(live) = live {
            let (_, text) = markdown::thoughts(&live.text);
            // Of two questions to one model of this Home the first goes first.
            let first = |other: &&Live| other.here == live.here && other.serial < live.serial;
            let behind = live.here.is_some() && self.lives.iter().any(|other| first(&other));
            let text = match () {
                _ if live.stopping => "Stopping…".to_string(),
                _ if live.asks_at.is_some() => IN_LINE.to_string(),
                _ if behind && live.run.is_some() && live.text.is_empty() => IN_LINE.to_string(),
                _ if live.before > 1 && live.text.is_empty() => format!(
                    "{} questions are before yours. Yours is answered after them.",
                    live.before
                ),
                _ if live.before == 1 && live.text.is_empty() => IN_LINE.to_string(),
                _ if live.run.is_none() => format!("Asking {}…", live.model),
                _ if text.is_empty() => "Thinking…".to_string(),
                _ => "Writing the answer…".to_string(),
            };
            return Some(Told {
                text,
                ..Told::default()
            });
        }
        let turn = self.last_turn()?;
        let said = words(turn, "said");
        let bad = |text: &str| Told {
            text: text.into(),
            bad: true,
            again: true,
            ..Told::default()
        };
        if turn.get("attachmentAllowed") == Some(&Value::Bool(false)) {
            return None;
        }
        if workspace::foreign_turn(turn) && data::number(turn.get("completedAt")) == 0 {
            return (words(turn, "state") == "settlement_unknown").then(|| {
                bad("An older version of Home asked this. How it ended is not known here.")
            });
        }
        if workspace::open_turn(turn) {
            return Some(Told {
                look: !words(turn, "providerRunId").is_empty()
                    || self.sent.contains(words(turn, "createRequestId")),
                leave: true,
                ..bad("Home does not know how this answer ended. If you ask again, the model may answer twice.")
            });
        }
        if turn.get("outputRetained") == Some(&Value::Bool(false)) {
            return Some(bad(
                "The answer was finished, but this Home did not keep it.",
            ));
        }
        match (words(turn, "state"), words(turn, "error")) {
            ("failed", "approval_required") if self.yes_is_there() => Some(Told {
                text: "You said yes. Your question is still here.".into(),
                go_on: true,
                ..Told::default()
            }),
            ("failed", "approval_required") => Some(Told {
                text: match said {
                    "" => "This model needs your yes first. Your question is kept here.".into(),
                    said => said.into(),
                },
                review: true,
                ..Told::default()
            }),
            ("failed", "empty_reply") => Some(bad("The model answered with nothing.")),
            ("failed", _) => Some(bad(match said {
                "" => "The model could not answer.",
                said => said,
            })),
            ("interrupted", _) if data::yes(turn, "left") => None,
            ("interrupted", _) => Some(bad(match said {
                "" => "This answer was cut off.",
                said => said,
            })),
            ("stopped", _) => Some(Told {
                // Home can end its own question to an online model. Nobody knows
                // whether that model stopped as well.
                text: match (data::yes(turn, "unconfirmed"), turn.get("onThisHome").and_then(Value::as_bool)) {
                    (false, Some(true)) => "Stopped.",
                    (false, Some(false)) => "Stopped here. The online model may still finish its answer.",
                    (true, Some(false)) => "Stopped here. The model is not on this Home and may still finish its answer.",
                    _ => "Stopped here. The model may still finish its answer.",
                }
                .into(),
                again: true,
                ..Told::default()
            }),
            _ => None,
        }
    }
}

impl Live {
    /// A model of this Home got the question, and there is no word yet.
    fn waits_for_words(&self) -> bool {
        self.words
            && self.here.is_some()
            && self.run.is_some()
            && self.text.is_empty()
            && !self.stopping
    }

    fn take(&mut self, part: &[u8]) {
        self.read += part.len() as u64;
        self.half.extend_from_slice(part);
        let (whole, bad) = match std::str::from_utf8(&self.half) {
            Ok(text) => (text.len(), 0),
            Err(error) => (error.valid_up_to(), error.error_len().unwrap_or(0)),
        };
        let rest = self.half.split_off(whole);
        // `whole` is where the valid letters end.
        self.text.push_str(&String::from_utf8_lossy(&self.half));
        self.half = rest;
        if bad > 0 {
            // No letter ever begins like this; the rest is still good.
            self.half.drain(..bad);
            self.text.push('\u{fffd}');
            if !self.half.is_empty() {
                self.take(&[]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_that_come_in_halves_come_together() {
        let mut app = Assistant::default();
        let mut live = app.new_live("a", true);
        let text = "Grüße 🙂 ok";
        for byte in text.as_bytes() {
            live.take(&[*byte]);
        }
        assert_eq!((live.text.as_str(), live.read), (text, text.len() as u64));
        live.take(b"a\xff\xffb\xe2\x82");
        live.take(b"\xac");
        assert_eq!(live.text, format!("{text}a\u{fffd}\u{fffd}b€"));
    }

    #[test]
    fn the_first_half_of_an_answer_becomes_the_whole() {
        let mut fields = Fields::new();
        fields.insert("id".into(), "c".into());
        fields.insert(
            "messages".into(),
            json!([{ "id": "q", "role": "user", "text": "?" }]),
        );
        put_answer(&mut fields, ("a1".into(), Now(Some(5))), ("ha", ""), true);
        put_answer(
            &mut fields,
            ("a2".into(), Now(Some(6))),
            ("half", "hm"),
            true,
        );
        assert_eq!(messages(&fields).len(), 2);
        put_answer(
            &mut fields,
            ("a3".into(), Now(Some(7))),
            ("half and whole", ""),
            false,
        );
        let answer = messages(&fields)[1].as_object().unwrap();
        assert_eq!(words(answer, "id"), "a1");
        assert_eq!(answer["createdAt"], 5, "it began with its first word");
        assert_eq!(words(answer, "parentId"), "q");
        assert_eq!(words(answer, "text"), "half and whole");
        assert!(answer.get("partial").is_none() && answer.get("thinking").is_none());
        put_answer(&mut fields, ("a4".into(), Now(None)), ("next", ""), false);
        assert_eq!(messages(&fields).len(), 3);
    }
}
