//! One endpoint of a calls-enabled Run. Only the writer assigns frame numbers.
use super::*;
use std::collections::BTreeMap;

impl Loaded {
    pub fn write_bus_run(
        self,
        output: &mut impl Write,
        chunks: u64,
        manifest: &crate::CapsuleManifest,
    ) -> Result<BusSession, WireError> {
        let bus = self.run_frame(output, chunks, manifest, true)?;
        Ok(BusSession::new(self, bus, chunks, true))
    }

    pub fn read_bus_run(self, body: &[u8], chunks: u64) -> Result<BusSession, WireError> {
        let bus = self.decode_run(body, chunks, true)?;
        Ok(BusSession::new(self, bus, chunks, false))
    }
}

pub enum Outbound {
    Control(Event),
    Stop,
    Call(Call),
    Reply(u64, Reply),
    Event(Vec<u8>),
}

#[derive(Debug, PartialEq)]
pub enum Message {
    Control(Event),
    Stop,
    Data(u64, Payload),
}

enum Method {
    Context,
    Request,
    Invoke,
}

pub struct BusSession(Option<State>);

struct State {
    loaded: Loaded,
    bus: u64,
    home: bool,
    sent: u64,
    received: u64,
    ready: bool,
    stopped: bool,
    calls: u64,
    events: u64,
    open: BTreeMap<u64, Method>,
    pending: Option<Part>,
    staged: Option<u64>,
}

fn next(last: u64) -> Result<u64, WireError> {
    last.checked_add(1).ok_or(WireError::Field("overflow"))
}

impl BusSession {
    fn new(loaded: Loaded, bus: u64, chunks: u64, home: bool) -> Self {
        let run = chunks + 1;
        Self(Some(State {
            loaded,
            bus,
            home,
            sent: if home { run } else { 1 },
            received: if home { 1 } else { run },
            ready: false,
            stopped: false,
            calls: 0,
            events: 0,
            open: BTreeMap::new(),
            pending: None,
            staged: None,
        }))
    }

    pub fn version(&self) -> Result<u64, WireError> {
        Ok(self.0.as_ref().ok_or(WireError::Field("closed"))?.bus)
    }

    pub fn assembling(&self) -> bool {
        self.0.as_ref().is_some_and(|s| s.pending.is_some())
    }

    /// Reserve the call slot and sequence until Home commits the reply.
    /// Only an entirely unwritten reply may be replaced by Stop.
    pub fn stage_reply(
        &mut self,
        out: &mut Vec<u8>,
        id: u64,
        reply: Reply,
    ) -> Result<(), WireError> {
        let seq = self.0.as_ref().ok_or(WireError::Field("closed"))?.sent;
        self.send(out, Outbound::Reply(id, reply))?;
        self.0.as_mut().unwrap().staged = Some(seq);
        Ok(())
    }

    pub fn reply_sent(&mut self) {
        if let Some(s) = self.0.as_mut().filter(|s| !s.stopped) {
            s.staged = None;
        }
    }

    /// Write the complete message and return its data ID, if any. Every error,
    /// including a partial write, consumes the endpoint.
    pub fn send(&mut self, out: &mut impl Write, msg: Outbound) -> Result<Option<u64>, WireError> {
        let mut s = self.0.take().ok_or(WireError::Field("closed"))?;
        if let Some(previous) = s.staged {
            if !matches!(msg, Outbound::Stop) {
                return Err(WireError::Field("pending reply"));
            }
            s.sent = previous;
        }
        let message = match msg {
            Outbound::Control(e) => Message::Control(e),
            Outbound::Stop => Message::Stop,
            Outbound::Call(c) => Message::Data(next(s.calls)?, Payload::Call(c)),
            Outbound::Reply(id, r) => Message::Data(id, Payload::Reply(r)),
            Outbound::Event(bytes) => Message::Data(next(s.events)?, Payload::Event(bytes)),
        };
        s.admit(s.home, &message)?;
        let mut data_id = None;
        match message {
            Message::Control(e) => {
                s.sent = next(s.sent)?;
                let ended = matches!(e, Event::Ended(_));
                s.loaded.write_event(out, s.sent, e)?;
                if ended {
                    return Ok(None);
                }
            }
            Message::Stop => {
                s.sent = next(s.sent)?;
                write_frame(out, &serde_json::to_vec(&s.loaded.control("stop", s.sent))?)?;
            }
            Message::Data(id, payload) => {
                for part in payload.parts(id)? {
                    s.sent = next(s.sent)?;
                    part.write(&s.loaded, s.sent, out)?;
                }
                data_id = Some(id);
            }
        }
        self.0 = Some(s);
        Ok(data_id)
    }

    /// Consume one frame. Partial records and worker traffic crossing Stop
    /// advance the stream without delivering work.
    pub fn receive(&mut self, body: &[u8]) -> Result<Option<Message>, WireError> {
        let mut s = self.0.take().ok_or(WireError::Field("closed"))?;
        s.received = next(s.received)?;
        let (value, part) = screen_record(body)?;
        s.loaded.check(
            value.as_object().ok_or(WireError::Field("record"))?,
            s.received,
        )?;
        let message = if let Some(part) = part {
            s.check_data(!s.home, part.op, part.id)?;
            Assembly::assemble(&mut s.pending, part)?.map(|(id, p)| Message::Data(id, p))
        } else if s.pending.is_some() {
            return Err(WireError::Field("interrupted message"));
        } else if value["op"] == "stop" {
            Some(Message::Stop)
        } else {
            Some(Message::Control(serde_json::from_value(value)?))
        };
        if let Some(msg) = &message {
            s.admit(!s.home, msg)?;
            if matches!(msg, Message::Control(Event::Ended(_))) {
                return Ok(message);
            }
        }
        let drain = s.home && s.stopped;
        self.0 = Some(s);
        Ok(if drain { None } else { message })
    }
}

impl State {
    fn check_data(&self, home: bool, op: &str, id: u64) -> Result<(), WireError> {
        let limit = if self.bus == 1 { 1 } else { 4 };
        let occupied = self.open.len() + usize::from(self.staged.is_some());
        let crossing = self.home && !home;
        if !self.ready || (self.stopped && !crossing) {
            return Err(WireError::Field("bus phase"));
        }
        match (home, op) {
            (false, "call") if id == next(self.calls)? && occupied < limit => Ok(()),
            (true, "reply") if self.open.contains_key(&id) => Ok(()),
            (true, "event") if self.bus == 2 && id == next(self.events)? => Ok(()),
            _ => Err(WireError::Field("bus data")),
        }
    }

    fn admit(&mut self, home: bool, message: &Message) -> Result<(), WireError> {
        use Message::{Control, Data, Stop};
        match (home, message) {
            (true, Stop) if !self.stopped => self.stopped = true,
            (false, Control(Event::GuestReady)) if !self.ready && (!self.stopped || self.home) => {
                self.ready = true
            }
            (false, Control(Event::Ended(outcome))) => match outcome {
                Outcome::Stopped | Outcome::StopDeadline if !self.stopped => {
                    return Err(WireError::Field("unsolicited stop"))
                }
                Outcome::Returned if !self.ready => return Err(WireError::Field("early return")),
                _ => {}
            },
            (_, Data(id, Payload::Call(call))) => {
                self.check_data(home, "call", *id)?;
                let method = match call {
                    Call::Context {} => Method::Context,
                    Call::Request { .. } => Method::Request,
                    Call::Invoke { .. } if self.bus == 1 => Method::Invoke,
                    _ => return Err(WireError::Field("invoke")),
                };
                self.calls = *id;
                self.open.insert(*id, method);
            }
            (_, Data(id, Payload::Reply(reply))) => {
                self.check_data(home, "reply", *id)?;
                match (self.open.remove(id), reply) {
                    (Some(Method::Context), Reply::Context { .. })
                    | (Some(Method::Request), Reply::Grant { .. })
                    | (Some(Method::Invoke), Reply::Result { .. })
                    | (Some(_), Reply::Error { .. }) => {}
                    _ => return Err(WireError::Field("reply kind")),
                }
            }
            (_, Data(id, Payload::Event(_))) => {
                self.check_data(home, "event", *id)?;
                self.events = *id;
            }
            _ => return Err(WireError::Field("bus control")),
        }
        Ok(())
    }
}
