//! The line to the relay service: its frames, and what Home still has to give it.

use crate::talk::{Deadline, MAX_NUMBER, SEVEN_DAYS};
use crate::{AskId, Event, Ignored, Now, Refused, Step, MAX_FRAME};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Frames that the relay service has not answered. It may never do it, so the
/// oldest are given up first.
const MAX_CALLS: usize = 128;
/// Messages that the relay service does not have yet. The oldest are given up first.
pub(crate) const MAX_UNSENT: usize = 64;
/// How often one of them goes out, whatever the relay service says.
const MAX_TRIES: u8 = 8;

/// The number that names a kind of message at the relay service, and how many
/// seconds it is kept there.
#[derive(Clone, Copy)]
pub(crate) struct Kind {
    pub(crate) tag: u64,
    pub(crate) ttl: u64,
    /// The relay service wakes the phone for it.
    pub(crate) prompt: bool,
}

pub(crate) enum Frame {
    Reply {
        id: u64,
        /// `None`: the relay service refused.
        result: Option<Value>,
    },
    Delivery {
        id: Value,
        topic: String,
        message: String,
    },
}

/// A number, or a short text: what may come back in a receipt or a reply. Only
/// plain letters, so that a kept one takes no more room than it shows.
pub(crate) fn usable_id(id: &Value) -> bool {
    let plain = |byte: u8| byte.is_ascii_graphic() && !matches!(byte, b'"' | b'\\');
    id.is_u64()
        || id
            .as_str()
            .is_some_and(|id| (1..=64).contains(&id.len()) && id.bytes().all(plain))
}

pub(crate) fn read(frame: &str) -> Option<Frame> {
    if frame.len() > MAX_FRAME {
        return None;
    }
    let mut frame: Value = serde_json::from_str(frame).ok()?;
    let id = frame.get_mut("id")?.take();
    match frame.get("method") {
        None => Some(Frame::Reply {
            id: id.as_u64()?,
            result: match (frame.get_mut("result").map(Value::take), frame.get("error")) {
                (Some(result), None) => Some(result),
                (None, Some(_)) => None,
                _ => return None,
            },
        }),
        Some(method) if method == "irn_subscription" && usable_id(&id) => {
            let data = &frame["params"]["data"];
            Some(Frame::Delivery {
                id,
                topic: data["topic"].as_str()?.to_owned(),
                message: data["message"].as_str()?.to_owned(),
            })
        }
        Some(_) => None,
    }
}

pub(crate) fn receipt(id: &Value) -> String {
    json!({"id": id, "jsonrpc": "2.0", "result": true}).to_string()
}

/// A message that may go out again until the relay service has it: hearing it
/// twice does nothing more than hearing it once. A question is never one.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Parcel {
    number: u64,
    topic: String,
    message: String,
    tag: u64,
    ttl: u64,
    prompt: bool,
    tries: u8,
    pub(crate) until: Deadline,
}

impl Parcel {
    /// Whether Home itself could have kept it.
    pub(crate) fn is_sound(&self) -> bool {
        self.topic.len() == 64 && self.message.len() <= MAX_FRAME && self.ttl <= SEVEN_DAYS
    }
}

pub(crate) enum Call {
    Listen(String),
    Leave,
    Parcel(u64),
    Question(AskId),
}

#[derive(Default)]
pub(crate) struct Line {
    open: bool,
    last_id: u64,
    pub(crate) calls: BTreeMap<u64, Call>,
    /// The relay service's own name for each topic that Home listens to.
    listening: BTreeMap<String, String>,
    pub(crate) unsent: Vec<Parcel>,
    /// Never used twice: a late reply about an older parcel must not take a newer one away.
    next_parcel: u64,
}

impl Line {
    /// Counts them anew: no reply about an older line can come any more.
    pub(crate) fn with_unsent(mut unsent: Vec<Parcel>) -> Self {
        let mut next_parcel = 0;
        for parcel in &mut unsent {
            parcel.number = next_parcel;
            next_parcel += 1;
        }
        Self {
            next_parcel,
            unsent,
            ..Self::default()
        }
    }
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.calls.clear();
        self.listening.clear();
    }
    pub(crate) fn open(&mut self, topic: Option<String>, now: Now, step: &mut Step) {
        self.close();
        self.open = true;
        if let Some(topic) = topic {
            self.listen(topic, now, step);
        }
        let mut waiting = std::mem::take(&mut self.unsent);
        waiting.retain(|parcel| parcel.tries < MAX_TRIES);
        for parcel in &mut waiting {
            self.publish(parcel, now, step);
        }
        self.unsent = waiting;
    }
    /// Counts on from the last one, so that a clock that is put back repeats
    /// nothing. A clock that is far ahead leaves room to count on.
    fn frame(&mut self, method: &str, params: Value, now: Now) -> String {
        let by_clock = now.unix.saturating_mul(1_000_000).min(MAX_NUMBER / 2);
        self.last_id = self.last_id.saturating_add(1).max(by_clock);
        json!({"id": self.last_id, "jsonrpc": "2.0", "method": method, "params": params})
            .to_string()
    }
    /// Remembers what the last frame was. The last listening stays, because
    /// Home has to hear when it is refused.
    fn expect(&mut self, call: Call) {
        if self.calls.len() >= MAX_CALLS {
            let listens = |(_, call): &(&u64, &Call)| matches!(call, Call::Listen(_));
            let last = self.calls.iter().rev().find(listens).map(|(id, _)| *id);
            let oldest = self.calls.keys().copied().find(|id| Some(*id) != last);
            oldest.and_then(|id| self.calls.remove(&id));
        }
        self.calls.insert(self.last_id, call);
    }
    fn call(&mut self, method: &str, params: Value, call: Call, now: Now) -> String {
        let frame = self.frame(method, params, now);
        self.expect(call);
        frame
    }
    pub(crate) fn listen(&mut self, topic: String, now: Now, step: &mut Step) {
        if self.open {
            let params = json!({"topic": topic});
            let frame = self.call("irn_subscribe", params, Call::Listen(topic), now);
            step.frames.push(frame);
        }
    }
    pub(crate) fn leave(&mut self, topic: &str, now: Now, step: &mut Step) {
        if let Some(id) = self.listening.remove(topic) {
            let params = json!({"topic": topic, "id": id});
            let frame = self.call("irn_unsubscribe", params, Call::Leave, now);
            step.frames.push(frame);
        }
    }
    fn publish(&mut self, parcel: &mut Parcel, now: Now, step: &mut Step) {
        parcel.tries = parcel.tries.saturating_add(1);
        let params = json!({"topic": parcel.topic, "message": parcel.message,
            "ttl": parcel.ttl, "tag": parcel.tag, "prompt": parcel.prompt});
        let frame = self.call("irn_publish", params, Call::Parcel(parcel.number), now);
        step.frames.push(frame);
    }
    /// Sends now, or as soon as a line is open.
    pub(crate) fn send_sealed(
        &mut self,
        topic: String,
        message: String,
        kind: Kind,
        now: Now,
        step: &mut Step,
    ) {
        let mut parcel = Parcel {
            number: self.next_parcel,
            topic,
            message,
            tag: kind.tag,
            ttl: kind.ttl,
            prompt: kind.prompt,
            tries: 0,
            until: Deadline::after(now, kind.ttl),
        };
        self.next_parcel += 1;
        if self.open {
            self.publish(&mut parcel, now, step);
        }
        if self.unsent.len() >= MAX_UNSENT {
            self.unsent.remove(0);
        }
        self.unsent.push(parcel);
    }
    /// What waits for a topic that is over is void.
    pub(crate) fn drop_topic(&mut self, topic: &str) {
        self.unsent.retain(|parcel| parcel.topic != topic);
    }
    pub(crate) fn drop_old(&mut self, now: Now) {
        self.unsent.retain(|parcel| !parcel.until.over(now));
    }
    /// Whether a question with an envelope of this length goes into one frame. The
    /// rest of the frame, with a topic of 64 letters, is shorter than this.
    pub(crate) fn takes(envelope: usize) -> bool {
        envelope + 512 <= MAX_FRAME
    }
    /// The frame of a question. It is given out once and not kept.
    pub(crate) fn question(
        &mut self,
        topic: &str,
        message: &str,
        kind: Kind,
        id: AskId,
        now: Now,
    ) -> String {
        let params = json!({"topic": topic, "message": message,
            "ttl": kind.ttl, "tag": kind.tag, "prompt": kind.prompt});
        self.call("irn_publish", params, Call::Question(id), now)
    }
    /// What the relay service says about one of Home's frames. Gives the
    /// question that it took.
    pub(crate) fn reply(
        &mut self,
        id: u64,
        result: Option<Value>,
        current: Option<&str>,
        now: Now,
        step: &mut Step,
    ) -> Option<AskId> {
        let refused = |what| Event::RelayRefused(what);
        match (self.calls.remove(&id), result) {
            (None, _) => step.events.push(Event::Ignored(Ignored::UnknownFrame)),
            (Some(Call::Listen(topic)), result) => match result.as_ref().and_then(Value::as_str) {
                Some(name) if name.len() <= 256 => {
                    self.listening.insert(topic.clone(), name.to_owned());
                    if current != Some(&topic) {
                        self.leave(&topic, now, step);
                    }
                }
                _ if current == Some(&topic) => step.events.push(refused(Refused::Listening)),
                _ => {}
            },
            (Some(Call::Leave), _) => {}
            (Some(Call::Parcel(number)), Some(_)) => {
                self.unsent.retain(|parcel| parcel.number != number);
            }
            (Some(Call::Parcel(_)), None) => step.events.push(refused(Refused::Sending(None))),
            (Some(Call::Question(id)), Some(_)) => return Some(id),
            (Some(Call::Question(id)), None) => {
                step.events.push(refused(Refused::Sending(Some(id))));
            }
        }
        None
    }
}
