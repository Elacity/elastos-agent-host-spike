//! One command set for everything between people: its words, and its switch.
//!
//! A first version for review, see `docs/COMMAND_SET.md`. Until [`turn_on`] is
//! called Home does not know the package `elastos:commands@0.1`: an app that
//! names it is refused like one that names any unknown package.
//!
//! The types here travel between an app's own process, Home, and the module
//! that joins two Homes. `elastos/wit/packages/commands-0.1` says the same for
//! an app.

use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::PinnedWitPackage;

/// What an app pins to use the command set.
pub const PIN: &str = "elastos:commands@0.1";

static PACKAGE: PinnedWitPackage = PinnedWitPackage {
    pin_id: PIN,
    package_name: "elastos:commands@0.1.0",
    imports: &[
        "types",
        "messaging",
        "email",
        "voicecall",
        "videocall",
        "streaming",
        "events",
        "media",
    ],
    exports: &[],
    wit_bytes: include_bytes!("../../../wit/packages/commands-0.1/package.wit"),
    earlier: None,
};

/// Every interface of the package, as an app's program names it.
pub const INTERFACES: [&str; 8] = [
    "elastos:commands/types@0.1.0",
    "elastos:commands/messaging@0.1.0",
    "elastos:commands/email@0.1.0",
    "elastos:commands/voicecall@0.1.0",
    "elastos:commands/videocall@0.1.0",
    "elastos:commands/streaming@0.1.0",
    "elastos:commands/events@0.1.0",
    "elastos:commands/media@0.1.0",
];

static ON: AtomicBool = AtomicBool::new(false);

/// The one switch. This process knows the package from now on. A Home calls it
/// when `config.toml` says `command_set = true`.
pub fn turn_on() {
    ON.store(true, Ordering::Release);
}

pub fn is_on() -> bool {
    ON.load(Ordering::Acquire)
}

/// The package, when the command set is on.
pub fn package() -> Option<&'static PinnedWitPackage> {
    is_on().then_some(&PACKAGE)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    Messaging,
    Email,
    Voicecall,
    Videocall,
    Streaming,
}

impl Service {
    pub const ALL: [Self; 5] = [
        Self::Messaging,
        Self::Email,
        Self::Voicecall,
        Self::Videocall,
        Self::Streaming,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Messaging => "messaging",
            Self::Email => "email",
            Self::Voicecall => "voicecall",
            Self::Videocall => "videocall",
            Self::Streaming => "streaming",
        }
    }

    pub fn is_call(self) -> bool {
        matches!(self, Self::Voicecall | Self::Videocall)
    }
}

/// Whom a right is about.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Whom {
    /// `self`: contacts may reach the person this app runs for.
    Me,
    /// This one person may be reached.
    Person(String),
}

/// What one right is for: `elastos://voicecall:<person>` or
/// `elastos://voicecall:self`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reach {
    pub service: Service,
    pub whom: Whom,
}

const SCHEME: &str = "elastos://";
/// In a manifest: any person, one question for each. `self` is not among them.
const ANYBODY: &str = "*";

/// The service and the rest of `elastos://<service>:<rest>`, in this one
/// spelling.
fn parts(uri: &str) -> Option<(Service, &str)> {
    let (name, rest) = uri.strip_prefix(SCHEME)?.split_once(':')?;
    let service = Service::ALL.into_iter().find(|it| it.name() == name)?;
    Some((service, rest))
}

/// A person here is a DID of plain letters. None of them can end a name or
/// widen it.
fn is_person(text: &str) -> bool {
    crate::parse_did_shape(text).is_ok()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":.-_".contains(&b))
        && !text.contains("..")
}

impl Reach {
    /// The right that `uri` names. Another spelling names none.
    pub fn named(uri: &str) -> Option<Self> {
        let (service, rest) = parts(uri)?;
        let whom = match rest {
            "self" => Whom::Me,
            person if is_person(person) => Whom::Person(person.to_string()),
            _ => return None,
        };
        Some(Self { service, whom })
    }

    pub fn uri(&self) -> String {
        let whom = match &self.whom {
            Whom::Me => "self",
            Whom::Person(person) => person,
        };
        format!("{SCHEME}{}:{whom}", self.service.name())
    }
}

/// The two parts of `elastos://<service>:<number>`, which an app may write for a
/// person when numbers are on. It names no right: a number can be passed on, and
/// a right is for a person. Whether the digits are a number is for Home to say.
pub fn by_number(uri: &str) -> Option<(Service, &str)> {
    parts(uri).filter(|(_, rest)| reads_like_a_number(rest))
}

/// Whether an app names a person by a number: digits and hyphens. No DID is
/// written so.
pub fn reads_like_a_number(text: &str) -> bool {
    text.bytes().any(|b| b.is_ascii_digit())
        && text.bytes().all(|b| b.is_ascii_digit() || b == b'-')
}

/// The name of the right that an app holds after it asked for `asked` and Home
/// gave one for `given`. By a number that is the person whom Home found. `None`:
/// Home did not say whom.
pub fn held_after(asked: &str, given: Option<&str>) -> Option<String> {
    let Some((service, _)) = by_number(asked) else {
        return Some(asked.to_string());
    };
    let reach = Reach::named(given?)?;
    let fits = reach.service == service && matches!(reach.whom, Whom::Person(_));
    fits.then(|| reach.uri())
}

/// Whether `uri` names something of the command set, or could be read so in
/// any spelling. `elastos://messaging/inbox/send` is not one: that is
/// `elastos:messaging@0.1`.
pub fn reads_like_one(uri: &str) -> bool {
    let rest = ["elastos://", "localhost://"]
        .into_iter()
        .find_map(|scheme| uri.strip_prefix(scheme));
    let first = rest.and_then(|rest| {
        rest.split(['/', '?', '#'])
            .find(|part| !matches!(*part, "" | "."))
    });
    let word = first.and_then(|first| first.split_once(':'));
    word.is_some_and(|(word, _)| {
        Service::ALL
            .iter()
            .any(|service| service.name().eq_ignore_ascii_case(word))
    })
}

/// The same while the command set is on. Off, these names mean nothing here.
pub fn is_about_people(uri: &str) -> bool {
    is_on() && reads_like_one(uri)
}

/// Whether the entry `pattern` of a manifest lets its app ask for `uri`. Only
/// `elastos://<service>:*` stands for more than itself: for every person, and
/// not for `self`.
pub fn manifest_allows(pattern: &str, uri: &str) -> bool {
    let Some(asked) = Reach::named(uri) else {
        return false;
    };
    match parts(pattern) {
        Some((service, ANYBODY)) => {
            service == asked.service && matches!(asked.whom, Whom::Person(_))
        }
        _ => Reach::named(pattern) == Some(asked),
    }
}

/// What an entry of a manifest lets an app ask for, in plain words. The person
/// reads it before they install the app.
pub fn in_plain_words(pattern: &str) -> Option<&'static str> {
    let (service, rest) = parts(pattern)?;
    let me = rest == "self";
    if !me && rest != ANYBODY && !is_person(rest) {
        return None;
    }
    Some(match (service, me) {
        (Service::Messaging, false) => "Write messages to a contact, after you allow that contact",
        (Service::Messaging, true) => "Receive the messages that your contacts write",
        (Service::Email, false) => "Write email to a contact, after you allow that contact",
        (Service::Email, true) => "Receive the email that your contacts write",
        (Service::Voicecall, false) => "Call a contact, after you allow that contact",
        (Service::Voicecall, true) => "Ring when a contact calls you, and take the call",
        (Service::Videocall, false) => "Video call a contact, after you allow that contact",
        (Service::Videocall, true) => "Ring when a contact video calls you, and take the call",
        (Service::Streaming, false) => {
            "Receive the streams of a contact, after you allow that contact"
        }
        (Service::Streaming, true) => "Stream to all your contacts",
    })
}

/// The whole list of errors, the same for every service and every module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CommandError {
    Unreachable,
    Busy,
    Rejected,
    NoCapability,
    CarrierOffline,
}

impl CommandError {
    pub const ALL: [Self; 5] = [
        Self::Unreachable,
        Self::Busy,
        Self::Rejected,
        Self::NoCapability,
        Self::CarrierOffline,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::Busy => "busy",
            Self::Rejected => "rejected",
            Self::NoCapability => "no-capability",
            Self::CarrierOffline => "carrier-offline",
        }
    }

    /// Home's words when there is nothing more exact to say.
    pub fn words(self) -> &'static str {
        match self {
            Self::Unreachable => "this person's Home could not be reached",
            Self::Busy => "this person is busy",
            Self::Rejected => "this was not accepted",
            Self::NoCapability => "the person did not allow this app that",
            Self::CarrierOffline => "the connection for this service is not running",
        }
    }

    /// The error behind a code, also behind one of another part of Home. What
    /// nobody knows is a refusal.
    pub fn of_code(code: &str) -> Self {
        if let Some(own) = Self::ALL.into_iter().find(|error| error.code() == code) {
            return own;
        }
        match code {
            "no_capability"
            | "missing_token"
            | "invalid_token"
            | "capability_denied"
            | "manifest_capability_denied"
            | "denied" => Self::NoCapability,
            "timeout" => Self::Unreachable,
            "unavailable" | "offline" | "stopped" | "home_locked" | "provider_error" => {
                Self::CarrierOffline
            }
            _ => Self::Rejected,
        }
    }
}

/// Why a command was not carried out. The words are Home's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub error: CommandError,
    pub words: String,
}

impl Refusal {
    pub fn new(error: CommandError, words: impl Into<String>) -> Self {
        let words = words.into();
        Self { error, words }
    }
}

impl From<CommandError> for Refusal {
    fn from(error: CommandError) -> Self {
        Self::new(error, error.words())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Track {
    Voice,
    Picture,
    Screen,
    Data,
}

/// One piece of media, in the app's own format.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    pub track: Track,
    pub position: u64,
    #[serde(serialize_with = "to_base64", deserialize_with = "from_base64")]
    pub bytes: Vec<u8>,
}

/// Voice is a few hundred bytes each 20 ms. A picture goes out in pieces.
pub const MAX_FRAME_BYTES: usize = 16 * 1024;

fn to_base64<S: Serializer>(bytes: &[u8], to: S) -> Result<S::Ok, S::Error> {
    to.serialize_str(&base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn from_base64<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<u8>, D::Error> {
    let text = String::deserialize(from)?;
    base64::engine::general_purpose::STANDARD
        .decode(text)
        .map_err(serde::de::Error::custom)
}

/// One verb of the set. The service is in the right it is asked with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Send {
        to: String,
        /// An email has one, a message has none.
        subject: Option<String>,
        body: String,
        attachments: Vec<String>,
    },
    Reply {
        message: String,
        body: String,
    },
    Dial {
        to: String,
        camera: bool,
        microphone: bool,
    },
    Answer {
        session: String,
        camera: bool,
        microphone: bool,
    },
    Hangup {
        session: String,
    },
    ShareScreen {
        session: String,
    },
    Publish {
        channel: String,
    },
    Subscribe {
        publisher: String,
        channel: String,
    },
    Pause {
        session: String,
    },
    Seek {
        session: String,
        position: u64,
    },
    Stop {
        session: String,
    },
    /// Waits for an event. See `events.next`.
    NextEvent {
        finished: u64,
    },
}

impl Command {
    /// The verb as Home records it.
    pub fn verb(&self) -> &'static str {
        match self {
            Self::Send { .. } => "send",
            Self::Reply { .. } => "reply",
            Self::Dial { .. } => "dial",
            Self::Answer { .. } => "answer",
            Self::Hangup { .. } => "hangup",
            Self::ShareScreen { .. } => "share_screen",
            Self::Publish { .. } => "publish",
            Self::Subscribe { .. } => "subscribe",
            Self::Pause { .. } => "pause",
            Self::Seek { .. } => "seek",
            Self::Stop { .. } => "stop",
            Self::NextEvent { .. } => "next_event",
        }
    }

    /// The person whom this command names. The others name a session.
    pub fn person_mut(&mut self) -> Option<&mut String> {
        match self {
            Self::Send { to, .. } | Self::Dial { to, .. } => Some(to),
            Self::Subscribe { publisher, .. } => Some(publisher),
            _ => None,
        }
    }

    /// Files whose references go out with this command.
    pub fn attachments(&self) -> &[String] {
        match self {
            Self::Send { attachments, .. } => attachments,
            _ => &[],
        }
    }
}

/// What an app does with media. It never waits behind a command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum MediaCall {
    Send { session: String, frame: Frame },
    Next { session: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub id: String,
    pub sender: String,
    pub subject: Option<String>,
    pub body: String,
    pub attachments: Vec<String>,
    pub answers: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ring {
    pub session: String,
    pub person: String,
    pub incoming: bool,
    pub camera: bool,
    pub microphone: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Ringing(Ring),
    Answered(String),
    Busy(String),
    NoAnswer(String),
    Ended(String, Option<CommandError>),
    Received(Message),
    Delivered(String),
    Read(String),
}

/// What a command or a media call brings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Done {},
    Message(String),
    Session(String),
    Event {
        number: u64,
        event: Event,
    },
    Frame(Frame),
    /// Nothing happened yet. The app's own process asks again.
    Nothing {},
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANN: &str = "did:key:z6MkAnn";

    #[test]
    fn a_right_has_one_spelling() {
        for service in Service::ALL {
            for whom in [Whom::Me, Whom::Person(ANN.into())] {
                let reach = Reach { service, whom };
                assert_eq!(Reach::named(&reach.uri()), Some(reach.clone()));
                assert!(reads_like_one(&reach.uri()));
                let uri = reach.uri();
                let kept = crate::localhost::canonical_resource_name(&uri);
                assert_eq!(kept.unwrap(), uri, "Home stores it as it is");
            }
        }
        for odd in [
            "elastos://voicecall:",
            "elastos://voicecall:*",
            "elastos://voicecall:did:key:*",
            "elastos://voicecall:did:key:z6/..",
            "elastos://voicecall:did:key:z6?x",
            "elastos://voicecall:self/",
            "elastos://Voicecall:self",
            "elastos:///voicecall:self",
            "elastos://./voicecall:self",
            "localhost://voicecall:self",
        ] {
            assert_eq!(Reach::named(odd), None, "{odd}");
            assert!(reads_like_one(odd), "{odd}");
        }
        // The names of `elastos:messaging@0.1` and of every other service.
        for other in [
            "elastos://messaging/inbox/send",
            "elastos://messaging/inbox/did:key:z6",
            "elastos://exit:01-02/open_stream",
            "localhost://Users/self/voicecall:self",
            "voicecall:self",
        ] {
            assert_eq!(Reach::named(other), None, "{other}");
            assert!(!reads_like_one(other), "{other}");
        }
    }

    /// Falsifiers: let `named` take digits; let `held_after` believe any right.
    #[test]
    fn a_number_names_no_right_and_leads_to_the_one_that_home_names() {
        let by_number = "elastos://voicecall:1234-5678";
        let parts = (Service::Voicecall, "1234-5678");
        assert_eq!(super::by_number(by_number), Some(parts));
        assert_eq!(Reach::named(by_number), None);
        assert!(!manifest_allows("elastos://voicecall:*", by_number));
        assert!(!manifest_allows(by_number, by_number));
        assert!(reads_like_one(by_number));
        for other in [
            "elastos://voicecall:",
            "elastos://voicecall:-",
            "elastos://voicecall:self",
            "elastos://voicecall:1234 5678",
            "elastos://voicecall:1234-5678/",
            "elastos://messaging/1234-5678",
            "elastos://voicecall:did:key:z6MkAnn",
        ] {
            assert_eq!(super::by_number(other), None, "{other}");
        }
        let ann = format!("elastos://voicecall:{ANN}");
        assert_eq!(held_after(by_number, Some(&ann)), Some(ann.clone()));
        for odd in [
            None,
            Some(by_number),
            Some("elastos://voicecall:self"),
            Some("elastos://videocall:did:key:z6MkAnn"),
            Some("elastos://voicecall:*"),
        ] {
            assert_eq!(held_after(by_number, odd), None, "{odd:?}");
        }
        // Any other name stays what the app asked for.
        let file = "localhost://Local/a";
        assert_eq!(held_after(file, None).as_deref(), Some(file));
        assert_eq!(held_after(file, Some(&ann)).as_deref(), Some(file));
    }

    #[test]
    fn a_manifest_that_says_anybody_does_not_say_self() {
        let to_ann = format!("elastos://voicecall:{ANN}");
        let mine = "elastos://voicecall:self";
        let anybody = "elastos://voicecall:*";
        assert!(manifest_allows(anybody, &to_ann));
        assert!(manifest_allows(mine, mine));
        assert!(manifest_allows(&to_ann, &to_ann));
        for (pattern, asked) in [
            (anybody, mine),
            (anybody, anybody),
            (anybody, "elastos://videocall:did:key:z6MkAnn"),
            (mine, to_ann.as_str()),
            ("elastos://voicecall:did:key:z6MkBob", to_ann.as_str()),
            ("elastos://*", to_ann.as_str()),
            ("elastos://voicecall/*", to_ann.as_str()),
        ] {
            assert!(!manifest_allows(pattern, asked), "{pattern} for {asked}");
        }
    }

    #[test]
    fn every_right_has_words_that_name_no_technology() {
        for service in Service::ALL {
            for rest in ["self", ANYBODY, ANN] {
                let words = in_plain_words(&format!("elastos://{}:{rest}", service.name()));
                let words = words.unwrap().to_lowercase();
                for never in ["internet", "network", "carrier", "did"] {
                    assert!(!words.split(' ').any(|word| word == never), "{words}");
                }
            }
        }
        assert_eq!(in_plain_words("elastos://voicecall:did:key:z*"), None);
        assert_eq!(in_plain_words("elastos://messaging/inbox/send"), None);
        for error in CommandError::ALL {
            let words = error.words().to_lowercase();
            assert!(!words.contains("carrier") && !words.contains("network"));
            assert_eq!(CommandError::of_code(error.code()), error);
            let wire = serde_json::to_string(&error).unwrap();
            assert_eq!(wire, format!("{:?}", error.code()));
        }
        assert_eq!(
            CommandError::of_code("something else"),
            CommandError::Rejected
        );
    }

    #[test]
    fn a_frame_and_a_command_come_back_as_they_were() {
        let frame = Frame {
            track: Track::Voice,
            position: 7,
            bytes: (0..=255).collect(),
        };
        let call = MediaCall::Send {
            session: "s".into(),
            frame,
        };
        let wire = serde_json::to_string(&call).unwrap();
        assert_eq!(serde_json::from_str::<MediaCall>(&wire).unwrap(), call);
        let odd = wire.replacen("\"session\"", "\"from\":\"me\",\"session\"", 1);
        assert!(serde_json::from_str::<MediaCall>(&odd).is_err());
        let dial = r#"{"dial":{"to":"a","camera":false,"microphone":true,"from":"b"}}"#;
        assert!(serde_json::from_str::<Command>(dial).is_err());
    }

    #[test]
    fn the_interface_file_and_the_names_agree() {
        let text = std::str::from_utf8(PACKAGE.wit_bytes).unwrap();
        let mut resolve = wit_parser::Resolve::default();
        let id = resolve.push_str("package.wit", text).unwrap();
        let package = &resolve.packages[id];
        assert_eq!(package.name.to_string(), PACKAGE.package_name);
        assert!(package.worlds.is_empty());
        let in_file: Vec<&str> = package.interfaces.keys().map(String::as_str).collect();
        assert_eq!(in_file, PACKAGE.imports);
        let full = PACKAGE
            .imports
            .iter()
            .map(|name| format!("elastos:commands/{name}@0.1.0"));
        assert_eq!(full.collect::<Vec<_>>(), INTERFACES);
        let types = &resolve.interfaces[package.interfaces["types"]];
        let errors = types.types["command-error"];
        let wit_parser::TypeDefKind::Variant(errors) = &resolve.types[errors].kind else {
            panic!("the errors are a variant");
        };
        let names: Vec<_> = errors.cases.iter().map(|case| case.name.as_str()).collect();
        assert_eq!(names, CommandError::ALL.map(CommandError::code));
    }
}
