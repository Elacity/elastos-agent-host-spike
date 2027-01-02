//! The order of things: code shown, phone said yes, connection stands, end.

use crate::approved::{self, Account};
use crate::relay::{self, usable_id, Frame, Kind, Line};
use crate::seal::{agree, open, public_of, random, seal_new, Key};
use crate::sign_in;
use crate::{
    Answer, Ask, AskId, Connection, End, Event, HomeCard, Ignored, Now, PairingCode, Refusal,
    Stage, Step, Waiting, What, Why, MAX_FRAME,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const FIVE_MINUTES: u64 = 300;
const ONE_DAY: u64 = 86_400;
pub(crate) const SEVEN_DAYS: u64 = 7 * ONE_DAY;
/// Questions whose time is not over, and all that Home still knows.
pub(crate) const MAX_OPEN: usize = 16;
pub(crate) const MAX_WAITING: usize = 64;
/// Each message of the phone is remembered, so that it counts once. A
/// connection that has reached this ends; forgetting would let old ones count again.
pub(crate) const MAX_HEARD: usize = 4096;
/// The largest whole number that every phone's program reads exactly.
pub(crate) const MAX_NUMBER: u64 = (1 << 53) - 1;

const PROPOSE: Kind = waking(1100, FIVE_MINUTES);
const SETTLED: Kind = kind(1103, FIVE_MINUTES);
const UPDATED: Kind = kind(1105, ONE_DAY);
const EXTENDED: Kind = kind(1107, ONE_DAY);
const EVENT_HEARD: Kind = kind(1111, FIVE_MINUTES);
const DELETE: Kind = kind(1112, ONE_DAY);
const DELETED: Kind = kind(1113, ONE_DAY);
const PONG: Kind = kind(1115, 30);
const PAIRING_DELETE: Kind = kind(1000, ONE_DAY);
const PAIRING_DELETED: Kind = kind(1001, ONE_DAY);
const PAIRING_PONG: Kind = kind(1003, 30);
const PAIRING_EXTENDED: Kind = kind(1005, FIVE_MINUTES);
const UNKNOWN_METHOD: Kind = kind(0, ONE_DAY);
const REQUEST: u64 = 1108;

const fn kind(tag: u64, ttl: u64) -> Kind {
    Kind {
        tag,
        ttl,
        prompt: false,
    }
}

/// The person has to look at the phone for these.
const fn waking(tag: u64, ttl: u64) -> Kind {
    Kind {
        tag,
        ttl,
        prompt: true,
    }
}

/// When something is over, by the clock of the day or by the steady one.
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Deadline {
    unix: u64,
    seconds: u64,
    #[serde(skip)]
    steady: Option<Instant>,
}

impl Deadline {
    pub(crate) fn after(now: Now, seconds: u64) -> Self {
        Self {
            unix: now.unix.saturating_add(seconds),
            seconds,
            steady: now.steady.checked_add(Duration::from_secs(seconds)),
        }
    }
    pub(crate) fn over(&self, now: Now) -> bool {
        now.unix >= self.unix || self.steady.is_some_and(|steady| now.steady >= steady)
    }
    /// After a start the steady clock begins anew, with no more than is left.
    pub(crate) fn resume(&mut self, now: Now) -> bool {
        let left = self.unix.saturating_sub(now.unix).min(self.seconds);
        self.steady = now.steady.checked_add(Duration::from_secs(left));
        self.seconds <= SEVEN_DAYS && self.steady.is_some()
    }
}

/// One key, and the messages of the phone that came with it.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Channel {
    key: Key,
    pub(crate) heard: BTreeSet<String>,
}

impl Channel {
    fn new(key: Key) -> Self {
        Self {
            key,
            heard: BTreeSet::new(),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Link {
    #[default]
    None,
    Shown(Shown),
    Settling(Settling),
    Stands(Stands),
}

/// The square code is on the screen.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Shown {
    pub(crate) channel: Channel,
    private: Key,
    proposal: u64,
    pub(crate) until: Deadline,
}

/// The phone said yes and has not said yet what it allows.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settling {
    pub(crate) channel: Channel,
    phone_key: String,
    pub(crate) until: Deadline,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stands {
    pub(crate) channel: Channel,
    phone: String,
    pub(crate) accounts: Vec<Account>,
    pub(crate) until: Deadline,
    pub(crate) questions: Vec<Question>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Asked {
    Signature,
    Payment,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Question {
    id: u64,
    asked: Asked,
    relay_has_it: bool,
    late: bool,
    /// The end of the time for its answer. For a late one, the end of the day in
    /// which its answer is still told.
    pub(crate) until: Deadline,
}

/// One message of the phone, opened.
enum Heard {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Reply {
        id: u64,
        said: Said,
    },
}

enum Said {
    Yes(Value),
    Error(i64),
    Unreadable,
}

fn hear(words: &[u8]) -> Option<Heard> {
    let mut words: Map<String, Value> = serde_json::from_slice(words).ok()?;
    let id = words.remove("id").filter(usable_id)?;
    if let Some(method) = words.remove("method") {
        return Some(Heard::Request {
            id,
            method: method.as_str()?.to_owned(),
            params: words.remove("params").unwrap_or_default(),
        });
    }
    let said = match (words.remove("result"), words.remove("error")) {
        (Some(result), None) => Said::Yes(result),
        (None, Some(error)) => error["code"].as_i64().map_or(Said::Unreadable, Said::Error),
        _ => Said::Unreadable,
    };
    // Home's numbers are numbers. A phone that sends one back as text still
    // means it, and its answer can say that money moved.
    let id = id
        .as_u64()
        .or_else(|| approved::whole_number(id.as_str()?))?;
    Some(Heard::Reply { id, said })
}

/// The codes of the specification with which a person says no.
fn is_no(code: i64) -> bool {
    matches!(code, 4001 | 5000..=5003)
}

fn unusable() -> Event {
    Event::Ignored(Ignored::UnknownMessage)
}

fn yes(id: &Value) -> Value {
    json!({"id": id, "jsonrpc": "2.0", "result": true})
}

fn no(id: &Value, code: i64, why: &str) -> Value {
    json!({"id": id, "jsonrpc": "2.0", "error": {"code": code, "message": why}})
}

/// Letters that end a line or turn its direction do not belong in a name.
fn clean_name(name: &str) -> String {
    let hidden = |letter: char| {
        letter.is_control()
            || matches!(letter, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    name.chars()
        .filter(|letter| !hidden(*letter))
        .take(80)
        .collect()
}

/// One Home's talk with one phone wallet.
pub struct Talk {
    pub(crate) chains: Vec<u64>,
    /// Home's own key for the relay service.
    pub(crate) caller: Key,
    /// The number of the last message to a phone.
    pub(crate) last_id: u64,
    pub(crate) link: Link,
    pub(crate) line: Line,
}

impl std::fmt::Debug for Talk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Talk(..)")
    }
}

impl Talk {
    /// A talk without a connection. `chains` are those that Home can use.
    pub fn new(chains: Vec<u64>) -> Result<Self, Refusal> {
        if !(1..=64).contains(&chains.len()) {
            return Err(Refusal::BadInput("the list of chains"));
        }
        Ok(Self {
            chains,
            caller: Key::new()?,
            last_id: 0,
            link: Link::None,
            line: Line::default(),
        })
    }

    /// Where the line goes, signed for this one time. It holds a pass: never log it.
    pub fn address(&self, project: &str, now: Now) -> Result<Zeroizing<String>, Refusal> {
        let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
        if !(8..=128).contains(&project.len()) || !project.bytes().all(plain) {
            return Err(Refusal::BadInput("the project"));
        }
        let subject = hex::encode(random::<32>()?);
        let token = sign_in::token(&self.caller, &subject, sign_in::RELAY, now.unix)
            .ok_or(Refusal::SavedUnreadable)?;
        Ok(Zeroizing::new(format!(
            "{}/?auth={token}&projectId={project}",
            sign_in::RELAY
        )))
    }

    /// The line stands. Home listens again and gives out what still waits; a
    /// question is not among it.
    pub fn line_opened(&mut self, now: Now) -> Step {
        let mut step = Step::default();
        self.line.close();
        self.look_at_the_time(now, &mut step);
        let topic = self.channel().map(|channel| channel.key.topic());
        self.line.open(topic, now, &mut step);
        step
    }

    pub fn line_closed(&mut self) {
        self.line.close();
    }

    /// Makes a new square code. An older one is void from here on. The phone
    /// shows the words of `card`.
    pub fn connect(&mut self, card: &HomeCard, now: Now) -> Result<(PairingCode, Step), Refusal> {
        if [&card.name, &card.description, &card.url]
            .iter()
            .any(|words| words.len() > 1024)
        {
            return Err(Refusal::BadInput("the words about Home"));
        }
        if matches!(&self.link, Link::Stands(stands) if !stands.until.over(now)) {
            return Err(Refusal::AlreadyConnected);
        }
        let (private, key) = (Key::new()?, Key::new()?);
        let id = self.next_id(now)?;
        let until = Deadline::after(now, FIVE_MINUTES);
        let proposal = json!({"id": id, "jsonrpc": "2.0", "method": "wc_sessionPropose", "params": {
            "requiredNamespaces": {},
            "optionalNamespaces": approved::wish(&self.chains),
            "relays": [{"protocol": "irn"}],
            "proposer": {"publicKey": hex::encode(public_of(&private)), "metadata": {
                "name": card.name, "description": card.description,
                "url": card.url, "icons": []}},
            "expiryTimestamp": until.unix}});
        let message = seal_new(&key, &proposal)?;

        // Used up here, so that the goodbye to an older code gets its own.
        self.last_id = id;
        let mut step = Step::default();
        self.look_at_the_time(now, &mut step);
        self.take_back(now, &mut step);
        let topic = key.topic();
        let code = Zeroizing::new(format!(
            "wc:{topic}@2?relay-protocol=irn&symKey={}&expiryTimestamp={}",
            *key.hex(),
            until.unix
        ));
        self.line.listen(topic.clone(), now, &mut step);
        self.line
            .send_sealed(topic, message, PROPOSE, now, &mut step);
        self.link = Link::Shown(Shown {
            channel: Channel::new(key),
            private,
            proposal: id,
            until,
        });
        Ok((PairingCode(code), step))
    }

    /// The person takes the code away or ends the connection. The phone is told.
    pub fn end(&mut self, now: Now) -> Step {
        let mut step = Step::default();
        self.look_at_the_time(now, &mut step);
        if let Link::Stands(stands) = &self.link {
            stands.leave_unknown(&mut step);
            step.events.push(Event::Ended(End::ByHome));
        }
        self.take_back(now, &mut step);
        step
    }

    /// Whether [`Talk::ask`] would ask this now. Nothing is used up, so that the
    /// owner can look before a yes of the person is.
    pub fn check(&self, ask: &Ask, now: Now) -> Result<(), Refusal> {
        self.question(ask, now).map(|_| ())
    }

    /// Asks the phone. Everything is looked at first; only then is a number used.
    pub fn ask(&mut self, ask: &Ask, now: Now) -> Result<(AskId, Step), Refusal> {
        let (question, topic, message) = self.question(ask, now)?;
        let Link::Stands(stands) = &mut self.link else {
            return Err(Refusal::NoConnection);
        };
        let id = AskId(question.id);
        self.last_id = question.id;
        stands.questions.push(question);
        let kind = waking(REQUEST, ask.seconds);
        let frame = self.line.question(&topic, &message, kind, id, now);
        let step = Step {
            events: Vec::new(),
            frames: vec![frame],
        };
        Ok((id, step))
    }

    /// A question whose frame did surely not go out, or that the person took
    /// back. An answer to it finds nothing any more.
    pub fn withdraw(&mut self, id: AskId) {
        if let Link::Stands(stands) = &mut self.link {
            stands.questions.retain(|question| question.id != id.0);
        }
    }

    /// The question, its topic and its envelope, or why it cannot be asked.
    fn question(&self, ask: &Ask, now: Now) -> Result<(Question, String, String), Refusal> {
        let id = self.next_id(now)?;
        let Link::Stands(stands) = &self.link else {
            return Err(Refusal::NoConnection);
        };
        if stands.until.over(now) {
            return Err(Refusal::NoConnection);
        }
        if !self.line.is_open() {
            return Err(Refusal::LineClosed);
        }
        let account = stands
            .accounts
            .iter()
            .find(|account| {
                account.chain == ask.chain && account.address.eq_ignore_ascii_case(&ask.address)
            })
            .ok_or(Refusal::AddressNotAllowed)?;
        let (asked, allowed, method, params) = match &ask.what {
            What::Words(words) if words.is_empty() => return Err(Refusal::BadInput("the words")),
            What::Words(words) => (
                Asked::Signature,
                account.can_sign,
                approved::SIGN,
                json!([format!("0x{}", hex::encode(words)), account.address]),
            ),
            What::Payment(fields) => {
                check_payment(fields, ask)?;
                (
                    Asked::Payment,
                    account.can_pay,
                    approved::PAY,
                    json!([fields]),
                )
            }
        };
        if !allowed {
            return Err(Refusal::KindNotAllowed);
        }
        if !(FIVE_MINUTES..=SEVEN_DAYS).contains(&ask.seconds) {
            return Err(Refusal::BadInput("the time for the answer"));
        }
        let open = stands.questions.iter().filter(|known| !known.late).count();
        if open >= MAX_OPEN || stands.questions.len() >= MAX_WAITING {
            return Err(Refusal::TooManyOpen);
        }
        let until = Deadline::after(now, ask.seconds);
        let message = seal_new(
            &stands.channel.key,
            &json!({"id": id, "jsonrpc": "2.0", "method": "wc_sessionRequest", "params": {
                "chainId": format!("eip155:{}", ask.chain),
                "request": {"method": method, "params": params, "expiryTimestamp": until.unix}}}),
        )?;
        if !Line::takes(message.len()) {
            return Err(Refusal::TooLarge);
        }
        let question = Question {
            id,
            asked,
            relay_has_it: false,
            late: false,
            until,
        };
        Ok((question, stands.channel.key.topic(), message))
    }

    /// One text frame of the relay service.
    pub fn receive(&mut self, frame: &str, now: Now) -> Step {
        let mut step = Step::default();
        self.look_at_the_time(now, &mut step);
        match relay::read(frame) {
            None => step.events.push(Event::Ignored(Ignored::UnknownFrame)),
            Some(Frame::Reply { id, result }) => {
                let current = self.channel().map(|channel| channel.key.topic());
                let taken = self
                    .line
                    .reply(id, result, current.as_deref(), now, &mut step);
                if let (Some(AskId(taken)), Link::Stands(stands)) = (taken, &mut self.link) {
                    for question in &mut stands.questions {
                        question.relay_has_it |= question.id == taken;
                    }
                }
            }
            Some(Frame::Delivery { id, topic, message }) => {
                self.deliver(&topic, &message, now, &mut step);
                step.frames.push(relay::receipt(&id));
            }
        }
        step
    }

    /// Call it now and then, at least when [`Connection::until`] or the time of
    /// a question or a code is reached.
    pub fn tick(&mut self, now: Now) -> Step {
        let mut step = Step::default();
        self.look_at_the_time(now, &mut step);
        step
    }

    pub fn stage(&self) -> Stage {
        match &self.link {
            Link::None => Stage::None,
            Link::Shown(shown) => Stage::CodeShown {
                until: shown.until.unix,
            },
            Link::Settling(settling) => Stage::Settling {
                until: settling.until.unix,
            },
            Link::Stands(stands) => Stage::Connected {
                until: stands.until.unix,
            },
        }
    }

    pub fn line_is_open(&self) -> bool {
        self.line.is_open()
    }

    /// Whether something still waits for an open line, for example a goodbye.
    pub fn has_unsent(&self) -> bool {
        !self.line.unsent.is_empty()
    }

    pub fn connection(&self) -> Option<Connection> {
        match &self.link {
            Link::Stands(stands) => Some(stands.view()),
            _ => None,
        }
    }

    /// A name of the code or the connection that is there now. It stays the same
    /// while that one lasts, and another one has another name.
    pub fn mark(&self) -> Option<String> {
        let topic = self.channel()?.key.topic();
        let mark = ring::digest::digest(&ring::digest::SHA256, topic.as_bytes());
        Some(hex::encode(mark))
    }

    /// The questions without an answer, the oldest first.
    pub fn waiting(&self) -> Vec<Waiting> {
        let Link::Stands(stands) = &self.link else {
            return Vec::new();
        };
        let view = |question: &Question| Waiting {
            id: AskId(question.id),
            relay_has_it: question.relay_has_it,
            late: question.late,
        };
        stands.questions.iter().map(view).collect()
    }

    pub(crate) fn channel(&self) -> Option<&Channel> {
        match &self.link {
            Link::None => None,
            Link::Shown(shown) => Some(&shown.channel),
            Link::Settling(settling) => Some(&settling.channel),
            Link::Stands(stands) => Some(&stands.channel),
        }
    }

    /// Always larger than the last one, also when the clock is put back.
    fn next_id(&self, now: Now) -> Result<u64, Refusal> {
        let chance = u64::from(u32::from_le_bytes(random()?)) % 1_000_000;
        let id = now
            .unix
            .saturating_mul(1_000_000)
            .saturating_add(chance)
            .max(self.last_id.saturating_add(1));
        if id > MAX_NUMBER {
            return Err(Refusal::BadInput("the clock"));
        }
        Ok(id)
    }

    fn look_at_the_time(&mut self, now: Now, step: &mut Step) {
        self.line.drop_old(now);
        match &mut self.link {
            Link::Shown(shown) if shown.until.over(now) => {
                step.events.push(Event::NotConnected(Why::TimeOver));
                self.leave(now, step);
            }
            Link::Settling(settling) if settling.until.over(now) => {
                step.events.push(Event::NotConnected(Why::TimeOver));
                self.take_back(now, step);
            }
            Link::Stands(stands) if stands.until.over(now) => {
                stands.leave_unknown(step);
                step.events.push(Event::Ended(End::TimeOver));
                self.leave(now, step);
            }
            Link::Stands(stands) => {
                stands.questions.retain_mut(|question| {
                    if !question.until.over(now) {
                        return true;
                    }
                    if question.late {
                        return false;
                    }
                    step.events.push(Event::NoAnswer(AskId(question.id)));
                    // A signature that comes too late is nothing any more. Money
                    // that moved is still told, for one day.
                    question.late = true;
                    question.until = Deadline::after(now, ONE_DAY);
                    question.asked == Asked::Payment
                });
            }
            _ => {}
        }
    }

    /// Forgets the key. What comes for it later finds nothing, and what still
    /// waited to go out for it is void.
    fn leave(&mut self, now: Now, step: &mut Step) {
        let topic = self.channel().map(|channel| channel.key.topic());
        self.link = Link::None;
        if let Some(topic) = topic {
            self.line.drop_topic(&topic);
            self.line.leave(&topic, now, step);
        }
    }

    /// Tells the phone that it is over, and forgets the key.
    fn take_back(&mut self, now: Now, step: &mut Step) {
        let (method, kind) = match &self.link {
            Link::None => return,
            Link::Shown(_) => ("wc_pairingDelete", PAIRING_DELETE),
            _ => ("wc_sessionDelete", DELETE),
        };
        // Without a number only the goodbye is missing; the end itself always works.
        let goodbye = self.channel().and_then(|channel| {
            let id = self.next_id(now).ok()?;
            let words = json!({"id": id, "jsonrpc": "2.0", "method": method,
                "params": {"code": 6000, "message": "Ended in Home."}});
            let sealed = seal_new(&channel.key, &words).ok()?;
            Some((id, channel.key.topic(), sealed))
        });
        self.leave(now, step);
        if let Some((id, topic, message)) = goodbye {
            self.last_id = id;
            self.line.send_sealed(topic, message, kind, now, step);
        }
    }

    fn deliver(&mut self, topic: &str, message: &str, now: Now, step: &mut Step) {
        let ignored = |what| Event::Ignored(what);
        let Some(channel) = self
            .channel()
            .filter(|channel| channel.key.topic() == topic)
        else {
            return step.events.push(ignored(Ignored::NotOurs));
        };
        let Some(words) = open(&channel.key, message) else {
            return step.events.push(ignored(Ignored::BrokenSeal));
        };
        let Some(heard) = hear(&words) else {
            return step.events.push(unusable());
        };
        let (id, method, params) = match heard {
            Heard::Reply { id, said } => return self.reply(id, said, now, step),
            Heard::Request { id, method, params } => (id, method, params),
        };
        if channel.heard.contains(&id.to_string()) {
            return step.events.push(ignored(Ignored::Repeated));
        }
        // Only Home sends these. It is Home's own message, sent back: an answer
        // to it, sent back as well, would look like the phone's.
        if matches!(method.as_str(), "wc_sessionPropose" | "wc_sessionRequest") {
            return step.events.push(unusable());
        }
        if channel.heard.len() >= MAX_HEARD {
            match &self.link {
                Link::Stands(stands) => {
                    stands.leave_unknown(step);
                    step.events.push(Event::Ended(End::TooManyMessages));
                }
                _ => step.events.push(Event::NotConnected(Why::Unusable)),
            }
            return self.take_back(now, step);
        }
        self.request(&id, &method, &params, now, step);
    }

    /// The phone answers one of Home's own messages.
    fn reply(&mut self, id: u64, said: Said, now: Now, step: &mut Step) {
        match &mut self.link {
            Link::Shown(shown) if shown.proposal == id => match said {
                Said::Yes(result) => {
                    let Some((phone_key, key)) = shown.agreed(&result) else {
                        return step.events.push(unusable());
                    };
                    self.leave(now, step);
                    self.line.listen(key.topic(), now, step);
                    self.link = Link::Settling(Settling {
                        channel: Channel::new(key),
                        phone_key,
                        until: Deadline::after(now, FIVE_MINUTES),
                    });
                }
                Said::Error(code) => {
                    let why = if is_no(code) {
                        Why::Declined
                    } else {
                        Why::Unusable
                    };
                    step.events.push(Event::NotConnected(why));
                    self.leave(now, step);
                }
                Said::Unreadable => step.events.push(unusable()),
            },
            Link::Stands(stands) => match stands.answer(id, said) {
                Some(answer) => step.events.push(answer),
                None => step.events.push(Event::Ignored(Ignored::NotOurs)),
            },
            _ => step.events.push(Event::Ignored(Ignored::NotOurs)),
        }
    }

    /// The phone asks or tells something, for the first time.
    fn request(&mut self, id: &Value, method: &str, params: &Value, now: Now, step: &mut Step) {
        /// What becomes of the connection.
        enum Then {
            Stay,
            Leave,
            Stand(Stands),
        }
        let chains = &self.chains;
        let (words, kind, event, then) = match (&mut self.link, method) {
            (Link::None, _) => return,
            (Link::Shown(_), "wc_pairingPing") => (yes(id), PAIRING_PONG, None, Then::Stay),
            (Link::Shown(_), "wc_pairingExtend") => (yes(id), PAIRING_EXTENDED, None, Then::Stay),
            (Link::Shown(_), "wc_pairingDelete") => (
                yes(id),
                PAIRING_DELETED,
                Some(Event::NotConnected(Why::Declined)),
                Then::Leave,
            ),
            (Link::Settling(_) | Link::Stands(_), "wc_sessionPing") => {
                (yes(id), PONG, None, Then::Stay)
            }
            (Link::Settling(_), "wc_sessionDelete") => (
                yes(id),
                DELETED,
                Some(Event::NotConnected(Why::Declined)),
                Then::Leave,
            ),
            (Link::Settling(settling), "wc_sessionSettle") => {
                match settling.stands(params, chains, now) {
                    Ok(stands) => {
                        let event = Event::Connected(stands.view());
                        (yes(id), SETTLED, Some(event), Then::Stand(stands))
                    }
                    Err(why) => {
                        let (code, words) = match why {
                            Why::NothingAllowed => (5100, "Nothing that Home can use."),
                            _ => (1005, "Home cannot read this settlement."),
                        };
                        let event = Event::NotConnected(why);
                        (no(id, code, words), SETTLED, Some(event), Then::Leave)
                    }
                }
            }
            (Link::Stands(stands), "wc_sessionDelete") => {
                stands.leave_unknown(step);
                let event = Event::Ended(End::ByPhone);
                (yes(id), DELETED, Some(event), Then::Leave)
            }
            (Link::Stands(stands), "wc_sessionUpdate") => {
                match approved::cut(&params["namespaces"], chains) {
                    Some(accounts) => {
                        stands.accounts = accounts;
                        let event = Event::Changed(stands.view());
                        (yes(id), UPDATED, Some(event), Then::Stay)
                    }
                    None => {
                        let words = no(id, 1003, "Home cannot read this list.");
                        (words, UPDATED, Some(unusable()), Then::Stay)
                    }
                }
            }
            (Link::Stands(stands), "wc_sessionExtend") => {
                let longest = now.unix.saturating_add(SEVEN_DAYS);
                // The specification names a time. The phones of today send none.
                let until = match params.get("expiry") {
                    None => Some(longest),
                    Some(until) => until.as_u64().map(|until| until.min(longest)),
                };
                match until.filter(|until| *until >= stands.until.unix) {
                    Some(until) => {
                        stands.until = Deadline::after(now, until.saturating_sub(now.unix));
                        let event = Event::Changed(stands.view());
                        (yes(id), EXTENDED, Some(event), Then::Stay)
                    }
                    None => {
                        let words = no(id, 1004, "This would make the connection shorter.");
                        (words, EXTENDED, Some(unusable()), Then::Stay)
                    }
                }
            }
            (Link::Stands(stands), "wc_sessionEvent") => match stands.chosen(&params["event"]) {
                Some(event) => (yes(id), EVENT_HEARD, Some(event), Then::Stay),
                None => {
                    let words = no(id, 3002, "Home did not ask for this event.");
                    (words, EVENT_HEARD, Some(unusable()), Then::Stay)
                }
            },
            (Link::Stands(_), "wc_sessionSettle") => {
                let words = no(id, 1005, "This connection is settled already.");
                (words, SETTLED, Some(unusable()), Then::Stay)
            }
            _ => {
                let words = no(id, 1001, "Home does not know this.");
                (words, UNKNOWN_METHOD, Some(unusable()), Then::Stay)
            }
        };
        let channel = match &mut self.link {
            Link::None => return,
            Link::Shown(shown) => &mut shown.channel,
            Link::Settling(settling) => &mut settling.channel,
            Link::Stands(stands) => &mut stands.channel,
        };
        channel.heard.insert(id.to_string());
        let (topic, reply) = (channel.key.topic(), seal_new(&channel.key, &words));
        match then {
            Then::Stay => {}
            Then::Leave => self.leave(now, step),
            Then::Stand(mut stands) => {
                std::mem::swap(&mut stands.channel, channel);
                self.link = Link::Stands(stands);
            }
        }
        // Last of all, so that it is what remains of a connection that ended.
        match reply {
            Ok(message) => self.line.send_sealed(topic, message, kind, now, step),
            Err(_) => step.events.push(Event::Ignored(Ignored::NoRandom)),
        }
        step.events.extend(event);
    }
}

impl Link {
    /// Whether Home itself could have kept it: the same limits as while it grew.
    pub(crate) fn is_sound(&self, last_id: u64) -> bool {
        let known = |channel: &Channel| {
            channel.heard.len() <= MAX_HEARD && channel.heard.iter().all(|id| id.len() <= 66)
        };
        match self {
            Self::None => true,
            Self::Shown(shown) => known(&shown.channel),
            Self::Settling(settling) => {
                known(&settling.channel)
                    && hex::decode(&settling.phone_key).is_ok_and(|key| key.len() == 32)
            }
            Self::Stands(stands) => {
                let questions = &stands.questions;
                known(&stands.channel)
                    && clean_name(&stands.phone) == stands.phone
                    && stands.accounts.len() <= approved::MAX_ACCOUNTS
                    && (stands.accounts.iter())
                        .all(|account| approved::is_address(&account.address))
                    && questions.len() <= MAX_WAITING
                    && questions.iter().filter(|known| !known.late).count() <= MAX_OPEN
                    && questions.windows(2).all(|pair| pair[0].id < pair[1].id)
                    && questions.last().is_none_or(|last| last.id <= last_id)
            }
        }
    }
}

impl Shown {
    /// The phone's public key, and the key that both ends have from now on.
    fn agreed(&self, result: &Value) -> Option<(String, Key)> {
        let relay = &result["relay"]["protocol"];
        if !(relay.is_null() || relay == "irn") {
            return None;
        }
        let public: [u8; 32] = hex::decode(result["responderPublicKey"].as_str()?)
            .ok()?
            .try_into()
            .ok()?;
        Some((hex::encode(public), agree(&self.private, &public)?))
    }
}

impl Settling {
    /// Reads what the phone allows. The channel of the result is empty; the
    /// caller puts this one's in its place.
    fn stands(&self, params: &Value, chains: &[u64], now: Now) -> Result<Stands, Why> {
        let controller = &params["controller"];
        let same_phone = controller["publicKey"]
            .as_str()
            .is_some_and(|key| key.eq_ignore_ascii_case(&self.phone_key));
        let until = params["expiry"].as_u64().unwrap_or(0);
        if !same_phone || until <= now.unix {
            return Err(Why::Unusable);
        }
        let accounts = approved::cut(&params["namespaces"], chains).ok_or(Why::Unusable)?;
        if accounts.is_empty() {
            return Err(Why::NothingAllowed);
        }
        Ok(Stands {
            channel: Channel::new(Key::from_bytes([0; 32])),
            phone: clean_name(controller["metadata"]["name"].as_str().unwrap_or_default()),
            accounts,
            until: Deadline::after(now, (until - now.unix).min(SEVEN_DAYS)),
            questions: Vec::new(),
        })
    }
}

impl Stands {
    fn view(&self) -> Connection {
        Connection {
            phone: self.phone.clone(),
            accounts: self.accounts.clone(),
            until: self.until.unix,
        }
    }

    /// The end of a connection is no answer to what was asked.
    fn leave_unknown(&self, step: &mut Step) {
        for question in self.questions.iter().filter(|question| !question.late) {
            step.events.push(Event::NoAnswer(AskId(question.id)));
        }
    }

    /// `None`: nobody asked. An answer that nobody can read uses nothing up.
    fn answer(&mut self, id: u64, said: Said) -> Option<Event> {
        let place = self
            .questions
            .iter()
            .position(|question| question.id == id)?;
        let Question { asked, late, .. } = self.questions[place];
        let answer = match said {
            Said::Yes(result) => read_result(asked, &result).unwrap_or(Answer::Unreadable),
            Said::Error(code) if is_no(code) => Answer::Declined,
            Said::Error(code) => Answer::Failed(code),
            Said::Unreadable => Answer::Unreadable,
        };
        if answer != Answer::Unreadable {
            self.questions.remove(place);
        }
        Some(Event::Answer {
            id: AskId(id),
            late,
            answer,
        })
    }

    fn chosen(&self, event: &Value) -> Option<Event> {
        let data = &event["data"];
        match event["name"].as_str()? {
            approved::ACCOUNTS_CHANGED => {
                let said = data[0].as_str().and_then(|said| said.rsplit(':').next());
                let known = self.accounts.iter().find(|account| {
                    said.is_some_and(|said| account.address.eq_ignore_ascii_case(said))
                });
                Some(Event::AccountChosen(
                    known.map(|account| account.address.clone()),
                ))
            }
            approved::CHAIN_CHANGED => {
                let said = data.as_u64().or_else(|| {
                    let text = data.as_str()?;
                    match text.strip_prefix("0x") {
                        Some(number) => u64::from_str_radix(number, 16).ok(),
                        None => {
                            approved::whole_number(text.strip_prefix("eip155:").unwrap_or(text))
                        }
                    }
                });
                Some(Event::ChainChosen(said.filter(|chain| {
                    self.accounts.iter().any(|account| account.chain == *chain)
                })))
            }
            _ => None,
        }
    }
}

fn hex_digits(text: &str) -> Option<&str> {
    text.strip_prefix("0x")
        .filter(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn read_result(asked: Asked, result: &Value) -> Option<Answer> {
    let text = result.as_str()?;
    let digits = hex_digits(text)?.len();
    match asked {
        Asked::Payment => (digits == 64).then(|| Answer::Paid(text.to_owned())),
        Asked::Signature => (digits > 0 && digits % 2 == 0 && text.len() <= MAX_FRAME / 4)
            .then(|| Answer::Signature(text.to_owned())),
    }
}

/// The payment is what Home showed: this address, this chain, no field unknown to Home.
fn check_payment(fields: &Map<String, Value>, ask: &Ask) -> Result<(), Refusal> {
    let text = |name: &str| fields.get(name).and_then(Value::as_str);
    if !text("from").is_some_and(|from| from.eq_ignore_ascii_case(&ask.address)) {
        return Err(Refusal::BadInput("the paying address"));
    }
    let chain = text("chainId")
        .and_then(hex_digits)
        .and_then(|digits| u64::from_str_radix(digits, 16).ok());
    if chain != Some(ask.chain) {
        return Err(Refusal::BadInput("the chain of the payment"));
    }
    let good = |(name, value): (&String, &Value)| {
        let Some(value) = value.as_str() else {
            return false;
        };
        let Some(digits) = hex_digits(value) else {
            return false;
        };
        match name.as_str() {
            "from" | "to" => approved::is_address(value),
            "data" => digits.len() % 2 == 0,
            "value"
            | "chainId"
            | "nonce"
            | "gas"
            | "gasPrice"
            | "maxFeePerGas"
            | "maxPriorityFeePerGas" => (1..=64).contains(&digits.len()),
            _ => false,
        }
    };
    if !fields.contains_key("to") || !fields.iter().all(good) {
        return Err(Refusal::BadInput("a field of the payment"));
    }
    Ok(())
}
