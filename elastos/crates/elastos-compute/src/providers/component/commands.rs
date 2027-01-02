//! `elastos:commands@0.1.0`: messages, email, calls and streams between people,
//! a first version for review. See `docs/COMMAND_SET.md`.
//!
//! Home knows the package only while its switch is on, and an app has it only
//! by its own pin. Every call names the grant it is made with. Home's end of
//! the app looks that grant up and passes the call on with it. Commands go the
//! way of every other call; a frame has a request of its own, so it is neither
//! recorded one by one nor queued behind a command.
use super::*;
use elastos_common::command_set::{
    Command, CommandError, Event, Frame, MediaCall, Outcome, Reach, Refusal, Service, Track,
};
use wasmtime::component::Accessor;

mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit/packages/commands-0.1",
        inline: "package elastos:commands-host; world commands-host {
            import elastos:commands/messaging@0.1.0;
            import elastos:commands/email@0.1.0;
            import elastos:commands/voicecall@0.1.0;
            import elastos:commands/videocall@0.1.0;
            import elastos:commands/streaming@0.1.0;
            import elastos:commands/events@0.1.0;
            import elastos:commands/media@0.1.0;
        }",
        world: "elastos:commands-host/commands-host",
    });
}
use bindings::elastos::commands::{
    email, events, media, messaging, streaming, types, videocall, voicecall,
};

/// Over Home's own limit for one command, see `home_door.rs`.
const COMMAND_DEADLINE: Duration = Duration::from_secs(10);
/// Over the 25 s that Home keeps one wait open.
const WAIT_DEADLINE: Duration = Duration::from_secs(30);

/// Links the one interface `name` of the package. `None` when it has no such.
pub(super) fn link(
    name: &str,
    linker: &mut Linker<ComponentState>,
) -> Option<wasmtime::Result<()>> {
    macro_rules! interfaces {
        ($($name:literal: $module:ident),* $(,)?) => {
            match name {
                $($name => Some($module::add_to_linker::<_, HasSelf<_>>(linker, |s| s)),)*
                _ => None,
            }
        };
    }
    interfaces! {
        "elastos:commands/types@0.1.0": types,
        "elastos:commands/messaging@0.1.0": messaging,
        "elastos:commands/email@0.1.0": email,
        "elastos:commands/voicecall@0.1.0": voicecall,
        "elastos:commands/videocall@0.1.0": videocall,
        "elastos:commands/streaming@0.1.0": streaming,
        "elastos:commands/events@0.1.0": events,
        "elastos:commands/media@0.1.0": media,
    }
}

/// What an app asks: a command, or something with media.
#[derive(Clone, Debug)]
pub(super) enum Asked {
    Command(Command),
    Media(MediaCall),
}

impl Asked {
    fn deadline(&self) -> Duration {
        match self {
            Self::Command(Command::NextEvent { .. }) | Self::Media(MediaCall::Next { .. }) => {
                WAIT_DEADLINE
            }
            _ => COMMAND_DEADLINE,
        }
    }
}

pub(super) struct Pending {
    bridge: OpenBridge,
    capability: String,
    deadline: Duration,
    _hold: super::super::bus2_stream::ReadHold,
}

impl Pending {
    pub(super) async fn answer(&self) -> HostAnswer {
        await_v2_bridge(&self.bridge, self.deadline).await
    }
}

const STOPPING: &str = "this app is stopping";
const NOT_HELD: &str = "the app holds no such permission";

impl ComponentState {
    /// `service` is the interface that the app called. `events` and `media`
    /// serve all of them.
    pub(super) fn begin_asked(
        &self,
        service: Option<Service>,
        capability: &str,
        asked: Asked,
    ) -> std::result::Result<Pending, Refusal> {
        if self.sealed {
            return Err(Refusal::new(CommandError::NoCapability, SEALED_BRIDGE));
        }
        if self.book_closed() {
            return Err(Refusal::new(CommandError::CarrierOffline, STOPPING));
        }
        let reach = {
            let grants = self.grants.lock().expect("grant book");
            let held = grants.live_resource(capability, "message");
            held.and_then(Reach::named)
        };
        let reach = reach
            .filter(|reach| service.is_none_or(|service| service == reach.service))
            .ok_or_else(|| Refusal::new(CommandError::NoCapability, NOT_HELD))?;
        let deadline = asked.deadline();
        let request = match asked {
            Asked::Command(command) => {
                if !self.may_read_attachments(command.attachments()) {
                    let words = "this app may not read an attachment";
                    return Err(Refusal::new(CommandError::NoCapability, words));
                }
                serde_json::json!({
                    "type": "resource_invoke",
                    "uri": reach.uri(),
                    "operation": command.verb(),
                    "body": { "command": command },
                    "token": capability,
                })
            }
            Asked::Media(call) => serde_json::json!({
                "type": "media",
                "uri": reach.uri(),
                "call": call,
                "token": capability,
            }),
        };
        let line = serde_json::json!({"id": 1, "request": request}).to_string();
        if line.len() > V2_BRIDGE_FRAME_MAX {
            let words = "this is over the size limit";
            return Err(Refusal::new(CommandError::Rejected, words));
        }
        let hold = super::super::bus2_stream::ReadHold::try_reserve(&self.reads, line.len())
            .ok_or_else(|| {
                let words = "the host transfer cap is already in use";
                Refusal::new(CommandError::Busy, words)
            })?;
        Ok(Pending {
            bridge: self.open_bridge(line),
            capability: capability.to_string(),
            deadline,
            _hold: hold,
        })
    }

    pub(super) fn finish_asked(
        &self,
        pending: &Pending,
        raw: HostAnswer,
    ) -> std::result::Result<Outcome, Refusal> {
        if self.book_closed() {
            return Err(Refusal::new(CommandError::CarrierOffline, STOPPING));
        }
        let mut grants = self.grants.lock().expect("grant book");
        if matches!(raw.as_ref(), Ok(text) if runtime_spent_use(text)) {
            grants.spend(&pending.capability);
        }
        // The answer can come after the right has ended. An event stays in
        // Home then, and a frame is lost.
        if !grants.holds_unexpired(&pending.capability) {
            return Err(Refusal::new(CommandError::NoCapability, NOT_HELD));
        }
        drop(grants);
        let refused = |code: &str, words: &str| Refusal::new(CommandError::of_code(code), words);
        match bridge_response(raw) {
            Ok(RuntimeResponse::ResourceResult { result, .. }) => {
                if result["status"] == "ok" {
                    return serde_json::from_value(result["data"].clone())
                        .map_err(|_| refused("rejected", "Home gave an answer nobody can read"));
                }
                let word = |field: &str| result[field].as_str().unwrap_or_default().to_string();
                Err(refused(&word("code"), &word("message")))
            }
            Ok(RuntimeResponse::Error { code, message }) => Err(refused(&code, &message)),
            _ => Err(refused("timeout", "Home gave no answer in time")),
        }
    }
}

/// One call of an app. In a worker Home answers it, like every other call. A
/// wait goes on until something comes.
async fn ask(
    accessor: &Accessor<ComponentState, HasSelf<ComponentState>>,
    service: Option<Service>,
    capability: String,
    asked: Asked,
) -> std::result::Result<Outcome, types::CommandError> {
    loop {
        let port = accessor.with(|mut access| access.get().port.clone());
        let outcome = match port {
            Some(port) => {
                port.ask_people(accessor, service, &capability, asked.clone())
                    .await
            }
            None => ask_here(accessor, service, &capability, asked.clone()).await,
        };
        match outcome {
            Ok(Outcome::Nothing {}) => {}
            outcome => return outcome.map_err(guest_error),
        }
    }
}

async fn ask_here(
    accessor: &Accessor<ComponentState, HasSelf<ComponentState>>,
    service: Option<Service>,
    capability: &str,
    asked: Asked,
) -> std::result::Result<Outcome, Refusal> {
    let (opened, bucket, pending) = accessor.with(|mut access| {
        let opened = charge_access(&mut access);
        let state = access.get();
        let pending = state.begin_asked(service, capability, asked);
        (opened, state.fuel_bucket.clone(), pending)
    });
    let _guard = arm_host_wait(opened, &bucket);
    let raw = match &pending {
        Ok(pending) => pending.answer().await,
        Err(_) => Err(String::new()),
    };
    accessor.with(|mut access| {
        release_access(&mut access);
        access.get().finish_asked(&pending?, raw)
    })
}

fn guest_error(Refusal { error, words }: Refusal) -> types::CommandError {
    match error {
        CommandError::Unreachable => types::CommandError::Unreachable(words),
        CommandError::Busy => types::CommandError::Busy(words),
        CommandError::Rejected => types::CommandError::Rejected(words),
        CommandError::NoCapability => types::CommandError::NoCapability(words),
        CommandError::CarrierOffline => types::CommandError::CarrierOffline(words),
    }
}

type Told<T> = std::result::Result<T, types::CommandError>;

fn odd<T>() -> Told<T> {
    let words = "Home gave an answer to something else".into();
    Err(types::CommandError::Rejected(words))
}

fn done(outcome: Outcome) -> Told<()> {
    match outcome {
        Outcome::Done {} => Ok(()),
        _ => odd(),
    }
}

fn message_id(outcome: Outcome) -> Told<String> {
    match outcome {
        Outcome::Message(id) => Ok(id),
        _ => odd(),
    }
}

fn session_id(outcome: Outcome) -> Told<String> {
    match outcome {
        Outcome::Session(id) => Ok(id),
        _ => odd(),
    }
}

fn guest_event(event: Event) -> types::Event {
    match event {
        Event::Ringing(ring) => types::Event::Ringing(types::Ring {
            session: ring.session,
            person: ring.person,
            incoming: ring.incoming,
            camera: ring.camera,
            microphone: ring.microphone,
        }),
        Event::Answered(session) => types::Event::Answered(session),
        Event::Busy(session) => types::Event::Busy(session),
        Event::NoAnswer(session) => types::Event::NoAnswer(session),
        Event::Ended(session, why) => {
            types::Event::Ended((session, why.map(|why| guest_error(why.into()))))
        }
        Event::Received(message) => types::Event::Received(types::Message {
            id: message.id,
            sender: message.sender,
            subject: message.subject,
            body: message.body,
            attachments: message.attachments,
            answers: message.answers,
        }),
        Event::Delivered(id) => types::Event::Delivered(id),
        Event::Read(id) => types::Event::Read(id),
    }
}

fn guest_track(track: Track) -> types::Track {
    match track {
        Track::Voice => types::Track::Voice,
        Track::Picture => types::Track::Picture,
        Track::Screen => types::Track::Screen,
        Track::Data => types::Track::Data,
    }
}

fn track_of(track: types::Track) -> Track {
    match track {
        types::Track::Voice => Track::Voice,
        types::Track::Picture => Track::Picture,
        types::Track::Screen => Track::Screen,
        types::Track::Data => Track::Data,
    }
}

impl types::Host for ComponentState {}
impl messaging::Host for ComponentState {}
impl email::Host for ComponentState {}
impl voicecall::Host for ComponentState {}
impl videocall::Host for ComponentState {}
impl streaming::Host for ComponentState {}
impl events::Host for ComponentState {}
impl media::Host for ComponentState {}

impl messaging::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn send(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        to: String,
        body: String,
        attachments: Vec<String>,
    ) -> Told<String> {
        let command = Command::Send {
            to,
            subject: None,
            body,
            attachments,
        };
        let service = Some(Service::Messaging);
        message_id(ask(accessor, service, capability, Asked::Command(command)).await?)
    }
}

impl email::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn send(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        to: String,
        subject: String,
        body: String,
        attachments: Vec<String>,
    ) -> Told<String> {
        let command = Command::Send {
            to,
            subject: Some(subject),
            body,
            attachments,
        };
        let service = Some(Service::Email);
        message_id(ask(accessor, service, capability, Asked::Command(command)).await?)
    }

    async fn reply(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        message: String,
        body: String,
    ) -> Told<String> {
        let command = Command::Reply { message, body };
        let service = Some(Service::Email);
        message_id(ask(accessor, service, capability, Asked::Command(command)).await?)
    }
}

impl voicecall::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn dial(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        to: String,
    ) -> Told<String> {
        let command = Command::Dial {
            to,
            camera: false,
            microphone: true,
        };
        let service = Some(Service::Voicecall);
        session_id(ask(accessor, service, capability, Asked::Command(command)).await?)
    }

    async fn answer(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        session: String,
    ) -> Told<()> {
        let command = Command::Answer {
            session,
            camera: false,
            microphone: true,
        };
        let service = Some(Service::Voicecall);
        done(ask(accessor, service, capability, Asked::Command(command)).await?)
    }

    async fn hangup(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        session: String,
    ) -> Told<()> {
        let command = Asked::Command(Command::Hangup { session });
        done(ask(accessor, Some(Service::Voicecall), capability, command).await?)
    }
}

impl videocall::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn dial(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        to: String,
        camera: bool,
        microphone: bool,
    ) -> Told<String> {
        let command = Asked::Command(Command::Dial {
            to,
            camera,
            microphone,
        });
        session_id(ask(accessor, Some(Service::Videocall), capability, command).await?)
    }

    async fn answer(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        session: String,
        camera: bool,
        microphone: bool,
    ) -> Told<()> {
        let command = Asked::Command(Command::Answer {
            session,
            camera,
            microphone,
        });
        done(ask(accessor, Some(Service::Videocall), capability, command).await?)
    }

    async fn hangup(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        session: String,
    ) -> Told<()> {
        let command = Asked::Command(Command::Hangup { session });
        done(ask(accessor, Some(Service::Videocall), capability, command).await?)
    }

    async fn share_screen(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        session: String,
    ) -> Told<()> {
        let command = Asked::Command(Command::ShareScreen { session });
        done(ask(accessor, Some(Service::Videocall), capability, command).await?)
    }
}

impl streaming::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn publish(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        channel: String,
    ) -> Told<String> {
        let command = Asked::Command(Command::Publish { channel });
        session_id(ask(accessor, Some(Service::Streaming), capability, command).await?)
    }

    async fn subscribe(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        publisher: String,
        channel: String,
    ) -> Told<String> {
        let command = Asked::Command(Command::Subscribe { publisher, channel });
        session_id(ask(accessor, Some(Service::Streaming), capability, command).await?)
    }

    async fn pause(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        session: String,
    ) -> Told<()> {
        let command = Asked::Command(Command::Pause { session });
        done(ask(accessor, Some(Service::Streaming), capability, command).await?)
    }

    async fn seek(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        session: String,
        position: u64,
    ) -> Told<()> {
        let command = Asked::Command(Command::Seek { session, position });
        done(ask(accessor, Some(Service::Streaming), capability, command).await?)
    }

    async fn stop(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        session: String,
    ) -> Told<()> {
        let command = Asked::Command(Command::Stop { session });
        done(ask(accessor, Some(Service::Streaming), capability, command).await?)
    }
}

impl events::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn next(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        finished: u64,
    ) -> Told<events::Arrived> {
        let command = Asked::Command(Command::NextEvent { finished });
        match ask(accessor, None, capability, command).await? {
            Outcome::Event { number, event } => {
                let event = guest_event(event);
                Ok(events::Arrived { number, event })
            }
            _ => odd(),
        }
    }
}

impl media::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn send(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        session: String,
        frame: types::Frame,
    ) -> Told<()> {
        let frame = Frame {
            track: track_of(frame.track),
            position: frame.position,
            bytes: frame.bytes,
        };
        let call = Asked::Media(MediaCall::Send { session, frame });
        done(ask(accessor, None, capability, call).await?)
    }

    async fn next(
        accessor: &Accessor<ComponentState, Self>,
        capability: String,
        session: String,
    ) -> Told<types::Frame> {
        let call = Asked::Media(MediaCall::Next { session });
        match ask(accessor, None, capability, call).await? {
            Outcome::Frame(frame) => Ok(types::Frame {
                track: guest_track(frame.track),
                position: frame.position,
                bytes: frame.bytes,
            }),
            _ => odd(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app that pins the package gets each verb of it. One that does not pin
    /// it does not start. An import with no type of its own never fits, and the
    /// refusal tells a function that is there from one that is not.
    #[test]
    fn each_verb_comes_with_the_pin_and_not_without() {
        let engine = ComponentProvider::v2_engine().unwrap();
        let refusal = |name: &str, function: &str, pins: &[&str]| {
            let guest = include_str!("../../../../../tests/fixtures/components/v2-resident.wat")
                .replace("elastos:bus/", "elastos:core/")
                .replace("@2.0.0", "@0.1.0");
            let odd = r#"(param "odd" (tuple u8 char))"#;
            let import = format!(
                r#"(component (import "{name}" (instance (export "{function}" (func {odd}))))"#
            );
            let guest = wat::parse_str(guest.replacen("(component", &import, 1)).unwrap();
            let app = Component::new(&engine, guest).unwrap();
            let error = modular::prepare(&app, Form::Earlier, |id| pins.contains(&id)).err();
            format!("{:#}", error.expect("an import that does not fit"))
        };
        let mut verbs = Vec::new();
        for (interface, functions) in [
            ("messaging", &["send"][..]),
            ("email", &["send", "reply"]),
            ("voicecall", &["dial", "answer", "hangup"]),
            ("videocall", &["dial", "answer", "hangup", "share-screen"]),
            (
                "streaming",
                &["publish", "subscribe", "pause", "seek", "stop"],
            ),
            ("events", &["next"]),
            ("media", &["send", "next"]),
        ] {
            let name = format!("elastos:commands/{interface}@0.1.0");
            let pins = ["elastos:core@0.1", elastos_common::command_set::PIN];
            let missing = "implementation is missing";
            for function in functions {
                let there = refusal(&name, function, &pins);
                assert!(!there.contains(missing), "{name} {function}: {there}");
                let others = ["elastos:core@0.1", MESSAGING_PIN];
                let unpinned = refusal(&name, function, &others);
                assert!(unpinned.contains("is not pinned"), "{unpinned}");
            }
            let absent = refusal(&name, "no-such-function", &pins);
            assert!(absent.contains(missing), "{name}: {absent}");
            verbs.push(name);
        }
        // Types have nothing to link. Every other interface was asked for.
        let listed = elastos_common::command_set::INTERFACES;
        assert_eq!(listed[0], "elastos:commands/types@0.1.0");
        assert_eq!(verbs, listed[1..]);
    }
}
